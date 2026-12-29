//! Real stdio companion -> authenticated Windows pipe -> desktop endpoint.
//! Only run with an isolated PG cluster, broker and empty scratch directory.
use super::*;
use crate::{
    Profile,
    mcp::{Endpoint, consent, journal::Journal, operation::Access},
};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Stdio};
use tokio::{
    process::{ChildStdin, ChildStdout, Command},
    time::sleep,
};

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Client {
    tx: ChildStdin,
    rx: BufReader<ChildStdout>,
}
impl Client {
    async fn write(&mut self, frame: Value) -> Check {
        send_line::<MAX_LINE>(&mut self.tx, serde_json::to_vec(&frame)?).await?;
        Ok(())
    }
    async fn call(&mut self, id: u64, name: &str, args: Value) -> Check {
        self.write(json!({"jsonrpc":"2.0","method":"tools/call","id":id,"params":{"name":name,"arguments":args}})).await
    }
    async fn next(&mut self) -> Check<Value> {
        let mut bytes = Vec::new();
        timeout(
            Duration::from_secs(7),
            wire::read_line::<MAX_REPLY>(&mut self.rx, &mut bytes),
        )
        .await??;
        Ok(serde_json::from_slice(&bytes)?)
    }
    async fn reply(&mut self, id: u64, ok: bool) -> Check<String> {
        let v = self.next().await?;
        assert_eq!(v["id"], id, "{v}");
        result(&v, ok)
    }
    async fn list(&mut self, id: u64) -> Check<Value> {
        self.call(id, "fdshell_connections", json!({})).await?;
        Ok(serde_json::from_str(&self.reply(id, true).await?)?)
    }
}
fn result(v: &Value, ok: bool) -> Check<String> {
    assert_eq!(v["result"]["isError"], !ok, "{v}");
    Ok(v["result"]["content"][0]["text"]
        .as_str()
        .ok_or("content")?
        .to_owned())
}

