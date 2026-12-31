//! Floating file search. No remote changes are dispatched from this panel.
use super::{egui, localize as l};
use crate::files::{
    find::{Find, Source},
    preview::{INLINE_BYTES, Preview},
    text::{Confirm, Draft},
};
use egui::{Key, Modifiers, Ui, vec2};
use tokio::runtime::Handle;

/// Keep the text field anchored while hits are collected or the scope changes.
pub(super) fn overlay(ui: &Ui, id: egui::Id) -> (egui::Area, f32, f32) {
    let rect = ui.available_rect_before_wrap().shrink(10.);
    let width = (rect.width() - 12.).clamp(260., 460.);
    let area = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(rect.right_top())
        .movable(false)
        .fade_in(false);
    (area, width, rect.height())
}

/// A hit on one of the first rows cannot scroll to the middle. Keep its
/// clearance while the worker matches the next keystroke, so typing does not
/// alternate between a displaced first line and the normal layout.
pub(super) fn leading_rows(f: &mut Find, row: Option<usize>, full: bool) -> usize {
    if !f.open || f.query.is_empty() {
        f.leading_rows = 0;
    } else if let Some(row) = row {
        let covered: usize = if full || f.replace { 4 } else { 2 };
        f.leading_rows = covered.saturating_sub(row);
    }
    f.leading_rows
}

