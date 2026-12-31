//! Per-session handles resolve only against an enabled desktop connection.
//! Configuration changes invalidate old handles and cancel pending operations.
use super::{
    Entry, Stats,
    consent::{self, Scope},
    journal::Journal,
    providers::{TOOLS, Tool},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::watch;
const EXPIRED: &str = "CONNECTION_EXPIRED: call fdshell_connections in this session to get current handles. Do not replay operations automatically.";
const DENIED: &str =
    "PERMISSION_DENIED: check the driver and allowed commands in fdshell_connections.";
const EXECUTION_TIMEOUT: &str =
    "EXECUTION_TIMEOUT: remote outcome unknown. Check state before retrying.";
pub(super) const LIST: &str = "fdshell_connections";
pub(super) const REQUEST: &str = "fdshell_request_access";
const PAGE: usize = 16;
mod coverage;

pub(crate) fn discoverable(p: &crate::Profile) -> bool {
    p.mcp_access && p.valid() && TOOLS.iter().any(|t| t.eligible(p))
}
struct Catalog {
    revision: u64,
    profiles: Vec<crate::Profile>,
    updated: RwLock<Instant>,
    directories: RwLock<HashMap<u64, (Instant, String)>>,
    metrics: RwLock<HashMap<u64, (Instant, Stats)>>,
}
#[derive(Clone)]
pub(crate) struct Access(watch::Sender<Option<Arc<Catalog>>>, consent::Pairings);
impl Default for Access {
    fn default() -> Self {
        Self(watch::channel(None).0, Default::default())
    }
}
impl Access {
    pub(crate) fn pairings(&self) -> &consent::Pairings {
        &self.1
    }

    pub(super) fn clear(&self) {
        self.1.reset(None);
        self.0.send_replace(None);
    }
    pub(crate) fn needs_refresh(&self, online: bool) -> bool {
        self.0.borrow().as_ref().is_none_or(|c| {
            online
                && !c.profiles.is_empty()
                && c.updated
                    .read()
                    .is_ok_and(|t| t.elapsed() >= Duration::from_secs(1))
        })
    }
    #[cfg(test)]
    pub(crate) fn refresh(
        &self,
        profiles: &[crate::Profile],
        snapshot: impl Fn(&crate::Profile) -> Option<Stats>,
    ) {
        self.refresh_desktop(profiles, snapshot, |_| None);
    }
    pub(crate) fn refresh_desktop(
        &self,
        profiles: &[crate::Profile],
        snapshot: impl Fn(&crate::Profile) -> Option<Stats>,
        directory: impl Fn(u64) -> Option<String>,
    ) {
        // A changed ceiling, credential or target must invalidate all old
        // handles even if the caller forgot to explicitly revoke first.
        let current = self.0.borrow().clone().filter(|c| {
            profiles
                .iter()
                .filter(|p| discoverable(p))
                .eq(c.profiles.iter())
        });
        let catalog = if let Some(c) = current {
            c
        } else {
            let Ok(revision) = getrandom::u64() else {
                return;
            };
            let c = Arc::new(Catalog {
                revision,
                profiles: profiles
                    .iter()
                    .filter(|p| discoverable(p))
                    .cloned()
                    .collect(),
                updated: RwLock::new(Instant::now()),
                directories: Default::default(),
                metrics: Default::default(),
            });
            self.1.reset(Some(revision));
            self.0.send_replace(Some(c.clone()));
            c
        };
        let now = Instant::now();
        let dirs = catalog
            .profiles
            .iter()
            .filter(|p| matches!(p.driver.as_str(), "postgres" | "mysql" | "dm"))
            .filter_map(|p| {
                let mut data = directory(p.id)?;
                if !p.database.is_empty() {
                    let page: Value = serde_json::from_str(&data).ok()?;
                    let names: Vec<_> = page["databases"].as_array()?.iter()
                        .filter(|name| name.as_str() == Some(&p.database)).collect();
                    data = json!({"source":"desktop","page":1,"more":false,"truncated":false,"databases":names}).to_string();
                }
                Some((p.id, (now, data)))
            })
            .collect();
        if let Ok(mut cache) = catalog.directories.write() {
            *cache = dirs;
        }
        let rows = catalog
            .profiles
            .iter()
            .filter_map(|p| Some((p.id, (now, snapshot(p)?))))
            .collect();
        if let Ok(mut stamp) = catalog.updated.write() {
            *stamp = now;
        }
        if let Ok(mut cache) = catalog.metrics.write() {
            *cache = rows;
        }
    }
}
enum Action {
    List(usize),
    Capabilities,
    Approve(&'static str, Scope),
    Metric(&'static str),
    Run(&'static Tool, String),
}
pub(super) struct Request {
    action: Action,
    handle: String,
    client: String,
    command: &'static str,
    database: Option<String>,
}
// Resolve only a known capability. No business arguments or remote execution
// are accepted on the approval-only path.
fn approval(args: &serde_json::Map<String, Value>) -> Option<Action> {
    use super::providers::{EXEC, SQL};
    let name = args.get("tool")?.as_str()?;
    let preset = if args.len() == 3 {
        Some(args.get("preset")?.as_str()?)
    } else {
        None
    };
    if let Some(snapshot) = [
        "fdshell_ssh_metrics",
        "fdshell_sql_summary",
        "fdshell_redis_summary",
    ]
    .into_iter()
    .find(|n| *n == name)
    {
        return preset
            .is_none()
            .then_some(Action::Approve(snapshot, Scope::Snapshot));
    }
    let tool = TOOLS.iter().find(|t| t.name == name)?;
    let need = match (name, preset) {
        (EXEC, Some("shell")) => Scope::Shell,
        (EXEC, Some(key)) => Scope::Command(tool.preset(key)?),
        (EXEC, None) => return None,
        (SQL, Some("loaded_databases")) => Scope::Directory,
        (_, None) => consent::scope(tool, "")?,
        _ => return None,
    };
    Some(Action::Approve(tool.name, need))
}
pub(super) fn request(params: &Value, client: &str) -> Option<Request> {
    if !params
        .as_object()?
        .keys()
        .all(|k| matches!(k.as_str(), "name" | "arguments" | "_meta"))
    {
        return None;
    }
    let name = params["name"].as_str()?;
    let empty = serde_json::Map::new();
    let args = match params.get("arguments") {
        None => &empty,
        Some(a) => a.as_object()?,
    };
    let mut handle = String::new();
    let mut database = None;
    let (action, command) = if name == LIST && !args.contains_key("connectionId") {
        if args.keys().any(|k| k != "offset") {
            return None;
        }
        let offset = match args.get("offset") {
            Some(o) => usize::try_from(o.as_u64()?).ok()?,
            None => 0,
        };
        (Action::List(offset), "fdshell_connections()")
    } else {
        let raw = args.get("connectionId")?.as_str()?;
        if raw.len() > 80 {
            return None;
        }
        raw.clone_into(&mut handle);
        match (name, args.len()) {
            (LIST, 1) => (Action::Capabilities, "fdshell_connections()"),
            (REQUEST, 2 | 3) => (approval(args)?, "fdshell_request_access()"),
            ("fdshell_ssh_metrics", 1) => (Action::Metric("ssh"), "fdshell_ssh_metrics()"),
            ("fdshell_sql_summary", 1) => (Action::Metric("sql"), "fdshell_sql_summary()"),
            ("fdshell_redis_summary", 1) => (Action::Metric("redis"), "fdshell_redis_summary()"),
            (super::providers::SQL, 3) if args.get("command")?.as_str()? == "databases" => {
                let tool = TOOLS.iter().find(|t| t.name == name)?;
                let offset = u32::try_from(args.get("offset")?.as_u64()?).ok()?;
                let line = format!("databases offset={offset}");
                let audit = tool.audit_command(&line)?;
                (Action::Run(tool, line), audit)
            }
            (_, 2 | 3) => {
                let tool = TOOLS.iter().find(|t| t.name == name)?;
                if args.len() == 3 {
                    if !tool.table_tool() {
                        return None;
                    }
                    let db = args.get("database")?.as_str()?;
                    if db.is_empty()
                        || db.len() > 256
                        || db.trim() != db
                        || db.chars().any(char::is_control)
                    {
                        return None;
                    }
                    database = Some(db.to_owned());
                }
                let line = tool.arguments(args.get("command")?)?;
                let audit = tool.audit_command(&line)?;
                (Action::Run(tool, line), audit)
            }
            _ => return None,
        }
    };
    Some(Request {
        action,
        handle,
        client: client.into(),
        command,
        database,
    })
}
enum Plan<'a> {
    Info(Value),
    Capabilities(&'a crate::Profile),
    Approve(&'a crate::Profile, Scope),
    Directory(&'a crate::Profile),
    Snapshot(&'a crate::Profile, &'static str),
    Execute(&'a Tool, &'a crate::Profile, &'a str),
}
// Bind the actual rendered DDL as well as the requested fields. A change in
// server metadata between preview and confirmation must not silently change SQL.
#[derive(Default)]
struct Rendered {
    expected: Option<[u8; 32]>,
    observed: std::sync::OnceLock<[u8; 32]>,
}
tokio::task_local! { static DDL: Arc<Rendered>; }
pub(in crate::mcp) fn verify_ddl(sql: &str) -> Result<(), &'static str> {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(sql.as_bytes()).into();
    let check = DDL.try_with(|plan| {
        if plan.expected.is_some_and(|expected| expected != digest) {
            return Err(
                "PLAN_CHANGED: the rendered DDL changed. Inspect the table and preview again.",
            );
        }
        plan.observed.set(digest).map_err(|_| DENIED)
    });
    #[cfg(test)]
    if check.is_err() {
        return Ok(());
    }
    check.map_err(|_| DENIED)?
}
fn confirmation(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "fdshell_sql_manage" => "confirmTarget",
        "fdshell_redis_hset" | "fdshell_redis_expire" => "confirmKey",
        "fdshell_docker_create" | "fdshell_docker_rename" => "confirmName",
        "fdshell_sql_insert" | "fdshell_sql_add_column" => "confirmTable",
        _ => return None,
    })
}
/// Tie a successful preview to every argument except the explicit
/// confirmation. Session, connection and revision are bound by the permit.
fn preview_key(
    tool: &str,
    database: &str,
    line: &str,
) -> Result<Option<([u8; 32], bool)>, &'static str> {
    use sha2::{Digest, Sha256};
    let Some(field) = confirmation(tool) else {
        return Ok(None);
    };
    let mut input: Value = serde_json::from_str(line).map_err(|_| DENIED)?;
    let args = input.as_object_mut().ok_or(DENIED)?;
    let confirm = args.remove(field).ok_or(DENIED)?;
    let name = confirm.as_str().ok_or(DENIED)?;
    if !name.is_empty()
        && let Some(table) = args.get("table")
    {
        let target = if table == "" {
            args.get("schema")
        } else {
            Some(table)
        };
        if target.and_then(Value::as_str) != Some(name) {
            return Err("CONFIRM_TARGET_MISMATCH: confirm the exact target shown by preview.");
        }
    }
    if !name.is_empty()
        && match field {
            "confirmKey" => args.get("key").and_then(Value::as_str) != Some(name),
            "confirmName" => args.get("name").and_then(Value::as_str) != Some(name),
            _ => false,
        }
    {
        return Err("CONFIRM_TARGET_MISMATCH: confirm the exact target shown by preview.");
    }
    let canonical = serde_json::to_vec(&(tool, database, args)).map_err(|_| DENIED)?;
    Ok(Some((Sha256::digest(canonical).into(), name.is_empty())))
}
impl Request {
    // Resolve against the saved ceiling before approval. Never mutate the
    // shared profile or a session-wide "current" database.
    fn sql_target<'a>(&'a self, p: &'a crate::Profile) -> Result<&'a str, &'static str> {
        let requested = self.database.as_deref().unwrap_or(&p.database);
        if !p.database.is_empty() && requested != p.database {
            return Err(
                "DATABASE_OUT_OF_SCOPE: this connection is limited to its configured database or schema. Omit database.",
            );
        }
        if requested.is_empty() && p.driver != "dm" {
            // Only a grammar-checked, table-free SELECT can operate without
            // a target. Never infer the target of a write from the last call.
            if let Action::Run(tool, line) = &self.action
                && tool.name == "fdshell_sql_query"
                && let Ok(args) = serde_json::from_str::<Value>(line)
                && args.get("schema").is_none()
                && args.get("table").is_none()
                && let Some(sql) = args["sql"].as_str()
                && crate::query::read::parse_for(sql, p, std::iter::empty()).is_ok()
            {
                return Ok(requested);
            }
            return Err(
                "DATABASE_REQUIRED: list available databases using fdshell_sql_inspect with command databases, then pass database alongside connectionId and command.",
            );
        }
        if (p.driver == "postgres" && requested.len() > 63)
            || (p.driver == "mysql" && requested.chars().count() > 64)
            || (p.driver == "dm" && requested.len() > 128)
        {
            return Err("INVALID_DATABASE: use the exact name returned by fdshell_sql_inspect.");
        }
        Ok(requested)
    }
    fn plan<'a>(
        &'a self,
        c: &'a Catalog,
        target: &mut Option<(u64, &'static str)>,
    ) -> Result<Plan<'a>, &'static str> {
        let session = self.client.rsplit_once(" #").ok_or(EXPIRED)?.1;
        let prefix = format!("{session}.{}.", c.revision);
        if let Action::List(offset) = self.action {
            let items: Vec<_> = c
                .profiles
                .iter()
                .skip(offset)
                .take(PAGE)
                .filter_map(|p| {
                    let tool = TOOLS.iter().find(|t| t.eligible(p))?;
                    let mut item = tool.describe(p, format!("{prefix}{}", p.id));
                    item["name"] = json!(p.name);
                    Some(item)
                })
                .collect();
            let next = offset.saturating_add(items.len());
            let mut page = json!({"session":session,"approvalTool":REQUEST,"autoPrompt":true,"connections":items,"nextOffset":(next<c.profiles.len()).then_some(next)});
            if offset == 0 && c.profiles.is_empty() {
                page["hint"] = json!(
                    "NO_ENABLED_CONNECTIONS: check Allow MCP access on the saved desktop connection and refresh this list."
                );
            }
            return Ok(Plan::Info(page));
        }
        let id = self
            .handle
            .strip_prefix(&prefix)
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or(EXPIRED)?;
        let p = c
            .profiles
            .iter()
            .find(|p| p.id == id && p.mcp_access)
            .ok_or(EXPIRED)?;
        *target = Some((p.id, p.label()));
        match &self.action {
            Action::Capabilities => Ok(Plan::Capabilities(p)),
            Action::Approve(name, scope)
                if (super::providers::snapshot_tool(&p.driver) == Some(*name)
                    || TOOLS.iter().any(|t| t.name == *name && t.eligible(p)))
                    && consent::options(p).contains(scope) =>
            {
                Ok(Plan::Approve(p, *scope))
            }
            Action::Run(t, line)
                if t.name == super::providers::SQL
                    && line == "loaded_databases"
                    && t.permitted(p, line) =>
            {
                Ok(Plan::Directory(p))
            }
            Action::Run(t, line) if t.permitted(p, line) && consent::scope(t, line).is_some() => {
                if t.table_tool() {
                    self.sql_target(p)?;
                }
                Ok(Plan::Execute(t, p, line))
            }
            Action::Metric(kind)
                if matches!(
                    (*kind, p.driver.as_str()),
                    ("ssh", "ssh") | ("sql", "mysql" | "postgres" | "dm") | ("redis", "redis")
                ) =>
            {
                Ok(Plan::Snapshot(p, kind))
            }
            _ => Err(DENIED),
        }
    }
    fn directory(c: &Catalog, id: u64) -> Result<(Instant, String), &'static str> {
        c.directories
            .read()
            .ok()
            .and_then(|dirs| {
                dirs.get(&id)
                    .filter(|(at, _)| at.elapsed() < Duration::from_secs(5))
                    .cloned()
            })
            .ok_or("DIRECTORY_NOT_LOADED: loaded_databases only reads the current desktop page. Request fdshell_sql_inspect with command databases for the live list, or refresh the database list in fdshell. No remote request was sent.")
    }
    fn snapshot(c: &Catalog, id: u64, kind: &str) -> Result<(Instant, String), &'static str> {
        let (at,v)=c.metrics.read().ok().and_then(|m|m.get(&id).copied())
                    .filter(|(at,_)|at.elapsed()<Duration::from_secs(5))
                    .ok_or(match kind {
                        "sql" => "METRICS_UNAVAILABLE: no fresh desktop snapshot. Request fdshell_sql_inspect with command databases for the live list, then fdshell_sql_catalog with action tables. No remote request was sent.",
                        "redis" => "METRICS_UNAVAILABLE: no fresh desktop snapshot. Request fdshell_redis_inspect with command DBSIZE for the live count or fdshell_redis_scan to list keys. No remote request was sent.",
                        "ssh" => "METRICS_UNAVAILABLE: no fresh desktop snapshot. Request fdshell_ssh_monitor for live metrics. No remote request was sent.",
                        _ => DENIED,
                    })?;
        Ok((
            at,
            match (kind, v) {
                ("ssh", Stats::Ssh { cores, memory_kib }) => {
                    json!({"cores":cores,"usedMemoryKiB":memory_kib})
                }
                ("sql", Stats::Mysql(n) | Stats::Postgres(n) | Stats::Dm(n)) => {
                    json!({"loadedTables":n})
                }
                ("redis", Stats::Redis(db, n)) => {
                    json!({"db":db,"scope":"desktop_batch","loadedKeys":n})
                }
                _ => return Err(DENIED),
            }
            .to_string(),
        ))
    }
    fn event(&self, target: Option<(u64, &'static str)>, action: &'static str, ok: bool) -> Entry {
        Entry {
            client: self.client.clone(),
            service: target.map_or("MCP", |t| t.1),
            action,
            command: Some(self.command),
            detail: if matches!(
                action,
                "按配置执行" | "执行完成" | "执行超时" | "取消执行" | "工具调用"
            ) {
                match &self.action {
                    Action::List(n) => Some(serde_json::json!({"offset":n}).to_string()),
                    Action::Run(t, line) => Some(super::detail::scoped(
                        t.name,
                        line,
                        self.database.as_deref(),
                    )),
                    _ => None,
                }
            } else {
                None
            },
            target: target.map(|t| t.0),
            at: SystemTime::now(),
            ok,
        }
    }
    pub(super) async fn complete(
        self,
        db: &Journal,
        reply: Vec<u8>,
        access: Access,
        session: &consent::Session,
        ctx: &eframe::egui::Context,
    ) -> Option<Vec<u8>> {
        #[cfg(test)]
        let mut clock = std::time::Instant::now();
        let mut envelope: Value = serde_json::from_slice(&reply).ok()?;
        let mut revision = access.0.subscribe();
        let catalog = revision.borrow_and_update().clone();
        let mut target = None;
        let mut plan = catalog
            .as_deref()
            .ok_or(EXPIRED)
            .and_then(|c| self.plan(c, &mut target));
        let mut permit = None;
        let need = match &plan {
            Ok(Plan::Approve(p, scope)) => Some((*p, Some(*scope))),
            Ok(Plan::Directory(p)) => Some((*p, Some(Scope::Directory))),
            Ok(Plan::Snapshot(p, _)) => Some((*p, Some(Scope::Snapshot))),
            Ok(Plan::Execute(t, p, line)) => Some((*p, consent::scope(t, line))),
            _ => None,
        };
        if let Some((p, need)) = need {
            let c = catalog.as_ref()?;
            let intent = if matches!(plan, Ok(Plan::Approve(..))) {
                consent::Intent::Preflight
            } else {
                consent::Intent::Operation(self.database.as_deref())
            };
            let auth = tokio::select! {
                biased;
                _=revision.changed()=>Err(EXPIRED),
                grant=session.authorize_request(p,c.revision,need?,intent,ctx)=>grant,
            };
            match auth {
                Ok((grant, fresh)) => {
                    if fresh
                        && !db
                            .persist([self.event(target, grant.audit(p), true)].into())
                            .await
                    {
                        return Some(vec![]);
                    }
                    if !grant.valid() || revision.has_changed().unwrap_or(true) {
                        plan = Err(consent::ENDED);
                    }
                    permit = Some(grant);
                }
                Err(e) => plan = Err(e),
            }
        }
        let mut finished = None;
        let mut cache = None;
        let (action, result) = match plan {
            Err(reason) => ("拒绝调用", Err(reason)),
            Ok(Plan::Capabilities(p)) => {
                let first = TOOLS.iter().find(|tool| tool.eligible(p))?;
                let mut value = first.describe(p, self.handle.clone());
                value["name"] = json!(p.name);
                session.describe(p, catalog.as_ref()?.revision, &mut value);
                value["session"] = json!(self.client.rsplit_once(" #").map(|(_, n)| n));
                value["approvalTool"] = json!(REQUEST);
                value["autoPrompt"] = json!(true);
                value["capabilities"] = capabilities(p, &value);
                ("工具调用", Ok(value.to_string()))
            }
            Ok(Plan::Approve(p, _)) => {
                let mut value = json!({"session": self.client.rsplit_once(" #").map(|(_, n)| n),"connectionId": self.handle, "executed": false});
                session.describe(p, catalog.as_ref()?.revision, &mut value);
                ("工具调用", Ok(value.to_string()))
            }
            Ok(Plan::Directory(p)) => {
                let page = Self::directory(catalog.as_ref()?, p.id).map(|(at, value)| {
                    cache = Some((at, "databaseList", "fdshell_sql_inspect databases"));
                    value
                });
                ("工具调用", page)
            }
            Ok(Plan::Snapshot(p, kind)) => {
                let snapshot = Self::snapshot(catalog.as_ref()?, p.id, kind).map(|(at, value)| {
                    let live = match kind {
                        "sql" => "fdshell_sql_catalog tables",
                        "redis" => "fdshell_redis_scan",
                        _ => "fdshell_ssh_monitor",
                    };
                    cache = Some((at, kind, live));
                    value
                });
                ("工具调用", snapshot)
            }
            Ok(Plan::Info(mut value)) => {
                if let Some(c) = catalog.as_deref()
                    && let Some(items) = value["connections"].as_array_mut()
                    && let Action::List(offset) = self.action
                {
                    for (item, p) in items.iter_mut().zip(c.profiles.iter().skip(offset)) {
                        session.describe(p, c.revision, item);
                    }
                }
                ("工具调用", Ok(value.to_string()))
            }
            Ok(Plan::Execute(tool, p, line)) => {
                let grant = permit.as_mut()?;
                // Sanitize the input exactly once. Persist the start before
                // dispatch, and keep the matching end record until the tool
                // completes or this future is dropped.
                let start = self.event(target, "按配置执行", true);
                let mut guard = Canceled {
                    db,
                    entry: Some(Entry {
                        client: start.client.clone(),
                        detail: start.detail.clone(),
                        action: "取消执行",
                        ok: false,
                        ..start
                    }),
                };
                #[cfg(test)]
                db.timing.lap(&mut clock, "authorization");
                if !db.persist([start].into()).await {
                    return Some(vec![]);
                }
                #[cfg(test)]
                db.timing.lap(&mut clock, "start-write");
                // A cold DM runtime may need a download. Keep that wait
                // cancellable without extending the execution budget of any tool.
                let ready = if p.driver == "dm" {
                    tokio::select! {
                        biased;
                        _ = revision.changed() => Err(EXPIRED),
                        _ = grant.ended() => Err(consent::ENDED),
                        prepared = crate::catalog::dm::prepare_runtime() => prepared.map_err(|_| {
                            "RUNTIME_UNAVAILABLE: check the DM runtime or use the offline installer."
                        }),
                    }
                } else {
                    Ok(())
                };
                let lease = match (tool.name, p.driver.as_str()) {
                    (
                        super::providers::REDIS
                        | "fdshell_redis_get"
                        | "fdshell_redis_console"
                        | "fdshell_redis_scan"
                        | "fdshell_redis_read",
                        "redis",
                    )
                    | (
                        super::providers::SQL | "fdshell_sql_query" | "fdshell_sql_catalog",
                        "postgres" | "mysql",
                    )
                    | (_, "dm") => Some(session.reads(grant)),
                    _ => None,
                };
                let check = preview_key(
                    tool.name,
                    self.database.as_deref().unwrap_or(&p.database),
                    line,
                );
                let mut rendered = Rendered::default();
                let ready=ready.and_then(|()| {
                    if let Some((key,false))=check? {
                        rendered.expected = Some(session.preview(p.id, grant,key,None)
                            .ok_or("PREVIEW_REQUIRED: preview the same target and arguments in this session before confirming.")?);
                    }
                    Ok(())
                });
                let rendered = Arc::new(rendered);
                let execution = async {
                    let mut target = p.clone();
                    if let Some(db) = &self.database {
                        target.database.clone_from(db);
                    }
                    let call = DDL.scope(rendered.clone(), tool.execute(target, line));
                    if let Some(read) = lease {
                        read.run(call).await
                    } else {
                        call.await
                    }
                };
                let outcome = if let Err(reason) = ready {
                    ("取消执行", Err(reason))
                } else if !grant.valid() {
                    ("取消执行", Err(consent::ENDED))
                } else {
                    tokio::select! {
                        biased;
                        _ = revision.changed() => ("取消执行", Err(EXPIRED)),
                        _ = grant.ended() => ("取消执行", Err(consent::ENDED)),
                        r = tokio::time::timeout(Duration::from_secs(15), execution) => match r {
                            Ok(output) => ("执行完成", output),
                            Err(_) => ("执行超时", Err(EXECUTION_TIMEOUT)),
                        }
                    }
                };
                if outcome.1.is_ok()
                    && let Ok(Some((key, true))) = check
                    && (tool.name != "fdshell_sql_manage" || rendered.observed.get().is_some())
                {
                    session.preview(
                        p.id,
                        grant,
                        key,
                        Some(rendered.observed.get().copied().unwrap_or(key)),
                    );
                }
                finished = guard.entry.take();
                outcome
            }
        };
        // A nonzero process exit is still a complete response. Keep stderr and
        // the original exit code available, but mark the operation as failed.
        let succeeded = result.as_ref().is_ok_and(|value| {
            !matches!(&self.action,Action::Run(tool,_) if tool.name==super::providers::EXEC)
                || serde_json::from_str::<Value>(value)
                    .is_ok_and(|output| output["success"] == true)
        });
        let end = match finished {
            Some(event) => Entry {
                at: SystemTime::now(),
                action,
                ok: succeeded,
                ..event
            },
            None => self.event(target, action, succeeded),
        };
        #[cfg(test)]
        db.timing.lap(&mut clock, "tool");
        if !db.persist([end].into()).await {
            return Some(vec![]);
        }
        #[cfg(test)]
        db.timing.lap(&mut clock, "end-write");
        let result = if permit.as_ref().is_some_and(|g| !g.valid()) {
            Err(consent::ENDED)
        } else if revision.has_changed().unwrap_or(true) {
            Err(EXPIRED)
        } else {
            result
        };
        if result.is_ok()
            && let Some((at, kind, live)) = cache
        {
            // This timestamps publication to the desktop bridge. The panel
            // may display older data. Never imply the server was polled.
            envelope["result"]["_meta"]["fdshell/cache"] = json!({"source":"desktop","scope":kind,"publishedAgoMs":at.elapsed().as_millis(),"maxAgeMs":5000,"live":live});
        }
        // Mirror only our own structured responses, after authorization,
        // redaction and durable completion. Never reinterpret raw user text.
        if succeeded
            && let Ok(text) = &result
            && (matches!(
                &self.action,
                Action::List(_) | Action::Capabilities | Action::Approve(..)
            ) || matches!(&self.action,Action::Run(t,_) if t.name=="fdshell_ssh_processes" || t.name.strip_prefix("fdshell_").is_some_and(coverage::queue_page) || matches!(t.name, "fdshell_sql_query"|"fdshell_sql_catalog"|"fdshell_sftp_log"|"fdshell_sftp_list"|"fdshell_sftp_read"|"fdshell_redis_scan"|"fdshell_redis_read"|"fdshell_mqtt_subscribe"|"fdshell_mqtt_shared")))
            && (text.len() < 6000 || matches!(self.action, Action::List(_) | Action::Capabilities))
            && text.starts_with('{')
            && let Ok(value @ Value::Object(_)) = serde_json::from_str::<Value>(text)
        {
            envelope["result"]["structuredContent"] = value;
        }
        if let Err(reason) = &result {
            let next = match reason.split(':').next() {
                Some("CONNECTION_EXPIRED") => Some(LIST),
                Some("ACCESS_DENIED" | "PERMISSION_DENIED" | "APPROVAL_NOT_COVERED") => {
                    Some("stop")
                }
                Some("ACCESS_ENDED" | "EXECUTION_TIMEOUT" | "OUTCOME_UNKNOWN") => {
                    Some("verify_outcome")
                }
                Some("APPROVAL_TIMEOUT" | "APPROVAL_CANCELLED") => Some("check_desktop"),
                Some("PREVIEW_REQUIRED" | "PLAN_CHANGED") => Some("preview"),
                Some("DATABASE_REQUIRED" | "INVALID_DATABASE") => Some(super::providers::SQL),
                Some("DATABASE_OUT_OF_SCOPE" | "CONFIRM_TARGET_MISMATCH") => Some("stop"),
                Some("RUNTIME_UNAVAILABLE" | "SSH_CLIENT_UNAVAILABLE") => Some("check_desktop"),
                Some(
                    "AUTHENTICATION_FAILED"
                    | "SSH_AUTHENTICATION_FAILED"
                    | "TLS_HANDSHAKE_FAILED"
                    | "TLS_REQUIRED_BY_SERVER"
                    | "CONNECTION_REJECTED"
                    | "CONNECTION_FAILED"
                    | "CONNECTION_TIMEOUT"
                    | "HANDSHAKE_FAILED"
                    | "SSH_RESOLUTION_FAILED",
                ) => Some("check_connection"),
                _ => None,
            };
            if let Some(next) = next {
                let mut details = json!({"code":reason.split(':').next(),"nextAction":next,"automaticRetry":false});
                if next == super::providers::SQL {
                    details["command"] = json!("databases");
                }
                if matches!(next, "stop" | "check_desktop" | "verify_outcome")
                    && let Some(c) = catalog.as_ref()
                    && let Some((target_id, _)) = target
                    && let Some(p) = c.profiles.iter().find(|p| p.id == target_id)
                {
                    session.describe(p, c.revision, &mut details);
                    details["session"] = json!(self.client.rsplit_once(" #").map(|(_, n)| n));
                }
                envelope["result"]["structuredContent"] = details;
            }
        }
        coverage::add(&mut envelope, &self, result.as_deref().map_err(|&e| e));
        envelope["result"]["isError"] = json!(result.is_err() || !succeeded);
        envelope["result"]["content"][0]["text"] =
            Value::String(result.unwrap_or_else(String::from));
        Some(encode_result(envelope))
    }
}
// Derive the per-connection guide from the same descriptors used by the
// dispatcher, not a second capability table. Server privileges may be narrower.
fn capabilities(p: &crate::Profile, item: &Value) -> Value {
    let mut out = json!({});
    let Some(names) = item["tools"].as_array() else {
        return out;
    };
    for name in names.iter().filter_map(Value::as_str) {
        let granted = item["authorization"]["tools"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == name));
        let mut spec = json!({"granted":granted,"readOnly":true});
        if let Some(tool) = TOOLS.iter().find(|t| t.name == name) {
            let schema = tool.schema();
            let cmd = &schema["inputSchema"]["properties"]["command"];
            spec["readOnly"] = schema["annotations"]["readOnlyHint"].clone();
            if cmd["required"].is_array() {
                spec["required"] = cmd["required"].clone();
            }
            if let Some(props) = cmd["properties"].as_object() {
                let optional = props
                    .keys()
                    .filter(|f| {
                        !cmd["required"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|v| v == f.as_str()))
                    })
                    .collect::<Vec<_>>();
                if !optional.is_empty() {
                    spec["optional"] = json!(optional);
                }
                for field in ["action", "resource"] {
                    if let Some(choices) = props.get(field).and_then(|v| v["enum"].as_array()) {
                        spec[field] = Value::Array(
                            choices
                                .iter()
                                .filter(|v| {
                                    !(p.driver != "postgres"
                                        && name == "fdshell_sql_manage"
                                        && matches!(
                                            v.as_str(),
                                            Some("createSchema" | "renameSchema")
                                        ))
                                })
                                .cloned()
                                .collect(),
                        );
                    }
                }
            }
            if cmd["enum"].is_array() {
                spec["commands"] = cmd["enum"].clone();
            }
            if name == super::providers::EXEC {
                spec["accessPresetRequired"] = json!(true);
                spec["presets"] = json!(tool.presets().collect::<Vec<_>>());
                if !p.mcp_protected() {
                    spec["arbitraryCommandPreset"] = json!("shell");
                }
                spec["readOnly"] = json!(p.mcp_protected());
            }
            if let Some(field) = confirmation(name) {
                spec["previewWithEmptyField"] = json!(field);
                spec["previewSeconds"] = json!(consent::PREVIEW_TTL.as_secs());
            } else if let Some(field) = cmd["required"].as_array().and_then(|fields| {
                fields
                    .iter()
                    .filter_map(Value::as_str)
                    .find(|f| f.starts_with("confirm"))
            }) {
                // These operations validate the echoed target without a separate preview.
                spec["confirmField"] = json!(field);
            }
            if name == "fdshell_sql_manage"
                && let Some(actions) = spec["action"].as_array()
            {
                spec["actionFields"] = super::providers::ddl_parameters(actions);
                spec["unusedRequiredStrings"] = json!("");
            }
            if name == super::providers::SQL && granted {
                spec["grantedCommands"] = item["authorization"]["inspect"].clone();
            }
            if name == super::providers::EXEC && granted {
                spec["grantedShell"] = item["authorization"]["shell"].clone();
                spec["grantedPresets"] = item["authorization"]["commands"].clone();
            }
        }
        out[name] = spec;
    }
    out
}
fn encode_result(mut envelope: Value) -> Vec<u8> {
    use super::transport::MAX_REPLY;
    let mut bytes = envelope.to_string().into_bytes();
    if bytes.len() <= MAX_REPLY {
        return bytes;
    }
    if let Some(result) = envelope["result"].as_object_mut()
        && result.remove("structuredContent").is_some()
    {
        bytes = envelope.to_string().into_bytes();
        if bytes.len() <= MAX_REPLY {
            return bytes;
        }
    }
    let result = &mut envelope["result"];
    result["isError"] = json!(true);
    result["content"] = json!([{"type":"text","text":"RESULT_TOO_LARGE: response exceeds transport budget. Narrow the read or request fewer rows. Verify any changes before retrying."}]);
    result["_meta"] = json!({"fdshell/coverage":{"status":"failed","code":"RESULT_TOO_LARGE"}});
    envelope.to_string().into_bytes()
}
struct Canceled<'a> {
    db: &'a Journal,
    entry: Option<Entry>,
}
impl Drop for Canceled<'_> {
    fn drop(&mut self) {
        if let Some(mut entry) = self.entry.take() {
            entry.at = SystemTime::now();
            self.db.submit([entry].into());
        }
    }
}

