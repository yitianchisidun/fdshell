//! Literal search. The frame loop never scans a file to move to the next hit.
use super::archive::Archive;
use crate::egui;
use std::{sync::Arc, time::Duration};
use tokio::{runtime::Handle, sync::oneshot, task::JoinHandle};

#[derive(Clone)]
pub enum Source {
    Local(Arc<zeroize::Zeroizing<String>>),
    Archive(Archive),
}
impl Source {
    #[cfg(test)]
    pub fn search(&self, needle: &str, cancelled: impl Fn() -> bool) -> super::Result<Hits> {
        self.scan(needle, cancelled, |_| {})
    }
    fn scan(
        &self,
        needle: &str,
        cancelled: impl Fn() -> bool,
        first: impl FnOnce(&Hits),
    ) -> super::Result<Hits> {
        let mut first = Some(first);
        let mut hits = Hits::default();
        if needle.is_empty() {
            return Ok(hits);
        }
        let mut visit = |text: &str, base: u64| -> super::Result<usize> {
            let mut consumed = 0;
            for (i, _) in text.match_indices(needle) {
                hits.record(base + i as u64);
                consumed = i + needle.len();
                if hits.len.is_multiple_of(4096) && cancelled() {
                    return Err("搜索已取消");
                }
            }
            if hits.len > 0
                && let Some(send) = first.take()
            {
                send(&hits);
            }
            Ok(consumed)
        };
        match self {
            Self::Local(text) => {
                // The immutable snapshot already lives for the whole search.
                if cancelled() {
                    return Err("搜索已取消");
                }
                visit(text, 0)?;
            }
            Self::Archive(file) => {
                let mut tail = zeroize::Zeroizing::new(String::new());
                let mut base = 0;
                for i in 0..file.len() {
                    if cancelled() {
                        return Err("搜索已取消");
                    }
                    let block = file.read(i)?;
                    if tail.is_empty() {
                        tail = block;
                    } else {
                        tail.push_str(&block);
                    }
                    let consumed = visit(&tail, base)?;
                    // Keep only the unmatched suffix that can span blocks.
                    let mut cut = consumed.max(tail.len().saturating_sub(needle.len() - 1));
                    while !tail.is_char_boundary(cut) {
                        cut += 1;
                    }
                    base += cut as u64;
                    tail.drain(..cut);
                }
            }
        }
        Ok(hits)
    }
}

