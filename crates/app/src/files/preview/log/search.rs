use super::*;
use crate::task::Task;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

const MAX: usize = 200;
const CONTEXT: u64 = 256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Hit {
    pub at: u64,
    pub column: usize,
    lo: u64,
    hi: u64,
    digest: [u8; 32],
}
impl Hit {
    fn new(raw: &Window, at: u64, length: u64, size: u64) -> Result<Self> {
        let lo = at.saturating_sub(CONTEXT);
        let hi = at.saturating_add(length + CONTEXT).min(size);
        let bytes = sample(raw, lo, hi)?;
        Ok(Self {
            at,
            column: 0,
            lo,
            hi,
            digest: Sha256::digest(bytes).into(),
        })
    }
    fn verify(self, raw: &Window) -> Result<()> {
        if self.digest != <[u8; 32]>::from(Sha256::digest(sample(raw, self.lo, self.hi)?)) {
            return Err(CHANGED);
        }
        Ok(())
    }
    pub(super) fn anchor(self, raw: &Window) -> Result<u64> {
        self.verify(raw)?;
        let before = sample(raw, raw.range.start, self.at)?;
        Ok(text(before, before.len(), raw.range.start > 0).0.len() as u64)
    }
}

fn sample(raw: &Window, lo: u64, hi: u64) -> Result<&[u8]> {
    if lo < raw.range.start || hi > raw.range.end {
        return Err(CHANGED);
    }
    raw.bytes
        .get((lo - raw.range.start) as usize..(hi - raw.range.start) as usize)
        .ok_or(CHANGED)
}

#[derive(Default)]
pub(crate) struct Search {
    pub open: bool,
    pub focus: bool,
    pub expanded: bool,
    pub query: String,
    pub until: Option<u64>,
    pub previous: bool,
    pub selected: Option<u64>,
    pub error: Option<&'static str>,
    pub results: Arc<Mutex<Results>>,
    pub job: Option<Task<()>>,
}
#[derive(Default)]
pub(crate) struct Results {
    pub hits: Vec<(Hit, String, String)>,
    pub start: u64,
    pub limited: bool,
}

impl Results {
    pub(crate) fn snippets(&self) -> String {
        self.hits
            .iter()
            .map(|(hit, line, _)| format!("{} B  {line}", hit.at))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn collect(
    raw: &Window,
    range: std::ops::Range<u64>,
    size: u64,
    needle: &[u8],
    out: &mut Results,
) -> Result<()> {
    let length = needle.len() as u64;
    let end = range
        .end
        .saturating_add(length - 1)
        .min(size)
        .min(out.hits.last().map_or(size, |(hit, _, _)| hit.at));
    let bytes = sample(raw, range.start, end)?;
    for i in memchr::memmem::rfind_iter(bytes, needle) {
        let at = range.start + i as u64;
        let mut hit = Hit::new(raw, at, length, size)?;
        let block = sample(raw, hit.lo, hit.hi)?;
        let split = (at - hit.lo) as usize;
        let prefix = &block[..split];
        let suffix = &block[split..];
        let lo = prefix
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1);
        let hi = split
            + suffix
                .iter()
                .position(|b| *b == b'\n')
                .unwrap_or(suffix.len());
        let line = text(&block[lo..hi], hi - lo, false).0;
        hit.column = text(&block[lo..split], split - lo, false).0.len();
        let from = prefix
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, b)| **b == b'\n')
            .nth(2)
            .map_or(0, |(i, _)| i + 1);
        let to = split
            + suffix
                .iter()
                .enumerate()
                .filter(|(_, b)| **b == b'\n')
                .nth(2)
                .map_or(suffix.len(), |(i, _)| i);
        let context = text(&block[from..to], to - from, false).0;
        out.hits.push((hit, line, context));
        if out.hits.len() == MAX {
            out.start = at;
            out.limited = true;
            return Ok(());
        }
    }
    out.start = range.start;
    Ok(())
}

