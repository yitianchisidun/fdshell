//! Shared clipped text cells and separators.
use eframe::egui::{self, Color32, FontId, Rect, Ui, vec2};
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
fn paint(ui: &Ui, rect: Rect, rich: egui::RichText, ink: Color32, right: bool) -> bool {
    let label = egui::WidgetText::from(rich).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.width() - 20.).max(1.),
        egui::TextStyle::Body,
    );
    let clipped = label.elided;
    ui.painter_at(rect).galley(
        rect.left_center()
            + vec2(
                if right {
                    rect.width() - 11. - label.size().x
                } else {
                    11.
                },
                -label.size().y * 0.5,
            ),
        label,
        ink,
    );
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
    fn tooltips_use_actual_layout_width() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = Rect::from_min_size(ui.cursor().min, vec2(120., 32.));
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