fn replace(f: &mut Find, d: &mut Draft, all: bool, rt: &Handle, ctx: &egui::Context) {
    let Some(at) = f.selected() else { return };
    if d.saving() || d.confirm != Confirm::None || f.query.is_empty() {
        return;
    }
    let count = if all { f.hits.len } else { 1 };
    f.anchor = if all {
        0
    } else {
        at + f.replacement.len() as u64
    };
    let growth = f.replacement.len().saturating_sub(f.query.len());
    if d.wide.is_some()
        || count.saturating_mul(growth).saturating_add(d.text.len()) > INLINE_BYTES
        || (all && d.text.len() > 65536)
    {
        d.rewrite(
            rt,
            ctx,
            Some((f.query.clone(), f.replacement.clone(), (!all).then_some(at))),
        );
        f.invalidate();
        return;
    }
    let Ok(at) = usize::try_from(at) else { return };
    if !d.text.get(at..).is_some_and(|s| s.starts_with(&f.query)) {
        f.invalidate();
        return;
    }
    d.revision += 1;
    if all {
        let next = d.text.replace(&f.query, &f.replacement);
        d.replace(0..d.text.len(), &next);
    } else {
        d.replace(at..at + f.query.len(), &f.replacement);
    }
    f.invalidate();
}
pub(super) fn bar(ui: &mut Ui, id: egui::Id, v: &mut Preview, rt: &Handle) {
    let loading = v.loading();
    let logs = v.log.is_some();
    let f = &mut v.find;
    if v.log.as_ref().is_some_and(|log| log.search.open) {
        // A verified global result uses the same in-page highlighter.
        // Never draw two overlapping find bars or consume a second shortcut.
        if f.open
            && let Some(Ok(page)) = &v.result
        {
            f.poll(rt, ui.ctx(), || {
                Source::Local(std::sync::Arc::new(zeroize::Zeroizing::new(
                    page.text.clone(),
                )))
            });
        }
        return;
    }
    let draft = &mut v.draft;
    if let Some(d) = draft.as_mut() {
        match d.refresh_rewrite() {
            Ok(true) => f.invalidate(),
            Err(e) => d.notice = Some(Err(e)),
            _ => {}
        }
        if d.confirm != Confirm::None {
            return;
        }
    }
    if !ui.is_enabled()
        || egui::Popup::is_any_open(ui.ctx())
        || ui.ctx().memory(|m| m.top_modal_layer().is_some())
    {
        return;
    }
    let writable = draft
        .as_ref()
        .is_some_and(|d| d.wide.as_ref().is_none_or(|w| w.data.editable));
    let blocked = draft.as_ref().is_some_and(Draft::saving);
    let open = super::shortcuts::Action::Find.take(ui.ctx());
    let change = super::shortcuts::Action::Replace.take(ui.ctx());
    if open || change {
        f.open = true;
        f.focus = true;
        f.replace = writable && change;
        f.jump = f.selected().is_some();
    }
    if !f.open {
        return;
    }
    let composing = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))));
    let mut close = !composing && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let mut step = None;
    let mut run = None;
    let field_id = id.with("find-value");
    let replacement_id = id.with("replace-value");
    let (in_find, in_replace) = ui.memory(|m| (m.has_focus(field_id), m.has_focus(replacement_id)));
    if super::shortcuts::Action::Previous.take(ui.ctx()) {
        step = Some(true);
    } else if super::shortcuts::Action::Next.take(ui.ctx()) {
        step = Some(false);
    }
    if !composing && (in_find || in_replace || f.focus) {
        if ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter)) {
            step = Some(true);
        } else if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            if in_replace {
                run = Some(false)
            } else {
                step = Some(false)
            }
        }
    }
    let (area, width, _) = overlay(ui, id.with("file-search"));
    area.default_width(width + 12.).show(ui.ctx(), |ui| {
        super::theme::find_panel(ui, width, |ui| {
            ui.horizontal(|ui| {
                let n = f.hits.len;
                let count = if f.query.is_empty() {
                    String::new()
                } else if blocked || f.busy() || loading {
                    "…".into()
                } else if n == 0 {
                    "0".into()
                } else {
                    format!("{}/{}", f.current + 1, n)
                };
                let mut input = ui
                    .allocate_ui_with_layout(
                        vec2(
                            (width
                                - super::theme::FIND_STEP_WIDTH
                                - if writable {
                                    super::controls::action_width(
                                        ui,
                                        l("替换"),
                                        super::Role::Secondary,
                                    ) + super::theme::FIND_GAP
                                } else {
                                    0.
                                })
                            .max(74.),
                            28.,
                        ),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            super::search_field(
                                ui,
                                field_id,
                                &mut f.query,
                                l(if logs { "在当前页查找" } else { "查找" }),
                                &count,
                                28.,
                                512,
                            )
                        },
                    )
                    .inner;
                if std::mem::take(&mut f.focus) {
                    input.response.request_focus();
                    input
                        .state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(f.query.chars().count()),
                        )));
                    input.state.store(ui.ctx(), field_id);
                }
                if input.response.changed() {
                    f.anchor = 0;
                    f.changed();
                    run = None;
                }
                if let Some(back) = super::search_step(ui, f.hits.len > 0 && !blocked) {
                    step = Some(back);
                    input.response.request_focus();
                }
                if writable && super::secondary(ui, l("替换")) {
                    f.replace = !f.replace;
                    f.jump = f.selected().is_some();
                }
                close |= crate::ui::close_button(ui).clicked();
            });
            if f.replace && writable {
                ui.horizontal(|ui| {
                    ui.add(crate::ui::theme::entry(
                        crate::ui::theme::line_edit(&mut f.replacement)
                            .id(replacement_id)
                            .char_limit(2048)
                            .desired_width((width - 196.).max(60.))
                            .hint_text(l("替换")),
                    ));
                    ui.add_enabled_ui(!blocked && !loading && !f.busy() && f.hits.len > 0, |ui| {
                        if super::secondary(ui, l("替换")) {
                            run = Some(false);
                        }
                        if super::secondary(ui, l("全部替换")) {
                            run = Some(true);
                        }
                    });
                });
            }
            if let Some(error) = f.error {
                ui.colored_label(ui.visuals().error_fg_color, l(error));
            }
        });
    });
    if close {
        *f = Find::default();
        ui.memory_mut(|m| m.request_focus(id));
        return;
    }
    if blocked {
        return;
    }
    if let Some(back) = step {
        f.step(back);
    }
    if let Some(all) = run
        && !loading
        && !f.busy()
        && writable
        && let Some(d) = draft.as_mut()
    {
        replace(f, d, all, rt, ui.ctx());
    }
    if draft.as_ref().is_some_and(Draft::saving) {
        return;
    }
    if let Some(Ok(body)) = &v.result {
        f.poll(rt, ui.ctx(), || {
            if let Some(view) = draft.as_ref().and_then(|d| d.wide.as_ref()) {
                return Source::Archive(view.data.clone());
            }
            let text = draft.as_ref().map_or(&body.text, |d| &d.text);
            Source::Local(std::sync::Arc::new(zeroize::Zeroizing::new(text.clone())))
        });
    }
}

