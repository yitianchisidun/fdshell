//! A separate read-only Redis session. The only path to the wire takes
//! a statically known command and a checked number of individual arguments.
use super::{LEASE, Link, PREVIEW_LIMIT, valid_key};
use crate::{Profile, egui};
use fdshell_contracts::{Action, Surface};
use fdshell_session::Session;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use tokio::{sync::oneshot, task::JoinHandle};
use zeroize::Zeroizing;

pub(crate) const COMMANDS: &[(&str, usize, &str)] = &[
    ("PING", 0, "PING"),
    ("GET", 1, "TYPE <key>\nGETRANGE <key> 0 4096"),
    ("GETRANGE", 3, "GETRANGE <key> <start> <end>"),
    ("STRLEN", 1, "STRLEN <key>"),
    ("HGET", 2, "HSTRLEN <key> <field>\nHGET <key> <field>"),
    (
        "HGETALL",
        1,
        "HLEN <key>\nHSCAN <key> 0 COUNT 50 NOVALUES\nHSTRLEN <key> <field>\nHMGET <key> …",
    ),
    ("HLEN", 1, "HLEN <key>"),
    ("HSTRLEN", 2, "HSTRLEN <key> <field>"),
    ("TYPE", 1, "TYPE <key>"),
    ("TTL", 1, "TTL <key>"),
    ("PTTL", 1, "PTTL <key>"),
    ("EXPIRETIME", 1, "EXPIRETIME <key>"),
    ("PEXPIRETIME", 1, "PEXPIRETIME <key>"),
    ("EXISTS", 1, "EXISTS <key>"),
    ("HEXISTS", 2, "HEXISTS <key> <field>"),
    ("LLEN", 1, "LLEN <key>"),
    ("SCARD", 1, "SCARD <key>"),
    ("ZCARD", 1, "ZCARD <key>"),
    ("XLEN", 1, "XLEN <key>"),
    ("DBSIZE", 0, "DBSIZE"),
];
const DENIED: &str = "只允许支持的只读命令，输入 HELP 查看。";
const INVALID: &str = "参数无效。请检查命令格式和长度。";
const LIMIT: &str = "每次最多读取 4096 字节，请使用非负起止位置。";
const LARGE: &str = "字段超过 4096 字节，未读取内容。";
const FAILED: &str = "读取失败，请核对键类型、权限和连接。";
const BINARY: &str = "内容不是可显示的 UTF-8 文本。";
const CAP: usize = 64 * 1024;

