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
    let mut ssh = Profile::new("ssh");
    ssh.id = 3;
    ssh.host = "127.0.0.1".into();
    ssh.name = "test-target-ssh".into();
    ssh.user = "fixture".into();
    ssh.mcp_access = true;
    ssh.protect = false;
    access.refresh(&[broker.clone(), pg.clone(), ssh.clone()], |_| None);
    let mut server = Endpoint::default();
    let code = slot_key(db.seed.get().ok_or("seed")?, 0);
    let pairs = access.pairings().clone();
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
    assert_eq!(
        c.list(78).await?["connections"][0]["authorization"]["request"]["state"],
        "declined"
    );
    let id = session.live().first().ok_or("blocked")?.id;
    assert!(session.revoke(broker.id, id, true));
    // The real companion must expose capabilities before consent. An explicit
    // preflight grants only what the desktop approves, without executing SQL.
    let target = json!({"connectionId":sql});
    c.call(80, "fdshell_connections", target.clone()).await?;
    let caps: Value = serde_json::from_str(&c.reply(80, true).await?)?;
    assert_eq!(
        caps["capabilities"]["fdshell_sql_inspect"]["granted"],
        false
    );
    assert_eq!(caps["authorization"]["nextAction"], "call_intended_tool");
    assert_eq!(caps["approvalTool"], "fdshell_request_access");
    assert_eq!(caps["autoPrompt"], true);
    // A real read must not publish a reusable grant on this shared transport.
    c.call(180, "fdshell_sql_inspect", clock.clone()).await?;
    let prompt = timeout(HANDSHAKE, async {
        loop {
            if let Some(q) = session.pending() {
                break q;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert!(prompt.offers_once() && session.allow_once(&prompt));
    assert!(!c.reply(180, true).await?.is_empty());
    c.call(181, "fdshell_connections", target.clone()).await?;
    let after: Value = serde_json::from_str(&c.reply(181, true).await?)?;
    assert_eq!(
        after["capabilities"]["fdshell_sql_inspect"]["granted"],
        false
    );
    assert_eq!(after["authorization"]["status"], "unapproved");
    assert_eq!(
        after["authorization"]["request"]["state"],
        "one_shot_consumed"
    );
    assert!(session.live().iter().all(|g| g.target != pg.id));
    println!("one-time PostgreSQL read executed once, no reusable permission");
    let access = json!({"connectionId":sql, "tool":"fdshell_sql_inspect"});
    c.call(81, "fdshell_request_access", access.clone()).await?;
    decide(&session, &pg, true).await?;
    let granted: Value = serde_json::from_str(&c.reply(81, true).await?)?;
    assert_eq!(granted["executed"], false);
    assert_eq!(granted["authorization"]["status"], "granted");
    c.call(82, "fdshell_connections", target).await?;
    let caps: Value = serde_json::from_str(&c.reply(82, true).await?)?;
    assert_eq!(caps["capabilities"]["fdshell_sql_inspect"]["granted"], true);
    c.call(83, "fdshell_request_access", access).await?;
    let reused: Value = serde_json::from_str(&c.reply(83, true).await?)?;
    assert_eq!(reused["executed"], false);
    assert!(
        reused["authorization"]["remainingSeconds"]
            .as_u64()
            .ok_or("ttl")?
            <= granted["authorization"]["remainingSeconds"]
                .as_u64()
                .ok_or("ttl")?
    );
    c.call(8, "fdshell_sql_inspect", clock.clone()).await?;
    assert!(!c.reply(8, true).await?.is_empty());
    assert!(session.pending().is_none());
    println!("capabilities, preflight, reuse, SQL read: one approval, no extension");

    // A database-only wrapper never forwarded SSH. There must be no
    // approval ID or pending prompt until a real request reaches this peer.
    let before = c.list(84).await?;
    assert!(before["session"].is_string());
    assert_eq!(granted["session"], before["session"]);
    assert_eq!(
        before["connections"][1]["authorization"]["status"],
        "granted"
    );
    let file = &before["connections"][2];
    assert_eq!(
        file["authorization"]["request"],
        json!({"state":"no_request"})
    );
    assert_eq!(file["authorization"]["status"], "unapproved");
    let ask = json!({"connectionId":file["connectionId"],"tool":"fdshell_ssh_exec","preset":"pwd"});
    c.call(85, "fdshell_request_access", ask).await?;
    let pending = c.list(86).await?;
    let receipt = &pending["connections"][2]["authorization"]["request"];
    let prompt = session.pending().ok_or("SSH prompt")?;
    assert_eq!(receipt["state"], "pending");
    assert_eq!(receipt["approvalId"], prompt.id.to_string());
    assert_eq!(prompt.target, ssh.id);
    assert_eq!(prompt.need, consent::Scope::Command("pwd"));
    assert!(session.decide(&prompt, Some((vec![prompt.need], 15))));
    let approved: Value = serde_json::from_str(&c.reply(85, true).await?)?;
    assert_eq!(approved["session"], before["session"]);
    assert_eq!(approved["executed"], false);
    assert_eq!(approved["authorization"]["commands"], json!(["pwd"]));
    assert_eq!(
        approved["authorization"]["request"]["approvalId"],
        receipt["approvalId"]
    );
    assert!(session.revoke(ssh.id, prompt.id, false));
    let after = c.list(87).await?;
    assert_eq!(
        after["connections"][2]["authorization"]["request"]["state"],
        "revoked"
    );
    assert_eq!(
        after["connections"][1]["authorization"]["status"],
        "granted"
    );
    println!(
        "Same session: SQL grant preserved, missing SSH request, pending ID, preset grant, SSH revoke; no SSH execution"
    );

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
    paired_roundtrip(&server, &pairs, &dir, &clock).await?;
    let (mut events, total) = db
        .page(None, "", None, String::new())
        .recv_timeout(HANDSHAKE)?
        .ok_or("audit")?;
    // The newest page can contain only completed reads. Include the early
    // denials, without counting the lookahead row twice.
    let ceiling = events.first().ok_or("empty audit")?.0;
    events.truncate(crate::mcp::journal::PAGE);
    while events.len() < total {
        let cursor = crate::mcp::journal::Cursor {
            ceiling,
            skip: events.len(),
            total,
        };
        let (more, _) = db
            .page(Some(cursor), "", None, String::new())
            .recv_timeout(HANDSHAKE)?
            .ok_or("audit page")?;
        assert!(!more.is_empty());
        events.extend(more.into_iter().take(crate::mcp::journal::PAGE));
    }
    assert_eq!(events.len(), total);
    assert!(events.windows(2).all(|w| w[0].0 > w[1].0));
    let count = |action: &str| events.iter().filter(|(_, e)| e.action == action).count();
    assert_eq!(count("单次读取授权"), 1);
    assert_eq!(count("拒绝调用"), 4);
    assert_eq!(count("配对只读授权"), 1);
    assert_eq!(count("恢复配对只读"), 1);
    assert_eq!(count("取消执行"), 2);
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

async fn paired_roundtrip(
    server: &Endpoint,
    pairs: &consent::Pairings,
    dir: &std::path::Path,
    clock: &Value,
) -> Check {
    let (label, identity) = paired_config().ok_or("pairing")?;
    let (_, other) = paired_config().ok_or("other config")?;
    let mut previous = Value::Null;
    let mut original_id = 0;
    let mut left = Duration::MAX;
    for n in 0..5 {
        timeout(HANDSHAKE, async {
            while server.session().is_some() {
                sleep(Duration::from_millis(15)).await
            }
        })
        .await?;
        let mut cmd = Command::new(std::env::var("FDSHELL_PIPE_BRIDGE")?);
        cmd.arg("--mcp")
            .kill_on_drop(true)
            .env("LOCALAPPDATA", dir)
            .env_remove(PAIR_ENV)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if n != 1 {
            cmd.env(PAIR_ENV, if n == 2 { &other } else { &identity });
        }
        let mut child = cmd.spawn()?;
        let mut c = Client {
            tx: child.stdin.take().ok_or("stdin")?,
            rx: BufReader::new(child.stdout.take().ok_or("stdout")?),
        };
        c.write(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"codex","version":"1"}}})).await?;
        assert!(c.next().await?["result"]["protocolVersion"].is_string());
        c.write(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        let list = c.list(2).await?;
        let sql = &list["connections"][1];
        let handle = &sql["connectionId"];
        assert!(handle.is_string() && *handle != previous);
        let session = server.session().ok_or("paired attachment")?.1;
        let auth = &sql["authorization"];
        if n == 0 || n == 3 {
            assert_eq!(session.label().as_deref(), Some(label.as_str()));
            let mut args = clock.clone();
            args["connectionId"] = handle.clone();
            if n == 3 {
                assert_eq!(auth["request"]["restored"], true);
                assert_eq!(auth["access"], "readOnly");
                assert!(
                    auth["tools"]
                        .as_array()
                        .is_some_and(|a| !a.iter().any(|x| x == "fdshell_sql_manage"))
                );
                assert_eq!(session.live()[0].id, original_id);
                assert!(session.live()[0].left < left);
                c.call(3, "fdshell_sql_inspect", clock.clone()).await?;
                assert!(c.reply(3, false).await?.starts_with("CONNECTION_EXPIRED"));
            }
            c.call(4, "fdshell_sql_inspect", args).await?;
            if n == 0 {
                let q = timeout(HANDSHAKE, async {
                    loop {
                        if let Some(p) = session.pending() {
                            break p;
                        }
                        sleep(Duration::from_millis(10)).await
                    }
                })
                .await?;
                original_id = q.id;
                assert!(session.remember_read(&q, 15));
                left = session.live()[0].left;
            }
            assert!(!c.reply(4, true).await?.is_empty());
            assert!(session.pending().is_none());
        } else if n == 4 {
            assert_eq!(auth["status"], "blocked");
            assert_eq!(auth["request"]["state"], "revoked");
            assert!(pairs.change(original_id, true));
            assert_eq!(
                c.list(5).await?["connections"][1]["authorization"]["status"],
                "unapproved"
            );
        } else {
            assert_eq!(auth["status"], "unapproved");
            assert!(session.live().is_empty());
        }
        previous = handle.clone();
        drop(c.tx);
        assert!(timeout(HANDSHAKE, child.wait()).await??.success());
        if n == 3 {
            timeout(HANDSHAKE, async {
                while server.session().is_some() {
                    sleep(Duration::from_millis(15)).await
                }
            })
            .await?;
            assert!(pairs.change(original_id, false));
        }
    }
    println!(
        "PASS paired PG read across five fresh companion processes: same name, plain and other keys isolated, fresh handles, unchanged deadline, offline revoke"
    );
    Ok(())
}

// Each host runs its own MCP client and inherits only the fixture's temporary
// profile. Verify the actual pipe proof. A host can show "Connected" even
// when the bridge has only returned the disconnected tool catalogue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "installed Claude Code or WorkBuddy CLI, blank isolated profile"]
async fn installed_client() -> Check {
    use crate::mcp::{Hub, Peer};
    let dir = PathBuf::from(std::env::var("FDSHELL_PIPE_FIXTURE")?);
    assert_eq!(PathBuf::from(std::env::var("LOCALAPPDATA")?), dir);
    let root = dir.join("fdshell");
    std::fs::create_dir(&root)?;
    let seed = publish(&root).ok_or("seed")?;
    use crate::mcp::PairedClient;
    let wb = std::env::var("FDSHELL_WORKBUDDY_CLI").ok();
    let (label, config) = Hub::paired_config(if wb.is_some() {
        PairedClient::WorkBuddy
    } else {
        PairedClient::Json
    })
    .ok_or("config")?;
    let mut config: Value = serde_json::from_str(&config)?;
    let spec = &mut config["mcpServers"][if wb.is_some() {
        "fdshell-workbuddy"
    } else {
        "fdshell"
    }];
    spec["command"] = json!(std::env::var("FDSHELL_PIPE_BRIDGE")?);
    spec["env"]["LOCALAPPDATA"] = json!(dir);
    if wb.is_none() {
        let project = json!({"hasTrustDialogAccepted":true});
        config["projects"][dir.to_string_lossy().as_ref()] = project.clone();
        config["projects"][dir.to_string_lossy().replace('\\', "/")] = project;
    }
    let profile = if wb.is_some() {
        ".codebuddy/.mcp.json"
    } else {
        ".claude/.claude.json"
    };
    let out = dir.join(profile);
    std::fs::create_dir(out.parent().ok_or("profile")?)?;
    serde_json::to_writer(File::create_new(out)?, &config)?;
    let mut sessions = std::collections::BTreeSet::new();
    for _ in 0..2 {
        let mut peer = Peer::default();
        let mut identity = None;
        let listener = serve_attached(
            slot_key(&seed, 0),
            |_| true,
            |bytes, key| {
                let ret = peer.handle(&bytes);
                if peer.ready {
                    identity = key;
                }
                std::future::ready(ret)
            },
            IDLE,
            || Duration::ZERO,
        );
        let client = async {
            sleep(Duration::from_millis(90)).await;
            let mut cmd = if let Some(script) = &wb {
                let mut cmd = Command::new("node");
                cmd.arg(script);
                cmd
            } else {
                Command::new(std::env::var("FDSHELL_CLAUDE_EXE")?)
            };
            let result = cmd
                .current_dir(&dir)
                .args(["mcp", "list"])
                .kill_on_drop(true)
                .stdin(Stdio::null())
                .output()
                .await?;
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("Connected")
            );
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let (_, result) = timeout(Duration::from_secs(35), async {
            tokio::join!(listener, client)
        })
        .await?;
        result?;
        assert!(peer.ready);
        assert_eq!(
            peer.application,
            if wb.is_some() { "WorkBuddy" } else { "Claude" }
        );
        assert_eq!(consent::fingerprint(&identity.ok_or("no proof")?), label);
        assert!(sessions.insert(peer.client.clone()));
        println!(
            "PASS verified paired host {} in fresh session {}",
            peer.application,
            sessions.len()
        );
    }
    Ok(())
}

#[test]
#[ignore = "create disposable Codex fixture under the isolated test profile"]
fn codex_fixture() -> Check {
    let dir = PathBuf::from(std::env::var("FDSHELL_PIPE_FIXTURE")?);
    assert_eq!(PathBuf::from(std::env::var("LOCALAPPDATA")?), dir);
    let (_, config) =
        crate::mcp::Hub::paired_config(crate::mcp::PairedClient::Codex).ok_or("config")?;
    File::create_new(dir.join("fixture.toml"))?.write_all(config.as_bytes())?;
    Ok(())
}
