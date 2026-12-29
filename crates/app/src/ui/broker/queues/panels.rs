//! Secondary surfaces share margins, close semantics and an explicit action row.
use super::*;
use crate::ui::local_time;
use egui::{Align, Layout};

pub(super) fn panel(
    anchor: &egui::Response,
    ui: &Ui,
    title: &str,
    width: f32,
    contents: impl FnOnce(&mut Ui),
) {
    let screen = ui.ctx().content_rect();
    let width = width.min((screen.width() - 48.).max(208.));
    let height =
        (screen.bottom() - anchor.rect.bottom()).max(anchor.rect.top() - screen.top()) - 42.;
    #[cfg(test)]
    if ui
        .ctx()
        .data(|d| d.get_temp::<String>(egui::Id::new("queue-panel")))
        .as_deref()
        == Some(title)
    {
        egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(anchor));
    }
    theme::anchored_panel(
        ui,
        egui::Popup::from_toggle_button_response(anchor),
        anchor.rect,
        width,
    )
    .show(|ui| {
        theme::panel_body(ui, width);
        egui::ScrollArea::vertical()
            .id_salt(anchor.id)
            .min_scrolled_height(height.max(110.))
            .max_height(height.max(110.))
            .show(ui, |ui| {
                control_row(ui, |ui| {
                    ui.strong(title);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon(ui, "dismiss", "关闭") {
                            ui.close();
                        }
                    });
                });
                ui.separator();
                contents(ui);
            });
    });
}
fn footer(ui: &mut Ui, enabled: bool, title: &str) -> bool {
    let mut apply = false;
    ui.separator();
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), theme::CONTROL),
        Layout::right_to_left(Align::Center),
        |ui| {
            apply = ui.add_enabled_ui(enabled, |ui| primary(ui, title)).inner;
            if secondary(ui, l("取消")) || apply {
                ui.close();
            }
        },
    );
    apply
}