#[cfg(test)]
mod redis_lab;
#[cfg(test)]
pub(crate) mod ssh_lab;

#[cfg(test)]
mod tests {
    use super::super::providers::EXEC;
    use super::*;
    fn profile() -> crate::Profile {
        let mut p = crate::Profile::new("ssh");
        p.id = 123;
        p.name = "PRIVATE_NAME".into();
        p.host = "example.org".into();
        p.user = "private".into();
        p.mcp_access = true;
        p
    }
    #[test]
    fn cold_desktop_hints_offer_live_tools_without_remote_fallback() -> Result<(), &'static str> {
        let access = Access::default();
        let mut p = profile();
        p.driver = "postgres".into();
        access.refresh(&[p.clone()], |_| None);
        let c = access.0.borrow().clone().ok_or("catalog")?;
        let hints = [
            (Request::directory(&c, p.id), "fdshell_sql_inspect"),
            (Request::snapshot(&c, p.id, "sql"), "fdshell_sql_catalog"),
            (
                Request::snapshot(&c, p.id, "redis"),
                "fdshell_redis_inspect",
            ),
            (Request::snapshot(&c, p.id, "ssh"), "fdshell_ssh_monitor"),
        ];
        for (result, tool) in hints {
            let hint = result.err().ok_or("unexpected fallback")?;
            assert!(hint.contains(tool) && hint.contains("No remote request"));
        }
        Ok(())
    }

    #[test]
    fn live_database_offset_never_applies_to_cached_or_unrelated_commands() {
        let call = |cmd: &str, offset: Value| {
            request(
                &json!({"name":"fdshell_sql_inspect","arguments":{"connectionId":"desktop:1","command":cmd,"offset":offset}}),
                "Codex #1",
            )
        };
        let live = call("databases", json!(200));
        assert!(
            matches!(live.map(|r| r.action), Some(Action::Run(tool,line))
            if line == "databases offset=200" && consent::scope(tool,&line)==Some(Scope::Inspect))
        );
        assert!(call("databases", json!(-1)).is_none());
        assert!(call("databases", json!(4294967296u64)).is_none());
        assert!(call("loaded_databases", json!(0)).is_none());
        assert!(call("time", json!(0)).is_none());
    }

    #[test]
    fn legacy_disabled_and_closed_tools_stay_bounded() -> Result<(), Box<dyn std::error::Error>> {
        let mut old = serde_json::to_value(profile())?;
        old.as_object_mut().ok_or("profile")?.remove("mcp_access");
        let restored: crate::Profile = serde_json::from_value(old)?;
        assert!(!restored.mcp_access);
        for t in TOOLS {
            let mut p = restored.clone();
            p.driver = t.drivers[0].into();
            if matches!(p.driver.as_str(), "mysql" | "postgres" | "dm") {
                p.database = "sales".into();
            }
            assert!(!t.eligible(&p));
            p.mcp_access = true;
            assert!(t.eligible(&p));
            if t.schema()["inputSchema"]["properties"]["command"]["type"] == "object" {
                p.tls = false;
                assert_eq!(
                    t.eligible(&p),
                    !matches!(p.driver.as_str(), "ssh" | "docker")
                );
                assert!(t.audit_command("invalid").is_none());
            } else if t.name != EXEC {
                for driver in t.drivers {
                    p.driver = (*driver).into();
                    p.protect = true;
                    let diagnostic = if *driver == "mqtt" {
                        "connect"
                    } else if *driver == "redis" {
                        "PING"
                    } else {
                        "databases"
                    };
                    assert!(t.permitted(&p, diagnostic));
                    assert_eq!(t.describe(&p, "example".into())["readOnly"], true);
                    for write in [
                        "SET key value",
                        "DEL key",
                        "FLUSHDB",
                        "DELETE FROM orders",
                        "DROP TABLE orders",
                        "time; DELETE FROM orders",
                    ] {
                        assert!(!t.permitted(&p, write));
                    }
                }
                p.tls = false;
                assert!(t.eligible(&p));
                p.tls = true;
                p.protect = false;
                assert!(!t.permitted(&p, "unregistered"));
            } else {
                assert!(!t.permitted(&p, "echo example"));
                p.protect = false;
                assert!(t.permitted(&p, "echo example"));
                assert!(!t.permitted(&p, "echo example\npwd"));
            }
        }
        Ok(())
    }
    #[test]
    fn every_executable_provider_preserves_the_original_command() -> Result<(), String> {
        for t in TOOLS {
            let schema = t.schema();
            let cmd = &schema["inputSchema"]["properties"]["command"];
            let input = if let Some(options) = cmd["enum"].as_array() {
                options[0].clone()
            } else if t.name == EXEC {
                json!(r#"awk '{print $1}' /var/log/example | sort -u"#)
            } else {
                let mut object = json!({});
                for required in cmd["required"].as_array().ok_or(t.name)? {
                    let key = required.as_str().ok_or(t.name)?;
                    let field = cmd["properties"].get(key).ok_or(t.name)?;
                    object[key] = if field["enum"].is_array() {
                        field["enum"][0].clone()
                    } else {
                        match key {
                            "expectedSha256" | "input" | "version"
                                if t.name.starts_with("fdshell_sftp_") =>
                            {
                                json!("")
                            }
                            "pid" | "confirmPid" => json!("42"),
                            "startTicks" => json!("1"),
                            "id" if t.name.starts_with("fdshell_docker_") => json!("b".repeat(64)),
                            "resourceId" => json!("b".repeat(64)),
                            "line" => json!("PING"),
                            "cursor" | "position" => json!("0"),
                            "seconds" => json!("60"),
                            "deadlineMs" => json!("-1"),
                            "value" if t.name == "fdshell_redis_hset" => json!("updated"),
                            "image" => json!(format!("sha256:{}", "a".repeat(64))),
                            "hostPort" | "containerPort" | "id" | "qos" | "offset"
                            | "partition" | "partitions" | "limit" | "page" => json!("1"),
                            "sql" => json!("SELECT f FROM t\nWHERE i=10 LIMIT 1"),
                            "payload" => json!("private-message"),
                            _ => json!("sample"),
                        }
                    };
                }
                object
            };
            let input = if t.name == "fdshell_sql_manage" {
                json!({"action":"renameColumn","schema":"public","table":"lab","field":"old","newName":"new","columns":"","confirmTarget":""})
            } else {
                input
            };
            let params =
                json!({"name":t.name,"arguments":{"connectionId":"local","command":input}});
            let req = request(&params, "Codex #19").ok_or(t.name)?;
            let expected = if let Some(sql) = input["sql"].as_str() {
                sql.to_owned()
            } else {
                t.arguments(&input).ok_or(t.name)?
            };
            for action in ["按配置执行", "执行完成", "执行超时", "取消执行"] {
                let event = req.event(None, action, false);
                let detail = event.detail.ok_or(t.name)?;
                if input.get("payload").is_some() {
                    assert!(!detail.contains("private-message"));
                    assert!(detail.contains("15 B"));
                } else if input.get("filterText").is_some() {
                    let redacted: Value = serde_json::from_str(&detail).map_err(|_| "detail")?;
                    assert_ne!(redacted["filterText"], input["filterText"]);
                    assert_eq!(redacted["target"], input["target"]);
                } else {
                    assert_eq!(detail, expected, "{}", t.name);
                }
            }
            assert!(req.event(None, "拒绝调用", false).detail.is_none());
        }
        Ok(())
    }
    #[test]
    fn docker_ssh_preserves_docker_scopes_and_expires_handles_on_rebind() -> Result<(), &'static str>
    {
        let mut ssh = profile();
        ssh.protect = false;
        let mut p = crate::Profile::new("docker");
        p.id = 42;
        p.name = "lab".into();
        p.use_docker_ssh(&ssh)?;
        assert!(!discoverable(&p));
        p.mcp_access = true;
        assert!(consent::options(&p).iter().all(|s| s.read()));
        p.protect = false;
        assert!(consent::options(&p).contains(&Scope::DockerControl));
        assert!(!consent::options(&p).contains(&Scope::Shell));
        let access = Access::default();
        access.refresh(std::slice::from_ref(&p), |_| None);
        let catalog = access.0.borrow().clone().ok_or("catalog")?;
        let client = "Codex #7";
        let list = request(&json!({"name":LIST}), client).ok_or("list")?;
        let Plan::Info(page) = list.plan(&catalog, &mut None)? else {
            return Err("page");
        };
        let item = &page["connections"][0];
        assert_eq!(item["transport"], "ssh");
        assert_eq!(item["driver"], "docker");
        assert!(!item.to_string().contains(&ssh.user));
        assert!(item["tools"].as_array().ok_or("tools")?.iter().all(|name| {
            name.as_str()
                .is_some_and(|s| s.starts_with("fdshell_docker_"))
        }));
        let exec = request(
            &json!({"name":EXEC,"arguments":{"connectionId":item["connectionId"],"command":"pwd"}}),
            client,
        )
        .ok_or("exec")?;
        assert!(matches!(exec.plan(&catalog, &mut None), Err(DENIED)));
        ssh.port += 1;
        p.use_docker_ssh(&ssh)?;
        assert!(p.protect && !p.mcp_access);
        p.mcp_access = true;
        access.refresh(&[p], |_| None);
        let updated = access.0.borrow().clone().ok_or("updated")?;
        assert!(matches!(exec.plan(&updated, &mut None), Err(EXPIRED)));
        Ok(())
    }
    #[test]
    fn discovery_covers_every_driver_and_policy() -> Result<(), &'static str> {
        for driver in [
            "ssh", "mysql", "postgres", "dm", "redis", "mqtt", "kafka", "rocketmq", "rabbitmq",
            "docker",
        ] {
            for tls in [true, false] {
                if !tls && driver == "ssh" {
                    continue;
                }
                for (protect, agent_only) in
                    [(true, false), (false, false), (false, true), (true, true)]
                {
                    let mut p = crate::Profile::new(driver);
                    p.host = "localhost".into();
                    p.id = 8;
                    p.name = "fixture".into();
                    if matches!(driver, "ssh" | "mysql" | "postgres" | "dm" | "rabbitmq") {
                        p.user = "demo".into();
                    }
                    if driver == "docker" {
                        p.user.clear();
                        p.port = 2376;
                    }
                    p.tls = tls;
                    p.protect = protect;
                    p.mcp_read_only = agent_only;
                    p.mcp_access = true;
                    let protect = protect || agent_only;
                    assert!(p.valid(), "{driver} {:?}", p.validation_error());
                    let mut hidden = p.clone();
                    hidden.id = 9;
                    hidden.mcp_access = false;
                    let a = Access::default();
                    a.refresh(&[p.clone(), hidden], |_| None);
                    let c = a.0.borrow().clone().ok_or("catalog")?;
                    let list = request(&json!({"name":LIST}), "Codex #7").ok_or("list")?;
                    let Plan::Info(page) = list.plan(&c, &mut None)? else {
                        return Err("list");
                    };
                    let items = page["connections"].as_array().ok_or("items")?;
                    assert_eq!(items.len(), 1);
                    assert_eq!(items[0]["driver"], driver);
                    let transport = match (driver, tls) {
                        ("ssh", _) => "ssh",
                        ("docker", false) => "local-pipe",
                        (_, true) => "tls",
                        _ => "plaintext",
                    };
                    assert_eq!(items[0]["transport"], transport);
                    assert_eq!(p.mcp_unencrypted(), transport == "plaintext");
                    let advertised = items[0]["tools"].as_array().ok_or("tools")?;
                    let selected = request(
                        &json!({"name":LIST,"arguments":{"connectionId":items[0]["connectionId"]}}),
                        "Codex #7",
                    )
                    .ok_or("select")?;
                    assert!(matches!(
                        selected.plan(&c, &mut None),
                        Ok(Plan::Capabilities(_))
                    ));
                    let report = capabilities(&p, &items[0]);
                    assert_eq!(
                        report.as_object().ok_or("capabilities")?.len(),
                        advertised.len()
                    );
                    for name in advertised {
                        let cap = &report[name.as_str().ok_or("tool name")?];
                        assert_eq!(cap["granted"], false);
                        if protect {
                            assert_eq!(cap["readOnly"], true);
                        }
                    }
                    if advertised.contains(&json!("fdshell_sql_manage")) {
                        let ops = report["fdshell_sql_manage"]["action"]
                            .as_array()
                            .ok_or("DDL")?;
                        let rules = &report["fdshell_sql_manage"]["actionFields"];
                        assert_eq!(rules.as_object().ok_or("rules")?.len(), ops.len());
                        assert_eq!(
                            rules["addCheck"]["use"],
                            json!(["schema", "table", "field", "newName", "operator", "value"])
                        );
                        assert_eq!(
                            rules["setDefault"]["exactlyOneOf"],
                            json!(["value", "defaultFunction"])
                        );
                        assert_eq!(
                            rules["createIndex"]["use"],
                            json!(["schema", "table", "newName", "columns"])
                        );
                        assert!(ops.contains(&json!("createIndex")));
                        assert_eq!(ops.contains(&json!("createSchema")), driver == "postgres");
                    }
                    if protect {
                        assert_eq!(items[0]["readOnly"], true, "{driver}");
                        assert!(consent::options(&p).iter().all(|s| s.read()));
                    }
                    assert_eq!(
                        advertised.is_empty(),
                        consent::options(&p).is_empty(),
                        "{driver} {tls}"
                    );
                    for tool in TOOLS {
                        let mut preflight = json!({"name":REQUEST,"arguments":{"connectionId":items[0]["connectionId"],"tool":tool.name}});
                        if tool.name == EXEC {
                            preflight["arguments"]["preset"] = json!("pwd");
                        }
                        let approval = request(&preflight, "Codex #7").ok_or(tool.name)?;
                        assert_eq!(
                            matches!(approval.plan(&c, &mut None), Ok(Plan::Approve(..))),
                            advertised.contains(&json!(tool.name)),
                            "{driver} {} preflight",
                            tool.name
                        );
                        let available = tool.eligible(&p)
                            && (tool.name == EXEC
                                || consent::scope(tool, "").is_some_and(|s| !protect || s.read()));
                        assert_eq!(
                            advertised.contains(&json!(tool.name)),
                            available,
                            "{driver} {tls} {}",
                            tool.name
                        );
                    }
                }
            }
        }
        Ok(())
    }
    #[test]
    fn discovery_explains_missing_scope_without_requiring_tls() -> Result<(), &'static str> {
        let client = "Codex #17";
        let list = request(&json!({"name":LIST}), client).ok_or("list")?;
        for driver in ["postgres", "mysql", "redis", "dm"] {
            let mut p = profile();
            p.driver = driver.into();
            p.tls = false;
            p.protect = false;
            let mut disabled = p.clone();
            disabled.mcp_access = false;
            disabled.id += 1;
            let a = Access::default();
            a.refresh(&[disabled], |_| None);
            let c = a.0.borrow().clone().ok_or("catalog")?;
            let Plan::Info(r) = list.plan(&c, &mut None)? else {
                return Err("list");
            };
            assert_eq!(r["connections"], json!([]));
            assert!(r["hint"].is_string());
            let a = Access::default();
            a.refresh(&[p.clone()], |_| None);
            let c = a.0.borrow().clone().ok_or("catalog")?;
            let Plan::Info(r) = list.plan(&c, &mut None)? else {
                return Err("list");
            };
            let item = &r["connections"][0];
            assert_eq!(item["driver"], driver);
            assert_eq!(item["readOnly"], false);
            assert_eq!(item["transport"], "plaintext");
            let names = item["tools"].as_array().ok_or("tools")?;
            assert!(names.contains(&json!(if driver == "redis" {
                "fdshell_redis_get"
            } else {
                "fdshell_sql_inspect"
            })));
            assert!(!r.to_string().contains("example.org"));
            assert!(TOOLS.iter().any(|t| t.eligible(&p)));
            if driver != "redis" {
                p.tls = true;
                let entry = TOOLS
                    .iter()
                    .find(|t| t.eligible(&p))
                    .ok_or("inspect")?
                    .describe(&p, "handle".to_owned());
                assert_eq!(entry["databaseScope"], "all");
            }
        }
        Ok(())
    }

    #[test]
    fn dm_without_tls_advertises_the_default_schema_and_snapshots() -> Result<(), &'static str> {
        let mut p = profile();
        p.driver = "dm".into();
        p.port = 5236;
        p.tls = false;
        p.protect = false;
        let a = Access::default();
        a.refresh(&[p], |_| Some(Stats::Dm(7)));
        let c = a.0.borrow().clone().ok_or("catalog")?;
        let client = "Codex #17";
        let list = request(&json!({"name":LIST}), client).ok_or("list")?;
        let Plan::Info(r) = list.plan(&c, &mut None)? else {
            return Err("list");
        };
        let item = &r["connections"][0];
        assert_eq!(item["readOnly"], false);
        let names = item["tools"].as_array().ok_or("tools")?;
        for name in [
            "fdshell_sql_inspect",
            "fdshell_sql_summary",
            "fdshell_sql_query",
            "fdshell_sql_update",
        ] {
            assert!(names.contains(&json!(name)));
        }
        let handle = &item["connectionId"];
        let summary = request(
            &json!({"name":"fdshell_sql_summary","arguments":{"connectionId":handle}}),
            client,
        )
        .ok_or("summary")?;
        assert!(matches!(
            summary.plan(&c, &mut None),
            Ok(Plan::Snapshot(..))
        ));
        let query=request(&json!({"name":"fdshell_sql_inspect","arguments":{"connectionId":handle,"command":"time"}}),client).ok_or("inspect")?;
        assert!(matches!(query.plan(&c, &mut None), Ok(Plan::Execute(..))));
        Ok(())
    }
    #[test]
    fn dm_tls_discovery_and_audit_obey_the_schema_and_write_policy() -> Result<(), &'static str> {
        for (schema, protected) in [("", false), ("SALES", true), ("SALES", false)] {
            let mut p = profile();
            p.driver = "dm".into();
            p.port = 5236;
            p.database = schema.into();
            p.protect = protected;
            p.tls = true;
            let a = Access::default();
            a.refresh(&[p], |_| Some(Stats::Dm(7)));
            let c = a.0.borrow().clone().ok_or("catalog")?;
            let client = "Codex #17";
            let list = request(&json!({"name":LIST}), client).ok_or("list")?;
            let Plan::Info(r) = list.plan(&c, &mut None)? else {
                return Err("list");
            };
            let item = &r["connections"][0];
            let write = !protected;
            assert_eq!(item["readOnly"], !write);
            assert_eq!(item["driver"], "dm");
            assert_eq!(
                item["commands"],
                json!(["databases", "time", "loaded_databases"])
            );
            assert_eq!(item["name"], "PRIVATE_NAME");
            assert!(!r.to_string().contains("example.org"));
            assert!(!r.to_string().contains("SALES"));
            let tools = item["tools"].as_array().ok_or("tools")?;
            assert!(tools.contains(&json!("fdshell_sql_summary")));
            for (name, command, allowed, scope, audit) in [
                (
                    "fdshell_sql_inspect",
                    json!("time"),
                    true,
                    Scope::Inspect,
                    "fdshell_sql_inspect(time)",
                ),
                (
                    "fdshell_sql_query",
                    json!({"sql":"SELECT ID FROM ORDERS LIMIT 1"}),
                    true,
                    Scope::Query,
                    "fdshell_sql_query(…)",
                ),
                (
                    "fdshell_sql_update",
                    json!({"schema":"SALES","table":"ORDERS","primaryKey":"ID","id":"1","field":"LABEL","expected":"old","value":"private"}),
                    write,
                    Scope::Update,
                    "fdshell_sql_update(…)",
                ),
            ] {
                assert_eq!(tools.contains(&json!(name)), allowed);
                let q = request(&json!({"name":name,"arguments":{"connectionId":item["connectionId"],"command":command}}),client).ok_or("request")?;
                let mut target = None;
                let plan = q.plan(&c, &mut target);
                assert_eq!(target, Some((123, "达梦 DM8")));
                let event = q.event(target, "工具调用", allowed);
                assert_eq!(event.command, Some(audit));
                if allowed {
                    let Plan::Execute(tool, _, line) = plan? else {
                        return Err("remote execution");
                    };
                    assert_eq!(consent::scope(tool, line), Some(scope));
                } else {
                    assert!(matches!(plan, Err(DENIED)));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn permissions_session_and_revision() -> Result<(), &'static str> {
        let a = Access::default();
        let mut hidden = profile();
        hidden.id = 456;
        hidden.name = "HIDDEN_NAME".into();
        hidden.mcp_access = false;
        a.refresh(&[profile(), hidden], |_| None);
        let c = a.0.borrow().clone().ok_or("empty")?;
        let list = request(&json!({"name":LIST}), "Codex #55").ok_or("list")?;
        let Plan::Info(r) = list.plan(&c, &mut None)? else {
            return Err("list");
        };
        assert_eq!(r["connections"].as_array().map(Vec::len), Some(1));
        assert_eq!(r["connections"][0]["name"], "PRIVATE_NAME");
        for protected in ["HIDDEN_NAME", "private", "example.org"] {
            assert!(!r.to_string().contains(protected));
        }
        let handle = &r["connections"][0]["connectionId"];
        let cmd = |line: &str, client: &str| {
            request(
                &json!({"name":EXEC,"arguments":{"command":line,"connectionId":handle}}),
                client,
            )
        };
        assert!(matches!(
            cmd("ls", "Codex #55").ok_or("cmd")?.plan(&c, &mut None),
            Ok(Plan::Execute(..))
        ));
        assert!(matches!(
            cmd("ls", "Codex #56").ok_or("cmd")?.plan(&c, &mut None),
            Err(EXPIRED)
        ));
        assert!(matches!(
            cmd("ls; pwd", "Codex #55")
                .ok_or("cmd")?
                .plan(&c, &mut None),
            Err(DENIED)
        ));
        assert!(cmd("ls\nid", "Codex #55").is_none());
        let mut changed = a.0.subscribe();
        a.clear();
        assert!(changed.has_changed().unwrap_or(false));
        a.refresh(&[profile()], |_| None);
        let updated = changed.borrow_and_update().clone().ok_or("empty")?;
        assert!(matches!(
            cmd("ls", "Codex #55")
                .ok_or("cmd")?
                .plan(&updated, &mut None),
            Err(EXPIRED)
        ));
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn oversized_tool_results_keep_the_request_id_and_session_alive()
    -> Result<(), serde_json::Error> {
        for n in [42_000, 80_000] {
            let bytes = encode_result(
                json!({"id":3,"jsonrpc":"2.0","result":{"isError":false,"content":[{"type":"text","text":"x".repeat(n)}],"structuredContent":{"a":"x".repeat(n)}}}),
            );
            assert!(bytes.len() <= super::super::transport::MAX_REPLY);
            let reply: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(reply["id"], 3);
            assert_eq!(reply["result"]["isError"], n > 65536);
            assert!(reply["result"].get("structuredContent").is_none());
        }
        Ok(())
    }
    #[tokio::test]
    async fn actual_ddl_and_arguments_must_match_the_preview() -> Result<(), &'static str> {
        let plan = Arc::new(Rendered::default());
        DDL.scope(plan.clone(), async { verify_ddl("ALTER OLD") })
            .await?;
        let confirmed = Arc::new(Rendered {
            expected: plan.observed.get().copied(),
            ..Default::default()
        });
        assert!(
            DDL.scope(confirmed.clone(), async { verify_ddl("ALTER NEW") })
                .await
                .is_err()
        );
        DDL.scope(confirmed.clone(), async { verify_ddl("ALTER OLD") })
            .await?;
        for (name, field, key) in [
            ("fdshell_sql_manage", "confirmTarget", "table"),
            ("fdshell_redis_expire", "confirmKey", "key"),
            ("fdshell_docker_create", "confirmName", "name"),
        ] {
            let line = |value, confirm| json!({field:confirm,key:"x","value":value}).to_string();
            let ticket = |v, c| preview_key(name, "db", &line(v, c))?.ok_or("missing");
            let (before, preview) = ticket(3, "")?;
            assert!(preview);
            assert_eq!(ticket(3, "x")?, (before, false));
            assert_ne!(ticket(4, "x")?.0, before);
            assert!(ticket(3, "y").is_err());
        }
        Ok(())
    }
    #[tokio::test]
    async fn preflight_only_accepts_typed_permissions() {
        let parse = |tool: &str, extra: Value| {
            let mut args = json!({"connectionId":"1.1.1","tool":tool});
            if let Some(map) = extra.as_object() {
                for (k, v) in map {
                    args[k] = v.clone();
                }
            }
            request(&json!({"name":REQUEST,"arguments":args}), "Codex #1").map(|r| r.action)
        };
        assert!(matches!(
            parse("fdshell_sql_query", json!({})),
            Some(Action::Approve(_, Scope::Query))
        ));
        assert!(matches!(
            parse("fdshell_ssh_exec", json!({"preset":"pwd"})),
            Some(Action::Approve(_, Scope::Command("pwd")))
        ));
        assert!(matches!(
            parse("fdshell_ssh_exec", json!({"preset":"shell"})),
            Some(Action::Approve(_, Scope::Shell))
        ));
        assert!(parse("fdshell_ssh_exec", json!({})).is_none());
        assert!(parse("fdshell_sql_query", json!({"command":"SELECT 1"})).is_none());
        assert!(parse(REQUEST, json!({})).is_none());
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sessions_are_isolated_and_audited() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!(
            "fdshell-journal-{:016x}",
            getrandom::u64().map_err(|_| "rand")?
        ));
        std::fs::create_dir(&root)?;
        let path = root.join("mcp-audit.sqlite3");
        let db = Journal::open(path.clone(), eframe::egui::Context::default()).ok_or("journal")?;

        let a = Access::default();
        a.refresh(&[profile()], |_| {
            Some(Stats::Ssh {
                cores: 1,
                memory_kib: 12,
            })
        });
        let revision = a.0.borrow().as_ref().ok_or("catalog")?.revision;
        let req = json!({"name":"fdshell_ssh_metrics","arguments":{"connectionId":format!("55.{revision}.123")}});
        let reply = json!({"result":{"content":[{}]}}).to_string().into_bytes();
        let preflight = json!({"name":REQUEST,"arguments":{"connectionId":req["arguments"]["connectionId"],"tool":"fdshell_ssh_metrics"}});
        let w1 = request(&preflight, "Codex #55").ok_or("request")?;
        let w2 = request(&req, "Codex #56").ok_or("request")?;
        let session = consent::Session::default();
        let ctx = eframe::egui::Context::default();
        let approve = async {
            let p = session.pending().ok_or("no prompt")?;
            assert!(session.decide(&p, Some((vec![Scope::Snapshot], 60))));
            Ok::<(), &'static str>(())
        };
        let (first, second, approved) = tokio::join!(biased;
            w1.complete(&db, reply.clone(), a.clone(),&session,&ctx),
            w2.complete(&db, reply.clone(), a.clone(),&session,&ctx),approve
        );
        approved?;
        let direct = consent::Session::default();
        let new_req = request(&req, "WorkBuddy #55").ok_or("request")?;
        let (response, checked) = tokio::join!(biased;
            new_req.complete(&db,reply.clone(),a.clone(),&direct,&ctx),
            async {
                let q=direct.pending().ok_or("missing read")?;
                assert!(direct.allow_once(&q));
                Ok::<(), &'static str>(())
            }
        );
        checked?;
        assert_eq!(
            serde_json::from_slice::<Value>(&response.ok_or("single read")?)?["result"]["isError"],
            false
        );
        assert!(direct.live().is_empty() && direct.remaining().is_zero());
        let first: Value = serde_json::from_slice(&first.ok_or("first")?)?;
        let second: Value = serde_json::from_slice(&second.ok_or("second")?)?;
        assert_eq!(first["result"]["isError"], false);
        assert_eq!(second["result"]["isError"], true);
        let approved = &first["result"]["structuredContent"];
        assert_eq!(approved["executed"], false);
        assert_eq!(approved["authorization"]["status"], "granted");
        assert!(session.remaining() > Duration::from_secs(3500));
        let op = request(&req, "Codex #55").ok_or("business")?;
        let bytes = tokio::time::timeout(
            Duration::from_secs(3),
            op.complete(&db, reply, a, &session, &ctx),
        )
        .await?
        .ok_or("result")?;
        let result: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(result["result"]["isError"], false);
        assert!(session.pending().is_none());
        let rows = db
            .page(None, "", None, String::new())
            .recv_timeout(Duration::from_secs(3))?
            .ok_or("page")?
            .0;
        assert_eq!(rows.len(), 6);
        assert!(
            rows.iter()
                .any(|(_, r)| r.client == "WorkBuddy #55" && r.action == "单次读取授权" && r.ok)
        );
        assert_eq!(
            rows.iter()
                .filter(|(_, r)| r.target == Some(123)
                    && r.client == "Codex #55"
                    && r.ok
                    && r.action == "工具调用")
                .count(),
            2
        );
        assert!(
            rows.iter()
                .any(|(_, r)| r.action == "拒绝调用" && r.client == "Codex #56" && !r.ok)
        );
        assert!(!std::fs::read(&path)?.windows(8).any(|v| v == b"PRIVATE_"));
        drop(db);
        for _ in 0..50 {
            if std::fs::remove_file(&path).is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _ = std::fs::remove_file(root.join("mcp-session.bin"));
        std::fs::remove_dir(root)?;
        Ok(())
    }
}
