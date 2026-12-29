//! Read a bounded page without asking Redis for arbitrary values.
use super::{EDIT_LIMIT, Link, READ, RELOAD, valid_text};
use std::collections::HashSet;

pub(crate) const LIMIT: usize = 50;
const BYTES: usize = 128 * 1024;
const SCAN: &str =
    "无法安全读取字段。需要 Redis 7.4 及以上版本和 HSCAN NOVALUES 权限，响应过大时也会停止。";
pub(crate) struct Row {
    pub name: String,
    pub bytes: Option<u64>,
    pub text: Option<String>,
}
#[derive(Default)]
pub(crate) struct Page {
    pub rows: Vec<Row>,
    pub partial: bool,
    pub index: usize,
    scan: Scan,
    pending: Option<super::Pending<Page>>,
    pub filter: String,
    pub json: bool,
    pub matches: crate::search::Rows,
    pub json_preview: Option<(zeroize::Zeroizing<String>, bool)>,
    pub selected: Option<usize>,
    pub editing: Option<usize>,
    pub note: Option<Result<(), &'static str>>,
}
impl Row {
    pub fn change(&self, key: &str, draft: &super::Edit) -> Result<redis::Cmd, &'static str> {
        let value = self.text.as_deref().ok_or(RELOAD)?;
        if !draft.review
            || draft.ttl.is_some()
            || !draft.valid(value)
            || draft.text.contains(['\r', '\n'])
            || value.contains(['\r', '\n'])
        {
            return Err(RELOAD);
        }
        // FXX cannot recreate a deleted or expired field. KEEPTTL also preserves field expiration.
        let mut cmd = redis::cmd("HSETEX");
        cmd.arg(key)
            .arg("FXX")
            .arg("KEEPTTL")
            .arg("FIELDS")
            .arg(1)
            .arg(&self.name)
            .arg(draft.text.as_bytes());
        Ok(cmd)
    }
}
impl Page {
    pub fn change(&self, key: &str, draft: &super::Edit) -> Result<redis::Cmd, &'static str> {
        self.editing
            .and_then(|i| self.rows.get(i))
            .ok_or(RELOAD)?
            .change(key, draft)
    }
    pub fn complete(&mut self, draft: &mut Option<super::Edit>) {
        if let Some(row) = self.editing.take().and_then(|i| self.rows.get_mut(i))
            && let Some(edit) = draft.take()
        {
            row.bytes = Some(edit.text.len() as u64);
            row.text = Some(edit.text.to_string());
            self.filter.clear();
            self.matches = Default::default();
            self.json_preview = None;
            self.note = Some(Ok(()));
        }
    }
}
#[derive(Default)]
pub(super) struct Scan {
    cursor: u64,
    waiting: std::collections::VecDeque<String>,
    recent: HashSet<String>,
}
impl Scan {
    fn more(&self) -> bool {
        self.cursor != 0 || !self.waiting.is_empty()
    }
    fn enqueue(&mut self, raw: Vec<Vec<u8>>) -> bool {
        // HSCAN can return the entire compact representation despite COUNT.
        // Keep the unsent field names, never the unrequested values.
        let mut skipped = false;
        let mut batch = HashSet::new();
        for bytes in raw {
            if bytes.len() > 1024 {
                skipped = true;
                continue;
            }
            let Ok(field) = String::from_utf8(bytes) else {
                skipped = true;
                continue;
            };
            if field.trim().is_empty() || !valid_text(&field) || field.chars().any(char::is_control)
            {
                skipped = true;
                continue;
            }
            if batch.insert(field.clone()) && !self.recent.contains(&field) {
                self.waiting.push_back(field);
            }
        }
        // Bound cross-batch deduplication independently of the total hash size.
        if self.recent.len() + batch.len() > 4096 {
            self.recent.clear();
        }
        self.recent.extend(batch);
        skipped
    }
    fn pop(&mut self) -> Vec<String> {
        self.waiting
            .drain(..LIMIT.min(self.waiting.len()))
            .collect()
    }
}

