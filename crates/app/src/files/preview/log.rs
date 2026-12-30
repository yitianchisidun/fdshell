//! Windowed, read-only SFTP logs. Ordinary text editing and write validation
//! deliberately keep their strict immutable-snapshot contract.
use super::{
    Channel, Checkout, Entry, Frame, Page, Preview, Profile, READ, Result, Runtime, Source, egui,
};
use crate::files::{Node, receive, send};
use std::time::{Duration, Instant};
use tokio::{sync::oneshot, task::JoinHandle};

mod search;
const BLOCK: u64 = 32 * 1024;
const INTERVAL: Duration = Duration::from_secs(1);
const ROTATING: &str = "日志正在轮转，等待新文件。";
const CHANGED: &str = "日志已更换或权限已变化，请刷新目录后重新打开。";

pub(crate) fn large_text(entry: &Entry) -> bool {
    entry.kind() == Node::Regular
        && entry
            .size
            .is_some_and(|size| size > super::INLINE_BYTES as u64)
        && entry.name.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "txt"
                    | "text"
                    | "csv"
                    | "tsv"
                    | "jsonl"
                    | "ndjson"
                    | "json"
                    | "xml"
                    | "sql"
                    | "md"
                    | "yaml"
                    | "yml"
            )
        })
}

pub(crate) fn default_edit(entry: &Entry, writable: bool) -> bool {
    writable && crate::files::text::eligible(entry) && !matches(entry) && !large_text(entry)
}

