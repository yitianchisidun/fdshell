//! Only the visible lines participate in shaping, syntax colouring and hit testing.
use super::{egui, viewer::layout_rows};
use crate::files::{document::Lines, find::Find, text::Draft};
use egui::{Id, Ui, vec2};
use tokio::runtime::Handle;

const ROW: f32 = 21.;
const PAD: f32 = 12.;

struct Section<'a> {
    id: Id,
    lang: &'a str,
    base: u64,
    offset: usize,
    editable: bool,
    revision: u64,
    rows: usize,
}
impl Section<'_> {
    fn draw(
        &self,
        ui: &mut Ui,
        viewport: egui::Rect,
        lines: &Lines,
        text: &str,
        search: &mut Find,
        ruling: &super::viewer::ruling::Ruling,
    ) -> Option<(std::ops::Range<usize>, String)> {
        let first = ((viewport.top() - PAD) / ROW).max(0.) as usize;
        let last = (viewport.bottom() / ROW).ceil() as usize + 2;
        if last <= self.offset || first >= self.offset + self.rows {
            return None;
        }
        // Align the overscan band so a few wheel ticks reuse the same text layout.
        let start = (first.saturating_sub(self.offset) / 16 * 16).saturating_sub(8);
        let end = (last.saturating_sub(self.offset).div_ceil(16) * 16 + 8).min(lines.len());
        let window = lines.window(text, start..end);
        let mut value = if self.editable {
            window.value.clone()
        } else {
            String::new()
        };
        let origin = ui.max_rect().min
            + vec2(
                ruling.left,
                PAD + ROW * (search.leading_rows + self.offset + start) as f32,
            );
        let size = vec2(
            (ui.max_rect().width() - ruling.left - 14.).max(20.),
            ROW * (end - start) as f32,
        );
        let rect = egui::Rect::from_min_size(origin, size);
        let mut sub = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        // An intermediate block can end with LF. Its extra empty row belongs
        // to the next block and must not intercept that block's clicks.
        let mut clip = sub.clip_rect();
        clip.max.y = clip.max.y.min(origin.y + ROW * (self.rows - start) as f32);
        sub.set_clip_rect(clip);
        sub.spacing_mut().item_spacing = egui::Vec2::ZERO;
        let mut layout = |ui: &Ui, buffer: &dyn egui::TextBuffer, _: f32| {
            layout_rows(ui, buffer, self.lang, Some(ROW as u8))
        };
        let id = self.id.with("viewport-editor");
        let key = id.with("slice");
        let identity = (self.base, window.start, self.revision, self.editable);
        let previous = ui.data_mut(|m| {
            let previous = m.get_temp::<(u64, usize, u64, bool)>(key);
            m.insert_temp(key, identity);
            previous
        });
        if previous != Some(identity) {
            egui::text_edit::TextEditState::default().store(ui.ctx(), id);
            if previous.is_some() {
                ui.memory_mut(|m| m.surrender_focus(id));
            }
        }
        let mut readonly = window.value.as_str();
        let buffer: &mut dyn egui::TextBuffer = if self.editable {
            &mut value
        } else {
            &mut readonly
        };
        let edit = egui::TextEdit::multiline(buffer)
            .id(id)
            .frame(false)
            .margin(egui::Margin::ZERO)
            .desired_width(size.x)
            .min_size(size)
            .code_editor()
            .font(egui::FontId::monospace(super::theme::BODY))
            .cursor_at_end(false)
            .layouter(&mut layout);
        let output = ruling.edit(&mut sub, edit, self.offset + start, self.rows - start);
        ui.expand_to_include_rect(rect.union(output.response.rect));
        if output.response.changed() && self.editable {
            let (range, inserted) = window.diff(&value);
            return Some((range, inserted.to_owned()));
        }
        if search.hits.len > 0 {
            super::file_find::marks(
                &sub,
                search,
                &output,
                self.base + window.start as u64,
                Some(&window),
            );
        }
        None
    }
}
pub(super) fn editor(
    ui: &mut Ui,
    id: Id,
    d: &mut Draft,
    lang: &str,
    search: &mut Find,
    rt: &Handle,
) {
    let active = d.can_type();
    let mut area = egui::ScrollArea::both()
        .auto_shrink([false, false])
        .animated(false)
        .id_salt(id);
    let mut locating = false;
    let mut selected = None;
    if search.jump
        && let Some(at) = search.selected()
    {
        selected = if let Some(view) = &mut d.wide {
            let i = view
                .offsets
                .partition_point(|&(p, _)| p <= at)
                .saturating_sub(1);
            if let Err(e) = view.request(rt, ui.ctx(), i) {
                d.notice = Some(Err(e));
                search.jump = false;
            }
            locating = !view.parts.contains_key(&i);
            view.parts
                .get(&i)
                .map(|p| view.offsets[i].1 + p.lines.row((at - view.offsets[i].0) as usize))
        } else {
            d.lines.as_ref().map(|lines| lines.row(at as usize))
        };
    }
    let top = super::file_find::leading_rows(search, selected, false) as f32 * ROW;
    if let Some(row) = selected {
        area = area.vertical_scroll_offset(
            (top + row as f32 * ROW - ui.available_height() * 0.48).max(0.),
        );
    }
    let total = d
        .wide
        .as_ref()
        .and_then(|v| v.offsets.last().map(|v| v.1))
        .or_else(|| d.lines.as_ref().map(Lines::len))
        .unwrap_or(1);
    let ruling = super::viewer::ruling::Ruling::new(ui, total, false);
    let output = area.show_viewport(ui, |ui, viewport| {
        ruling.clip(ui);
        let viewport = viewport.translate(vec2(0., -top));
        ui.set_min_height(top + total as f32 * ROW + 2. * PAD);
        if let Some(view) = &mut d.wide {
            let first = ((viewport.top() - PAD) / ROW).max(0.) as usize;
            let i = view.offsets[..view.data.len()]
                .partition_point(|&(_, r)| r <= first)
                .saturating_sub(1);
            if !locating && let Err(e) = view.request(rt, ui.ctx(), i) {
                d.notice = Some(Err(e));
                return;
            }
            for block in i..(i + 3).min(view.data.len()) {
                let Some(part) = view.parts.get_mut(&block) else {
                    continue;
                };
                let (base, offset) = view.offsets[block];
                let info = Section {
                    id: id.with(block % 4),
                    revision: d.revision,
                    rows: view.offsets[block + 1].1 - offset,
                    lang,
                    base,
                    offset,
                    editable: active && view.data.editable,
                };
                if let Some((range, inserted)) =
                    info.draw(ui, viewport, &part.lines, &part.text, search, &ruling)
                {
                    if part.text.len() - range.len() + inserted.len() > u32::MAX as usize {
                        d.notice = Some(Err(crate::files::text::INVALID));
                        return;
                    }
                    view.edit(block, range, &inserted);
                    d.note_edit();
                    search.invalidate();
                    ui.ctx().request_repaint();
                    break;
                }
            }
        } else if let Some(lines) = d.lines.as_ref() {
            let info = Section {
                id,
                lang,
                base: 0,
                offset: 0,
                editable: active,
                revision: d.revision,
                rows: lines.len(),
            };
            if let Some((range, inserted)) =
                info.draw(ui, viewport, lines, &d.text, search, &ruling)
            {
                d.replace(range, &inserted);
                search.invalidate();
                ui.ctx().request_repaint();
            }
        }
    });
    super::chrome::protect_scroll(ui.ctx(), &output);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::find::Source;
    use std::time::Instant;
    #[test]
    fn jump_to_last_and_first_without_rendering_the_document() -> Result<(), &'static str> {
        let profile = std::env::var_os("FDSHELL_PERF").is_some();
        let rows = if profile { 300_000 } else { 4000 };
        let raw = format!(
            "needle-start\n{}needle-end",
            "0123456789abcdef0123456789abcdef row content\n".repeat(rows)
        );
        let mut d = Draft::new(&raw)?;
        let mut find = Find::default();
        find.query = "needle".into();
        find.hits = Source::Local(std::sync::Arc::new(zeroize::Zeroizing::new(raw)))
            .search("needle", || false)?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|_| "runtime")?;
        let ctx = egui::Context::default();
        let mut elapsed = Vec::new();
        for n in 0..if profile { 23 } else { 4 } {
            find.step(n % 2 == 1);
            let start = Instant::now();
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(840., 520.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor(ui, Id::new("sample"), &mut d, "ini", &mut find, rt.handle())
                    });
                },
            );
            elapsed.push(start.elapsed().as_micros());
            let expected = if n % 2 == 0 {
                "needle-end"
            } else {
                "needle-start"
            };
            assert!(out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(label) if label.galley.text().contains(expected))),"missing target {expected} on frame {n}");
            assert!(!find.jump);
        }
        if profile {
            elapsed[3..].sort_unstable();
            eprintln!(
                "PERF virtual rows {rows} jump median {} us p95 {} us",
                elapsed[12], elapsed[21]
            );
        }
        Ok(())
    }
}
