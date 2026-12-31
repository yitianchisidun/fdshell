//! Terminal-only pointer selection, copy and search. Clipboard reads require a local paste gesture.
use super::{localize as l, styled_row};
use crate::terminal::view::{self, View};

use eframe::egui::{self, Color32, Event, Key, Modifiers, Ui, vec2};

/// Returns true when closing the bar should return focus to the terminal.
pub(super) fn bar(ui: &mut Ui, owner: u64, v: &mut View, enabled: bool) -> bool {
    let keyboard = enabled
        && !egui::Popup::is_any_open(ui.ctx())
        && !ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_))));
    if keyboard
        && (v.focused || v.find.is_some())
        && crate::ui::shortcuts::Action::Find.take(ui.ctx())
    {
        v.start_find();
    }
    let Some(f) = v.find.as_mut() else {
        return false;
    };
    // Clicking the live terminal leaves the panel open but gives the shell
    // its keys back, including Escape in a full-screen editor.
    let keyboard = keyboard && !f.suspended;
    let mut close = keyboard && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let mut step = None;
    let bounds = ui.available_rect_before_wrap().shrink(10.);
    let width = (bounds.width() - 14.).clamp(230., 360.);
    // The counter and navigation buttons change as we type. Their layout
    // must not determine the text editor's identity or keyboard focus.
    let id = egui::Id::new(("terminal_search", owner));
    // Never steal F3 from a running terminal application or another pane.
    if keyboard && ui.memory(|m| m.has_focus(id.with("query"))) {
        if crate::ui::shortcuts::Action::Previous.take(ui.ctx())
            || ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter))
        {
            step = Some(true);
        } else if crate::ui::shortcuts::Action::Next.take(ui.ctx())
            || ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
        {
            step = Some(false);
        }
    }
    egui::Area::new(id)
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(bounds.right_top())
        .movable(false)
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            super::theme::find_panel(ui, width, |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), 28.),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let count = if f.query.is_empty() || f.suspended {
                                String::new()
                            } else if f.hits.is_empty() {
                                "0".into()
                            } else {
                                format!("{}/{}", f.current + 1, f.hits.len())
                            };
                            ui.allocate_ui_with_layout(
                                vec2(width - super::theme::FIND_STEP_WIDTH, 28.),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let mut field = super::search_field(
                                        ui,
                                        id.with("query"),
                                        &mut f.query,
                                        l("查找当前窗口"),
                                        &count,
                                        28.,
                                        256,
                                    );
                                    // Egui retains undo stacks by widget ID. A later session must never
                                    // recover a previous terminal's selection through Ctrl+Z.
                                    field.state.clear_undoer();
                                    f.dirty |= field.response.changed();
                                    if enabled && (std::mem::take(&mut f.focus) || step.is_some()) {
                                        field.response.request_focus();
                                        if step.is_none() {
                                            let range = egui::text::CCursorRange::two(
                                                egui::text::CCursor::new(0),
                                                egui::text::CCursor::new(f.query.chars().count()),
                                            );
                                            field.state.cursor.set_char_range(Some(range));
                                        }
                                    }
                                    if field.response.has_focus() && f.suspended {
                                        f.suspended = false;
                                        f.dirty = true;
                                    }
                                    field.state.store(ui.ctx(), field.response.id);
                                },
                            );
                            if let Some(back) = super::search_step(ui, !f.hits.is_empty()) {
                                step = Some(back);
                                ui.memory_mut(|m| m.request_focus(id.with("query")));
                            }
                            close |= crate::ui::close_button(ui).clicked();
                        },
                    );
                });
            });
        });
    if f.dirty || step.is_some() {
        ui.ctx().request_repaint();
    }
    if let Some(back) = step {
        f.step(back);
    }
    if close {
        *v = View::default();
    }
    close
}

pub(super) fn copy(v: &View, ctx: &egui::Context) {
    if let Some(text) = v.text() {
        ctx.copy_text(text);
    }
}

// BusyBox vi has no 'number' option. Its unwrapped, horizontally
// scrolled viewport reports the cursor's absolute line on the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Editor {
    BusyBox { first: usize, total: usize },
    Vim,
}