pub(crate) struct Query {
    verb: &'static str,
    args: Vec<String>,
}
impl Query {
    pub(crate) fn parse(line: &str) -> Result<Self, &'static str> {
        if !valid_key(line) {
            return Err(INVALID);
        }
        let (verb, rest) = line.split_once(' ').unwrap_or((line, ""));
        let Some(&(verb, arity, _)) = COMMANDS
            .iter()
            .find(|(v, _, _)| verb.eq_ignore_ascii_case(v))
        else {
            return Err(DENIED);
        };
        let mut args = Vec::with_capacity(arity);
        let mut tail = rest.trim_start_matches(' ');
        while !tail.is_empty() {
            if args.len() >= arity {
                return Err(INVALID);
            }
            let (word, next) = match tail.as_bytes()[0] {
                q @ (b'"' | b'\'') => {
                    let (word, rest) = tail[1..].split_once(char::from(q)).ok_or(INVALID)?;
                    if !rest.is_empty() && !rest.starts_with(' ') {
                        return Err(INVALID);
                    }
                    (word, rest)
                }
                _ => tail.split_once(' ').unwrap_or((tail, "")),
            };
            if !valid_key(word) {
                return Err(INVALID);
            }
            args.push(word.to_owned());
            tail = next.trim_start_matches(' ');
        }
        if args.len() != arity {
            return Err(INVALID);
        }
        if verb == "GETRANGE" {
            let index = |s: &str| {
                s.bytes()
                    .all(|b| b.is_ascii_digit())
                    .then(|| s.parse::<u32>().ok())
                    .flatten()
                    .ok_or(LIMIT)
            };
            let start = index(&args[1])?;
            let end = index(&args[2])?;
            if end < start || end - start >= PREVIEW_LIMIT as u32 {
                return Err(LIMIT);
            }
            args[1] = start.to_string();
            args[2] = end.to_string();
        }
        Ok(Self { verb, args })
    }
    pub(crate) async fn run(&self, link: &mut Link) -> Result<String, &'static str> {
        let con = &mut link.inner;
        let value = match self.verb {
            "GET" => {
                // GETRANGE has the same empty reply for an absent and an empty key.
                let (kind, value): (String, redis::Value) = redis::pipe()
                    .cmd("TYPE")
                    .arg(&self.args[0])
                    .cmd("GETRANGE")
                    .arg(&self.args[0])
                    .arg(0)
                    .arg(PREVIEW_LIMIT)
                    .query_async(con)
                    .await
                    .map_err(|e| super::wire::read_error(&e, FAILED))?;
                if kind == "none" {
                    return Ok("(nil)".into());
                }
                value
            }
            "HGETALL" => {
                let key = &self.args[0];
                let count = redis::cmd("HLEN")
                    .arg(key)
                    .query_async::<usize>(con)
                    .await
                    .map_err(|e| super::wire::read_error(&e, FAILED))?;
                if count == 0 {
                    return Ok("(empty)".into());
                }
                let limit = "无法完整显示，请在键目录中分批读取 Hash。";
                if count > super::hash::LIMIT {
                    return Err(limit);
                }
                let page = super::hash::load(link, key, Default::default(), 0).await?;
                if page.more() || page.partial || page.rows.len() != count {
                    return Err(limit);
                }
                let mut reply = String::new();
                for row in page.rows {
                    let text = row.text.ok_or(limit)?;
                    if reply.len() + row.name.len() + text.len() + 3 > PREVIEW_LIMIT {
                        return Err(limit);
                    }
                    if !reply.is_empty() {
                        reply.push('\n');
                    }
                    reply.push_str(&row.name);
                    reply.push_str("  ");
                    reply.push_str(&text);
                }
                return Ok(reply);
            }
            "HGET" => {
                let len = redis::cmd("HSTRLEN")
                    .arg(&self.args)
                    .query_async::<usize>(con)
                    .await
                    .map_err(|e| super::wire::read_error(&e, FAILED))?;
                if len > PREVIEW_LIMIT {
                    return Err(LARGE);
                }
                // The value can still grow between reads. Keep the RESP budget active.
                redis::cmd("HGET")
                    .arg(&self.args)
                    .query_async(con)
                    .await
                    .map_err(|e| super::wire::read_error(&e, FAILED))?
            }
            verb => redis::cmd(verb)
                .arg(&self.args)
                .query_async(con)
                .await
                .map_err(|e| super::wire::read_error(&e, FAILED))?,
        };
        render(value)
    }
}
fn render(value: redis::Value) -> Result<String, &'static str> {
    let bytes = match value {
        redis::Value::Nil => return Ok("(nil)".into()),
        redis::Value::Int(n) => return Ok(n.to_string()),
        redis::Value::SimpleString(text) => text.into_bytes(),
        redis::Value::BulkString(bytes) => bytes,
        _ => return Err(FAILED),
    };
    let truncated = bytes.len() > PREVIEW_LIMIT;
    let slice = &bytes[..bytes.len().min(PREVIEW_LIMIT)];
    let text = match std::str::from_utf8(slice) {
        Ok(s) => s,
        Err(e) if truncated && e.error_len().is_none() => {
            std::str::from_utf8(&slice[..e.valid_up_to()]).map_err(|_| BINARY)?
        }
        Err(_) => return Err(BINARY),
    };
    if !super::valid_text(text) {
        return Err(BINARY);
    }
    Ok(if truncated {
        format!("{text}…")
    } else if text.is_empty() {
        "\"\"".into()
    } else {
        text.to_owned()
    })
}
pub(crate) struct Line {
    pub command: Zeroizing<String>,
    pub reply: Zeroizing<String>,
    pub hidden: bool,
    // Each immutable reply owns its measurement, so FIFO eviction never
    // assigns an old height to a new line. No extra copy of the command.
    pub layout: Option<(f32, f32, crate::model::MonoFont, f32, bool)>,
}
type ResultLink = Result<(Link, Zeroizing<String>), &'static str>;
struct Pending {
    task: JoinHandle<()>,
    reply: oneshot::Receiver<ResultLink>,
    action: &'static str,
    command: Zeroizing<String>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}
