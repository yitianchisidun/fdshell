//! ConPTY repaints its old viewport from the top after growth. vt100 instead
//! consumes history on growth. Keep PTY coordinates and presentation separate.
use super::location::Location;
use std::num::NonZeroU16;
type Parser = vt100::Parser<Location>;

pub(super) fn resize(p: &mut Parser, rows: NonZeroU16, cols: NonZeroU16) {
    if p.screen().size() != (rows, cols) {
        p.callbacks_mut().resizing();
    }
    let old = p.screen().cursor_position().0;
    p.set_size(rows, cols);
    if p.screen().alternate_screen() {
        return;
    }
    let pulled = p.screen().cursor_position().0.saturating_sub(old);
    if pulled > 0 {
        // Route pulled lines back to history before ConPTY overwrites them.
        // Swap only the screen. The live decoder may be mid-UTF8/CSI.
        let mut local = vt100::Parser::default();
        std::mem::swap(local.screen_mut(), p.screen_mut());
        local.process(format!("\x1b[{pulled}S\x1b[{pulled}A").as_bytes());
        std::mem::swap(local.screen_mut(), p.screen_mut());
        p.callbacks_mut().refill += usize::from(pulled);
    }
    trim(p);
}
pub(super) fn feed(p: &mut Parser, bytes: &[u8]) {
    p.process(bytes);
    trim(p);
}
fn trim(p: &mut Parser) {
    let n = p.callbacks().refill;
    if n == 0 || p.screen().alternate_screen() {
        return;
    }
    let s = p.screen_mut();
    let offset = s.scrollback();
    s.set_scrollback(0);
    let (rows, cols) = super::view::dimensions(s);
    let cursor = usize::from(s.cursor_position().0);
    let mut limit = n
        .min(s.scrollback_len())
        .min(rows.saturating_sub(cursor + 1));
    if cursor == 0 {
        limit = 0;
    }
    // Never obscure server output below a moved cursor.
    for r in (rows - limit..rows).rev() {
        if (0..cols).any(|c| {
            s.cell(r as u16, c as u16).is_some_and(|v| {
                v.has_contents() || v.inverse() || v.bgcolor() != vt100::Color::Default
            })
        }) {
            limit = rows - r - 1;
            break;
        }
    }
    s.set_scrollback(offset);
    p.callbacks_mut().refill = limit;
}
fn padding(p: &Parser) -> usize {
    if p.screen().alternate_screen() {
        0
    } else {
        p.callbacks().refill.min(p.screen().scrollback_len())
    }
}
pub(crate) fn scroll(p: &mut Parser, delta: isize) {
    let n = padding(p);
    let s = p.screen_mut();
    if s.scrollback() == 0 {
        s.set_scrollback(n);
    }
    super::view::scroll(s, delta);
    if s.scrollback() <= n {
        s.set_scrollback(0);
    }
}
pub(crate) fn display<T>(p: &mut Parser, f: impl FnOnce(&vt100::Screen, u16) -> T) -> T {
    let n = padding(p);
    let s = p.screen_mut();
    if n == 0 || s.scrollback() != 0 {
        return f(s, 0);
    }
    s.set_scrollback(n);
    let result = f(s, n as u16);
    s.set_scrollback(0);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_scrollback_uses_same_coordinates_for_selection_and_cursor()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut p = Parser::new_with_callbacks(
            5u16.try_into()?,
            80u16.try_into()?,
            500,
            Location::new("fixture"),
        );
        feed(&mut p, b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9");
        resize(&mut p, 8u16.try_into()?, 80u16.try_into()?);
        display(&mut p, |s, pad| {
            assert_eq!(pad, 3);
            assert_eq!(super::super::view::first_cell(s), 160);
            assert_eq!(s.contents(), "2\n3\n4\n5\n6\n7\n8\n9");
        });
        scroll(&mut p, 1);
        assert_eq!(p.screen().scrollback(), 4);
        scroll(&mut p, -1);
        assert_eq!(p.screen().scrollback(), 0);
        feed(&mut p, b"\r\n10");
        display(&mut p, |s, pad| {
            assert_eq!(pad, 2);
            assert!(s.contents().ends_with("9\n10"));
        });
        feed(&mut p, b"\x1b[2J\x1b[H$ ");
        display(&mut p, |s, pad| {
            assert_eq!(pad, 0);
            assert_eq!(s.contents().trim(), "$");
        });
        Ok(())
    }
}
