//! Desktop-only pipe server, authentication seed owner and request dispatcher.
#[path = "wire.rs"]
mod wire;
use std::{fs::File, io::Write, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::windows::named_pipe::ServerOptions,
    time::{Instant, timeout},
};
use wire::{
    BINDING, FILE, HANDSHAKE, MAX_LINE, WRITE, address, authenticate, random, read_line, send_line,
    strip_line,
};
pub(crate) use wire::{MAX_REPLY, SLOTS, bridge, slot_key};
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
// on every startup. Client configuration contains no capability or credential.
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
        if window.elapsed() >= WINDOW {
            window = Instant::now();
            count = 0;
        }
        count += 1;
        if count > RATE * 2 {
            return;
        }
        if count > RATE {
            if let Some(error) = limited_reply(&line)
                && send_line::<MAX_REPLY>(pipe.get_mut(), error).await.is_err()
            {
                return;
            }
            continue;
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
                        if window.elapsed() >= WINDOW {window=Instant::now();count=0;}
                        count+=1;
                        if count>RATE*2{return;}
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, ErrorKind};
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };
    use tokio::{io::AsyncWriteExt, net::windows::named_pipe::ClientOptions};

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
