//! Exact-key Redis access. A writable read owns its WATCH connection until commit.
use crate::{
    adapter::{Answer, Report},
    model::Profile,
};
use fdshell_contracts::{Access, Action, Surface};
use fdshell_session::Session;
pub(crate) mod console;
pub(crate) mod directory;
pub(crate) mod hash;
pub(crate) mod logical;
pub(crate) mod members;
pub(crate) mod sample;
pub(crate) mod string;
pub(crate) mod wire;
pub(crate) mod workspace;
use std::time::{Duration, Instant};
use wire::Link;

pub(crate) const EDIT_LIMIT: usize = 65536;
pub(crate) const PREVIEW_LIMIT: usize = 4096;

pub(crate) struct Edit {
    pub text: zeroize::Zeroizing<String>,
    pub ttl: Option<Expiry>,
    pub review: bool,
}

pub(crate) const LEASE: Duration = Duration::from_secs(60);
const READ: &str = "无法读取键，请检查类型、权限和连接。";
const RELOAD: &str = "键已变化或编辑超时，请重新读取。";
const UNKNOWN: &str = "未确认服务器结果，请重新读取。不会自动重试。";
pub(crate) struct Snapshot {
    pub key: String,
    pub browsing: bool,
    pub kind: String,
    pub ttl: i64,
    pub string: Option<string::Value>,
    pub hash: Option<hash::Page>,
    pub members: Option<members::Members>,
    pub edit: Option<Edit>,
    pub error: Option<&'static str>,
    pub updated: Option<&'static str>,
    pub started: Instant,
    pub(crate) target: Profile,
    pub(crate) temporary: Option<wire::Temporary>,
    pub connection: Option<Link>,
}
impl Snapshot {
    fn original(&self) -> Option<&str> {
        self.string.as_ref()?.full.as_deref()
    }
    pub fn loading(&self) -> bool {
        self.hash.as_ref().is_some_and(hash::Page::loading)
            || self.string.as_ref().is_some_and(string::Value::loading)
    }
}
type Batch<T> = Result<(Link, T), &'static str>;
type Pending<T> = crate::task::Task<(Link, T)>;

