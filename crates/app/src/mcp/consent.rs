//! Session-local by default. Only explicitly paired, timed reads may be restored.
mod resume;
use super::providers::{EXEC, REDIS, SQL};
pub(crate) use resume::{Pairings, fingerprint};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::watch;

const DENIED: &str = "ACCESS_DENIED: desktop approval declined or outside granted scope. Do not retry automatically.";
const OTHER_REQUEST: &str = "APPROVAL_NOT_COVERED: a one-time decision belongs to another request. Nothing was executed for this request. Do not retry automatically.";
const CANCELLED: &str = "APPROVAL_CANCELLED: the original request was withdrawn. No operation was sent. Check the desktop before requesting again.";
const WAIT: &str = "APPROVAL_TIMEOUT: no operation was sent. Check fdshell_connections and ask the user to review desktop approval before requesting again.";
pub const ENDED: &str =
    "ACCESS_ENDED: approval expired or revoked. Verify remote outcome before any retry.";
pub const MINUTES: [u64; 4] = [15, 60, 240, 480];
const DECIDE: Duration = Duration::from_secs(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Monitor,
    Processes,
    ProcessStop,
    FileList,
    FileRead,
    LogRead,
    FileWrite,
    FileManage,
    DockerRead,
    DockerLogs,
    DockerControl,
    DockerHub,
    DockerDeploy,
    DockerManage,
    QueueBrowse,
    QueueRead,
    Requeue,
    QueueManage,
    Acknowledge,
    Shared,
    Retain,
    ClearRetained,
    Snapshot,
    Directory,
    Inspect,
    Query,
    Update,
    AddColumn,
    SqlCatalog,
    SqlManage,
    SqlInsert,
    Get,
    Set,
    RedisBrowse,
    RedisHset,
    RedisExpire,
    Subscribe,
    Publish,
    Command(&'static str),
    Shell,
}
impl Scope {
    pub fn read(self) -> bool {
        // Classify every new capability explicitly. No implicit read access.
        match self {
            Self::Monitor
            | Self::Processes
            | Self::FileList
            | Self::FileRead
            | Self::LogRead
            | Self::DockerRead
            | Self::DockerLogs
            | Self::DockerHub
            | Self::QueueBrowse
            | Self::QueueRead
            | Self::Snapshot
            | Self::Directory
            | Self::Inspect
            | Self::Query
            | Self::SqlCatalog
            | Self::Get
            | Self::RedisBrowse
            | Self::Subscribe
            | Self::Command(_) => true,
            Self::ProcessStop
            | Self::FileWrite
            | Self::FileManage
            | Self::DockerControl
            | Self::DockerDeploy
            | Self::DockerManage
            | Self::Requeue
            | Self::QueueManage
            | Self::Acknowledge
            | Self::Shared
            | Self::Retain
            | Self::ClearRetained
            | Self::Update
            | Self::AddColumn
            | Self::SqlInsert
            | Self::SqlManage
            | Self::Set
            | Self::RedisHset
            | Self::RedisExpire
            | Self::Publish
            | Self::Shell => false,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Monitor => "采样 Linux 主机状态",
            Self::Processes => "读取进程列表",
            Self::ProcessStop => "请求终止进程",
            Self::FileList => "浏览远端家目录",
            Self::FileRead => "读取远端家目录文本",
            Self::LogRead => "分段读取远端家目录日志",
            Self::FileWrite => "新建或替换远端文本",
            Self::FileManage => "新建目录、改名、改权限和删除",
            Self::DockerRead => "浏览容器资源",
            Self::DockerHub => "检索公开镜像",
            Self::DockerDeploy => "部署本地镜像",
            Self::DockerLogs => "读取容器日志",
            Self::DockerControl => "启停与暂停容器",
            Self::DockerManage => "新建网络或卷、重命名容器",
            Self::QueueBrowse => "浏览队列资源",
            Self::QueueRead => "读取消息",
            Self::Requeue => "取出并重新入队",
            Self::QueueManage => "创建或绑定队列资源",
            Self::Acknowledge => "取出并确认一条",
            Self::Shared => "共享订阅",
            Self::Retain => "发布保留消息",
            Self::ClearRetained => "清除保留消息",
            Self::Snapshot => "读取已加载的连接信息",
            Self::Directory => "读取已加载的库名或模式名",
            Self::Inspect => "连接诊断",
            Self::Query => "查询数据",
            Self::Update => "条件更新单个字段",
            Self::SqlCatalog => "读取表结构、定义和锁等待计数",
            Self::SqlInsert => "插入数据行",
            Self::SqlManage => "建表、修改结构、清空和删除表",
            Self::AddColumn => "添加可空字段及注释",
            Self::Subscribe => "订阅消息",
            Self::Publish => "发布消息",
            Self::Get => "读取字符串",
            Self::Set => "条件修改已有字符串",
            Self::RedisBrowse => "浏览键和只读控制台",
            Self::RedisHset => "条件修改哈希字段",
            Self::RedisExpire => "条件修改键有效期",
            Self::Command(cmd) => cmd,
            Self::Shell => "任意 Shell 命令",
        }
    }
}
pub(super) fn scope(tool: &super::providers::Tool, line: &str) -> Option<Scope> {
    Some(match tool.name {
        "fdshell_ssh_monitor" => Scope::Monitor,
        "fdshell_ssh_processes" => Scope::Processes,
        "fdshell_ssh_stop" => Scope::ProcessStop,
        "fdshell_sftp_list" => Scope::FileList,
        "fdshell_sftp_read" => Scope::FileRead,
        "fdshell_sftp_log" => Scope::LogRead,
        "fdshell_sftp_write" => Scope::FileWrite,
        "fdshell_sftp_manage" => Scope::FileManage,
        "fdshell_docker_deploy" => Scope::DockerDeploy,
        "fdshell_docker_hub" => Scope::DockerHub,
        "fdshell_docker_plan" | "fdshell_docker_list" | "fdshell_docker_inspect" => {
            Scope::DockerRead
        }
        "fdshell_docker_logs" => Scope::DockerLogs,
        "fdshell_docker_control" => Scope::DockerControl,
        "fdshell_docker_resource" | "fdshell_docker_engine" => Scope::DockerRead,
        "fdshell_docker_create" | "fdshell_docker_rename" => Scope::DockerManage,
        "fdshell_kafka_list" => Scope::QueueBrowse,
        "fdshell_kafka_detail" => Scope::QueueBrowse,
        "fdshell_kafka_groups" => Scope::QueueBrowse,
        "fdshell_kafka_lag" => Scope::QueueBrowse,
        "fdshell_kafka_read" => Scope::QueueRead,
        "fdshell_kafka_publish" => Scope::Publish,
        "fdshell_kafka_create"
        | "fdshell_rabbitmq_declare"
        | "fdshell_rabbitmq_exchange"
        | "fdshell_rabbitmq_bind" => Scope::QueueManage,
        "fdshell_rocketmq_list" | "fdshell_kafka_brokers" | "fdshell_rocketmq_lag" => {
            Scope::QueueBrowse
        }
        "fdshell_rocketmq_detail" => Scope::QueueBrowse,
        "fdshell_rocketmq_read" => Scope::QueueRead,
        "fdshell_rocketmq_publish" => Scope::Publish,
        "fdshell_rabbitmq_list" => Scope::QueueBrowse,
        "fdshell_rabbitmq_exchanges" => Scope::QueueBrowse,
        "fdshell_rabbitmq_bindings" => Scope::QueueBrowse,
        "fdshell_rabbitmq_publish" => Scope::Publish,
        "fdshell_rabbitmq_requeue" => Scope::Requeue,
        "fdshell_rabbitmq_ack" => Scope::Acknowledge,
        SQL if line == "loaded_databases" => Scope::Directory,
        SQL | REDIS | "fdshell_mqtt_inspect" | "fdshell_queue_probe" => Scope::Inspect,
        "fdshell_mqtt_subscribe" => Scope::Subscribe,
        "fdshell_mqtt_publish" => Scope::Publish,
        "fdshell_mqtt_shared" => Scope::Shared,
        "fdshell_mqtt_retain" => Scope::Retain,
        "fdshell_mqtt_clear_retained" => Scope::ClearRetained,
        "fdshell_sql_query" => Scope::Query,
        "fdshell_sql_update" => Scope::Update,
        "fdshell_sql_catalog" => Scope::SqlCatalog,
        "fdshell_sql_manage" => Scope::SqlManage,
        "fdshell_sql_insert" => Scope::SqlInsert,
        "fdshell_sql_add_column" => Scope::AddColumn,
        "fdshell_redis_get" => Scope::Get,
        "fdshell_redis_set" => Scope::Set,
        "fdshell_redis_console" | "fdshell_redis_scan" | "fdshell_redis_read" => Scope::RedisBrowse,
        "fdshell_redis_hset" => Scope::RedisHset,
        "fdshell_redis_expire" => Scope::RedisExpire,
        EXEC => tool.preset(line).map_or(Scope::Shell, Scope::Command),
        _ => return None,
    })
}
pub fn options(p: &crate::Profile) -> Vec<Scope> {
    // An audit label alone must never grant a new driver desktop snapshots.
    let mut all = if p.mcp_access && super::providers::snapshot_tool(&p.driver).is_some() {
        vec![Scope::Snapshot]
    } else {
        Vec::new()
    };
    if p.mcp_access && matches!(p.driver.as_str(), "postgres" | "mysql" | "dm") {
        all.push(Scope::Directory);
    }
    for t in super::providers::TOOLS.iter().filter(|t| t.eligible(p)) {
        if t.name == EXEC {
            all.extend(t.presets().map(Scope::Command));
        }
        if let Some(s) = scope(t, "")
            && (s.read() || !p.mcp_protected())
            && !all.contains(&s)
        {
            all.push(s);
        }
    }
    all
}

#[derive(Clone, Copy)]
struct Window {
    start: Instant,
    wall: SystemTime,
    ttl: Duration,
}
impl Window {
    fn new(ttl: Duration) -> Self {
        Self {
            start: Instant::now(),
            wall: SystemTime::now(),
            ttl,
        }
    }
    fn left(self) -> Duration {
        self.ttl.saturating_sub(
            self.start
                .elapsed()
                .max(self.wall.elapsed().unwrap_or_default()),
        )
    }
}
#[derive(Clone)]
enum State {
    Pending,
    // A sibling session was explicitly granted a paired read while we waited.
    Follow(u64),
    Cancelled,
    Once(Window),
    Allowed(Vec<Scope>, Window),
    Blocked,
    Revoked,
}
// A cancelled request must wake any joined requests, even when there
// is no further traffic. A weak handle must not keep an expired channel open.
struct Origin(std::sync::Weak<watch::Sender<State>>);
impl Drop for Origin {
    fn drop(&mut self) {
        if let Some(tx) = self.0.upgrade() {
            tx.send_if_modified(|state| {
                if matches!(state, State::Pending) {
                    *state = State::Cancelled;
                    true
                } else {
                    false
                }
            });
        }
    }
}

pub(crate) enum Intent<'a> {
    Preflight,
    Operation(Option<&'a str>),
}

#[derive(Clone)]
pub struct Prompt {
    pub id: u64,
    pub target: u64,
    pub need: Scope,
    pub choices: Vec<Scope>,
    pub database: Option<String>,
    once: bool,
    // Every prompt belongs to its originating call, including preflights and writes.
    // A sibling may wait for a decision but cannot keep a cancelled prompt alive.
    original: Option<std::sync::Weak<Origin>>,
    revision: u64,
    wait: Window,
}
impl Prompt {
    pub fn offers_once(&self) -> bool {
        self.once
    }
    fn active(&self) -> bool {
        self.original.as_ref().is_none_or(|r| r.strong_count() != 0)
    }
    pub fn seconds(&self) -> u64 {
        self.wait.left().as_secs() + 1
    }
}
mod reads;
pub(super) use reads::ReadLease;
struct Receipt {
    key: [u8; 32],
    plan: [u8; 32],
    at: Instant,
}
struct Slot {
    paired: bool,
    restored: bool,
    // Single-use preview receipts belong to exactly one approval. Keep no SQL,
    // literals or connection credentials. Expiry and revocation invalidate them.
    previews: Vec<Receipt>,
    fresh: bool,
    timed_out: bool,
    prompt: Prompt,
    tx: Arc<watch::Sender<State>>,
    dm_schema: Option<Arc<std::sync::OnceLock<String>>>,
}
#[derive(Default, Clone)]
pub struct Session(
    Arc<Mutex<BTreeMap<u64, Slot>>>,
    reads::Cache,
    Option<resume::Binding>,
);
pub struct Permit {
    paired: bool,
    restored: bool,
    original: Option<Arc<Origin>>,
    rx: watch::Receiver<State>,
    scope: Scope,
    dm_schema: Option<Arc<std::sync::OnceLock<String>>>,
}
impl Slot {
    // Ordinary and paired approvals compete with cancellation and sibling
    // grants. Commit only while the original request still owns this prompt.
    fn decide_pending(&self, decision: State) -> bool {
        self.tx.send_if_modified(|state| {
            if !matches!(state, State::Pending)
                || !self.prompt.active()
                || self.prompt.wait.left().is_zero()
                || self.tx.receiver_count() == 0
            {
                return false;
            }
            *state = decision;
            true
        })
    }
    fn permit(&mut self, scope: Scope) -> Result<(Permit, bool), &'static str> {
        let permit = Permit {
            paired: self.paired,
            restored: self.restored,
            original: None,
            rx: self.tx.subscribe(),
            scope,
            dm_schema: self.dm_schema.clone(),
        };
        if !permit.valid() {
            return Err(DENIED);
        }
        Ok((permit, std::mem::take(&mut self.fresh)))
    }
}
impl Permit {
    pub fn audit(&self, profile: &crate::Profile) -> &'static str {
        match &*self.rx.borrow() {
            State::Once(_) => "单次读取授权",
            State::Allowed(..) if self.restored => "恢复配对只读",
            State::Allowed(..) if self.paired => "配对只读授权",
            State::Allowed(s, _) if s.iter().all(|k| k.read()) => "只读授权",
            State::Allowed(s, _) if s.len() == options(profile).len() => "完整授权",
            _ => "自定义授权",
        }
    }
    pub fn valid(&self) -> bool {
        self.rx.has_changed().is_ok()
            && match &*self.rx.borrow() {
                State::Allowed(list, w) => list.contains(&self.scope) && !w.left().is_zero(),
                State::Once(w) => self.original.is_some() && !w.left().is_zero(),
                _ => false,
            }
    }
    pub async fn ended(&mut self) {
        loop {
            let left = match &*self.rx.borrow() {
                State::Allowed(_, w) | State::Once(w) => w.left(),
                _ => return,
            };
            if left.is_zero() {
                return;
            }
            tokio::select! {
                _=self.rx.changed()=>return,
                _=tokio::time::sleep(left.min(Duration::from_secs(1)))=>{}
            }
        }
    }
}
pub struct Live {
    pub target: u64,
    pub id: u64,
    pub scopes: Vec<Scope>,
    pub left: Duration,
    pub blocked: bool,
    pub once: bool,
    pub paired: bool,
}
pub(super) const PREVIEW_TTL: Duration = Duration::from_secs(300);