#[derive(Default)]
pub(crate) struct Console {
    pub title: String,
    pub db: u32,
    pub scratch: Zeroizing<String>,
    pub menu_open: bool,
    denied: bool,
    pub text: Zeroizing<String>,
    pub password: Zeroizing<String>,
    pub password_open: bool,
    pub(crate) temporary: Option<super::wire::Temporary>,
    pub lines: VecDeque<Line>,
    pub error: Option<&'static str>,
    pub help: bool,
    pub focus: bool,
    pub history: Option<usize>,
    pub choice: Option<usize>,
    pub dismiss: bool,
    live: Option<(Link, Instant)>,
    pending: Option<Pending>,
}
impl Console {
    #[cfg(test)]
    pub(crate) fn start_warm(&mut self, link: Link) {
        self.live = Some((link, Instant::now()));
    }
    #[cfg(test)]
    pub(crate) async fn wait_for_reply(&mut self) -> Result<(), &'static str> {
        let request = self.pending.as_mut().ok_or("no pending command")?;
        (&mut request.task).await.map_err(|_| FAILED)
    }
    pub fn connected(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|(link, start)| !link.closed() && start.elapsed() < LEASE)
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn pending_command(&self) -> Option<&str> {
        self.pending.as_ref().map(|p| p.command.as_str())
    }
    pub fn clear(&mut self) {
        self.lines.clear();
        self.scratch = Default::default();
        self.text = Default::default();
        self.menu_open = false;
        self.error = None;
        self.help = false;
        self.history = None;
        self.choice = None;
        self.focus = true;
    }
    pub(super) fn disconnect(&mut self) {
        if let Some(mut pending) = self.pending.take()
            && self.text.is_empty()
        {
            self.text = std::mem::take(&mut pending.command);
        }
        self.live = None;
        self.temporary = None;
    }
    pub fn cancel(&mut self) {
        self.disconnect();
        self.password = Zeroizing::default();
        self.password_open = false;
        self.focus = true;
    }
    pub fn submit(&mut self, p: &Profile, ctx: &egui::Context, rt: &tokio::runtime::Runtime) {
        if self.busy() || p.driver != "redis" || !p.valid() {
            return;
        }
        self.error = None;
        self.history = None;
        self.choice = None;
        self.focus = true;
        self.help = false;
        if self.text.len() > 1024 {
            self.text = Zeroizing::default();
            self.denied = true;
            self.error = Some(INVALID);
            return;
        }
        let cmd = self.text.trim_matches(' ');
        if cmd.is_empty() {
            return;
        }
        if cmd.eq_ignore_ascii_case("clear") || cmd.eq_ignore_ascii_case("help") {
            let help = cmd.eq_ignore_ascii_case("help");
            self.text = Zeroizing::default();
            if help {
                self.help = true;
            } else {
                self.clear();
            }
            return;
        }
        self.scratch = Default::default();
        let query = match Query::parse(cmd) {
            Ok(q) => q,
            Err(e) => {
                self.error = Some(e);
                self.denied = true;
                self.text = Zeroizing::default();
                return;
            }
        };
        let mut session = Session::new(Surface::Keyspace);
        let ticket = session.activate();
        if session.check(&ticket, Action::Browse).is_err() {
            self.error = Some(DENIED);
            return;
        }
        self.expire(ctx);
        if self.temporary.as_ref().is_some_and(|s| !s.matches(p)) {
            self.live = None;
            self.temporary = None;
        }
        self.password_open = false;
        let password = std::mem::take(&mut self.password);
        let temporary = self.temporary.clone();
        let reuse = self
            .live
            .take()
            .filter(|(link, _)| !link.closed() && password.is_empty());
        let profile = p.clone();
        let (tx, reply) = oneshot::channel();
        let ctx = ctx.clone();
        let action = query.verb;
        let command = std::mem::take(&mut self.text);
        let task = rt.spawn(async move {
            let result = tokio::time::timeout(Duration::from_secs(10), async {
                let mut link = if let Some((link, _)) = reuse {
                    link.begin_batch();
                    link
                } else if password.is_empty() {
                    super::wire::reopen(&profile, temporary).await?
                } else {
                    super::wire::desktop(&profile, &password).await?
                };
                drop(password);
                let text = query.run(&mut link).await?;
                Ok((link, Zeroizing::new(text)))
            })
            .await
            .unwrap_or(Err("操作超时，请检查网络和服务器状态。"));
            session.close();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.pending = Some(Pending {
            task,
            reply,
            action,
            command,
        });
    }
    fn expire(&mut self, ctx: &egui::Context) {
        if let Some((_, start)) = &self.live {
            if let Some(left) = LEASE.checked_sub(start.elapsed()) {
                ctx.request_repaint_after(left);
            } else {
                self.live = None;
            }
        }
    }
    fn push(&mut self, line: Line) {
        self.lines.push_back(line);
        let mut bytes: usize = self
            .lines
            .iter()
            .map(|v| v.command.len() + v.reply.len())
            .sum();
        while self.lines.len() > 100 || bytes > CAP {
            let Some(first) = self.lines.pop_front() else {
                break;
            };
            bytes -= first.command.len() + first.reply.len();
        }
        self.history = None;
    }
    pub fn poll(&mut self, ctx: &egui::Context, hide: bool) -> Option<(&'static str, bool)> {
        self.expire(ctx);
        if std::mem::take(&mut self.denied) {
            return Some(("拦截控制台命令", false));
        }
        let req = self.pending.as_mut()?;
        let result = match req.reply.try_recv() {
            Ok(r) => r,
            Err(oneshot::error::TryRecvError::Empty) => return None,
            Err(_) => Err(FAILED),
        };
        let mut req = self.pending.take()?;
        let ok = result.is_ok();
        match result {
            Ok((link, reply)) => {
                self.temporary = link.temporary.clone();
                self.live = Some((link, Instant::now()));
                ctx.request_repaint_after(LEASE);
                self.push(Line {
                    command: std::mem::take(&mut req.command),
                    reply,
                    layout: None,
                    hidden: hide && matches!(req.action, "GET" | "HGET" | "HGETALL" | "GETRANGE"),
                });
            }
            Err(e) => {
                self.error = Some(e);
                self.password_open = e == super::wire::AUTH;
                self.text = std::mem::take(&mut req.command);
            }
        }
        self.focus = true;
        Some((req.action, ok))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn allowlisted_arity_offsets_and_literal_keys() -> Result<(), &'static str> {
        for verb in ["XLEN", "EXPIRETIME", "PEXPIRETIME"] {
            assert_eq!(Query::parse(&format!("{verb} events"))?.verb, verb);
            assert!(Query::parse(verb).is_err());
            assert!(Query::parse(&format!("{verb} events other")).is_err());
        }
        for invalid in [
            "AUTH password",
            "SET a b",
            "CONFIG GET *",
            "FLUSHALL",
            "DEL x",
            "SELECT 2",
            "EVAL x 0",
            "KEYS *",
            "PING now",
            "GET x y",
            "GET x\r\nSET a b",
            "HGET 'bad a",
            "GETRANGE k 0 4096",
            "GETRANGE k -1 1",
            "GETRANGE k 9 2",
            "GETRANGE k 0 4294967296",
            "GET \u{202e}",
        ] {
            assert!(Query::parse(invalid).is_err());
        }
        assert_eq!(
            Query::parse("gEtRaNgE  'x y' 0000 4095")?.args,
            ["x y", "0", "4095"]
        );
        assert_eq!(Query::parse("HGET \"x y\" 'f 1'")?.args, ["x y", "f 1"]);
        assert!(Query::parse(&format!("GET {}", "x".repeat(1021))).is_err());
        Ok(())
    }
    #[test]
    fn truncate_only_complete_text() {
        let mut data = vec![b'a'; 4095];
        data.extend("你".as_bytes());
        assert_eq!(
            render(redis::Value::BulkString(data)),
            Ok(format!("{}…", "a".repeat(4095)))
        );
        for bytes in [vec![0xff], vec![0], vec![27], vec![0x1b, b'[']] {
            assert_eq!(render(redis::Value::BulkString(bytes)), Err(BINARY));
        }
        assert_eq!(render(redis::Value::Nil), Ok("(nil)".into()));
    }
    #[test]
    fn history_obeys_byte_and_entry_limits() {
        let mut c = Console::default();
        for n in 0..110 {
            c.push(Line {
                command: Zeroizing::new(format!("GET x{n}")),
                reply: Zeroizing::default(),
                layout: None,
                hidden: false,
            });
        }
        assert_eq!(c.lines.len(), 100);
        assert_eq!(c.lines[0].command.as_str(), "GET x10");
        for _ in 0..25 {
            c.push(Line {
                command: Zeroizing::new("GET a".into()),
                reply: Zeroizing::new("a".repeat(4096)),
                layout: None,
                hidden: true,
            });
        }
        assert_eq!(c.lines.len(), 15);
        c.clear();
        assert!(c.lines.is_empty());
    }
    #[tokio::test]
    async fn bounded_commands_never_send_full_collection_reads()
    -> Result<(), Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut p = Profile::new("redis");
        p.host = "127.0.0.1".into();
        p.port = listener.local_addr()?.port();
        p.tls = false;
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            for (cmd, reply) in [
                ("PING", "+PONG\r\n"),
                ("TYPE a;GETRANGE a 0 4096", "+string\r\n$1\r\nv\r\n"),
                ("HSTRLEN x y", ":1000000000\r\n"),
                ("HLEN huge", ":1000000\r\n"),
                ("HLEN small", ":1\r\n"),
                (
                    "HSCAN small 0 COUNT 50 NOVALUES",
                    "*2\r\n$1\r\n0\r\n*1\r\n$1\r\ny\r\n",
                ),
                ("HSTRLEN small y", ":1\r\n"),
                ("HMGET small y", "*1\r\n$1\r\n1\r\n"),
                ("GETRANGE a 0 0", "$1\r\nv\r\n"),
                ("TTL a", ":10\r\n"),
            ] {
                crate::keys::respond(&mut socket, cmd, reply).await?;
            }
            Ok::<_, std::io::Error>(())
        });
        tokio::time::timeout(Duration::from_secs(4), async {
            let mut link = crate::keys::wire::connect(&p, "").await?;
            for (line, expected) in [
                ("ping", Some("PONG")),
                ("get a", Some("v")),
                ("HGET x y", None),
                ("HGETALL huge", None),
                ("HGETALL small", Some("y  1")),
                ("GETRANGE a 0 0", Some("v")),
                ("TTL a", Some("10")),
            ] {
                link.begin_batch();
                assert_eq!(
                    Query::parse(line)?.run(&mut link).await.ok().as_deref(),
                    expected
                );
            }
            server.await??;
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await?
    }

    #[test]
    fn rejected_commands_stay_local_and_ping_uses_configured_transport()
    -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let ctx = egui::Context::default();
        let mut p = Profile::new("redis");
        p.name = "fixture".into();
        p.host = "127.0.0.1".into();
        p.tls = false;
        p.protect = false;
        let mut c = Console::default();
        for line in [
            "AUTH private",
            "FLUSHDB",
            "SET name value",
            "KEYS *",
            "GET a\nDEL a",
        ] {
            *c.text = line.into();
            c.submit(&p, &ctx, &rt);
            assert_eq!(c.poll(&ctx, true), Some(("拦截控制台命令", false)));
            assert!(c.lines.is_empty() && c.text.is_empty() && !c.busy() && !c.connected());
        }
        *c.text = "PING".into();
        c.submit(&p, &ctx, &rt);
        // This runtime is never driven. PING must queue without any second confirmation.
        assert!(c.error.is_none() && c.busy() && !c.connected());
        c.cancel();
        *c.text = "HELP".into();
        c.submit(&p, &ctx, &rt);
        assert!(c.help && !c.busy());
        *c.password = "temporary".into();
        c.cancel();
        assert!(c.password.is_empty());
        Ok(())
    }
}
