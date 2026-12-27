//! Bounded working set for large UTF-8 files. A new random key belongs to one
//! private, delete-on-close cache. Disk offsets authenticate block identity.
use super::{
    Channel, Result,
    delta::Delta,
    document::Lines,
    preview::{Page, Source},
};
use crate::{egui, storage::Key};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

const CACHE: &str = "文件缓存不可用，请检查可用磁盘空间。";
const BLOCK: usize = 128 * 1024;
type Text = Zeroizing<String>;

struct Store {
    file: Mutex<File>,
    key: Key,
}
impl Store {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "fdshell-{:016x}{:016x}.tmp",
            getrandom::u64().map_err(|_| CACHE)?,
            getrandom::u64().map_err(|_| CACHE)?
        ));
        let mut options = OpenOptions::new();
        options.create_new(true).read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0).custom_flags(0x0400_0000);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|_| CACHE)?;
        #[cfg(not(windows))]
        std::fs::remove_file(path).map_err(|_| CACHE)?;
        Ok(Self {
            file: Mutex::new(file),
            key: Key::temporary()?,
        })
    }
}
#[derive(Clone)]
struct Block {
    at: u64,
    stored: usize,
    bytes: usize,
    rows: usize,
    breaks: usize,
    edited: Option<Arc<Text>>,
}
#[derive(Clone)]
pub struct Archive {
    store: Arc<Store>,
    blocks: Arc<Vec<Block>>,
    pub baseline: [u8; 32],
    pub(super) delta: Delta,
    pub crlf: bool,
    pub editable: bool,
}
fn wire_len(s: &str, crlf: bool) -> u64 {
    s.len() as u64
        + if crlf {
            s.bytes().filter(|&b| b == b'\n').count() as u64
        } else {
            0
        }
}
impl Archive {
    pub(super) fn from_buffer(text: &str, baseline: &[u8], crlf: bool) -> Result<Self> {
        let mut writer = Writer::new()?;
        let mut pending = text;
        while !pending.is_empty() {
            let mut end = BLOCK.min(pending.len());
            while !pending.is_char_boundary(end) {
                end -= 1;
            }
            writer.append(&pending[..end])?;
            pending = &pending[end..];
        }
        writer.finish(Sha256::digest(baseline).into(), crlf, true)
    }
    pub fn len(&self) -> usize {
        self.blocks.len()
    }
    pub fn read(&self, i: usize) -> Result<Text> {
        let b = self.blocks.get(i).ok_or(CACHE)?;
        if let Some(text) = &b.edited {
            return Ok((**text).clone());
        }
        let mut blob = vec![0; b.stored];
        {
            let mut file = self.store.file.lock().map_err(|_| CACHE)?;
            file.seek(SeekFrom::Start(b.at)).map_err(|_| CACHE)?;
            file.read_exact(&mut blob).map_err(|_| CACHE)?;
        }
        let mut bytes = self
            .store
            .key
            .open(&blob, &b.at.to_le_bytes())
            .map_err(|_| CACHE)?;
        Ok(Zeroizing::new(
            String::from_utf8(std::mem::take(&mut *bytes)).map_err(|_| CACHE)?,
        ))
    }
    pub fn offsets(&self) -> Vec<(u64, usize)> {
        let mut out = Vec::with_capacity(self.len() + 1);
        let mut pos = (0u64, 0usize);
        out.push(pos);
        for b in self.blocks.iter() {
            pos.0 += b.bytes as u64;
            pos.1 += b.rows;
            out.push(pos);
        }
        out
    }
    pub fn update(&mut self, i: usize, value: &str, rows: usize) {
        let b = &mut Arc::make_mut(&mut self.blocks)[i];
        b.edited = Some(Arc::new(Zeroizing::new(value.to_owned())));
        b.bytes = value.len();
        b.breaks = value.bytes().filter(|&b| b == b'\n').count();
        b.rows = rows;
    }
    // Work on a new cache and publish only when the entire transformation
    // succeeded. A hit may straddle two storage blocks.
    pub fn replace(
        &self,
        needle: &str,
        value: &str,
        only: Option<u64>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self> {
        if needle.is_empty() || !self.editable {
            return Err(CACHE);
        }
        let mut out = Writer::new()?;
        let mut carry = Zeroizing::new(String::new());
        let mut base = 0;
        let mut delta = self.delta.clone();
        let mut target = 0;
        let removed = wire_len(needle, self.crlf);
        let added = wire_len(value, self.crlf);
        for i in 0..self.len() {
            if cancelled() {
                return Err(CACHE);
            }
            carry.push_str(&self.read(i)?);
            let mut last = 0;
            for (at, _) in carry.match_indices(needle) {
                if cancelled() {
                    return Err(CACHE);
                }
                target += wire_len(&carry[last..at], self.crlf);
                if only.is_none_or(|n| n == base + at as u64) {
                    delta.edit(target, removed, added);
                    target += added;
                } else {
                    target += removed;
                }
                out.append(&carry[last..at])?;
                out.append(if only.is_none_or(|n| n == base + at as u64) {
                    value
                } else {
                    needle
                })?;
                last = at + needle.len();
            }
            let mut cut = last.max(carry.len().saturating_sub(needle.len() - 1));
            while !carry.is_char_boundary(cut) {
                cut += 1;
            }
            target += wire_len(&carry[last..cut], self.crlf);
            out.append(&carry[last..cut])?;
            carry.drain(..cut);
            base += cut as u64;
        }
        out.append(&carry)?;
        let mut next = out.finish(self.baseline, self.crlf, true)?;
        next.delta = delta;
        Ok(next)
    }
}
struct Writer {
    store: Arc<Store>,
    blocks: Vec<Block>,
    pending: Text,
    at: u64,
}
impl Writer {
    fn new() -> Result<Self> {
        Ok(Self {
            store: Arc::new(Store::new()?),
            blocks: Vec::new(),
            pending: Zeroizing::new(String::new()),
            at: 0,
        })
    }
    fn append(&mut self, text: &str) -> Result<()> {
        self.pending.push_str(text);
        while self.pending.len() >= BLOCK {
            let mut end = BLOCK;
            while !self.pending.is_char_boundary(end) {
                end -= 1;
            }
            if let Some(at) = self.pending[..end].rfind('\n').filter(|i| *i >= BLOCK / 2) {
                end = at + 1;
            }
            self.flush(end)?;
        }
        Ok(())
    }
    fn flush(&mut self, end: usize) -> Result<()> {
        let text = &self.pending[..end];
        let data = self
            .store
            .key
            .seal(text.as_bytes(), &self.at.to_le_bytes())?;
        {
            // Preview reads and appends share a file cursor.
            let mut file = self.store.file.lock().map_err(|_| CACHE)?;
            file.seek(SeekFrom::Start(self.at)).map_err(|_| CACHE)?;
            file.write_all(&data).map_err(|_| CACHE)?;
        }
        self.blocks.push(Block {
            at: self.at,
            stored: data.len(),
            bytes: end,
            breaks: text.bytes().filter(|&b| b == b'\n').count(),
            rows: Lines::new(text).len() - usize::from(text.ends_with('\n')),
            edited: None,
        });
        self.at += data.len() as u64;
        self.pending.drain(..end);
        Ok(())
    }
    fn finish(mut self, baseline: [u8; 32], crlf: bool, editable: bool) -> Result<Archive> {
        if !self.pending.is_empty() || self.blocks.is_empty() {
            self.flush(self.pending.len())?;
        }
        Ok(Archive {
            store: self.store,
            blocks: Arc::new(self.blocks),
            baseline,
            delta: Delta::default(),
            crlf,
            editable,
        })
    }
}

impl Source {
    pub(super) async fn archive(
        &self,
        c: &mut Channel,
        first: (oneshot::Sender<Page>, egui::Context),
        edit: bool,
    ) -> Result<Page> {
        use super::preview::UNSUPPORTED;
        let h = self
            .verified_handle(c, super::preview::Access::View)
            .await?;
        let mut writer = Writer::new()?;
        let mut hash = Sha256::new();
        let mut pos = 0;
        let mut carry = Vec::new();
        let ctx = first.1.clone();
        let mut early = Some(first);
        let (updates, rx) = tokio::sync::mpsc::channel(2);
        let mut progress = Some(rx);
        let mut published = 0;
        let mut paint = std::time::Instant::now();
        let (mut lf, mut crlf) = (false, false);
        let mut reads = super::receive::ReadAhead::new(&h, 0, self.size, 256 * 1024)?;
        while pos < self.size {
            let chunk = reads.next(c).await?;
            hash.update(&chunk);
            pos += chunk.len() as u64;
            carry.extend(chunk);
            let mut end = match std::str::from_utf8(&carry) {
                Ok(_) => carry.len(),
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                _ => return Err(UNSUPPORTED),
            };
            if carry[..end].ends_with(b"\r") {
                end -= 1;
            }
            let raw = std::str::from_utf8(&carry[..end]).map_err(|_| UNSUPPORTED)?;
            crlf |= raw.contains("\r\n");
            let text = raw.replace("\r\n", "\n");
            lf |= raw
                .match_indices('\n')
                .any(|(i, _)| i == 0 || raw.as_bytes()[i - 1] != b'\r');
            super::text::validate(&text).map_err(|_| UNSUPPORTED)?;
            writer.append(&text)?;
            if let Some((tx, _)) = early.take() {
                // Only publish immutable, authenticated blocks. The editable snapshot
                // is installed after the final remote handle and path checks.
                let data = Archive {
                    store: writer.store.clone(),
                    blocks: Arc::new(writer.blocks.clone()),
                    baseline: [0; 32],
                    delta: Delta::default(),
                    crlf,
                    editable: false,
                };
                let mut page = Page::archived(data)?;
                page.prepared
                    .as_mut()
                    .and_then(|d| d.wide.as_mut())
                    .ok_or(CACHE)?
                    .progress = progress.take();
                let _ = tx.send(page);
                published = writer.blocks.len();
                ctx.request_repaint();
            } else if paint.elapsed().as_millis() >= 90 && published < writer.blocks.len() {
                // Coalesce progress when a hidden viewer cannot drain updates.
                // The final snapshot always includes every block.
                if let Ok(slot) = updates.try_reserve() {
                    slot.send(writer.blocks[published..].to_vec());
                    published = writer.blocks.len();
                    ctx.request_repaint();
                }
                paint = std::time::Instant::now();
            }
            carry.drain(..end);
        }
        if !carry.is_empty() {
            return Err(UNSUPPORTED);
        }
        c.finish_reader(&h, self).await?;
        let mut data = writer.finish(hash.finalize().into(), crlf, edit && !(lf && crlf))?;
        data.delta = Delta::new(self.size);
        Page::archived(data)
    }
}
pub struct Part {
    pub text: Text,
    pub lines: Lines,
}
impl Part {
    fn new(text: Text) -> Self {
        Self {
            lines: Lines::new(&text),
            text,
        }
    }
}
pub struct View {
    pub data: Archive,
    pub offsets: Vec<(u64, usize)>,
    pub dirty: bool,
    pub parts: std::collections::BTreeMap<usize, Part>,
    pending: std::collections::BTreeMap<usize, oneshot::Receiver<Result<Part>>>,
    progress: Option<tokio::sync::mpsc::Receiver<Vec<Block>>>,
}
impl View {
    pub fn new(data: Archive) -> Result<Self> {
        let part = Part::new(data.read(0)?);
        Ok(Self {
            offsets: data.offsets(),
            data,
            dirty: false,
            parts: [(0, part)].into_iter().collect(),
            pending: Default::default(),
            progress: None,
        })
    }
    pub fn extend_prefix(&mut self) {
        let Some(rx) = self.progress.as_mut() else {
            return;
        };
        while let Ok(batch) = rx.try_recv() {
            let mut pos = self.offsets.last().copied().unwrap_or_default();
            for b in &batch {
                pos.0 += b.bytes as u64;
                pos.1 += b.rows;
                self.offsets.push(pos);
            }
            Arc::make_mut(&mut self.data.blocks).extend(batch);
        }
    }
    // A single visible hit only touches its owning block. Boundary-spanning
    // matches fall back to the transactional worker below.
    pub fn change_hit(&mut self, at: u64, query: &str, value: &str) -> bool {
        let i = self
            .offsets
            .partition_point(|&(p, _)| p <= at)
            .saturating_sub(1);
        let Some(part) = self.parts.get_mut(&i) else {
            return false;
        };
        let start = (at - self.offsets[i].0) as usize;
        if !self.data.editable || !part.text.get(start..).is_some_and(|s| s.starts_with(query)) {
            return false;
        }
        let range = start..start + query.len();
        self.edit(i, range, value);
        true
    }
    pub fn request(
        &mut self,
        rt: &tokio::runtime::Handle,
        ctx: &egui::Context,
        index: usize,
    ) -> Result<()> {
        let wanted = index.saturating_sub(1)..(index + 3).min(self.data.len());
        self.parts.retain(|i, _| wanted.contains(i));
        self.pending.retain(|i, _| wanted.contains(i));
        for i in wanted {
            if self.parts.contains_key(&i) {
                continue;
            }
            if let Some(rx) = self.pending.get_mut(&i) {
                match rx.try_recv() {
                    Ok(value) => {
                        self.pending.remove(&i);
                        self.parts.insert(i, value?);
                    }
                    Err(oneshot::error::TryRecvError::Closed) => return Err(CACHE),
                    Err(oneshot::error::TryRecvError::Empty) => {}
                }
                continue;
            }
            let (tx, rx) = oneshot::channel();
            let file = self.data.clone();
            let ctx = ctx.clone();
            let id = ctx.viewport_id();
            rt.spawn_blocking(move || {
                if !tx.is_closed() && tx.send(file.read(i).map(Part::new)).is_ok() {
                    ctx.request_repaint_of(id);
                }
            });
            self.pending.insert(i, rx);
        }
        Ok(())
    }
    pub fn edit(&mut self, i: usize, range: std::ops::Range<usize>, insert: &str) {
        let Some(part) = self.parts.get_mut(&i) else {
            return;
        };
        let Some(removed) = part.text.get(range.clone()) else {
            return;
        };
        let crlf = self.data.crlf;
        let before = if crlf {
            self.data.blocks[..i].iter().map(|b| b.breaks as u64).sum()
        } else {
            0
        };
        let at = self.offsets[i].0 + before + wire_len(&part.text[..range.start], crlf);
        self.data
            .delta
            .edit(at, wire_len(removed, crlf), wire_len(insert, crlf));
        part.text.replace_range(range.clone(), insert);
        part.lines.changed(&part.text, range, insert.len());
        self.commit(i);
    }
    fn commit(&mut self, i: usize) {
        let part = &self.parts[&i];
        let rows = part.lines.len() - usize::from(part.text.ends_with('\n'));
        let old = &self.data.blocks[i];
        let (old_bytes, old_rows) = (old.bytes as u64, old.rows);
        let bytes = part.text.len() as u64;
        self.data.update(i, &part.text, rows);
        if (old_bytes, old_rows) != (bytes, rows) {
            for (end, line) in &mut self.offsets[i + 1..] {
                *end = *end - old_bytes + bytes;
                *line = *line - old_rows + rows;
            }
        }
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disk_backed_search_and_random_access() -> Result<()> {
        let large = std::env::var_os("FDSHELL_TEST_GIB").is_some();
        let blocks = if large { 8192 } else { 3 };
        let start = std::time::Instant::now();
        let mut writer = Writer::new()?;
        let row = format!("{}needle\n", "x".repeat(57));
        let value = row.repeat(BLOCK / row.len());
        for _ in 0..blocks {
            writer.append(&value)?;
        }
        let data = writer.finish([0; 32], false, true)?;
        let built = start.elapsed();
        let key = Arc::downgrade(&data.store);
        let scan = std::time::Instant::now();
        let hits = super::super::find::Source::Archive(data.clone()).search("needle", || false)?;
        let scanned = scan.elapsed();
        assert_eq!(hits.len, blocks * BLOCK / 64);
        let mut times = Vec::new();
        for n in 0..if large { 200 } else { 4 } {
            let now = std::time::Instant::now();
            let row = if n % 2 == 0 { hits.len - n - 1 } else { n };
            let at = hits.get(row).ok_or(CACHE)? as usize;
            assert_eq!(at, row * 64 + 57);
            let p = Part::new(data.read(at / BLOCK)?);
            assert_eq!(p.lines.row(at % BLOCK), row % (BLOCK / 64));
            times.push(now.elapsed().as_micros());
        }
        if large {
            times.sort_unstable();
            eprintln!(
                "PERF 1 GiB build {} ms full search {} ms {} matches 200 jumps median {} us p95 {} us",
                built.as_millis(),
                scanned.as_millis(),
                hits.len,
                times[100],
                times[189]
            );
        }
        drop(data);
        assert!(key.upgrade().is_none());
        Ok(())
    }
    #[test]
    fn edits_adjust_only_the_affected_suffix() -> Result<()> {
        let mut writer = Writer::new()?;
        for _ in 0..3 {
            writer.append(&"x".repeat(BLOCK))?;
        }
        let mut view = View::new(writer.finish([0; 32], false, true)?)?;
        let before = view.offsets[1];
        let allocation = view.offsets.as_ptr();
        for text in ["first\nsecond\n", "third\nsecond\n", "新", "", "end"] {
            view.parts
                .insert(1, Part::new(Zeroizing::new(text.to_owned())));
            view.commit(1);
            assert_eq!(view.offsets, view.data.offsets());
            assert_eq!(before, view.offsets[1]);
            assert_eq!(view.offsets.as_ptr(), allocation);
        }
        Ok(())
    }

    #[test]
    fn encrypted_blocks_match_and_replace_across_boundaries() -> Result<()> {
        let mut writer = Writer::new()?;
        let prefix = "a".repeat(BLOCK - 1);
        writer.append(&prefix)?;
        writer.append("x跨行🌏\nx跨行🌏")?;
        let a = writer.finish([0; 32], false, true)?;
        assert_eq!(a.len(), 2);
        let hits = super::super::find::Source::Archive(a.clone()).search("x跨行", || false)?;
        assert_eq!(hits.len, 2);
        assert_eq!(hits.get(0), Some((BLOCK - 1) as u64));
        for which in [None, hits.get(0)] {
            let b = a.replace("x跨行", "Y", which, || false)?;
            let mut text = String::new();
            for i in 0..b.len() {
                text.push_str(&b.read(i)?);
            }
            let second = if which.is_none() { "Y" } else { "x跨行" };
            assert_eq!(text, format!("{prefix}Y🌏\n{second}🌏"));
        }
        Ok(())
    }
}
