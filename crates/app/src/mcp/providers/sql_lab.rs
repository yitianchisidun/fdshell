//! In-process JSON-RPC, scoped grants and audit on a private temporary journal.
use super::*;
use crate::mcp::{Peer, Stats, consent::Scope, journal::Journal, operation::Access};
use std::{fs, path::PathBuf, time::Duration};
type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
const SUMMARY: &str = "fdshell_sql_summary";

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        for _ in 0..100 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!self.0.exists(), "journal worker did not stop");
    }
}
pub(super) struct Client {
    peer: Peer,
    pub(super) access: Access,
    ctx: eframe::egui::Context,
    db: Journal,
    _dir: Temp,
    id: u32,
}
impl Client {
    pub(super) fn open() -> Check<Self> {
        let path = std::env::temp_dir().join(format!(
            "fdshell-sql-{:016x}",
            getrandom::u64().map_err(|_| "rand")?
        ));
        fs::create_dir(&path)?;
        let dir = Temp(path);
        let ctx = eframe::egui::Context::default();
        let db = Journal::open(dir.0.join("mcp-audit.sqlite3"), ctx.clone()).ok_or("journal")?;
        let mut peer = Peer::default();
        let init = json!({
            "jsonrpc":"2.0","method":"initialize","id":0,
            "params":{"protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"lab","version":"1"}}
        });
        let reply: Value =
            serde_json::from_slice(&peer.handle(&serde_json::to_vec(&init)?).ok_or("init")?)?;
        assert_eq!(reply["result"]["protocolVersion"], "2025-11-25");
        assert!(
            peer.handle(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
                .is_none()
        );
        Ok(Self {
            peer,
            access: Access::default(),
            ctx,
            db,
            _dir: dir,
            id: 0,
        })
    }
    pub(super) async fn call(
        &mut self,
        name: &str,
        args: Value,
        grant: Option<Vec<Scope>>,
        ok: bool,
    ) -> Check<String> {
        let start = std::time::Instant::now();
        self.id += 1;
        let rpc = json!({"jsonrpc":"2.0","id":self.id,"method":"tools/call","params":{"name":name,"arguments":args}});
        let reply = self
            .peer
            .handle(&serde_json::to_vec(&rpc)?)
            .ok_or("no reply")?;
        assert!(self.db.persist(std::mem::take(&mut self.peer.queue)).await);
        let wait = self.peer.wait.take().ok_or("request")?;
        let session = &self.peer.consent;
        let approve = async {
            if let Some(scopes) = grant {
                let pending = session.pending().ok_or("no prompt")?;
                let expected = match name {
                    SUMMARY => Scope::Snapshot,
                    "fdshell_mqtt_subscribe" => Scope::Subscribe,
                    "fdshell_docker_list" => Scope::DockerRead,
                    "fdshell_queue_probe" | "fdshell_mqtt_inspect" => Scope::Inspect,
                    "fdshell_sql_query" => Scope::Query,
                    "fdshell_sql_manage" => Scope::SqlManage,
                    SQL if args["command"] == "loaded_databases" => Scope::Directory,
                    SQL => Scope::Inspect,
                    _ => return Err("unexpected first tool"),
                };
                assert_eq!(pending.need, expected);
                assert!(session.decide(&pending, Some((scopes, 15))));
            } else {
                assert!(session.pending().is_none())
            }
            Ok::<(), &'static str>(())
        };
        let (answer, approved) = tokio::join!(biased;wait.complete(&self.db,reply,self.access.clone(),session,&self.ctx),approve);
        approved?;
        let envelope: Value = serde_json::from_slice(&answer.ok_or("answer")?)?;
        assert_eq!(envelope["id"], self.id);
        let result = &envelope["result"];
        if std::env::var_os("FDSHELL_FIXTURE_TIMINGS").is_some() {
            eprintln!(
                "fixture {name} call {} elapsed {:?}",
                self.id,
                start.elapsed()
            );
        }
        if ok && result["isError"] == true {
            let code = result["content"][0]["text"]
                .as_str()
                .and_then(|s| s.split([':', ' ']).next())
                .filter(|s| s.len() <= 40 && s.bytes().all(|c| c.is_ascii_uppercase() || c == b'_'))
                .unwrap_or("NO_ERROR_CODE");
            eprintln!("fixture {name} call {} returned {code}", self.id);
        }
        assert_eq!(result["isError"], !ok, "{name} call {}", self.id);
        if ok && name == SUMMARY {
            let cache = &result["_meta"]["fdshell/cache"];
            assert_eq!(cache["source"], "desktop");
            assert_eq!(cache["maxAgeMs"], 5000);
            assert!(cache["publishedAgoMs"].is_u64());
        }
        Ok(result["content"][0]["text"].as_str().ok_or("text")?.into())
    }
    pub(super) async fn discover(&mut self) -> Check<Value> {
        let output = self
            .call("fdshell_connections", json!({}), None, true)
            .await?;
        let list: Value = serde_json::from_str(&output)?;
        Ok(list["connections"].clone())
    }
    pub(super) fn audited(&self, command: &str, target: u64, ok: bool, action: &str) -> Check {
        let rows = self
            .db
            .page(None, "", None, String::new())
            .recv_timeout(Duration::from_secs(3))?
            .ok_or("audit")?
            .0;
        assert!(
            rows.iter().any(|(_, r)| r.target == Some(target)
                && r.command == Some(command)
                && r.client == self.peer.client
                && r.ok == ok
                && r.action == action),
            "{command}"
        );
        Ok(())
    }
}
fn profile(driver: &str, id: u64) -> Profile {
    let mut p = Profile::new(driver);
    p.id = id;
    p.name = "lab".into();
    p.host = "127.0.0.1".into();
    p.user = "demo".into();
    p.database = "sales".into();
    p.mcp_access = true;
    p.tls = true;
    p.protect = true;
    p
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sql_summary_rpc_grants_and_refresh() -> Check {
    let mut c = Client::open()?;
    let profiles = [
        profile("mysql", 1),
        profile("postgres", 2),
        profile("dm", 3),
    ];
    c.access.refresh(&profiles, |p| {
        Some(match p.driver.as_str() {
            "mysql" => Stats::Mysql(0),
            "postgres" => Stats::Postgres(23),
            _ => Stats::Dm(100),
        })
    });
    let items = c.discover().await?;
    assert_eq!(items.as_array().ok_or("connections")?.len(), 3);
    for (i, count) in [0, 23, 100].into_iter().enumerate() {
        let item = &items[i];
        let p = &profiles[i];
        assert_eq!(item["driver"], p.driver);
        assert!(
            item["tools"]
                .as_array()
                .ok_or("tools")?
                .contains(&json!(SUMMARY))
        );
        let args = json!({"connectionId":item["connectionId"]});
        let output = c
            .call(SUMMARY, args.clone(), Some(vec![Scope::Snapshot]), true)
            .await?;
        assert_eq!(
            serde_json::from_str::<Value>(&output)?,
            json!({"loadedTables":count})
        );
        c.audited("fdshell_sql_summary()", p.id, true, "工具调用")?;
        let denied = c
            .call(
                SQL,
                json!({"connectionId":item["connectionId"],"command":"time"}),
                None,
                false,
            )
            .await?;
        assert!(denied.starts_with("ACCESS_DENIED:"));
        c.audited("fdshell_sql_inspect(time)", p.id, false, "拒绝调用")?;
    }
    let args = json!({"connectionId":items[0]["connectionId"]});
    c.access.refresh(&profiles, |_| None);
    assert!(
        c.call(SUMMARY, args.clone(), None, false)
            .await?
            .starts_with("METRICS_UNAVAILABLE:")
    );
    c.access
        .refresh(&profiles, |p| (p.id == 1).then_some(Stats::Mysql(42)));
    assert_eq!(
        c.call(SUMMARY, args.clone(), None, true).await?,
        r#"{"loadedTables":42}"#
    );
    c.access.clear();
    assert!(
        c.call(SUMMARY, args, None, false)
            .await?
            .starts_with("CONNECTION_EXPIRED:")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires isolated MySQL or PostgreSQL, demo role and LOOP_PORT"]
async fn sql_inspect_loopback_handlers() -> Check {
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    let mut p = profile(&driver, 1);
    p.database = match driver.as_str() {
        "mysql" => "analytics",
        "postgres" => "postgres",
        _ => return Err("driver".into()),
    }
    .into();
    p.port = std::env::var("LOOP_PORT")?.parse()?;
    p.tls = false;
    let secret = zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?);
    let inspect = TOOLS.iter().find(|t| t.name == SQL).ok_or("inspect")?;
    for command in ["time", "databases"] {
        assert!(inspect.permitted(&p, command));
        let output = (inspect.handler)(&mut p.clone(), &secret, command).await?;
        if command == "time" {
            assert!(output.contains(':') && output.contains('-'))
        } else {
            assert!(output.lines().any(|db| db == p.database))
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable DM8 TLS loopback and dedicated fixture files"]
async fn sql_dm_tls_rpc() -> Check {
    let mut p = profile("dm", 33);
    p.port = std::env::var("FDSHELL_MCP_DM_TLS_PORT")?.parse()?;
    p.user = "SYSDBA".into();
    p.database = p.user.clone();
    p.protect = false;
    p.dm_keystore = std::env::var("FDSHELL_DM_KEYSTORE")?;
    let secret = |key: &str| -> Check<zeroize::Zeroizing<String>> {
        Ok(zeroize::Zeroizing::new(fs::read_to_string(
            std::env::var_os(key).ok_or("fixture")?,
        )?))
    };
    p.set_dm_store_pass(&secret("FDSHELL_DM_KEYSTORE_PASSWORD_FILE")?)?;
    let pass = secret("FDSHELL_DM35")?;
    p.set_password(pass.trim())?;
    // MCP can be the first consumer on a machine with no system Java.
    // Verify provisioning through a scoped RPC before any direct connection.
    let mut first = Client::open()?;
    first.access.refresh(std::slice::from_ref(&p), |_| None);
    let items = first.discover().await?;
    let output = first
        .call(
            SQL,
            json!({"connectionId":items[0]["connectionId"],"command":"time"}),
            Some(vec![Scope::Inspect]),
            true,
        )
        .await?;
    assert!(!output.is_empty() && !output.contains(&p.user));
    first.audited("fdshell_sql_inspect(time)", p.id, true, "执行完成")?;
    drop(first);
    let mut link = adapter::sql_link(&p, pass.trim()).await?;
    let table = format!("A000RPC_{:016X}", getrandom::u64().map_err(|_| "rand")?);
    let crate::catalog::Link::Dm(db) = &mut link else {
        return Err("driver".into());
    };
    db.exec(
        &format!("CREATE TABLE {table} (ID INT PRIMARY KEY, TITLE VARCHAR(40))"),
        &[],
    )
    .await?;
    let check = dm_calls(&mut link, &table, &p).await;
    let crate::catalog::Link::Dm(db) = &mut link else {
        return Err("driver".into());
    };
    db.exec(&format!("DROP TABLE {table}"), &[]).await?;
    check
}

async fn dm_calls(link: &mut crate::catalog::Link, table: &str, p: &Profile) -> Check {
    let crate::catalog::Link::Dm(db) = link else {
        return Err("driver".into());
    };
    db.exec(&format!("INSERT INTO {table} VALUES(1,'before')"), &[])
        .await?;
    let listed = link.list(0, None, false, "").await?;
    assert!(listed.tables.iter().any(|t| t.name == table));
    let mut c = Client::open()?;
    c.access.refresh(std::slice::from_ref(p), |_| {
        Some(Stats::Dm(listed.tables.len()))
    });
    let items = c.discover().await?;
    let handle = &items[0]["connectionId"];
    let scopes = crate::mcp::consent::options(p);
    let output = c
        .call(SUMMARY, json!({"connectionId":handle}), Some(scopes), true)
        .await?;
    assert_eq!(
        serde_json::from_str::<Value>(&output)?,
        json!({"loadedTables":listed.tables.len()})
    );
    c.audited("fdshell_sql_summary()", p.id, true, "工具调用")?;
    for command in ["time", "databases"] {
        let output = c
            .call(
                SQL,
                json!({"connectionId":handle,"command":command}),
                None,
                true,
            )
            .await?;
        // The fixture's authorized schema has the same name as the login.
        // Check the exact projection, not a substring of an identifier.
        if command == "databases" {
            assert_eq!(output, p.database);
        } else {
            assert!(!output.is_empty() && !output.contains(&p.user));
        }
        assert!(!output.contains(p.password()?.as_str()));
        c.audited(
            &format!("fdshell_sql_inspect({command})"),
            p.id,
            true,
            "执行完成",
        )?;
    }
    let read = json!({"connectionId":handle,"command":{"sql":format!("SELECT title FROM {table} WHERE id=1 FETCH FIRST 1 ROWS ONLY")}});
    assert_eq!(
        c.call("fdshell_sql_query", read.clone(), None, true)
            .await?,
        "TITLE\nbefore"
    );
    let write = json!({"connectionId":handle,"command":{
        "schema":p.database,"table":table,"primaryKey":"ID","id":"1",
        "field":"TITLE","expected":"before","value":"after"
    }});
    assert_eq!(
        c.call("fdshell_sql_update", write, None, true).await?,
        "UPDATED 1"
    );
    assert_eq!(
        c.call("fdshell_sql_query", read, None, true).await?,
        "TITLE\nafter"
    );
    c.audited("fdshell_sql_query(…)", p.id, true, "执行完成")?;
    c.audited("fdshell_sql_update(…)", p.id, true, "执行完成")?;
    Ok(())
}

fn dm_tls_fixture() -> Check<Profile> {
    let mut p = profile("dm", 85);
    p.port = std::env::var("FDSHELL_MCP_DM_TLS_PORT")?.parse()?;
    p.user = "SYSDBA".into();
    p.database = p.user.clone();
    p.protect = false;
    p.dm_keystore = std::env::var("FDSHELL_DM_KEYSTORE")?;
    let secret = |key: &str| -> Check<zeroize::Zeroizing<String>> {
        Ok(zeroize::Zeroizing::new(fs::read_to_string(
            std::env::var_os(key).ok_or("fixture")?,
        )?))
    };
    p.set_dm_store_pass(&secret("FDSHELL_DM_KEYSTORE_PASSWORD_FILE")?)?;
    p.set_password(secret("FDSHELL_DM35")?.trim())?;
    Ok(p)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the isolated broker in test_mqtt.py"]
async fn local_broker_plain_rpc() -> Check {
    let mut c = Client::open()?;
    let mut p = profile("mqtt", 77);
    p.tls = false;
    p.user.clear();
    p.database.clear();
    p.port = std::env::var("FDSHELL_MQTT_PORTS")?
        .split(',')
        .next()
        .ok_or("port")?
        .parse()?;
    c.access.refresh(std::slice::from_ref(&p), |_| None);
    let listing = c.discover().await?;
    let handle = &listing[0]["connectionId"];
    let tools = listing[0]["tools"].as_array().ok_or("MQTT unavailable")?;
    assert_eq!(listing[0]["transport"], "plaintext");
    assert!(tools.contains(&json!("fdshell_mqtt_subscribe")));
    assert!(!tools.contains(&json!("fdshell_mqtt_publish")));
    let write =
        json!({"connectionId":handle, "command":{"topic":"rpc/test","payload":"test","qos":"1"}});
    c.call("fdshell_mqtt_publish", write, None, false).await?;
    let read = json!({"connectionId":handle, "command":{"filter":"rpc/+"}});
    let mut producer = p.clone();
    producer.protect = false;
    let publisher = TOOLS
        .iter()
        .find(|t| t.name == "fdshell_mqtt_publish")
        .ok_or("publisher")?;
    let (result, ack) = tokio::join!(
        c.call(
            "fdshell_mqtt_subscribe",
            read,
            Some(vec![Scope::Subscribe]),
            true
        ),
        async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            publisher
                .execute(
                    producer,
                    r#"{"topic":"rpc/test","payload":"hello","qos":"1"}"#,
                )
                .await
        }
    );
    assert_eq!(ack?, "BROKER_ACK");
    assert_eq!(serde_json::from_str::<Value>(&result?)?["payload"], "hello");
    c.audited("fdshell_mqtt_subscribe(…)", p.id, true, "执行完成")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approved_local_directory_never_executes_sql() -> Check {
    let mut c = Client::open()?;
    let mut p = profile("postgres", 19);
    p.database.clear();
    p.tls = false;
    let profiles = [p];
    c.access.refresh_desktop(
        &profiles,
        |_| None,
        |id| {
            (id == 19)
                .then(|| json!({"source":"desktop","databases":["postgres","project"]}).to_string())
        },
    );
    let ls = c.discover().await?;
    assert!(!ls.to_string().contains("project"));
    let args = json!({"connectionId":ls[0]["connectionId"],"command":"loaded_databases"});
    let answer = c
        .call(SQL, args.clone(), Some(vec![Scope::Directory]), true)
        .await?;
    assert_eq!(
        serde_json::from_str::<Value>(&answer)?["databases"],
        json!(["postgres", "project"])
    );
    c.audited(
        "fdshell_sql_inspect(loaded_databases)",
        19,
        true,
        "工具调用",
    )?;
    let time = json!({"connectionId":ls[0]["connectionId"],"command":"time"});
    c.call(SQL, time, None, false).await?;
    c.access.refresh(&profiles, |_| None);
    assert!(
        c.call(SQL, args, None, false)
            .await?
            .contains("DIRECTORY_NOT_LOADED")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "isolated MySQL or PostgreSQL with a synthetic TLS CA and table"]
async fn tls_read_lease() -> Check {
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    assert!(matches!(driver.as_str(), "postgres" | "mysql"));
    let mut p = profile(&driver, 81);
    p.host = "127.0.0.1".into();
    p.port = std::env::var("LOOP_PORT")?.parse()?;
    p.database = "lab".into();
    p.user = "lab_user".into();
    let path = PathBuf::from(std::env::var_os("FDSHELL_SQL_LAB").ok_or("lab")?);
    let password = zeroize::Zeroizing::new(fs::read_to_string(path.join("password"))?);
    p.set_password(password.trim())?;
    assert!(adapter::sql_link(&p, password.trim()).await.is_err());
    adapter::SQL_LAB_CA
        .scope(
            (p.port, path.join("ca.pem")),
            timed_reads(&p, password.trim()),
        )
        .await
}
async fn timed_reads(p: &Profile, password: &str) -> Check {
    let driver = &p.driver;
    let mut client = Client::open()?;
    client.access.refresh(std::slice::from_ref(p), |_| None);
    let rows = client.discover().await?;
    let name = "fdshell_sql_query";
    let args = |sql: &str| json!({"connectionId": rows[0]["connectionId"], "command":{"sql":sql}});
    let scalar = args("SELECT 72");
    assert_eq!(
        client
            .call(
                name,
                scalar.clone(),
                Some(vec![Scope::Query, Scope::Inspect]),
                true
            )
            .await?,
        "result\n72"
    );
    let mut link = adapter::sql_link(p, password).await?;
    let page = link.list(0, None, false, "").await?;
    let lean = link.query_tables().await?;
    assert!(
        page.tables
            .iter()
            .map(|t| (&t.schema, &t.name, t.base))
            .eq(lean.iter().map(|t| (&t.schema, &t.name, t.base)))
    );
    for (text, expected) in [
        ("SELECT 72", "result\n72"),
        ("SELECT label FROM demo WHERE id=1 LIMIT 1", "label\nsample"),
    ] {
        let mut mcp = Vec::new();
        let mut direct = Vec::new();
        for _ in 0..32 {
            let start = std::time::Instant::now();
            let plan = crate::query::read::prepare(text, p, page.tables.iter().filter(|t| t.base))?;
            let value = link.execute(plan).await?;
            direct.push(start.elapsed());
            assert_eq!(value.rows[0][0], expected.lines().nth(1).ok_or("data")?);
            let start = std::time::Instant::now();
            assert_eq!(client.call(name, args(text), None, true).await?, expected);
            mcp.push(start.elapsed());
        }
        direct.sort_unstable();
        mcp.sort_unstable();
        eprintln!(
            "{driver} {text} desktop executor median {:?} p95 {:?}, MCP median {:?} p95 {:?}",
            direct[15], direct[30], mcp[15], mcp[30]
        );
    }
    client.audited("fdshell_sql_query(…)", p.id, true, "执行完成")?;
    let inspect =
        |command: &str| json!({"connectionId": rows[0]["connectionId"], "command":command});
    for command in ["time", "databases"] {
        let mut samples = Vec::new();
        let first = client.call(SQL, inspect(command), None, true).await?;
        assert!(!first.is_empty());
        if command == "databases" {
            assert!(first.lines().any(|v| v == p.database));
        }
        // A new TLS handshake without the lab CA would fail. Repetitions must
        // reuse the authorized transport, including directory-only MySQL.
        for _ in 0..32 {
            let start = std::time::Instant::now();
            let result = adapter::SQL_LAB_CA
                .scope(
                    (0, PathBuf::new()),
                    client.call(SQL, inspect(command), None, true),
                )
                .await?;
            samples.push(start.elapsed());
            assert!(!result.is_empty());
            if command == "databases" {
                assert_eq!(first, result);
            }
        }
        samples.sort_unstable();
        eprintln!(
            "{driver} {command} MCP median {:?} p95 {:?}",
            samples[15], samples[30]
        );
    }
    // A fixed database stays bound even when listing the authorized directory.
    let query = args("SELECT label FROM demo WHERE id=1 LIMIT 1");
    let answer = adapter::SQL_LAB_CA
        .scope(
            (0, PathBuf::new()),
            client.call(name, query.clone(), None, true),
        )
        .await?;
    assert_eq!(answer, "label\nsample");
    assert_eq!(client.call(name, query, None, true).await?, "label\nsample");
    let session = client.peer.consent.clone();
    let grant = session.live().into_iter().next().ok_or("grant")?;
    assert!(session.revoke(p.id, grant.id, false));
    assert!(
        client
            .call(name, scalar, None, false)
            .await?
            .starts_with("ACCESS_DENIED")
    );
    Ok(())
}

fn tls_designer_fixture(driver: &str) -> Check<(Profile, PathBuf)> {
    assert!(matches!(driver, "postgres" | "mysql"));
    let mut p = profile(driver, 84);
    p.port = std::env::var("LOOP_PORT")?.parse()?;
    p.user = "lab_user".into();
    p.database = "lab".into();
    p.protect = false;
    let path = PathBuf::from(std::env::var_os("FDSHELL_SQL_LAB").ok_or("lab")?);
    let pass = zeroize::Zeroizing::new(fs::read_to_string(path.join("password"))?);
    p.set_password(pass.trim())?;
    Ok((p, path))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "disposable TLS MySQL or PostgreSQL server with synthetic CA and lab database"]
async fn tls_designer_ops() -> Check {
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    let (p, path) = tls_designer_fixture(&driver)?;
    adapter::SQL_LAB_CA
        .scope((p.port, path.join("ca.pem")), async {
            ddl_rpc(&p).await?;
            if driver == "postgres" {
                namespace_lab(&p, path.join("space").to_str().ok_or("location")?).await?;
            }
            Ok(())
        })
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "disposable DM8 TLS guest with SYSDBA and private data directory"]
async fn dm_designer_ops() -> Check {
    let p = dm_tls_fixture()?;
    ddl_rpc(&p).await?;
    namespace_lab(
        &p,
        &format!(
            "/data/DAMENG/FDS_{:016X}.dbf",
            getrandom::u64().map_err(|_| "nonce")?
        ),
    )
    .await
}

async fn apply_ddl(client: &mut Client, command: Value) -> Check {
    let mut preview = command.clone();
    preview["command"]["confirmTarget"] = json!("");
    let op = "fdshell_sql_manage";
    assert!(!client.call(op, preview, None, true).await?.is_empty());
    assert_eq!(client.call(op, command, None, true).await?, "APPLIED 1");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "disposable TLS MySQL, PostgreSQL or DM8 with FDSHELL_SQL_FIXTURE"]
async fn sql_manage_constraints_and_indexes() -> Check {
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    if driver == "dm" {
        return constraints_rpc(&dm_tls_fixture()?).await;
    }
    let (p, path) = tls_designer_fixture(&driver)?;
    adapter::SQL_LAB_CA
        .scope((p.port, path.join("ca.pem")), constraints_rpc(&p))
        .await
}

async fn constraints_rpc(p: &Profile) -> Check {
    let op = "fdshell_sql_manage";
    let mut client = Client::open()?;
    client.access.refresh(std::slice::from_ref(p), |_| None);
    let connection = client.discover().await?[0]["connectionId"].clone();
    let args = |cmd: Value| json!({"connectionId":connection,"command":cmd});
    let schema = if p.driver == "postgres" {
        "public"
    } else {
        &p.database
    };
    let nonce = getrandom::u64().map_err(|_| "nonce")?;
    let name = |prefix: &str| {
        let s = format!("{prefix}_{nonce:016x}");
        if p.driver == "dm" {
            s.to_ascii_uppercase()
        } else {
            s
        }
    };
    let table = name("scores");
    let check = name("ck");
    let single = name("ix");
    let compound = name("ux");
    let (id, points, batch) = if p.driver == "dm" {
        ("ID", "POINTS", "BATCH_NO")
    } else {
        ("id", "points", "batch_no")
    };
    let ddl = |action: &str, field: &str, object: &str| {
        args(
            json!({"action":action,"schema":schema,"table":table,"field":field,
            "newName":object,"columns":"","confirmTarget":table}),
        )
    };
    let metadata = async |c: &mut Client, action: &str| -> Check<Value> {
        let request = args(json!({"action":action,"schema":schema,"table":table,"page":"1"}));
        let page: Value =
            serde_json::from_str(&c.call("fdshell_sql_catalog", request, None, true).await?)?;
        assert!(page["next"].is_null());
        Ok(page["rows"].clone())
    };
    let insert = async |c: &mut Client, sql: &str, ok: bool| -> Check {
        let mut request = args(json!({"sql":sql,"confirmTable":""}));
        let tool = "fdshell_sql_insert";
        c.call(tool, request.clone(), None, true).await?;
        request["command"]["confirmTable"] = json!(table);
        let result = c.call(tool, request, None, ok).await?;
        if ok {
            assert_eq!(result, "INSERTED 1");
        } else {
            assert!(result.starts_with("CONFLICT:"), "{result}");
        }
        Ok(())
    };
    let mut create = ddl("createTable", "", "");
    create["command"]["columns"] = json!(
        json!([
            {"field":id,"dataType":"INTEGER","primary":true},
            {"field":points,"dataType":"INTEGER","comment":"player's points"},
            {"field":batch,"dataType":"INTEGER"}
        ])
        .to_string()
    );
    let mut preview = create.clone();
    preview["command"]["confirmTarget"] = json!("");
    let grant = vec![
        Scope::SqlManage,
        Scope::SqlCatalog,
        Scope::SqlInsert,
        Scope::Query,
    ];
    client.call(op, preview, Some(grant), true).await?;
    assert_eq!(client.call(op, create, None, true).await?, "APPLIED 1");
    let seed = format!("INSERT INTO {table} ({id},{points},{batch}) VALUES (0,1,7)");
    insert(&mut client, &seed, true).await?;

    let mut default = ddl("setDefault", points, "");
    default["command"]["confirmTarget"] = json!("");
    for bad in [json!("not-an-integer"), json!(2_147_483_648_i64)] {
        default["command"]["value"] = bad;
        let rejected = client.call(op, default.clone(), None, false).await?;
        assert!(rejected.starts_with("TYPE_MISMATCH:"), "{rejected}");
    }
    let mut outside = default.clone();
    outside["database"] = json!("other_lab");
    outside["command"]["value"] = json!(42);
    assert!(
        client
            .call(op, outside, None, false)
            .await?
            .starts_with("DATABASE_OUT_OF_SCOPE:")
    );
    for (action, nullable) in [("setNotNull", false), ("dropNotNull", true)] {
        apply_ddl(&mut client, ddl(action, points, "")).await?;
        let fields = metadata(&mut client, "fields").await?;
        assert_eq!(fields[1]["field"], points);
        assert_eq!(fields[1]["nullable"], nullable);
        assert_eq!(fields[1]["comment"], "player's points");
        assert!(fields[1]["default"].is_null());
        if !nullable {
            let null = format!("INSERT INTO {table} ({id},{points}) VALUES (4,NULL)");
            insert(&mut client, &null, false).await?;
        }
    }
    default["command"]["value"] = json!(42);
    let sql = client.call(op, default.clone(), None, true).await?;
    assert!(sql.contains("DEFAULT") && sql.contains("42"));
    default["command"]["confirmTarget"] = json!(table);
    let mut changed = default.clone();
    changed["command"]["value"] = json!(43);
    assert!(
        client
            .call(op, changed, None, false)
            .await?
            .starts_with("PREVIEW_REQUIRED:")
    );
    assert_eq!(
        client.call(op, default.clone(), None, true).await?,
        "APPLIED 1"
    );
    assert!(
        client
            .call(op, default, None, false)
            .await?
            .starts_with("PREVIEW_REQUIRED:")
    );

    let mut rule = ddl("addCheck", points, &check);
    rule["command"]["operator"] = json!("BETWEEN");
    rule["command"]["value"] = json!([1, 100]);
    apply_ddl(&mut client, rule).await?;
    let invalid = format!("INSERT INTO {table} ({id},{points}) VALUES (3,101)");
    insert(&mut client, &invalid, false).await?;
    for (action, index, columns) in [
        ("createIndex", &single, json!([points])),
        ("createUniqueIndex", &compound, json!([batch, points])),
    ] {
        let mut add = ddl(action, "", index);
        add["command"]["columns"] = json!(columns.to_string());
        apply_ddl(&mut client, add).await?;
    }
    let objects = metadata(&mut client, "objects").await?;
    let entries = objects.as_array().ok_or("objects")?;
    let is_check = |r: &Value| r[0] == "4" && r[1] == check.as_str();
    assert!(entries.iter().any(is_check));
    for (action, name) in [("dropIndex", &check), ("dropCheck", &single)] {
        let mut wrong_kind = ddl(action, "", name);
        wrong_kind["command"]["confirmTarget"] = json!("");
        let rejected = client.call(op, wrong_kind, None, false).await?;
        assert!(rejected.starts_with("OBJECT_CHANGED:"), "{rejected}");
    }
    for (index, unique) in [(&single, false), (&compound, true)] {
        let row = entries
            .iter()
            .find(|r| r[0] == "1" && r[1] == index.as_str())
            .ok_or("index")?;
        let detail = row[2].as_str().ok_or("index definition")?;
        assert_eq!(detail.contains("UNIQUE"), unique);
        let pos = detail.find(points).ok_or("points column")?;
        assert_eq!(detail[..pos].contains(batch), unique);
    }
    let row = |n| format!("INSERT INTO {table} ({id},{batch}) VALUES ({n},7)");
    insert(&mut client, &row(1), true).await?;
    insert(&mut client, &row(2), false).await?;
    for index in [&single, &compound] {
        apply_ddl(&mut client, ddl("dropIndex", "", index)).await?;
        let objects = metadata(&mut client, "objects").await?;
        let indexes = objects.as_array().ok_or("objects")?;
        let present = |name: &str| indexes.iter().any(|r| r[0] == "1" && r[1] == name);
        assert!(!present(&single));
        assert_eq!(present(&compound), index == &single);
    }
    insert(&mut client, &row(2), true).await?;
    apply_ddl(&mut client, ddl("dropCheck", "", &check)).await?;
    let objects = metadata(&mut client, "objects").await?;
    assert!(!objects.as_array().ok_or("objects")?.iter().any(is_check));
    insert(&mut client, &invalid, true).await?;
    apply_ddl(&mut client, ddl("dropDefault", points, "")).await?;
    insert(&mut client, &row(4), true).await?;
    let query = args(json!({"schema":schema,"table":table,"format":"json",
        "sql":format!("SELECT {id},{points} FROM {table} ORDER BY {id}")}));
    let data: Value =
        serde_json::from_str(&client.call("fdshell_sql_query", query, None, true).await?)?;
    assert_eq!(
        data["rows"],
        json!([
            ["0", "1"],
            ["1", "42"],
            ["2", "42"],
            ["3", "101"],
            ["4", null]
        ])
    );
    client.audited("fdshell_sql_manage(…)", p.id, true, "执行完成")?;
    apply_ddl(&mut client, ddl("dropTable", "", "")).await
}

async fn ddl_rpc(p: &Profile) -> Check {
    let pg = p.driver == "postgres";
    let dm = p.driver == "dm";
    let schema = if pg { "public" } else { &p.database };
    let table = format!("FDS_{:016X}", getrandom::u64().map_err(|_| "nonce")?);
    let table = if dm {
        table
    } else {
        table.to_ascii_lowercase()
    };
    let field = if dm { "ID" } else { "id" };
    let mut client = Client::open()?;
    client.access.refresh(std::slice::from_ref(p), |_| None);
    let rows = client.discover().await?;
    let args = |cmd: Value| json!({"connectionId":rows[0]["connectionId"],"command":cmd});
    let auth = crate::mcp::consent::options(p);
    assert!(auth.contains(&Scope::SqlManage));
    client
        .call(
            "fdshell_sql_query",
            args(json!({"sql":"SELECT 72"})),
            Some(auth),
            true,
        )
        .await?;
    let cols = json!([{"field":field,"dataType":"INTEGER","primary":true}]).to_string();
    let ddl = |action: &str, confirm: &str| {
        args(
            json!({"action":action,"schema":schema,"table":table,"field":"","newName":"","columns":if action=="createTable"{&cols}else{""},"confirmTarget":confirm}),
        )
    };
    let op = "fdshell_sql_manage";
    let preview = client.call(op, ddl("createTable", ""), None, true).await?;
    assert!(preview.contains("CREATE TABLE"), "{preview}");
    client
        .call(op, ddl("createTable", &table), None, true)
        .await?;
    let add = |confirm: &str| {
        args(
            json!({"schema":schema,"table":table,"field":"note","dataType":"VARCHAR(64)","comment":"field 'description'","confirmTable":confirm}),
        )
    };
    let tool = "fdshell_sql_add_column";
    let sql = client.call(tool, add(""), None, true).await?;
    assert!(
        sql.contains("ALTER TABLE") && sql.contains("COMMENT"),
        "{sql}"
    );
    client.call(tool, add("bad"), None, false).await?;
    assert_eq!(client.call(tool, add(&table), None, true).await?, "ADDED 1");
    client.audited("fdshell_sql_add_column(…)", p.id, true, "执行完成")?;
    client.call(tool, add(&table), None, false).await?;
    for action in ["tables", "fields", "ddl", "objects"] {
        let data = client
            .call(
                "fdshell_sql_catalog",
                args(json!({"action":action,"schema":schema,"table":table,"page":"1"})),
                None,
                true,
            )
            .await?;
        assert!(
            data.contains(if action == "tables" { &table } else { "note" }),
            "{data}"
        );
    }
    let mut link = adapter::sql_link(p, &p.password()?).await?;
    let comment:String=match &mut link{
        crate::catalog::Link::My(c)=>sqlx::query_scalar("SELECT COLUMN_COMMENT FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? AND COLUMN_NAME='note'").bind(&table).fetch_one(c).await?,
        crate::catalog::Link::Pg(c)=>sqlx::query_scalar("SELECT col_description(to_regclass($1),2)").bind(&table).fetch_one(c).await?,
        crate::catalog::Link::Dm(c)=>c.rows("SELECT COMMENTS FROM USER_COL_COMMENTS WHERE TABLE_NAME=? AND COLUMN_NAME='note'", &[&table]).await?.first().and_then(|r|r.first()).cloned().flatten().ok_or("missing DM comment")?,
    };
    assert_eq!(comment, "field 'description'");
    drop(link);
    let insert = |confirm: &str| {
        args(
            json!({"sql":format!("INSERT INTO {table} ({field}) VALUES (1)"),"confirmTable":confirm}),
        )
    };
    client
        .call("fdshell_sql_insert", insert(""), None, true)
        .await?;
    assert_eq!(
        client
            .call("fdshell_sql_insert", insert(&table), None, true)
            .await?,
        "INSERTED 1"
    );
    let limit = if dm {
        "FETCH FIRST 1 ROWS ONLY"
    } else {
        "LIMIT 1"
    };
    let data=client.call("fdshell_sql_query",args(json!({"sql":format!("SELECT {field} FROM {table} {limit}"),"schema":schema,"table":table})),None,true).await?;
    assert!(data.ends_with("\n1"), "{data}");
    let mut rename = ddl("renameColumn", &table);
    rename["command"]["field"] = json!("note");
    rename["command"]["newName"] = json!("title");
    apply_ddl(&mut client, rename).await?;
    let copied = format!("{table}_1");
    let renamed = format!("{table}_2");
    let mut copy = ddl("copyTable", &table);
    copy["command"]["newName"] = json!(copied);
    apply_ddl(&mut client, copy).await?;
    let mut change = ddl("renameTable", &copied);
    change["command"]["table"] = json!(copied);
    change["command"]["newName"] = json!(renamed);
    apply_ddl(&mut client, change).await?;
    let mut cleanup = ddl("dropTable", &renamed);
    cleanup["command"]["table"] = json!(renamed);
    apply_ddl(&mut client, cleanup).await?;
    apply_ddl(&mut client, ddl("truncate", &table)).await?;
    apply_ddl(&mut client, ddl("dropTable", &table)).await?;
    Ok(())
}

async fn namespace_lab(p: &Profile, location: &str) -> Check {
    use crate::catalog::manage::{self, Action, Plan};
    let id = format!("FDS_{:016X}", getrandom::u64().map_err(|_| "nonce")?);
    let mut ddl = Plan::new(Action::CreateSchema, None);
    ddl.name = id.clone();
    manage::execute(p, &ddl)
        .await
        .map_err(|e| format!("create schema: {e}"))?;
    if p.driver == "postgres" {
        ddl.op = Action::RenameSchema;
        ddl.schema = id.clone();
        ddl.name = format!("{id}_R");
        manage::execute(p, &ddl)
            .await
            .map_err(|e| format!("rename schema: {e}"))?;
    }
    let mut space = Plan::new(Action::CreateSpace, None);
    space.name = id.clone();
    space.location = location.into();
    manage::execute(p, &space)
        .await
        .map_err(|e| format!("create tablespace: {e}"))?;
    space.op = Action::RenameSpace;
    space.schema = id.clone();
    space.name = format!("{id}_R");
    manage::execute(p, &space)
        .await
        .map_err(|e| format!("rename tablespace: {e}"))?;
    let mut link = adapter::sql_link(p, &p.password()?).await?;
    match &mut link {
        crate::catalog::Link::Pg(c) => {
            let valid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_tablespace WHERE spcname=$1) AND EXISTS(SELECT 1 FROM pg_namespace WHERE nspname=$2)").bind(&space.name).bind(&ddl.name).fetch_one(c).await?;
            assert!(valid);
            let mut edit = Plan::new(Action::EditDb, None);
            edit.name = "lab_renamed".into();
            edit.properties = Some(manage::properties(p).await?);
            assert!(manage::execute(p, &edit).await.is_err());
            drop(link);
            manage::execute(p, &edit)
                .await
                .map_err(|e| format!("rename database: {e}"))?;
            let mut renamed = p.clone();
            renamed.database = edit.name;
            manage::properties(&renamed).await?;
            assert!(manage::properties(p).await.is_err());
        }
        crate::catalog::Link::Dm(c) => {
            assert_eq!(
                c.rows("SELECT NAME FROM V$TABLESPACE WHERE NAME=?", &[&space.name])
                    .await?
                    .len(),
                1
            );
            assert_eq!(
                c.rows(
                    "SELECT OBJECT_NAME FROM ALL_OBJECTS WHERE OBJECT_TYPE='SCH' AND OBJECT_NAME=?",
                    &[&ddl.name]
                )
                .await?
                .len(),
                1
            );
        }
        _ => return Err("driver".into()),
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "disposable plain SQL loopback only, uses data73 or a fresh in-memory DM guest"]
async fn sql_plaintext_discovery_and_approval() -> Check {
    use crate::catalog::Link;
    use sqlx::AssertSqlSafe;
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    let mut p = profile(&driver, 73);
    p.port = std::env::var("LOOP_PORT")?.parse()?;
    p.tls = false;
    p.protect = false;
    let default_scope = std::env::var_os("FDSHELL_SQL_DEFAULT_SCOPE").is_some();
    match driver.as_str() {
        "postgres" if default_scope => p.database.clear(),
        "postgres" | "mysql" => p.database = "data73".into(),
        "dm" => {
            p.user = "SYSDBA".into();
            p.database = p.user.clone();
            if default_scope {
                p.database.clear();
            }
        }
        _ => return Err("driver".into()),
    }
    let key = std::env::var_os("LOOP_PASS_FILE").ok_or("fixture password file")?;
    let secret = zeroize::Zeroizing::new(fs::read_to_string(key)?);
    p.set_password(secret.trim())?;
    let mut link = adapter::sql_link(&p, &p.password()?).await?;
    let scope = match &mut link {
        Link::Dm(c) if default_scope => c.current_schema().await?,
        Link::Pg(_) if default_scope => "postgres".into(),
        _ => p.database.clone(),
    };
    let mut table = format!("data73_{:016x}", getrandom::u64().map_err(|_| "nonce")?);
    if driver == "dm" {
        table.make_ascii_uppercase();
    }
    async fn run(link: &mut Link, sql: String) -> Check {
        match link {
            Link::Pg(c) => {
                sqlx::query(AssertSqlSafe(sql)).execute(c).await?;
            }
            Link::My(c) => {
                sqlx::query(AssertSqlSafe(sql)).execute(c).await?;
            }
            Link::Dm(c) => {
                c.exec(&sql, &[]).await?;
            }
        }
        Ok(())
    }
    let create = format!("CREATE TABLE {table} (id INT PRIMARY KEY, title VARCHAR(40))");
    run(&mut link, create).await?;
    let result: Check = async {
        run(
            &mut link,
            format!("INSERT INTO {table} VALUES(1, 'before')"),
        )
        .await?;
        plain_grants(&p, &table, &scope).await
    }
    .await;
    run(&mut link, format!("DROP TABLE {table}")).await?;
    result
}

async fn plain_grants(p: &Profile, table: &str, scope: &str) -> Check {
    const READ: &str = "fdshell_sql_query";
    const WRITE: &str = "fdshell_sql_update";
    let schema = if p.driver == "postgres" {
        "public"
    } else {
        scope
    };
    let (id, field, limit) = if p.driver == "dm" {
        ("ID", "TITLE", "FETCH FIRST 1 ROWS ONLY")
    } else {
        ("id", "title", "LIMIT 1")
    };
    for write in [false, true] {
        let mut c = Client::open()?;
        c.access.refresh(std::slice::from_ref(p), |_| None);
        let items = c.discover().await?;
        let item = &items[0];
        assert_eq!(item["transport"], "plaintext");
        assert_eq!(item["driver"], p.driver);
        let tools = item["tools"].as_array().ok_or("tools")?;
        for tool in [
            SQL,
            READ,
            WRITE,
            "fdshell_sql_catalog",
            "fdshell_sql_insert",
        ] {
            assert!(tools.contains(&json!(tool)), "{tool}");
        }
        let args = |command: Value| {
            let mut arg = json!({"connectionId":item["connectionId"], "command":command});
            if arg["command"].is_object() && p.database.is_empty() {
                arg["database"] = json!(scope);
            }
            arg
        };
        let mut scopes = crate::mcp::consent::options(p);
        if !write {
            scopes.retain(|s| s.read());
        }
        assert_eq!(scopes.contains(&Scope::Update), write);
        let list = c
            .call(SQL, args(json!("databases")), Some(scopes), true)
            .await?;
        assert!(list.lines().any(|row| row == scope));
        let catalog = args(json!({"action":"tables","schema":"","table":table,"page":"1"}));
        let page: Value =
            serde_json::from_str(&c.call("fdshell_sql_catalog", catalog, None, true).await?)?;
        assert_eq!(page["rows"][0]["schema"], schema);
        assert_eq!(page["rows"][0]["table"], table);
        let sql = format!("SELECT {field} FROM {table} WHERE {id}=1 {limit}");
        let read = args(json!({"sql":sql,"schema":schema,"table":table}));
        assert_eq!(
            c.call(READ, read.clone(), None, true).await?,
            format!("{field}\nbefore")
        );
        let mut typed = read.clone();
        typed["command"]["format"] = json!("json");
        let out: Value = serde_json::from_str(&c.call(READ, typed, None, true).await?)?;
        assert_eq!(out["columns"][0]["name"], field);
        assert_eq!(out["rows"][0][0], "before");
        assert!(out["next"].is_null());
        let update = args(
            json!({"schema":schema, "table":table, "primaryKey":id, "id":"1",
            "field":field, "expected":"before", "value":"after"}),
        );
        if write && p.driver != "postgres" {
            let mut outside = update.clone();
            outside["command"]["schema"] = json!("UNAPPROVED_SCHEMA");
            assert!(
                c.call(WRITE, outside, None, false)
                    .await?
                    .starts_with("INVALID_ARGUMENTS:")
            );
            let mut outside = read.clone();
            outside["command"]["schema"] = json!("UNAPPROVED_SCHEMA");
            assert!(
                c.call(READ, outside, None, false)
                    .await?
                    .starts_with("INVALID_ARGUMENTS: DATABASE_MISMATCH:")
            );
        }
        let output = c.call(WRITE, update, None, write).await?;
        if write {
            assert_eq!(output, "UPDATED 1");
        } else {
            assert!(output.starts_with("ACCESS_DENIED:"));
        }
        let expected = if write { "after" } else { "before" };
        assert_eq!(
            c.call(READ, read, None, true).await?,
            format!("{field}\n{expected}")
        );
        c.audited(
            "fdshell_sql_update(…)",
            p.id,
            write,
            if write {
                "执行完成"
            } else {
                "拒绝调用"
            },
        )?;
    }
    let mut restricted = p.clone();
    restricted.mcp_read_only = true;
    let mut c = Client::open()?;
    c.access.refresh(&[restricted], |_| None);
    let items = c.discover().await?;
    assert_eq!(items[0]["readOnly"], true);
    let tools = items[0]["tools"].as_array().ok_or("tools")?;
    assert!(tools.contains(&json!(READ)) && !tools.contains(&json!(WRITE)));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "isolated loopback PG with data73 and postgres business.tasks"]
async fn sql_database_scope_pages() -> Check {
    use crate::{adapter, query::read};
    let mut p = profile("postgres", 77);
    p.protect = false;
    p.mcp_read_only = false;
    p.tls = false;
    p.port = std::env::var("LOOP_PORT")?.parse()?;
    p.database.clear();
    let pass = zeroize::Zeroizing::new(fs::read_to_string(
        std::env::var_os("LOOP_PASS_FILE").ok_or("fixture")?,
    )?);
    p.set_password(pass.trim())?;
    let mut c = Client::open()?;
    c.access.refresh(std::slice::from_ref(&p), |_| None);
    let item = c.discover().await?[0].clone();
    assert_eq!(item["databaseScope"], "all");
    let query = "fdshell_sql_query";
    let run = |db: &str, command: Value| json!({"connectionId":item["connectionId"],"database":db,"command":command});
    let inspect = json!({"connectionId":item["connectionId"],"command":"databases"});
    let list = c
        .call(
            SQL,
            inspect,
            Some(vec![
                Scope::Inspect,
                Scope::Query,
                Scope::Directory,
                Scope::SqlManage,
            ]),
            true,
        )
        .await?;
    assert!(list.lines().any(|s| s == "data73"));
    let op = "fdshell_sql_manage";
    let create = |db: &str, confirm: &str, field: &str| {
        run(
            db,
            json!({"action":"createTable","schema":"business","table":"receipt_lab","columns":json!([{"field":field,"dataType":"INTEGER","primary":true}]).to_string(),"newName":"","field":"","confirmTarget":confirm}),
        )
    };
    assert!(
        c.call(op, create("data73", "", "id"), None, true)
            .await?
            .contains("CREATE TABLE")
    );
    for (db, field) in [("postgres", "id"), ("data73", "other")] {
        assert!(
            c.call(op, create(db, "receipt_lab", field), None, false)
                .await?
                .starts_with("PREVIEW_REQUIRED:")
        );
    }
    assert_eq!(
        c.call(op, create("data73", "receipt_lab", "id"), None, true)
            .await?,
        "APPLIED 1"
    );
    assert!(
        c.call(op, create("data73", "receipt_lab", "id"), None, false)
            .await?
            .starts_with("PREVIEW_REQUIRED:")
    );
    let stmt = "SELECT id FROM business.tasks ORDER BY id";
    let bare = json!({"connectionId":item["connectionId"],"command":{"sql":stmt}});
    assert!(
        c.call(query, bare, None, false)
            .await?
            .starts_with("DATABASE_REQUIRED:")
    );
    let bare = json!({"connectionId":item["connectionId"],"command":{"sql":"SELECT version()"}});
    assert!(
        c.call(query, bare, None, true)
            .await?
            .contains("PostgreSQL")
    );
    let probe = "SELECT current_database() AS db, split_part(version(), ' ', 2) AS pg_version, EXISTS (SELECT 1 FROM business.tasks LIMIT 1) AS task_exists, has_table_privilege('business.tasks', 'SELECT') AS can_select";
    let output = c
        .call(
            query,
            run(
                "data73",
                json!({"sql":probe,"schema":"business","table":"tasks"}),
            ),
            None,
            true,
        )
        .await?;
    assert!(
        output.contains("\ndata73\t") && output.ends_with("\ttrue\ttrue"),
        "{output}"
    );
    for (sql, expected) in [
        ("SELECT 1 AS n, 'O''Neil' AS txt", "n\ttxt\n1\tO'Neil"),
        (
            "SELECT LOWER(label) AS val FROM business.tasks WHERE id IN (1,3) AND LOWER(label) IN ('label1','label3') ORDER BY id",
            "val\nlabel1\nlabel3",
        ),
        (
            "SELECT id FROM business.tasks WHERE id NOT IN (2,4) ORDER BY id LIMIT 2 OFFSET 1",
            "id\n3\n5",
        ),
    ] {
        assert_eq!(
            c.call(query, run("data73", json!({"sql":sql})), None, true)
                .await?,
            expected
        );
    }
    let mut ids = Vec::<usize>::new();
    for page in 1..=25 {
        let ask = run(
            "data73",
            json!({"sql":stmt,"schema":"business","table":"tasks","page":page,"pageSize":50}),
        );
        let answer: Value = serde_json::from_str(&c.call(query, ask, None, true).await?)?;
        assert_eq!(
            answer["next"],
            if page == 25 {
                Value::Null
            } else {
                json!(page + 1)
            }
        );
        for line in answer["tsv"].as_str().ok_or("tsv")?.lines().skip(1) {
            ids.push(line.parse()?);
        }
    }
    assert!(ids.into_iter().eq(1..=1205));
    for (database, expected) in [("postgres", "9001"), ("data73", "1"), ("postgres", "9001")] {
        let answer = c
            .call(
                query,
                run(database, json!({"sql":format!("{stmt} LIMIT 1")})),
                None,
                true,
            )
            .await?;
        assert_eq!(answer, format!("id\n{expected}"));
    }
    let ask = run(
        "data73",
        json!({"sql":format!("{stmt} LIMIT 53 OFFSET 5"),"page":2,"pageSize":50}),
    );
    let answer: Value = serde_json::from_str(&c.call(query, ask, None, true).await?)?;
    assert_eq!(answer["tsv"], "id\n56\n57\n58");
    assert!(answer["next"].is_null());
    let ask = run(
        "data73",
        json!({"sql":"SELECT missing FROM business.tasks"}),
    );
    assert!(
        c.call(query, ask, None, false)
            .await?
            .starts_with("COLUMN_NOT_FOUND:")
    );
    let ask = run("absent_db", json!({"sql":"SELECT current_database()"}));
    assert!(
        c.call(query, ask, None, false)
            .await?
            .starts_with("DATABASE_NOT_FOUND:")
    );
    let ask = run(
        "data73",
        json!({"sql":stmt,"schema":"business","table":"missing"}),
    );
    let error = c.call(query, ask, None, false).await?;
    assert!(error.starts_with("TABLE_NOT_FOUND"), "{error}");
    p.database = "data73".into();
    c.access.refresh(std::slice::from_ref(&p), |_| None);
    let old = run("postgres", json!({"sql":"SELECT 1"}));
    assert!(
        c.call(query, old, None, false)
            .await?
            .starts_with("CONNECTION_EXPIRED:")
    );
    let fixed = c.discover().await?[0].clone();
    assert_eq!(fixed["databaseScope"], "fixed");
    let denied =
        json!({"connectionId":fixed["connectionId"],"database":"postgres","command":{"sql":stmt}});
    assert!(
        c.call(query, denied, None, false)
            .await?
            .starts_with("DATABASE_OUT_OF_SCOPE:")
    );
    let inspect = json!({"connectionId":fixed["connectionId"],"command":"databases"});
    assert_eq!(
        c.call(SQL, inspect, Some(vec![Scope::Inspect, Scope::Query]), true)
            .await?,
        "data73"
    );
    let ask = json!({"connectionId":fixed["connectionId"],"command":{"sql":"SELECT current_database() AS db"}});
    assert_eq!(c.call(query, ask, None, true).await?, "db\ndata73");
    let mut link = adapter::sql_link(&p, pass.trim()).await?;
    let tables = link.query_tables().await?;
    for (sql, count) in [
        (stmt, 1205),
        ("SELECT id FROM business.tasks LIMIT 1001", 1001),
        (
            "SELECT t.id FROM business.tasks t ORDER BY t.id LIMIT 1150",
            1150,
        ),
    ] {
        let plan = read::parse_for(sql, &p, tables.iter())?;
        for size in [300, 500, 1000] {
            let mut index = 0;
            let mut ids = vec![];
            loop {
                let v = link.execute(plan.page(index, size)?).await?;
                assert!(v.rows.len() <= size);
                for row in &v.rows {
                    ids.push(row[0].parse::<usize>()?);
                }
                if !v.more {
                    break;
                }
                index += 1;
                assert!(index < 5);
            }
            assert!(ids.into_iter().eq(1..=count));
        }
    }
    Ok(())
}

mod metadata_pages {
    use super::*;
    use crate::catalog::{self, Link};
    async fn exec(link: &mut Link, sql: String) -> Check {
        match link {
            Link::Dm(c) => {
                c.exec(&sql, &[]).await?;
            }
            Link::My(c) => {
                sqlx::query(sqlx::AssertSqlSafe(sql)).execute(c).await?;
            }
            Link::Pg(c) => {
                sqlx::query(sqlx::AssertSqlSafe(sql)).execute(c).await?;
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "isolated MySQL, PG or DM8, FDSHELL_SQL_FIXTURE"]
    async fn quoted_names_fields_and_offsets() -> Check {
        let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
        let mut p = if driver == "postgres" {
            let mut p = profile("postgres", 78);
            p.tls = false;
            p.database = "data73".into();
            p.port = std::env::var("LOOP_PORT")?.parse()?;
            let pass = zeroize::Zeroizing::new(fs::read_to_string(
                std::env::var_os("LOOP_PASS_FILE").ok_or("fixture")?,
            )?);
            p.set_password(pass.trim())?;
            p
        } else if driver == "dm" && std::env::var_os("FDSHELL_MCP_DM_TLS_PORT").is_some() {
            dm_tls_fixture()?
        } else {
            catalog::loopback_profile(&driver)?
        };
        p.protect = true;
        p.mcp_access = true;
        let mut link = adapter::sql_link(&p, &p.password()?).await?;
        let mysql = driver == "mysql";
        let dm = driver == "dm";
        let q = |s: &str| crate::query::quote(s, !mysql);
        let tag = format!("m{:08x}", getrandom::u32().map_err(|_| "rand")?);
        let name = format!("t_{tag}");
        let schema = if driver == "postgres" {
            "public".to_owned()
        } else {
            p.database.clone()
        };
        let table = format!("{}.{}", q(&schema), q(&name));
        let twin = format!("{}.{}", q(&tag), q(&name));
        let (id, label, fee) = (q("id"), q("label"), q("fee"));
        let note = if mysql {
            " COMMENT 'label comment'"
        } else {
            ""
        };
        let cmd = format!(
            "CREATE TABLE {table} ({id} INT PRIMARY KEY,{label} VARCHAR(64) DEFAULT 'demo'{note}, {fee} DECIMAL(10,2))"
        );
        exec(&mut link, cmd).await?;
        let result:Check=async{
            if !mysql{exec(&mut link,format!("COMMENT ON COLUMN {table}.{label} IS 'label comment'")).await?}
            if dm{
                exec(&mut link,format!("CREATE SCHEMA {} AUTHORIZATION SYSDBA",q(&tag))).await?;
                exec(&mut link,format!("CREATE TABLE {twin} ({id} INT PRIMARY KEY,{label} VARCHAR(32))")).await?;
                exec(&mut link,format!("COMMENT ON COLUMN {twin}.{label} IS 'twin note'")).await?;
                exec(&mut link,format!("INSERT INTO {twin} ({id}) VALUES (9001)")).await?;
                exec(&mut link,format!("INSERT INTO {table} ({id}) SELECT LEVEL FROM DUAL CONNECT BY LEVEL<=1205")).await?;
            } else {
                let rows=(1..=1205).map(|v|format!("({v})")).collect::<Vec<_>>().join(",");
                exec(&mut link,format!("INSERT INTO {table} ({id}) VALUES {rows}")).await?;
            }
            let db=std::mem::take(&mut p.database);
            let mut client=Client::open()?;
            client.access.refresh(std::slice::from_ref(&p),|_|None);
            let key=client.discover().await?[0]["connectionId"].clone();
            let call=|db:&str,cmd:Value|json!({"connectionId":key,"database":db,"command":cmd});
            let query="fdshell_sql_query";
            let mut grants=crate::mcp::consent::options(&p);grants.retain(|s|s.read());
            client.call(query,call(&db,json!({"sql":"SELECT 1"})),Some(grants),true).await?;
            let bridge=client.peer.consent.idle_dm_pid();
            assert_eq!(bridge.is_some(),dm);
            for action in ["fields","objects","ddl"]{
                let arg=call(&db,json!({"action":action,"schema":schema,"table":name,"page":"1"}));
                let output=client.call("fdshell_sql_catalog",arg,None,true).await?;
                assert!(!output.contains("twin note"),"{action}");
                assert!(output.contains("label comment"),"{action}");
                if action=="fields" {
                    let data:Value=serde_json::from_str(&output)?;
                    let fields=data["rows"].as_array().ok_or("metadata")?;
                    assert_eq!(fields.len(),3);assert_eq!(fields[1]["length"],64);assert_eq!(fields[2]["precision"],10);
                    assert_eq!(fields[2]["scale"],2);
                    assert!(fields[1]["default"].as_str().is_some_and(|s|s.contains("demo")));
                }
            }
            let sql=format!("SELECT {id} FROM {table} ORDER BY {id} LIMIT 1003 OFFSET 5");
            for (page,start,end) in [(1,6,55),(20,956,1005),(21,1006,1008)]{
                let out=client.call(query,call(&db,json!({"sql":sql,"schema":schema,"table":name,"page":page,"pageSize":50})),None,true).await?;
if page==21 {
    let inferred=client.call(query,call(&db,json!({"sql":sql,"page":page,"pageSize":50})),None,true).await?;
    assert_eq!(inferred,out);
}
                let out:Value=serde_json::from_str(&out)?;
                let ids=out["tsv"].as_str().ok_or("tsv")?.lines().skip(1).map(str::parse::<i32>).collect::<Result<Vec<_>,_>>()?;
                assert!(ids.into_iter().eq(start..=end));
                assert_eq!(out["next"].is_null(),page==21);
            }
            if dm{
                assert_eq!(client.peer.consent.idle_dm_pid(),bridge,"a single schema should reuse its read session");
                let out=client.call(query,call(&tag,json!({"sql":format!("SELECT {id} FROM {twin} LIMIT 1"),"table":name,"schema":tag})),None,true).await?;
                assert_eq!(out,"id\n9001");
                assert_ne!(client.peer.consent.idle_dm_pid(),bridge,"changing schema must open a distinct bridge");
                let out=client.call("fdshell_sql_catalog",call(&tag,json!({"action":"fields","schema":tag,"table":name,"page":"1"})),None,true).await?;
                assert!(out.contains("twin note")&&!out.contains("label comment"));
                tokio::time::sleep(std::time::Duration::from_millis(3250)).await;
                assert!(client.peer.consent.idle_dm_pid().is_none());
            }
            Ok(())
        }.await;
        if dm {
            exec(&mut link, format!("DROP SCHEMA {} CASCADE", q(&tag))).await?;
        }
        exec(&mut link, format!("DROP TABLE {table}")).await?;
        result
    }
}
