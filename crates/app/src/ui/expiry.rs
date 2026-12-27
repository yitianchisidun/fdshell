//! Edit the entire key's TTL without changing the visible value.
use super::{Profile, localize as l, primary, secondary, theme};
use crate::keys::{Expiry, Snapshot};
use eframe::egui::{self, Ui};
pub(super) fn button(ui: &mut Ui, p: &Profile, k: &Snapshot) -> egui::Response {
    let ttl = if k.ttl < 0 {
        l("永久").to_owned()
    } else {
        let remaining = (k.ttl - k.started.elapsed().as_secs() as i64).max(0);
        if remaining > 0 && ui.is_rect_visible(ui.available_rect_before_wrap()) {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        format!("{remaining} s")
    };
    let label = format!("TTL  {ttl}");
    ui.add_enabled_ui(!p.protect && k.edit.is_none() && !k.loading(), |ui| {
        let galley = ui.painter().layout_no_wrap(
            label.clone(),
            egui::FontId::proportional(theme::BODY),
            theme::colors(ui).heading,
        );
        // Keep the anchored popup still even across a change in digit count.
        let width = if k.ttl > 0 {
            let widest = format!("TTL  {} s", "8".repeat(k.ttl.to_string().len().max(3)));
            ui.painter()
                .layout_no_wrap(
                    widest,
                    egui::FontId::proportional(theme::BODY),
                    theme::colors(ui).heading,
                )
                .size()
                .x
                .max(galley.size().x)
        } else {
            galley.size().x
        };
        let (r, hit) = ui.allocate_exact_size(egui::vec2(width + 54., 28.), egui::Sense::click());
        let palette = theme::colors(ui);
        theme::picker_face(
            ui,
            r,
            &hit,
            egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&hit)),
        );
        let center = r.left_center();
        super::paint_glyph(
            ui,
            "clock",
            egui::Rect::from_center_size(center + egui::vec2(15., 0.), egui::Vec2::splat(16.)),
        );
        ui.painter().galley(
            center + egui::vec2(28., -galley.size().y / 2.),
            galley,
            palette.heading,
        );
        hit.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &label)
        });
        if hit.enabled() {
            hit.on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(l("修改有效期"))
        } else {
            hit
        }
    })
    .inner
}
#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum Mode {
    #[default]
    Keep,
    Timed,
    Permanent,
}

