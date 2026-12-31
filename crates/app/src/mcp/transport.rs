//! Desktop-only pipe server, authentication seed owner and request dispatcher.
mod dispatch;
#[cfg(test)]
mod lab;
#[path = "wire.rs"]
mod wire;
use std::{fs::File, io::Write, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::windows::named_pipe::ServerOptions,
    time::{Instant, timeout},
};
use wire::{BINDING, FILE, HANDSHAKE, MAX_LINE, WRITE, address, random, send_line, strip_line};
pub(crate) use wire::{MAX_REPLY, MODERN, SLOTS, bridge, complete, slot_key, validate_request};
use zeroize::Zeroizing;

pub(super) const IDLE: Duration = Duration::from_secs(30 * 60);
const RATE: u32 = 64;
const WINDOW: Duration = Duration::from_secs(1);

// Reject excess work *before* dispatch. Bound even error replies for a
// continuously flooding peer. No replay, grant, or idle extension on rejection.
fn limited_reply(line: &[u8]) -> Option<Vec<u8>> {
    let v: serde_json::Value = serde_json::from_slice(line).ok()?;
    let id = &v["id"];
    (v["jsonrpc"] == "2.0" && v["method"].is_string()
        && (id.is_i64() || id.is_u64() || id.as_str().is_some_and(|s|s.len()<=128)))
        .then(||serde_json::json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,
            "message":"RATE_LIMIT: request not dispatched. Pause for one second. Do not replay writes automatically."}}).to_string().into_bytes())
}

// The desktop is the only writer (Vault lock). Rotate the private pipe seed
// on every startup. The optional per-config key is independent of this startup seed.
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

pub(super) fn pair_code() -> Option<String> {
    Some(format!("{:032x}", u128::from_be_bytes(random().ok()?)))
}

#[cfg(test)]
fn paired_config() -> Option<(String, String)> {
    let (key, sealed) = new_pair()?;
    Some((super::consent::fingerprint(&key), sealed))
}
pub(super) fn new_pair() -> Option<([u8; 32], String)> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::SigningKey;
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *seed).ok()?;
    let key = SigningKey::from_bytes(&seed);
    let sealed =
        windows_dpapi::encrypt_data(&*seed, windows_dpapi::Scope::User, Some(wire::PAIR_CONTEXT))
            .ok()?;
    Some((
        key.verifying_key().to_bytes(),
        URL_SAFE_NO_PAD.encode(sealed),
    ))
}
pub(super) use wire::PAIR_ENV;

