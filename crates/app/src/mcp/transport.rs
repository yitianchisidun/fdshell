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
    net::windows::named_pipe::{ClientOptions, ServerOptions},
    sync::{mpsc, oneshot},
    time::{Instant, timeout},
};
use zeroize::Zeroizing;

const MAX_LINE: usize = 16 * 1024;
// Complete tool schemas can exceed the inbound request budget. Keep both
// directions bounded, without increasing the limit for client input.
pub(super) const MAX_REPLY: usize = 64 * 1024;
pub(super) const SLOTS: usize = 16;
pub(super) const IDLE: Duration = Duration::from_secs(30 * 60);
const HANDSHAKE: Duration = Duration::from_secs(3);

const WRITE: Duration = Duration::from_secs(10);
const RATE: u32 = 64;

fn random() -> io::Result<[u8; 16]> {
    let mut value = [0; 16];
    getrandom::fill(&mut value).map_err(|_| ErrorKind::Other)?;
    Ok(value)
}

// The desktop is the only writer (Vault lock). Rotate the private pipe seed
// on every startup. Client configuration contains no capability or credential.
const BINDING: &[u8] = b"fdshell/mcp/v2";
const FILE: &str = "mcp-session.bin";

pub(super) fn publish(root: &std::path::Path) -> Option<Zeroizing<String>> {
    let seed = Zeroizing::new(pair_code()?);
    let blob =
        windows_dpapi::encrypt_data(seed.as_bytes(), windows_dpapi::Scope::User, Some(BINDING))
            .ok()?;
    let tmp = root.join(format!("mcp-{}.tmp", pair_code()?));
    let mut f = File::create_new(&tmp).ok()?;
    f.write_all(&blob).ok()?;
    drop(f);
    std::fs::rename(tmp, root.join(FILE)).ok()?;
    Some(seed)
}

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

pub(super) fn slot_key(seed: &str, slot: usize) -> String {
    let digest = Sha256::new()
        .chain_update(b"fdshell-slot")
        .chain_update(seed.as_bytes())
        .chain_update([slot as u8])
        .finalize();
    let mut key = [0; 16];
    key.copy_from_slice(&digest[..16]);
    format!("{:032x}", u128::from_be_bytes(key))
}

pub(super) fn pair_code() -> Option<String> {
    Some(format!("{:032x}", u128::from_be_bytes(random().ok()?)))
}

