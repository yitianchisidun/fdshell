//! Encrypted MCP history. Detail is fetched only for the selected event. All operations, including the startup check, run on the DB worker.
mod sealed;
use super::Entry;
use rusqlite::{Connection, Error, OpenFlags, Result, Row, types::Value};
use std::{
    borrow::Borrow,
    path::Path,
    time::{Duration, UNIX_EPOCH},
};

// Persisted indices are append-only. Migrate the schema before changing them.
const CLIENTS: &[&str] = &[
    "MCP",
    "Codex",
    "Claude",
    "Cursor",
    "VS Code",
    "Windsurf",
    "Cline",
    "Roo Code",
    "Gemini CLI",
    "WorkBuddy",
    "CodeBuddy",
];
pub(crate) const SERVICES: &[&str] = &[
    "MCP",
    "SSH / SFTP",
    "MySQL",
    "PostgreSQL",
    "Redis",
    "MQTT",
    "Kafka",
    "RocketMQ",
    "RabbitMQ",
    "Docker",
    "达梦 DM8",
];
const ACTIONS: &[&str] = &[
    "客户端接入",
    "客户端断开",
    "只读授权",
    "撤销授权",
    "工具调用",
    "拒绝调用",
    "批准执行",
    "执行完成",
    "执行超时",
    "读取资源",
    "取消执行",
    "按配置执行",
    "自定义授权",
    "完整授权",
    "恢复申请",
    "客户端关闭输入",
    "空闲会话已释放",
    "通信中断",
    "请求过于频繁，已断开",
    "桌面端断开会话",
    "单次读取授权",
    "配对只读授权",
    "恢复配对只读",
];
const COMMANDS: &[&str] = &[
    "fdshell_status()",
    "fdshell_ssh_metrics()",
    "fdshell_sql_summary()",
    "fdshell_redis_summary()",
    "fdshell_ssh_exec(…)",
    "fdshell_sql_inspect(databases)",
    "fdshell_sql_inspect(time)",
    "fdshell_sql_inspect(loaded_databases)",
    "fdshell_redis_inspect(PING)",
    "fdshell_redis_inspect(DBSIZE)",
    "fdshell_release_access()",
    "resources/read(summary)",
    "fdshell_ssh_exec(docker images)",
    "fdshell_ssh_exec(docker ps)",
    "fdshell_ssh_exec(df -h)",
    "fdshell_ssh_exec(uptime)",
    "fdshell_ssh_exec(pwd)",
    "fdshell_ssh_exec(ls)",
    "fdshell_ssh_exec(free -h)",
    "fdshell_connections()",
    "fdshell_sql_query(…)",
    "fdshell_sql_update(…)",
    "fdshell_redis_get(…)",
    "fdshell_redis_set(…)",
    "fdshell_mqtt_inspect(connect)",
    "fdshell_mqtt_subscribe(…)",
    "fdshell_mqtt_publish(…)",
    "fdshell_docker_list(…)",
    "fdshell_docker_inspect(…)",
    "fdshell_docker_logs(…)",
    "fdshell_docker_control(start)",
    "fdshell_docker_control(stop)",
    "fdshell_docker_control(restart)",
    "fdshell_docker_control(pause)",
    "fdshell_docker_control(unpause)",
    "fdshell_kafka_list(…)",
    "fdshell_kafka_detail(…)",
    "fdshell_kafka_groups(…)",
    "fdshell_kafka_lag(…)",
    "fdshell_kafka_read(…)",
    "fdshell_kafka_publish(…)",
    "fdshell_rocketmq_list(…)",
    "fdshell_rocketmq_detail(…)",
    "fdshell_rocketmq_read(…)",
    "fdshell_rocketmq_publish(…)",
    "fdshell_rabbitmq_list(…)",
    "fdshell_rabbitmq_exchanges(…)",
    "fdshell_rabbitmq_bindings(…)",
    "fdshell_rabbitmq_publish(…)",
    "fdshell_rabbitmq_requeue(…)",
    "fdshell_kafka_brokers(…)",
    "fdshell_rocketmq_lag(…)",
    "fdshell_docker_hub(…)",
    "fdshell_docker_plan(…)",
    "fdshell_docker_deploy(…)",
    "fdshell_sql_add_column(…)",
    "fdshell_sql_catalog(…)",
    "fdshell_sql_manage(…)",
    "fdshell_sql_insert(…)",
    "fdshell_kafka_create(…)",
    "fdshell_rabbitmq_declare(…)",
    "fdshell_rabbitmq_exchange(…)",
    "fdshell_rabbitmq_bind(…)",
    "fdshell_rabbitmq_ack(…)",
    "fdshell_mqtt_shared(…)",
    "fdshell_mqtt_retain(…)",
    "fdshell_mqtt_clear_retained(…)",
    "fdshell_ssh_monitor(…)",
    "fdshell_ssh_processes(…)",
    "fdshell_ssh_stop(…)",
    "fdshell_sftp_list(…)",
    "fdshell_sftp_read(…)",
    "fdshell_sftp_write(…)",
    "fdshell_sftp_manage(…)",
    "fdshell_redis_console(…)",
    "fdshell_redis_scan(…)",
    "fdshell_redis_read(…)",
    "fdshell_redis_hset(…)",
    "fdshell_redis_expire(…)",
    "fdshell_docker_engine(…)",
    "fdshell_docker_resource(…)",
    "fdshell_docker_create(…)",
    "fdshell_docker_rename(…)",
    "fdshell_queue_probe(…)",
    "fdshell_sftp_log(…)",
    "fdshell_request_access()",
];
const APP_ID: i64 = 0x46444D43;
const VERSION: i64 = 4;
const SCHEMA: &[&str] = &[
    "CREATE TABLE events (
        id INTEGER PRIMARY KEY AUTOINCREMENT CHECK(id>0),
        at_ms INTEGER NOT NULL CHECK(at_ms>=0),
        client INTEGER NOT NULL CHECK(client BETWEEN 0 AND 4),
        session INTEGER CHECK(session>0),
        target INTEGER CHECK(target>0),
        service INTEGER NOT NULL CHECK(service BETWEEN 0 AND 4),
        action INTEGER NOT NULL CHECK(action BETWEEN 0 AND 10),
        command INTEGER CHECK(command BETWEEN 0 AND 17),
        ok INTEGER NOT NULL CHECK(ok IN (0,1))
    ) STRICT",
    "CREATE INDEX events_service ON events(service,id)",
    "CREATE INDEX events_result ON events(ok,id)",
    "CREATE INDEX events_session ON events(session,id)",
    "CREATE INDEX events_target ON events(target,id)",
];