async fn accept_identity<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: &mut S,
    code: &str,
    accepts: impl FnOnce(&[u8; 32]) -> bool,
) -> std::io::Result<Option<[u8; 32]>> {
    use ed25519_dalek::{Signature, VerifyingKey};
    use tokio::io::AsyncWriteExt;
    let (client, server) = wire::exchange(stream, code, true, false).await?;
    if !client.starts_with(wire::PAIR_MARKER) {
        return Ok(None);
    }
    let mut key = [0; 32];
    let mut tag = [0; 64];
    stream.read_exact(&mut key).await?;
    stream.read_exact(&mut tag).await?;
    // The peer supplies the key. Only a strict, successful verification may
    // attach an identity, even when no saved grants exist yet.
    VerifyingKey::from_bytes(&key)
        .and_then(|vk| {
            vk.verify_strict(
                &wire::transcript(&client, &server),
                &Signature::from_bytes(&tag),
            )
        })
        .map_err(|_| std::io::ErrorKind::PermissionDenied)?;
    if !accepts(&key) {
        // Explicit rejection lets compatible bridges report PAIRING_FAILED before forwarding a request.
        stream.write_u8(0).await?;
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    stream.write_u8(1).await?;
    Ok(Some(key))
}
#[cfg(test)]
async fn authenticate<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: &mut S,
    code: &str,
    server: bool,
) -> std::io::Result<()> {
    wire::exchange(stream, code, server, false)
        .await
        .map(|_| ())
}
#[cfg(test)]
pub(super) async fn serve<F: std::future::Future<Output = Option<Vec<u8>>> + Send>(
    code: String,
    mut handler: impl FnMut(Vec<u8>) -> F + Send,
) {
    let _ = serve_attached(
        code,
        |_| true,
        |msg, _| handler(msg),
        IDLE,
        || Duration::ZERO,
    )
    .await;
}
pub(super) async fn serve_attached<F: std::future::Future<Output = Option<Vec<u8>>> + Send>(
    code: String,
    accepts: impl FnOnce(&[u8; 32]) -> bool + Send,
    mut dispatch: impl FnMut(Vec<u8>, Option<[u8; 32]>) -> F + Send,
    idle: Duration,
    keep: impl Fn() -> Duration + Send,
) -> &'static str {
    let code = Zeroizing::new(code);
    let Ok(path) = address(&code) else {
        return "通信中断";
    };
    let Ok(mut server) = ServerOptions::new()
        .first_pipe_instance(true)
        .max_instances(1)
        .reject_remote_clients(true)
        .create(path)
    else {
        return "通信中断";
    };
    if server.connect().await.is_err() {
        return "通信中断";
    }
    let Ok(Ok(key)) = timeout(HANDSHAKE, accept_identity(&mut server, &code, accepts)).await else {
        return "通信中断";
    };
    let mut handler = |bytes| dispatch(bytes, key);
    drop(code);
    let mut pipe = BufReader::new(server);
    let mut line = Vec::with_capacity(MAX_LINE + 2);
    let mut window = Instant::now();
    let mut count = 0;
    let mut work = dispatch::Dispatch::default();
    let mut expires = Instant::now() + idle;
    let mut reason = "客户端关闭输入";
    loop {
        work.start(&mut handler);
        // read_until is cancel safe. A completed reply must not discard a
        // partially received frame or reset its byte budget.
        let mut limited = (&mut pipe).take((MAX_LINE + 2 - line.len()) as u64);
        tokio::select! {
            biased;
            reply = work.completed() => {
                if let Some(bytes) = reply
                    && (bytes.is_empty() || send_line::<MAX_REPLY>(pipe.get_mut(), bytes).await.is_err())
                {
                    return "通信中断";
                }
                continue;
            }
            _ = tokio::time::sleep_until(expires) => {
                let left = keep();
                if !left.is_zero() {
                    expires = Instant::now() + left.min(idle);
                    continue;
                }
                reason="空闲会话已释放";
                let msg = serde_json::json!({"jsonrpc":"2.0","method":"notifications/message","params":{"level":"warning","data":"SESSION_EXPIRED: idle timeout. Call fdshell_connections to open a fresh session. Never replay operations automatically."}});
                let _ = send_line::<MAX_REPLY>(pipe.get_mut(), msg.to_string().into_bytes()).await;
                line.clear();
            }
            read = limited.read_until(b'\n', &mut line) => {
                if read.is_err() || strip_line::<MAX_LINE>(&mut line).is_err() {
                    return "通信中断";
                }
            }
        }
        if line.is_empty() {
            // A private empty frame signals stdin EOF. Drop all active and
            // queued requests *before* waiting for the bridge to drain.
            drop(work);
            if send_line::<MAX_REPLY>(pipe.get_mut(), Vec::new())
                .await
                .is_ok()
            {
                let _ = timeout(WRITE, pipe.read_u8()).await;
            }
            return reason;
        }
        if window.elapsed() >= WINDOW {
            window = Instant::now();
            count = 0;
        }
        count += 1;
        if count > RATE * 2 {
            return "请求过于频繁，已断开";
        }
        let frame = dispatch::Frame::parse(&line);
        if let Some(cancel) = frame.cancel {
            work.cancel(&cancel);
            line.clear();
            continue;
        }
        let response = if work.duplicate(&frame) {
            // Never send two replies with the same in-flight id.
            Some(br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Duplicate in-flight request id."}}"#.to_vec())
        } else if count > RATE || !work.accepts(&frame) {
            limited_reply(&line)
        } else {
            if frame.used {
                expires = Instant::now() + idle;
            }
            work.push(frame, std::mem::take(&mut line), &mut handler);
            continue;
        };
        if let Some(error) = response
            && send_line::<MAX_REPLY>(pipe.get_mut(), error).await.is_err()
        {
            return "通信中断";
        }
        line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dispatch::Frame;
    use std::io::{self, ErrorKind};
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };
    use tokio::{io::AsyncWriteExt, net::windows::named_pipe::ClientOptions};
    use wire::read_line;

    #[tokio::test]
    async fn invalid_config_proof_does_not_fall_back_to_anonymous() -> io::Result<()> {
        let (mut a, mut b) = tokio::io::duplex(512);
        let (result, sent) = tokio::join!(accept_identity(&mut a, "test", |_| true), async {
            wire::exchange(&mut b, "test", false, true).await?;
            b.write_all(&[0; 96]).await
        });
        sent?;
        assert!(matches!(result, Err(e) if e.kind()==ErrorKind::PermissionDenied));
        Ok(())
    }

    #[tokio::test]
    async fn paired_identity_requires_the_current_handshake() -> io::Result<()> {
        use ed25519_dalek::{Signer, SigningKey};
        let key = SigningKey::from_bytes(&[7; 32]);
        let public = key.verifying_key().to_bytes();
        let mut previous = None;
        for fresh in [true, false] {
            let (mut a, mut b) = tokio::io::duplex(512);
            let (result, sent) = tokio::join!(accept_identity(&mut a, "test", |_| true), async {
                let (client, server) = wire::exchange(&mut b, "test", false, true).await?;
                let proof = previous.get_or_insert_with(|| {
                    key.sign(&wire::transcript(&client, &server)).to_bytes()
                });
                b.write_all(&public).await?;
                b.write_all(proof).await
            });
            sent?;
            if fresh {
                assert_eq!(result?, Some(public));
            } else {
                assert!(matches!(result, Err(e) if e.kind()==ErrorKind::PermissionDenied));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn retired_pair_fails_before_dispatch() -> io::Result<()> {
        use ed25519_dalek::{Signer, SigningKey};
        let key = SigningKey::from_bytes(&[8; 32]);
        let (mut a, mut b) = tokio::io::duplex(512);
        let (server, client) = tokio::join!(
            accept_identity(&mut a, "test", |id| *id != key.verifying_key().to_bytes()),
            async {
                let (client, server) = wire::exchange(&mut b, "test", false, true).await?;
                b.write_all(key.verifying_key().as_bytes()).await?;
                b.write_all(&key.sign(&wire::transcript(&client, &server)).to_bytes())
                    .await?;
                b.read_u8().await
            }
        );
        assert!(matches!(server,Err(e) if e.kind()==ErrorKind::PermissionDenied));
        assert_eq!(client?, 0);
        Ok(())
    }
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
        let id = Frame::tool_id(br#"{"jsonrpc":"2.0","method":"tools/call","id":"one"}"#);
        assert!(id.is_some());
        assert_eq!(id,Frame::cancellation(br#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"one"}}"#));
        assert!(Frame::cancellation(br#"{"jsonrpc":"2.0","method":"notifications/cancelled","id":7,"params":{"requestId":"one"}}"#).is_none());
        assert!(Frame::tool_id(br#"{"jsonrpc":"2.0","method":"initialize","id":"one"}"#).is_none());
    }
    #[tokio::test]
    async fn burst_limit_does_not_dispatch_or_close_a_valid_session() -> io::Result<()> {
        let code = pair_code().ok_or(ErrorKind::InvalidData)?;
        let path = address(&code)?;
        let calls = Arc::new(AtomicU32::new(0));
        let counter = calls.clone();
        let task = tokio::spawn(serve(code.clone(), move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            async { Some(b"ok".to_vec()) }
        }));
        let mut client = connect(&path).await?;
        authenticate(&mut client, &code, false).await?;
        let mut pipe = BufReader::new(client);
        let mut line = Vec::new();
        let frame=br#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"never-echo"},"id":"burst"}"#;
        for i in 0..=RATE {
            send_line::<MAX_LINE>(pipe.get_mut(), frame.to_vec()).await?;
            timeout(HANDSHAKE, read_line::<MAX_LINE>(&mut pipe, &mut line)).await??;
            if i < RATE {
                assert_eq!(line, b"ok");
            }
        }
        let error: serde_json::Value = serde_json::from_slice(&line)?;
        assert_eq!(error["id"], "burst");
        assert_eq!(error["error"]["code"], -32000);
        assert!(!error.to_string().contains("never-echo"));
        assert_eq!(calls.load(Ordering::SeqCst), RATE);
        assert!(
            limited_reply(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none()
        );
        tokio::time::sleep(WINDOW).await;
        send_line::<MAX_LINE>(pipe.get_mut(), frame.to_vec()).await?;
        timeout(HANDSHAKE, read_line::<MAX_LINE>(&mut pipe, &mut line)).await??;
        assert_eq!(line, b"ok");
        assert_eq!(calls.load(Ordering::SeqCst), RATE + 1);
        drop(pipe);
        timeout(HANDSHAKE, task).await??;
        Ok(())
    }

    #[tokio::test]
    async fn partial_requests_id_collisions_and_disconnect_are_isolated() -> io::Result<()> {
        use serde_json::{Value, json};
        struct Guard(Arc<AtomicU32>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let code = pair_code().ok_or(ErrorKind::Other)?;
        let path = address(&code)?;
        let active = Arc::new(AtomicU32::new(0));
        let seen = active.clone();
        let task = tokio::spawn(serve(code.clone(), move |line| {
            let count = seen.clone();
            async move {
                let frame: Value = serde_json::from_slice(&line).ok()?;
                if frame["method"] == "tools/call" {
                    count.fetch_add(1, Ordering::SeqCst);
                    let _guard = Guard(count);
                    std::future::pending::<()>().await;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
                Some(frame["id"].to_string().into_bytes())
            }
        }));
        let mut client = connect(&path).await?;
        authenticate(&mut client, &code, false).await?;
        let mut pipe = BufReader::new(client);
        let mut line = Vec::new();
        let msg = json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"fdshell_mqtt_shared"}});
        for id in [json!(1), json!("1"), json!(1)] {
            let mut f = msg.clone();
            f["id"] = id;
            send_line::<MAX_LINE>(pipe.get_mut(), f.to_string().into_bytes()).await?;
        }
        timeout(HANDSHAKE, read_line::<MAX_REPLY>(&mut pipe, &mut line)).await??;
        let err: Value = serde_json::from_slice(&line)?;
        assert!(err["id"].is_null());
        assert_eq!(err["error"]["code"], -32600);
        assert_eq!(active.load(Ordering::SeqCst), 2);
        let ping = br#"{"jsonrpc":"2.0","method":"ping","id":2}"#;
        send_line::<MAX_LINE>(pipe.get_mut(), ping.to_vec()).await?;
        let cancel =
            br#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#;
        pipe.get_mut().write_all(&cancel[..30]).await?;
        timeout(HANDSHAKE, read_line::<MAX_REPLY>(&mut pipe, &mut line)).await??;
        assert_eq!(line, b"2");
        send_line::<MAX_LINE>(pipe.get_mut(), cancel[30..].to_vec()).await?;
        send_line::<MAX_LINE>(pipe.get_mut(), ping.to_vec()).await?;
        timeout(HANDSHAKE, read_line::<MAX_REPLY>(&mut pipe, &mut line)).await??;
        assert_eq!(line, b"2");
        assert_eq!(active.load(Ordering::SeqCst), 1);
        drop(pipe);
        timeout(HANDSHAKE, task).await??;
        assert_eq!(active.load(Ordering::SeqCst), 0);
        Ok(())
    }

    #[tokio::test]
    async fn idle_disconnect_ignores_pings() -> io::Result<()> {
        assert_eq!(IDLE, Duration::from_secs(1800));
        assert_eq!(SLOTS, 16);
        let code = pair_code().ok_or(ErrorKind::InvalidData)?;
        let path = address(&code)?;
        let started = Instant::now();
        let task = tokio::spawn(serve_attached(
            code.clone(),
            |_| true,
            |_, _| async { Some(b"ok".to_vec()) },
            Duration::from_millis(130),
            move || Duration::from_millis(420).saturating_sub(started.elapsed()),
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
                assert!(started.elapsed() >= Duration::from_millis(420));
                drop(pipe);
                assert_eq!(timeout(HANDSHAKE, task).await??, "空闲会话已释放");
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