fn read_task<T: Send + 'static>(
    rt: &tokio::runtime::Runtime,
    ctx: &crate::egui::Context,
    remaining: Duration,
    request: impl Future<Output = Batch<T>> + Send + 'static,
) -> Pending<T> {
    Pending::start(rt, ctx, READ, async move {
        tokio::time::timeout(remaining.min(Duration::from_secs(10)), request)
            .await
            .unwrap_or(Err(RELOAD))
    })
}
pub(crate) fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 1024 && valid_text(key) && !key.chars().any(|v| v.is_control())
}
pub(crate) async fn read(c: Link, p: &Profile, key: String) -> Answer {
    read_key(c, p, key, false).await
}
async fn read_key(c: Link, p: &Profile, key: String, browsing: bool) -> Answer {
    read_at(c, p, key, browsing, Default::default()).await
}
async fn read_at(
    mut c: Link,
    p: &Profile,
    key: String,
    browsing: bool,
    position: members::Position,
) -> Answer {
    let started = Instant::now();
    if !valid_key(&key) {
        return Err("请填写有效键名，最多 1024 字节。");
    }
    // Ordered on the same socket. Do not ignore the WATCH result: a
    // missing acknowledgement must never produce an editable snapshot.
    let mut meta = redis::pipe();
    if !p.protect {
        meta.cmd("WATCH").arg(&key);
    }
    meta.cmd("TYPE").arg(&key).cmd("TTL").arg(&key);
    let (kind, ttl): (String, i64) = if p.protect {
        meta.query_async(&mut c.inner)
            .await
            .map_err(|e| wire::read_error(&e, READ))?
    } else {
        const WATCH_FAILED: &str = "无法监视或读取该键，请检查权限或开启只读保护。";
        let (ack, kind, ttl): (String, String, i64) = meta
            .query_async(&mut c.inner)
            .await
            .map_err(|e| wire::read_error(&e, WATCH_FAILED))?;
        if ack != "OK" {
            return Err(WATCH_FAILED);
        }
        (kind, ttl)
    };
    if kind == "none" || ttl == -2 {
        return Err("键不存在或已过期。");
    }
    let string = if kind == "string" {
        Some(string::initial(&mut c, &key, p.protect).await?)
    } else {
        None
    };
    let hash = if kind == "hash" {
        Some(hash::load(&mut c, &key, Default::default(), 0).await?)
    } else {
        None
    };
    let members = members::read(&mut c, &kind, &key, position).await?;
    let retain = browsing
        || !p.protect
        || string.as_ref().is_some_and(string::Value::needs_link)
        || hash.as_ref().is_some_and(hash::Page::more);
    Ok(Report::Key(Box::new(Snapshot {
        hash,
        members,
        browsing,
        key,
        kind,
        ttl,
        string,
        edit: None,
        error: None,
        updated: None,
        started,
        target: p.clone(),
        temporary: c.temporary.clone(),
        connection: retain.then_some(c),
    })))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expiry {
    Permanent,
    Seconds(u32),
}
impl Expiry {
    pub fn command(self, key: &str) -> Result<redis::Cmd, &'static str> {
        match self {
            Self::Permanent => {
                let mut cmd = redis::cmd("PERSIST");
                cmd.arg(key);
                Ok(cmd)
            }
            Self::Seconds(n) if (1..=2147483647).contains(&n) => {
                let mut cmd = redis::cmd("EXPIRE");
                cmd.arg(key).arg(n);
                Ok(cmd)
            }
            _ => Err("时长应为 1 至 2147483647 秒。"),
        }
    }
}
fn valid_text(s: &str) -> bool {
    s.len() <= EDIT_LIMIT
        && !s.chars().any(|ch| {
            (ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
                || matches!(ch,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
}

pub(crate) fn preview(s: &str) -> &str {
    &s[..s.floor_char_boundary(PREVIEW_LIMIT.min(s.len()))]
}

#[derive(Clone, Copy)]
pub(crate) enum Change {
    Expiry(Expiry),
    Replace,
    Field,
}

impl Edit {
    pub fn valid(&self, original: &str) -> bool {
        valid_text(&self.text)
            && (self.text.as_str() != original || self.ttl.is_some())
            && !matches!(self.ttl,Some(Expiry::Seconds(n)) if !(1..=2147483647).contains(&n))
    }
    fn command(&self, key: &str, original: &str) -> Result<redis::Cmd, &'static str> {
        if !self.review || !self.valid(original) {
            return Err(RELOAD);
        }
        // XX prevents an expired key being recreated even on Redis versions before 6.0.9.
        let mut cmd = redis::cmd("SET");
        cmd.arg(key).arg(self.text.as_bytes()).arg("XX");
        match self.ttl {
            None => {
                cmd.arg("KEEPTTL");
            }
            Some(Expiry::Permanent) => {}
            Some(Expiry::Seconds(n)) => {
                cmd.arg("EX").arg(n);
            }
        }
        Ok(cmd)
    }
}

pub(crate) async fn commit(p: Profile, mut snapshot: Box<Snapshot>, change: Change) -> Answer {
    if p.protect || p != snapshot.target {
        return Err(RELOAD);
    }
    snapshot.error = None;
    snapshot.updated = None;
    if let Err(e) = apply(&p, &mut snapshot, change).await {
        snapshot.error = Some(e);
        if let Some(edit) = &mut snapshot.edit {
            edit.review = false;
        }
    }
    Ok(Report::Key(snapshot))
}
async fn apply(p: &Profile, snapshot: &mut Snapshot, change: Change) -> Result<(), &'static str> {
    if p.driver != "redis" || p.protect || p != &snapshot.target {
        return Err(RELOAD);
    }
    if snapshot.connection.as_ref().is_none_or(Link::closed) || snapshot.started.elapsed() >= LEASE
    {
        // Two incomplete snapshots compare equal even if the key was replaced.
        // Only a complete string can be revalidated after losing WATCH.
        if matches!(change, Change::Field) || snapshot.original().is_none() {
            return Err(RELOAD);
        }
        let link = wire::reopen(p, snapshot.temporary.clone()).await?;
        let Report::Key(mut fresh) =
            read_key(link, p, snapshot.key.clone(), snapshot.browsing).await?
        else {
            return Err(RELOAD);
        };
        let elapsed = snapshot.started.elapsed().as_secs() as i64;
        let ttl_ok = if snapshot.ttl < 0 {
            fresh.ttl == snapshot.ttl
        } else {
            fresh.ttl >= 0 && (snapshot.ttl - elapsed - fresh.ttl).abs() <= 1
        };
        if fresh.kind != snapshot.kind || !ttl_ok || snapshot.original() != fresh.original() {
            return Err(RELOAD);
        }
        fresh.edit = snapshot.edit.take();
        *snapshot = *fresh;
    }
    let mut session = Session::new(Surface::Keyspace);
    session.set_database_access(Access::Account);
    let ticket = session.activate();
    session.check(&ticket, Action::Modify).map_err(|_| RELOAD)?;
    let mut c = snapshot.connection.take().ok_or(RELOAD)?;
    let cmd = match change {
        Change::Field if snapshot.kind == "hash" => snapshot
            .hash
            .as_ref()
            .ok_or(RELOAD)?
            .change(&snapshot.key, snapshot.edit.as_ref().ok_or(RELOAD)?)?,
        Change::Expiry(expiry) if snapshot.edit.is_none() => expiry.command(&snapshot.key)?,
        Change::Replace if snapshot.kind == "string" => snapshot
            .edit
            .as_ref()
            .ok_or(RELOAD)?
            .command(&snapshot.key, snapshot.original().ok_or(RELOAD)?)?,
        _ => return Err(RELOAD),
    };
    let mut pipe = redis::pipe();
    pipe.atomic().add_command(cmd);
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        pipe.query_async::<Option<(redis::Value,)>>(&mut c.inner),
    )
    .await
    .map_err(|_| UNKNOWN)
    .and_then(|v| v.map_err(|_| UNKNOWN));
    session.close();
    if matches!(change, Change::Field) {
        let page = snapshot.hash.as_mut().ok_or(RELOAD)?;
        match result {
            Ok(Some((redis::Value::Int(1),))) => page.complete(&mut snapshot.edit),
            Ok(None | Some((redis::Value::Int(0),))) => page.note = Some(Err(RELOAD)),
            _ => {
                page.note = Some(Err(
                    "未确认写入。请核对远端内容、Redis 8.0 版本和 HSETEX 权限。",
                ))
            }
        }
        if let Some(edit) = &mut snapshot.edit {
            edit.review = false;
        }
        return Ok(());
    }
    let expiry = match (change, result?) {
        (Change::Expiry(ttl), Some((redis::Value::Int(1),))) => {
            snapshot.updated = Some("有效期已更新，重新读取后可继续编辑。");
            Some(ttl)
        }
        (Change::Replace, Some((v,)))
            if matches!(v, redis::Value::Okay)
                || matches!(&v,redis::Value::BulkString(s) if s==b"OK") =>
        {
            let draft = snapshot.edit.take().ok_or(UNKNOWN)?;
            snapshot.string = Some(string::Value::new(
                draft.text.as_bytes().to_vec(),
                EDIT_LIMIT,
            ));
            snapshot.updated = Some("键值已更新，重新读取后可继续编辑。");
            draft.ttl
        }
        (_, None | Some((redis::Value::Nil | redis::Value::Int(0),))) => return Err(RELOAD),
        _ => return Err(UNKNOWN),
    };
    if let Some(ttl) = expiry {
        snapshot.ttl = match ttl {
            Expiry::Permanent => -1,
            Expiry::Seconds(n) => i64::from(n),
        };
        snapshot.started = Instant::now();
    }
    Ok(())
}

#[cfg(test)]
pub(super) async fn respond(
    stream: &mut tokio::net::TcpStream,
    cmd: &str,
    res: &str,
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut req = Vec::new();
    for line in cmd.split(';') {
        let mut command = redis::Cmd::new();
        for arg in line.split_ascii_whitespace() {
            command.arg(arg);
        }
        req.extend(command.get_packed_command());
    }
    let mut buf = vec![0; req.len()];
    stream.read_exact(&mut buf).await?;
    assert_eq!(buf, req);
    stream.write_all(res.as_bytes()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[tokio::test]
    async fn monitored_reads_share_one_roundtrip_and_require_ack() -> TestResult {
        for ack in ["+OK", "-NOPERM denied", "+QUEUED"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let mut p = Profile::new("redis");
            p.host = "127.0.0.1".into();
            p.port = listener.local_addr()?.port();
            p.protect = false;
            p.tls = false;
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await?;
                // No reply until all three requests arrive.
                respond(
                    &mut stream,
                    "WATCH k;TYPE k;TTL k",
                    &format!("{ack}\r\n+list\r\n:42\r\n"),
                )
                .await?;
                if ack == "+OK" {
                    respond(&mut stream, "LRANGE k 0 32", "*1\r\n$5\r\nentry\r\n").await?;
                }
                Ok::<_, std::io::Error>(())
            });
            let link = wire::connect(&p, "").await?;
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                read(link, &p, "k".into()),
            )
            .await?;
            server.await??;
            if ack == "+OK" {
                let Report::Key(mut k) = result? else {
                    return Err("missing list".into());
                };
                assert_eq!((k.ttl, k.kind.as_str()), (42, "list"));
                assert!(k.connection.is_some());
                assert!(k.members.as_ref().is_some_and(|m| m.rows[0].1 == "entry"));
                k.started -= LEASE;
                assert_eq!(
                    apply(&p, &mut k, Change::Expiry(Expiry::Permanent)).await,
                    Err(RELOAD)
                );
            } else {
                assert!(result.is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn never_delete_by_zero_expiry() {
        assert!(Expiry::Seconds(0).command("key").is_err());
        assert!(Expiry::Seconds(u32::MAX).command("key").is_err());
    }

    fn change(text: &str, ttl: Option<Expiry>) -> Edit {
        Edit {
            text: zeroize::Zeroizing::new(text.into()),
            ttl,
            review: true,
        }
    }

    #[test]
    fn string_edit_requires_review_and_complete_text() {
        let mut draft = change("更新", None);
        draft.review = false;
        assert!(draft.command("key", "original").is_err());
        for value in [
            "original",
            "a\0b",
            "\x1b[2J",
            &"x".repeat(EDIT_LIMIT + 1),
            &"测".repeat(EDIT_LIMIT / 3 + 1),
        ] {
            assert!(change(value, None).command("key", "original").is_err());
        }
        assert!(change("", None).command("key", "original").is_ok());
        assert!(
            change("0", Some(Expiry::Seconds(0)))
                .command("key", "original")
                .is_err()
        );
        assert!(
            change(&"x".repeat(EDIT_LIMIT), None)
                .command("key", "original")
                .is_ok()
        );
        assert_eq!(
            preview(&("x".repeat(PREVIEW_LIMIT - 1) + "中文")).len(),
            PREVIEW_LIMIT - 1
        );
    }

    #[test]
    fn ttl_options_use_one_conditional_set() -> Result<(), &'static str> {
        for (ttl, options) in [
            (None, vec!["XX", "KEEPTTL"]),
            (Some(Expiry::Permanent), vec!["XX"]),
            (Some(Expiry::Seconds(60)), vec!["XX", "EX", "60"]),
        ] {
            let mut expected = redis::cmd("SET");
            expected.arg("a:b").arg("00014").arg(options);
            assert_eq!(
                change("00014", ttl)
                    .command("a:b", "old")?
                    .get_packed_command(),
                expected.get_packed_command()
            );
        }
        Ok(())
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    async fn check_write(
        update: Change,
        command: &'static str,
        reply: &'static str,
        conflict: bool,
    ) -> TestResult {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut p = Profile::new("redis");
        p.name = "fixture".into();
        p.host = "127.0.0.1".into();
        p.port = listener.local_addr()?.port();
        p.tls = false;
        p.protect = false;
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            for (request, response) in [
                ("*2\r\n$5\r\nWATCH\r\n$3\r\na:b\r\n", "+OK\r\n"),
                (
                    "*2\r\n$4\r\nTYPE\r\n$3\r\na:b\r\n*2\r\n$3\r\nTTL\r\n$3\r\na:b\r\n",
                    "+string\r\n:60\r\n",
                ),
                (
                    "*2\r\n$6\r\nSTRLEN\r\n$3\r\na:b\r\n*4\r\n$8\r\nGETRANGE\r\n$3\r\na:b\r\n$1\r\n0\r\n$4\r\n4096\r\n",
                    ":4\r\n$4\r\nlamp\r\n",
                ),
                (command, reply),
            ] {
                let mut buf = vec![0; request.len()];
                socket.read_exact(&mut buf).await?;
                assert_eq!(buf, request.as_bytes());
                socket.write_all(response.as_bytes()).await?;
            }
            Ok::<_, std::io::Error>(())
        });
        let Report::Key(mut found) = crate::adapter::run(&p, "", false, "a:b".into()).await? else {
            return Err("Expected a single key".into());
        };
        assert_eq!(found.original(), Some("lamp"));
        assert_eq!(found.ttl, 60);
        if matches!(update, Change::Replace) {
            found.edit = Some(change("00014", None));
        }
        let result = commit(p, found, update).await;
        server.await??;
        if conflict {
            assert!(
                matches!(result, Ok(Report::Key(k)) if k.error==Some(RELOAD) && (!matches!(update,Change::Replace)||k.edit.is_some()))
            );
        } else {
            let Report::Key(saved) = result? else {
                return Err("lost view".into());
            };
            assert!(saved.updated.is_some() && saved.edit.is_none() && saved.connection.is_none());
            if matches!(update, Change::Replace) {
                assert_eq!(saved.original(), Some("00014"));
                assert_eq!(saved.ttl, 60);
            } else {
                assert_eq!(saved.original(), Some("lamp"));
                assert_eq!(saved.ttl, 90);
            }
        }
        Ok(())
    }
    #[tokio::test]
    async fn watched_key_with_conflict_and_success() -> TestResult {
        let expire = "*1\r\n$5\r\nMULTI\r\n*3\r\n$6\r\nEXPIRE\r\n$3\r\na:b\r\n$2\r\n90\r\n*1\r\n$4\r\nEXEC\r\n";
        let change = Change::Expiry(Expiry::Seconds(90));
        check_write(change, expire, "+OK\r\n+QUEUED\r\n*-1\r\n", true).await?;
        check_write(change, expire, "+OK\r\n+QUEUED\r\n*1\r\n:1\r\n", false).await
    }
    #[tokio::test]
    async fn watched_text_preserves_deadline_and_refuses_deleted_or_changed_keys() -> TestResult {
        let set = "*1\r\n$5\r\nMULTI\r\n*5\r\n$3\r\nSET\r\n$3\r\na:b\r\n$5\r\n00014\r\n$2\r\nXX\r\n$7\r\nKEEPTTL\r\n*1\r\n$4\r\nEXEC\r\n";
        check_write(Change::Replace, set, "+OK\r\n+QUEUED\r\n*-1\r\n", true).await?;
        check_write(
            Change::Replace,
            set,
            "+OK\r\n+QUEUED\r\n*1\r\n$-1\r\n",
            true,
        )
        .await?;
        check_write(
            Change::Replace,
            set,
            "+OK\r\n+QUEUED\r\n*1\r\n+OK\r\n",
            false,
        )
        .await
    }
}
