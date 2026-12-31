//! Bounded cursor scans, with literal prefix lookup on request. The directory and current key exchange
//! ownership of one authenticated connection and a session-scoped sealed credential.
use super::{Answer, LEASE, Link, Profile, Report};
use crate::{Desktop, Probe, egui};
use fdshell_contracts::{Action, Surface};
use fdshell_session::Session;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

const FAILED: &str = "无法读取键目录，请检查 SCAN 权限或响应大小。";

// Built once per SCAN reply, shared between the two tree views. Leaf names
// are referenced by index so there is a single exact name for reads and copy.
#[derive(Default)]
pub(crate) struct Node {
    pub groups: BTreeMap<String, Node>,
    pub leaves: Vec<(usize, usize)>,
    pub count: usize,
}
impl Node {
    pub fn build(names: &[String]) -> Self {
        let mut root = Self::default();
        for (index, name) in names.iter().enumerate() {
            let mut parent = &mut root;
            let mut start = 0;
            for (end, _) in name.match_indices(':').take(5) {
                start = end + 1;
                parent = parent.groups.entry(name[..start].to_owned()).or_default();
                parent.count += 1;
            }
            parent.leaves.push((index, start));
        }
        root
    }
}
pub(crate) struct Page {
    pub groups: Node,
    pub analysis: super::sample::Analysis,
    pub matches: crate::search::Rows,
    pub names: Vec<String>,
    remainder: Vec<String>,
    pub hashes: BTreeSet<String>,
    pub skipped: usize,
    pub open: BTreeSet<String>,
    pub filter: String,
    pub prefix: String,
    pub cursor: u64,
    pub target: Profile,
    pub dbs: crate::keys::logical::Databases,
    pub info: Vec<crate::keys::logical::Info>,
    pub overview: bool,
    pub expanded: bool,
    pub db_start: u32,
    pub(crate) temporary: Option<super::wire::Temporary>,
    link: Option<Link>,
    since: Instant,
    watched: bool,
    returned_by: Option<u64>,
}
#[derive(Clone)]
pub(crate) enum Request {
    Start,
    Databases,
    Db(u32),
    First,
    Prefix(String),
    Next,
    Open(String),
    Members(String, super::members::Position),
}
pub(crate) fn decode(
    cursor: u64,
    value: redis::Value,
) -> Result<(u64, Vec<String>, usize), &'static str> {
    let redis::Value::Array(pair) = value else {
        return Err(FAILED);
    };
    let [redis::Value::BulkString(token), redis::Value::Array(items)] = pair.as_slice() else {
        return Err(FAILED);
    };
    if token.is_empty()
        || token.len() > 20
        || !token.iter().all(u8::is_ascii_digit)
        || items.len() > 4096
    {
        return Err(FAILED);
    }
    let next = std::str::from_utf8(token)
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or(FAILED)?;
    if next != 0 && next == cursor {
        return Err(FAILED);
    }
    let mut skipped = 0;
    let mut names = BTreeSet::new();
    for item in items {
        let redis::Value::BulkString(bytes) = item else {
            return Err(FAILED);
        };
        if let Ok(text) = std::str::from_utf8(bytes)
            && super::valid_key(text)
        {
            names.insert(text.to_owned());
        } else {
            skipped += 1;
        }
    }
    Ok((next, names.into_iter().collect(), skipped))
}
pub(crate) fn prefix_glob(text: &str) -> String {
    let mut result = String::with_capacity(text.len() + 1);
    for ch in text.chars() {
        if matches!(ch, '*' | '?' | '[' | ']' | '\\') {
            result.push('\\');
        }
        result.push(ch);
    }
    result.push('*');
    result
}
async fn scan(mut link: Link, target: Profile, mut cursor: u64, prefix: String) -> Answer {
    let filter = (!prefix.is_empty()).then(|| prefix_glob(&prefix));
    let now = Instant::now();
    let mut skipped = 0;
    // MATCH may return an empty batch with a live cursor. Never scan the
    // entire keyspace in one action, even for a nonexistent prefix.
    let mut attempts = 0;
    let names = loop {
        let mut query = redis::cmd("SCAN");
        query.arg(cursor);
        if let Some(pattern) = &filter {
            query.arg("MATCH").arg(pattern);
        }
        let raw = query
            .arg("COUNT")
            .arg(50)
            .query_async::<redis::Value>(&mut link.inner)
            .await
            .map_err(|e| super::wire::read_error(&e, FAILED))?;
        let (next, names, ignored) = decode(cursor, raw)?;
        cursor = next;
        skipped += ignored;
        attempts += 1;
        if filter.is_none()
            || cursor == 0
            || !names.is_empty()
            || attempts >= 8
            || now.elapsed() >= Duration::from_millis(80)
        {
            break names;
        }
        link.begin_batch();
    };
    Ok(Report::Directory(Box::new(make_page(
        link, target, cursor, prefix, names, skipped,
    ))))
}
fn make_page(
    link: Link,
    target: Profile,
    cursor: u64,
    prefix: String,
    mut names: Vec<String>,
    skipped: usize,
) -> Page {
    let remainder = split_page(&mut names);
    Page {
        remainder,
        groups: Node::build(&names),
        analysis: Default::default(),
        dbs: Default::default(),
        info: vec![],
        overview: false,
        expanded: true,
        db_start: 0,
        matches: Default::default(),
        names,
        hashes: Default::default(),
        cursor,
        skipped,
        open: Default::default(),
        filter: prefix.clone(),
        prefix,
        target,
        temporary: link.temporary.clone(),
        link: Some(link),
        since: Instant::now(),
        watched: false,
        returned_by: None,
    }
}
// SCAN COUNT is a hint. Bound metadata work, not the number of keys returned.
fn split_page(names: &mut Vec<String>) -> Vec<String> {
    names.split_off(names.len().min(200))
}
async fn browse(
    mut link: Link,
    p: Profile,
    request: Request,
    cursor: u64,
    prefix: String,
    dbs: crate::keys::logical::Databases,
    remainder: Vec<String>,
) -> Answer {
    let db = p.db_index();
    match request {
        Request::Members(name, pos) => super::read_at(link, &p, name, true, pos).await,
        Request::Open(name) => super::read_key(link, &p, name, true).await,
        Request::Start | Request::Databases => {
            let dbs = crate::keys::logical::discover(&mut link, db).await?;
            let mut page = make_page(link, p, 0, String::new(), vec![], 0);
            page.dbs = dbs;
            page.overview = true;
            page.expanded = false;
            Ok(Report::Directory(Box::new(page)))
        }
        _ => {
            let mut page = if remainder.is_empty() {
                let Report::Directory(page) = scan(link, p, cursor, prefix).await? else {
                    return Err(FAILED);
                };
                page
            } else {
                Box::new(make_page(link, p, cursor, prefix, remainder, 0))
            };
            page.dbs = dbs;
            page.db_start = db / 32 * 32;
            if let Some(link) = &mut page.link {
                page.info = crate::keys::logical::metadata(link, &page.names).await?;
                page.hashes = page
                    .names
                    .iter()
                    .zip(&page.info)
                    .filter(|(_, i)| i.kind == "hash")
                    .map(|(k, _)| k.clone())
                    .collect();
            }
            Ok(Report::Directory(page))
        }
    }
}
impl Page {
    pub fn more(&self) -> bool {
        self.cursor != 0 || !self.remainder.is_empty()
    }
    #[cfg(test)]
    pub(crate) async fn live_fixture() -> Result<Box<Self>, Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut p = Profile::new("redis");
        p.host = "127.0.0.1".into();
        p.id = 81;
        p.port = listener.local_addr()?.port();
        p.tls = false;
        let peer = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            crate::keys::respond(&mut stream, "SCAN 0 COUNT 50", "*2\r\n$1\r\n0\r\n*0\r\n").await
        });
        let link = resume(&p, None, None, true, true).await?;
        let Report::Directory(page) = scan(link, p, 0, String::new()).await? else {
            return Err("missing directory".into());
        };
        peer.await??;
        Ok(page)
    }
    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        let names = (0..200)
            .map(|n| format!("users:item:{n}"))
            .collect::<Vec<_>>();
        let target = Profile::new("redis");
        Page {
            remainder: Vec::new(),
            groups: Node::build(&names),
            analysis: Default::default(),
            dbs: Default::default(),
            info: vec![],
            overview: false,
            expanded: true,
            db_start: 0,
            names,
            target,
            filter: String::new(),
            prefix: String::new(),
            cursor: 15,
            temporary: None,
            link: None,
            since: Instant::now(),
            watched: false,
            returned_by: None,
            skipped: 0,
            matches: Default::default(),
            hashes: Default::default(),
            open: Default::default(),
        }
    }
    pub(super) fn restore(&mut self, slot: u64, k: &mut super::Snapshot) {
        if self.returned_by == Some(slot) && self.target.same_target(&k.target) && self.active() {
            k.connection = self.link.take();
            self.returned_by = None;
        }
    }
    pub(super) fn park(&mut self, slot: u64, k: &mut super::Snapshot) {
        if k.browsing
            && k.connection.is_some()
            && k.edit.is_none()
            && self.target.same_target(&k.target)
        {
            self.back(k);
            self.returned_by = Some(slot);
        }
    }
    fn back(&mut self, k: &mut super::Snapshot) {
        self.link = k.connection.take();
        self.since = k.started;
        self.watched = !self.target.protect;
    }
    pub fn active(&self) -> bool {
        self.link.is_some() && self.since.elapsed() < LEASE
    }
    pub fn expire(&mut self, ctx: &egui::Context) {
        if self.link.is_some() {
            if let Some(t) = LEASE.checked_sub(self.since.elapsed()) {
                ctx.request_repaint_after(t);
            } else {
                self.link = None;
            }
        }
    }
}
// Reuse the socket for rapid browsing. A new socket never inherits WATCH state.
async fn resume(
    p: &Profile,
    reuse: Option<Link>,
    temporary: Option<super::wire::Temporary>,
    unwatch: bool,
    probe: bool,
) -> Result<Link, &'static str> {
    if let Some(mut link) = reuse {
        link.begin_batch();
        if !unwatch && !probe {
            return Ok(link);
        }
        let check = async {
            if unwatch {
                let reply = redis::cmd("UNWATCH")
                    .query_async::<redis::Value>(&mut link.inner)
                    .await
                    .map_err(|e| super::wire::probe_error(&e))?;
                if reply != redis::Value::Okay {
                    return Err("Redis 响应异常。");
                }
                Ok(())
            } else {
                link.probe().await
            }
        };
        match tokio::time::timeout(Duration::from_secs(2), check).await {
            Ok(Ok(())) => return Ok(link),
            Ok(Err(e)) if e != super::wire::DISCONNECTED => return Err(e),
            _ => {}
        }
    }
    super::wire::reopen(p, temporary).await
}
impl Desktop {
    pub(crate) fn browse_keys(&mut self, ctx: &egui::Context, mut p: Profile, request: Request) {
        if self.probe.is_some()
            || self.committing
            || self.selected != Some(p.id)
            || p.driver != "redis"
            || !p.valid()
            || self.expiry_dialog.is_some()
        {
            return;
        }
        let mut session = Session::new(Surface::Keyspace);
        let ticket = session.activate();
        if session.check(&ticket, Action::Browse).is_err() {
            return;
        }
        let mut dbs = crate::keys::logical::Databases::default();
        if let Some(tree) = &self.directory {
            if !self
                .book
                .profiles
                .iter()
                .any(|base| tree.target.redis_scope(base) && p.redis_scope(base))
            {
                return;
            }
            dbs = tree.dbs.clone();
            if let Request::Db(db) = request {
                if db >= dbs.total {
                    return;
                }
                if p.db_index() != db {
                    p.database = db.to_string()
                }
            } else if !matches!(&request,Request::Open(name)|Request::Members(name,_) if matches!(&self.report,Some(Report::Key(k)) if k.key==*name && k.target==p))
            {
                p.database.clone_from(&tree.target.database);
            }
        }
        let mut remainder = Vec::new();
        let mut cursor = 0;
        let mut prefix = String::new();
        let mut unwatch = false;
        let mut probe = false;
        let mut secret = zeroize::Zeroizing::default();
        let mut reuse = None;
        let mut temporary = None;
        if let Request::Open(name) = &request
            && let Some(n) = self.key_tabs.find(p.id, p.db_index(), name)
        {
            self.focus_key(p.id, n);
            return;
        }
        if matches!(request, Request::Start) {
            if self.directory.is_some() {
                return;
            }
            secret = if self.secret.is_empty() {
                match p.password() {
                    Ok(v) => v,
                    Err(e) => {
                        self.notice = e.into();
                        return;
                    }
                }
            } else {
                std::mem::take(&mut self.secret)
            };
        } else {
            if let Some((id, n)) = self.held_key(p.id) {
                self.focus_key(id, n);
                self.notice = "请先完成当前键的编辑或读取。".into();
                return;
            }
            let Some(tree) = self.directory.as_mut() else {
                return;
            };

            match &request {
                Request::Open(name) | Request::Members(name, _)
                    if !tree.names.contains(name)
                        && !matches!(&self.report,Some(Report::Key(k)) if k.browsing && k.key==*name && k.target==p) =>
                {
                    return;
                }
                Request::Next if !tree.more() => return,
                Request::Next => {
                    cursor = tree.cursor;
                    remainder.clone_from(&tree.remainder);
                    prefix.clone_from(&tree.prefix);
                }
                Request::Prefix(s) if s.is_empty() || super::valid_key(s) => prefix.clone_from(s),
                Request::Prefix(_) => return,
                Request::First => prefix.clone_from(&tree.prefix),
                _ => {}
            }
            if let Some(Report::Key(k)) = &self.report
                && (k.edit.is_some() || k.loading())
            {
                self.notice = "请先完成当前键的编辑或读取。".into();
                return;
            }
            // Lend the transport to the pending read, keeping the painted tab until success.
            if let Some((_, slot)) = self.key_tabs.active
                && let Some(Report::Key(k)) = &mut self.report
            {
                tree.park(slot, k);
            }
            temporary = tree.temporary.clone();
            if tree.active() && tree.target.same_target(&p) {
                probe = tree.since.elapsed() > Duration::from_secs(3);
                reuse = tree.link.take().filter(|l| !l.closed());
                unwatch = tree.watched;
            }
            tree.returned_by = None;
            tree.watched = false;
            if reuse.is_none() {
                tree.link = None;
            }
        }
        self.shell.operation = "读取键目录";
        if matches!(request, Request::Open(_) | Request::Members(..)) {
            self.shell.operation = "读取键";
        }
        if !matches!(self.report, Some(Report::Key(_))) {
            self.report = None;
        }
        self.notice.clear();
        let (tx, reply) = tokio::sync::oneshot::channel();
        let ctx = ctx.clone();
        let handle = self.runtime.spawn(async move {
            let id = p.id;
            let opening = matches!(request, Request::Start);
            let started = std::time::Instant::now();
            let result = tokio::time::timeout(Duration::from_secs(10), async {
                let link = if matches!(request, Request::Start) {
                    super::wire::desktop(&p, &secret).await?
                } else {
                    resume(&p, reuse, temporary, unwatch, probe).await?
                };
                drop(secret);
                browse(link, p, request, cursor, prefix, dbs, remainder).await
            })
            .await
            .unwrap_or(Err("操作超时，请检查网络和服务器状态。"));
            session.close();
            let timing = opening.then(|| (id, started.elapsed().as_millis()));
            let _ = tx.send((result, timing));
            ctx.request_repaint();
        });
        self.probe = Some(Probe { handle, reply });
    }
}
#[cfg(test)]
mod reconnect;
#[cfg(test)]
mod tests {
    use super::*;
    use redis::Value::{Array, BulkString};
    #[test]
    fn redis_prefix_treats_globs_as_literal_names() {
        assert_eq!(prefix_glob(r"users:[*]?\a"), r"users:\[\*\]\?\\a*");
    }
    #[tokio::test]
    #[ignore = "isolated 500k keys, 128 MiB string and 100k fields fixture"]
    async fn redis_large_loopback() -> Result<(), Box<dyn std::error::Error>> {
        let mut p = Profile::new("redis");
        p.host = "127.0.0.1".into();
        p.port = std::env::var("LOOP_PORT")?.parse()?;
        p.tls = false;
        p.protect = true;
        let pass = zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?);
        let mut link = crate::keys::wire::connect(&p, &pass).await?;
        let dbs = crate::keys::logical::discover(&mut link, 0).await?;
        assert!(dbs.known && dbs.total >= 1);
        let mut restricted = crate::keys::logical::Databases::default();
        super::super::logical::discover_selectable(&mut link, 0, &mut restricted).await?;
        assert_eq!(restricted.total, dbs.total);
        assert_eq!(restricted.count(0), "500002");
        assert_eq!(restricted.count(1), "0");
        assert_eq!(restricted.count(dbs.total), "");
        // Emulate a hosted read-only profile with neither CONFIG nor INFO.
        if let Ok(user) = std::env::var("LOOP_LIMITED_USER") {
            let mut limited = p.clone();
            limited.user = user;
            limited.database = "1".into();
            let mut reader = crate::keys::wire::connect(&limited, &pass).await?;
            let visible = crate::keys::logical::discover(&mut reader, 1).await?;
            assert_eq!(visible.total, dbs.total);
            assert_eq!(visible.count(0), "500002");
            assert_eq!(
                redis::cmd("DBSIZE")
                    .query_async::<u64>(&mut reader.inner)
                    .await?,
                0
            );
        }
        let details =
            crate::keys::logical::metadata(&mut link, &["big".into(), "fields".into()]).await?;
        assert_eq!(details[0].length, Some(128 * 1024 * 1024));
        assert_eq!(details[1].length, Some(100001));
        let mut other = p.clone();
        other.database = "1".into();
        let mut second = super::super::wire::connect(&other, &pass).await?;
        redis::cmd("SET")
            .arg("users:item:1")
            .arg("other-db")
            .query_async::<()>(&mut second.inner)
            .await?;
        for (kind, cmd) in [
            ("list", "RPUSH"),
            ("zset", "ZADD"),
            ("set", "SADD"),
            ("stream", "XADD"),
        ] {
            for i in 0..35 {
                let mut query = redis::cmd(cmd);
                query.arg(kind);
                if kind == "zset" {
                    query.arg(i);
                }
                if kind == "stream" {
                    query.arg("*").arg("value");
                }
                query.arg(i).query_async::<()>(&mut second.inner).await?;
            }
            let mut pos = Default::default();
            let mut count = 0;
            loop {
                let m = crate::keys::members::read(&mut second, kind, kind, pos)
                    .await?
                    .ok_or("members")?;
                assert!(m.rows.len() <= 32);
                assert_eq!(m.offset, count);
                count += m.rows.len();
                if let Some(next) = m.next {
                    pos = next
                } else {
                    break;
                }
            }
            assert_eq!(count, 35);
            redis::cmd("DEL")
                .arg(kind)
                .query_async::<()>(&mut second.inner)
                .await?;
        }
        let Report::Directory(mut dir) = browse(
            second,
            other.clone(),
            Request::Db(1),
            0,
            String::new(),
            dbs.clone(),
            vec![],
        )
        .await?
        else {
            return Err("missing db".into());
        };
        assert_eq!(dir.names, ["users:item:1"]);
        assert_eq!(dir.info[0].length, Some(8));
        assert_eq!(dir.info[0].ttl, Some(-1));
        let Report::Key(found) = super::super::read_key(
            dir.link.take().ok_or("link")?,
            &other,
            dir.names[0].clone(),
            true,
        )
        .await?
        else {
            return Err("key".into());
        };
        assert_eq!(found.original(), Some("other-db"));
        assert_eq!(
            redis::cmd("GET")
                .arg("users:item:1")
                .query_async::<String>(&mut link.inner)
                .await?,
            "test"
        );
        {
            let mut samples = vec![];
            let mut cursor = 0;
            for _ in 0..51 {
                let start = Instant::now();
                let Report::Directory(mut page) = browse(
                    link,
                    p.clone(),
                    Request::Next,
                    cursor,
                    String::new(),
                    dbs.clone(),
                    vec![],
                )
                .await?
                else {
                    return Err("page".into());
                };
                assert_eq!(page.info.len(), page.names.len());
                cursor = page.cursor;
                link = page.link.take().ok_or("link")?;
                samples.push(start.elapsed().as_micros());
            }
            samples.sort_unstable();
            eprintln!(
                "REDIS page incl metadata p50={} p95={} us",
                samples[25], samples[48]
            );
        }
        for mode in ["prefix", "big", "fields", "writable"] {
            p.protect = mode != "writable";
            let mut samples = Vec::new();
            let mut cursor = 0;
            for _ in 0..51 {
                link.begin_batch();
                let start = Instant::now();
                if mode == "prefix" {
                    let Report::Directory(mut page) =
                        scan(link, p.clone(), cursor, "users:item:".into()).await?
                    else {
                        return Err("scan".into());
                    };
                    assert!(
                        !page.names.is_empty()
                            && page.names.len() <= 200
                            && page.names.iter().all(|s| s.starts_with("users:item:"))
                    );
                    cursor = page.cursor;
                    link = page.link.take().ok_or("connection")?;
                } else {
                    let Report::Key(mut key) = crate::keys::read_key(
                        link,
                        &p,
                        if mode == "writable" { "big" } else { mode }.into(),
                        true,
                    )
                    .await?
                    else {
                        return Err("read".into());
                    };
                    if mode != "fields" {
                        let s = key.string.as_ref().ok_or("string")?;
                        assert!(s.full.is_none() && s.part.more && s.part.end == 4096);
                    } else {
                        let h = key.hash.as_ref().ok_or("hash")?;
                        assert!(h.more() && !h.rows.is_empty() && h.rows.len() <= 50);
                    }
                    link = key.connection.take().ok_or("link")?;
                }
                samples.push(start.elapsed().as_micros());
            }
            samples.remove(0);
            samples.sort_unstable();
            eprintln!("REDIS {mode} p50={} p95={} us", samples[24], samples[47]);
        }
        Ok(())
    }

    fn page(token: &str, names: &[&[u8]]) -> redis::Value {
        Array(vec![
            BulkString(token.as_bytes().into()),
            Array(names.iter().map(|s| BulkString(s.to_vec())).collect()),
        ])
    }
    #[test]
    fn empty_batch_is_not_end_and_large_cursors_are_exact() {
        assert_eq!(
            decode(0, page("18446744073709551615", &[])),
            Ok((u64::MAX, vec![], 0))
        );
        assert_eq!(
            decode(
                5,
                page("0", &[b" a:b ", b" a:b ", b"\xff", b"x\n", b"", b"x::"])
            ),
            Ok((0, vec![" a:b ".into(), "x::".into()], 3))
        );
    }
    #[test]
    fn reject_unbounded_or_invalid_scan_pages() -> std::result::Result<(), &'static str> {
        for token in ["", "-1", "+2", "2", "18446744073709551616"] {
            assert!(decode(2, page(token, &[])).is_err());
        }
        let raw: Vec<_> = (0..401).map(|i| format!("key:{i:03}")).collect();
        let (_, mut names, _) = decode(
            0,
            page("0", &raw.iter().map(String::as_bytes).collect::<Vec<_>>()),
        )?;
        let mut tail = split_page(&mut names);
        let last = split_page(&mut tail);
        assert_eq!((names.len(), tail.len(), last.len()), (200, 200, 1));
        assert_eq!([names, tail, last].concat(), raw);
        assert_eq!(decode(0, page("0", &[&[b'a'; 1025]])), Ok((0, vec![], 1)));
        assert!(decode(0, Array(vec![])).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn expired_cursor_resumes_on_new_connection() -> Result<(), Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut p = Profile::new("redis");
        p.host = "127.0.0.1".into();
        p.port = listener.local_addr()?.port();
        p.tls = false;
        let fixture = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            crate::keys::respond(
                &mut socket,
                "SCAN 7 COUNT 50",
                "*2\r\n$1\r\n0\r\n*1\r\n$3\r\nx:y\r\n",
            )
            .await?;
            Ok::<_, std::io::Error>(())
        });
        let link = resume(&p, None, None, true, true).await?;
        let Report::Directory(page) = scan(link, p, 7, String::new()).await? else {
            return Err("directory".into());
        };
        assert_eq!(page.names, ["x:y"]);
        fixture.await??;
        Ok(())
    }
    #[tokio::test]
    async fn one_scan_per_batch_and_exact_read_share_a_connection()
    -> Result<(), Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut p = Profile::new("redis");
        p.host = "127.0.0.1".into();
        p.port = listener.local_addr()?.port();
        p.tls = false;
        p.protect = true;
        let fixture = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            for (cmd, reply) in [
                ("SCAN 0 COUNT 50", "*2\r\n$1\r\n7\r\n*0\r\n"),
                (
                    "SCAN 7 COUNT 50",
                    "*2\r\n$1\r\n0\r\n*2\r\n$3\r\nx:y\r\n$3\r\nx:y\r\n",
                ),
                ("TYPE x:y;TTL x:y", "+string\r\n:-1\r\n"),
                ("GETRANGE x:y 0 4096", "$1\r\nv\r\n"),
            ] {
                crate::keys::respond(&mut socket, cmd, reply).await?;
            }
            Ok::<_, std::io::Error>(())
        });
        tokio::time::timeout(Duration::from_secs(4), async {
            let link = crate::keys::wire::connect(&p, "").await?;
            let Report::Directory(mut first) = scan(link, p.clone(), 0, String::new()).await?
            else {
                return Err("first".into());
            };
            assert!(first.names.is_empty());
            let Report::Directory(mut last) = scan(
                first.link.take().ok_or("lost")?,
                p.clone(),
                first.cursor,
                String::new(),
            )
            .await?
            else {
                return Err("last".into());
            };
            assert_eq!(last.cursor, 0);
            assert_eq!(last.names, ["x:y"]);
            let Report::Key(mut key) = crate::keys::read_key(
                last.link.take().ok_or("lost")?,
                &p,
                last.names[0].clone(),
                true,
            )
            .await?
            else {
                return Err("read".into());
            };
            assert_eq!(key.original(), Some("v"));
            last.park(11, &mut key);
            assert!(last.active() && !last.watched);
            assert!(key.connection.is_none());
            last.restore(12, &mut key);
            assert!(key.connection.is_none());
            last.restore(11, &mut key);
            assert!(key.connection.is_some());
            last.park(11, &mut key);
            last.since -= LEASE;
            last.restore(11, &mut key);
            assert!(key.connection.is_none());
            fixture.await??;
            Ok::<_, Box<dyn std::error::Error>>(())
        })
        .await?
    }
}