// Named pipes are enumerable. Publish only a digest, never the capability itself.
fn address(code: &str) -> io::Result<String> {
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
async fn authenticate<S: AsyncRead + AsyncWrite + Unpin>(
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
fn strip_line<const LIMIT: usize>(line: &mut Vec<u8>) -> io::Result<()> {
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

async fn read_line<const LIMIT: usize>(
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

async fn send_line<const LIMIT: usize>(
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

// Only a matching, well-formed cancellation can stop a tool request.
// Never trust the free-form reason or carry it into the audit trail.
fn tool_id(frame: &[u8]) -> Option<serde_json::Value> {
    classify(frame).0
}
fn classify(frame: &[u8]) -> (Option<serde_json::Value>, bool) {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(frame) else {
        return (None, false);
    };
    let id = &v["id"];
    let tool = (v["jsonrpc"] == "2.0"
        && v["method"] == "tools/call"
        && (id.is_i64() || id.is_u64() || id.as_str().is_some_and(|s| s.len() <= 128)))
    .then(|| id.clone());
    let used = tool.is_some() && v["params"]["name"] != "fdshell_status"
        || (v["jsonrpc"] == "2.0"
            && v["method"] == "resources/read"
            && v["params"]["uri"] == "fdshell://session/summary"
            && !id.is_null());
    (tool, used)
}

fn cancellation(frame: &[u8]) -> Option<serde_json::Value> {
    let v = serde_json::from_slice::<serde_json::Value>(frame).ok()?;
    let params = &v["params"];
    if v["jsonrpc"] != "2.0"
        || v["method"] != "notifications/cancelled"
        || v.get("id").is_some()
        || params.get("reason").is_some_and(|s| !s.is_string())
    {
        return None;
    }
    params.get("requestId").cloned().filter(|id| !id.is_null())
}

pub(super) async fn serve<F: std::future::Future<Output = Option<Vec<u8>>> + Send>(
    code: String,
    handler: impl FnMut(Vec<u8>) -> F + Send,
) {
    serve_with_idle(code, handler, IDLE).await
}
async fn serve_with_idle<F: std::future::Future<Output = Option<Vec<u8>>> + Send>(
    code: String,
    mut handler: impl FnMut(Vec<u8>) -> F + Send,
    idle: Duration,
) {
    let code = Zeroizing::new(code);
    let Ok(path) = address(&code) else {
        return;
    };
    let Ok(mut server) = ServerOptions::new()
        .first_pipe_instance(true)
        .max_instances(1)
        .reject_remote_clients(true)
        .create(path)
    else {
        return;
    };
    if server.connect().await.is_err()
        || !matches!(
            timeout(HANDSHAKE, authenticate(&mut server, &code, true)).await,
            Ok(Ok(()))
        )
    {
        return;
    }
    drop(code);
    let mut pipe = BufReader::new(server);
    let mut line = Vec::with_capacity(MAX_LINE + 2);
    let mut window = Instant::now();
    let mut count = 0;
    let mut queue = std::collections::VecDeque::new();
    let mut expires = Instant::now() + idle;
    loop {
        if let Some(next) = queue.pop_front() {
            line = next;
        } else {
            match tokio::time::timeout_at(expires, read_line::<MAX_LINE>(&mut pipe, &mut line))
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return,
                Err(_) => {
                    let msg = serde_json::json!({"jsonrpc":"2.0","method":"notifications/message","params":{"level":"warning","data":"SESSION_EXPIRED: idle timeout. Restart fdshell --mcp, initialize a new session and call fdshell_connections. Never replay operations automatically."}});
                    let _ =
                        send_line::<MAX_REPLY>(pipe.get_mut(), msg.to_string().into_bytes()).await;
                    line.clear();
                }
            }
        }
        // A private empty frame means stdin closed. Keep the pipe open until
        // the bridge has drained every earlier reply or its write timeout fires.
        if line.is_empty() {
            if send_line::<MAX_REPLY>(pipe.get_mut(), Vec::new())
                .await
                .is_ok()
            {
                let _ = timeout(WRITE, pipe.read_u8()).await;
            }
            return;
        }
        if window.elapsed() >= Duration::from_secs(1) {
            window = Instant::now();
            count = 0;
        }
        count += 1;
        if count > RATE {
            return;
        }
        let (active, used) = classify(&line);
        if used {
            expires = Instant::now() + idle;
        }
        let response = handler(std::mem::take(&mut line));
        tokio::pin!(response);
        // An operation may be in progress. EOF or cancellation must invalidate it.
        // Preserve pipelined messages, including any partially read frame.
        let mut next = Vec::new();
        let reply = loop {
            let mut limited = (&mut pipe).take((MAX_LINE + 2 - next.len()) as u64);
            tokio::select! {
                biased;
                reply=&mut response=>break reply,
                read=limited.read_until(b'\n',&mut next)=>{
                    if read.is_err() || strip_line::<MAX_LINE>(&mut next).is_err() || next.is_empty(){return;}
                    if let Some(cancel)=cancellation(&next) {
                        count+=1;
                        if count>RATE{return;}
                        if active.as_ref()==Some(&cancel){next.clear();break None;}
                        if let Some(pos)=queue.iter().position(|msg:&Vec<u8>|tool_id(msg).as_ref()==Some(&cancel)){
                            queue.remove(pos);
                        }
                        next.clear();
                        continue;
                    }
                    if queue.len()>=16{return;}
                    queue.push_back(std::mem::take(&mut next));
                }
            }
        };
        if let Some(reply) = reply
            && (reply.is_empty() || send_line::<MAX_REPLY>(pipe.get_mut(), reply).await.is_err())
        {
            return;
        }
        if !next.is_empty() {
            if !matches!(
                tokio::time::timeout_at(
                    expires,
                    (&mut pipe)
                        .take((MAX_LINE + 2 - next.len()) as u64)
                        .read_until(b'\n', &mut next)
                )
                .await,
                Ok(Ok(_))
            ) || strip_line::<MAX_LINE>(&mut next).is_err()
            {
                return;
            }
            queue.push_back(next);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    async fn connect(path: &str) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
        timeout(HANDSHAKE, async {
            loop {
                match ClientOptions::new().security_qos_flags(0).open(path) {
                    Err(e) if e.kind() == ErrorKind::NotFound => tokio::task::yield_now().await,
                    result => return result,
                }
            }
        })
        .await?
    }

    #[test]
    fn cancellation_only_targets_tool_requests() {
        let id = tool_id(br#"{"jsonrpc":"2.0","method":"tools/call","id":"one"}"#);
        assert!(id.is_some());
        assert_eq!(id,cancellation(br#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"one"}}"#));
        assert!(cancellation(br#"{"jsonrpc":"2.0","method":"notifications/cancelled","id":7,"params":{"requestId":"one"}}"#).is_none());
        assert!(tool_id(br#"{"jsonrpc":"2.0","method":"initialize","id":"one"}"#).is_none());
    }
    #[tokio::test]
    async fn idle_disconnect_ignores_pings() -> io::Result<()> {
        assert_eq!(IDLE, Duration::from_secs(1800));
        assert_eq!(SLOTS, 16);
        let code = pair_code().ok_or(ErrorKind::InvalidData)?;
        let path = address(&code)?;
        let task = tokio::spawn(serve_with_idle(
            code.clone(),
            |_| async { Some(b"ok".to_vec()) },
            Duration::from_millis(400),
        ));
        let mut client = connect(&path).await?;
        authenticate(&mut client, &code, false).await?;
        let mut pipe = BufReader::new(client);
        let mut line = Vec::new();
        for _ in 0..12 {
            send_line::<MAX_LINE>(
                pipe.get_mut(),
                br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_vec(),
            )
            .await?;
            timeout(HANDSHAKE, read_line::<MAX_LINE>(&mut pipe, &mut line)).await??;
            if String::from_utf8_lossy(&line).contains("SESSION_EXPIRED") {
                drop(pipe);
                timeout(HANDSHAKE, task).await??;
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(65)).await;
        }
        Err(ErrorKind::TimedOut.into())
    }
    #[tokio::test]
    async fn local_pipe_authentication_and_exclusive_use() -> io::Result<()> {
        let code = pair_code().ok_or(ErrorKind::Other)?;
        let path = address(&code)?;
        assert!(!path.contains(&code));
        let task = tokio::spawn(serve(code.clone(), |line| async move {
            if line == b"notify" {
                None
            } else {
                Some(line.to_vec())
            }
        }));
        let mut client = connect(&path).await?;
        timeout(HANDSHAKE, authenticate(&mut client, &code, false)).await??;
        assert!(
            ClientOptions::new()
                .security_qos_flags(0)
                .open(&path)
                .is_err()
        );
        client.write_all(b"notify\nok\r\n").await?;
        let mut reply = [0; 3];
        timeout(HANDSHAKE, client.read_exact(&mut reply)).await??;
        assert_eq!(&reply, b"ok\n");
        drop(client);
        timeout(HANDSHAKE, task).await??;
        assert!(
            ClientOptions::new()
                .security_qos_flags(0)
                .open(path)
                .is_err()
        );
        Ok(())
    }
    #[tokio::test]
    async fn pipe_name_alone_cannot_authorize() -> io::Result<()> {
        let code = pair_code().ok_or(ErrorKind::Other)?;
        let path = address(&code)?;
        let calls = Arc::new(AtomicU32::new(0));
        let seen = calls.clone();
        let task = tokio::spawn(serve(code, move |_| {
            seen.fetch_add(1, Ordering::Relaxed);
            async { None }
        }));
        let mut client = connect(&path).await?;
        client.write_all(&[0; 48]).await?;
        let _ = client.write_all(b"invalid\n").await;
        timeout(HANDSHAKE, task).await??;
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        Ok(())
    }
    #[tokio::test]
    async fn abort_during_handshake_releases_pipe() -> io::Result<()> {
        let code = pair_code().ok_or(ErrorKind::Other)?;
        let path = address(&code)?;
        let task = tokio::spawn(serve(code, |_| async { None }));
        let mut client = connect(&path).await?;
        let mut nonce = [0; 16];
        timeout(HANDSHAKE, client.read_exact(&mut nonce)).await??;
        task.abort();
        assert!(matches!(task.await, Err(e) if e.is_cancelled()));
        assert!(timeout(HANDSHAKE, client.read_u8()).await?.is_err());
        Ok(())
    }
    #[tokio::test]
    async fn mismatched_pairing_rejected_by_both_sides() {
        let (mut a, mut b) = tokio::io::duplex(128);
        let (server, client) = tokio::join!(
            authenticate(&mut a, "a", true),
            authenticate(&mut b, "b", false)
        );
        assert!(server.is_err() && client.is_err());
    }
    #[tokio::test]
    async fn bounded_frames() {
        let mut line = Vec::new();
        for (len, allowed) in [(MAX_LINE, true), (MAX_LINE + 1, false)] {
            let mut frame = vec![b'a'; len];
            frame.extend_from_slice(b"\r\n");
            assert_eq!(
                read_line::<MAX_LINE>(&mut frame.as_slice(), &mut line)
                    .await
                    .is_ok(),
                allowed
            );
            assert!(line.len() <= MAX_LINE + 2);
        }
        assert!(
            read_line::<MAX_LINE>(&mut b"partial".as_slice(), &mut line)
                .await
                .is_err()
        );
        assert!(address("../secret").is_err());
    }
}