pub(super) fn vi_screen(screen: &vt100::Screen) -> Option<Editor> {
    let (rows, cols) = screen.size();
    let last = rows.get() - 1;
    let cursor = screen.cursor_position().0;
    if screen.scrollback() != 0 || cursor >= last || screen.hide_cursor() {
        return None;
    }
    if !(0..cols.get()).any(|c| screen.cell(last, c).is_some_and(vt100::Cell::has_contents)) {
        return None;
    }
    let footer = screen.contents_between(last, 0, last, cols.get());
    let status = vi_status(footer.trim(), cursor as usize)?;
    // Never infer line numbers from wrapped terminal rows.
    if matches!(status, Editor::BusyBox { .. }) && (0..last).any(|r| screen.row_wrapped(r)) {
        return None;
    }
    Some(status)
}

fn vi_status(footer: &str, row: usize) -> Option<Editor> {
    let mut fields = footer.split_whitespace().rev();
    let end = fields.next()?;
    let at = fields.next()?;
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let percent = end
        .strip_suffix('%')
        .and_then(|s| s.parse::<u8>().ok())
        .filter(|&p| p <= 100);
    if ["- ", "I ", "R "].iter().any(|s| footer.starts_with(s)) {
        let (line, total) = at.split_once('/')?;
        let line = line.parse::<usize>().ok()?;
        let total = total.parse::<usize>().ok()?;
        if line <= row || line > total || line.checked_mul(100)? / total != usize::from(percent?) {
            return None;
        }
        return Some(Editor::BusyBox {
            first: line - row,
            total,
        });
    }
    let ruler = (percent.is_some()
        || matches!(
            end,
            "Top" | "Bot" | "All" | "顶端" | "底端" | "全部" | "頂端"
        ))
        && at.split_once(',').is_some_and(|(line, col)| {
            number(line) && number(col.split('-').next().unwrap_or_default())
        });
    let opened = footer.starts_with('"')
        && footer.contains("\" ")
        && at.ends_with("L,")
        && end.ends_with('B');
    (ruler || opened || footer.starts_with("-- INSERT --") || footer.starts_with("-- VISUAL --"))
        .then_some(Editor::Vim)
}

