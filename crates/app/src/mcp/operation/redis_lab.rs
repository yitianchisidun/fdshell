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
        if !error && matches!(name, "fdshell_redis_scan" | "fdshell_redis_read") {
            let coverage = &v["result"]["_meta"]["fdshell/coverage"];
            let data: Value =
                serde_json::from_str(v["result"]["content"][0]["text"].as_str().ok_or("text")?)?;
            assert_eq!(coverage["tool"], name);
            if !data["next"].is_null() {
                assert_eq!(coverage["status"], "more");
                let field = if name.ends_with("_read") {
                    "position"
                } else {
                    "cursor"
                };
                assert_eq!(coverage["next"][field], data["next"]);
            }
        }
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
#[test]
#[ignore = "empty disposable plaintext Redis on loopback"]
fn redis_mcp_plain() -> TestResult<()> {
    let mut p = Profile::new("redis");
    p.id = 81;
    p.name = "Redis test".into();
    p.host = "127.0.0.1".into();
    p.port = env::var("FDSHELL_REDIS_PLAIN_PORT")?.parse()?;
    p.database = "4".into();
    p.tls = false;
    p.protect = false;
    p.mcp_access = true;
    let secret = zeroize::Zeroizing::new(fs::read_to_string(env::var(
        "FDSHELL_REDIS_TEST_SECRET_FILE",
    )?)?);
    assert!(!secret.is_empty());
    p.set_password(&secret)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    rt.block_on(exercise(p, &secret, &rt))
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
    let secret = zeroize::Zeroizing::new(match env::var_os("FDSHELL_REDIS_TLS_PASS_FILE") {
        Some(path) => fs::read_to_string(path)?,
        None => env::var("FDSHELL_REDIS_TLS_PASS")?,
    });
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
    let started = std::time::Instant::now();
    let sample = crate::keys::sample::sample(p.clone(), None, "lab:".into(), 50, 3).await?;
    assert!(sample.exhausted);
    assert_eq!(sample.entries.len(), 1);
    assert_eq!(sample.entries[0].name, key);
    assert_eq!(sample.entries[0].kind, "string");
    assert!(sample.entries[0].ttl > 0);
    assert!(sample.entries[0].bytes > 0);
    eprintln!(
        "redis memory sample: {:?}, one matching key",
        started.elapsed()
    );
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
    let scan = json!({"prefix":key,"cursor":"0"});
    let page: Value = serde_json::from_str(&lab.call("fdshell_redis_scan", scan, false).await?)?;
    assert_eq!(page["db"], 4);
    assert_eq!(page["rows"].as_array().ok_or("rows")?.len(), 1);
    let read = json!({"key":key,"position":"0"});
    let detail: Value = serde_json::from_str(&lab.call("fdshell_redis_read", read, false).await?)?;
    assert_eq!(detail["value"], "after-canary");
    let after_reads = count(redis::cmd("INFO").arg("stats").query_async(c).await?)?;
    assert_eq!(before_reads, after_reads);
    eprintln!(
        "Redis DB4 warm PING, GET, SCAN, READ, new connections: {}",
        after_reads - before_reads
    );
    if env::var_os("FDSHELL_REDIS_8").is_some() {
        typed_keys(&mut lab, c, &key).await?;
    }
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
            lab.db.timing.begin();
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
            lab.db.timing.finish(name);
            for (source, mut values) in ["desktop submit/poll", "MCP with audit"]
                .into_iter()
                .zip(samples)
            {
                values.sort_unstable();
                eprintln!(
                    "Redis {} {name} {source} median {:?} p95 {:?} max {:?}",
                    if p.tls { "TLS" } else { "TCP" },
                    values[23],
                    values[45],
                    values[47]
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

async fn typed_keys(
    lab: &mut Lab,
    c: &mut redis::aio::MultiplexedConnection,
    key: &str,
) -> TestResult<()> {
    let hash = format!("{key}:hash");
    let list = format!("{key}:list");
    let set = format!("{key}:set");
    let zset = format!("{key}:zset");
    let stream = format!("{key}:stream");
    let mut fixture = redis::pipe();
    fixture.cmd("HSET").arg(&hash).arg("f").arg("old");
    fixture.cmd("EXPIRE").arg(&hash).arg(120);
    fixture
        .cmd("HEXPIRE")
        .arg(&hash)
        .arg(90)
        .arg("FIELDS")
        .arg(1)
        .arg("f");
    for i in 0..40 {
        fixture.cmd("HSET").arg(&hash).arg(format!("f{i}")).arg(i);
        fixture.cmd("RPUSH").arg(&list).arg(i);
        fixture.cmd("SADD").arg(&set).arg(i);
        fixture.cmd("ZADD").arg(&zset).arg(i).arg(i);
        fixture.cmd("XADD").arg(&stream).arg("*").arg("n").arg(i);
    }
    fixture.query_async::<()>(c).await?;
    let scan = json!({"prefix":key,"cursor":"0"});
    let page: Value = serde_json::from_str(&lab.call("fdshell_redis_scan", scan, false).await?)?;
    assert_eq!(page["db"], 4);
    assert_eq!(page["rows"].as_array().ok_or("rows")?.len(), 6);
    for (suffix, extra) in [
        (":list", json!({"expiry":"persistent"})),
        (":hash", json!({"maxTtl":130,"expiry":"expiring"})),
    ] {
        let mut q = extra;
        q["prefix"] = json!(key);
        q["filterText"] = json!(suffix);
        q["cursor"] = json!("0");
        let found: Value = serde_json::from_str(&lab.call("fdshell_redis_scan", q, false).await?)?;
        assert_eq!(found["rows"].as_array().ok_or("filtered")?.len(), 1);
        assert_eq!(found["rows"][0]["key"], format!("{key}{suffix}"));
    }
    for (name, kind) in [
        (key, "string"),
        (&hash, "hash"),
        (&list, "list"),
        (&set, "set"),
        (&zset, "zset"),
        (&stream, "stream"),
    ] {
        let scan = json!({"prefix":key,"cursor":"0","keyType":kind});
        let page: Value =
            serde_json::from_str(&lab.call("fdshell_redis_scan", scan, false).await?)?;
        assert_eq!(page["rows"].as_array().ok_or("rows")?.len(), 1);
        assert_eq!(page["rows"][0]["key"], name);
        assert_eq!(page["rows"][0]["type"], kind);
        assert!(page["next"].is_null());
        let mut pos = json!("0");
        let mut seen = 0;
        let mut fields = std::collections::HashSet::new();
        for _ in 0..4 {
            let arg = json!({"key":name,"position":pos});
            let result = lab.call("fdshell_redis_read", arg, false).await?;
            let page: Value = serde_json::from_str(&result)?;
            assert_eq!(page["type"], kind);
            if kind == "string" {
                assert_eq!(page["value"], "after-canary");
                break;
            }
            let rows = page["rows"].as_array().ok_or("members")?;
            if kind == "hash" {
                for row in rows {
                    let field = row["field"].as_str().ok_or("field name")?;
                    assert!(
                        fields.insert(field.to_owned()),
                        "duplicate on a stable hash"
                    );
                }
            }
            seen += rows.len();
            pos = page["next"].clone();
            if pos.is_null() {
                break;
            }
        }
        let expected = match kind {
            "hash" => 41,
            "string" => 0,
            _ => 40,
        };
        assert_eq!(seen, expected, "{kind}");
        assert!(pos.is_null() || kind == "string", "unfinished {kind} page");
    }
    let console = "fdshell_redis_console";
    let get = json!({"line":format!("HGET {hash} f")});
    let expiry = json!({"line":format!("PEXPIRETIME {hash}")});
    let deadline = lab.call(console, expiry.clone(), false).await?;
    let ttl = || {
        let mut cmd = redis::cmd("HPEXPIRETIME");
        cmd.arg(&hash).arg("FIELDS").arg(1).arg("f");
        cmd
    };
    let before = ttl().query_async::<Vec<i64>>(c).await?;
    let mut update = json!({"key":hash,"field":"f","expected":"old","value":"new","confirmKey":""});
    let hset = "fdshell_redis_hset";
    let review = lab.call(hset, update.clone(), false).await?;
    assert!(review.contains("preview"));
    assert_eq!(lab.call(console, get.clone(), false).await?, "old");
    update["confirmKey"] = json!(hash);
    assert_eq!(lab.call(hset, update.clone(), false).await?, "UPDATED 1");
    assert!(
        lab.call(hset, update.clone(), true)
            .await?
            .starts_with("PREVIEW_REQUIRED")
    );
    update["confirmKey"] = json!("");
    assert!(lab.call(hset, update, true).await?.starts_with("CONFLICT"));
    assert_eq!(lab.call(console, get, false).await?, "new");
    assert_eq!(lab.call(console, expiry.clone(), false).await?, deadline);
    assert_eq!(ttl().query_async::<Vec<i64>>(c).await?, before);
    let mut arg = json!({"key":hash,"keyType":"hash","deadlineMs":deadline,"seconds":"persist","confirmKey":""});
    let expire = "fdshell_redis_expire";
    let review = lab.call(expire, arg.clone(), false).await?;
    assert!(review.contains("preview"));
    arg["confirmKey"] = json!(hash);
    assert_eq!(lab.call(expire, arg.clone(), false).await?, "UPDATED 1");
    let conflict = lab.call(expire, arg.clone(), true).await?;
    assert!(conflict.starts_with("PREVIEW_REQUIRED"));
    arg["confirmKey"] = json!("");
    assert!(
        lab.call(expire, arg.clone(), true)
            .await?
            .starts_with("CONFLICT")
    );
    assert_eq!(lab.call(console, expiry, false).await?, "-1");
    arg["deadlineMs"] = json!("-1");
    arg["seconds"] = json!("90");
    assert!(
        lab.call(expire, arg.clone(), false)
            .await?
            .contains("preview")
    );
    arg["confirmKey"] = json!(hash);
    assert_eq!(lab.call(expire, arg, false).await?, "UPDATED 1");
    let remaining = redis::cmd("TTL").arg(&hash).query_async::<i64>(c).await?;
    assert!((1..=90).contains(&remaining));
    let deleted = redis::cmd("DEL")
        .arg(&[hash, list, set, zset, stream])
        .query_async::<usize>(c)
        .await?;
    assert_eq!(deleted, 5);
    sparse_scan(lab, c, key).await
}

async fn sparse_scan(
    lab: &mut Lab,
    c: &mut redis::aio::MultiplexedConnection,
    key: &str,
) -> TestResult<()> {
    let prefix = format!("{key}:a[*]");
    let wanted = format!("{prefix}:hash");
    let mut names = (0..96).map(|i| format!("{prefix}:{i}")).collect::<Vec<_>>();
    let mut fixture = redis::pipe();
    for name in &names {
        fixture.cmd("SET").arg(name).arg("x").arg("EX").arg(120);
    }
    for name in [wanted.clone(), format!("{key}:a*:outside")] {
        fixture.cmd("HSET").arg(&name).arg("f").arg("v");
        fixture.cmd("EXPIRE").arg(&name).arg(120);
        names.push(name);
    }
    fixture.query_async::<()>(c).await?;
    // Let the fixture finish growing its key dictionary before comparing
    // cursors. Rehashing can change a repeated SCAN reply between pages.
    let found = redis::cmd("EXISTS")
        .arg(&names)
        .query_async::<usize>(c)
        .await?;
    assert_eq!(found, names.len());
    let type_calls = |stats: String| -> TestResult<usize> {
        Ok(stats
            .lines()
            .find_map(|line| line.strip_prefix("cmdstat_type:calls="))
            .and_then(|s| s.split(',').next())
            .ok_or("TYPE stats")?
            .parse()?)
    };
    for filtered in [false, true] {
        let before = type_calls(
            redis::cmd("INFO")
                .arg("commandstats")
                .query_async(c)
                .await?,
        )?;
        let mut args = json!({"prefix":prefix,"cursor":"0"});
        if filtered {
            args["keyType"] = json!("hash");
        }
        let mut pages = 0;
        let mut empty = 0;
        let mut seen = std::collections::HashSet::new();
        loop {
            let output = lab.call("fdshell_redis_scan", args.clone(), false).await?;
            let page: Value = serde_json::from_str(&output)?;
            let rows = page["rows"].as_array().ok_or("rows")?;
            pages += 1;
            assert!(pages < 24);
            if rows.is_empty() && !page["next"].is_null() {
                empty += 1;
            }
            for row in rows {
                let name = row["key"].as_str().ok_or("key")?;
                assert!(name.starts_with(&prefix));
                if filtered {
                    assert_eq!(row["type"], "hash");
                    assert_eq!(name, wanted);
                }
                seen.insert(name.to_owned());
            }
            if page["next"].is_null() {
                break;
            }
            args["cursor"] = page["next"].clone();
        }
        let calls = type_calls(
            redis::cmd("INFO")
                .arg("commandstats")
                .query_async(c)
                .await?,
        )? - before;
        assert_eq!(seen.len(), if filtered { 1 } else { 97 });
        if filtered {
            assert!(empty > 0 && calls < 3);
        }
        eprintln!(
            "Redis filtered={filtered} pages={pages} nonterminalEmpty={empty} distinct={} TYPE={calls}",
            seen.len()
        );
    }
    let deleted = redis::cmd("DEL")
        .arg(&names)
        .query_async::<usize>(c)
        .await?;
    assert_eq!(deleted, names.len());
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
        assert!(session.decide(&prompt, Some((prompt.choices.clone(), 15))));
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
    parent.db.timing.begin();
    let mut tasks = tokio::task::JoinSet::new();
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(16));
    for mut client in clients {
        let args = json!({"key":key});
        let shared = barrier.clone();
        let read = async move {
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
        };
        if let Ok(ca) = wire::LOOPBACK_CA.try_with(Clone::clone) {
            tasks.spawn(wire::LOOPBACK_CA.scope(ca, read));
        } else {
            tasks.spawn(read);
        }
    }
    let mut times = Vec::new();
    while let Some(done) = tasks.join_next().await {
        times.extend(done??);
    }
    times.sort_unstable();
    assert_eq!(times.len(), 384);
    parent.db.timing.finish("parallel");
    assert_eq!(total()? - start_count, 768);
    eprintln!(
        "Redis GET 16 x 24, 768 durable events, median {:?} p95 {:?} max {:?}",
        times[191], times[364], times[383]
    );
    Ok(())
}
