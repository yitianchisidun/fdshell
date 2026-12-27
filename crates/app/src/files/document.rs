//! UTF-8 byte offsets for the scrollable editor. Soft breaks are never persisted.
use std::ops::Range;

const WRAP: usize = 4096;
pub(crate) struct Lines(Vec<u32>);

fn starts(text: &str, base: usize, mut add: impl FnMut(u32)) {
    let mut start = 0;
    for (i, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            start = i + 1;
        } else if i - start >= WRAP && text.is_char_boundary(i) {
            start = i;
        } else {
            continue;
        }
        add((base + start) as u32);
    }
}
impl Lines {
    pub fn new(text: &str) -> Self {
        let mut rows = vec![0];
        starts(text, 0, |i| rows.push(i));
        Self(rows)
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn row(&self, byte: usize) -> usize {
        self.0
            .partition_point(|&p| p as usize <= byte)
            .saturating_sub(1)
    }
    // Reindex through the next hard line ending. Equal-length edits do not
    // touch any offsets below it. The offset vector is bounded by the file size.
    pub fn changed(&mut self, text: &str, old: Range<usize>, inserted: usize) {
        let first = self.row(old.start.saturating_sub(1));
        let from = self.0[first] as usize;
        let tail = old.start + inserted;
        let end = text[tail..].find('\n').map_or(text.len(), |i| tail + i + 1);
        let old_end = end - inserted + old.len();
        let after = self.0.partition_point(|&p| p as usize <= old_end);
        if inserted != old.len() {
            for p in &mut self.0[after..] {
                *p = (*p as usize - old.len() + inserted) as u32;
            }
        }
        let mut rows = Vec::new();
        starts(&text[from..end], from, |p| rows.push(p));
        self.0.splice(first + 1..after, rows);
    }
    pub fn window(&self, text: &str, rows: Range<usize>) -> Window {
        let start = self.0[rows.start] as usize;
        let end = self.0.get(rows.end).map_or(text.len(), |&p| p as usize);
        let mut value = String::with_capacity(end - start);
        let mut breaks = Vec::new();
        let mut at = start;
        for &pos in &self.0[rows.start + 1..rows.end] {
            let pos = pos as usize;
            if text.as_bytes()[pos - 1] != b'\n' {
                value.push_str(&text[at..pos]);
                breaks.push(value.len());
                value.push('\n');
                at = pos;
            }
        }
        value.push_str(&text[at..end]);
        Window {
            start,
            value,
            breaks,
        }
    }
}
pub(crate) struct Window {
    pub start: usize,
    pub value: String,
    breaks: Vec<usize>,
}
impl Window {
    pub fn original(&self, byte: usize) -> usize {
        self.start + byte - self.breaks.partition_point(|&p| p < byte)
    }
    pub fn displayed(&self, byte: usize) -> usize {
        let mut local = byte.saturating_sub(self.start);
        for &p in &self.breaks {
            if p > local {
                break;
            }
            local += 1;
        }
        local.min(self.value.len())
    }
    pub fn diff<'a>(&self, new: &'a str) -> (Range<usize>, &'a str) {
        let old = &self.value;
        let mut prefix = old
            .bytes()
            .zip(new.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
            prefix -= 1;
        }
        let mut suffix = old[prefix..]
            .bytes()
            .rev()
            .zip(new[prefix..].bytes().rev())
            .take_while(|(a, b)| a == b)
            .count();
        while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix)
        {
            suffix -= 1;
        }
        (
            self.original(prefix)..self.original(old.len() - suffix),
            &new[prefix..new.len() - suffix],
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incremental_offsets_match_full_index_after_multibyte_edits() {
        let mut text = format!("a\n{}界\nabc\n环境\n", "é".repeat(5500));
        let mut lines = Lines::new(&text);
        for (range, value) in [
            (2..4, "中"),
            (2..2, "\n"),
            (0..2, ""),
            (0..0, "x\ny\n"),
            (0..1, "z"),
        ] {
            text.replace_range(range.clone(), value);
            lines.changed(&text, range, value.len());
            assert_eq!(lines.0, Lines::new(&text).0);
        }
        let window = lines.window(&text, 0..lines.len());
        let next = window.value.replace("环境", "配置");
        let (range, value) = window.diff(&next);
        text.replace_range(range, value);
        assert!(text.ends_with("配置\n"));
        assert_eq!(text.matches('\n').count(), 6);
    }
}
