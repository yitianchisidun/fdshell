//! One local MCP attachment. No profile, credential store or tool access in the bridge.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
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

// A sealed credential identifies ONE configuration on this Windows account.
// Its public key, never the account, application label or session ID, indexes
// grants. The attestation is outside JSON-RPC and cannot be set by a tool.
pub(crate) const PAIR_ENV: &str = "FDSHELL_PAIRED_CONFIG";
pub(crate) const PAIR_CONTEXT: &[u8] = b"fdshell/config-key/v1";
pub(crate) const PAIR_MARKER: &[u8; 8] = b"FDSKEY01";
pub(crate) fn transcript(client: &[u8; 16], server: &[u8; 16]) -> Vec<u8> {
    [PAIR_CONTEXT, client, server].concat()
}

fn credential() -> io::Result<Option<SigningKey>> {
    let Some(blob) = std::env::var_os(PAIR_ENV) else {
        return Ok(None);
    };
    let invalid = || io::Error::from(ErrorKind::PermissionDenied);
    let text = blob
        .to_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .ok_or_else(invalid)?;
    let encrypted = URL_SAFE_NO_PAD.decode(text).map_err(|_| invalid())?;
    let seed = Zeroizing::new(
        windows_dpapi::decrypt_data(&encrypted, windows_dpapi::Scope::User, Some(PAIR_CONTEXT))
            .map_err(|_| invalid())?,
    );
    SigningKey::try_from(seed.as_slice())
        .map(Some)
        .map_err(|_| invalid())
}

// Bind both proofs to fresh nonces, with separate roles to prevent reflection.
// The code and these binary handshake frames never appear on MCP stdio.
pub(crate) async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    code: &str,
    server_side: bool,
    paired: bool,
) -> io::Result<([u8; 16], [u8; 16])> {
    let (ours, theirs) = if server_side {
        (b"server", b"client")
    } else {
        (b"client", b"server")
    };
    let mut local = random()?;
    if paired && !server_side {
        local[..8].copy_from_slice(PAIR_MARKER);
    }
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
        .map_err(|_| ErrorKind::PermissionDenied)?;
    Ok((*client, *server))
}

async fn authenticate_client<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    code: &str,
    key: Option<&SigningKey>,
) -> io::Result<()> {
    let (client, server) = exchange(stream, code, false, key.is_some()).await?;
    if let Some(key) = key {
        let tag = key.sign(&transcript(&client, &server));
        stream.write_all(key.verifying_key().as_bytes()).await?;
        stream.write_all(&tag.to_bytes()).await?;
        // An old server or a failed attestation must never fall back to an
        // unpaired session. No client data has been forwarded at this point.
        if stream.read_u8().await? != 1 {
            return Err(ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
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

enum Input {
    Request(Vec<u8>),
    Reject(Value),
    Eof,
}
fn read_stdio(file: File, tx: mpsc::Sender<Input>) -> io::Result<()> {
    let mut input = io::BufReader::new(file);
    loop {
        let mut line = Vec::new();
        let size = input
            .by_ref()
            .take((MAX_REPLY + 2) as u64)
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            let _ = tx.blocking_send(Input::Eof);
            return Ok(());
        }
        // Keep a bounded prefix solely to correlate an oversize frame's id.
        // Never dispatch a prefix, or mistake a trailing fragment for a request.
        let packet = if !line.ends_with(b"\n") {
            input.skip_until(b'\n')?;
            Input::Reject(Value::Null)
        } else if strip_line::<MAX_LINE>(&mut line).is_err() {
            let id = serde_json::from_slice::<Value>(&line)
                .ok()
                .and_then(|mut v| valid_id(&v["id"]).then(|| v["id"].take()))
                .unwrap_or_default();
            Input::Reject(id)
        } else if line.is_empty() {
            continue;
        } else {
            Input::Request(line)
        };
        if tx.blocking_send(packet).is_err() {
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
type Pipe = BufReader<tokio::net::windows::named_pipe::NamedPipeClient>;

async fn connect(seed: &str) -> io::Result<Pipe> {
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
    let key = credential()?;
    timeout(
        HANDSHAKE,
        authenticate_client(&mut client, &code, key.as_ref()),
    )
    .await??;
    drop(code);
    Ok(BufReader::new(client))
}

// Reattach only the protocol handshake, never request bodies, handles or
// grants. A fresh desktop peer always allocates a fresh session number.
#[derive(Default)]
struct Handshake {
    init: Option<Value>,
    initialized: bool,
    modern: Option<[u8; 32]>,
}

pub(crate) const MODERN: &str = "2026-07-28";

// Both the desktop peer and the standalone bridge validate discovery before
// remembering an identity. The offline catalogue never issues a cursor.
pub(crate) fn validate_request(packet: &Value) -> Result<Option<[u8; 32]>, Value> {
    let id = &packet["id"];
    if packet["jsonrpc"] != "2.0" || !packet["method"].is_string() || !valid_id(id) {
        return Err(
            json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid request"}}),
        );
    }
    let method = packet["method"].as_str().unwrap_or_default();
    let params = &packet["params"];
    let invalid = || json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"Invalid request parameters."}});
    if packet.get("params").is_some_and(|p| !p.is_object())
        || params.get("_meta").is_some_and(|m| !m.is_object())
        || (matches!(
            method,
            "tools/list" | "resources/list" | "resources/templates/list"
        ) && params.get("cursor").is_some())
    {
        return Err(invalid());
    }
    let meta = &params["_meta"];
    let Some(version) = meta.get("io.modelcontextprotocol/protocolVersion") else {
        return if method == "server/discover" {
            Err(invalid())
        } else {
            Ok(None)
        };
    };
    if version != MODERN {
        return Err(
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32022,"message":"Unsupported protocol version","data":{"supported":[MODERN,"2025-11-25"],"requested":version.as_str().unwrap_or_default()}}}),
        );
    }
    let info = &meta["io.modelcontextprotocol/clientInfo"];
    if !info["name"].is_string()
        || !info["version"].is_string()
        || !meta["io.modelcontextprotocol/clientCapabilities"].is_object()
        || method == "initialize"
    {
        return Err(invalid());
    }
    Ok(Some(Sha256::digest(info.to_string().as_bytes()).into()))
}

