//! Code editors share one caret geometry and the terminal blink clock.
use eframe::egui::{self, Ui, vec2};

fn editor_rect(galley: &egui::Galley, cursor: egui::text::CCursor) -> egui::Rect {
    let at = galley.layout_from_cursor(cursor);
    let Some(row) = galley.rows.get(at.row) else {
        return galley.pos_from_cursor(cursor);
    };
    let height = row.height().min(super::theme::BODY + 1.);
    let center = row.height() * 0.5;
    let ink = row.visuals.mesh_bounds;
    // Fallback fonts need not be centered in the line box. Use the painted
    // extent, but never chase punctuation, blank space or oversized glyphs.
    let y = if ink.is_finite() && ink.height() >= height * 0.6 {
        let inset = height * 0.5;
        ink.center().y.clamp(inset, row.height() - inset)
    } else {
        center
    };
    egui::Rect::from_center_size(row.pos + vec2(row.x_offset(at.column), y), vec2(1., height))
}

pub(super) fn code_edit(ui: &mut Ui, edit: egui::TextEdit<'_>) -> egui::text_edit::TextEditOutput {
    let previous = std::mem::replace(&mut ui.visuals_mut().text_cursor.stroke, egui::Stroke::NONE);
    let output = edit.show(ui);
    ui.visuals_mut().text_cursor.stroke = previous;
    if ui.is_enabled()
        && output.response.has_focus()
        && let Some(range) = output.cursor_range
    {
        let rect =
            editor_rect(&output.galley, range.primary).translate(output.galley_pos.to_vec2());
        if output.response.changed() || output.response.clicked() {
            ui.scroll_to_rect(rect, None);
        }
        paint(
            ui,
            output.response.id,
            output.text_clip_rect,
            rect.center(),
            rect.height(),
            output.response.changed() || output.response.gained_focus(),
        );
    }
    output
}

pub(super) fn paint(
    ui: &mut Ui,
    id: egui::Id,
    clip: egui::Rect,
    center: egui::Pos2,
    height: f32,
    reset: bool,
) {
    let rect = egui::Rect::from_center_size(center, vec2(1., height));
    if !clip.intersects(rect) || !ui.input(|i| i.focused) {
        return;
    }
    let now = ui.input(|i| i.time);
    let since = ui.data_mut(|data| {
        let last = data.get_temp_mut_or_insert_with(id.with("blink"), || (center, now));
        if reset || last.0 != center {
            *last = (center, now);
        }
        now - last.1
    });
    let stroke = egui::Stroke::new(1.5_f32, ui.visuals().text_color());
    let previous = std::mem::replace(&mut ui.visuals_mut().text_cursor.stroke, stroke);
    egui::text_selection::visuals::paint_text_cursor(ui, &ui.painter_at(clip), rect, since);
    ui.visuals_mut().text_cursor.stroke = previous;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caret_centers_on_visible_text_at_multiple_scales() {
        let ctx = egui::Context::default();
        if let Ok(data) = std::fs::read(r"C:\Windows\Fonts\msyh.ttc") {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("zh".into(), egui::FontData::from_owned(data).into());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("zh".into());
            ctx.set_fonts(fonts);
        }
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let mut raw = egui::RawInput::default();
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(scale);
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let text = "开发前定标准,\nkey = 42\n# 中文 text\n,\n\n";
                    let g = super::super::viewer::code_layout(ui, &text, "纯文本");
                    let mut i = 0;
                    for (n, row) in g.rows.iter().enumerate() {
                        let ink = row.visuals.mesh_bounds;
                        let center = if n < 3 {
                            row.pos.y + ink.center().y
                        } else {
                            row.rect().center().y
                        };
                        for col in 0..=row.glyphs.len() {
                            let cursor = egui::text::CCursor::new(i + col);
                            let r = editor_rect(&g, cursor);
                            assert_eq!(r.center().x, g.pos_from_cursor(cursor).left());
                            assert!(
                                (r.center().y - center).abs() * scale <= 0.51,
                                "{scale} row {n} {r:?} ink {ink:?}"
                            );
                            assert!(r.top() >= row.min_y() && r.bottom() <= row.max_y());
                        }
                        i += row.glyphs.len() + 1;
                    }
                });
            });
        }
    }
}
