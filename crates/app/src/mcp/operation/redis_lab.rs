//! Synthetic loopback only. No desktop processes or saved profiles.
use super::*;
use crate::{Profile, keys::wire, mcp::Peer};
use eframe::egui::Context;
use std::{env, fs};

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

struct Lab {
    peer: Peer,
    db: Journal,
    ctx: Context,
    access: Access,
    handle: Value,
    id: u64,
}

impl Lab {
    async fn call(&mut self, name: &str, command: Value, error: bool) -> TestResult<String> {
        self.id += 1;
        let mut args = json!({});
        if name != LIST {
            args["connectionId"] = self.handle.clone();
        }
        if !command.is_null() {
            args["command"] = command;
        }
        let packet = json!({"jsonrpc":"2.0","id":self.id,"method":"tools/call","params":{"name":name,"arguments":args}});
        let reply = self
            .peer
            .handle(&serde_json::to_vec(&packet)?)
            .ok_or("reply")?;
        assert!(self.db.persist(std::mem::take(&mut self.peer.queue)).await);
        let bytes = if let Some(req) = self.peer.wait.take() {
            req.complete(
                &self.db,
                reply,
                self.access.clone(),
                &self.peer.consent,
                &self.ctx,
            )
            .await
            .ok_or("incomplete call")?
        } else {
            reply
        };
        let v: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(v["id"], self.id);
        assert_eq!(
            v["result"]["isError"], error,
            "{name}: {}",
            v["result"]["content"][0]["text"]
        );
        Ok(v["result"]["content"][0]["text"]
            .as_str()
            .ok_or("text")?
            .to_owned())
    }
}

#[test]
#[ignore = "empty disposable TLS Redis, loopback only"]
fn redis_mcp_tls() -> TestResult<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    rt.block_on(check(&rt))
}
async fn check(rt: &tokio::runtime::Runtime) -> TestResult<()> {
    let mut p = Profile::new("redis");
    p.id = 81;
    p.name = "Redis test".into();
    p.host = "127.0.0.1".into();
    p.port = env::var("FDSHELL_REDIS_TLS_PORT")?.parse()?;
    p.database = "4".into();
    p.tls = true;
    p.protect = false;
    p.mcp_access = true;
    let secret = zeroize::Zeroizing::new(env::var("FDSHELL_REDIS_TLS_PASS")?);
    assert!(!secret.is_empty());
    p.set_password(&secret)?;
    let ca = tokio_native_tls::native_tls::Certificate::from_pem(&fs::read(env::var(
        "FDSHELL_REDIS_TLS_CA",
    )?)?)?;
    assert!(matches!(
        wire::connect(&p, &secret).await,
        Err(crate::adapter::TLS_FAILED)
    ));
    wire::LOOPBACK_CA
        .scope((p.port, ca), exercise(p.clone(), &secret, rt))
        .await?;
    assert!(matches!(
        wire::connect(&p, &secret).await,
        Err(crate::adapter::TLS_FAILED)
    ));
    Ok(())
}

