//! Mouse placement in a visible shell prompt. The PTY owns the insertion
//! point and echoes all edits. Never replay input or submit a command.
use super::{console, egui, hints, navigation};
use egui::{Key, Modifiers, Vec2};
use vt100::{MouseProtocolMode, Screen};

// egui counts rapid clicks by time alone, including clicks on other widgets.
// Suppress only repeats at the same place while waiting for remote echo.
pub(super) fn distinct_click(hit: &egui::Response, pos: egui::Pos2, s: &Screen) -> bool {
    let id = hit.id.with("last-prompt-click");
    let cursor = s.cursor_position();
    let last = hit.ctx.data_mut(|data| {
        let previous = data.get_temp::<(egui::Pos2, (u16, u16))>(id);
        data.insert_temp(id, (pos, cursor));
        previous
    });
    !(hit.double_clicked() || hit.triple_clicked())
        || last.is_none_or(|(p, previous)| previous != cursor || p.distance(pos) > 3.)
}

// ConPTY may redraw a soft wrap as a hard line break. Record only grid
// geometry at input time. Do not scan history for a prompt on a click.
pub(super) fn input_origin(s: &Screen) -> Option<(usize, u16)> {
    if s.alternate_screen() || s.hide_cursor() || s.scrollback() != 0 {
        return None;
    }
    let (row, _) = s.cursor_position();
    let width = s.size().1.get();
    let mut line = s.contents_between(row, 0, row, width);
    line.push(' '); // A trailing prompt space can be an empty cell.
    hints::prompt(line.as_bytes())?;
    Some((s.scrollback_len() + usize::from(row), width))
}

pub(super) fn arrows(
    s: &Screen,
    pad: u16,
    offset: Vec2,
    cell: Vec2,
    origin: Option<(usize, u16)>,
) -> Option<Vec<u8>> {
    if s.alternate_screen()
        || s.hide_cursor()
        || s.scrollback() != usize::from(pad)
        || s.mouse_protocol_mode() != MouseProtocolMode::None
        || offset.x < 0.
        || offset.y < 0.
        || !offset.is_finite()
        || console::vi_screen(s).is_some()
    {
        return None;
    }
    let (height, width) = s.size();
    let cols = usize::from(width.get());
    let (row, col) = s.cursor_position();
    let row = row.checked_add(pad)?;
    let y = (offset.y / cell.y) as u16;
    let x = (offset.x / cell.x) as usize;
    if row >= height.get() || y >= height.get() || x >= cols {
        return None;
    }
    // Prefer explicit VT wraps. A flattened continuation also needs a
    // known, still visible input origin and no gap at any row boundary.
    let mut top = row;
    while top > 0 && s.row_wrapped(top - 1) {
        top -= 1;
    }
    let mut bottom = row;
    while bottom + 1 < height.get() && s.row_wrapped(bottom) {
        bottom += 1;
    }
    if let Some((absolute, original_width)) = origin
        && original_width == width.get()
        && let Some(first) = absolute.checked_sub(s.scrollback_len() - s.scrollback())
        && let Ok(first) = u16::try_from(first)
        && first <= top
        && first <= y
        && (first..bottom.max(y)).all(|r| {
            s.row_wrapped(r)
                || s.cell(r, width.get() - 1)
                    .is_some_and(|c| c.has_contents() || c.is_wide_continuation())
        })
    {
        top = first;
        bottom = bottom.max(y);
    }
    if !(top..=bottom).contains(&y) || s.row_wrapped(bottom) {
        return None;
    }
    let index = |r: u16, c: usize| usize::from(r - top) * cols + c;
    let cursor = index(row, usize::from(col));
    let target = index(y, x);
    let size = index(bottom, cols);
    if target == cursor || size > 8192 || cursor > size {
        return None;
    }

    // Match the same cell coordinates as prompt colouring and clickable links.
    let at = |i: usize| s.cell(top + (i / cols) as u16, (i % cols) as u16);
    let mut line = vec![b' '; size];
    let mut end = cursor;
    for (i, byte) in line.iter_mut().enumerate() {
        let c = at(i)?;
        if c.has_contents() {
            *byte = match c.contents().as_bytes() {
                [ascii] => *ascii,
                _ => 0xff,
            };
            end = end.max(i + 1 + usize::from(c.is_wide()));
        }
    }
    let (_, marker) = hints::prompt(&line)?;
    let start = marker + 2;
    if cursor < start || target < start || target > end || start == end {
        return None;
    }
    if line
        .chunks_exact(cols)
        .skip(1)
        .any(|r| hints::prompt(r).is_some())
    {
        return None;
    }
    let wrapped: Vec<_> = (top..=bottom).map(|r| r < bottom).collect();
    if console::links(&line, cols, &wrapped)
        .iter()
        .any(|(range, _)| range.contains(&target))
    {
        return None;
    }
    // A wide glyph occupies two cells but needs one arrow. Complex grapheme
    // boundaries are shell-dependent, so do not guess across them.
    let mut count = 0;
    for i in cursor.min(target)..cursor.max(target) {
        let c = at(i)?;
        if c.is_wide_continuation() {
            continue;
        }
        if c.contents().chars().nth(1).is_some() || c.inverse() {
            return None;
        }
        count += 1;
    }
    // A single bounded channel write, regardless of the network round trip.
    if !(1..=1024).contains(&count) {
        return None;
    }
    let key = if target < cursor {
        Key::ArrowLeft
    } else {
        Key::ArrowRight
    };
    Some(navigation::key(key, Modifiers::NONE, s.application_cursor())?.repeat(count))
}