pub(crate) struct ExpiryDialog {
    mode: Mode,
    duration: String,
    unit: usize,
    review: Option<Expiry>,
}
impl Default for ExpiryDialog {
    fn default() -> Self {
        Self {
            mode: Mode::Keep,
            duration: String::new(),
            unit: 1,
            review: None,
        }
    }
}
const UNITS: [(&str, u32); 4] = [("秒", 1), ("分钟", 60), ("小时", 3600), ("天", 86400)];
impl ExpiryDialog {
    pub(super) fn current(ttl: i64) -> Self {
        Self {
            mode: if ttl < 0 { Mode::Permanent } else { Mode::Keep },
            ..Default::default()
        }
    }
    fn value(&self) -> Option<Expiry> {
        match self.mode {
            Mode::Keep => None,
            Mode::Permanent => Some(Expiry::Permanent),
            Mode::Timed => {
                if self.duration.starts_with('0')
                    || !self.duration.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                let n = self
                    .duration
                    .parse::<u32>()
                    .ok()?
                    .checked_mul(UNITS.get(self.unit)?.1)?;
                (1..=2147483647).contains(&n).then_some(Expiry::Seconds(n))
            }
        }
    }
    pub(crate) fn confirmed(&self) -> Option<Expiry> {
        self.review.filter(|v| Some(*v) == self.value())
    }
    fn inputs(&mut self, ui: &mut Ui) {
        const HEIGHT: f32 = theme::TRACK_HEIGHT;
        // Match the first preset's center, including the shared 2 pt
        // optical inset on both sides of the track.
        let column = theme::preset_column_width(ui.available_width(), 3);
        let line = |ui: &mut Ui, draw: &mut dyn FnMut(&mut Ui)| {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                draw,
            );
        };
        line(ui, &mut |ui| {
            ui.label(super::bold(l("修改有效期"), 14.));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut permanent = self.mode == Mode::Permanent;
                if theme::checkbox(ui, &mut permanent, l("永久")).changed() {
                    self.mode = if permanent {
                        Mode::Permanent
                    } else {
                        Mode::Timed
                    };
                }
            });
        });
        line(ui, &mut |ui| {
            let choices = [
                ("15", 1, l("15 分钟")),
                ("1", 2, l("1 小时")),
                ("1", 3, l("1 天")),
            ];
            let active = choices.iter().position(|(n, unit, _)| {
                self.mode == Mode::Timed && self.duration == *n && self.unit == *unit
            });
            let labels = choices.map(|(_, _, label)| label);
            if let Some(i) = theme::presets(ui, labels, labels, active) {
                self.duration = choices[i].0.into();
                self.unit = choices[i].1;
                self.mode = Mode::Timed;
            }
        });
        line(ui, &mut |ui| {
            let hint = super::placeholder(ui, l("自定义"));
            let input = ui.add_sized(
                [column, HEIGHT],
                crate::ui::theme::entry(
                    egui::TextEdit::singleline(&mut self.duration)
                        .vertical_align(egui::Align::Center)
                        .horizontal_align(egui::Align::Center)
                        .margin(egui::Margin::symmetric(4, 0))
                        // Never turn an invalid paste into a different, valid TTL by truncation.
                        .char_limit(11)
                        .hint_text(hint),
                ),
            );
            if input.changed() {
                self.mode = Mode::Timed;
            }
            let active = (self.mode != Mode::Permanent).then_some(self.unit);
            if let Some(i) = theme::presets(
                ui,
                ["s", "min", "h", "d"],
                UNITS.map(|(label, _)| l(label)),
                active,
            ) {
                self.unit = i;
                self.mode = Mode::Timed;
            }
        });
    }
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        p: &Profile,
        k: &Snapshot,
        anchor: &egui::Response,
    ) -> (bool, Option<Expiry>) {
        self.review = None;
        if p.protect || k.edit.is_some() || k.loading() || !anchor.enabled() {
            return (true, None);
        }
        let mut open = true;
        let mut cancel = false;
        let width = (ui.ctx().content_rect().width() - 32.).clamp(234., 280.);
        egui::Popup::from_response(anchor)
            .id(anchor.id.with(("ttl", p.id, p.db_index(), &k.key)))
            .open_bool(&mut open)
            .width(width + 24.)
            .layout(egui::Layout::top_down(egui::Align::Min))
            .gap(5.)
            .frame(theme::popup(ui).inner_margin(12))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = egui::vec2(6., 8.);
                self.inputs(ui);
                let value = self.value();
                let allow = value.is_some() && !(k.ttl < 0 && value == Some(Expiry::Permanent));
                ui.allocate_ui_with_layout(
                    egui::vec2(width, theme::CONTROL),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if ui.add_enabled_ui(allow, |ui| primary(ui, l("应用"))).inner {
                            self.review = value;
                        }
                        cancel = secondary(ui, l("取消"));
                        if self.mode == Mode::Timed && !self.duration.is_empty() && value.is_none()
                        {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(l("时长无效"))
                                        .size(theme::CAPTION)
                                        .color(theme::colors(ui).failure),
                                )
                                .truncate(),
                            );
                        }
                    },
                );
            });
        (cancel || !open, self.confirmed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duration_bound_and_confirmation_follow_displayed_units() {
        let mut d = ExpiryDialog::default();
        assert!(d.value().is_none());
        d.mode = Mode::Timed;
        d.duration = "30".into();
        assert!(matches!(d.value(), Some(Expiry::Seconds(1800))));
        d.review = d.value();
        assert!(d.confirmed().is_some());
        d.unit = 3;
        assert!(d.confirmed().is_none());
        assert!(matches!(d.value(), Some(Expiry::Seconds(2592000))));
        for s in ["0", "-1", "1.5", "2h", "24856", "9999999999", ""] {
            d.duration = s.into();
            assert!(d.value().is_none());
        }
        d.mode = Mode::Permanent;
        assert!(d.confirmed().is_none());
    }

    #[test]
    fn duration_focus_preserves_permanent_and_oversized_paste_is_rejected()
    -> Result<(), &'static str> {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::desktop_fonts());
        theme::install(&ctx);
        let mut dlg = ExpiryDialog {
            unit: 0,
            ..ExpiryDialog::current(-1)
        };
        let mut draw = |events| {
            let mut value = None;
            let frame = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(280.);
                        dlg.inputs(ui);
                        value = dlg.value();
                    });
                },
            );
            (value, frame)
        };
        let (_, frame) = draw(vec![]);
        let pos = frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == l("自定义") => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .ok_or("duration input")?;
        for pressed in [true, false] {
            let (value, _) = draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            assert!(matches!(value, Some(Expiry::Permanent)));
        }
        let (value, _) = draw(vec![egui::Event::Paste("10000000001".into())]);
        assert!(value.is_none());
        Ok(())
    }

    #[test]
    fn popup_is_anchored_and_does_not_shift_the_editor() -> Result<(), &'static str> {
        let mut p = Profile::new("redis");
        p.protect = false;
        let k = Snapshot {
            key: "orders:01:00049".into(),
            browsing: true,
            kind: "string".into(),
            ttl: -1,
            string: None,
            hash: None,
            members: None,
            edit: None,
            error: None,
            updated: None,
            started: std::time::Instant::now(),
            target: p.clone(),
            connection: None,
        };
        for (width, scale) in [
            (360., 1.),
            (900., 1.25),
            (620., 1.5),
            (1000., 1.75),
            (840., 2.),
        ] {
            let ctx = egui::Context::default();
            ctx.set_fonts(crate::desktop_fonts());
            theme::install(&ctx);
            ctx.set_pixels_per_point(scale);
            let mut dlg = ExpiryDialog::default();
            let mut draw = |open: bool, events| {
                let mut top = 0.;
                let mut anchor = egui::Rect::NOTHING;
                let mut closed = false;
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 490.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let (_, _, hit, _) = super::super::hash::heading(ui, &p, &k);
                            anchor = hit.rect;
                            if open {
                                let (cancel, value) = dlg.show(ui, &p, &k, &hit);
                                closed = cancel;
                                assert!(value.is_none());
                            }
                            top = ui.cursor().top();
                        });
                    },
                );
                (top, anchor, closed, out)
            };
            draw(false, vec![]);
            let (baseline, r, _, frame) = draw(false, vec![]);
            assert!(r.right() < width, "{width} {r:?}");
            for shape in frame.shapes {
                if let egui::Shape::Text(t) = shape.shape
                    && matches!(t.galley.text(), "String" | "DB 0" | "orders:01:00049")
                    && width > 540.
                {
                    assert!(
                        (t.pos.y + t.galley.size().y / 2. - r.center().y).abs() <= 1.5,
                        "{:?} {:?} {:?}",
                        t.galley.text(),
                        t.pos,
                        r
                    );
                }
            }
            draw(true, vec![]);
            let (top, anchor, closed, popup) = draw(true, vec![]);
            assert!(!closed && top == baseline && anchor == r);
            let text_center = |text: &str| {
                popup.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
            };
            let hint = text_center(l("自定义")).ok_or("missing duration")?;
            let preset = text_center(l("15 分钟")).ok_or("missing preset")?;
            assert!(
                (hint.x - preset.x).abs() <= 1.0,
                "{scale} {hint:?} {preset:?}"
            );
            for label in ["s", "min", "h", "d"] {
                let center = text_center(label).ok_or("missing unit")?;
                assert!(
                    (hint.y - center.y).abs() <= 1.0,
                    "{scale} {hint:?} {center:?}"
                );
            }
            let esc = egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            assert!(draw(true, vec![esc]).2);
        }
        Ok(())
    }
}
