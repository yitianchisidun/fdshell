use super::*;

#[derive(Default)]
pub(super) struct Panes {
    pub(super) sidebar: Option<f32>,
    pub(super) compose: Option<f32>,
    pub(super) detail: Option<f32>,
}
pub(super) fn extent(ratio: Option<f32>, total: f32, default: f32, min: f32, other: f32) -> f32 {
    ratio
        .map_or(default, |n| n * total)
        .clamp(min, (total - other).max(min))
}
pub(super) fn divider(
    ui: &mut Ui,
    id: &str,
    rect: egui::Rect,
    horizontal: bool,
    ratio: &mut Option<f32>,
    total: f32,
) {
    let hit = ui
        .interact(rect, ui.id().with(id), egui::Sense::click_and_drag())
        .on_hover_cursor(if horizontal {
            egui::CursorIcon::ResizeVertical
        } else {
            egui::CursorIcon::ResizeHorizontal
        })
        .on_hover_text(l("拖动调整，双击还原"));
    let c = rect.center();
    let palette = theme::colors(ui);
    let active = hit.hovered() || hit.dragged();
    let stroke = egui::Stroke::new(1_f32, if active { palette.blue } else { palette.line });
    let handle = egui::Stroke::new(2_f32, if active { palette.blue } else { palette.muted });
    if horizontal {
        ui.painter().hline(rect.x_range(), c.y, stroke);
        ui.painter().hline(c.x - 18. ..=c.x + 18., c.y, handle);
    } else {
        ui.painter().vline(c.x, rect.y_range(), stroke);
        ui.painter().vline(c.x, c.y - 18. ..=c.y + 18., handle);
    }
    if hit.double_clicked() {
        *ratio = None;
    } else if hit.dragged()
        && let Some(point) = hit.interact_pointer_pos()
    {
        let size = if horizontal {
            ui.max_rect().bottom() - point.y
        } else {
            point.x - ui.max_rect().left()
        };
        *ratio = Some((size / total.max(1.)).clamp(0., 1.));
    }
}