pub(super) fn unchanged(current: &Entry, prev: &Entry) -> bool {
    current.size >= prev.size
        && current.modified >= prev.modified
        && (current.size != prev.size || current.modified == prev.modified)
}
impl Search {
    #[cfg(test)]
    pub(crate) fn populate(&mut self, data: &[u8]) -> Result<()> {
        let size = data.len() as u64;
        let raw = Window {
            entry: crate::files::preview::tests::sample(size),
            range: 0..size,
            bytes: data.to_vec(),
        };
        self.until = Some(size);
        self.expanded = true;
        let mut results = self.results.lock().map_err(|_| CHANGED)?;
        collect(&raw, 0..size, size, self.query.as_bytes(), &mut results)
    }
    pub fn reset(&mut self) {
        self.job = None;
        self.expanded = false;
        self.until = None;
        self.previous = false;
        self.selected = None;
        self.error = None;
        self.results = Default::default();
    }
    pub fn start(
        &mut self,
        rt: &Runtime,
        ctx: &egui::Context,
        profile: &Profile,
        source: &Source,
        end: u64,
        previous: bool,
    ) {
        self.reset();
        if self.query.is_empty() || self.query.len() > 512 || self.query.contains(char::is_control)
        {
            self.error = Some("请输入 1 至 512 字节的可见文本。");
            return;
        }
        let query = self.query.clone();
        let source = source.clone();
        let p = profile.clone();
        self.until = Some(end);
        self.previous = previous;
        if end == 0 {
            return;
        }
        self.results = Arc::new(Mutex::new(Results {
            start: end,
            ..Default::default()
        }));
        let out = self.results.clone();
        let repaint = ctx.clone();
        self.job = Some(Task::start(rt, ctx, READ, async move {
            let (mut c, _) =
                tokio::time::timeout(Duration::from_secs(15), Checkout::acquire(None, p))
                    .await
                    .map_err(|_| READ)?
                    .map_err(|_| READ)?;
            let mut right = end;
            let mut prev = source.entry.clone();
            let mut update = Instant::now();
            let mut seam = None::<Hit>;
            while right > 0 {
                let left = right.saturating_sub(if right == end { BLOCK } else { 768 * 1024 });
                let hi = source
                    .size
                    .min(right.saturating_add(query.len() as u64 + CONTEXT));
                let lo = left.saturating_sub(CONTEXT);
                let raw = tokio::time::timeout(
                    Duration::from_secs(20),
                    window(&mut c, &source, |size| lo.min(size)..hi.min(size), false),
                )
                .await
                .map_err(|_| READ)??
                .ok_or(READ)?;
                if !unchanged(&raw.entry, &prev) || raw.range.end != hi {
                    return Err(CHANGED);
                }
                if let Some(boundary) = seam {
                    boundary.verify(&raw)?;
                }
                seam = Some(Hit::new(&raw, left, 0, source.size)?);
                {
                    let mut results = out.lock().map_err(|_| READ)?;
                    let first = results.hits.is_empty();
                    collect(
                        &raw,
                        left..right,
                        source.size,
                        query.as_bytes(),
                        &mut results,
                    )?;
                    if previous && !results.hits.is_empty() {
                        results.hits.truncate(1);
                        results.start = results.hits[0].0.at;
                        break;
                    }
                    if results.limited {
                        break;
                    }
                    if (first && !results.hits.is_empty())
                        || update.elapsed() > Duration::from_millis(100)
                    {
                        update = Instant::now();
                        repaint.request_repaint();
                    }
                }
                prev = raw.entry;
                right = left;
            }
            Ok(())
        }));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::preview::tests::sample as entry;

    fn raw(data: &[u8]) -> Window {
        let size = data.len() as u64;
        Window {
            entry: entry(size),
            range: 0..size,
            bytes: data.to_vec(),
        }
    }

    #[test]
    fn reverse_search_owns_cross_block_utf8_and_limits_dense_lines() -> Result<()> {
        let data = raw("雪人🙂\n雪人abc雪人".as_bytes());
        let size = data.range.end;
        let mut r = Results::default();
        for range in [14..size, 3..14, 0..3] {
            collect(&data, range, size, "雪人".as_bytes(), &mut r)?;
        }
        assert_eq!(
            r.hits.iter().map(|p| p.0.at).collect::<Vec<_>>(),
            [20, 11, 0]
        );
        assert_eq!(r.hits[0].0.column, 9);
        assert_eq!(r.hits[1].0.column, 0);
        assert!(
            r.snippets()
                .starts_with("20 B  雪人abc雪人\n11 B  雪人abc雪人")
        );
        let mut r = Results::default();
        let data = raw(&[b'x'; 1024]);
        collect(&data, 0..1024, 1024, b"x", &mut r)?;
        assert!(r.limited);
        assert_eq!(r.start, 824);
        Ok(())
    }

    #[test]
    fn jump_uses_cleaned_offsets_and_refuses_rotated_context() -> Result<()> {
        let mut data = raw(b"one\r\ntwo\n\x1b[31mWARN\x1b[0m\nthree\nfour\nfive\n");
        let size = data.range.end;
        let mut r = Results::default();
        collect(&data, 0..size, size, b"WARN", &mut r)?;
        let (hit, line, context) = &r.hits[0];
        assert_eq!(line, "WARN");
        assert_eq!(context, "one\ntwo\nWARN\nthree\nfour");
        assert_eq!(hit.anchor(&data)?, 8);
        data.bytes[1] = b'x';
        assert_eq!(hit.anchor(&data), Err(CHANGED));
        assert!(!unchanged(&entry(9), &entry(10)));
        assert!(unchanged(&entry(11), &entry(10)));
        Ok(())
    }
}
