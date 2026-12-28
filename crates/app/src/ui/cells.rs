//! Shared clipped text cells and separators.
use eframe::egui::{self, Color32, FontId, Rect, Ui};
pub(super) const TOOL_INSET: i8 = 6;
pub(super) fn caption(ui: &Ui, rect: Rect, text: &str, mono: bool, ink: Color32) {
    cell(ui, rect, text, mono, ink, false);
}
pub(super) fn cell(ui: &Ui, rect: Rect, text: &str, mono: bool, ink: Color32, right: bool) -> bool {
    styled(ui, rect, text, mono, ink, right, false)
}
pub(super) fn styled(
    ui: &Ui,
    rect: Rect,
    text: &str,
    mono: bool,
    ink: Color32,
    right: bool,
    removed: bool,
) -> bool {
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let font = if mono {
        FontId::monospace(13.)
    } else {
        FontId::proportional(13.)
    };
    let clean = text.replace(['\n', '\t', '\r'], " ");
    let rich = egui::RichText::new(clean).font(font).color(ink);
    paint(
        ui,
        rect,
        if removed { rich.strikethrough() } else { rich },
        ink,
        right,
    ) || text.contains(['\n', '\r'])
}
pub(super) fn header(ui: &Ui, rect: Rect, text: &str, ink: Color32, right: bool) -> bool {
    paint(
        ui,
        rect,
        super::bold(&text.replace(['\n', '\t', '\r'], " "), 13.).color(ink),
        ink,
        right,
    )
}
type Label = std::sync::Arc<egui::Galley>;

// Only borrow visible, unchanged values within one grid pass. Repeated
// numbers, NULLs and status labels share the same layout without extending
// the lifetime of a query, font atlas or theme beyond this frame.
#[derive(Default)]
pub(super) struct GridText<'a> {
    labels: std::collections::HashMap<(&'a str, u32, Color32), Label>,
}

impl<'a> GridText<'a> {
    pub fn draw(&mut self, ui: &Ui, rect: Rect, value: &'a str, ink: Color32, right: bool) -> bool {
        if value.len() > 64 || value.contains(['\r', '\n', '\t']) || self.labels.len() >= 256 {
            return cell(ui, rect, value, true, ink, right);
        }
        let label = self
            .labels
            .entry((value, rect.width().to_bits(), ink))
            .or_insert_with(|| {
                layout(
                    ui,
                    rect,
                    egui::RichText::new(value)
                        .font(FontId::monospace(13.))
                        .color(ink),
                )
            });
        place(ui, rect, label.clone(), ink, right)
    }
}

fn paint(ui: &Ui, rect: Rect, rich: egui::RichText, ink: Color32, right: bool) -> bool {
    place(ui, rect, layout(ui, rect, rich), ink, right)
}

fn layout(ui: &Ui, rect: Rect, rich: egui::RichText) -> Label {
    egui::WidgetText::from(rich).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.width() - 20.).max(1.),
        egui::TextStyle::Body,
    )
}

fn place(ui: &Ui, rect: Rect, label: Label, ink: Color32, right: bool) -> bool {
    let clipped = label.elided;
    let visible = rect.intersect(ui.clip_rect());
    let x = if right {
        rect.right() - 11. - label.size().x
    } else {
        rect.left() + 11.
    };
    // A partly obscured number can look like another valid value. Keep its
    // tooltip, but never show a suffix or prefix as if it were complete.
    if right && (x < visible.left() || x + label.size().x > visible.right()) {
        if visible.width() >= 22. {
            ui.painter_at(visible).text(
                visible.center(),
                egui::Align2::CENTER_CENTER,
                "…",
                FontId::proportional(13.),
                ink,
            );
        }
        return true;
    }
    let pos = egui::pos2(x, rect.center().y - label.size().y * 0.5);
    // A different clip rectangle forces a separate mesh, scissor and draw for
    // each cell. Share the viewport when the actual glyphs are entirely inside
    // the cell, including a pixel of rounding slack. Keep the exact cell clip
    // for overhangs, tall fonts and truncated text.
    let bounds = label.mesh_bounds.translate(pos.to_vec2());
    if !clipped
        && rect
            .shrink(ui.painter().pixels_per_point().recip())
            .contains_rect(bounds)
    {
        ui.painter().galley(pos, label, ink);
    } else {
        ui.painter_at(rect).galley(pos, label, ink);
    }
    clipped
}
pub(super) fn overflow(hit: &egui::Response, clipped: bool, value: &str) {
    if clipped && hit.hovered() && !hit.dragged() {
        hit.clone().on_hover_ui(|ui| {
            ui.set_max_width(420.);
            ui.add(egui::Label::new(value).wrap());
        });
    }
}
pub(super) fn line(ui: &Ui, r: Rect) {
    ui.painter_at(r).hline(
        r.x_range(),
        r.bottom() - 0.5,
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_layout_cache_separates_width_color_and_clipped_text() {
        let ctx = egui::Context::default();
        let values: Vec<_> = (0..300).map(|v| v.to_string()).collect();
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut labels = GridText::default();
                let cell = Rect::from_min_size(ui.cursor().min, egui::vec2(158., 32.));
                let ink = ui.visuals().text_color();
                for _ in 0..3 {
                    assert!(!labels.draw(ui, cell, "12345", ink, true));
                }
                assert_eq!(labels.labels.len(), 1);
                assert!(!labels.draw(ui, cell, "12345", Color32::GREEN, true));
                assert!(labels.draw(ui, cell.with_max_x(cell.left() + 32.), "12345", ink, true));
                assert_eq!(labels.labels.len(), 3);
                assert!(labels.draw(ui, cell, "abc\ndef", ink, false));
                assert_eq!(labels.labels.len(), 3);
                for text in &values {
                    let _ = labels.draw(ui, cell, text, ink, false);
                }
                assert_eq!(labels.labels.len(), 256);
            });
        });
        assert!(!out.shapes.is_empty());
    }

    #[test]
    fn clipped_number_never_looks_like_a_different_value() {
        let ctx = egui::Context::default();
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let cell_rect = Rect::from_min_size(ui.cursor().min, egui::vec2(164., 32.));
                ui.shrink_clip_rect(cell_rect.with_min_x(cell_rect.right() - 32.));
                assert!(cell(ui, cell_rect, "-136.50", true, Color32::BLACK, true));
            });
        });
        assert!(
            out.shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="…"))
        );
        assert!(
            !out.shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains("50")))
        );
    }
    #[test]
    fn tooltips_use_actual_layout_width() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = Rect::from_min_size(ui.cursor().min, egui::vec2(120., 32.));
                let color = ui.visuals().text_color();
                assert!(!cell(ui, r, "created_at", false, color, false));
                assert!(cell(
                    ui,
                    r.with_max_x(r.left() + 42.),
                    "created_at",
                    false,
                    color,
                    false
                ));
                assert!(!cell(ui, r, "1234567890", true, color, true));
            });
        });
    }
}