#[derive(Default)]
pub(super) struct Seek {
    mode: usize,
    offset: String,
    stamp: String,
}
impl Seek {
    fn from_request(r: &Request) -> Self {
        Self {
            mode: if r.timestamp > 0 {
                2
            } else {
                usize::from(r.offset >= 0)
            },
            offset: r.offset.max(0).to_string(),
            stamp: if r.timestamp > 0 {
                r.timestamp.to_string()
            } else {
                String::new()
            },
        }
    }
    fn apply(&self, r: &mut Request) -> bool {
        let number = |s: &str| s.trim().parse::<i64>().ok().filter(|v| *v >= 0);
        let (offset, stamp) = match self.mode {
            0 => (-1, 0),
            1 => {
                let Some(n) = number(&self.offset) else {
                    return false;
                };
                (n, 0)
            }
            _ => {
                let Some(n) = number(&self.stamp)
                    .filter(|&v| v > 0 && local_time::format(v as u64, true, true) != "—")
                else {
                    return false;
                };
                (-1, n)
            }
        };
        r.offset = offset;
        r.timestamp = stamp;
        true
    }
}
impl Workspace {
    pub(super) fn seek_panel(&mut self, ui: &mut Ui) {
        let current = if self.request.timestamp > 0 {
            local_time::format(self.request.timestamp as u64, true, false)
        } else if self.request.offset >= 0 {
            format!("{}  {}", l("位点"), self.request.offset)
        } else {
            l("最新").into()
        };
        let (rect, hit) = ui.allocate_exact_size(
            vec2(
                if self.request.timestamp > 0 {
                    164.
                } else if self.request.offset >= 0 {
                    128.
                } else {
                    78.
                },
                theme::CONTROL,
            ),
            egui::Sense::click(),
        );
        let anchor = hit
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!("{}  ·  {current}", l("读取起点")));
        let palette = theme::colors(ui);
        theme::picker_face(
            ui,
            rect,
            &anchor,
            egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&anchor)),
        );
        let text_rect = rect.shrink2(vec2(7., 0.));
        let mut target = text_rect;
        target.max.x -= 18.;
        ui.painter()
            .with_clip_rect(ui.clip_rect().intersect(target))
            .text(
                target.center(),
                egui::Align2::CENTER_CENTER,
                current,
                egui::FontId::proportional(theme::BODY),
                palette.ink,
            );
        #[cfg(test)]
        if ui
            .ctx()
            .data(|d| d.get_temp::<String>(egui::Id::new("queue-panel")))
            .as_deref()
            == Some(l("读取起点"))
        {
            self.seek.mode = 2;
            self.seek.stamp = "1798029358977".into();
        }
        if anchor.clicked() {
            self.seek = Seek::from_request(&self.request);
        }
        panel(&anchor, ui, l("读取起点"), 302., |ui| {
            theme::segments(ui, &mut self.seek.mode, &[l("最新"), l("位点"), l("时间")]);
            match self.seek.mode {
                0 => {
                    ui.caption(l("从末尾读取指定条数，不提交消费位点。"));
                }
                1 => {
                    field(ui, l("位点"), &mut self.seek.offset, "0");
                }
                _ => {
                    let labels = ["5 min", "1 h", "24 h"];
                    if let Some(index) = theme::presets(ui, labels, labels, None) {
                        let seconds = [300_u128, 3600, 86400][index];
                        self.seek.stamp = SystemTime::now()
                            .duration_since(SystemTime::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis()
                            .saturating_sub(seconds * 1000)
                            .to_string();
                    }
                    field(ui, l("时间戳（毫秒）"), &mut self.seek.stamp, "");
                    let preview = self
                        .seek
                        .stamp
                        .trim()
                        .parse::<u64>()
                        .ok()
                        .filter(|v| *v > 0)
                        .map(|v| local_time::format(v, true, true))
                        .unwrap_or_else(|| "—".into());
                    control_row(ui, |ui| {
                        glyph(ui, "clock", 16.);
                        ui.monospace(preview);
                    });
                }
            }
            let mut candidate = Request::default();
            if footer(ui, self.seek.apply(&mut candidate), l("应用")) {
                self.request.timestamp = candidate.timestamp;
                self.request.offset = candidate.offset;
            }
        });
    }
    pub(super) fn create_panel(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime, op: &str) {
        let anchor = icon_button(ui, "add", label(op), vec2(28., 28.));
        panel(
            &anchor,
            ui,
            label(op),
            if op == "exchange" { 344. } else { 284. },
            |ui| {
                field(ui, l("名称"), &mut self.new_name, "");
                if op == "exchange" {
                    ui.caption(l("交换机类型"));
                    theme::segments(
                        ui,
                        &mut self.exchange_kind,
                        &["direct", "topic", "fanout", "headers"],
                    );
                } else if op == "create" {
                    control_row(ui, |ui| {
                        ui.label(l("分区数"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add(crate::ui::theme::number(
                                egui::DragValue::new(&mut self.count).range(1..=256),
                            ));
                        });
                    });
                }
                let name = &self.new_name;
                let valid = if op == "create" {
                    let internal = queue::KAFKA_INTERNAL.contains(&name.as_str());
                    let valid = queue::kafka_topic(name);
                    if internal {
                        ui.colored_label(theme::colors(ui).warn, l("内部主题只读"));
                    } else if !name.is_empty() && !valid {
                        ui.colored_label(
                            theme::colors(ui).warn,
                            l("限 249 个英文字母、数字或 . _ -，不能仅为 . 或 .."),
                        );
                    }
                    valid && !internal
                } else {
                    if name.starts_with("amq.") {
                        ui.colored_label(theme::colors(ui).warn, l("amq. 前缀由 RabbitMQ 保留"));
                    }
                    !name.trim().is_empty()
                        && name.trim() == name
                        && name.len() <= 255
                        && !name.chars().any(char::is_control)
                };
                if footer(ui, valid, label(op)) {
                    self.start(ui, p, rt, op);
                }
            },
        );
    }
    pub(super) fn filters(&mut self, ui: &mut Ui) {
        let anchor = icon_button(ui, "mqtt-options", l("读取筛选"), vec2(28., 28.));
        if anchor.clicked() {
            self.filter_draft = (self.read_tag.clone(), self.read_key.clone());
        }
        if !self.read_key.is_empty() || !self.read_tag.is_empty() {
            ui.painter().circle_filled(
                anchor.rect.right_top() - vec2(3., -3.),
                3.,
                theme::colors(ui).blue,
            );
        }
        panel(&anchor, ui, l("读取筛选"), 288., |ui| {
            if self.request.op == "rocketmq" {
                field(ui, "Tag", &mut self.filter_draft.0, "*   /   A || B");
            }
            let key = if self.rabbit() {
                l("当前批次的路由键")
            } else {
                l("当前批次的 Key")
            };
            field(ui, key, &mut self.filter_draft.1, "order-1025");
            ui.separator();
            control_row(ui, |ui| {
                if crate::ui::controls::leading_secondary(ui, l("恢复默认")) {
                    self.filter_draft = Default::default();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if primary(ui, l("应用")) {
                        (self.read_tag, self.read_key) = self.filter_draft.clone();
                        ui.close();
                    }
                });
            });
        });
    }
}
pub(super) fn inspect(
    ui: &mut Ui,
    r: &Record,
    open: bool,
    writable: bool,
) -> Option<replay::Draft> {
    let mut draft = None;
    let anchor = ui
        .push_id(("queue-details", r.seq), |ui| {
            icon_button(ui, "mqtt-details", l("消息详情"), vec2(28., 28.))
        })
        .inner;
    if open {
        egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&anchor));
    }
    panel(
        &anchor,
        ui,
        l("消息详情"),
        if r.packet.is_some() { 420. } else { 360. },
        |ui| {
            details::value(ui, l("时间"), &local_time::format(r.time, true, true));
            details::value(ui, l("大小"), &format!("{} B", r.msg.body.len()));
            for (k, v) in &r.msg.properties {
                if !v.is_empty() {
                    details::value(ui, k, v);
                }
            }
            if let Some(packet) = r.packet.as_ref() {
                draft = replay::inspect(ui, packet, &r.msg.body, writable);
            }
        },
    );
    draft
}

#[test]
fn invalid_seek_does_not_replace_previous_or_round_i64() {
    let mut r = Request {
        offset: 9_007_199_254_740_993,
        ..Default::default()
    };
    let mut seek = Seek::from_request(&r);
    assert!(seek.apply(&mut r));
    assert_eq!(r.offset, 9_007_199_254_740_993);
    seek.mode = 2;
    seek.stamp = "oops".into();
    assert!(!seek.apply(&mut r));
    assert_eq!(r.offset, 9_007_199_254_740_993);
    seek.stamp = "1798029358977".into();
    assert!(seek.apply(&mut r));
    assert_eq!((r.offset, r.timestamp), (-1, 1798029358977));
}
