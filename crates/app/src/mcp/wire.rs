//! One local MCP attachment. No profile, credential store or tool access in the bridge.
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, BufRead, ErrorKind, Read, Write},
    os::windows::io::{AsHandle, AsRawHandle},
    time::Duration,
};
use tokio::{
    io::{
        AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
        BufReader,
    },
    net::windows::named_pipe::ClientOptions,
    sync::{mpsc, oneshot},
    time::timeout,
};
use zeroize::Zeroizing;

pub(crate) const MAX_LINE: usize = 16 * 1024;
// Complete tool schemas can exceed the inbound request budget. Keep both
// directions bounded, without increasing the limit for client input.
pub(crate) const MAX_REPLY: usize = 64 * 1024;
pub(crate) const SLOTS: usize = 16;
pub(crate) const HANDSHAKE: Duration = Duration::from_secs(3);

pub(crate) const WRITE: Duration = Duration::from_secs(10);

pub(crate) fn random() -> io::Result<[u8; 16]> {
    let mut value = [0; 16];
    getrandom::fill(&mut value).map_err(|_| ErrorKind::Other)?;
    Ok(value)
}

// The desktop is the only writer (Vault lock). Rotate the private pipe seed
// on every startup. Client configuration contains no capability or credential.
pub(crate) const BINDING: &[u8] = b"fdshell/mcp/v2";
pub(crate) const FILE: &str = "mcp-session.bin";

fn load_seed() -> Option<Zeroizing<String>> {
    let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join("fdshell")
        .join(FILE);
    let mut blob = Vec::new();
    File::open(path)
        .ok()?
        .take(4097)
        .read_to_end(&mut blob)
        .ok()?;
    if blob.len() > 4096 {
        return None;
    }
    let seed = Zeroizing::new(
        windows_dpapi::decrypt_data(&blob, windows_dpapi::Scope::User, Some(BINDING)).ok()?,
    );
    let code = std::str::from_utf8(&seed).ok()?;
    (code.len() == 32 && code.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| Zeroizing::new(code.to_owned()))
}

pub(crate) fn slot_key(seed: &str, slot: usize) -> String {
    let digest = Sha256::new()
        .chain_update(b"fdshell-slot")
        .chain_update(seed.as_bytes())
        .chain_update([slot as u8])
        .finalize();
    let mut key = [0; 16];
    key.copy_from_slice(&digest[..16]);
    format!("{:032x}", u128::from_be_bytes(key))
}

// Named pipes are enumerable. Publish only a digest, never the capability itself.
pub(crate) fn address(code: &str) -> io::Result<String> {
    if code.len() != 32 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let hash = Sha256::digest(code.as_bytes());
    let mut path = String::from(r"\\.\pipe\fdshell-mcp-v1-");
    for byte in hash {
        use std::fmt::Write;
        write!(&mut path, "{byte:02x}").map_err(|_| ErrorKind::Other)?;
    }
    Ok(path)
}

fn proof(
    code: &str,
    role: &[u8],
    client: &[u8; 16],
    server: &[u8; 16],
) -> io::Result<Hmac<Sha256>> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(code.as_bytes()).map_err(|_| ErrorKind::InvalidInput)?;
    mac.update(b"fdshell-mcp-v1/");
    mac.update(role);
    mac.update(client);
    mac.update(server);
    Ok(mac)
}

// Bind both proofs to fresh nonces, with separate roles to prevent reflection.
// The code and these binary handshake frames never appear on MCP stdio.
pub(crate) async fn authenticate<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    code: &str,
    server_side: bool,
) -> io::Result<()> {
    let (ours, theirs) = if server_side {
        (b"server", b"client")
    } else {
        (b"client", b"server")
    };
    let local = random()?;
    let mut remote = [0; 16];
    stream.write_all(&local).await?;
    stream.read_exact(&mut remote).await?;
    let (client, server) = if server_side {
        (&remote, &local)
    } else {
        (&local, &remote)
    };
    let tag = proof(code, ours, client, server)?.finalize().into_bytes();
    stream.write_all(&tag).await?;
    let mut received = [0; 32];
    stream.read_exact(&mut received).await?;
    proof(code, theirs, client, server)?
        .verify_slice(&received)
        .map_err(|_| ErrorKind::PermissionDenied.into())
}