pub(super) fn menu(
    hit: &egui::Response,
    v: &mut View,
    can_clear: bool,
    editor: Option<Editor>,
    active: bool,
) -> Option<Vec<u8>> {
    let mut command = None;
    hit.context_menu(|ui| {
        ui.set_width(226.);
        let item = |ui: &mut Ui, icon: &str, name: &str, key: &str| {
            styled_row(
                ui,
                icon,
                l(name),
                false,
                super::MENU_HEIGHT,
                super::RowStyle::Shortcut,
                key,
            )
            .clicked()
        };
        v.tools = false;
        if ui
            .add_enabled_ui(active, |ui| item(ui, "paste", "粘贴", "Ctrl+V"))
            .inner
        {
            v.resume();
            ui.close();
            hit.request_focus();
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        ui.separator();
        if item(
            ui,
            "search",
            "查找",
            &crate::ui::shortcuts::Action::Find.label(ui.ctx()),
        ) {
            v.start_find();
            ui.close();
        }
        if ui
            .add_enabled_ui(can_clear && v.find.is_none(), |ui| {
                item(ui, "clear", "清空屏幕", "Ctrl+L")
            })
            .inner
        {
            v.clear = true;
            ui.close();
            hit.request_focus();
        }
        if ui
            .add_enabled_ui(v.selection.is_some(), |ui| {
                item(ui, "copy-path", "复制", "Ctrl+C")
            })
            .inner
        {
            copy(v, ui.ctx());
            ui.close();
            hit.request_focus();
        }
        if let Some(editor) = editor
            && active
            && v.find.is_none()
            && v.selection.is_none()
            && !v.reading
        {
            ui.separator();
            if matches!(editor, Editor::BusyBox { .. }) {
                let label = if v.hide_vi_numbers {
                    "显示行号"
                } else {
                    "隐藏行号"
                };
                if item(ui, "hash", label, "vi") {
                    v.hide_vi_numbers = !v.hide_vi_numbers;
                    ui.close();
                    hit.request_focus();
                }
                return;
            }
            ui.weak("Vim");
            for (icon, label, action) in [
                ("hash", "显示行号", ":set number"),
                ("view-off", "隐藏行号", ":set nonumber"),
                ("format", "语法高亮", ":syntax enable"),
            ] {
                if item(ui, icon, label, action) {
                    // Only explicit menu clicks send these fixed editor commands.
                    command = Some(format!("\x1b{action}\r").into_bytes());
                    ui.close();
                    hit.request_focus();
                }
            }
        }
    });
    command
}

pub(super) fn local_key(
    v: &mut View,
    event: &Event,
    modifiers: Modifiers,
    copy_now: &mut bool,
) -> bool {
    match event {
        Event::Key {
            key: Key::Enter,
            pressed: true,
            modifiers: m,
            ..
        } if m.is_none() && v.find.is_none() && v.reading => {
            v.resume();
            v.return_live = true;
            true
        }
        // The Windows backend emits Copy instead of a C key. Consume either
        // representation for a local selection, including a blank selection.
        // A held shortcut must never start interrupting the remote process.
        Event::Copy if v.selection.is_some() || modifiers.shift || !modifiers.ctrl => {
            *copy_now = true;
            true
        }
        Event::Key {
            key: Key::C,
            modifiers: m,
            pressed: true,
            ..
        } if m.ctrl && (m.shift || (!m.alt && v.selection.is_some())) => {
            *copy_now = true;
            true
        }
        Event::Key {
            key: Key::L,
            modifiers: m,
            pressed: true,
            ..
        } if m.ctrl && !m.shift && !m.alt && !v.alternate => {
            v.clear = true;
            true
        }
        Event::Key {
            key: Key::Escape,
            pressed: true,
            ..
        } if v.selection.is_some() => {
            v.release();
            true
        }
        _ => false,
    }
}

pub(super) fn pointer(
    ui: &Ui,
    hit: &egui::Response,
    v: &mut View,
    origin: egui::Pos2,
    cell: egui::Vec2,
    screen: &vt100::Screen,
) {
    if hit.clicked() {
        v.release();
    }
    let button = egui::PointerButton::Primary;
    if !hit.dragged_by(button) && !hit.drag_stopped_by(button) {
        return;
    }
    let Some(end) = hit
        .interact_pointer_pos()
        .or_else(|| ui.input(|i| i.pointer.latest_pos()))
    else {
        return;
    };
    let s = v.frozen.get_or_insert_with(|| Box::new(screen.clone()));
    let (rows, cols) = view::dimensions(s);
    let index = |pos: egui::Pos2| {
        let offset = pos - origin;
        let row = ((offset.y / cell.y).floor() as usize).min(rows - 1);
        let col = ((offset.x / cell.x).floor() as usize).min(cols - 1);
        row * cols + col
    };
    let start = v
        .selection
        .filter(|_| !hit.drag_started())
        .map(|a| a.0)
        .or_else(|| {
            ui.input(|i| {
                i.pointer
                    .press_origin()
                    .map(|p| view::first_cell(s) + index(p))
            })
        });
    let Some(start) = start else { return };
    let box_rect = hit.rect.intersect(ui.clip_rect());
    if hit.dragged_by(button) && !s.alternate_screen() {
        let amount = drag_speed(box_rect, end.y, cell.y);
        if amount != 0 {
            let now = ui.input(|i| i.time);
            if now >= v.next_drag {
                let next = s
                    .scrollback()
                    .saturating_add_signed(amount)
                    .min(s.scrollback_len());
                s.set_scrollback(next);
                v.next_drag = now + 0.045;
            }
            if (amount > 0 && s.scrollback() < s.scrollback_len())
                || (amount < 0 && s.scrollback() > 0)
            {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(26));
            }
        } else {
            v.next_drag = 0.;
        }
    }
    v.selection = Some((start, view::first_cell(s) + index(end)));
    v.tools = hit.drag_stopped_by(button);
    // Dragging on blank lines must not freeze new output or offer a copy
    // action for a non-existent selection. Never scan offscreen scrollback.
    if v.tools
        && start >= view::first_cell(s)
        && start < view::first_cell(s) + rows * cols
        && !v.marks().contains(&3)
    {
        v.release();
    }
}
fn drag_speed(rect: egui::Rect, y: f32, height: f32) -> isize {
    let edge = (height * 0.85).min(rect.height() * 0.25);
    let d = (rect.top() + edge - y).max(0.) - (y + edge - rect.bottom()).max(0.);
    (d / height).abs().ceil().min(6.) as isize * d.signum() as isize
}
pub(super) fn tools(
    ui: &Ui,
    hit: &egui::Response,
    v: &mut View,
    origin: egui::Pos2,
    cell: egui::Vec2,
) {
    if !v.tools || hit.context_menu_opened() || hit.dragged() {
        return;
    }
    let (Some((_, end)), Some(screen)) = (v.selection, v.frozen.as_ref()) else {
        return;
    };
    let (_, cols) = view::dimensions(screen);
    let pos = end.saturating_sub(view::first_cell(screen));
    let p = origin + vec2((pos % cols) as f32 * cell.x, (pos / cols) as f32 * cell.y);
    let bounds = hit.rect.intersect(ui.clip_rect());
    let y = if p.y - bounds.top() > 44. {
        p.y - 41.
    } else {
        p.y + cell.y + 4.
    };
    let xy = egui::pos2(
        (p.x - 34.).clamp(bounds.left(), (bounds.right() - 72.).max(bounds.left())),
        y,
    );
    egui::Area::new(hit.id.with("text_tools"))
        .order(egui::Order::Foreground)
        .fixed_pos(xy)
        .movable(false)
        .constrain_to(bounds)
        .default_size(vec2(70., 36.))
        .show(ui.ctx(), |ui| {
            super::theme::popup(ui).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.;
                    if super::icon_button(ui, "copy-path", l("复制"), crate::ui::TOOL_BUTTON)
                        .clicked()
                    {
                        copy(v, ui.ctx());
                        v.tools = false;
                        hit.request_focus();
                    }
                    if super::icon_button(ui, "search", l("查找"), crate::ui::TOOL_BUTTON).clicked()
                    {
                        v.tools = false;
                        v.start_find();
                        ui.ctx().request_repaint();
                    }
                });
            });
        });
}
// Only visible web addresses. Never follow a hidden OSC target or a system URI.
pub(super) fn links(
    bytes: &[u8],
    cols: usize,
    wrapped: &[bool],
) -> Vec<(std::ops::Range<usize>, url::Url)> {
    let mut found = Vec::new();
    if cols == 0 || !bytes.contains(&b':') {
        return found;
    }
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].eq_ignore_ascii_case(&b'h')
            || !(i == 0
                || (i.is_multiple_of(cols) && !wrapped[i / cols - 1])
                || b" \t([<\"'=,;:".contains(&bytes[i - 1]))
            || !(bytes[i..]
                .get(..8)
                .is_some_and(|x| x.eq_ignore_ascii_case(b"https://"))
                || bytes[i..]
                    .get(..7)
                    .is_some_and(|x| x.eq_ignore_ascii_case(b"http://")))
        {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len()
            && (i == start || !i.is_multiple_of(cols) || wrapped[i / cols - 1])
            && bytes[i].is_ascii_graphic()
            && !b"<>\"'\x60".contains(&bytes[i])
        {
            i += 1
        }
        if i - start > 4096
            || bytes.get(i) == Some(&0xff)
            || (i == bytes.len() && wrapped.last() == Some(&true))
        {
            continue;
        }
        let Ok(raw) = std::str::from_utf8(&bytes[start..i]) else {
            continue;
        };
        let mut target = raw.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        for (left, right) in [('(', ')'), ('[', ']')] {
            if target.ends_with(right)
                && target.matches(right).count() > target.matches(left).count()
            {
                target = &target[..target.len() - 1];
            }
        }
        let Some((_, rest)) = target.split_once("://") else {
            continue;
        };
        if rest.starts_with('/')
            || target.contains('\\')
            || rest
                .split(['/', '?', '#'])
                .next()
                .is_some_and(|a| a.contains('@'))
        {
            continue;
        }
        if let Ok(parsed) = url::Url::parse(target)
            && matches!(parsed.scheme(), "http" | "https")
            && parsed.has_host()
            && parsed.username().is_empty()
            && parsed.password().is_none()
        {
            found.push((start..start + target.len(), parsed));
        }
    }
    found
}

