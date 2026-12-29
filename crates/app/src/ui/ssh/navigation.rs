//! Navigation for the shared SSH and container PTY. Never infer an editor
//! from a command or file name. Nested programs negotiate modes independently.
use super::*;
use vt100::{MouseProtocolEncoding as Encoding, MouseProtocolMode as Mode};

pub(super) fn key(key: Key, m: egui::Modifiers, application: bool) -> Option<Vec<u8>> {
    if m.mac_cmd {
        return None;
    }
    let code = match key {
        Key::Tab if m == egui::Modifiers::SHIFT => return Some(b"\x1b[Z".to_vec()),
        Key::ArrowUp => b'A',
        Key::ArrowDown => b'B',
        Key::ArrowRight => b'C',
        Key::ArrowLeft => b'D',
        Key::Home => b'H',
        Key::End => b'F',
        Key::Insert => b'2',
        Key::Delete => b'3',
        Key::PageUp => b'5',
        Key::PageDown => b'6',
        _ => return None,
    };
    let modifier = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    let tilde = code.is_ascii_digit();
    if modifier == 1 {
        return Some(if tilde {
            vec![27, b'[', code, b'~']
        } else {
            vec![27, if application { b'O' } else { b'[' }, code]
        });
    }
    Some(vec![
        27,
        b'[',
        if tilde { code } else { b'1' },
        b';',
        b'0' + modifier,
        if tilde { b'~' } else { code },
    ])
}

// Keep each scroll burst at its original position among keystrokes. Coalesce
// high-resolution deltas only while direction and modifiers stay the same.
pub(super) fn wheels(
    s: &vt100::Screen,
    allow_scroll: bool,
    events: &[Event],
    offset: egui::Vec2,
    cell: egui::Vec2,
) -> std::collections::VecDeque<(usize, Vec<u8>)> {
    let mut packets = std::collections::VecDeque::new();
    if s.scrollback() != 0 {
        return packets;
    }
    let mut remaining = 4;
    let mut index = 0;
    for group in events.chunk_by(|a, b| matches!(
        (a, b),
        (Event::MouseWheel { modifiers: ma, delta: da, .. }, Event::MouseWheel { modifiers: mb, delta: db, .. })
        if ma == mb && da.y.signum() == db.y.signum()
    )) {
        let start = index;
        index += group.len();
        let Event::MouseWheel { modifiers: m, .. } = &group[0] else {
            continue;
        };
        if m.shift || m.ctrl || m.command || m.mac_cmd {
            continue;
        }
        let steps = group.iter().map(|e| match e {
            Event::MouseWheel { unit, delta, .. } if delta.y != 0. => match unit {
                egui::MouseWheelUnit::Line => delta.y,
                egui::MouseWheelUnit::Page => delta.y.signum() * 4.,
                egui::MouseWheelUnit::Point => delta.y / 40.,
            },
            _ => 0.,
        }).sum::<f32>();
        if !steps.is_finite() || steps == 0. {
            continue;
        }
        let n = (steps.abs().round().max(1.) as usize).min(remaining);
        let arrows = m.alt || matches!(s.mouse_protocol_mode(), Mode::None | Mode::Press);
        if arrows && !(m.alt || (s.alternate_screen() && allow_scroll)) {
            continue;
        }
        let Some(packet) = wheel_packet(s, offset, cell, steps > 0., arrows, n) else { continue; };
        packets.push_back((start, packet));
        remaining -= n;
        if remaining == 0 {
            break;
        }
    }
    packets
}

fn wheel_packet(
    s: &vt100::Screen,
    offset: egui::Vec2,
    cell: egui::Vec2,
    up: bool,
    arrows: bool,
    n: usize,
) -> Option<Vec<u8>> {
    if arrows {
        let code = if up { b'A' } else { b'B' };
        return Some([27, if s.application_cursor() { b'O' } else { b'[' }, code].repeat(3 * n));
    }
    let (rows, cols) = s.size();
    let x = (offset.x / cell.x)
        .floor()
        .clamp(0., f32::from(cols.get() - 1)) as u32
        + 1;
    let y = (offset.y / cell.y)
        .floor()
        .clamp(0., f32::from(rows.get() - 1)) as u32
        + 1;
    let button = if up { 64u8 } else { 65 };
    let packet = match s.mouse_protocol_encoding() {
        Encoding::Sgr => format!("\x1b[<{button};{x};{y}M").into_bytes(),
        Encoding::Utf8 => format!(
            "\x1b[M{}{}{}",
            char::from(button + 32),
            char::from_u32(32 + x.min(2015))?,
            char::from_u32(32 + y.min(2015))?
        )
        .into_bytes(),
        Encoding::Default => vec![
            27,
            b'[',
            b'M',
            button + 32,
            32 + x.min(223) as u8,
            32 + y.min(223) as u8,
        ],
    };
    Some(packet.repeat(n))
}
