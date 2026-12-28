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
struct Client {
    peer: Peer,
    access: Access,
    ctx: eframe::egui::Context,
    db: Journal,
    _dir: Temp,
    id: u32,
}
impl Client {
    fn open() -> Check<Self> {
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
    async fn call(
        &mut self,
        name: &str,
        args: Value,
        grant: Option<Vec<Scope>>,
        ok: bool,
    ) -> Check<String> {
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
                    "fdshell_sql_query" => Scope::Query,
                    SQL if scopes.contains(&Scope::Directory) => Scope::Directory,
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
        assert_eq!(result["isError"], !ok, "{name}");
        Ok(result["content"][0]["text"].as_str().ok_or("text")?.into())
    }
    async fn discover(&mut self) -> Check<Value> {
        let output = self
            .call("fdshell_connections", json!({}), None, true)
            .await?;
        let list: Value = serde_json::from_str(&output)?;
        Ok(list["connections"].clone())
    }
    fn audited(&self, command: &str, target: u64, ok: bool, action: &str) -> Check {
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
        assert!(!inspect.permitted(&p, command));
        assert!(inspect.execute(p.clone(), command).await.is_err());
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
    let scopes = vec![Scope::Snapshot, Scope::Inspect, Scope::Query, Scope::Update];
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
            let mut listing = p.clone();
            listing.database.clear();
            let db = adapter::sql_link(&listing, &p.password()?).await?;
            let page = crate::catalog::directory::Cursor::default()
                .fetch(db)
                .await?;
            let expected = page.rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>();
            assert!(expected.contains(&p.database.as_str()));
            assert!(output.lines().eq(expected));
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approved_local_directory_never_executes_sql() -> Check {
    let mut c = Client::open()?;
    let mut p = profile("postgres", 19);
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
    let args = json!({"connectionId":ls[0]["connectionId"],"command":"databases"});
    let answer = c
        .call(SQL, args.clone(), Some(vec![Scope::Directory]), true)
        .await?;
    assert_eq!(
        serde_json::from_str::<Value>(&answer)?["databases"],
        json!(["postgres", "project"])
    );
    c.audited("fdshell_sql_inspect(databases)", 19, true, "工具调用")?;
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
            let plan =
                crate::query::read::parse_for(text, p, page.tables.iter().filter(|t| t.base))?;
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
    // MySQL just listed databases on an unbound connection. It cannot be
    // returned for a bound query. PostgreSQL stayed in the configured DB.
    let query = args("SELECT label FROM demo WHERE id=1 LIMIT 1");
    let answer = adapter::SQL_LAB_CA
        .scope(
            (0, PathBuf::new()),
            client.call(name, query.clone(), None, driver == "postgres"),
        )
        .await?;
    if driver == "mysql" {
        assert!(answer.starts_with("CONNECTION_FAILED"));
    } else {
        assert_eq!(answer, "label\nsample");
    }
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