async fn decide(session: &consent::Session, p: &Profile, allow: bool) -> Check {
    let prompt = timeout(HANDSHAKE, async {
        loop {
            if let Some(v) = session.pending() {
                return v;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert_eq!(prompt.target, p.id);
    assert!(session.decide(&prompt, allow.then(|| (consent::options(p), 60))));
    Ok(())
}

#[test]
#[ignore = "fresh disposable loopback Mosquitto + PostgreSQL and an empty temporary directory"]
fn loopback_concurrent_stdio() -> Check {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    rt.block_on(run(&rt))
}
async fn run(rt: &tokio::runtime::Runtime) -> Check {
    let dir = PathBuf::from(std::env::var("FDSHELL_PIPE_FIXTURE")?);
    let root = dir.join("fdshell");
    std::fs::create_dir(&root)?;
    let ctx = eframe::egui::Context::default();
    let db = Journal::open(root.join("mcp-audit.sqlite3"), ctx.clone()).ok_or("journal")?;
    timeout(HANDSHAKE, async {
        while db.seed.get().is_none() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    let mut broker = Profile::new("mqtt");
    let mut pg = Profile::new("postgres");
    for (i, p) in [&mut broker, &mut pg].into_iter().enumerate() {
        p.id = i as u64 + 1;
        p.host = "127.0.0.1".into();
        p.name = format!("test-target-{i}");
        p.port = std::env::var(["FDSHELL_PIPE_MQTT", "FDSHELL_PIPE_PG"][i])?.parse()?;
        p.mcp_access = true;
        p.protect = false;
        p.tls = false;
    }
    pg.database = "postgres".into();
    pg.user = "fixture".into();
    let access = Access::default();
    access.refresh(&[broker.clone(), pg.clone()], |_| None);
    let mut server = Endpoint::default();
    let code = slot_key(db.seed.get().ok_or("seed")?, 0);
    server.start(rt, &ctx, db.clone(), code, access);
    sleep(Duration::from_millis(75)).await;
    let mut child = Command::new(std::env::var("FDSHELL_PIPE_BRIDGE")?)
        .arg("--mcp")
        .kill_on_drop(true)
        .env("LOCALAPPDATA", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut c = Client {
        tx: child.stdin.take().ok_or("stdin")?,
        rx: BufReader::new(child.stdout.take().ok_or("stdout")?),
    };
    c.write(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"codex","version":"1"}}})).await?;
    assert_eq!(c.next().await?["id"], 1);
    c.write(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await?;
    let list = c.list(2).await?;
    let mqtt = &list["connections"][0]["connectionId"];
    let sql = &list["connections"][1]["connectionId"];
    assert!(mqtt.is_string() && sql.is_string(), "{list}");
    let (_, session) = server.session().ok_or("session")?;
    let normal = json!({"connectionId":mqtt,"command":{"filter":"qa/live","qos":"1"}});
    let shared =
        json!({"connectionId":mqtt,"command":{"filter":"qa/live","group":"local","qos":"1"}});
    let publish = json!({"connectionId":mqtt,"command":{"topic":"qa/live","payload":"message-one","qos":"1"}});
    let clock = json!({"connectionId":sql,"command":"time"});

    // Concurrent requests requiring different scopes must share the first
    // decision without replacing the dialog or implicitly approving writes.
    c.call(3, "fdshell_mqtt_subscribe", normal.clone()).await?;
    c.call(4, "fdshell_mqtt_publish", publish.clone()).await?;
    let pending = c.list(5).await?;
    assert_eq!(
        pending["connections"][0]["authorization"]["status"],
        "pending"
    );
    decide(&session, &broker, false).await?;
    let mut rejected = vec![];
    for _ in 0..2 {
        let v = c.next().await?;
        rejected.push(v["id"].as_u64().ok_or("id")?);
        assert!(result(&v, false)?.starts_with("ACCESS_DENIED"));
    }
    rejected.sort_unstable();
    assert_eq!(rejected, [3, 4]);
    c.call(6, "fdshell_mqtt_publish", publish.clone()).await?;
    assert!(c.reply(6, false).await?.starts_with("ACCESS_DENIED"));
    assert_eq!(
        c.list(7).await?["connections"][0]["authorization"]["status"],
        "blocked"
    );
    let id = session.live().first().ok_or("blocked")?.id;
    assert!(session.revoke(broker.id, id, true));
    c.call(8, "fdshell_sql_inspect", clock.clone()).await?;
    decide(&session, &pg, true).await?;
    assert!(!c.reply(8, true).await?.is_empty());

    let start = Instant::now();
    c.call(10, "fdshell_mqtt_subscribe", normal.clone()).await?;
    c.call(11, "fdshell_mqtt_shared", shared.clone()).await?;
    decide(&session, &broker, true).await?;
    sleep(Duration::from_millis(480)).await;
    let sent = Instant::now();
    c.call(12, "fdshell_mqtt_publish", publish).await?;
    let mut received = Vec::new();
    for _ in 0..3 {
        let v = c.next().await?;
        let id = v["id"].as_u64().ok_or("id")?;
        received.push(id);
        let text = result(&v, true)?;
        if id == 12 {
            assert_eq!(text, "BROKER_ACK");
        } else {
            assert_eq!(
                serde_json::from_str::<Value>(&text)?["payload"],
                "message-one"
            );
        }
    }
    println!(
        "MQTT live ordinary + shared + QoS1 non-retained: replies={received:?} total={:?} after_publish={:?}",
        start.elapsed(),
        sent.elapsed()
    );
    received.sort_unstable();
    assert_eq!(received, [10, 11, 12]);
    assert!(sent.elapsed() < Duration::from_secs(2));

    // Replicate a four-second empty window with intervening actual SQL
    // time queries and status calls in this same authenticated session.
    let silent = Instant::now();
    c.call(20, "fdshell_mqtt_subscribe", normal.clone()).await?;
    sleep(Duration::from_millis(440)).await;
    let mut sql_ms = Vec::new();
    let mut status_ms = Vec::new();
    for id in 0..10 {
        let at = Instant::now();
        c.call(30 + id, "fdshell_sql_inspect", clock.clone())
            .await?;
        assert!(!c.reply(30 + id, true).await?.is_empty());
        sql_ms.push(at.elapsed().as_micros());
        let at = Instant::now();
        c.call(40 + id, "fdshell_status", json!({})).await?;
        assert!(c.reply(40 + id, true).await?.contains("connected"));
        status_ms.push(at.elapsed().as_micros());
    }
    assert!(silent.elapsed() < Duration::from_secs(3));
    assert!(c.reply(20, false).await?.starts_with("NO_MESSAGE"));
    println!(
        "silent window={:?} concurrent PG microseconds={sql_ms:?} status microseconds={status_ms:?}",
        silent.elapsed()
    );

    // A cancellation must only stop the matching subscription and leave
    // the session usable. Revocation must abort other active subscribers.
    c.call(50, "fdshell_mqtt_subscribe", normal).await?;
    c.call(51, "fdshell_mqtt_shared", shared).await?;
    sleep(Duration::from_millis(200)).await;
    c.write(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":50}}))
        .await?;
    c.call(52, "fdshell_status", json!({})).await?;
    c.reply(52, true).await?;
    let grant = session
        .live()
        .into_iter()
        .find(|v| v.target == broker.id)
        .ok_or("grant")?;
    assert!(session.revoke(broker.id, grant.id, false));
    let err = c.reply(51, false).await?;
    assert!(err.starts_with("ACCESS_"), "{err}");
    drop(c.tx);
    assert!(timeout(HANDSHAKE, child.wait()).await??.success());
    let (events, _) = db
        .page(None, "", None, String::new())
        .recv_timeout(HANDSHAKE)?
        .ok_or("audit")?;
    let count = |action: &str| events.iter().filter(|(_, e)| e.action == action).count();
    assert!(count("取消执行") >= 2);
    assert_eq!(count("按配置执行"), count("执行完成") + count("取消执行"));
    assert!(!db.failed());
    println!(
        "audit: started={} finished={} canceled={} denied={}",
        count("按配置执行"),
        count("执行完成"),
        count("取消执行"),
        count("拒绝调用")
    );
    Ok(())
}
