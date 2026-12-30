//! Bounded, per-session local view. Never write control sequences to SSH here.
use crate::hints::prompt;
use vt100::Screen;
use zeroize::Zeroizing;
pub(crate) fn dimensions(screen: &Screen) -> (usize, usize) {
    let (rows, cols) = screen.size();
    (usize::from(rows.get()), usize::from(cols.get()))
}
/// ConPTY may scroll erased rows into history during a clear/redraw. Never
/// move the prompt down just to reveal padding. Keep the actual VT rows
/// intact for cursor addressing, selection, search and resize.
pub(crate) fn scroll(s: &mut Screen, delta: isize) {
    let current = s.scrollback();
    let history = s.scrollback_len();
    let mut top = current.saturating_add_signed(delta).min(history);
    if top == current || s.alternate_screen() {
        return;
    }
    let (rows, cols) = dimensions(s);
    let visible = |s: &Screen, row: usize| {
        (0..cols).any(|col| {
            s.cell(row as u16, col as u16).is_some_and(|c| {
                c.inverse()
                    || c.bgcolor() != vt100::Color::Default
                    || (c.has_contents() && (c.contents() != " " || c.underline()))
            })
        })
    };
    // Prefer the requested step, trimming only blank leading history.
    let limit = if delta > 0 { current } else { 0 };
    let target = top;
    while top > limit {
        s.set_scrollback(top);
        let count = (top - limit).min(rows);
        if let Some(row) = (0..count).find(|&row| visible(s, row)) {
            s.set_scrollback(top - row);
            return;
        }
        top -= count;
    }
    // An empty step upwards can precede real output. Scan older pages in
    // reverse row order to stop at the nearest such line, even across gaps.
    if delta > 0 {
        top = target;
        while top < history {
            let count = (history - top).min(rows);
            top += count;
            s.set_scrollback(top);
            if let Some(row) = (0..count).rfind(|&row| visible(s, row)) {
                s.set_scrollback(top - row);
                return;
            }
        }
    }
    s.set_scrollback(limit);
}
/// Local to one SSH session. Keep fractional motion from precision wheels.
#[derive(Default)]
pub(crate) struct Zoom {
    offset: i8,
    remainder: f32,
}
impl Zoom {
    pub fn size(&self) -> f32 {
        13. + f32::from(self.offset)
    }
    pub fn step(&mut self, delta: f32) {
        if !delta.is_finite() || delta == 0. {
            return;
        }
        if self.remainder.signum() != delta.signum() {
            self.remainder = 0.;
        }
        let sum = self.remainder + delta;
        self.remainder = sum.fract();
        self.offset = self.offset.saturating_add(sum.trunc() as i8).clamp(-3, 19);
    }
}
#[derive(Default)]
pub(crate) struct View {
    pub frozen: Option<Box<Screen>>,
    pub find: Option<Find>,
    // Positions include the frozen history, not just the rows in the viewport.
    pub selection: Option<(usize, usize)>,
    pub next_drag: f64,
    pub reading: bool,
    // Retain the last negotiated key mode while the parser is busy.
    pub application_cursor: bool,
    pub alternate: bool,
    pub hide_vi_numbers: bool,
    // Hit testing follows the last painted gutter, not an incoming repaint.
    pub text_inset: f32,
    // Absolute prompt row and original grid width for the current input only.
    pub input_origin: Option<(usize, u16)>,
    pub paste: Option<Zeroizing<String>>,
    pub paste_error: Option<&'static str>,
    pub return_live: bool,
    pub tools: bool,
    pub focused: bool,
    pub clear: bool,
    pub clear_blocked: bool,
}
#[derive(Default)]
pub(crate) struct Find {
    pub suspended: bool,
    pub query: Zeroizing<String>,
    pub focus: bool,
    pub dirty: bool,
    pub current: usize,
    pub hits: Vec<(usize, usize)>,
    pub jump: bool,
}
impl View {
    pub fn text(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let s = self.frozen.as_ref()?;
        let (rows, cols) = dimensions(s);
        let base = first_cell(s);
        let lo = a.min(b);
        let hi = a.max(b);
        let slice = |screen: &Screen, from, to| {
            let (start, end) = bounds(screen, from, to);
            screen.contents_between(
                (start / cols) as u16,
                (start % cols) as u16,
                (end / cols) as u16,
                (end % cols + 1) as u16,
            )
        };
        let text = if lo >= base && hi < base + rows * cols {
            slice(s, lo - base, hi - base)
        } else {
            // Only copy a second screen on an explicit cross-page copy or find.
            let mut page = (**s).clone();
            let mut result = String::new();
            let mut from = lo;
            let limit = (s.scrollback_len() + rows) * cols;
            if hi >= limit {
                return None;
            }
            while from <= hi {
                page.set_scrollback(s.scrollback_len().saturating_sub(from / cols));
                let top = first_cell(&page);
                let to = hi.min(top + rows * cols - 1);
                result.push_str(&slice(&page, from - top, to - top));
                if to < hi && !page.row_wrapped((rows - 1) as u16) {
                    result.push('\n');
                }
                from = to + 1;
            }
            result
        };
        (!text.is_empty()).then_some(text)
    }
    pub fn start_find(&mut self) {
        if let Some(f) = self.find.as_mut() {
            f.focus = true;
            return;
        }
        let seed = self.text().unwrap_or_default();
        self.find = Some(Find {
            focus: true,
            dirty: true,
            query: Zeroizing::new(
                seed.lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(256)
                    .collect(),
            ),
            ..Default::default()
        });
        self.selection = None;
    }
    pub fn release(&mut self) {
        self.selection = None;
        self.tools = false;
        if self.find.as_ref().is_none_or(|f| f.suspended) {
            self.frozen = None;
        }
    }
    // Return input to the live parser without closing the floating search.
    // A new focus on the field rescans the then-current screen and scrollback.
    pub fn resume(&mut self) {
        if let Some(f) = &mut self.find {
            f.suspended = true;
            f.hits.clear();
            f.jump = false;
            f.dirty = false;
        }
        self.release();
    }
    pub fn searching(&self) -> bool {
        self.find.as_ref().is_some_and(|f| !f.suspended)
    }
    pub fn update(&mut self, delta: isize) {
        if let Some(s) = self.frozen.as_mut()
            && let Some(f) = self.find.as_mut()
        {
            if f.dirty {
                f.dirty = false;
                f.current = 0;
                f.hits.clear();
                if !f.query.is_empty() {
                    f.scan(s);
                }
                f.jump = !f.hits.is_empty();
            }
            if f.jump
                && let Some(&(start, _)) = f.hits.get(f.current)
            {
                self.selection = None;
                let (rows, cols) = dimensions(s);
                let row = start / cols;
                let top = s.scrollback_len() - s.scrollback();
                if !(top..top + rows).contains(&row) {
                    s.set_scrollback(
                        s.scrollback_len()
                            .saturating_sub(row.saturating_sub(rows / 2)),
                    );
                }
            } else if delta != 0 {
                self.selection = None;
                scroll(s, delta);
            }
        }
    }
    pub fn marks(&self) -> Vec<u8> {
        let Some(s) = self.frozen.as_ref() else {
            return Vec::new();
        };
        let (rows, cols) = dimensions(s);
        let area = rows * cols;
        let mut out = vec![0; area];
        if let Some(f) = &self.find {
            let base = (s.scrollback_len() - s.scrollback()) * cols;
            let first = f.hits.partition_point(|&(_, end)| end < base);
            for (i, &(a, b)) in f.hits.iter().enumerate().skip(first) {
                let start = a.saturating_sub(base);
                if start >= area {
                    break;
                }
                let end = (b - base).min(area - 1);
                out[start..=end].fill(if i == f.current { 2 } else { 1 });
            }
        }
        if let Some((a, b)) = self.selection {
            let base = first_cell(s);
            if a.max(b) >= base && a.min(b) < base + area {
                let (start, end) = bounds(s, a.saturating_sub(base), b.saturating_sub(base));
                // Padding cells beyond the last written glyph aren't text.
                // Keep internal spaces, explicit spaces and both cells of a
                // wide character. Leave search marks in the unused tail alone.
                for row in start / cols..=end / cols {
                    let left = start.max(row * cols);
                    let right = end.min((row + 1) * cols - 1);
                    if let Some(last) = (left..=right).rev().find(|i| {
                        s.cell(row as u16, (i % cols) as u16)
                            .is_some_and(|cell| cell.has_contents() || cell.is_wide_continuation())
                    }) {
                        out[left..=last].fill(3);
                    }
                }
            }
        }
        out
    }
}
pub(crate) fn first_cell(s: &Screen) -> usize {
    (s.scrollback_len() - s.scrollback()) * dimensions(s).1
}
fn bounds(s: &Screen, a: usize, b: usize) -> (usize, usize) {
    let (rows, cols) = dimensions(s);
    let area = rows * cols;
    let mut start = a.min(b).min(area - 1);
    let mut end = a.max(b).min(area - 1);
    if s.cell((start / cols) as u16, (start % cols) as u16)
        .is_some_and(vt100::Cell::is_wide_continuation)
    {
        start = start.saturating_sub(1);
    }
    if s.cell((end / cols) as u16, (end % cols) as u16)
        .is_some_and(vt100::Cell::is_wide)
    {
        end = (end + 1).min(area - 1);
    }
    (start, end)
}
impl Find {
    pub fn step(&mut self, back: bool) {
        let count = self.hits.len();
        if count > 0 {
            self.current = (self.current + if back { count - 1 } else { 1 }) % count;
            self.jump = true;
        }
    }
    // Search the immutable display projection only. Soft wraps have no newline.
    fn scan(&mut self, s: &mut Screen) {
        let (rows, cols) = dimensions(s);
        let saved = s.scrollback();
        let history = s.scrollback_len();
        let mut text = Zeroizing::new(String::new());
        let mut positions = Vec::new();
        for base in (0..=history)
            .step_by(rows)
            .chain(std::iter::once(history).filter(|_| !history.is_multiple_of(rows)))
        {
            s.set_scrollback(history - base);
            let first = if base == history && !history.is_multiple_of(rows) {
                rows - history % rows
            } else {
                0
            };
            for row in first..rows {
                let mut last = 0;
                let wrapped = s.row_wrapped(row as u16);
                if !wrapped {
                    last = (0..cols)
                        .rfind(|&col| {
                            s.cell(row as u16, col as u16)
                                .is_some_and(|c| c.has_contents() || c.is_wide_continuation())
                        })
                        .map_or(0, |i| i + 1);
                }
                for col in 0..if wrapped { cols } else { last } {
                    let Some(c) = s.cell(row as u16, col as u16) else {
                        continue;
                    };
                    if c.is_wide_continuation() {
                        continue;
                    }
                    if c.has_contents() {
                        text.extend(c.contents().chars().flat_map(char::to_lowercase));
                    } else {
                        text.push(' ');
                    }
                    let at = (base + row) * cols + col;
                    positions.resize(text.len(), (at, at + usize::from(c.is_wide())));
                }
                if !wrapped {
                    text.push('\n');
                    positions.push((0, 0));
                }
            }
        }
        s.set_scrollback(saved);
        let term = Zeroizing::new(self.query.to_lowercase());
        if term.contains(['\r', '\n']) || term.is_empty() {
            return;
        }
        self.hits.extend(
            text.match_indices(term.as_str())
                .map(|(i, _)| (positions[i].0, positions[i + term.len() - 1].1)),
        );
    }
}
pub(crate) fn can_clear(s: &Screen) -> bool {
    if s.alternate_screen() || s.scrollback() != 0 || s.hide_cursor() {
        return false;
    }
    let (row, col) = s.cursor_position();
    let line = s.contents_between(row, 0, row, col.min(s.size().1.get()));
    prompt(line.as_bytes()).is_some()
}
pub(crate) fn clear(s: &mut Screen) -> bool {
    if !can_clear(s) {
        return false;
    }
    let (row, col) = s.cursor_position();
    // Apply local edits to a copy so partial escape sequences in the live parser stay untouched.
    let mut local = vt100::Parser::default();
    *local.screen_mut() = s.clone();
    if row > 0 {
        local.process(format!("\x1b[{row}S\x1b[{row}A").as_bytes());
    }
    if local.screen().cursor_position() != (0, col)
        || local.screen().contents_between(0, 0, 0, s.size().1.get())
            != s.contents_between(row, 0, row, s.size().1.get())
    {
        return false;
    }
    local.screen_mut().clear_scrollback();
    *s = local.screen().clone();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    const COLS: usize = 80;
    fn display(text: &str) -> vt100::Parser {
        let mut p = vt100::Parser::new(
            vt100::Parser::DEFAULT_ROWS,
            vt100::Parser::DEFAULT_COLS,
            500,
        );
        p.process(text.as_bytes());
        p
    }
    fn frozen(p: &vt100::Parser) -> View {
        View {
            frozen: Some(Box::new(p.screen().clone())),
            ..View::default()
        }
    }
    #[test]
    fn live_input_releases_snapshot_without_discarding_search() -> Result<(), &'static str> {
        let p = display("foo bar");
        let mut v = frozen(&p);
        v.start_find();
        v.find
            .as_mut()
            .ok_or("missing search")?
            .query
            .push_str("foo");
        v.update(0);
        assert!(v.searching());
        v.resume();
        assert!(!v.searching() && v.frozen.is_none() && v.selection.is_none());
        assert_eq!(
            v.find.as_ref().ok_or("missing search")?.query.as_str(),
            "foo"
        );
        assert!(v.marks().iter().all(|&m| m == 0));
        Ok(())
    }
    #[test]
    fn selection_survives_two_pages_in_either_direction() {
        let rows = (0..65).map(|n| format!("line{n:02}")).collect::<Vec<_>>();
        let p = display(&rows.join("\r\n"));
        let mut v = frozen(&p);
        for pair in [(2, 64 * COLS + 5), (64 * COLS + 5, 2)] {
            v.selection = Some(pair);
            assert_eq!(v.text().as_deref(), Some(&rows.join("\n")[2..]));
            if let Some(s) = v.frozen.as_mut() {
                s.set_scrollback(41);
            }
            assert_eq!(&v.marks()[0..4], &[0, 0, 3, 3]);
            if let Some(s) = v.frozen.as_mut() {
                s.set_scrollback(0);
            }
            assert_eq!(v.marks()[23 * COLS + 6], 0);
        }
    }
    #[test]
    fn selection_does_not_paint_empty_terminal_padding() {
        let p = display("ab 中\r\n\r\nword");
        let mut v = frozen(&p);
        for pair in [(1, 2 * COLS + 15), (2 * COLS + 15, 1)] {
            v.selection = Some(pair);
            let marks = v.marks();
            assert_eq!(&marks[..6], &[0, 3, 3, 3, 3, 0]);
            assert!(marks[5..2 * COLS].iter().all(|m| *m == 0));
            assert_eq!(&marks[2 * COLS..2 * COLS + 5], &[3, 3, 3, 3, 0]);
        }
        v.selection = Some((7, 2 * COLS - 1));
        assert!(!v.marks().contains(&3));
    }
    #[test]
    fn reverse_selection_copy_and_wide_boundaries() {
        let mut p = display("\x1b[32m中国ab\x1b[0m\r\nsecond");
        let mut v = frozen(&p);
        v.selection = Some((COLS + 2, 1));
        p.process(b"\r\nmore text");
        assert_eq!(v.text().as_deref(), Some("中国ab\nsec"));
        v.selection = Some((1, 2));
        assert_eq!(v.text().as_deref(), Some("中国"));
        assert_eq!(&v.marks()[..5], &[3, 3, 3, 3, 0]);
        v.start_find();
        v.update(0);
        assert_eq!(&v.marks()[..5], &[2, 2, 2, 2, 0]);
    }
    #[test]
    fn search_all_history_and_wrap_around() -> Result<(), &'static str> {
        for n in [23, 24, 25, 47, 48, 49, 523, 540] {
            let p = display(&("Ab中\r\n".repeat(n) + "ab中"));
            let mut v = frozen(&p);
            v.start_find();
            v.find
                .as_mut()
                .ok_or("missing terminal view")?
                .query
                .push_str("AB中");
            v.update(0);
            let f = v.find.as_mut().ok_or("missing terminal view")?;
            assert_eq!(f.hits.len(), (n + 1).min(524));
            f.step(true);
            assert_eq!(f.current, f.hits.len() - 1);
            v.update(0);
            assert_eq!(
                v.frozen
                    .as_ref()
                    .ok_or("missing terminal view")?
                    .scrollback(),
                0
            );
            v.find.as_mut().ok_or("missing terminal view")?.step(false);
            v.update(0);
            assert_eq!(&v.marks()[..4], &[2; 4]);
        }
        Ok(())
    }
    #[test]
    fn wraps_join_but_hard_newlines_do_not() -> Result<(), &'static str> {
        let p = display(&("x".repeat(COLS - 1) + "abc\r\na\r\nbc"));
        let mut v = frozen(&p);
        v.selection = Some((COLS - 1, COLS + 1));
        assert_eq!(v.text().as_deref(), Some("abc"));
        v.start_find();
        v.update(0);
        assert_eq!(&v.marks()[COLS - 1..COLS + 2], &[2; 3]);
        assert_eq!(
            v.find.as_ref().ok_or("missing terminal view")?.hits.len(),
            1
        );
        Ok(())
    }
    #[test]
    fn clear_and_blank_scroll_do_not_displace_the_prompt() {
        let mut p = display(&("out\r\n".repeat(40) + "\x1b[H\x1b[2J\x1b[3J\x1b[2Suser@host:~$ "));
        let s = p.screen_mut();
        assert_eq!(s.scrollback_len(), 2);
        let cursor = s.cursor_position();
        for delta in [3, 3, -3, 3] {
            scroll(s, delta);
            assert_eq!(s.scrollback(), 0);
            assert_eq!(s.cursor_position(), cursor);
            assert_eq!(s.contents(), "user@host:~$ ");
            assert!(can_clear(s));
        }
        p.process(b"echo ok\r\nok");
        assert_eq!(p.screen().contents(), "user@host:~$ echo ok\nok");
    }
    #[test]
    fn scrolling_across_erased_pages_preserves_output_and_search_coordinates() {
        let mut p = display("old\r\n日志\x1b[2S\x1b[H\x1b[2J\x1b[24S\x1b[24Suser@host:~$ ");
        let s = p.screen_mut();
        assert_eq!(s.scrollback_len(), 50);
        scroll(s, 3);
        assert_eq!(s.scrollback(), 49);
        assert_eq!(s.contents(), "日志");
        scroll(s, 3);
        assert_eq!(s.contents(), "old\n日志");
        scroll(s, -3);
        assert_eq!(s.scrollback(), 0);
        assert_eq!(s.contents(), "user@host:~$ ");
        let mut v = frozen(&p);
        v.start_find();
        v.update(3);
        // One older row precedes the first visible cell at this scroll offset.
        assert_eq!(v.frozen.as_deref().map(first_cell), Some(COLS));
        v.selection = Some((COLS, COLS + 3));
        assert_eq!(v.text().as_deref(), Some("日志"));
        assert_eq!(p.screen().scrollback(), 0);
    }
    #[test]
    fn clear_keeps_prompt_and_in_flight_escape_state() {
        let mut p = display(&("line\r\n".repeat(58) + "user@server:~$ unfinished\x1b[3"));
        assert!(clear(p.screen_mut()));
        assert_eq!(p.screen().scrollback_len(), 0);
        assert_eq!(p.screen().contents(), "user@server:~$ unfinished");
        p.process(b"2m!");
        assert!(p.screen().contents().ends_with("unfinished!"));
        let mut empty = display("hello\r\nuser@server:~$ ");
        assert!(clear(empty.screen_mut()));
        let mut blocked = display("Password: ");
        assert!(!clear(blocked.screen_mut()));
        blocked.process(b"\x1b[?1049huser@host:~# x");
        assert!(!clear(blocked.screen_mut()));
    }
}
