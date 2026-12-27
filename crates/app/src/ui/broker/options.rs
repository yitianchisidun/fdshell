//! Publish-only settings. All changes remain local until explicit publication.
use super::*;
use egui::{Align, Layout, ScrollArea};

pub(super) fn seconds(ui: &mut Ui, value: &mut u32, max: u32) {
    theme::seconds(ui, value, 0..=max, 106.);
}
fn timing(ui: &mut Ui, label: &str, value: &mut u32, repeat: bool) {
    control_row(ui, |ui| {
        glyph(ui, "clock", 15.);
        ui.strong(l(label));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.allocate_ui(vec2(112., 30.), |ui| {
                seconds(ui, value, if repeat { 86400 } else { u32::MAX })
            });
        });
    });
    let presets = if repeat {
        [(0, l("单次")), (1, "1 s"), (5, "5 s"), (30, "30 s")]
    } else {
        [
            (0, l("不过期")),
            (30, "30 s"),
            (300, "5 min"),
            (3600, "1 h"),
        ]
    };
    let labels = presets.map(|(_, label)| label);
    let active = presets.iter().position(|(n, _)| *n == *value);
    if let Some(index) = theme::presets(ui, labels, labels, active) {
        *value = presets[index].0;
    }
}
impl Composer {
    pub(super) fn extras(&self, repeat: u32) -> bool {
        repeat != 0
            || self.expiry != 0
            || !self.response.is_empty()
            || !self.correlation.is_empty()
            || !self.content_type.is_empty()
            || self
                .properties
                .iter()
                .any(|(k, v)| !k.is_empty() || !v.is_empty())
    }
    fn attributes(&mut self, ui: &mut Ui) {
        let current = match self.content_type.as_str() {
            "application/json" => 0,
            "text/plain" => 1,
            _ => 2,
        };
        let mut preset = current;
        control_row(ui, |ui| {
            ui.label(bold(l("内容类型"), theme::BODY))
                .on_hover_text("Content-Type");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.allocate_ui_with_layout(vec2(164., 33.), Layout::top_down(Align::Min), |ui| {
                    theme::segments(ui, &mut preset, &["JSON", l("文本")]);
                });
            });
        });
        if current != preset {
            self.content_type = if preset == 0 {
                "application/json"
            } else {
                "text/plain"
            }
            .into();
        }
        ui.add_sized(
            [ui.available_width(), 30.],
            crate::ui::theme::entry(
                TextEdit::singleline(&mut self.content_type)
                    .hint_text("application/json")
                    .vertical_align(Align::Center),
            ),
        );
        control_row(ui, |ui| {
            ui.label(bold(l("用户属性"), theme::BODY));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add_enabled_ui(self.properties.len() < 64, |ui| {
                        icon_button(ui, "add", l("添加"), vec2(26., 26.)).clicked()
                    })
                    .inner
                {
                    self.properties.push(Default::default());
                }
            });
        });
        if self.properties.is_empty() {
            self.properties.push(Default::default());
        }
        let mut remove = None;
        for (i, (k, v)) in self.properties.iter_mut().enumerate() {
            control_row(ui, |ui| {
                let w = (ui.available_width() - 26. - 2. * ui.spacing().item_spacing.x) / 2.;
                for (s, hint) in [(k, "Key"), (v, "Value")] {
                    ui.add_sized(
                        [w, 30.],
                        crate::ui::theme::entry(
                            TextEdit::singleline(s)
                                .hint_text(hint)
                                .vertical_align(Align::Center),
                        ),
                    );
                }
                if icon_button(ui, "dismiss", l("删除"), vec2(26., 26.)).clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.properties.remove(i);
        }
    }
    pub(super) fn options(
        &mut self,
        ui: &mut Ui,
        v5: bool,
        open: &mut bool,
        tab: &mut usize,
        interval: &mut u32,
    ) {
        let anchor = icon_button(ui, "mqtt-options", l("发布选项"), vec2(30., 30.));
        if anchor.clicked() {
            *open = !*open;
        }
        if self.extras(*interval) || *open {
            ui.painter().circle_filled(
                anchor.rect.right_top() + vec2(-4., 4.),
                3.,
                theme::colors(ui).blue,
            );
        }
        if !*open {
            return;
        }
        let screen = ui.ctx().content_rect();
        let width = (screen.width() - 48.).clamp(254., 356.);
        let height =
            (screen.bottom() - anchor.rect.bottom()).max(anchor.rect.top() - screen.top()) - 46.;
        let mut close = false;
        egui::Popup::from_response(&anchor)
            .id(anchor.id.with("publish-options"))
            .open_bool(open)
            .width(width)
            .gap(6.)
            .frame(theme::popup(ui).inner_margin(14))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = vec2(6., 6.);
                ui.spacing_mut().interact_size.y = 24.;
                control_row(ui, |ui| {
                    ui.label(bold(l("发布选项"), theme::BODY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = icon_button(ui, "dismiss", l("关闭"), vec2(26., 26.)).clicked();
                        if secondary(ui, l("恢复默认")) {
                            self.expiry = 0;
                            *interval = 0;
                            self.properties.clear();
                            self.response.clear();
                            self.correlation.clear();
                            self.content_type.clear();
                        }
                    });
                });
                if v5 {
                    theme::segments(ui, tab, &[l("时间"), l("属性"), l("请求与响应")]);
                } else {
                    *tab = 0;
                }
                // An anchored popup may inherit its previous, shorter size. Let
                // the content shrink naturally within the actual screen budget.
                let body_height =
                    (height - theme::CONTROL - 6. - if v5 { 39. } else { 0. }).clamp(64., 320.);
                ScrollArea::vertical()
                    .id_salt(("settings", *tab))
                    .min_scrolled_height(body_height)
                    .max_height(body_height)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        match *tab {
                            1 => self.attributes(ui),
                            2 => {
                                field(ui, l("响应主题"), &mut self.response, "lab/reply");
                                field(ui, l("关联数据"), &mut self.correlation, "Base64");
                                if !self.response.is_empty() && !mqtt::topic(&self.response, false)
                                {
                                    ui.colored_label(
                                        theme::colors(ui).danger,
                                        l("发布主题不能含通配符"),
                                    );
                                } else if STANDARD.decode(self.correlation.trim()).is_err() {
                                    ui.colored_label(theme::colors(ui).danger, l("格式无效"));
                                }
                            }
                            _ => {
                                timing(ui, "定时发布", interval, true);
                                if v5 {
                                    ui.separator();
                                    timing(ui, "消息过期", &mut self.expiry, false);
                                }
                            }
                        }
                    });
            });
        if close {
            *open = false;
        }
    }
}
