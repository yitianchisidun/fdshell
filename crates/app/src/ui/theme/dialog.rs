//! App sheets share one drag policy. Menus, anchored popovers and native
//! windows keep their own positioning and input handling.
use crate::egui::{
    self, Align2, Context, Id, PointerButton, Pos2, Rect, RichText, Sense, Ui, Vec2,
};

pub(crate) struct Dialog {
    pub(super) id: Id,
    pub(super) frame: egui::Frame,
}

// Only captions give up text selection. Addresses, fingerprints and
// error messages below them remain selectable.
pub(crate) fn dialog_heading(ui: &mut Ui, text: impl Into<RichText>) {
    dialog_label(ui, text.into().heading());
}

pub(crate) fn inspection_heading(ui: &mut Ui, text: impl Into<RichText>) -> bool {
    ui.horizontal(|ui| {
        dialog_heading(ui, text);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let close = crate::ui::close_button(ui);
            #[cfg(test)]
            ui.data_mut(|d| d.insert_temp(Id::new("inspection-close"), close.rect));
            close.clicked()
        })
        .inner
    })
    .inner
}

pub(crate) fn dialog_label(ui: &mut Ui, text: RichText) {
    ui.add(egui::Label::new(text).selectable(false));
}

#[derive(Clone, Copy, Default)]
struct Placement {
    origin: Option<Pos2>,
    grip: Option<Vec2>,
}

impl Placement {
    fn offset(&mut self, ctx: &Context, handle: Id, rect: Rect) -> Vec2 {
        let screen = ctx.content_rect();
        let button = PointerButton::Primary;
        if let Some(hit) = ctx.read_response(handle)
            && (hit.dragged_by(button) || hit.drag_stopped_by(button))
            && let Some(pointer) = ctx.pointer_interact_pos()
        {
            if hit.drag_started_by(button) || self.grip.is_none() {
                self.grip = ctx
                    .input(|i| i.pointer.press_origin())
                    .map(|p| p - rect.min);
            }
            if let Some(grip) = self.grip {
                self.origin = Some(pointer - grip);
            }
        } else {
            self.grip = None;
        }
        if let Some(pos) = &mut self.origin {
            // Keep the whole sheet reachable after a resize or page change.
            *pos = pos.clamp(screen.min, (screen.max - rect.size()).max(screen.min));
            return *pos - (screen.center() - rect.size() * 0.5);
        }
        // Avoid alternating rounded scroll bounds on fractional scales.
        let mut delta = rect.center() - screen.center();
        for axis in 0..2 {
            if delta[axis].abs() * ctx.pixels_per_point() >= 1. {
                delta[axis] = 0.;
            }
        }
        delta
    }
}

impl Dialog {
    pub(crate) fn show<T>(
        self,
        ctx: &Context,
        content: impl FnOnce(&mut Ui) -> T,
    ) -> egui::ModalResponse<T> {
        let area = egui::Modal::default_area(self.id);
        let handle = self.id.with(("caption", ctx.viewport_id()));
        let previous = egui::AreaState::load(ctx, self.id).map(|a| a.rect());
        let mut position = if ctx.memory(|m| m.areas().visible_last_frame(&area.layer())) {
            ctx.data(|d| d.get_temp::<Placement>(handle))
                .unwrap_or_default()
        } else {
            Placement::default()
        };
        let offset = previous.map_or(Vec2::ZERO, |r| position.offset(ctx, handle, r));
        ctx.data_mut(|d| d.insert_temp(handle, position));
        let style = ctx.style();
        super::modal_surface(self.id, self.frame)
            .area(
                area.anchor(Align2::CENTER_CENTER, offset)
                    .fade_in(style.animation_time > 0.),
            )
            .backdrop_color(egui::Color32::from_black_alpha(
                if style.visuals.dark_mode { 96 } else { 43 },
            ))
            .show(ctx, |ui| {
                // Register first, below close buttons, selectors and other
                // controls. No extra row, no change to scroll or frame size.
                if let Some(rect) = previous {
                    let top = ui.max_rect().top() - self.frame.total_margin().top;
                    let left = ui.max_rect().left() - self.frame.total_margin().left;
                    let caption = Rect::from_min_size(
                        egui::pos2(left, top),
                        egui::vec2(rect.width(), rect.height().min(44.)),
                    );
                    let hit = ui.interact(caption, handle, Sense::drag());
                    if hit.dragged_by(PointerButton::Primary) {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    } else {
                        hit.on_hover_cursor(egui::CursorIcon::Grab);
                    }
                }
                content(ui)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{dialog, panel_dialog};
    use super::*;
    use egui::{Event, pos2, vec2};

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn dialog_drag_follows_pointer_keeps_controls_and_resets_on_reopen() {
        for panel in [false, true] {
            let ctx = Context::default();
            let large = vec2(820., 560.);
            let mut clicks = 0;
            let mut draw = |size, show, events| {
                let mut rect = Rect::NOTHING;
                let mut close = Rect::NOTHING;
                let mut title = Pos2::ZERO;
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        if show {
                            let window = if panel {
                                panel_dialog(ctx, "test")
                            } else {
                                dialog(ctx, Id::new("test"))
                            };
                            let out = window.show(ctx, |ui| {
                                ui.set_width(300.);
                                ui.horizontal(|ui| {
                                    if panel {
                                        ui.set_height(44.);
                                    }
                                    title = ui.cursor().left_top()
                                        + vec2(15., if panel { 22. } else { 10. });
                                    dialog_heading(ui, "Review");
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let hit = ui.button("Close");
                                            close = hit.rect;
                                            clicks += usize::from(hit.clicked());
                                        },
                                    );
                                });
                                ui.add_space(12.);
                                ui.label("Selectable fingerprint text");
                                ui.add_space(85.);
                            });
                            assert!(!out.backdrop_response.clicked());
                            rect = out.response.rect;
                        }
                    },
                );
                (rect, title, close.center())
            };
            for _ in 0..4 {
                draw(large, true, vec![]);
            }
            let (original, start, _) = draw(large, true, vec![]);
            let delta = vec2(111., -56.);
            let end = start + delta;
            draw(
                large,
                true,
                vec![Event::PointerMoved(start), button(start, true)],
            );
            let (moved, _, _) = draw(large, true, vec![Event::PointerMoved(end)]);
            assert!(
                (moved.min - original.min - delta).length() < 1.5,
                "{panel} {original:?} -> {moved:?}"
            );
            draw(large, true, vec![button(end, false)]);
            let (rest, _, action) = draw(large, true, vec![]);
            assert_eq!(moved, rest);
            draw(
                large,
                true,
                vec![Event::PointerMoved(action), button(action, true)],
            );
            draw(large, true, vec![button(action, false)]);
            let blank = rest.center_top() + vec2(0., 12.);
            draw(
                large,
                true,
                vec![Event::PointerMoved(blank), button(blank, true)],
            );
            let edge = pos2(819., 559.);
            draw(large, true, vec![Event::PointerMoved(edge)]);
            let (clamped, _, _) = draw(large, true, vec![button(edge, false)]);
            assert!(
                (clamped.max - large.to_pos2()).length() < 1.5,
                "{clamped:?}"
            );
            let small = vec2(400., 265.);
            let (resized, _, _) = draw(small, true, vec![]);
            assert!(
                Rect::from_min_size(Pos2::ZERO, small)
                    .expand(1.)
                    .contains_rect(resized)
            );
            draw(large, false, vec![]);
            draw(large, true, vec![]);
            let (again, _, _) = draw(large, true, vec![]);
            assert_eq!(original, again);
            assert_eq!(clicks, 1);
        }
    }
}
