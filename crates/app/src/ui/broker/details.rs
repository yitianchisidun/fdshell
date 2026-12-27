//! Inspect delivery metadata without confusing an ordinary topic with a user property.
use super::*;
use egui::{Align, Layout, ScrollArea};
pub(super) enum DetailAction {
    Reply,
    Clear,
}
pub(super) fn value(ui: &mut Ui, key: &str, text: &str) {
    ui.horizontal(|ui| {
        ui.allocate_ui(vec2(98., 26.), |ui| {
            ui.set_width(98.);
            ui.add(egui::Label::new(egui::RichText::new(key).weak()).truncate());
        });
        let width = (ui.available_width() - 34.).max(50.);
        ui.allocate_ui(vec2(width, 26.), |ui| {
            ui.set_width(width);
            ui.add(egui::Label::new(egui::RichText::new(text).monospace()).truncate());
        });
        if icon_button(ui, "copy", l("复制"), vec2(26., 26.)).clicked() {
            ui.ctx().copy_text(text.into());
        }
    });
}
impl Record {
    pub(super) fn details(
        &self,
        ui: &mut Ui,
        anchor: &egui::Response,
        v5: bool,
        editable: bool,
    ) -> Option<DetailAction> {
        let id = anchor.id.with(("metadata", self.seq));
        #[cfg(test)]
        if ui
            .ctx()
            .data(|d| d.get_temp::<bool>(egui::Id::new("preview-details")))
            .unwrap_or(false)
        {
            egui::Popup::open_id(ui.ctx(), id);
        }
        let screen = ui.ctx().content_rect();
        let width = (screen.width() - 48.).clamp(256., 372.);
        let max_height =
            (screen.bottom() - anchor.rect.bottom()).max(anchor.rect.top() - screen.top()) - 48.;
        let mut action = None;
        egui::Popup::from_toggle_button_response(anchor)
            .layout(Layout::top_down(Align::Min))
            .id(id)
            .width(width + 28.)
            .gap(6.)
            .frame(theme::popup(ui).inner_margin(14))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = vec2(6., 6.);
                ScrollArea::vertical()
                    .id_salt(id)
                    .min_scrolled_height(max_height.max(95.))
                    .max_height(max_height.max(95.))
                    .show(ui, |ui| {
                        let m = &self.msg;
                        ui.horizontal(|ui| {
                            self.direction(ui);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.caption(crate::ui::local_time::format(self.time, true, true));
                            });
                        });
                        value(ui, l("主题"), &m.topic);
                        ui.separator();
                        ui.columns(3, |c| {
                            c[0].caption(l("服务质量"));
                            c[0].strong(format!("QoS {}", m.qos));
                            c[1].caption(l("大小"));
                            c[1].strong(format!("{} B", m.body.len()));
                            c[2].caption(l("保留消息")).on_hover_text("RETAIN");
                            c[2].strong(l(if m.retain { "是" } else { "否" }));
                        });
                        if m.expiry.is_some()
                            || !m.content_type.is_empty()
                            || !m.response.is_empty()
                            || !m.correlation.is_empty()
                        {
                            ui.separator();
                            if let Some(n) = m.expiry {
                                value(ui, l("消息过期"), &format!("{n} s"));
                            }
                            if !m.content_type.is_empty() {
                                value(ui, "Content-Type", &m.content_type);
                            }
                            if !m.response.is_empty() {
                                value(ui, l("响应主题"), &m.response);
                            }
                            if !m.correlation.is_empty() {
                                value(ui, l("关联数据"), &STANDARD.encode(&m.correlation));
                            }
                        }
                        if !m.properties.is_empty() {
                            ui.separator();
                            ui.strong(l("用户属性"));
                            for (k, v) in &m.properties {
                                value(ui, k, v);
                            }
                        }
                        let reply = v5 && mqtt::topic(&m.response, false);
                        if editable && (reply || m.retain) {
                            ui.separator();
                            ui.horizontal_wrapped(|ui| {
                                if reply && secondary(ui, l("回复")) {
                                    action = Some(DetailAction::Reply);
                                    ui.close();
                                }
                                if m.retain && danger(ui, l("清除保留消息")) {
                                    action = Some(DetailAction::Clear);
                                    ui.close();
                                }
                            });
                        }
                    });
            });
        action
    }
}