pub(crate) fn matches(entry: &Entry) -> bool {
    if entry.kind() != Node::Regular {
        return false;
    }
    let name = entry.name.to_ascii_lowercase();
    let (base, suffix) = name.split_once('.').unwrap_or((&name, ""));
    if matches!(
        suffix.rsplit('.').next(),
        Some("gz" | "zip" | "bz2" | "xz" | "zst" | "tgz" | "lz4" | "7z")
    ) {
        return false;
    }
    let rotated = |part: &str| part.is_empty() || part.starts_with(|c: char| c.is_ascii_digit());
    (matches!(
        base,
        "syslog" | "messages" | "kern" | "stdout" | "stderr" | "dmesg"
    ) && rotated(suffix))
        || ["log", "out", "err"].into_iter().any(|ext| {
            name.rsplit_once(&format!(".{ext}"))
                .is_some_and(|(_, rest)| {
                    rest.is_empty() || rest.strip_prefix(['.', '-', '_']).is_some_and(rotated)
                })
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Seek {
    Head,
    Before(u64),
    After(u64),
    Hit(search::Hit),
    Tail,
}

impl Seek {
    fn range(self, size: u64) -> std::ops::Range<u64> {
        match self {
            Self::Head => 0..BLOCK.min(size),
            Self::Hit(hit) => {
                let start = hit.at.saturating_sub(BLOCK / 3).min(size);
                start..start.saturating_add(BLOCK).min(size)
            }
            Self::Before(end) if end <= size => end.saturating_sub(BLOCK)..end,
            Self::After(start) if start < size => start..size.min(start.saturating_add(BLOCK)),
            _ => size.saturating_sub(BLOCK)..size,
        }
    }
}

struct Slice {
    entry: Entry,
    start: u64,
    end: u64,
    page: Page,
    anchor: Option<u64>,
    changed: bool,
    cleaned: bool,
}

fn compatible(current: &Entry, expected: &Entry) -> bool {
    current.kind() == Node::Regular
        && current.mode == expected.mode
        && current.owner.is_some()
        && current.owner == expected.owner
        && current.modified.is_some()
        && current.size.is_some()
}

// A live log can append while we read. Verify the canonical parent, regular
// file, owner, mode and range on the open handle and the path. Never join
// two handles or let a symlink replacement through on the next refresh.
async fn read(
    c: &mut Channel,
    s: &Source,
    seek: Seek,
    skip_unchanged: bool,
) -> Result<Option<Slice>> {
    let Some(raw) = window(c, s, |size| seek.range(size), skip_unchanged).await? else {
        return Ok(None);
    };
    let anchor = match seek {
        Seek::Hit(hit) if search::unchanged(&raw.entry, &s.entry) => Some(hit.anchor(&raw)?),
        Seek::Hit(_) => return Err(CHANGED),
        _ => None,
    };
    let wanted = (raw.range.end - raw.range.start) as usize;
    let (text, cleaned) = text(&raw.bytes, wanted, raw.range.start > 0);
    Ok(Some(Slice {
        changed: raw.entry.size.is_some_and(|size| size < s.size),
        entry: raw.entry,
        start: raw.range.start,
        end: raw.range.end,
        page: Page::new(text),
        anchor,
        cleaned,
    }))
}

pub(in crate::files) struct Window {
    pub entry: Entry,
    pub range: std::ops::Range<u64>,
    pub bytes: Vec<u8>,
}

// Both callers verify the exact handle and path, even for an empty tail.
pub(in crate::files) async fn window(
    c: &mut Channel,
    s: &Source,
    select: impl FnOnce(u64) -> std::ops::Range<u64>,
    skip_unchanged: bool,
) -> Result<Option<Window>> {
    c.check_parent(&s.parent).await.map_err(|_| CHANGED)?;
    let name = &s.entry.name;
    let path = s.path.as_bytes();
    let current = c.packet(7, path, &[], 16384).await.map_err(|_| READ)?;
    if send::status(&current) == Ok(2) {
        return Err(ROTATING);
    }
    if current[0] != 105 {
        return Err(CHANGED);
    }
    let listed = Frame(&current[5..]).attributes(name)?;
    if !compatible(&listed, &s.entry) {
        return Err(CHANGED);
    }
    // When following an idle file, read only metadata. Periodically fetch
    // the tail in case a same-size replacement shares the v3 mtime second.
    if skip_unchanged && listed == s.entry {
        return Ok(None);
    }
    let h = c
        .open_handle(&s.path, &[0, 0, 0, 1, 0, 0, 0, 0])
        .await
        .map_err(|_| READ)?;
    let entry = c.properties(8, &h, name).await.map_err(|_| READ)?;
    let size = entry.size.ok_or(CHANGED)?;
    if size < listed.size.ok_or(CHANGED)? {
        return Err(ROTATING);
    }
    if !compatible(&entry, &listed) {
        return Err(CHANGED);
    }
    let range = select(size);
    if range.start > range.end
        || range.end > size
        || range.end - range.start > receive::READ_WINDOW - 3
    {
        return Err(READ);
    }
    let wanted = (range.end - range.start) as usize;
    let limit = range.end.saturating_add(3).min(size);
    let bytes = if wanted == 0 {
        Vec::new()
    } else {
        receive::window(c, &h, range.start, (limit - range.start) as usize)
            .await
            .map_err(|_| READ)?
    };
    c.send_request(8, &h, &[]).await?;
    c.send_request(7, path, &[]).await?;
    c.send_request(16, s.parent.as_bytes(), &[]).await?;
    c.send_request(4, &h, &[]).await?;
    let replies = c.read_batch(4, 16384).await?;
    Channel::verify_parent_path(&replies[2], &s.parent).map_err(|_| CHANGED)?;
    if send::status(&replies[3])? != 0 {
        return Err(READ);
    }
    if send::status(&replies[1]) == Ok(2) {
        return Err(ROTATING);
    }
    for r in &replies[..2] {
        if r[0] != 105 {
            return Err(CHANGED);
        }
        let after = Frame(&r[5..]).attributes(name)?;
        if after.size.is_some_and(|n| n < size) {
            return Err(ROTATING);
        }
        if !compatible(&after, &entry) || !search::unchanged(&after, &entry) {
            return Err(CHANGED);
        }
    }
    Ok(Some(Window {
        entry,
        range,
        bytes,
    }))
}

// The same 3-byte look-ahead and CRLF ownership as normal SFTP pages.
// Display log controls inertly. Never interpret terminal or clipboard commands.
fn text(data: &[u8], wanted: usize, later: bool) -> (String, bool) {
    let start = if later {
        super::edge(data, 0).unwrap_or(0)
    } else {
        0
    };
    let end = super::edge(data, wanted).unwrap_or(wanted);
    let decoded = String::from_utf8_lossy(&data[start..end]);
    let mut cleaned = matches!(decoded, std::borrow::Cow::Owned(_));
    let mut chars = decoded.chars().peekable();
    let mut value = String::with_capacity(decoded.len());
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' if chars.peek() == Some(&'[') => {
                cleaned = true;
                chars.next();
                while chars.peek().is_some_and(|c| (' '..='?').contains(c)) {
                    chars.next();
                }
                if chars.peek().is_some_and(|c| ('@'..='~').contains(c)) {
                    chars.next();
                }
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' => value.push('\n'),
            '\t' | '\n' => value.push(c),
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                cleaned = true;
                value.push('�');
            }
            c if c.is_control() => {
                cleaned = true;
                value.push('�');
            }
            _ => value.push(c),
        }
    }
    (value, cleaned)
}

type Response = Result<(Option<Slice>, Option<Channel>)>;
struct Pending {
    rx: oneshot::Receiver<Response>,
    task: JoinHandle<()>,
    seek: Seek,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub(crate) struct Log {
    pub search: search::Search,
    pub start: u64,
    pub end: u64,
    pub following: bool,
    pub changed: bool,
    pub waiting: u8,
    pub cleaned: bool,
    pub scroll: Option<bool>,
    pub error: Option<&'static str>,
    next: Option<Instant>,
    recheck: Option<Instant>,
    pending: Option<Pending>,
    idle: Option<Channel>,
}

impl Log {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    // Dropping a stale result must also cancel any in-flight hit read.
    // Otherwise it can reopen the page finder with a different query.
    pub fn reset_search(&mut self) {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| matches!(p.seek, Seek::Hit(_)))
        {
            self.pending = None;
        }
        self.search.reset();
    }
    pub fn stop(&mut self) {
        if self.following {
            self.pending = None;
        }
        self.following = false;
        self.next = None;
        self.waiting = 0;
        self.idle = None;
    }
    pub fn due(&self, ctx: &egui::Context) -> bool {
        if !self.following || self.busy() {
            return false;
        }
        if let Some(delay) = self
            .next
            .and_then(|time| time.checked_duration_since(Instant::now()))
        {
            ctx.request_repaint_after(delay);
            return false;
        }
        true
    }
}

impl Preview {
    pub fn request_log(
        &mut self,
        rt: &Runtime,
        ctx: &egui::Context,
        p: &Profile,
        browser: &crate::files::Browser,
        seek: Seek,
    ) {
        let Some(log) = self.log.as_mut() else {
            return;
        };
        if log.busy() || self.edit {
            return;
        }
        let source = self.source.clone();
        let skip_unchanged = log.following
            && seek == Seek::Tail
            && log.end == source.size
            && log.recheck.is_some_and(|time| time > Instant::now())
            && log.error.is_none();
        let idle = log.idle.take();
        let loan = if idle.is_none() {
            browser.checkout(p, &source)
        } else {
            None
        };
        let profile = p.clone();
        let ctx = ctx.clone();
        let (tx, rx) = oneshot::channel();
        let task = rt.spawn(async move {
            let result = tokio::time::timeout(Duration::from_secs(15), async {
                let (mut c, back) = if let Some(c) = idle {
                    (c, None)
                } else {
                    Checkout::acquire(loan, profile).await.map_err(|_| READ)?
                };
                let slice = read(&mut c, &source, seek, skip_unchanged).await?;
                let spare = if let Some(back) = back {
                    let _ = back.send(c);
                    None
                } else {
                    Some(c)
                };
                Ok((slice, spare))
            })
            .await
            .unwrap_or(Err(READ));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        log.pending = Some(Pending { rx, task, seek });
    }

    pub(super) fn poll_log(&mut self) -> Option<bool> {
        let state = self.log.as_mut()?;
        let work = state.pending.as_mut()?;
        let seek = work.seek;
        let result = match work.rx.try_recv() {
            Ok(ready) => ready,
            Err(oneshot::error::TryRecvError::Closed) => Err(READ),
            Err(oneshot::error::TryRecvError::Empty) => return None,
        };
        state.pending = None;
        let (slice, spare) = match result {
            Ok(pair) => pair,
            // Some rotators remove the old name and only create its replacement
            // on the next write. Retain the last verified page during the gap.
            Err(ROTATING) if state.following && state.waiting < 3 => {
                state.waiting += 1;
                state.recheck = None;
                state.next = Some(Instant::now() + INTERVAL);
                return Some(true);
            }
            Err(reason) => {
                state.stop();
                let reason = if reason == ROTATING { CHANGED } else { reason };
                state.error = Some(reason);
                if reason == CHANGED {
                    state.search.reset();
                }
                if self.result.is_none() {
                    self.result = Some(Err(reason));
                }
                return Some(false);
            }
        };
        state.error = None;
        if state.following {
            state.idle = spare;
            state.next = Some(Instant::now() + INTERVAL);
        }
        let Some(slice) = slice else {
            return Some(true);
        };
        state.recheck = Some(Instant::now() + Duration::from_secs(12));
        self.source.size = slice.entry.size.unwrap_or_default();
        self.source.entry = slice.entry;
        state.changed = slice.changed || state.waiting > 0;
        if state.changed {
            state.search.reset();
        }
        if let Some(anchor) = slice.anchor {
            self.find.open = true;
            self.find.query = state.search.query.clone();
            self.find.anchor = anchor;
        } else {
            self.find.anchor = 0;
        }
        state.waiting = 0;
        state.cleaned = slice.cleaned;
        if !state.following
            || state.start != slice.start
            || !matches!(&self.result,Some(Ok(old)) if old.text==slice.page.text)
        {
            self.find.invalidate();
            state.scroll = Some(matches!(seek, Seek::Tail | Seek::Before(_)));
            self.result = Some(Ok(slice.page));
        }
        state.start = slice.start;
        state.end = slice.end;
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::preview::tests::sample;

    #[test]
    fn rotated_logs_are_paged_and_other_documents_remain_editable() -> Result<()> {
        let mut e = sample(3_006_477_106);
        for name in [
            "app.log",
            "backend.log.202612280000",
            "service.LOG.1",
            "trace.log-2026-09-11",
            "stdout.2",
            "catalina.out",
            "syslog",
        ] {
            e.name = name.into();
            assert!(matches(&e), "{name}");
            let v = Preview::new(Source::new("/tmp", &e)?, true);
            assert!(v.log.is_some() && !v.edit && v.draft.is_none());
        }
        for name in [
            "notes.md",
            "data.log.gz",
            "trace.log.7.ZST",
            "code.logger",
            "x.logic",
            "foo.log.svg",
        ] {
            e.name = name.into();
            assert!(!matches(&e), "{name}");
            let v = Preview::new(Source::new("/tmp", &e)?, true);
            assert!(v.log.is_none() && v.edit);
        }
        e.name = "archive.txt".into();
        assert!(!default_edit(&e, true));
        assert!(Preview::new(Source::new("/tmp", &e)?, false).log.is_some());
        assert!(Preview::new(Source::new("/tmp", &e)?, true).edit);
        e.name = "short.log".into();
        e.size = Some(99);
        assert!(Preview::new(Source::new("/tmp", &e)?, true).edit);
        assert!(Preview::new(Source::new("/tmp", &e)?, false).log.is_some());
        Ok(())
    }

    #[test]
    fn exact_byte_windows_include_split_unicode_crlf_and_bound_wrapped_lines() {
        let raw = "开始\r\n🔎a\u{4e2d}\r\n.\n";
        for pivot in 1..raw.len() {
            let part = raw.as_bytes();
            let (prefix, _) = text(&part[..(pivot + 3).min(raw.len())], pivot, false);
            let (suffix, _) = text(&part[pivot..], raw.len() - pivot, true);
            assert_eq!(prefix + &suffix, raw.replace("\r\n", "\n"), "pivot {pivot}");
        }
        let raw = b"hello\x1b[31mWARN\x1b[0m!\x07\0\xff\x1b]52;...\x07";
        let (s, filtered) = text(raw, raw.len(), false);
        assert!(filtered && s.starts_with("helloWARN!") && !s.chars().any(char::is_control));
        let page = Page::new("很".repeat(18000));
        assert!(page.wrapped);
        assert!((0..page.len()).all(|i| page.line(i).len() <= 4099));
    }

    #[test]
    fn large_offsets_use_u64_and_truncation_changes_the_target() {
        for size in [
            0,
            1,
            BLOCK,
            BLOCK + 1,
            65_640_857,
            3_006_477_106,
            1 << 42,
            u64::MAX,
        ] {
            let tail = Seek::Tail.range(size);
            assert_eq!(tail.end, size);
            assert_eq!(tail.end - tail.start, BLOCK.min(size));
            let previous = Seek::Before(tail.start).range(size);
            assert_eq!(previous.end, tail.start);
            assert_eq!(Seek::After(previous.end).range(size), tail);
            assert_eq!(Seek::Head.range(size), 0..size.min(BLOCK));
        }
        assert_eq!(Seek::Before(1 << 42).range(105), 0..105);
    }

    #[test]
    fn only_changes_to_regular_file_length_and_mtime_are_allowed() {
        let expected = sample(400);
        let mut fresh = sample(510);
        fresh.modified = Some(12);
        assert!(compatible(&fresh, &expected));
        fresh.mode = Some(0o120644);
        assert!(!compatible(&fresh, &expected));
        fresh.mode = expected.mode;
        fresh.owner = Some((12, 3));
        assert!(!compatible(&fresh, &expected));
        fresh.owner = expected.owner;
        fresh.mode = Some(0o100600);
        assert!(!compatible(&fresh, &expected));
    }
}