impl Handshake {
    fn observe(&mut self, packet: &Value, identity: Option<[u8; 32]>) -> bool {
        let params = &packet["params"];
        if let Some(identity) = identity {
            return self.init.is_none() && self.modern.get_or_insert(identity) == &identity;
        }
        if self.modern.is_some() && packet.get("id").is_some() {
            return false;
        }
        if packet["method"] == "initialize"
            && self.init.is_none()
            && valid_id(&packet["id"])
            && params["protocolVersion"].is_string()
            && params["clientInfo"]["name"].is_string()
            && params.get("_meta").is_none_or(Value::is_object)
        {
            self.init = Some(
                json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":params["protocolVersion"],"capabilities":{},
                "clientInfo":{"name":params["clientInfo"]["name"],"version":"1"}}}),
            );
        }
        if packet["jsonrpc"] == "2.0"
            && packet["method"] == "notifications/initialized"
            && packet.get("id").is_none()
            && self.init.is_some()
        {
            self.initialized = true;
        }
        true
    }
    async fn attach(&self) -> io::Result<Pipe> {
        let seed = load_seed().ok_or(ErrorKind::NotConnected)?;
        let mut pipe = connect(&seed).await?;
        if let Some(init) = &self.init {
            send_line::<MAX_LINE>(pipe.get_mut(), init.to_string().into_bytes()).await?;
            let mut line = Vec::new();
            timeout(HANDSHAKE, read_line::<MAX_REPLY>(&mut pipe, &mut line)).await??;
            let ack: Value = serde_json::from_slice(&line)?;
            if ack["id"] != 0 || !ack["result"]["protocolVersion"].is_string() {
                return Err(ErrorKind::InvalidData.into());
            }
            if self.initialized {
                send_line::<MAX_LINE>(
                    pipe.get_mut(),
                    br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_vec(),
                )
                .await?;
            }
        }
        Ok(pipe)
    }
}

fn valid_id(id: &Value) -> bool {
    id.is_i64() || id.is_u64() || id.as_str().is_some_and(|s| s.len() <= 128)
}
const UNAVAILABLE: &str = "DESKTOP_UNAVAILABLE: open and unlock fdShell, enable MCP access, then call fdshell_connections. No request was sent.";
const LIMIT: &str = "SESSION_LIMIT: 16 active sessions. Close an unused session in fdShell, then call fdshell_connections.";
const LOST: &str = "OUTCOME_UNKNOWN: desktop connection closed in flight. Verify remote state before retrying. Call fdshell_connections for a fresh session.";
const CLOSED: &str = "SESSION_CLOSED: call fdshell_connections to get fresh handles and request access. No operation was sent.";
pub(crate) fn complete(method: &str, result: &mut Value) {
    result["resultType"] = json!("complete");
    if matches!(
        method,
        "server/discover"
            | "tools/list"
            | "resources/list"
            | "resources/templates/list"
            | "resources/read"
    ) {
        result["ttlMs"] = json!(0);
        result["cacheScope"] = json!("private");
    }
    result["_meta"] = json!({"io.modelcontextprotocol/serverInfo":{"name":"fdshell","version":env!("CARGO_PKG_VERSION")}});
}