// Keep action and cancellation reachable even when the target wraps to many lines.
pub(super) struct Confirmation<'a> {
    pub title: &'a str,
    pub action: &'a str,
    pub destructive: bool,
    pub enabled: bool,
}

impl Confirmation<'_> {
    pub fn show(
        self,
        ctx: &egui::Context,
        id: &'static str,
        p: &Profile,
        details: impl FnOnce(&mut Ui),
    ) -> Option<bool> {
        let mut decision = None;
        let dialog = modal(ctx, id).show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.set_width((screen.width() - 68.).clamp(230., 390.));
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            ui.horizontal(|ui| {
                glyph(ui, &p.driver, 19.);
                ui.heading(self.title);
            });
            ui.separator();
            ScrollArea::vertical()
                .id_salt((id, p.id))
                .max_height((screen.height() - 176.).clamp(76., 328.))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("{}  ·  {}", p.name, p.target())).weak(),
                        )
                        .wrap(),
                    );
                    details(ui);
                });
            ui.separator();
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), theme::CONTROL),
                Layout::right_to_left(Align::Center),
                |ui| {
                    let apply = ui
                        .add_enabled_ui(self.enabled && !p.protect, |ui| {
                            if self.destructive {
                                danger(ui, self.action)
                            } else {
                                primary(ui, self.action)
                            }
                        })
                        .inner;
                    if secondary(ui, l("取消")) {
                        decision = Some(false);
                    } else if apply {
                        decision = Some(true);
                    }
                },
            );
        });
        if dialog.should_close() {
            Some(false)
        } else {
            decision
        }
    }
}

pub(super) fn target(ui: &mut Ui, key: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    let gap = ui.spacing().item_spacing.x;
    let width = ui.available_width();
    let label = (width * 0.31).clamp(74., 112.);
    ui.allocate_ui_with_layout(vec2(width, 0.), Layout::left_to_right(Align::Min), |ui| {
        ui.allocate_ui_with_layout(vec2(label, 0.), Layout::top_down(Align::Min), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(key).weak()).wrap());
        });
        ui.allocate_ui_with_layout(
            vec2((width - label - gap).max(72.), 0.),
            Layout::top_down(Align::Min),
            |ui| {
                ui.add(egui::Label::new(egui::RichText::new(value).monospace()).wrap());
            },
        );
    });
}

#[test]
fn confirmation_wraps_long_targets_and_keeps_cancel_reachable()
-> std::result::Result<(), &'static str> {
    let ctx = egui::Context::default();
    crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
    theme::install(&ctx);
    let mut p = Profile::new("rabbitmq");
    p.protect = false;
    p.name = "test".into();
    p.host = "127.0.0.1".into();
    let topic = "w".repeat(512);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(352., 344.));
    let draw = |events| {
        let mut choice = None;
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| {
                choice = Confirmation {
                    title: "Remove",
                    action: "Accept",
                    destructive: true,
                    enabled: true,
                }
                .show(ctx, "queue-test", &p, |ui| target(ui, "Topic", &topic));
            },
        );
        (choice, frame)
    };
    for _ in 0..4 {
        assert_eq!(draw(vec![]).0, None);
    }
    let (_, frame) = draw(vec![]);
    let center = |label: &str| {
        frame.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
    };
    let apply = center("Accept").ok_or("action missing")?;
    let cancel = center(l("取消")).ok_or("cancel missing")?;
    assert!(screen.contains(apply) && screen.contains(cancel));
    assert!(apply.x > cancel.x && (apply.y - cancel.y).abs() < 2.);
    let area = egui::AreaState::load(&ctx, egui::Id::new("queue-test")).ok_or("modal missing")?;
    assert!(
        screen.expand(1.).contains_rect(area.rect()),
        "{:?}",
        area.rect()
    );
    let key = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    };
    assert_eq!(draw(vec![key]).0, Some(false));
    Ok(())
}