// One directory entry per nonempty 64 KiB. Dense irregular matches cannot
// require multiple machine words per matching byte. Each bitmap contains
// one bit per input byte plus a rank every 64 bytes for Prev/Next.
#[derive(Default, Clone)]
pub struct Hits {
    pages: Vec<Page>,
    pub len: usize,
}
#[derive(Clone)]
struct Page {
    base: u64,
    index: usize,
    positions: Positions,
}
#[derive(Clone)]
enum Positions {
    Stride {
        first: u16,
        step: u16,
    },
    Sparse(Vec<u16>),
    Bitmap {
        words: Box<[u64]>,
        ranks: Box<[u16]>,
        filled: usize,
    },
}
impl Positions {
    fn insert(&mut self, pos: u16, count: usize) {
        match self {
            Self::Stride { first, step } => {
                if count == 1 {
                    *step = pos - *first;
                    return;
                }
                if *first as usize + *step as usize * count == pos as usize {
                    return;
                }
                if count < 4096 {
                    *self = Self::Sparse((0..count).map(|i| *first + *step * i as u16).collect());
                } else {
                    let (a, b) = (*first, *step);
                    *self = Self::bitmap((0..count).map(|i| a + b * i as u16));
                }
                self.insert(pos, count);
            }
            Self::Sparse(v) if count < 4096 => v.push(pos),
            Self::Sparse(v) => {
                *self = Self::bitmap(v.iter().copied());
                self.insert(pos, count);
            }
            Self::Bitmap {
                words,
                ranks,
                filled,
            } => {
                let word = pos as usize / 64;
                if word >= *filled {
                    ranks[*filled..=word].fill(count as u16);
                    *filled = word + 1;
                }
                words[word] |= 1u64 << (pos % 64);
            }
        }
    }
    fn bitmap(v: impl Iterator<Item = u16>) -> Self {
        let mut result = Self::Bitmap {
            words: vec![0; 1024].into_boxed_slice(),
            ranks: vec![0; 1024].into_boxed_slice(),
            filled: 0,
        };
        for (i, p) in v.enumerate() {
            result.insert(p, i);
        }
        result
    }
    fn select(&self, n: usize) -> u16 {
        match self {
            Self::Stride { first, step } => *first + *step * n as u16,
            Self::Sparse(v) => v[n],
            Self::Bitmap {
                words,
                ranks,
                filled,
            } => {
                let word = ranks[..*filled].partition_point(|&r| r as usize <= n) - 1;
                let mut bits = words[word];
                for _ in ranks[word] as usize..n {
                    bits &= bits - 1;
                }
                (word * 64 + bits.trailing_zeros() as usize) as u16
            }
        }
    }
    fn rank(&self, pos: u16, count: usize) -> usize {
        match self {
            Self::Stride { first, step } => (pos.saturating_sub(*first) as usize)
                .div_ceil((*step as usize).max(1))
                .min(count),
            Self::Sparse(v) => v.partition_point(|&p| p < pos),
            Self::Bitmap {
                words,
                ranks,
                filled,
            } => {
                let word = pos as usize / 64;
                if word >= *filled {
                    return count;
                }
                ranks[word] as usize
                    + (words[word] & ((1u64 << (pos % 64)) - 1)).count_ones() as usize
            }
        }
    }
}
impl Hits {
    /// Compact offsets for a literal in an already decoded, bounded message.
    pub(crate) fn literal(text: &str, needle: &str) -> Self {
        let mut hits = Self::default();
        if !needle.is_empty() {
            for (byte, _) in text.match_indices(needle) {
                hits.record(byte as u64);
            }
        }
        hits
    }
    fn record(&mut self, byte: u64) {
        let base = byte & !0xffff;
        let pos = byte as u16;
        if let Some(last) = self.pages.last_mut().filter(|p| p.base == base) {
            last.positions.insert(pos, self.len - last.index);
        } else {
            self.pages.push(Page {
                base,
                index: self.len,
                positions: Positions::Stride {
                    first: pos,
                    step: 0,
                },
            });
        }
        self.len += 1;
    }
    pub fn get(&self, index: usize) -> Option<u64> {
        if index >= self.len {
            return None;
        }
        let p = &self.pages[self.pages.partition_point(|p| p.index <= index) - 1];
        Some(p.base + p.positions.select(index - p.index) as u64)
    }
    pub fn lower(&self, byte: u64) -> usize {
        let n = self.pages.partition_point(|p| p.base <= byte);
        if n == 0 {
            return 0;
        }
        let p = &self.pages[n - 1];
        let end = self.pages.get(n).map_or(self.len, |next| next.index);
        if byte - p.base > u16::MAX as u64 {
            return end;
        }
        p.index + p.positions.rank(byte as u16, end - p.index)
    }
}

