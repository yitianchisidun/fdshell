//! Fixed-size clock columns. One shared selection band, native numeric input.
//! The centre is never scaled, blurred or painted again as the wheels move.
use crate::egui::{self, Align2, FontId, Layout, Rect, Sense, Ui, UiBuilder, vec2};
use crate::ui::theme;

fn scroll(ui: &Ui, id: egui::Id, rect: Rect) -> i32 {
    if !ui.is_enabled() || !ui.rect_contains_pointer(rect) {
        return 0;
    }
    let (delta, now) = ui.input_mut(|i| {
        let delta = if i.modifiers.any() {
            0.
        } else {
            // Consume once on the column which received the physical notch.
            // A smoothed tail may otherwise scroll a different column.
            i.smooth_scroll_delta.y = 0.;
            std::mem::take(&mut i.raw_scroll_delta.y)
        };
        (delta, i.time)
    });
    if delta == 0. {
        return 0;
    }
    ui.data_mut(|d| {
        let (last, carry) = d.get_temp::<(f64, f32)>(id).unwrap_or_default();
        let amount = (if now - last < 0.25 { carry } else { 0. }) - delta;
        let steps = (amount / 28.).trunc();
        d.insert_temp(id, (now, amount - steps * 28.));
        steps as i32
    })
}

/// A short viewport shows the same three keyboard targets without preview rows.
pub(crate) fn time_columns(ui: &mut Ui, values: &mut [u8; 3], expanded: bool) -> bool {
    let pitch = if expanded { 22. } else { 0. };
    let height = 26. + 2. * pitch;
    let column = if expanded { 46. } else { 40. };
    let (rect, _) = ui.allocate_exact_size(vec2(column * 3., height), Sense::hover());
    let row = Rect::from_center_size(rect.center(), vec2(rect.width(), 26.));
    let palette = theme::colors(ui);
    let old = *values;
    let frame = theme::field_frame(ui).corner_radius(13.);
    ui.painter().add(frame.paint(row));
    for (index, v) in values.iter_mut().enumerate() {
        let count = if index == 0 { 24 } else { 60 };
        let centre = rect.center() + vec2((index as f32 - 1.) * column, 0.);
        let size = vec2(column - 4., 26.);
        let cell = Rect::from_center_size(centre, size);
        let id = ui.id().with(("time-column", index));
        let area = Rect::from_center_size(centre, vec2(column, height));
        let offset = scroll(ui, id.with("wheel"), area);
        if offset != 0 {
            *v = (i32::from(*v) + offset).rem_euclid(count) as u8;
        }
        if expanded {
            for sign in [-1, 1] {
                let next = (i32::from(*v) + sign).rem_euclid(count) as u8;
                let r = Rect::from_center_size(
                    centre + vec2(0., sign as f32 * (13. + pitch * 0.5)),
                    vec2(column, pitch),
                );
                let hit = ui
                    .interact(r, id.with(sign), Sense::click_and_drag())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                let label = format!("{next:02}");
                hit.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, hit.enabled(), &label)
                });
                let fg = if hit.hovered() {
                    palette.primary
                } else {
                    palette.muted.gamma_multiply(0.76)
                };
                ui.painter().text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(13.),
                    fg,
                );
                if hit.clicked() {
                    *v = next;
                }
                if let Some(track) = theme::track_pointer(ui, [&hit], r) {
                    let key = hit.id.with("drag");
                    let steps = ((track.origin.y - track.pos.y) / pitch).round() as i32;
                    let ui_press = ui.input(|i| i.pointer.primary_pressed());
                    let last = ui.data_mut(|mem| {
                        let previous = if ui_press {
                            0
                        } else {
                            mem.get_temp::<i32>(key).unwrap_or(0)
                        };
                        if track.released {
                            mem.remove::<i32>(key);
                        } else {
                            mem.insert_temp(key, steps);
                        }
                        previous
                    });
                    *v = (i32::from(*v) + steps - last).rem_euclid(count) as u8;
                }
            }
        }
        let mut slot = ui.new_child(
            UiBuilder::new()
                .id_salt(id)
                .max_rect(cell)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        slot.spacing_mut().button_padding = vec2(1., 1.);
        slot.spacing_mut().interact_size = size;
        slot.spacing_mut().text_edit_width = size.x - 4.;
        slot.visuals_mut().override_text_color = Some(palette.ink);
        let hit = slot.add(super::fields::inline_number(
            egui::DragValue::new(v)
                .range(0..=count - 1)
                .speed(1. / 22.)
                .update_while_editing(false)
                .custom_formatter(|n, _| format!("{n:02.0}")),
        ));
        if hit.has_focus() {
            theme::focus(ui, cell, 10.);
        }
        if !expanded && index != 2 {
            ui.painter().text(
                centre + vec2(column * 0.5, 0.),
                Align2::CENTER_CENTER,
                ":",
                FontId::proportional(13.),
                palette.muted,
            );
        }
    }
    if old != *values {
        ui.ctx().request_repaint();
        true
    } else {
        false
    }
}