fn failure(id: &Value, tool: bool, reason: &str, modern: bool) -> Value {
    let mut response = if tool {
        json!({"jsonrpc":"2.0","id":id,"result":{"isError":true,
            "structuredContent":{"code":reason.split(':').next(),"automaticRetry":false,
            "nextAction":if reason==LOST {"verify_outcome"}else if reason==CLOSED {"fdshell_connections"}else{"check_desktop"}},
            "content":[{"type":"text","text":reason}]}})
    } else {
        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":reason}})
    };
    if modern && tool {
        complete("tools/call", &mut response["result"]);
    }
    response
}
fn standby(packet: &Value, handshake: &Handshake, why: &str) -> Value {
    let id = &packet["id"];
    let method = packet["method"].as_str().unwrap_or_default();
    let modern = handshake.modern.is_some();
    let mut result = match method {
        "initialize" if handshake.init.is_some() && !handshake.initialized => {
            let v = packet["params"]["protocolVersion"]
                .as_str()
                .unwrap_or_default();
            let version = match v {
                "2024-11-05" | "2025-03-26" | "2025-06-18" => v,
                _ => "2025-11-25",
            };
            json!({"protocolVersion":version,"capabilities":{"tools":{},"resources":{}},
              "serverInfo":{"name":"fdshell","version":env!("CARGO_PKG_VERSION")},"instructions":why})
        }
        "server/discover" if modern => {
            json!({"supportedVersions":[MODERN,"2025-11-25"],"capabilities":{"tools":{},"resources":{}},"instructions":why})
        }
        "tools/list" if modern || handshake.initialized => {
            // A client may discover tools only once, before the desktop is
            // unlocked. Ship the same public schemas, never connection data.
            // The desktop remains the only authority for every tool call.
            let Ok(tools) = serde_json::from_str::<Value>(include_str!("tools.json")) else {
                return failure(id, false, "TOOL_CATALOG_UNAVAILABLE", modern);
            };
            json!({"tools":tools})
        }
        "ping" => json!({}),
        "resources/list" if modern || handshake.initialized => json!({"resources":[]}),
        "resources/templates/list" if modern || handshake.initialized => {
            json!({"resourceTemplates":[]})
        }
        _ => return failure(id, method == "tools/call", why, modern),
    };
    if modern {
        complete(method, &mut result);
    }
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

async fn emit(out: &mpsc::Sender<Output>, mut bytes: Vec<u8>) -> io::Result<()> {
    bytes.push(b'\n');
    let (ack, done) = oneshot::channel();
    out.send((bytes, ack))
        .await
        .map_err(|_| ErrorKind::BrokenPipe)?;
    timeout(WRITE, done)
        .await?
        .map_err(|_| ErrorKind::BrokenPipe.into())
}

// Keep the same stdio process alive even if a desktop slot goes away.
// read_until is cancellation safe when the same buffer and budget are reused.
async fn next_line(pipe: &mut Option<Pipe>, line: &mut Vec<u8>) -> io::Result<()> {
    let Some(pipe) = pipe else {
        return std::future::pending().await;
    };
    pipe.take((MAX_REPLY + 2 - line.len()) as u64)
        .read_until(b'\n', line)
        .await?;
    strip_line::<MAX_REPLY>(line)
}

enum Event {
    Desktop(io::Result<()>),
    Client(Option<Input>),
}

async fn relay() -> io::Result<()> {
    let input = inherited(io::stdin())?;
    let output = inherited(io::stdout())?;
    // Dedicated threads prevent blocked stdio from pinning the async runtime
    // during shutdown. Backpressure limits queues in both directions.
    let (tx, mut incoming) = mpsc::channel(2);
    let (out, rx) = mpsc::channel(1);
    std::thread::Builder::new().spawn(move || read_stdio(input, tx))?;
    std::thread::Builder::new().spawn(move || write_stdio(output, rx))?;
    let mut handshake = Handshake::default();
    let mut pipe: Option<Pipe> = None;
    let mut pending: Vec<(Value, bool)> = Vec::new();
    let mut partial = Vec::new();
    let mut closed = false;
    loop {
        let event = tokio::select! {
            biased;
            result = next_line(&mut pipe, &mut partial) => Event::Desktop(result),
            input = incoming.recv() => Event::Client(input),
        };
        match event {
            Event::Desktop(result) => {
                if result.is_ok() && !partial.is_empty() {
                    let msg: Value = serde_json::from_slice(&partial)?;
                    if let Some(id) = msg.get("id")
                        && let Some(i) = pending.iter().position(|(key, _)| key == id)
                    {
                        pending.swap_remove(i);
                    }
                    if msg["method"] != "notifications/message"
                        || !msg["params"]["data"]
                            .as_str()
                            .is_some_and(|s| s.starts_with("SESSION_EXPIRED:"))
                    {
                        emit(&out, std::mem::take(&mut partial)).await?;
                        continue;
                    }
                }
            }
            Event::Client(bytes) => {
                let bytes = match bytes {
                    None => return Ok(()),
                    Some(Input::Request(bytes)) => bytes,
                    Some(Input::Reject(id)) => {
                        let error = json!({"jsonrpc":"2.0","id":id,"error":{"code":-32600,"message":"INVALID_FRAME: send a single UTF-8 line up to 16 KiB. Request not dispatched."}});
                        emit(&out, error.to_string().into_bytes()).await?;
                        continue;
                    }
                    Some(Input::Eof) => {
                        if let Some(online) = &mut pipe {
                            let _ = send_line::<MAX_LINE>(online.get_mut(), Vec::new()).await;
                            let _ = timeout(HANDSHAKE, next_line(&mut pipe, &mut partial)).await;
                        }
                        return Ok(());
                    }
                };
                let Ok(packet) = serde_json::from_slice::<Value>(&bytes) else {
                    emit(&out,br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Malformed JSON"}}"#.to_vec()).await?;
                    continue;
                };
                let method = packet["method"].as_str().unwrap_or_default();
                let id = &packet["id"];
                let identity = if packet.get("id").is_some()
                    || packet["jsonrpc"] != "2.0"
                    || !packet["method"].is_string()
                {
                    match validate_request(&packet) {
                        Ok(identity) => identity,
                        Err(error) => {
                            emit(&out, error.to_string().into_bytes()).await?;
                            continue;
                        }
                    }
                } else {
                    None
                };
                let call = method == "tools/call";
                let name = packet["params"]["name"].as_str().unwrap_or_default();
                let mut reason = CLOSED;
                // After disconnect only explicit discovery can open a new slot.
                // Pings and cached business operations cannot undo a disconnect.
                let discover = matches!(method, "initialize" | "server/discover" | "tools/list")
                    || (call && name == "fdshell_connections");
                if pipe.is_none() && packet.get("id").is_some() && (!closed || discover) {
                    match handshake.attach().await {
                        Ok(online) => {
                            pipe = Some(online);
                            closed = false;
                        }
                        Err(err) => {
                            reason = if err.kind() == ErrorKind::PermissionDenied {
                                "PAIRING_FAILED: verify the local Windows account and replace the paired configuration in fdShell. No operation was sent."
                            } else if err.kind() == ErrorKind::WouldBlock {
                                LIMIT
                            } else {
                                UNAVAILABLE
                            }
                        }
                    }
                }
                if !handshake.observe(&packet, identity) {
                    if valid_id(id) {
                        emit(&out,json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"Changed client identity. Reconnect."}}).to_string().into_bytes()).await?;
                    }
                    continue;
                }
                let Some(online) = pipe.as_mut() else {
                    if valid_id(id) {
                        emit(
                            &out,
                            standby(&packet, &handshake, reason)
                                .to_string()
                                .into_bytes(),
                        )
                        .await?;
                    }
                    continue;
                };
                if method == "notifications/cancelled"
                    && packet.get("id").is_none()
                    && packet["params"].get("reason").is_none_or(Value::is_string)
                {
                    pending
                        .retain(|(id, is_tool)| !*is_tool || id != &packet["params"]["requestId"]);
                }
                if valid_id(id) {
                    if pending.iter().any(|(key, _)| key == id) {
                        emit(&out,br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Duplicate in-flight request id."}}"#.to_vec()).await?;
                        continue;
                    }
                    if pending.len() >= 64 {
                        emit(
                            &out,
                            failure(
                                id,
                                false,
                                "RATE_LIMIT: request not dispatched.",
                                handshake.modern.is_some(),
                            )
                            .to_string()
                            .into_bytes(),
                        )
                        .await?;
                        continue;
                    }
                    pending.push((id.clone(), call));
                }
                if send_line::<MAX_LINE>(online.get_mut(), bytes).await.is_ok() {
                    continue;
                }
            }
        }
        pipe = None;
        partial.clear();
        closed = true;
        for (id, tool) in pending.drain(..) {
            emit(
                &out,
                failure(&id, tool, LOST, handshake.modern.is_some())
                    .to_string()
                    .into_bytes(),
            )
            .await?;
        }
    }
}

pub(crate) fn bridge() {
    let result = (|| -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(relay())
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