async fn exercise(p: Profile, secret: &str, rt: &tokio::runtime::Runtime) -> TestResult<()> {
    let mut link = wire::connect(&p, secret).await?;
    let c = &mut link.inner;
    assert_eq!(redis::cmd("DBSIZE").query_async::<u64>(c).await?, 0);
    let suffix = getrandom::u64().map_err(|_| "random")?;
    let key = format!("lab:{suffix}");
    let other = format!("other:{suffix}");
    for k in [&key, &other] {
        let ack: String = redis::cmd("SET")
            .arg(k)
            .arg("before-canary")
            .arg("NX")
            .arg("EX")
            .arg(120)
            .query_async(c)
            .await?;
        assert_eq!(ack, "OK");
    }
    let before = redis::cmd("PEXPIRETIME")
        .arg(&key)
        .query_async::<i64>(c)
        .await?;
    assert!(before > 0);
    let (cursor, loaded): (u64, Vec<String>) = redis::cmd("SCAN")
        .arg(0)
        .arg("MATCH")
        .arg("lab:*")
        .arg("COUNT")
        .arg(50)
        .query_async(c)
        .await?;
    assert_eq!(cursor, 0);
    assert_eq!(loaded, std::slice::from_ref(&key));

    let ctx = Context::default();
    let root = env::temp_dir().join(format!("redis-mcp-{suffix}"));
    fs::create_dir(&root)?;
    let path = root.join("mcp-audit.sqlite3");
    let db = Journal::open(path.clone(), ctx.clone()).ok_or("journal")?;
    let access = Access::default();
    access.refresh(std::slice::from_ref(&p), |_| {
        Some(Stats::Redis(p.db_index(), loaded.len()))
    });
    let mut lab = attached(ctx, db, access).await?;
    let session = lab.peer.consent.clone();
    let summary = "fdshell_redis_summary";
    let inspect = "fdshell_redis_inspect";
    assert_eq!(lab.call(inspect, json!("PING"), false).await?, "PONG");
    assert_eq!(lab.call(inspect, json!("DBSIZE"), false).await?, "2");
    assert!(
        lab.call(inspect, json!("INFO"), true)
            .await?
            .starts_with("INVALID_ARGUMENTS")
    );
    let get = "fdshell_redis_get";
    let set = "fdshell_redis_set";
    let change = json!({"key":key,"expected":"before-canary","value":"after-canary"});
    assert_eq!(
        lab.call(get, json!({"key":key}), false).await?,
        "before-canary"
    );
    assert_eq!(lab.call(set, change.clone(), false).await?, "UPDATED 1");
    assert!(lab.call(set, change, true).await?.starts_with("CONFLICT"));
    assert_eq!(
        lab.call(get, json!({"key":key}), false).await?,
        "after-canary"
    );
    let after = redis::cmd("PEXPIRETIME")
        .arg(&key)
        .query_async::<i64>(c)
        .await?;
    let ttl = redis::cmd("PTTL").arg(&key).query_async::<i64>(c).await?;
    assert_eq!(before, after);
    assert!((1..=120000).contains(&ttl));
    lab.access.refresh(std::slice::from_ref(&p), |_| None);
    assert!(
        lab.call(summary, Value::Null, true)
            .await?
            .starts_with("METRICS_UNAVAILABLE")
    );
    let rows = lab
        .db
        .page(None, "", None, String::new())
        .recv_timeout(Duration::from_secs(3))?
        .ok_or("page")?
        .0;
    for name in [
        "fdshell_redis_summary()",
        "fdshell_redis_inspect(PING)",
        "fdshell_redis_inspect(DBSIZE)",
        "fdshell_redis_get(…)",
        "fdshell_redis_set(…)",
    ] {
        assert!(
            rows.iter().any(|(_, r)| r.command == Some(name)
                && r.ok
                && matches!(r.action, "工具调用" | "执行完成")),
            "{name}"
        );
    }
    assert!(
        rows.iter()
            .any(|(_, r)| r.command == Some("fdshell_redis_set(…)") && !r.ok)
    );
    for item in fs::read_dir(&root)? {
        let item = item?;
        if !item
            .file_name()
            .to_string_lossy()
            .starts_with("mcp-audit.sqlite3")
        {
            continue;
        }
        let bytes = fs::read(item.path())?;
        for sample in [key.as_str(), "before-canary", "after-canary", secret] {
            assert!(!bytes.windows(sample.len()).any(|v| v == sample.as_bytes()));
        }
    }
    eprintln!(
        "Redis MCP DB 4, DBSIZE 2, loaded 1, expiry delta {} ms, PTTL {ttl} ms, {} audit rows",
        after - before,
        rows.len()
    );
    let count = |info: String| -> TestResult<u64> {
        Ok(info
            .lines()
            .find_map(|line| line.strip_prefix("total_connections_received:"))
            .ok_or("stats")?
            .parse()?)
    };
    let before_reads = count(redis::cmd("INFO").arg("stats").query_async(c).await?)?;
    assert_eq!(lab.call(inspect, json!("PING"), false).await?, "PONG");
    assert_eq!(
        lab.call(get, json!({"key":key}), false).await?,
        "after-canary"
    );
    let after_reads = count(redis::cmd("INFO").arg("stats").query_async(c).await?)?;
    assert_eq!(before_reads, after_reads);
    if env::var_os("FDSHELL_MCP_TIMING").is_some() {
        let mut console = crate::keys::console::Console::default();
        console.start_warm(wire::connect(&p, secret).await?);
        for (cmd, expected, name, input) in [
            ("PING".to_owned(), "PONG", inspect, json!("PING")),
            (
                format!("GET {key}"),
                "after-canary",
                get,
                json!({"key":key}),
            ),
        ] {
            let mut samples = [Vec::new(), Vec::new()];
            for _ in 0..48 {
                cmd.clone_into(&mut console.text);
                let t = Instant::now();
                console.submit(&p, &lab.ctx, rt);
                console.wait_for_reply().await?;
                let _ = console.poll(&lab.ctx, false);
                samples[0].push(t.elapsed());
                assert!(console.error.is_none());
                assert_eq!(
                    console.lines.back().ok_or("no reply")?.reply.as_str(),
                    expected
                );
                let t = Instant::now();
                assert_eq!(lab.call(name, input.clone(), false).await?, expected);
                samples[1].push(t.elapsed());
            }
            for (source, mut values) in ["desktop submit/poll", "MCP with audit"]
                .into_iter()
                .zip(samples)
            {
                values.sort_unstable();
                eprintln!(
                    "Redis TLS {name} {source} median {:?} p95 {:?} max {:?}",
                    values[23], values[45], values[47]
                );
            }
        }
    }
    let grant = session.live().into_iter().next().ok_or("missing grant")?;
    assert!(session.revoke(p.id, grant.id, false));
    assert!(
        lab.call(inspect, json!("PING"), true)
            .await?
            .starts_with("ACCESS_DENIED")
    );
    if env::var_os("FDSHELL_MCP_TIMING").is_some() {
        lab.access.refresh(std::slice::from_ref(&p), |_| {
            Some(Stats::Redis(p.db_index(), loaded.len()))
        });
        concurrent_reads(&lab, &key).await?;
    }
    let deleted = redis::cmd("DEL")
        .arg(&key)
        .arg(&other)
        .query_async::<u64>(c)
        .await?;
    assert_eq!(deleted, 2);
    drop(lab);
    for _ in 0..50 {
        if fs::remove_file(&path).is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let _ = fs::remove_file(root.join("mcp-session.bin"));
    fs::remove_dir(root)?;
    Ok(())
}

async fn attached(ctx: Context, db: Journal, access: Access) -> TestResult<Lab> {
    let mut lab = Lab {
        peer: Peer::default(),
        ctx,
        db,
        access,
        handle: Value::Null,
        id: 1,
    };
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"codex","version":"1"},"capabilities":{}}});
    lab.peer.handle(&serde_json::to_vec(&init)?).ok_or("init")?;
    assert!(
        lab.peer
            .handle(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none()
    );
    let list: Value = serde_json::from_str(&lab.call(LIST, Value::Null, false).await?)?;
    lab.handle = list["connections"][0]["connectionId"].clone();
    assert!(lab.handle.is_string());
    let session = lab.peer.consent.clone();
    let approve = async {
        let prompt = session.pending().ok_or("missing prompt")?;
        assert_eq!(prompt.need, Scope::Snapshot);
        assert!(session.decide(
            &prompt,
            Some((
                vec![Scope::Snapshot, Scope::Inspect, Scope::Get, Scope::Set],
                15
            ))
        ));
        Ok::<_, &'static str>(())
    };
    let summary = "fdshell_redis_summary";
    let (result, granted) = tokio::join!(biased;lab.call(summary,Value::Null,false),approve);
    granted?;
    assert_eq!(
        serde_json::from_str::<Value>(&result?)?,
        json!({"scope":"desktop_batch","db":4,"loadedKeys":1})
    );
    Ok(lab)
}