fn valid_line<const LIMIT: usize>(bytes: &[u8]) -> bool {
    bytes.len() <= LIMIT
        && !bytes.contains(&b'\r')
        && !bytes.contains(&b'\n')
        && str::from_utf8(bytes).is_ok()
}
pub(crate) fn strip_line<const LIMIT: usize>(line: &mut Vec<u8>) -> io::Result<()> {
    if line.pop() != Some(b'\n') {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    if !valid_line::<LIMIT>(line) {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
}

pub(crate) async fn read_line<const LIMIT: usize>(
    input: &mut (impl AsyncBufRead + Unpin),
    line: &mut Vec<u8>,
) -> io::Result<()> {
    line.clear();
    input
        .take((LIMIT + 2) as u64)
        .read_until(b'\n', line)
        .await?;
    strip_line::<LIMIT>(line)
}

pub(crate) async fn send_line<const LIMIT: usize>(
    output: &mut (impl AsyncWrite + Unpin),
    mut bytes: Vec<u8>,
) -> io::Result<()> {
    if !valid_line::<LIMIT>(&bytes) {
        return Err(ErrorKind::InvalidData.into());
    }
    bytes.push(b'\n');
    timeout(WRITE, output.write_all(&bytes)).await??;
    Ok(())
}

// A GUI-subsystem process may have null standard handles. Use only explicitly
// inherited handles, never a fallback console or the application's log file.
fn inherited(stream: impl AsHandle + AsRawHandle) -> io::Result<File> {
    if stream.as_raw_handle().is_null() || stream.as_raw_handle() as isize == -1 {
        return Err(ErrorKind::NotConnected.into());
    }
    stream.as_handle().try_clone_to_owned().map(File::from)
}

type Output = (Vec<u8>, oneshot::Sender<()>);

fn read_stdio(file: File, tx: mpsc::Sender<Vec<u8>>) -> io::Result<()> {
    let mut input = io::BufReader::new(file);
    loop {
        let mut line = Vec::new();
        let size = input
            .by_ref()
            .take((MAX_LINE + 2) as u64)
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            let _ = tx.blocking_send(Vec::new());
            return Ok(());
        }
        strip_line::<MAX_LINE>(&mut line)?;
        if line.is_empty() {
            continue;
        }
        if tx.blocking_send(line).is_err() {
            return Ok(());
        }
    }
}
fn write_stdio(mut file: File, mut rx: mpsc::Receiver<Output>) -> io::Result<()> {
    while let Some((line, ack)) = rx.blocking_recv() {
        file.write_all(&line)?;
        file.flush()?;
        let _ = ack.send(());
    }
    Ok(())
}
async fn relay(seed: &str) -> io::Result<()> {
    let input = inherited(io::stdin())?;
    let output = inherited(io::stdout())?;
    // SECURITY_ANONYMOUS, Tokio also sets SECURITY_SQOS_PRESENT.
    let mut busy = 0;
    let (mut client, code) = (0..SLOTS)
        .find_map(|i| {
            let code = Zeroizing::new(slot_key(seed, i));
            let pipe = ClientOptions::new()
                .security_qos_flags(0)
                .open(address(&code).ok()?)
                .inspect_err(|e| {
                    if e.raw_os_error() == Some(231) {
                        busy += 1;
                    }
                })
                .ok()?;
            Some((pipe, code))
        })
        .ok_or(if busy == SLOTS {
            ErrorKind::WouldBlock
        } else {
            ErrorKind::NotConnected
        })?;
    timeout(HANDSHAKE, authenticate(&mut client, &code, false)).await??;
    drop(code);
    // Dedicated threads prevent blocked stdio from pinning the async runtime
    // during shutdown. Backpressure limits queues in both directions.
    let (tx, mut incoming) = mpsc::channel(2);
    let (out, rx) = mpsc::channel(1);
    std::thread::Builder::new().spawn(move || read_stdio(input, tx))?;
    std::thread::Builder::new().spawn(move || write_stdio(output, rx))?;
    let (reader, mut writer) = tokio::io::split(client);
    let upload = async {
        while let Some(bytes) = incoming.recv().await {
            let eof = bytes.is_empty();
            send_line::<MAX_LINE>(&mut writer, bytes).await?;
            if eof {
                return std::future::pending::<io::Result<()>>().await;
            }
        }
        Err(ErrorKind::BrokenPipe.into())
    };
    let download = async {
        let mut reader = BufReader::new(reader);
        loop {
            let mut bytes = Vec::new();
            read_line::<MAX_REPLY>(&mut reader, &mut bytes).await?;
            if bytes.is_empty() {
                return Ok(());
            }
            bytes.push(b'\n');
            let (ack, done) = oneshot::channel();
            out.send((bytes, ack))
                .await
                .map_err(|_| ErrorKind::BrokenPipe)?;
            timeout(WRITE, done)
                .await?
                .map_err(|_| ErrorKind::BrokenPipe)?;
        }
    };
    tokio::select! { result=upload=>result, result=download=>result }
}

pub(crate) fn bridge() {
    let result = (|| -> io::Result<()> {
        let code = load_seed().ok_or(ErrorKind::NotConnected)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(relay(&code))
    })();
    if let Err(err) = result
        && let Ok(mut out) = inherited(io::stderr())
    {
        let why = match err.kind() {
            ErrorKind::WouldBlock => {
                "SESSION_LIMIT: all 16 sessions are in use. Disconnect another session or wait for idle expiry."
            }
            ErrorKind::NotConnected => {
                "DESKTOP_UNAVAILABLE: open and unlock fdshell and enable MCP access."
            }
            _ => "SESSION_CLOSED: check desktop access and verify the outcome of pending commands.",
        };
        let _ = writeln!(
            out,
            "{why} Restart fdshell --mcp, initialize and call fdshell_connections. Do not replay commands automatically."
        );
    }
}