fn ordinal(values: &[&str], value: &str) -> Result<usize> {
    values
        .iter()
        .position(|text| *text == value)
        .ok_or(Error::InvalidQuery)
}
fn label(values: &[&'static str], index: usize) -> Result<&'static str> {
    values.get(index).copied().ok_or(Error::InvalidQuery)
}
// Unknown clients get an opaque, bounded display tag. Never store arbitrary
// clientInfo text or turn it into an authority. Legacy ordinals remain intact.
const TAG_BASE: usize = 1 << 24;
fn tagged_client(name: &str) -> Option<usize> {
    let hex = name.get(4..)?;
    if !name.get(..4)?.eq_ignore_ascii_case("MCP-")
        || hex.len() != 6
        || !hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(TAG_BASE + usize::from_str_radix(hex, 16).ok()?)
}
fn client_parts(value: &str) -> (usize, Option<i64>) {
    let (name, session) = match value.split_once(" #") {
        Some((name, id)) if id.bytes().all(|b| b.is_ascii_digit()) => {
            (name, id.parse::<i64>().ok().filter(|n| *n > 0))
        }
        _ => (value, None),
    };
    match CLIENTS
        .iter()
        .position(|value| value.eq_ignore_ascii_case(name))
    {
        Some(kind) => (kind, session),
        None => tagged_client(name).map_or((0, None), |kind| (kind, session)),
    }
}

fn legacy_row(row: &Row<'_>) -> Result<(u64, Entry)> {
    let client = label(CLIENTS, row.get(2)?)?;
    let client = match row.get::<_, Option<u64>>(3)? {
        Some(session) => format!("{client} #{session}"),
        None => client.to_owned(),
    };
    let at = UNIX_EPOCH
        .checked_add(Duration::from_millis(row.get(1)?))
        .ok_or(Error::InvalidQuery)?;
    Ok((
        row.get(0)?,
        Entry {
            at,
            client,
            target: row.get(4)?,
            service: label(SERVICES, row.get(5)?)?,
            action: label(ACTIONS, row.get(6)?)?,
            command: row
                .get::<_, Option<usize>>(7)?
                .map(|kind| label(COMMANDS, kind))
                .transpose()?,
            detail: None,
            ok: match row.get::<_, i64>(8)? {
                0 => false,
                1 => true,
                _ => return Err(Error::InvalidQuery),
            },
        },
    ))
}

pub(crate) struct Store(
    Connection,
    sealed::Keys,
    i64,
    #[cfg(test)] pub(super) super::journal::timing::Samples,
);

fn schema(db: &Connection) -> Result<Vec<String>> {
    db.prepare("SELECT sql FROM sqlite_schema WHERE name!='sqlite_sequence' ORDER BY rowid")?
        .query_map([], |row| row.get(0))?
        .collect()
}
fn high_water(db: &Connection) -> Result<i64> {
    let (count, seq, largest): (i64, i64, i64) = db.query_row(
        "SELECT count(*),max(seq),coalesce((SELECT max(id) FROM events),0)
         FROM sqlite_sequence WHERE name='events'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if count != 1 || seq < largest {
        return Err(Error::InvalidQuery);
    }
    Ok(seq)
}
fn initialize(db: &Connection, prior: Option<i64>) -> Result<sealed::Keys> {
    let mut seq = 0;
    if let Some(version) = prior {
        let mut original = SCHEMA[0].to_owned();
        if version == 1 {
            original = original
                .replace("action BETWEEN 0 AND 10", "action BETWEEN 0 AND 5")
                .replace("command BETWEEN 0 AND 17", "command BETWEEN 0 AND 3");
        }
        let old = schema(db)?;
        if old.first() != Some(&original) || old[1..] != SCHEMA[1..] {
            return Err(Error::InvalidQuery);
        }
        seq = high_water(db)?;
        db.execute("ALTER TABLE events RENAME TO prior_events", [])?;
    }
    db.execute(sealed::TABLE, [])?;
    db.execute(sealed::KEYS, [])?;
    let keys = sealed::Keys::create(db)?;
    if prior.is_some() {
        {
            // Stream the old table inside the same transaction. Never stage a plaintext copy.
            let mut read = db.prepare("SELECT * FROM prior_events ORDER BY id")?;
            for row in read.query_map([], legacy_row)? {
                let (id, event) = row?;
                keys.insert(
                    db,
                    i64::try_from(id).map_err(|_| Error::InvalidQuery)?,
                    &event,
                )?;
            }
        }
        db.execute("DROP TABLE prior_events", [])?;
    }
    for statement in &SCHEMA[1..] {
        db.execute(statement, [])?;
    }
    db.execute(sealed::DETAILS, [])?;
    db.execute("DELETE FROM sqlite_sequence WHERE name='events'", [])?;
    db.execute(
        "INSERT INTO sqlite_sequence(name,seq) VALUES('events',?)",
        [seq],
    )?;
    db.pragma_update(None, "application_id", APP_ID)?;
    db.pragma_update(None, "user_version", VERSION)?;
    Ok(keys)
}
impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let exists = path != Path::new(":memory:")
            && path
                .try_exists()
                .map_err(|_| Error::InvalidPath(path.to_owned()))?;
        let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        if !exists {
            flags |= OpenFlags::SQLITE_OPEN_CREATE;
        }
        let mut db = Connection::open_with_flags(path, flags)?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF; PRAGMA secure_delete=ON; PRAGMA synchronous=EXTRA; PRAGMA temp_store=MEMORY;")?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let app: i64 = tx.query_row("PRAGMA application_id", [], |row| row.get(0))?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        let keys = match (app, version) {
            (0, 0) if !exists && schema(&tx)?.is_empty() => initialize(&tx, None)?,
            (APP_ID, 1 | 2) => initialize(&tx, Some(version))?,
            (APP_ID, 3 | VERSION) => {
                let mut actual = schema(&tx)?;
                if version == VERSION && actual.pop().as_deref() != Some(sealed::DETAILS) {
                    return Err(Error::InvalidQuery);
                }
                if actual.get(..2)
                    != Some(&[sealed::TABLE.to_string(), sealed::KEYS.to_string()][..])
                    || actual[2..] != SCHEMA[1..]
                {
                    return Err(Error::InvalidQuery);
                }
                if version == 3 {
                    tx.execute(sealed::DETAILS, [])?;
                    tx.pragma_update(None, "user_version", VERSION)?;
                }
                sealed::Keys::load(&tx)?
            }
            _ => return Err(Error::InvalidQuery),
        };
        let integrity: String = tx.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if integrity != "ok" {
            return Err(Error::InvalidQuery);
        }
        let seq = high_water(&tx)?;
        tx.commit()?;
        // Only enter WAL after validation/migration. One local worker owns all
        // writes and checkpoints. Keep synchronous=EXTRA for both modes.
        if path != Path::new(":memory:") && !path.to_string_lossy().starts_with(r"\\") {
            let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
            if mode == "wal" {
                db.pragma_update(None, "wal_autocheckpoint", 512)?;
            }
        }
        Ok(Self(
            db,
            keys,
            seq,
            #[cfg(test)]
            Default::default(),
        ))
    }
    #[cfg(test)]
    fn append(&mut self, e: &Entry) -> Result<()> {
        self.append_batch([e])
    }
    pub(super) fn append_batch(
        &mut self,
        entries: impl IntoIterator<Item = impl Borrow<Entry>>,
    ) -> Result<()> {
        #[cfg(test)]
        let mut clock = std::time::Instant::now();
        let mut next = self.2;
        let tx = self.0.transaction()?;
        for e in entries {
            next = next.checked_add(1).ok_or(Error::InvalidQuery)?;
            self.1.insert(&tx, next, e.borrow())?;
        }
        #[cfg(test)]
        self.3.lap(&mut clock, "insert");
        tx.commit()?;
        #[cfg(test)]
        self.3.lap(&mut clock, "commit");
        self.2 = next;
        Ok(())
    }

    pub fn detail(&self, id: u64) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        self.0.prepare_cached("SELECT events.*, details.body FROM events LEFT JOIN details ON details.event=events.id WHERE events.id=?")?
            .query_row([id],|r| self.1.detail(r)).optional().map(Option::flatten)
    }
    pub fn delete(&mut self, id: Option<u64>) -> Result<()> {
        if let Some(id) = id {
            self.0.execute("DELETE FROM events WHERE id=?", [id])?;
        } else {
            self.0.execute("DELETE FROM events", [])?;
        }
        // A deleted event should not remain in an older encrypted WAL frame.
        let (busy, _, _): (i64, i64, i64) =
            self.0
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
        if busy != 0 {
            return Err(Error::InvalidQuery);
        }
        Ok(())
    }

    #[cfg(test)]
    fn page(
        &self,
        before: Option<u64>,
        service: &str,
        ok: Option<bool>,
        term: &str,
    ) -> Result<super::journal::Rows> {
        self.scan(
            before.map(|before| super::journal::Cursor {
                ceiling: before.saturating_sub(1),
                skip: 0,
                total: 0,
            }),
            service,
            ok,
            term,
        )
        .map(|(rows, _)| rows)
    }

    pub(super) fn scan(
        &self,
        cursor: Option<super::journal::Cursor>,
        service: &str,
        ok: Option<bool>,
        term: &str,
    ) -> Result<super::journal::Batch> {
        use super::journal::PAGE;
        let ceiling = cursor.map_or(i64::MAX, |c| c.ceiling.min(i64::MAX as u64) as i64);
        let term = term.trim().to_ascii_lowercase();
        let mut sql = String::from("SELECT * FROM events WHERE id<=?");
        let mut args = vec![Value::Integer(ceiling)];
        match service {
            "" => {}
            "SQL" => {
                sql.push_str(" AND service IN (?,?,?)");
                for driver in ["MySQL", "PostgreSQL", "达梦 DM8"] {
                    args.push(self.1.tag("service", ordinal(SERVICES, driver)? as i64)?);
                }
            }
            name => {
                let Ok(kind) = ordinal(SERVICES, name) else {
                    return Ok((vec![], 0));
                };
                sql.push_str(" AND service=?");
                args.push(self.1.tag("service", kind as i64)?);
            }
        }
        if let Some(ok) = ok {
            sql.push_str(" AND ok=?");
            args.push(self.1.tag("ok", i64::from(ok))?);
        }
        if !term.is_empty() {
            if let Ok(id) = term.strip_prefix('#').unwrap_or(&term).parse::<i64>() {
                sql.push_str(" AND (id=? OR session=? OR target=?)");
                args.extend([
                    Value::Integer(id),
                    self.1.tag("session", id)?,
                    self.1.tag("target", id)?,
                ]);
            } else if term.contains(" #") {
                let (kind, session) = client_parts(term.as_str());
                let Some(session) = session else {
                    return Ok((vec![], 0));
                };
                sql.push_str(" AND client=? AND session=?");
                args.extend([
                    self.1.tag("client", kind as i64)?,
                    self.1.tag("session", session)?,
                ]);
            } else {
                let mut conditions = Vec::new();
                if let Some(kind) = tagged_client(&term) {
                    conditions.push("client=?".to_string());
                    args.push(self.1.tag("client", kind as i64)?);
                }
                for (column, dict) in [
                    ("client", CLIENTS),
                    ("service", SERVICES),
                    ("action", ACTIONS),
                    ("command", COMMANDS),
                ] {
                    for (i, name) in dict.iter().enumerate() {
                        if name.to_ascii_lowercase().contains(&term) {
                            conditions.push(format!("{column}=?"));
                            args.push(self.1.tag(column, i as i64)?);
                        }
                    }
                }
                if conditions.is_empty() {
                    return Ok((vec![], 0));
                }
                sql.push_str(&format!(" AND ({})", conditions.join(" OR ")));
            }
        }
        // Read a bounded page of encrypted records. Count only at the start
        // of a filtered snapshot; subsequent turns reuse its size.
        let count = if cursor.is_none() && args.len() > 1 {
            Some(sql.replacen("SELECT *", "SELECT COUNT(*)", 1))
        } else {
            None
        };
        sql.push_str(" ORDER BY id DESC LIMIT ? OFFSET ?");
        args.push(Value::Integer((PAGE + 1) as i64));
        args.push(Value::Integer(
            cursor.map_or(0, |c| c.skip.min(i64::MAX as usize) as i64),
        ));
        let rows = self
            .0
            .prepare_cached(&sql)?
            .query_map(rusqlite::params_from_iter(&args), |r| self.1.decode(r))?
            .collect::<Result<super::journal::Rows>>()?;
        let total = if let Some(cursor) = cursor {
            cursor.total
        } else if rows.len() <= PAGE {
            rows.len()
        } else if let Some(count) = count {
            self.0
                .prepare_cached(&count)?
                .query_row(rusqlite::params_from_iter(&args[..args.len() - 2]), |r| {
                    r.get(0)
                })?
        } else {
            self.0
                .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))?
        };
        Ok((rows, total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migrate_v1_preserves_cursor_and_entries() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!(
            "fdshell-v1-{:016x}.sqlite3",
            getrandom::u64().map_err(|_| Error::InvalidQuery)?
        ));
        let conn = Connection::open(&path)?;
        conn.execute(
            SCHEMA[0]
                .replace("action BETWEEN 0 AND 10", "action BETWEEN 0 AND 5")
                .replace("command BETWEEN 0 AND 17", "command BETWEEN 0 AND 3")
                .as_str(),
            [],
        )?;
        for sql in &SCHEMA[1..] {
            conn.execute(sql, [])?;
        }
        conn.execute("INSERT INTO events VALUES(11,12345,0,77,1,1,4,1,1)", [])?;
        conn.execute("UPDATE sqlite_sequence SET seq=22 WHERE name='events'", [])?;
        conn.pragma_update(None, "user_version", 1)?;
        conn.pragma_update(None, "application_id", APP_ID)?;
        drop(conn);
        let mut store = Store::open(&path)?;
        let mut event = sample();
        event.action = "批准执行";
        event.command = Some("fdshell_ssh_exec(…)");
        store.append(&event)?;
        let rows = store.page(None, "", None, "")?;
        assert_eq!(rows.iter().map(|v| v.0).collect::<Vec<_>>(), vec![23, 11]);
        drop(store);
        std::fs::remove_file(path)?;
        Ok(())
    }
    #[test]
    fn registered_operations_have_audit_ids_and_unique_names() {
        let mut seen = std::collections::HashSet::new();
        for tool in super::super::providers::TOOLS {
            assert!(seen.insert(tool.name));
            let schema = tool.schema();
            assert_eq!(schema["name"], tool.name);
            if let Some(cases) = schema["inputSchema"]["properties"]["command"]["enum"].as_array() {
                for cmd in cases {
                    assert!(
                        tool.audit_command(cmd.as_str().unwrap_or_default())
                            .is_some_and(|c| COMMANDS.contains(&c))
                    );
                }
                assert!(tool.audit_command("unknown").is_none());
            } else if tool.name == "fdshell_docker_control" {
                let actions =
                    schema["inputSchema"]["properties"]["command"]["properties"]["action"]["enum"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                assert_eq!(actions.len(), 5);
                for action in actions {
                    let line = serde_json::json!({"action":action,"id":"a".repeat(64)}).to_string();
                    assert!(
                        tool.audit_command(&line)
                            .is_some_and(|c| COMMANDS.contains(&c))
                    );
                }
            } else if schema["inputSchema"]["properties"]["command"]["type"] == "object" {
                assert!(COMMANDS.contains(&format!("{}(…)", tool.name).as_str()));
            } else {
                assert!(
                    tool.name == super::super::providers::EXEC
                        && tool
                            .audit_command("other")
                            .is_some_and(|c| COMMANDS.contains(&c))
                );
            }
            for driver in tool.drivers {
                let p = crate::Profile::new(driver);
                assert!(SERVICES.contains(&p.label()));
            }
        }
    }
    fn sample() -> Entry {
        Entry {
            at: UNIX_EPOCH + Duration::from_secs(12345),
            client: "Codex #71".into(),
            target: Some(1888),
            service: "MySQL",
            action: "工具调用",
            command: Some("fdshell_sql_summary()"),
            detail: None,
            ok: true,
        }
    }
    #[test]
    fn anonymous_tags_round_trip_without_exposing_reported_names()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!(
            "fdshell-audit-tag-{:016x}.sqlite3",
            getrandom::u64().map_err(|_| Error::InvalidQuery)?
        ));
        let mut db = Store::open(&path)?;
        let mut entry = sample();
        entry.client = "MCP-ABCD01 #12430".to_owned();
        db.append(&entry)?;
        for term in ["mcp-abcd01", "MCP-ABCD01 #12430", "#12430"] {
            assert_eq!(db.page(None, "", None, term)?[0].1.client, entry.client);
        }
        drop(db);
        std::fs::remove_file(path)?;
        Ok(())
    }
    #[test]
    fn dm_audit_preserves_existing_ordinals_and_sql_filter()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(ordinal(SERVICES, "Docker")?, 9);
        assert_eq!(ordinal(SERVICES, "达梦 DM8")?, 10);
        let path = std::env::temp_dir().join(format!(
            "fdshell-audit-dm-{:016x}.sqlite3",
            getrandom::u64().map_err(|_| Error::InvalidQuery)?
        ));
        let mut db = Store::open(&path)?;
        let mut event = sample();
        db.append(&event)?;
        event.service = "达梦 DM8";
        event.ok = false;
        db.append(&event)?;
        drop(db);
        let db = Store::open(&path)?;
        assert_eq!(db.page(None, "SQL", None, "")?.len(), 2);
        assert_eq!(db.page(None, "达梦 DM8", Some(false), "dm8")?.len(), 1);
        assert!(db.page(None, "MySQL", Some(false), "")?.is_empty());
        drop(db);
        std::fs::remove_file(path)?;
        Ok(())
    }
    #[test]
    fn encrypted_details_migrate_lazily_and_delete_with_the_event()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!(
            "fdshell-audit-{:016x}.sqlite3",
            getrandom::u64().map_err(|_| Error::InvalidQuery)?
        ));
        let mut db = Store::open(&path)?;
        db.append(&sample())?;
        db.0.execute("DROP TABLE details", [])?;
        db.0.pragma_update(None, "user_version", 3)?;
        drop(db);
        let mut db = Store::open(&path)?;
        assert!(db.detail(1)?.is_none());
        let mut event = sample();
        event.detail = Some("ls -l /var/log/fixture_82".into());
        db.append(&event)?;
        event.detail = Some("X".repeat(8193));
        assert!(db.append(&event).is_err());
        assert_eq!(db.page(None, "", None, "")?.len(), 2);
        event.detail = Some("cat /etc/os-release".into());
        db.append(&event)?;
        drop(db);
        assert!(
            !std::fs::read(&path)?
                .windows(10)
                .any(|s| s == b"fixture_82")
        );
        let mut db = Store::open(&path)?;
        assert_eq!(
            db.page(None, "", None, "")?[0].1.detail.as_deref(),
            Some("")
        );
        assert_eq!(db.detail(3)?, event.detail);
        db.0.execute(
            "UPDATE details SET body=(SELECT body FROM details WHERE event=2) WHERE event=3",
            [],
        )?;
        assert!(db.detail(3).is_err());
        db.delete(Some(3))?;
        db.delete(None)?;
        let count: i64 =
            db.0.query_row("SELECT COUNT(*) FROM details", [], |r| r.get(0))?;
        assert_eq!(count, 0);
        drop(db);
        std::fs::remove_file(path)?;
        Ok(())
    }
    #[test]
    fn batch_failure_rolls_back_rows_details_and_sequence() -> Result<()> {
        let mut db = Store::open(Path::new(":memory:"))?;
        let mut first = sample();
        first.detail = Some("one".into());
        let mut bad = sample();
        bad.detail = Some("X".repeat(8193));
        assert!(db.append_batch([&first, &bad]).is_err());
        assert_eq!(db.2, 0);
        assert!(db.page(None, "", None, "")?.is_empty());
        assert!(db.detail(1)?.is_none());
        db.append_batch([&first, &sample()])?;
        assert_eq!(db.2, 2);
        assert_eq!(db.detail(1)?, first.detail);
        Ok(())
    }
    #[test]
    fn persistent_cursor_delete_and_clear() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!(
            "fdshell-audit-{:032x}.sqlite3",
            getrandom::u64().map_err(|_| Error::InvalidQuery)?
        ));
        let mut db = Store::open(&path)?;
        for _ in 0..215 {
            db.append(&sample())?;
        }
        drop(db);
        let mut db = Store::open(&path)?;
        let first = db.page(None, "SQL", Some(true), "SQL_summary")?;
        assert_eq!(first.len(), 51);
        assert_eq!(first[0].0, 215);
        for service in ["", "SQL"] {
            let (_, total) = db.scan(None, service, None, "")?;
            assert_eq!(total, 215);
            let cursor = super::super::journal::Cursor {
                ceiling: 215,
                skip: 200,
                total,
            };
            let (last, n) = db.scan(Some(cursor), service, None, "")?;
            assert_eq!((last[0].0, last.len(), n), (15, 15, 215));
        }
        assert_eq!(
            db.page(Some(first[49].0), "MySQL", None, "codex #71")?[0].0,
            165
        );
        assert_eq!(db.page(Some(16), "", None, "#1888")?.len(), 15);
        assert!(db.page(None, "Redis", None, "")?.is_empty());
        assert!(db.page(None, "", Some(false), "")?.is_empty());
        db.append(&sample())?;
        let window = super::super::journal::Cursor {
            ceiling: 215,
            skip: 150,
            total: 215,
        };
        let (snapshot, total) = db.scan(Some(window), "SQL", Some(true), "SQL_summary")?;
        assert_eq!((snapshot[0].0, total), (65, 215));
        assert_eq!(db.scan(None, "SQL", Some(true), "SQL_summary")?.1, 216);
        db.delete(Some(216))?;
        db.delete(Some(215))?;
        assert_eq!(db.page(None, "", None, "工具")?[0].0, 214);
        db.delete(None)?;
        assert!(db.page(None, "", None, "")?.is_empty());
        drop(db);
        let mut db = Store::open(&path)?;
        db.append(&sample())?;
        assert_eq!(db.page(None, "", None, "")?[0].0, 217);
        db.0.execute("UPDATE events SET payload=zeroblob(92)", [])?;
        assert!(db.page(None, "", None, "").is_err());
        db.0.pragma_update(None, "user_version", VERSION + 1)?;
        drop(db);
        assert!(Store::open(&path).is_err());
        std::fs::remove_file(path)?;
        Ok(())
    }
    #[test]
    fn sensitive_strings_do_not_reach_disk() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!(
            "fdshell-private-{:016x}.sqlite3",
            getrandom::u64().map_err(|_| Error::InvalidQuery)?
        ));
        let mut db = Store::open(&path)?;
        let mut event = sample();
        event.client = "untrusted private label".into();
        db.append(&event)?;
        assert_eq!(db.page(None, "", None, "")?[0].1.client, "MCP");
        let protected:bool=db.0.query_row("SELECT typeof(target)='blob' AND length(payload)=92 AND typeof(action)='blob' FROM events",[],|r|r.get(0))?;
        assert!(protected);
        db.0.execute("UPDATE events SET target=client", [])?;
        assert!(db.page(None, "", None, "").is_err());
        event.command = Some("private");
        assert!(db.append(&event).is_err());
        drop(db);
        assert!(!std::fs::read(&path)?.windows(7).any(|s| s == b"private"));
        std::fs::remove_file(path)?;
        Ok(())
    }
}