impl Page {
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
    pub fn more(&self) -> bool {
        self.scan.more()
    }
}
impl super::Snapshot {
    pub fn navigate(
        &mut self,
        p: &crate::Profile,
        first: bool,
        rt: &tokio::runtime::Runtime,
        ctx: &crate::egui::Context,
    ) {
        let Some(page) = self.hash.as_mut() else {
            return;
        };
        if self.edit.is_some()
            || page.loading()
            || !self.target.same_target(p)
            || page.note.is_some()
            || if first { page.index == 0 } else { !page.more() }
        {
            return;
        }
        let Some(remaining) = super::LEASE.checked_sub(self.started.elapsed()) else {
            return;
        };
        let Some(mut link) = self.connection.take() else {
            return;
        };
        let scan = if first {
            Scan::default()
        } else {
            std::mem::take(&mut page.scan)
        };
        let index = if first { 0 } else { page.index + 1 };
        let key = self.key.clone();
        page.pending = Some(super::read_task(rt, ctx, remaining, async move {
            link.begin_batch();
            let page = load(&mut link, &key, scan, index).await?;
            Ok((link, page))
        }));
    }
    pub fn poll_page(&mut self) -> Option<bool> {
        let page = self.hash.as_mut()?;
        let result = page.pending.as_mut()?.poll()?;
        page.pending = None;
        match result {
            Ok((link, mut next)) if self.started.elapsed() < super::LEASE => {
                next.filter = std::mem::take(&mut page.filter);
                next.json = page.json;
                *page = next;
                self.connection = Some(link);
                Some(true)
            }
            other => {
                page.note = Some(Err(other.err().unwrap_or(RELOAD)));
                Some(false)
            }
        }
    }
}
pub(super) async fn load(
    link: &mut Link,
    key: &str,
    mut scan: Scan,
    index: usize,
) -> Result<Page, &'static str> {
    let c = &mut link.inner;
    let mut skipped = false;
    if scan.waiting.is_empty() {
        let (cursor, raw): (u64, Vec<Vec<u8>>) = redis::cmd("HSCAN")
            .arg(key)
            .arg(scan.cursor)
            .arg("COUNT")
            .arg(LIMIT)
            .arg("NOVALUES")
            .query_async(c)
            .await
            .map_err(|_| SCAN)?;
        if cursor != 0 && cursor == scan.cursor {
            return Err(SCAN);
        }
        scan.cursor = cursor;
        skipped = scan.enqueue(raw);
    }
    let fields = scan.pop();
    Ok(Page {
        index,
        scan,
        rows: read_fields(link, key, fields).await?,
        partial: skipped,
        ..Default::default()
    })
}
pub(crate) async fn read_fields(
    link: &mut Link,
    key: &str,
    fields: Vec<String>,
) -> Result<Vec<Row>, &'static str> {
    if fields.is_empty() {
        return Ok(Vec::new());
    }
    if fields.len() > LIMIT || fields.iter().any(|name| !super::valid_key(name)) {
        return Err(READ);
    }
    let mut rows = Vec::with_capacity(fields.len());
    let mut pipe = redis::pipe();
    for f in &fields {
        pipe.cmd("HSTRLEN").arg(key).arg(f);
    }
    let lengths = super::logical::optional_columns(link, &mut pipe, fields.len()).await?;
    let mut remaining = BYTES - fields.iter().map(String::len).sum::<usize>();
    let mut indices = Vec::new();
    let mut fetch = redis::cmd("HMGET");
    fetch.arg(key);
    for (name, value) in fields.into_iter().zip(lengths) {
        let bytes = match value {
            redis::Value::Int(n) if n >= 0 => Some(n as u64),
            redis::Value::ServerError(_) => None,
            _ => return Err(READ),
        };
        if let Some(n) = bytes
            && n <= remaining.min(EDIT_LIMIT) as u64
        {
            remaining -= n as usize;
            indices.push(rows.len());
            fetch.arg(&name);
        }
        rows.push(Row {
            name,
            bytes,
            text: None,
        });
    }
    if !indices.is_empty() {
        let results: Vec<Option<Vec<u8>>> = match fetch.query_async(&mut link.inner).await {
            Ok(values) => values,
            Err(e) if e.code() == Some("NOPERM") => return Ok(rows),
            Err(_) => return Err(READ),
        };
        if results.len() != indices.len() {
            return Err(READ);
        }
        for (index, value) in indices.into_iter().zip(results) {
            let row = &mut rows[index];
            // A field may expire or change between HSTRLEN and HMGET.
            // A stale preview must never become an edit or a write expectation.
            if let Some(data) = value
                && Some(data.len() as u64) == row.bytes
            {
                row.text = String::from_utf8(data).ok().filter(|s| valid_text(s));
            } else {
                row.bytes = None;
            }
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::respond;
    use crate::keys::{Change, Edit, commit};
    use crate::{
        Profile,
        adapter::{Report, run},
    };
    type Test = Result<(), Box<dyn std::error::Error>>;
    #[tokio::test]
    async fn restricted_or_changed_fields_do_not_break_the_page() -> Test {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut p = Profile::new("redis");
        p.host = "127.0.0.1".into();
        p.port = listener.local_addr()?.port();
        p.tls = false;
        let peer = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await?;
            respond(
                &mut socket,
                "HSTRLEN k a;HSTRLEN k b;HSTRLEN k c;HSTRLEN k d;HSTRLEN k e",
                ":1\r\n:1\r\n-NOPERM denied\r\n:1\r\n:1\r\n",
            )
            .await?;
            respond(
                &mut socket,
                "HMGET k a b d e",
                "*4\r\n$1\r\nA\r\n$-1\r\n$2\r\ndd\r\n$1\r\nE\r\n",
            )
            .await
        });
        let mut link = crate::keys::wire::connect(&p, "").await?;
        let rows = read_fields(
            &mut link,
            "k",
            ["a", "b", "c", "d", "e"].map(String::from).into(),
        )
        .await?;
        peer.await??;
        assert_eq!(
            rows.iter()
                .map(|r| (r.name.as_str(), r.bytes, r.text.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("a", Some(1), Some("A")),
                ("b", None, None),
                ("c", None, None),
                ("d", None, None),
                ("e", Some(1), Some("E"))
            ]
        );
        Ok(())
    }
    #[test]
    fn fields_are_bounded_and_unique() {
        let mut raw = vec![
            b"a".to_vec(),
            b"a".to_vec(),
            vec![0],
            vec![255],
            vec![b'b'; 1025],
        ];
        raw.extend((1..=98).map(|i| i.to_string().into_bytes()));
        let mut scan = Scan::default();
        assert!(scan.enqueue(raw));
        let fields = scan.pop();
        assert_eq!(fields.len(), LIMIT);
        assert_eq!(fields[1], "1");
        assert!(scan.more());
        assert_eq!(scan.pop().len(), 49);
        assert!(!scan.more());
    }
    #[test]
    fn navigate_over_empty_batch_keep_filter_and_restart() -> Test {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let mut p = Profile::new("redis");
            p.name = "fixture".into();
            p.host = "127.0.0.1".into();
            p.port = listener.local_addr()?.port();
            p.tls = false;
            p.protect = true;
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await?;
                for (cmd, res) in [
                    ("TYPE key;TTL key", "+hash\r\n:90\r\n"),
                    (
                        "HSCAN key 0 COUNT 50 NOVALUES",
                        "*2\r\n$1\r\n7\r\n*1\r\n$1\r\na\r\n",
                    ),
                    ("HSTRLEN key a", ":1\r\n"),
                    ("HMGET key a", "*1\r\n$1\r\n1\r\n"),
                    ("HSCAN key 7 COUNT 50 NOVALUES", "*2\r\n$1\r\n9\r\n*0\r\n"),
                    (
                        "HSCAN key 9 COUNT 50 NOVALUES",
                        "*2\r\n$1\r\n0\r\n*2\r\n$1\r\na\r\n$1\r\nb\r\n",
                    ),
                    ("HSTRLEN key b", ":1\r\n"),
                    ("HMGET key b", "*1\r\n$1\r\n2\r\n"),
                    (
                        "HSCAN key 0 COUNT 50 NOVALUES",
                        "*2\r\n$1\r\n0\r\n*1\r\n$1\r\na\r\n",
                    ),
                    ("HSTRLEN key a", ":1\r\n"),
                    ("HMGET key a", "*1\r\n$1\r\n1\r\n"),
                ] {
                    respond(&mut stream, cmd, res).await?;
                }
                Ok::<_, std::io::Error>(())
            });
            let Report::Key(mut k) = run(&p, "", false, "key".into()).await? else {
                return Err("snapshot".into());
            };
            let ctx = crate::egui::Context::default();
            k.hash.as_mut().ok_or("hash")?.filter = "b".into();
            for (first, n, name) in [
                (false, 1, None),
                (false, 2, Some("b")),
                (true, 0, Some("a")),
            ] {
                let mut different = p.clone();
                different.port = 999;
                k.navigate(&different, first, &rt, &ctx);
                assert!(k.connection.is_some());
                k.navigate(&p, first, &rt, &ctx);
                k.navigate(&p, first, &rt, &ctx);
                assert!(k.connection.is_none());
                let ok = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                    loop {
                        if let Some(b) = k.poll_page() {
                            break b;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await?;
                assert!(ok);
                let h = k.hash.as_ref().ok_or("page")?;
                assert_eq!(h.index, n);
                assert_eq!(h.rows.first().map(|f| f.name.as_str()), name);
                assert_eq!(h.filter, "b");
            }
            server.await??;
            Ok(())
        })
    }
    async fn exchange(reply: &'static str, readonly: bool) -> Test {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut p = Profile::new("redis");
        p.name = "fixture".into();
        p.host = "127.0.0.1".into();
        p.port = listener.local_addr()?.port();
        p.tls = false;
        p.protect = readonly;
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            for (cmd, res) in [
                ("WATCH key", "+OK\r\n"),
                ("TYPE key;TTL key", "+hash\r\n:90\r\n"),
                (
                    "HSCAN key 0 COUNT 50 NOVALUES",
                    "*2\r\n$1\r\n2\r\n*4\r\n$2\r\nid\r\n$3\r\nbig\r\n$3\r\nbin\r\n$2\r\nid\r\n",
                ),
                (
                    "HSTRLEN key id;HSTRLEN key big;HSTRLEN key bin",
                    ":5\r\n:536870912\r\n:1\r\n",
                ),
                ("HMGET key id bin", "*2\r\n$5\r\n00012\r\n$1\r\n\0\r\n"),
                ("MULTI;HSETEX key FXX KEEPTTL FIELDS 1 id 00014;EXEC", reply),
            ] {
                if readonly && (cmd.starts_with("WATCH") || cmd.starts_with("MULTI")) {
                    continue;
                }
                respond(&mut stream, cmd, res).await?;
            }
            Ok::<_, std::io::Error>(())
        });
        let Report::Key(mut k) = run(&p, "", false, "key".into()).await? else {
            return Err("snapshot".into());
        };
        let h = k.hash.as_mut().ok_or("no fields")?;
        assert!(h.more() && h.rows.len() == 3);
        assert_eq!(h.rows[0].text.as_deref(), Some("00012"));
        assert!(h.rows[1].text.is_none() && h.rows[2].text.is_none());
        let mut edit = Edit {
            text: zeroize::Zeroizing::new("00014".to_owned()),
            ttl: None,
            review: false,
        };
        h.editing = Some(0);
        assert!(h.change("key", &edit).is_err());
        edit.review = true;
        h.editing = Some(1);
        assert!(h.change("key", &edit).is_err());
        h.editing = Some(0);
        h.matches.update("", None, |v| v.push(0));
        h.json_preview = Some((zeroize::Zeroizing::new("old value".to_owned()), false));
        k.edit = Some(edit);
        let result = commit(p, k, Change::Field).await;
        server.await??;
        if readonly {
            assert!(result.is_err());
            return Ok(());
        }
        let Report::Key(k) = result? else {
            return Err("lost snapshot".into());
        };
        let h = k.hash.ok_or("lost fields")?;
        assert!(k.connection.is_none());
        if reply.ends_with(":1\r\n") {
            assert_eq!(h.rows[0].text.as_deref(), Some("00014"));
            assert!(h.matches.indices().is_empty() && h.json_preview.is_none());
            assert!(k.edit.is_none() && h.note == Some(Ok(())));
        } else {
            assert!(matches!(h.note, Some(Err(_))));
            assert_eq!(k.edit.ok_or("lost draft")?.text.as_str(), "00014");
        }
        Ok(())
    }
    #[tokio::test]
    async fn hash_bounded_read_and_confirmed_update() -> Test {
        exchange("", true).await?;
        exchange("+OK\r\n+QUEUED\r\n*1\r\n:1\r\n", false).await
    }
    #[tokio::test]
    async fn hash_conflict_expired_and_denied_preserve_draft() -> Test {
        for reply in [
            "+OK\r\n+QUEUED\r\n*-1\r\n",
            "+OK\r\n+QUEUED\r\n*1\r\n:0\r\n",
            "+OK\r\n-ERR refused\r\n-EXECABORT error\r\n",
        ] {
            exchange(reply, false).await?;
        }
        Ok(())
    }
}