async fn concurrent_reads(parent: &Lab, key: &str) -> TestResult<()> {
    // Independent peers, one desktop journal, no shared grants or Redis sockets.
    let mut clients = Vec::new();
    for _ in 0..16 {
        let mut client =
            attached(parent.ctx.clone(), parent.db.clone(), parent.access.clone()).await?;
        assert_eq!(
            client
                .call("fdshell_redis_inspect", json!("PING"), false)
                .await?,
            "PONG"
        );
        clients.push(client);
    }
    let total = || -> TestResult<usize> {
        Ok(parent
            .db
            .page(None, "", None, String::new())
            .recv_timeout(Duration::from_secs(4))?
            .ok_or("audit")?
            .1)
    };
    let start_count = total()?;
    let mut tasks = tokio::task::JoinSet::new();
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(16));
    for mut client in clients {
        let args = json!({"key":key});
        let shared = barrier.clone();
        let ca = wire::LOOPBACK_CA.with(Clone::clone);
        tasks.spawn(wire::LOOPBACK_CA.scope(ca, async move {
            let mut times = Vec::new();
            shared.wait().await;
            for _ in 0..24 {
                let start = Instant::now();
                let answer = client
                    .call("fdshell_redis_get", args.clone(), false)
                    .await
                    .map_err(|e| e.to_string())?;
                times.push(start.elapsed());
                assert_eq!(answer, "after-canary");
            }
            Ok::<_, String>(times)
        }));
    }
    let mut times = Vec::new();
    while let Some(done) = tasks.join_next().await {
        times.extend(done??);
    }
    times.sort_unstable();
    assert_eq!(times.len(), 384);
    assert_eq!(total()? - start_count, 768);
    eprintln!(
        "Redis GET 16 x 24, 768 durable events, median {:?} p95 {:?} max {:?}",
        times[191], times[364], times[383]
    );
    Ok(())
}