impl Session {
    pub(super) fn preview(
        &self,
        id: u64,
        permit: &Permit,
        key: [u8; 32],
        store: Option<[u8; 32]>,
    ) -> Option<[u8; 32]> {
        let mut slots = self.0.lock().ok()?;
        let slot = slots
            .get_mut(&id)
            .filter(|slot| permit.rx.same_channel(&slot.tx.subscribe()) && permit.valid())?;
        let mut found = None;
        slot.previews.retain(|old| {
            if old.at.elapsed() >= PREVIEW_TTL {
                return false;
            }
            if old.key == key {
                found = Some(old.plan);
                return false;
            }
            true
        });
        if let Some(plan) = store {
            if slot.previews.len() >= 8 {
                slot.previews.remove(0);
            }
            slot.previews.push(Receipt {
                key,
                plan,
                at: Instant::now(),
            });
        }
        found
    }
    pub fn clear(&self) {
        if let Ok(mut slots) = self.0.lock() {
            slots.clear();
            self.1.reset();
        }
    }
    pub fn pending(&self) -> Option<Prompt> {
        self.0
            .lock()
            .ok()?
            .values()
            .find(|v| {
                v.prompt.active()
                    && v.tx.receiver_count() != 0
                    && !v.prompt.wait.left().is_zero()
                    && matches!(*v.tx.borrow(), State::Pending)
            })
            .map(|v| v.prompt.clone())
    }
    // Idle slot collection must never shorten a desktop decision.
    pub(super) fn remaining(&self) -> Duration {
        self.0.lock().map_or(Duration::ZERO, |slots| {
            slots
                .values()
                .map(|slot| match &*slot.tx.borrow() {
                    State::Allowed(_, w) => w.left(),
                    State::Once(w) if slot.prompt.active() => w.left(),
                    State::Pending if slot.prompt.active() && slot.tx.receiver_count() > 0 => {
                        slot.prompt.wait.left()
                    }
                    _ => Duration::ZERO,
                })
                .max()
                .unwrap_or_default()
        })
    }
    pub(super) fn describe(&self, p: &crate::Profile, revision: u64, item: &mut serde_json::Value) {
        use serde_json::json;
        let mut status = "unapproved";
        let mut receipt = json!({"state":"no_request"});
        let mut seconds = 0;
        let mut approved = Vec::new();
        let mut slots = self.0.lock().ok();
        if let Some(rows) = slots.as_mut() {
            self.sync_pair(rows, p, revision);
        }
        if let Some(slot) = slots
            .as_ref()
            .and_then(|rows| rows.get(&p.id))
            .filter(|s| s.prompt.revision == revision)
        {
            // A transport request ID is owned by the client. Only a desktop
            // approval slot can supply this server-issued receipt.
            let state = slot.tx.borrow();
            status = match &*state {
                State::Once(_) => "unapproved",
                State::Blocked | State::Revoked => "blocked",
                State::Pending
                    if slot.prompt.active()
                        && slot.tx.receiver_count() > 0
                        && !slot.prompt.wait.left().is_zero() =>
                {
                    seconds = slot.prompt.seconds();
                    "pending"
                }
                State::Allowed(scopes, w) if !w.left().is_zero() => {
                    seconds = w.left().as_millis().div_ceil(1000) as u64;
                    approved.clone_from(scopes);
                    "granted"
                }
                _ => "expired",
            };
            let outcome = match &*state {
                State::Blocked => "declined",
                State::Revoked => "revoked",
                State::Pending
                    if slot.timed_out
                        || (slot.tx.receiver_count() > 0 && slot.prompt.wait.left().is_zero()) =>
                {
                    "timed_out"
                }
                State::Pending if !slot.prompt.active() || slot.tx.receiver_count() == 0 => {
                    "cancelled"
                }
                State::Once(w) if slot.prompt.active() && !w.left().is_zero() => "one_shot_in_use",
                State::Once(_) => "one_shot_consumed",
                State::Cancelled if slot.timed_out => "timed_out",
                State::Cancelled => "cancelled",
                _ => status,
            };
            receipt = json!({"state":outcome,"approvalId":slot.prompt.id.to_string()});
            if slot.paired && status == "granted" {
                receipt["sharedBy"] = json!("paired_configuration");
                receipt["restored"] = json!(slot.restored);
            }
        }
        drop(slots);
        let mut tools = Vec::new();
        let mut commands = Vec::new();
        let mut inspect = Vec::new();
        if !approved.is_empty() {
            for tool in super::providers::TOOLS.iter().filter(|t| t.eligible(p)) {
                let mut allowed = scope(tool, "").is_some_and(|s| approved.contains(&s));
                if tool.name == EXEC {
                    commands.extend(
                        tool.presets()
                            .filter(|s| approved.contains(&Scope::Command(s))),
                    );
                    allowed |= !commands.is_empty();
                }
                if tool.name == SQL {
                    if allowed {
                        inspect.extend(["databases", "time"]);
                    }
                    if approved.contains(&Scope::Directory) {
                        inspect.push("loaded_databases");
                        allowed = true;
                    }
                }
                if allowed {
                    tools.push(tool.name);
                }
            }
            if approved.contains(&Scope::Snapshot) {
                tools.extend(super::providers::snapshot_tool(&p.driver));
            }
        }
        let mut grant = json!({"status":status,"remainingSeconds":seconds,
            "access":if approved.is_empty() {"none"} else if approved.iter().all(|s|s.read()) {"readOnly"} else if approved.len()==options(p).len() {"full"} else {"custom"},
            "tools":tools});
        if p.driver == "ssh" {
            grant["shell"] = json!(if approved.contains(&Scope::Shell) {
                "arbitrary"
            } else if !commands.is_empty() {
                "presets"
            } else {
                "none"
            });
            grant["commands"] = json!(commands);
        }
        if p.has_mcp_sql_scope() {
            if !inspect.is_empty() {
                grant["inspect"] = json!(inspect);
            }
            if !p.database.is_empty() && approved.contains(&Scope::Inspect) {
                grant["database"] = json!(p.database);
            }
        }
        grant["request"] = receipt;
        grant["nextAction"] = json!(match status {
            "blocked" => "stop",
            "pending" => "wait",
            "unapproved" if grant["request"]["state"] == "one_shot_in_use" => "wait",
            "granted" => "reuse",
            "expired"
                if matches!(
                    grant["request"]["state"].as_str(),
                    Some("cancelled" | "timed_out")
                ) =>
                "check_desktop",
            "unapproved" | "expired" => "call_intended_tool",
            _ => "stop",
        });
        item["authorization"] = grant;
        item["environment"] = json!(p.environment);
    }
    pub fn live(&self) -> Vec<Live> {
        let Ok(rows) = self.0.lock() else {
            return vec![];
        };
        rows.values()
            .filter_map(|slot| {
                let state = slot.tx.borrow();
                let (scopes, left, blocked) = match &*state {
                    State::Once(w) if slot.prompt.active() && !w.left().is_zero() => {
                        (vec![slot.prompt.need], w.left(), false)
                    }
                    State::Allowed(s, w) if !w.left().is_zero() => (s.clone(), w.left(), false),
                    State::Blocked | State::Revoked => (vec![], Duration::ZERO, true),
                    _ => return None,
                };
                Some(Live {
                    target: slot.prompt.target,
                    id: slot.prompt.id,
                    once: matches!(*state, State::Once(_)),
                    paired: slot.paired,
                    scopes,
                    left,
                    blocked,
                })
            })
            .collect()
    }
    pub fn revoke(&self, target: u64, id: u64, unblock: bool) -> bool {
        let Ok(mut slots) = self.0.lock() else {
            return false;
        };
        let Some(slot) = slots.get(&target).filter(|s| s.prompt.id == id) else {
            return false;
        };
        if slot.paired {
            if !self.2.as_ref().is_some_and(|b| b.change(id, unblock)) {
                return false;
            }
            self.1.clear_for(&slot.tx);
            if unblock {
                slots.remove(&target);
            }
            return true;
        }
        if unblock {
            if !matches!(*slot.tx.borrow(), State::Blocked | State::Revoked) {
                return false;
            }
            slots.remove(&target);
        } else {
            slot.tx.send_replace(State::Revoked);
            self.1.clear_for(&slot.tx);
        }
        true
    }
    pub fn allow_once(&self, p: &Prompt) -> bool {
        self.resolve(p, None, true)
    }
    pub fn decide(&self, p: &Prompt, allow: Option<(Vec<Scope>, u64)>) -> bool {
        self.resolve(p, allow, false)
    }
    fn resolve(&self, p: &Prompt, allow: Option<(Vec<Scope>, u64)>, once: bool) -> bool {
        let Ok(slots) = self.0.lock() else {
            return false;
        };
        let Some(v) = slots.get(&p.target).filter(|v| v.prompt.id == p.id) else {
            return false;
        };
        if once {
            // Bound the in-flight operation. This is never a reusable time grant.
            return v.prompt.offers_once()
                && v.prompt.need.read()
                && v.decide_pending(State::Once(Window::new(Duration::from_secs(120))));
        }
        let state = match allow {
            Some((scopes, mins))
                if MINUTES.contains(&mins)
                    && scopes.contains(&v.prompt.need)
                    && (scopes.contains(&Scope::Shell)
                        || !scopes.iter().any(|scope| {
                            matches!(
                                scope,
                                Scope::ProcessStop | Scope::FileWrite | Scope::FileManage
                            )
                        }))
                    && scopes.iter().all(|s| v.prompt.choices.contains(s)) =>
            {
                State::Allowed(scopes, Window::new(Duration::from_secs(mins * 60)))
            }
            Some(_) => return false,
            None => State::Blocked,
        };
        v.decide_pending(state)
    }
    #[cfg(test)]
    pub async fn authorize(
        &self,
        p: &crate::Profile,
        revision: u64,
        need: Scope,
        ctx: &eframe::egui::Context,
    ) -> Result<(Permit, bool), &'static str> {
        self.authorize_request(p, revision, need, Intent::Preflight, ctx)
            .await
    }
    pub(crate) async fn authorize_request(
        &self,
        p: &crate::Profile,
        revision: u64,
        need: Scope,
        intent: Intent<'_>,
        ctx: &eframe::egui::Context,
    ) -> Result<(Permit, bool), &'static str> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let (mut rx, dm_schema, wait, original) = 'slot: {
            let mut slots = self.0.lock().map_err(|_| DENIED)?;
            self.sync_pair(&mut slots, p, revision);
            if let Some(v) = slots
                .get_mut(&p.id)
                .filter(|v| v.prompt.revision == revision)
            {
                let observer = v.tx.subscribe();
                let current = observer.borrow();
                match &*current {
                    State::Pending
                        if v.prompt.active()
                            && v.tx.receiver_count() > 1
                            && !v.prompt.wait.left().is_zero() =>
                    {
                        // A second call cannot overwrite the visible consent prompt or
                        // extend its deadline. Each waiter checks its own exact scope.
                        drop(current);
                        break 'slot (observer, v.dm_schema.clone(), v.prompt.wait, None);
                    }
                    State::Once(w) if v.prompt.active() && !w.left().is_zero() => {
                        return Err(OTHER_REQUEST);
                    }
                    State::Blocked | State::Revoked => return Err(DENIED),
                    State::Allowed(_, w) if !w.left().is_zero() => {
                        drop(current);
                        return v.permit(need);
                    }
                    _ => {}
                }
            }
            let choices = options(p);
            if !choices.contains(&need) {
                return Err(DENIED);
            }
            let (sender, rx) = watch::channel(State::Pending);
            let tx = Arc::new(sender);
            let original = Arc::new(Origin(Arc::downgrade(&tx)));
            let prompt = Prompt {
                once: need.read() && matches!(intent, Intent::Operation(_)),
                original: Some(Arc::downgrade(&original)),
                database: match intent {
                    Intent::Operation(database) => database.map(str::to_owned),
                    Intent::Preflight => None,
                },
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                target: p.id,
                need,
                choices,
                revision,
                wait: Window::new(DECIDE),
            };
            let wait = prompt.wait;
            self.register_prompt(&prompt, &tx);
            let dm_schema = (p.driver == "dm" && p.database.is_empty()).then(Arc::default);
            if let Some(old) = slots.insert(
                p.id,
                Slot {
                    paired: false,
                    restored: false,
                    previews: Vec::new(),
                    fresh: true,
                    timed_out: false,
                    prompt,
                    tx,
                    dm_schema: dm_schema.clone(),
                },
            ) {
                self.1.clear_for(&old.tx);
            }
            (rx, dm_schema, wait, Some(original))
        };
        ctx.request_repaint();
        match tokio::time::timeout(wait.left(), rx.changed()).await {
            Ok(result) => result.map_err(|_| ENDED)?,
            Err(_) => {
                if let Ok(mut slots) = self.0.lock()
                    && let Some(slot) = slots.get_mut(&p.id)
                    && rx.same_channel(&slot.tx.subscribe())
                {
                    slot.timed_out = true;
                }
                ctx.request_repaint();
                return Err(WAIT);
            }
        }
        let paired = match &*rx.borrow() {
            State::Follow(id) => Some(*id),
            _ => None,
        };
        if let Some(id) = paired {
            // Resolve through the live desktop record. Never transfer scopes or
            // deadlines through the notification, or attach to a replacement.
            let mut slots = self.0.lock().map_err(|_| DENIED)?;
            self.sync_pair(&mut slots, p, revision);
            let slot = slots
                .get_mut(&p.id)
                .filter(|s| s.paired && s.prompt.id == id && s.prompt.revision == revision)
                .ok_or(ENDED)?;
            return slot.permit(need);
        }
        let mut permit = Permit {
            paired: false,
            restored: false,
            original,
            rx,
            scope: need,
            dm_schema,
        };
        if !permit.valid() {
            return Err(match &*permit.rx.borrow() {
                State::Once(_) if permit.original.is_none() => OTHER_REQUEST,
                State::Cancelled => CANCELLED,
                _ => DENIED,
            });
        }
        // The first valid recipient records approval, even if the original
        // requester was cancelled while the user was deciding.
        let mut slots = self.0.lock().map_err(|_| DENIED)?;
        let slot = slots
            .get_mut(&p.id)
            .filter(|s| s.prompt.revision == revision && permit.rx.same_channel(&s.tx.subscribe()))
            .ok_or(ENDED)?;
        permit.paired = slot.paired;
        Ok((permit, std::mem::take(&mut slot.fresh)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Context;
    fn target(driver: &str, protected: bool) -> crate::Profile {
        let mut p = crate::Profile::new(driver);
        p.id = 17;
        p.host = "localhost".into();
        p.name = "local".into();
        if matches!(driver, "mysql" | "postgres") {
            p.database = "sales".into();
        }
        p.mcp_access = true;
        p.protect = protected;
        p
    }
    #[test]
    fn unregistered_drivers_do_not_inherit_snapshot_or_sql_tools() {
        let p = target("future-driver", false);
        assert!(options(&p).is_empty());
        assert!(
            super::super::providers::TOOLS
                .iter()
                .all(|tool| !tool.eligible(&p))
        );
        let mut mysql = target("mysql", false);
        mysql.database.clear();
        assert_eq!(options(&mysql), options(&target("mysql", false)));
        let mut dm = target("dm", false);
        let implicit = options(&dm);
        let mut pg = target("postgres", false);
        pg.database.clear();
        assert_eq!(options(&pg), implicit);
        dm.database = "FDS_LAB".into();
        assert_eq!(options(&dm), implicit);
        assert_eq!(
            options(&dm),
            vec![
                Scope::Snapshot,
                Scope::Directory,
                Scope::Inspect,
                Scope::Query,
                Scope::Update,
                Scope::AddColumn,
                Scope::SqlCatalog,
                Scope::SqlManage,
                Scope::SqlInsert
            ]
        );
        dm.protect = true;
        assert_eq!(
            options(&dm),
            vec![
                Scope::Snapshot,
                Scope::Directory,
                Scope::Inspect,
                Scope::Query,
                Scope::SqlCatalog
            ]
        );
        let authorized = options(&dm);
        dm.tls = false;
        assert_eq!(options(&dm), authorized);
        dm.mcp_access = false;
        assert!(options(&dm).is_empty());
        let mut disabled = target("mysql", false);
        disabled.mcp_access = false;
        assert!(options(&disabled).is_empty());
    }
    #[tokio::test]
    async fn ssh_mutations_require_the_additional_shell_grant() -> Result<(), &'static str> {
        let p = target("ssh", false);
        let ctx = Context::default();
        for need in [Scope::ProcessStop, Scope::FileWrite, Scope::FileManage] {
            let session = Session::default();
            let (result, decision) = tokio::join!(biased;
                session.authorize(&p, 1, need, &ctx),
                async {
                    let prompt = session.pending().ok_or("missing prompt")?;
                    assert!(!session.decide(&prompt, Some((vec![need], 15))));
                    assert!(session.decide(&prompt, Some((vec![need, Scope::Shell], 15))));
                    Ok::<_, &'static str>(())
                }
            );
            decision?;
            assert!(result?.0.valid());
        }
        Ok(())
    }

    #[test]
    fn permissions_match_providers() {
        for driver in ["mysql", "postgres", "redis", "ssh", "mqtt"] {
            let mut p = target(driver, true);
            let readonly = options(&p);
            assert!(readonly.iter().all(|s| s.read()));
            p.protect = false;
            let all = options(&p);
            assert!(all.len() > readonly.len());
            assert!(readonly.iter().all(|s| all.contains(s)));
            if driver == "ssh" {
                let tool = super::super::providers::TOOLS
                    .iter()
                    .find(|t| t.name == EXEC);
                assert_eq!(
                    tool.and_then(|t| scope(t, "ls")),
                    Some(Scope::Command("ls"))
                );
                assert_eq!(tool.and_then(|t| scope(t, "ls -la")), Some(Scope::Shell));
            } else {
                p.tls = false;
                assert_eq!(options(&p), all);
                p.protect = true;
                assert_eq!(options(&p), readonly);
            }
        }
    }
    #[tokio::test]
    async fn default_dm_schema_is_pinned_only_for_one_grant() -> Result<(), &'static str> {
        let p = target("dm", false);
        let session = Session::default();
        let ctx = Context::default();
        for revision in [1, 2] {
            let (result, decision) = tokio::join!(biased;
                session.authorize(&p, revision, Scope::Query, &ctx),
                async {
                    let q = session.pending().ok_or("prompt")?;
                    assert!(session.decide(&q, Some((vec![Scope::Query, Scope::Update], 15))));
                    Ok::<_, &'static str>(q)
                }
            );
            let prompt = decision?;
            let (read, fresh) = result?;
            assert!(fresh);
            let slot = read.dm_schema.as_ref().ok_or("missing pin")?;
            assert!(slot.set("FIRST".into()).is_ok());
            let (write, fresh) = session.authorize(&p, revision, Scope::Update, &ctx).await?;
            assert!(!fresh);
            let slot = write.dm_schema.as_ref().ok_or("missing pin")?;
            assert_eq!(slot.get_or_init(|| "SECOND".into()), "FIRST");
            assert!(session.revoke(p.id, prompt.id, false));
            assert!(!read.valid() && !write.valid());
        }
        Ok(())
    }
    #[tokio::test]
    async fn dm_read_grant_never_entitles_a_conditioned_write() -> Result<(), &'static str> {
        let session = Session::default();
        let mut p = target("dm", false);
        p.database = "SALES".into();
        let ctx = Context::default();
        let (result, decision) = tokio::join!(biased;
            session.authorize(&p, 1, Scope::Query, &ctx),
            async {
                let q = session.pending().ok_or("prompt")?;
                assert!(q.choices.contains(&Scope::Update));
                assert!(session.decide(&q, Some((vec![Scope::Query], 15))));
                Ok::<_, &'static str>(q)
            }
        );
        let prompt = decision?;
        let (grant, fresh) = result?;
        assert!(fresh && grant.valid());
        assert_eq!(grant.audit(&p), "只读授权");
        assert!(matches!(
            session.authorize(&p, 1, Scope::Update, &ctx).await,
            Err(DENIED)
        ));
        assert!(session.revoke(p.id, prompt.id, false));
        assert!(!grant.valid());
        Ok(())
    }

    #[tokio::test]
    async fn shared_prompt_never_upgrades_other_requests() -> Result<(), &'static str> {
        let p = target("redis", false);
        let session = Session::default();
        let ctx = Context::default();
        let status = || {
            let mut value = serde_json::json!({});
            session.describe(&p, 1, &mut value);
            value["authorization"].take()
        };
        assert_eq!(status()["status"], "unapproved");
        let (first, second, denied, choice) = tokio::join!(biased;
        session.authorize(&p,1,Scope::Get,&ctx),
        session.authorize(&p,1,Scope::Get,&ctx),
        session.authorize(&p,1,Scope::Set,&ctx),
        async {
            let q=session.pending().ok_or("prompt")?;
            assert_eq!(q.need,Scope::Get);
            assert_eq!(status()["status"],"pending");
            assert!(session.decide(&q,Some((vec![Scope::Get],15))));
            Ok::<_,&'static str>(q)
        });
        let prompt = choice?;
        let (a, x) = first?;
        let (b, y) = second?;
        assert_ne!(x, y);
        assert!(a.valid() && b.valid() && matches!(denied, Err(DENIED)));
        let live = status();
        assert_eq!(live["tools"], serde_json::json!(["fdshell_redis_get"]));
        assert_eq!(live["access"], "readOnly");
        assert!(session.revoke(p.id, prompt.id, false));
        assert_eq!(status()["status"], "blocked");
        assert_eq!(status()["tools"], serde_json::json!([]));
        assert!(!a.valid() && !b.valid());
        Ok(())
    }
    #[tokio::test]
    async fn paired_read_is_bounded_and_revoked_on_all_attachments() -> Result<(), &'static str> {
        let p = target("redis", false);
        let ctx = Context::default();
        for reset in [true, false] {
            let index = Pairings::default();
            index.reset(Some(1));
            let bound = |name| {
                let mut s = Session::default();
                s.bind([2; 32], name, &index);
                s
            };
            let first = bound("Claude #1");
            let second = bound("Claude #2");
            let other = bound("Codex #3");
            let (result, decision) = tokio::join!(biased; first.authorize(&p,1,Scope::Get,&ctx),async{
                let q=first.pending().ok_or("no approval")?;
                assert!(first.can_remember(&q));
                assert!(!first.remember_read(&q,0));
                assert!(first.remember_read(&q,15));
                assert!(!first.can_remember(&q));
                Ok::<_,&'static str>(q)
            });
            let q = decision?;
            let (mut a, _) = result?;
            assert_eq!(a.audit(&p), "配对只读授权");
            let (mut b, _) = second.authorize(&p, 1, Scope::Get, &ctx).await?;
            assert_eq!(b.audit(&p), "恢复配对只读");
            assert!(matches!(
                second.authorize(&p, 1, Scope::Set, &ctx).await,
                Err(DENIED)
            ));
            other.describe(&p, 1, &mut serde_json::json!({}));
            assert!(other.live().is_empty());
            assert_eq!(index.list().len(), 1);
            if reset {
                index.reset(Some(2));
            } else {
                assert!(index.change(q.id, false));
            }
            tokio::time::timeout(Duration::from_millis(150), async {
                tokio::join!(a.ended(), b.ended());
            })
            .await
            .map_err(|_| "still authorized")?;
            assert!(!a.valid() && !b.valid());
            if !reset {
                assert!(index.change(q.id, true));
                second.describe(&p, 1, &mut serde_json::json!({}));
                assert!(second.live().is_empty());
            }
            assert!(index.list().is_empty());
        }
        Ok(())
    }
    #[tokio::test]
    async fn paired_write_requests_cannot_be_saved() -> Result<(), &'static str> {
        let s = Session::paired_fixture("Claude #1");
        let p = target("redis", false);
        let ctx = Context::default();
        let (result, decision) = tokio::join!(biased; s.authorize(&p,1,Scope::Set,&ctx),async{
            let q=s.pending().ok_or("no approval")?;
            assert!(!s.can_remember(&q));
            assert!(!s.remember_read(&q,15));
            assert!(s.decide(&q,None));
            Ok::<_,&'static str>(())
        });
        decision?;
        assert!(matches!(result, Err(DENIED)));
        Ok(())
    }
    #[tokio::test]
    async fn narrowed_grants_are_isolated_cancellable_and_never_slide() -> Result<(), &'static str>
    {
        let a = Session::default();
        let b = Session::default();
        let p = target("redis", false);
        let ctx = Context::default();
        let (result, decision) = tokio::join!(biased;
        a.authorize(&p,1,Scope::Get,&ctx),
        async{
            let q=a.pending().ok_or("prompt")?;
            assert!(!a.decide(&q,Some((vec![Scope::Shell,Scope::Get],60))));
            assert!(!a.decide(&q,Some((vec![Scope::Get],999))));
            assert!(a.decide(&q,Some((vec![Scope::Get],240))));
            assert!(!a.decide(&q,None));
            Ok::<_,&'static str>(q)
        });
        let q = decision?;
        let (mut grant, fresh) = result?;
        assert!(fresh && grant.valid() && b.live().is_empty());
        assert!(matches!(
            a.authorize(&p, 1, Scope::Set, &ctx).await,
            Err(DENIED)
        ));
        let before = a.live()[0].left;
        assert!(!a.authorize(&p, 1, Scope::Get, &ctx).await?.1);
        assert!(a.live()[0].left <= before && before.as_secs() > 14300);
        assert!(a.revoke(17, q.id, false));
        tokio::time::timeout(Duration::from_millis(200), grant.ended())
            .await
            .map_err(|_| "did not cancel")?;
        assert!(!grant.valid());
        assert!(matches!(
            a.authorize(&p, 1, Scope::Get, &ctx).await,
            Err(DENIED)
        ));
        assert!(a.revoke(17, q.id, true));
        assert!(a.live().is_empty());
        Ok(())
    }
    #[tokio::test]
    async fn direct_read_is_owned_only_by_the_initiating_call() -> Result<(), &'static str> {
        let s = Session::default();
        let ctx = Context::default();
        let p = target("postgres", true);
        let request =
            || s.authorize_request(&p, 1, Scope::Query, Intent::Operation(Some("sales")), &ctx);
        let status = || {
            let mut item = serde_json::json!({});
            s.describe(&p, 1, &mut item);
            item["authorization"].clone()
        };
        assert_eq!(status()["nextAction"], "call_intended_tool");
        let (first, duplicate, preflight, approval) = tokio::join!(biased;
            request(), request(),s.authorize(&p,1,Scope::Query,&ctx),
            async {
                let q=s.pending().ok_or("no prompt")?;
                assert!(q.offers_once());
                assert_eq!(q.database.as_deref(),Some("sales"));
                assert!(s.allow_once(&q));
                assert!(!s.allow_once(&q));
                Ok::<_, &'static str>(q)
            }
        );
        let old = approval?;
        let (permit, fresh) = first?;
        assert!(fresh && permit.valid());
        assert!(matches!(duplicate, Err(OTHER_REQUEST)));
        assert!(matches!(preflight, Err(OTHER_REQUEST)));
        assert_eq!(permit.audit(&p), "单次读取授权");
        assert!(request().await.is_err());
        assert!(s.live().first().is_some_and(|g| g.once));
        assert_eq!(status()["status"], "unapproved");
        assert_eq!(status()["request"]["state"], "one_shot_in_use");
        assert_eq!(status()["nextAction"], "wait");
        assert_eq!(status()["tools"], serde_json::json!([]));
        drop(permit);
        assert!(s.remaining().is_zero() && s.live().is_empty());
        assert_eq!(status()["request"]["state"], "one_shot_consumed");
        assert_eq!(status()["nextAction"], "call_intended_tool");
        let (new, checked) = tokio::join!(biased;
            request(),
            async {
                let q=s.pending().ok_or("fresh prompt")?;
                assert_ne!(q.id,old.id);
                assert!(!s.allow_once(&old));
                assert!(s.allow_once(&q));
                Ok::<_, &'static str>(q)
            }
        );
        let (permit, _) = new?;
        assert!(s.revoke(p.id, checked?.id, false));
        assert_eq!(status()["nextAction"], "stop");
        assert!(!permit.valid() && request().await.is_err());
        Ok(())
    }
    #[tokio::test]
    async fn cancelled_origin_never_transfers_consent_to_a_waiter() -> Result<(), &'static str> {
        let s = Session::default();
        let ctx = Context::default();
        let p = target("redis", true);
        let request = || s.authorize_request(&p, 1, Scope::Get, Intent::Operation(None), &ctx);
        let mut first = Box::pin(request());
        let mut other = Box::pin(request());
        tokio::select! {
            biased;
            _=&mut first=>return Err("unexpected first result"),
            _=&mut other=>return Err("unexpected second result"),
            _=std::future::ready(())=>{}
        }
        let q = s.pending().ok_or("prompt")?;
        drop(first);
        assert!(!s.allow_once(&q));
        assert!(!s.decide(&q, Some((vec![Scope::Get], 15))));
        assert!(
            tokio::time::timeout(Duration::from_secs(1), other)
                .await
                .map_err(|_| "stranded waiter")?
                .is_err()
        );
        assert!(s.pending().is_none() && s.live().is_empty());
        Ok(())
    }
    #[tokio::test]
    async fn cancelling_a_write_or_preflight_retires_the_prompt_for_all_waiters()
    -> Result<(), &'static str> {
        let p = target("redis", false);
        let ctx = Context::default();
        for (scope, intent) in [
            (Scope::Get, Intent::Preflight),
            (Scope::Set, Intent::Operation(None)),
        ] {
            let pairs = Pairings::default();
            let session = pairs.fixture("Codex #1");
            let mut owner = Box::pin(session.authorize_request(&p, 1, scope, intent, &ctx));
            let mut waiter = Box::pin(session.authorize(&p, 1, Scope::Get, &ctx));
            tokio::select! { biased;
                _=&mut owner => return Err("unexpected approval"),
                _=&mut waiter => return Err("unexpected waiter result"),
                _=std::future::ready(())=>{}
            }
            let stale = session.pending().ok_or("missing prompt")?;
            drop(owner);
            assert!(!session.remember_read(&stale, 15));
            assert!(!pairs.has_entries());
            assert!(!session.decide(&stale, Some((options(&p), 15))));
            assert!(session.pending().is_none());
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(1), waiter).await,
                Ok(Err(CANCELLED))
            ));
        }
        Ok(())
    }

    #[tokio::test]
    async fn paired_approval_resolves_siblings_without_extending_to_writes()
    -> Result<(), &'static str> {
        let p = target("redis", false);
        let ctx = Context::default();
        for revoke in [false, true] {
            let pairs = Pairings::default();
            let owner = pairs.fixture("Codex #1");
            let sibling = |name| {
                let mut s = Session::default();
                s.bind([3; 32], name, &pairs);
                s
            };
            let reader = sibling("Codex #2");
            let writer = sibling("Codex #3");
            let unrelated = sibling("Claude #4");
            let (a, b, c, d, decision) = tokio::join!(biased;
            owner.authorize(&p,1,Scope::Get,&ctx),
            reader.authorize(&p,1,Scope::Get,&ctx),
            writer.authorize(&p,1,Scope::Set,&ctx),
            unrelated.authorize(&p,1,Scope::Get,&ctx),
            async {
                let prompt = owner.pending().ok_or("owner")?;
                let old = reader.pending().ok_or("second prompt")?;
                assert!(owner.remember_read(&prompt,15));
                assert!(reader.pending().is_none() && writer.pending().is_none());
                assert!(!reader.decide(&old, Some((options(&p), 15))));
                let other = unrelated.pending().ok_or("app isolation")?;
                assert!(unrelated.decide(&other, None));
                if revoke {
                    assert!(pairs.change(prompt.id,false));
                }
                // Discovery may consume the wakeup before the waiter runs.
                let mut info=serde_json::json!({});
                reader.describe(&p,1,&mut info);
                assert_eq!(info["authorization"]["status"], if revoke { "blocked" } else { "granted" });
                Ok::<_, &'static str>(())
            });
            decision?;
            assert!(c.is_err() && d.is_err());
            if revoke {
                assert!(a.is_err() && b.is_err());
            } else {
                assert!(a?.0.valid());
                let (permit, fresh) = b?;
                assert!(fresh && permit.restored && permit.valid());
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn preflight_and_write_cannot_claim_one_time_reads() -> Result<(), &'static str> {
        let p = target("redis", false);
        let ctx = Context::default();
        for (scope, intent) in [
            (Scope::Get, Intent::Preflight),
            (Scope::Set, Intent::Operation(None)),
        ] {
            let s = Session::default();
            let (result, checked) = tokio::join!(biased;
                s.authorize_request(&p,1,scope,intent,&ctx),
                async {
                    let q=s.pending().ok_or("prompt")?;
                    assert!(!q.offers_once() && !s.allow_once(&q));
                    assert!(s.decide(&q,None));
                    Ok::<_, &'static str>(())
                }
            );
            checked?;
            assert!(result.is_err());
        }
        Ok(())
    }
    #[tokio::test]
    async fn receipt_distinguishes_cancel_timeout_and_expiry() -> Result<(), &'static str> {
        let a = Session::default();
        let p = target("postgres", true);
        let ctx = eframe::egui::Context::default();
        let receipt = |revision| {
            let mut item = serde_json::json!({});
            a.describe(&p, revision, &mut item);
            item["authorization"]["request"].clone()
        };
        assert_eq!(receipt(1)["state"], "no_request");
        let prompt = {
            let mut pending = std::pin::pin!(a.authorize(&p, 1, Scope::Query, &ctx));
            tokio::select! {
                biased;
                _ = &mut pending => return Err("authorization must wait"),
                _ = std::future::ready(()) => a.pending().ok_or("prompt")?,
            }
        };
        assert_eq!(receipt(1)["state"], "cancelled");
        assert_eq!(receipt(1)["approvalId"], prompt.id.to_string());
        assert_eq!(receipt(2)["state"], "no_request");
        let (response, timed) = tokio::join!(biased;
            a.authorize(&p,1,Scope::Query,&ctx),
            async {
                let now = a.pending().ok_or("new prompt")?;
                assert_ne!(now.id, prompt.id);
                a.0.lock().map_err(|_| "slots")?.get_mut(&p.id).ok_or("slot")?.prompt.wait.wall -= DECIDE;
                assert!(a.pending().is_none());
                assert!(!a.decide(&now,None));
                assert_eq!(receipt(1)["state"], "timed_out");
                a.clear();
                Ok::<(), &'static str>(())
            }
        );
        timed?;
        assert!(response.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn denial_cancel_expiry_and_replacement() -> Result<(), &'static str> {
        let a = Session::default();
        let p = target("mysql", true);
        let ctx = Context::default();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(2),
                a.authorize(&p, 1, Scope::Snapshot, &ctx)
            )
            .await
            .is_err()
        );
        assert!(a.pending().is_none());
        let (res, decision) = tokio::join!(biased;
        a.authorize(&p,1,Scope::Query,&ctx),
        async{
            let q=a.pending().ok_or("prompt")?;
            assert!(!a.decide(&q,Some((vec![Scope::Query,Scope::Update],60))));
            assert!(a.decide(&q,None));Ok::<_,&'static str>(q)
        });
        let old = decision?;
        assert!(matches!(res, Err(DENIED)));
        a.clear();
        let (res, decision) = tokio::join!(biased;
        a.authorize(&p,2,Scope::Query,&ctx),
        async{
            let q=a.pending().ok_or("prompt")?;
            assert!(!a.decide(&old,None));
            assert!(a.decide(&q,Some((vec![Scope::Query],60))));
            Ok::<_,&'static str>(())
        });
        decision?;
        let (grant, _) = res?;
        assert!(grant.valid());
        let slots = a.0.lock().map_err(|_| "slots")?;
        slots.get(&p.id).ok_or("slot")?.tx.send_modify(|s| {
            if let State::Allowed(_, w) = s {
                w.wall -= Duration::from_secs(3600);
            }
        });
        drop(slots);
        assert!(!grant.valid() && a.live().is_empty());
        Ok(())
    }
}