#[cfg(test)]
mod tests {
    use super::*;
    const PROMPT: &str = "root@host:/work# ";
    fn click(p: &vt100::Parser, row: usize, col: usize) -> Option<Vec<u8>> {
        arrows(
            p.screen(),
            0,
            egui::vec2(col as f32 + 0.5, row as f32 + 0.5),
            Vec2::splat(1.),
            None,
        )
    }

    #[test]
    fn prompt_click_counts_glyphs_and_soft_wraps_in_both_directions() {
        let mut p = vt100::Parser::default();
        p.process(format!("{PROMPT}ab中文z").as_bytes());
        assert_eq!(click(&p, 0, PROMPT.len() + 2), Some(b"\x1b[D".repeat(3)));
        assert_eq!(click(&p, 0, PROMPT.len() + 3), Some(b"\x1b[D".repeat(2)));
        p.process(b"\x1b[?1h\x1b[5D");
        assert_eq!(click(&p, 0, PROMPT.len() + 6), Some(b"\x1bOC".repeat(2)));
        let mut p = vt100::Parser::default();
        p.process(format!("{PROMPT}{}", "x".repeat(90)).as_bytes());
        assert_eq!(click(&p, 0, PROMPT.len() + 5), Some(b"\x1b[D".repeat(85)));
        p.process(b"\x1b[1;20H");
        assert_eq!(click(&p, 1, 5), Some(b"\x1b[C".repeat(66)));
    }

    #[test]
    fn prompt_click_requires_an_active_origin_for_flattened_wraps() {
        let mut p = vt100::Parser::default();
        p.process(PROMPT.as_bytes());
        let origin = input_origin(p.screen());
        assert_eq!(origin, Some((0, 80)));
        p.process(format!("{}\r\nnext", "x".repeat(80 - PROMPT.len())).as_bytes());
        let target = egui::vec2(30., 0.);
        assert_eq!(arrows(p.screen(), 0, target, Vec2::splat(1.), None), None);
        assert_eq!(
            arrows(p.screen(), 0, target, Vec2::splat(1.), origin),
            Some(b"\x1b[D".repeat(54))
        );
        p.process(b"\x1b[1;80H\x1b[K\x1b[2;5H");
        assert_eq!(arrows(p.screen(), 0, target, Vec2::splat(1.), origin), None);
    }

    #[test]
    fn prompt_click_ignores_non_input_links_and_terminal_modes() {
        for mode in ["\x1b[?25l", "\x1b[?1000h", "\x1b[?1049h", ""] {
            let mut p = vt100::Parser::default();
            p.process(format!("{mode}{PROMPT}abc\r\n{PROMPT}curl https://example.org").as_bytes());
            for (r, c) in [
                (0, PROMPT.len()),
                (1, 2),
                (1, 72),
                (1, PROMPT.len() + 8),
                (2, 0),
            ] {
                assert_eq!(click(&p, r, c), None);
            }
            assert_eq!(click(&p, 1, PROMPT.len()).is_some(), mode.is_empty());
        }
        for line in [
            "Password: ************",
            "arbitrary output here",
            "root@host:/work# e\u{301}",
        ] {
            let mut p = vt100::Parser::default();
            p.process(line.as_bytes());
            assert_eq!(click(&p, 0, PROMPT.len()), None);
        }
    }
}