pub(super) fn mark_colors(mark: u8, dark: bool) -> (Color32, Color32) {
    let p = super::theme::palette(dark);
    match mark {
        3 => (p.selection, p.selection_ink),
        2 => (p.current, p.current_ink),
        _ => (p.match_fill, p.match_ink),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vi_status_requires_an_editor_footer_not_a_shell_command() {
        for line in [
            "\"test.conf\" 51L, 1820B     1,1   顶端",
            "128,6-12   25%",
            "- /tmp/test 1/80 1%",
            "\"test.conf\" 51L, 1820B",
        ] {
            assert!(vi_status(line, 0).is_some(), "{line}");
        }
        for line in [
            "user@host:~$ vi file",
            "Password:",
            "100%",
            "(END)",
            "1/30 3%",
            "1,2",
        ] {
            assert!(vi_status(line, 0).is_none(), "{line}");
        }
    }

    #[test]
    fn editor_gutter_tracks_remote_lines_and_skips_ambiguous_screens() {
        assert_eq!(
            vi_status("I /tmp/test 104/160 65%", 3),
            Some(Editor::BusyBox {
                first: 101,
                total: 160
            })
        );
        assert_eq!(vi_status("- /tmp/test 1/160 0%", 3), None);
        assert_eq!(vi_status("- /tmp/test 0/0 0%", 0), None);
        assert_eq!(
            vi_status(
                "- /tmp/test 18446744073709551615/18446744073709551615 100%",
                0
            ),
            None
        );
        let mut term = vt100::Parser::default();
        term.process(b"\x1b[24;1H- /tmp/test 1/160 0%\x1b[H");
        assert!(vi_screen(term.screen()).is_some());
        term.process(&[b'x'; 100]);
        term.process(b"\x1b[H");
        assert!(vi_screen(term.screen()).is_none());
    }

    #[test]
    fn f3_stays_local_to_a_focused_search() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let mut parser = vt100::Parser::default();
        parser.process(b"ab ab ab");
        let mut view = View {
            frozen: Some(Box::new(parser.screen().clone())),
            ..Default::default()
        };
        view.start_find();
        view.find.as_mut().ok_or("search")?.query.push_str("ab");
        for (modifiers, expected) in [
            (None, 0),
            (Some(Modifiers::SHIFT), 2),
            (Some(Modifiers::NONE), 0),
        ] {
            let mut input = egui::RawInput::default();
            if let Some(modifiers) = modifiers {
                input.events.push(Event::Key {
                    key: Key::F3,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                });
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(!bar(ui, 9, &mut view, true));
                    view.update(0);
                });
            });
            assert_eq!(view.find.as_ref().ok_or("search")?.current, expected);
        }
        Ok(())
    }

    #[test]
    fn search_leaves_composition_and_live_terminal_keys_alone() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let mut parser = vt100::Parser::default();
        parser.process(b"ab ab");
        let mut view = View {
            frozen: Some(Box::new(parser.screen().clone())),
            ..Default::default()
        };
        view.start_find();
        view.find.as_mut().ok_or("search")?.query.push_str("ab");
        let key = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let frame = |view: &mut View, events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        assert!(!bar(ui, 9, view, true));
                        view.update(0);
                    });
                },
            );
        };
        frame(&mut view, vec![]);
        frame(&mut view, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(view.find.as_ref().ok_or("search")?.current, 1);
        frame(&mut view, vec![key(Key::Enter, Modifiers::SHIFT)]);
        assert_eq!(view.find.as_ref().ok_or("search")?.current, 0);
        frame(
            &mut view,
            vec![
                Event::Ime(egui::ImeEvent::Enabled),
                key(Key::Escape, Modifiers::NONE),
            ],
        );
        view.resume();
        ctx.memory_mut(|m| {
            m.surrender_focus(egui::Id::new(("terminal_search", 9_u64)).with("query"))
        });
        frame(&mut view, vec![key(Key::Escape, Modifiers::NONE)]);
        assert!(ctx.input(|i| i.key_pressed(Key::Escape)));
        assert!(!view.searching());
        Ok(())
    }

    #[test]
    fn typing_keeps_focus_when_the_match_counter_appears() -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        let mut parser = vt100::Parser::default();
        parser.process("a中 ab".as_bytes());
        let mut view = View {
            frozen: Some(Box::new(parser.screen().clone())),
            ..Default::default()
        };
        view.start_find();
        for (text, expected, hits) in [
            ("", "", 0),
            ("a", "a", 2),
            ("中", "a中", 1),
            ("z", "a中z", 0),
        ] {
            let mut input = egui::RawInput::default();
            if !text.is_empty() {
                input.events.push(Event::Text(text.into()));
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(!bar(ui, 7, &mut view, true));
                    view.update(0);
                });
            });
            let find = view.find.as_ref().ok_or("missing search")?;
            assert_eq!(find.query.as_str(), expected);
            assert_eq!(find.hits.len(), hits);
            assert!(ctx.wants_keyboard_input());
        }
        Ok(())
    }

    #[test]
    fn enter_in_history_is_local_and_edge_drag_changes_direction() {
        let r = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(240., 200.));
        assert_eq!(drag_speed(r, 100., 20.), 0);
        assert_eq!(drag_speed(r, 2., 20.), 1);
        assert_eq!(drag_speed(r, 400., 20.), -6);
        let mut v = View {
            reading: true,
            ..Default::default()
        };
        let event = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let mut copy = false;
        assert!(local_key(&mut v, &event, Modifiers::NONE, &mut copy) && v.return_live);
        v.start_find();
        assert!(!local_key(&mut v, &event, Modifiers::NONE, &mut copy));
    }
    #[test]
    fn only_visible_web_targets_are_interactive() {
        let raw = b"See (https://ubuntu.com/esm). http://localhost:8080/foo?x=1&b=2";
        let targets = links(raw, raw.len(), &[false]);
        assert_eq!(targets.len(), 2);
        assert_eq!(&raw[targets[0].0.clone()], b"https://ubuntu.com/esm");
        for data in [
            "file:///tmp/a",
            "javascript:alert(1)",
            "https://user@example.org",
            "https://good.test\\@x",
            "xhttp://test",
            "http:///test",
            "https://host:99999",
        ] {
            assert!(links(data.as_bytes(), data.len(), &[false]).is_empty());
        }
        let text = b"https://host/a  ";
        assert_eq!(
            links(text, 8, &[true, false])[0].1.as_str(),
            "https://host/a"
        );
        assert!(links(text, 8, &[false, false]).is_empty());
    }
    #[test]
    fn ctrl_c_with_selection_stays_local_for_copy_and_raw_shortcuts() {
        for mods in [Modifiers::CTRL, Modifiers::CTRL | Modifiers::COMMAND] {
            let mut v = View {
                selection: Some((6, 2)),
                ..View::default()
            };
            let key = Event::Key {
                key: Key::C,
                physical_key: Some(Key::C),
                pressed: true,
                repeat: false,
                modifiers: mods,
            };
            for event in [&Event::Copy, &key] {
                let mut copy = false;
                assert!(local_key(&mut v, event, mods, &mut copy));
                assert!(copy);
                assert!(v.selection.is_some());
            }
            v.release();
            for event in [&Event::Copy, &key] {
                let mut copy = false;
                assert!(!local_key(&mut v, event, mods, &mut copy));
                assert!(!copy);
                assert_eq!(crate::ui::ssh::input(event), Some(vec![3]));
            }
        }
    }
    #[test]
    fn ctrl_c_is_interrupt_and_shift_copy_is_local() {
        let mut v = View::default();
        let mut copy = false;
        assert!(!local_key(&mut v, &Event::Copy, Modifiers::CTRL, &mut copy));
        assert!(!copy);
        assert!(local_key(
            &mut v,
            &Event::Copy,
            Modifiers::CTRL | Modifiers::SHIFT,
            &mut copy
        ));
        assert!(copy);
    }
}