struct Job<T> {
    task: JoinHandle<()>,
    rx: oneshot::Receiver<super::Result<T>>,
    first: oneshot::Receiver<T>,
}
impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct Find {
    pub open: bool,
    pub replace: bool,
    pub query: String,
    pub replacement: String,
    pub hits: Hits,
    pub current: usize,
    pub jump: bool,
    pub error: Option<&'static str>,
    pending: Option<Job<Hits>>,
    pub focus: bool,
    pub leading_rows: usize,
    pub anchor: u64,
    dirty: bool,
    source: Option<Source>,
}
impl Drop for Find {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.query.zeroize();
        self.replacement.zeroize();
    }
}
impl Find {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn invalidate(&mut self) {
        self.source = None;
        self.changed();
    }
    pub fn changed(&mut self) {
        self.pending = None;
        self.dirty = true;
        self.hits = Hits::default();
        self.current = 0;
        self.error = None;
        self.jump = false;
    }
    pub fn step(&mut self, back: bool) {
        let n = self.hits.len;
        if n != 0 {
            self.current = if back {
                (self.current + n - 1) % n
            } else {
                (self.current + 1) % n
            };
            self.jump = true;
        }
    }
    pub fn selected(&self) -> Option<u64> {
        self.hits.get(self.current)
    }
    pub fn poll(&mut self, rt: &Handle, ctx: &egui::Context, source: impl FnOnce() -> Source) {
        if self.dirty {
            self.dirty = false;
            if self.query.is_empty() {
                return;
            }
            let snapshot = self.source.get_or_insert_with(source).clone();
            let query = zeroize::Zeroizing::new(self.query.clone());
            let ctx = ctx.clone();
            let viewport = ctx.viewport_id();
            let (tx, rx) = oneshot::channel();
            let (early, first) = oneshot::channel();
            let anchor = self.anchor;
            let task = rt.spawn(async move {
                if !matches!(&snapshot, Source::Local(t) if t.len() < 65536) {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                let _ = tokio::task::spawn_blocking(move || {
                    let result = snapshot.scan(
                        &query,
                        || tx.is_closed(),
                        |hits| {
                            if anchor == 0
                                && matches!(snapshot, Source::Archive(_))
                                && early.send(hits.clone()).is_ok()
                            {
                                ctx.request_repaint_of(viewport);
                            }
                        },
                    );
                    if tx.send(result).is_ok() {
                        ctx.request_repaint_of(viewport);
                    }
                })
                .await;
            });
            self.pending = Some(Job { task, rx, first });
        }
        let Some(job) = &mut self.pending else { return };
        let result = match job.rx.try_recv() {
            Ok(v) => v,
            Err(oneshot::error::TryRecvError::Empty) => {
                if let Ok(partial) = job.first.try_recv() {
                    self.hits = partial;
                    self.jump = true;
                }
                return;
            }
            Err(_) => Err("搜索失败"),
        };
        self.pending = None;
        match result {
            Err(e) => {
                self.hits = Hits::default();
                self.error = Some(e);
            }
            Ok(hits) if self.hits.len > 0 => self.hits = hits,
            Ok(hits) => {
                self.current = hits.lower(self.anchor);
                if self.current == hits.len {
                    self.current = 0;
                }
                self.jump = hits.len > 0;
                self.hits = hits;
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_scan_keeps_utf8_offsets_and_cancels_inside_dense_results() -> super::super::Result<()>
    {
        let source = Source::Local(Arc::new(zeroize::Zeroizing::new(
            "éababa跨ababa".to_owned(),
        )));
        let hits = source.search("aba", || false)?;
        assert_eq!(hits.len, 2);
        assert_eq!((hits.get(0), hits.get(1)), (Some(2), Some(10)));
        let dense = Source::Local(Arc::new(zeroize::Zeroizing::new("x".repeat(65536))));
        let checked = std::cell::Cell::new(false);
        let result = dense.search("x", || checked.replace(true));
        assert!(matches!(result, Err("搜索已取消")));
        Ok(())
    }

    #[test]
    fn irregular_dense_rank_and_select_across_empty_pages() {
        let mut hits = Hits::default();
        let positions: Vec<u64> = (0..350000)
            .filter(|&i| {
                i < 5000
                    || (i > 6023
                        && !(65536..131072).contains(&i)
                        && i % 7 != 0
                        && i % 13 != 0
                        && i % 1000 > 137)
            })
            .collect();
        for &pos in &positions {
            hits.record(pos);
        }
        for (n, &pos) in positions.iter().enumerate() {
            assert_eq!(hits.get(n), Some(pos));
            assert_eq!(hits.lower(pos), n);
            assert_eq!(hits.lower(pos + 1), n + 1);
        }
        for pos in (0..350000).step_by(89) {
            assert_eq!(hits.lower(pos), positions.partition_point(|&x| x < pos));
        }
        assert_eq!(hits.get(positions.len()), None);
    }
    #[test]
    fn runs_preserve_sparse_and_dense_offsets() {
        let mut hits = Hits::default();
        let input = [
            0,
            3,
            6,
            9,
            12,
            14,
            29,
            44,
            61,
            90,
            100,
            105,
            109,
            1u64 << 42,
        ];
        for pos in input {
            hits.record(pos);
        }
        for (i, pos) in input.into_iter().enumerate() {
            assert_eq!(hits.get(i), Some(pos));
            assert_eq!(hits.lower(pos), i);
            assert_eq!(hits.lower(pos + 1), i + 1);
        }
    }
}
