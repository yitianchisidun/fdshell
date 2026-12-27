//! File offsets only. A span says which original bytes still occur in the draft.
//! Inserted bytes have no source. Only the final whole-file digest authorizes publication.
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    source: u64,
    target: u64,
    len: u64,
}

#[derive(Default, Clone)]
pub(super) struct Delta(Vec<Span>);

const MAX_SPANS: usize = 512;
const MIN_COPY: u64 = 4096;

impl Delta {
    pub fn new(len: u64) -> Self {
        Self(vec![Span {
            source: 0,
            target: 0,
            len,
        }])
    }
    pub fn available(&self) -> bool {
        self.0.iter().any(|s| s.len >= MIN_COPY)
    }
    // Cut out the edited interval. Moving a suffix does not change its source.
    pub fn edit(&mut self, at: u64, removed: u64, added: u64) {
        if self.0.is_empty() {
            return;
        }
        let end = at + removed;
        let mut next = Vec::with_capacity(self.0.len() + 1);
        for &s in &self.0 {
            let tail = s.target + s.len;
            if s.target < at {
                next.push(Span {
                    len: s.len.min(at - s.target),
                    ..s
                });
            }
            if tail > end {
                let skip = end.saturating_sub(s.target);
                next.push(Span {
                    source: s.source + skip,
                    target: s.target + skip - removed + added,
                    len: s.len - skip,
                });
            }
        }
        // Highly fragmented changes revert to block matching, never a request per hit.
        if next.len() > MAX_SPANS {
            next.clear();
        }
        self.0 = next;
    }
    /// Within a bounded output window, return a copy candidate or a literal run.
    pub fn run(&self, range: Range<u64>) -> (Option<u64>, usize) {
        let mut end = range.end;
        let i = self.0.partition_point(|s| s.target + s.len <= range.start);
        for s in &self.0[i..] {
            if s.target >= end {
                break;
            }
            let start = range.start.max(s.target);
            let len = end.min(s.target + s.len) - start;
            if len < MIN_COPY {
                continue;
            }
            if start == range.start {
                return (Some(s.source + (start - s.target)), len as usize);
            }
            end = start;
            break;
        }
        (None, (end - range.start) as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn translated_ranges_survive_interleaved_insert_delete_and_replace() {
        let original = (0..90000).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let mut v = original.clone();
        let mut d = Delta::new(v.len() as u64);
        for (at, remove, insert) in [
            (0, 0, 8),
            (11000, 8, 0),
            (34000, 2, 6),
            (33999, 5, 1),
            (80000, 0, 4),
            (9000, 13000, 0),
        ] {
            d.edit(at, remove, insert);
            v.splice(
                at as usize..(at + remove) as usize,
                vec![255; insert as usize],
            );
            let mut pos = 0;
            let mut copied = 0;
            while pos < v.len() {
                let (src, n) = d.run(pos as u64..(pos + 16384).min(v.len()) as u64);
                assert!(n > 0);
                if let Some(start) = src {
                    let start = start as usize;
                    assert_eq!(v[pos..pos + n], original[start..start + n]);
                    copied += n;
                }
                pos += n;
            }
            assert!(copied > 45000);
        }
    }
    #[test]
    fn fragmented_edits_bound_work_and_fall_back() {
        let mut d = Delta::new(10000000);
        for i in 0..1000 {
            d.edit(i * 8000, 1, 2);
        }
        assert!(!d.available());
        assert_eq!(d.run(123..456), (None, 333));
    }
}