// Paint only the hits in the current galley. Byte offsets must be converted
// to character positions exactly once even for dense, non-ASCII matches.
pub(super) fn marks(
    ui: &Ui,
    f: &mut Find,
    output: &egui::text_edit::TextEditOutput,
    base: u64,
    window: Option<&crate::files::document::Window>,
) {
    if f.query.is_empty() {
        return;
    }
    let text = output.galley.text();
    let raw = |p: usize| window.map_or(p, |w| w.original(p) - w.start) as u64 + base;
    let display = |at: u64| {
        let p = at.saturating_sub(base) as usize;
        window
            .map_or(p, |w| w.displayed(w.start + p))
            .min(text.len())
    };
    if f.jump
        && let Some(at) = f.selected()
        && (base..raw(text.len())).contains(&at)
    {
        let a = display(at);
        let b = display(at + f.query.len() as u64);
        if let (Some(prefix), Some(span)) = (text.get(..a), text.get(a..b)) {
            let col = prefix.chars().count();
            let caret = |c| output.galley.pos_from_cursor(egui::text::CCursor::new(c));
            let target = caret(col)
                .union(caret(col + span.chars().count()))
                .translate(output.galley_pos.to_vec2());
            ui.scroll_to_rect(target, Some(egui::Align::Center));
            f.jump = false;
        }
    }
    let clip = output.text_clip_rect.intersect(ui.clip_rect());
    let painter = ui.painter().with_clip_rect(clip);
    let mut byte = 0;
    for row in &output.galley.rows {
        let pos = output.galley_pos + row.pos.to_vec2();
        if pos.y > clip.bottom() {
            break;
        }
        let Some(rest) = text.get(byte..) else { break };
        let line = rest.split_once('\n').map_or(rest, |p| p.0);
        if pos.y + row.height() >= clip.top() && !line.is_empty() {
            let left = row.char_at(clip.left() - pos.x).saturating_sub(1);
            let right = (row.char_at(clip.right() - pos.x) + 1).min(row.glyphs.len());
            let offset = |n: usize| line.char_indices().nth(n).map_or(line.len(), |p| p.0);
            let mut at = byte + offset(left);
            let end = byte + offset(right);
            let mut col = left;
            let start = raw(at).saturating_sub(f.query.len() as u64 - 1);
            for i in f.hits.lower(start)..f.hits.len {
                let Some(hit) = f.hits.get(i) else { break };
                if hit >= raw(end) {
                    break;
                }
                let a = display(hit).max(at);
                let b = display(hit + f.query.len() as u64).min(end);
                if b <= a {
                    continue;
                }
                let (Some(gap), Some(span)) = (text.get(at..a), text.get(a..b)) else {
                    continue;
                };
                col += gap.chars().count();
                let x = pos.x + row.x_offset(col);
                col += span.chars().count();
                at = b;
                let r = egui::Rect::from_min_max(
                    egui::pos2(x, pos.y),
                    egui::pos2(pos.x + row.x_offset(col), pos.y + row.height()),
                );
                painter.rect_filled(r, 2., ink(ui, i == f.current));
            }
        }
        byte += line.len() + 1;
    }
}
pub(super) fn ink(ui: &egui::Ui, current: bool) -> egui::Color32 {
    let p = super::theme::colors(ui);
    if current {
        p.caution.gamma_multiply(0.44)
    } else {
        p.focus.gamma_multiply(0.24)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::preview::{Page, Source as Remote, tests::sample};

    fn key(key: Key, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        }
    }
    #[test]
    fn typing_stepping_and_replacing_preserves_focus_and_never_saves() -> Result<(), &'static str> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .map_err(|_| "runtime")?;
        let ctx = egui::Context::default();
        let id = egui::Id::new("test-file-find");
        let raw = "中文 ab1\n中文 ab2\n中文 ab3\n";
        let mut v = Preview::new(Remote::new("/x", &sample(raw.len() as u64))?, true);
        v.result = Some(Ok(Page::new(raw.into())));
        v.draft = Some(Draft::new(raw)?);
        let frame = |v: &mut Preview, events: Vec<egui::Event>| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(640., 400.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| bar(ui, id, v, rt.handle()));
                },
            );
        };
        frame(&mut v, vec![key(Key::F, Modifiers::COMMAND)]);
        frame(&mut v, vec![]);
        for ch in ["中", "文", " ", "a", "b"] {
            frame(&mut v, vec![egui::Event::Text(ch.into())]);
            assert!(ctx.memory(|m| m.has_focus(id.with("find-value"))));
        }
        assert_eq!(v.find.query, "中文 ab");
        for _ in 0..100 {
            if v.find.hits.len == 3 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
            frame(&mut v, vec![]);
        }
        assert_eq!(v.find.hits.len, 3);
        frame(&mut v, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(v.find.current, 1);
        frame(&mut v, vec![key(Key::Enter, Modifiers::SHIFT)]);
        assert_eq!(v.find.current, 0);
        frame(&mut v, vec![key(Key::H, Modifiers::COMMAND)]);
        assert!(v.find.replace);
        frame(&mut v, vec![key(Key::F3, Modifiers::SHIFT)]);
        assert_eq!(v.find.current, 2);
        frame(&mut v, vec![key(Key::F3, Modifiers::NONE)]);
        assert_eq!(v.find.current, 0);
        assert!(!v.draft.as_ref().ok_or("draft")?.dirty());
        let d = v.draft.as_mut().ok_or("draft")?;
        v.find.replacement = "🌏".into();
        replace(&mut v.find, d, true, rt.handle(), &ctx);
        assert_eq!(d.text, "🌏1\n🌏2\n🌏3\n");
        assert!(d.dirty() && !d.saving());
        frame(&mut v, vec![key(Key::Escape, Modifiers::NONE)]);
        assert!(!v.find.open);
        Ok(())
    }
}
