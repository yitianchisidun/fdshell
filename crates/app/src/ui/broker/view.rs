//! Compact console with independent scroll regions and progressive disclosure.
use super::details::DetailAction;
use super::*;
use egui::{Align, Layout, ScrollArea};
pub(super) fn icon(ui: &mut Ui, id: &str, label: &str) -> bool {
    icon_button(ui, id, l(label), vec2(28., 28.)).clicked()
}
pub(super) fn listener_button(ui: &mut Ui, active: bool, enabled: bool, start_hint: &str) -> bool {
    let (symbol, tip) = if active {
        ("mqtt-pause", "暂停监听")
    } else {
        ("mqtt-play", start_hint)
    };
    ui.allocate_ui_with_layout(
        crate::ui::TOOL_BUTTON,
        Layout::left_to_right(Align::Center),
        |ui| {
            if !enabled {
                ui.disable();
            }
            icon(ui, symbol, tip)
        },
    )
    .inner
}
fn retain(ui: &mut Ui, checked: &mut bool) {
    theme::checkbox(ui, checked, l("保留消息")).on_hover_text(l(
        "新订阅者会立即收到此主题最后一次勾选发送的内容。适合设备状态，不建议用于指令。取消勾选不会清除旧值。",
    ));
}
fn qos(ui: &mut Ui, id: &str, q: &mut u8) {
    theme::combo(id)
        .width(78.)
        .selected_text(format!("QoS {q}"))
        .show_ui(ui, |ui| {
            for n in 0u8..=2 {
                let hint = l(["最多一次", "至少一次", "恰好一次"][n as usize]);
                crate::ui::theme::choice(ui, q, n, format!("QoS {n}    {hint}"));
            }
        });
}
pub(super) fn copy(ui: &mut Ui, s: &str) {
    if icon(ui, "copy", "复制") {
        ui.ctx().copy_text(s.into());
    }
}
impl Workspace {
    pub(crate) fn show(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime) {
        let Some(s) = p.mqtt.as_ref() else { return };
        let narrow = ui.available_width() < 790.;
        ui.spacing_mut().item_spacing = vec2(6., 5.);
        let rect = ui.available_rect_before_wrap();
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if narrow && icon(ui, "workspace", "订阅") {
                        self.sidebar = !self.sidebar;
                    }
                    if self.ready || self.session.is_some() || self.retry.is_some() {
                        let stop = if self.ready {
                            danger(ui, l("断开"))
                        } else {
                            secondary(ui, l("取消"))
                        };
                        if stop {
                            self.stop();
                        }
                    } else {
                        if !p.has_password() && !p.user.is_empty() {
                            ui.add(crate::ui::theme::entry(
                                crate::ui::theme::line_edit(&mut *self.password)
                                    .password(true)
                                    .hint_text(l("密码"))
                                    .desired_width(118.),
                            ));
                        }
                        if primary(ui, l("连接")) {
                            self.retries = 0;
                            self.connect(ui.ctx(), p, rt);
                        }
                        if !p.protect {
                            let anchor = action(ui, l("遗嘱"), Role::SubtleIcon("mqtt-options"));
                            let width = (ui.ctx().content_rect().width() - 52.).clamp(208., 298.);
                            theme::anchored_panel(
                                ui,
                                egui::Popup::menu(&anchor),
                                anchor.rect,
                                width,
                            )
                            .show(|ui| {
                                theme::panel_body(ui, width);
                                option(ui, l("启用遗嘱"), &mut self.use_will);
                                ui.caption(l("异常断开时由服务器发布"));
                                if self.use_will {
                                    ui.separator();
                                    field(ui, l("主题"), &mut self.will.topic, "lab/device/status");
                                    ui.horizontal(|ui| {
                                        qos(ui, "will", &mut self.will.qos);
                                        retain(ui, &mut self.will.retain);
                                    });
                                    ui.label(l("消息内容"));
                                    crate::ui::form_lines(
                                        ui,
                                        TextEdit::multiline(&mut self.will.body)
                                            .hint_text("offline"),
                                        3,
                                    );
                                }
                            });
                        }
                    }
                    let color = if self.ready {
                        success(ui)
                    } else {
                        theme::colors(ui).muted
                    };
                    ui.colored_label(
                        color,
                        format!("●  MQTT {}", if s.v5 { "5.0" } else { "3.1.1" }),
                    )
                    .on_hover_text(p.target());
                    if p.tls {
                        glyph(ui, "permissions", 15.);
                    }
                    if p.protect {
                        readonly_mark(ui);
                    }
                    if self.retry.is_some() {
                        ui.caption(l("自动重连"));
                    }
                    if !narrow || ui.available_width() > 206. || self.history.direction.is_some() {
                        ui.separator();
                        let [received, sent] = self.history.counts();
                        for (out, count, label) in [(false, received, "接收"), (true, sent, "发送")]
                        {
                            let active = self.history.direction == Some(out);
                            let tint = if out {
                                theme::colors(ui).blue
                            } else {
                                success(ui)
                            };
                            let text =
                                egui::RichText::new(format!("{}  {count}", l(label))).color(tint);
                            if crate::ui::theme::option(ui, active, text).clicked() {
                                self.history.direction = (!active).then_some(out);
                                self.history.reconcile();
                            }
                        }
                    }
                    if !self.notice.show(ui, &mut self.error) {
                        if matches!(self.pending, Some(Action::Publish(_))) {
                            ui.caption(l("发送中…"));
                        } else {
                            self.history.receipt(ui);
                        }
                    }
                });
            });
        ui.separator();
        if self.file.is_some() || self.pending.is_some() || (!self.ready && self.session.is_some())
        {
            progress_line(ui, rect);
        }
        let sidebar = !narrow || self.sidebar;
        if sidebar {
            let w = if narrow {
                ui.available_width()
            } else {
                panes::extent(
                    self.panes.sidebar,
                    rect.width(),
                    (rect.width() * 0.25).clamp(238., 330.),
                    220.,
                    458.,
                )
            };
            let box_rect =
                egui::Rect::from_min_size(ui.cursor().min, vec2(w, ui.available_height()));
            ui.scope_builder(egui::UiBuilder::new().max_rect(box_rect), |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(panes::SIDE_PAD, 0))
                    .show(ui, |ui| self.subscriptions(ui, p, narrow));
            });
            if narrow {
                return;
            }
            let mut grip = box_rect;
            grip.min.x = grip.right() - 4.;
            grip.max.x += 4.;
            panes::divider(
                ui,
                "mqtt-side",
                grip,
                false,
                &mut self.panes.sidebar,
                rect.width(),
            );
            let mut area = box_rect;
            area.min.x = box_rect.right() + 10.;
            area.max.x = rect.right() - f32::from(panes::FEED_PAD);
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                self.console(ui, p, s.v5, rt)
            });
        } else {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(panes::FEED_PAD, 0))
                .show(ui, |ui| self.console(ui, p, s.v5, rt));
        }
    }
    fn listener(&self, ui: &mut Ui, p: &Profile, filter: &str) -> bool {
        let enabled = self.ready
            && !self.link.loading()
            && self.pending.is_none()
            && self.restore.is_empty()
            && !(p.protect && filter.starts_with("$share/"));
        listener_button(ui, self.confirmed.contains(filter), enabled, "开启监听")
    }

    // A branch or an individual child of a wildcard must never control
    // other matching subscriptions. Only a saved filter owns a toggle.
    pub(super) fn selected_listener(&self) -> Option<&str> {
        match &self.history.scope {
            Topic::Exact(f) | Topic::Filter(f) if self.subs.contains_key(f) => Some(f),
            _ => None,
        }
    }

    fn subscriptions(&mut self, ui: &mut Ui, p: &Profile, narrow: bool) {
        control_row(ui, |ui| {
            ui.label(bold(l("订阅"), theme::BODY));
            let count = self.subs.len();
            let (rect, _) = ui.allocate_exact_size(
                vec2(if count > 99 { 34. } else { 26. }, 20.),
                egui::Sense::hover(),
            );
            let palette = theme::colors(ui);
            ui.painter().rect_filled(rect, 10., palette.side);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                count.to_string(),
                egui::FontId::proportional(theme::CAPTION),
                palette.muted,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if narrow && icon(ui, "dismiss", "关闭") {
                    self.sidebar = false;
                }
                if let Some(s) = &p.mqtt
                    && !s.presets.trim().is_empty()
                {
                    ui.spacing_mut().interact_size.y = theme::CONTROL;
                    theme::combo("subscription-presets")
                        .width(92.)
                        .selected_text(l("订阅预设"))
                        .show_ui(ui, |ui| {
                            ui.set_width(268.);
                            for f in s.presets.lines().filter(|f| !f.is_empty()) {
                                if theme::compact_option(ui, self.filter == f, f, None, true)
                                    .on_hover_text(f)
                                    .clicked()
                                {
                                    self.filter = f.into();
                                    ui.close();
                                }
                            }
                        });
                }
            });
        });
        ui.separator();
        let edit = ui.add(crate::ui::theme::entry(
            crate::ui::theme::line_edit(&mut self.filter)
                .min_size(vec2(0., 28.))
                .desired_width(f32::INFINITY)
                .hint_text("lab/+/state")
                .char_limit(65535),
        ));
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), theme::CONTROL),
            Layout::left_to_right(Align::Center).with_main_wrap(true),
            |ui| {
                qos(ui, "sub", &mut self.sub_q);
                let subscribe = Action::Subscribe(self.filter.clone(), self.sub_q);
                let valid = subscribe.valid(p.protect);
                let enabled = valid
                    && self.ready
                    && self.pending.is_none()
                    && !self.link.loading()
                    && self.restore.is_empty()
                    && (self.subs.len() < 256 || self.subs.contains_key(&self.filter));
                if ui
                    .add_enabled_ui(enabled, |ui| {
                        action(ui, l("订阅"), Role::SubtleIcon("add")).clicked()
                    })
                    .inner
                    || (enabled
                        && edit.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    self.send(subscribe, p);
                }
                if !self.filter.is_empty() && !valid {
                    ui.colored_label(theme::colors(ui).failure, l("过滤器无效"));
                }
            },
        );
        let mut changed = None;
        let mut choice = None;
        let available = !self.link.loading() && self.pending.is_none() && self.restore.is_empty();
        let selected = self.selected_listener();
        theme::edge_scroll(ui, f32::from(panes::SIDE_PAD), |ui, width| {
            ScrollArea::vertical()
                .id_salt("subs")
                .auto_shrink([false, true])
                .max_height(ui.available_height() * 0.42)
                .show(ui, |ui| {
                    ui.set_width(width);
                    for (f, q) in &self.subs {
                        let local_remove = self.can_forget_locally(p, f);
                        ui.push_id(f, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.;
                                ui.allocate_ui_with_layout(
                                    vec2((ui.available_width() - 62.).max(60.), 30.),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        if styled_row(
                                            ui,
                                            "mqtt-sub",
                                            f,
                                            selected == Some(f.as_str()),
                                            30.,
                                            RowStyle::Label,
                                            &format!("Q{q}"),
                                        )
                                        .on_hover_text(f)
                                        .clicked()
                                        {
                                            choice = Some((f.clone(), *q));
                                        }
                                    },
                                );
                                if self.listener(ui, p, f) {
                                    changed = Some((f.clone(), false));
                                }
                                if ui
                                    .add_enabled_ui(
                                        available && (self.ready || local_remove),
                                        |ui| icon(ui, "dismiss", "移除订阅"),
                                    )
                                    .inner
                                {
                                    changed = Some((f.clone(), true));
                                }
                            })
                        });
                    }
                })
        });
        if let Some((f, remove)) = changed {
            self.change_listener(p, f, remove);
        }
        let mut choice = choice.map(|(filter, qos)| {
            self.filter = filter;
            self.sub_q = qos;
            Topic::subscription(&self.filter)
        });
        ui.separator();
        let h = &mut self.history;
        if row(ui, "folder", l("全部主题"), h.scope == Topic::All, 30.).clicked() {
            choice = Some(Topic::All);
        }
        if let Some(next) = h.topic_tree(ui).or(choice) {
            self.focus_topic(next);
            self.sidebar = false;
        }
    }
    fn console(&mut self, ui: &mut Ui, p: &Profile, v5: bool, rt: &Runtime) {
        if self.history.returned_to_console(ui.ctx()) {
            self.options_open = false;
        }
        let mut file = None;
        let mut reset = false;
        if !self.history.find_bar(ui) {
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), theme::CONTROL),
                Layout::left_to_right(Align::Center).with_main_wrap(true),
                |ui| {
                    let frozen = self.history.paused.is_some();
                    let display = if frozen {
                        l("恢复显示")
                    } else {
                        l("冻结显示")
                    };
                    let display_width =
                        crate::ui::controls::action_width(ui, l("冻结显示"), Role::Secondary).max(
                            crate::ui::controls::action_width(ui, l("恢复显示"), Role::Secondary),
                        );
                    let has_listener = self.selected_listener().is_some();
                    let reserve = 3
                        + usize::from(has_listener)
                        + usize::from(self.history.selected.is_some());
                    let w = ui.available_width() - reserve as f32 * 34. - display_width - 12.;
                    let h = &mut self.history;
                    h.search_bar(ui, w);
                    h.find_button(ui);
                    if let Some(f) = self.selected_listener()
                        && self.listener(ui, p, f)
                    {
                        self.change_listener(p, f.to_owned(), false);
                    }
                    let h = &mut self.history;
                    let mut has_rows = if h.layout.matches(h) {
                        !h.layout.indices.is_empty()
                    } else {
                        h.rows.iter().any(|r| h.visible(r))
                    };
                    if ui
                        .add_enabled_ui(has_rows, |ui| icon(ui, "clear", "清空当前列表"))
                        .inner
                    {
                        h.clear_visible();
                        has_rows = false;
                    }
                    ui.add_enabled_ui(self.file.is_none(), |ui| {
                        if icon(ui, "upload", "导入消息") {
                            file = Some(false);
                        }
                        if ui
                            .add_enabled_ui(has_rows, |ui| icon(ui, "download", "导出消息"))
                            .inner
                        {
                            file = Some(true);
                        }
                    });
                    if theme::compact_option(ui, frozen, display, Some([display_width, 28.]), false)
                        .on_hover_text(l("冻结新收到的消息，发送记录仍会显示"))
                        .clicked()
                    {
                        h.paused = (!frozen).then_some(h.seq);
                        h.reveal_latest = frozen && !h.position.detached() && h.selected.is_none();
                    }
                    if h.scope != Topic::All {
                        let topic = h.scope.label();
                        let label = if topic.chars().nth(24).is_some() {
                            let start = topic.char_indices().rev().nth(14).map_or(0, |(i, _)| i);
                            format!(
                                "{}…{}  ×",
                                topic.chars().take(7).collect::<String>(),
                                &topic[start..]
                            )
                        } else {
                            format!("{topic}  ×")
                        };
                        reset = theme::compact_option(ui, true, label, None, true)
                            .on_hover_ui(|ui| {
                                ui.label(topic);
                                if h.before_isolation.is_some() {
                                    ui.weak(l("恢复之前的主题筛选"));
                                }
                            })
                            .clicked();
                    }
                },
            );
        }
        ui.separator();
        if reset {
            self.clear_topic_filter();
        }
        if let Some(id) = self.history.analysis.inspect {
            self.history.analysis.listening = self.history.record(id).is_some_and(|r| {
                self.ready
                    && self
                        .confirmed
                        .iter()
                        .any(|f| Topic::subscription(f).matches(&r.msg.response))
            });
        }
        let writable = self.can_reuse(p);
        let h = &mut self.history;
        h.reconcile();
        let mut area = ui.available_rect_before_wrap();
        let total = area.height();
        let stacked = area.width() < 660.;
        let min_edit = if stacked { 148. } else { 108. };
        // While locating a payload use the whole virtualized feed. Restore the
        // original detail mode, split and draft when the find bar is closed.
        let show_detail = h.selected.is_some() && h.find.is_none();
        let mut composer = None;
        if !p.protect {
            let size = panes::extent(
                self.panes.compose,
                total,
                if stacked { 182. } else { 146. },
                min_edit,
                if show_detail { 164. } else { 78. },
            );
            let mut edit = area;
            edit.min.y = (area.bottom() - size).max(area.top() + 46.);
            area.max.y = edit.top() - 10.;
            let mut grip = area;
            grip.min.y = area.bottom();
            grip.max.y = edit.top();
            panes::divider(
                ui,
                "mqtt-compose",
                grip,
                true,
                &mut self.panes.compose,
                total,
            );
            composer = Some(edit);
        }
        let mut detail = None;
        if show_detail {
            let height = area.height();
            let size = panes::extent(self.panes.detail, height, height * 0.45, 72., 72.);
            let mut sub = area;
            sub.min.y = (area.bottom() - size).max(area.top() + 38.);
            area.max.y = sub.top() - 10.;
            let mut grip = area;
            grip.min.y = area.bottom();
            grip.max.y = sub.top();
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(area.min, sub.max)),
                |ui| {
                    panes::divider(
                        ui,
                        "mqtt-detail",
                        grip,
                        true,
                        &mut self.panes.detail,
                        height,
                    );
                },
            );
            detail = Some(sub);
        }
        let picked = ui
            .scope_builder(
                egui::UiBuilder::new().id_salt("mqtt-list").max_rect(area),
                |ui| {
                    ui.shrink_clip_rect(area.with_max_x(area.right() + f32::from(panes::FEED_PAD)));
                    h.message_list(ui, area.height().max(1.), &p.driver, writable)
                },
            )
            .inner;
        if let Some(sub) = detail {
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt("mqtt-inspector")
                    .max_rect(sub),
                |ui| {
                    ui.shrink_clip_rect(sub);
                    h.detail(
                        ui,
                        sub.height(),
                        &mut self.draft,
                        !writable,
                        (v5, &mut self.interval, &mut self.confirm),
                    );
                },
            );
        }
        if matches!(picked, feed::Change::Selected) && !p.protect {
            self.follow_record();
        }
        if let Some(export) = file {
            self.pick(ui.ctx(), rt, export);
        }
        if let Some(edit) = composer {
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt(("mqtt-composer", &self.draft_scope))
                    .max_rect(edit),
                |ui| {
                    ui.shrink_clip_rect(edit);
                    self.compose(ui, p, v5);
                },
            );
        }
        self.resolve_reuse(ui.ctx(), p);
    }
    fn can_reuse(&self, p: &Profile) -> bool {
        p.driver == "mqtt"
            && !p.protect
            && self.timer.is_none()
            && self.confirm.is_none()
            && !self.options_open
            && self.pending.is_none()
    }
    // Both the row menu and the detail pane request a local draft by stable
    // sequence. Eviction, cancellation or a change in permissions drops it.
    pub(super) fn resolve_reuse(&mut self, ctx: &egui::Context, p: &Profile) {
        if self.history.pending_reuse.is_none() {
            return;
        }
        let allowed = self.can_reuse(p);
        let edited = self.draft.edited(&self.draft_scope, self.interval);
        let Some(msg) = self.history.reuse_message(ctx, p, allowed, edited) else {
            return;
        };
        self.interval = 0;
        self.draft.reuse(msg);
        ctx.request_repaint();
    }
    fn compose(&mut self, ui: &mut Ui, p: &Profile, v5: bool) {
        let d = &mut self.draft;
        let mut publish = false;
        let stacked = ui.available_width() < 660.;
        let compact = ui.available_width() < 422.;
        let prompt = if self.history.scope != Topic::All && self.history.scope.target().is_empty() {
            l("请填写具体主题，不能发布到通配符")
        } else {
            l("请填写发布主题")
        };
        let topic = |ui: &mut Ui, name: &mut String, width: f32| {
            ui.add(crate::ui::theme::entry(
                crate::ui::theme::line_edit(name)
                    .hint_text(prompt)
                    .min_size(vec2(64., 30.))
                    .desired_width(width)
                    .char_limit(65535),
            ));
        };
        if stacked {
            topic(ui, &mut d.topic, f32::INFINITY);
        }
        control_row(ui, |ui| {
            ui.spacing_mut().interact_size.y = 30.;
            if !stacked {
                topic(
                    ui,
                    &mut d.topic,
                    ui.available_width() - if self.interval > 0 { 508. } else { 444. },
                );
            }
            qos(ui, "send", &mut d.qos);
            retain(ui, &mut d.retain);
            let formats = [l("文本"), "JSON", "Base64", "Hex"];
            theme::combo("format")
                .width(84.)
                .selected_text(formats[d.format])
                .show_ui(ui, |ui| {
                    for (i, name) in formats.iter().enumerate() {
                        let hint = l(["原样发送", "校验语法", "解码为字节", "解码为字节"][i]);
                        crate::ui::theme::choice(ui, &mut d.format, i, format!("{name}    {hint}"));
                    }
                });
            if !compact && icon(ui, "format", "格式化") {
                if let Some(s) =
                    value_format::json(&d.body, false).or_else(|| value_format::xml(&d.body, false))
                {
                    d.body = s;
                } else {
                    self.error = "格式无效";
                }
            }
            ui.add_enabled_ui(self.timer.is_none(), |ui| {
                d.options(
                    ui,
                    v5,
                    &mut self.options_open,
                    &mut self.options_tab,
                    &mut self.interval,
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.timer.is_some() {
                    if danger(ui, l("停止")) {
                        self.timer = None;
                    }
                } else {
                    let reason = d.blocked(self.ready, self.pending.is_some(), self.options_open);
                    let enabled = reason.is_none() && self.confirm.is_none();
                    let send = ui.add_enabled_ui(enabled, |ui| {
                        if compact {
                            icon(ui, "publish", "发布")
                        } else {
                            let label = if self.interval > 0 {
                                format!("{} · {}s", l("发布"), self.interval)
                            } else {
                                l("发布").into()
                            };
                            primary(ui, &label)
                        }
                    });
                    send.response
                        .on_disabled_hover_text(l(reason.unwrap_or("发布")));
                    publish = send.inner;
                }
            });
        });
        if let Some((_, m, period)) = &self.timer {
            ui.add(
                egui::Label::new(format!(
                    "{} · {} s · {}",
                    l("定时发布"),
                    period.as_secs(),
                    m.topic
                ))
                .truncate(),
            );
        } else if !d.topic.is_empty() && !mqtt::topic(&d.topic, false) {
            ui.colored_label(theme::colors(ui).failure, l("发布主题不能含通配符"));
        }
        ScrollArea::vertical()
            .id_salt("compose")
            .max_height((ui.available_height() - 10.).max(50.))
            .show(ui, |ui| {
                let editor = ui.make_persistent_id("publish-body");
                if ui.memory(|m| m.has_focus(editor)) {
                    let shortcut = ui.input_mut(|i| {
                        let mut send = false;
                        i.events.retain(|e| {
                            if let egui::Event::Key {
                                key: egui::Key::Enter,
                                pressed: true,
                                repeat,
                                modifiers,
                                ..
                            } = e
                                && modifiers.command
                            {
                                send |= !*repeat;
                                return false;
                            }
                            true
                        });
                        send
                    });
                    if shortcut && self.timer.is_none() && self.confirm.is_none() {
                        if let Some(reason) =
                            d.blocked(self.ready, self.pending.is_some(), self.options_open)
                        {
                            feedback::post(ui.ctx(), feedback::Tone::Warning, reason);
                        } else {
                            publish = true;
                        }
                    }
                }
                ui.add(crate::ui::theme::entry(
                    TextEdit::multiline(&mut d.body)
                        .id(editor)
                        .hint_text(l("消息内容"))
                        .code_editor()
                        .desired_rows(4)
                        .min_size(vec2(0., (ui.available_height() - 12.).max(44.)))
                        .desired_width(f32::INFINITY)
                        // Never turn an oversized hex paste into a valid prefix.
                        .char_limit(EDITOR_LIMIT + 1)
                        .layouter(&mut value_format::layout),
                ));
            });
        if publish && self.history.pending_reuse.is_none() {
            if let Some(m) = d.message() {
                if m.retain || self.interval > 0 {
                    self.confirm = Some(m)
                } else {
                    self.send(Action::Publish(m), p)
                }
            } else {
                self.error = "格式无效";
            }
        }
        if let Some(m) = &self.confirm {
            let clear = m.retain && m.body.is_empty();
            let schedule = self.interval > 0 && !clear;
            let decision = details::Confirmation {
                title: l(if clear {
                    "清除保留消息？"
                } else if m.retain {
                    "覆盖保留消息？"
                } else {
                    "定时发布"
                }),
                action: l(if clear {
                    "清除保留消息"
                } else {
                    "发布"
                }),
                destructive: clear,
                enabled: self.ready && self.pending.is_none(),
            }
            .show(ui.ctx(), "mqtt-confirm", p, |ui| {
                details::target(ui, l("主题"), &m.topic);
                details::target(ui, l("服务质量"), &format!("QoS {}", m.qos));
                if !clear {
                    details::target(ui, l("大小"), &format!("{} B", m.body.len()));
                }
                if schedule {
                    details::target(ui, l("定时发布"), &format!("{} s", self.interval));
                }
                if m.retain && !clear {
                    ui.label(l("服务器会保存这条消息。以后订阅此主题的人也能收到。"));
                }
            });
            if decision == Some(true)
                && let Some(m) = self.confirm.take()
            {
                if schedule {
                    self.timer = Some((
                        Instant::now() + Duration::from_secs(self.interval.into()),
                        m.clone(),
                        Duration::from_secs(self.interval.into()),
                    ));
                }
                self.send(Action::Publish(m), p)
            } else if decision == Some(false) {
                self.confirm = None;
            }
        }
    }
}

impl History {
    // A different tab or the narrow sidebar can hide the whole console. Keep
    // its drafts and reading position, but don't reopen transient panels.
    pub(super) fn returned_to_console(&mut self, ctx: &egui::Context) -> bool {
        let frame = ctx.cumulative_frame_nr();
        let returned = self
            .last_console
            .replace(frame)
            .is_some_and(|last| frame.saturating_sub(last) > 1);
        if returned {
            self.menu_row = None;
            self.pending_reuse = None;
        }
        returned
    }

    // Keep a stable slot for following. This only moves the viewport; freezing
    // the MQTT feed and starting/stopping a queue listener are independent.
    pub(super) fn search_bar(&mut self, ui: &mut Ui, width: f32) {
        let follow = l("跟随");
        let button = crate::ui::controls::action_width(ui, follow, Role::Secondary).max(46.);
        let gap = ui.spacing().item_spacing.x;
        let width = width.clamp(116., 340. + button + gap);
        ui.allocate_ui_with_layout(
            vec2(width, theme::CONTROL),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.allocate_ui(
                    vec2((width - button - gap).max(52.), theme::CONTROL),
                    |ui| {
                        if search_box(ui, &mut self.search, l("搜索消息"), "", theme::CONTROL)
                            .changed()
                            && self.mode == 4
                            && self.current().is_some_and(|r| self.visible(r))
                        {
                            self.update_diff();
                        }
                    },
                );
                let active = !self.position.detached() && self.selected.is_none();
                let tip = if active {
                    "暂停自动滚动，继续接收消息"
                } else {
                    "回到列表末尾并跟随新消息"
                };
                if theme::compact_option(ui, active, follow, Some([button, 28.]), false)
                    .on_hover_text(l(tip))
                    .clicked()
                {
                    self.position.stopped = active;
                    if !active {
                        self.deselect();
                        self.locate = None;
                        self.reveal_latest = true;
                    }
                    ui.ctx().request_repaint();
                }
            },
        );
    }

    // Resolve against the original sequence each frame. No packet is
    // copied while the confirmation is open, and evicted rows cannot apply.
    pub(super) fn reuse_message(
        &mut self,
        ctx: &egui::Context,
        p: &Profile,
        allowed: bool,
        edited: bool,
    ) -> Option<&Message> {
        let seq = self.pending_reuse.take()?;
        if !allowed || p.protect {
            return None;
        }
        let row = self.record(seq)?;
        if !row.reusable(&p.driver) {
            return None;
        }
        if edited {
            let replace = details::Confirmation {
                title: l("替换当前发布草稿？"),
                action: l("替换"),
                destructive: true,
                enabled: true,
            }
            .show(ctx, "message-reuse", p, |ui| {
                details::target(
                    ui,
                    l(if row.queue { "来源" } else { "主题" }),
                    &row.msg.topic,
                );
                details::target(ui, l("大小"), &format!("{} B", row.msg.body.len()));
                ui.label(l(if row.queue {
                    "仅替换消息正文，保留当前发布目标。消息不会自动发送。"
                } else {
                    "将替换未发布的内容并关闭定时发布。消息不会自动发送。"
                }));
            });
            match replace {
                None => {
                    self.pending_reuse = Some(seq);
                    return None;
                }
                Some(false) => return None,
                Some(true) => {}
            }
        }
        Some(&self.record(seq)?.msg)
    }

    #[cfg(test)]
    pub(super) fn list(&mut self, ui: &mut Ui, height: f32, driver: &str) -> feed::Change {
        self.message_list(ui, height, driver, false)
    }
    pub(super) fn message_list(
        &mut self,
        ui: &mut Ui,
        height: f32,
        driver: &str,
        reuse: bool,
    ) -> feed::Change {
        let mut select = None;
        let mut isolate = None;
        let mut inspect = None;
        let mut remove = None;
        // Keep the row under the pointer while a stream continues to receive.
        // A menu belongs to one sequence, never the next occupant of its slot.
        let previous_menu = self.menu_row.take();
        let hold = previous_menu.is_some() || ui.input(|i| i.pointer.secondary_down());
        let metrics = feed::Metrics::new(ui);
        let gap = ui.spacing().item_spacing.y;
        self.layout_rows(&metrics, gap);
        let indices = &self.layout.indices;
        let offsets = &self.layout.offsets;
        let content = (offsets[indices.len()] - gap).max(0.);
        let bottom = (content - height).max(0.);
        let mut target = self.position.target(
            ui,
            &self.rows,
            &self.layout,
            bottom,
            !hold && std::mem::take(&mut self.reveal_latest),
            !hold
                && self.selected.is_none()
                && !ui.input(|i| {
                    i.pointer.primary_down()
                        && i.pointer
                            .interact_pos()
                            .is_some_and(|pos| ui.clip_rect().contains(pos))
                }),
        );
        if let Some(seq) = self.locate.take()
            && let Ok(i) = indices.binary_search_by_key(&seq, |&i| self.rows[i].seq)
        {
            target = offsets[i].min(bottom);
        }
        if let Some(find) = &mut self.find
            && let Some((seq, byte)) = find.take_jump()
            && let Ok(i) = indices.binary_search_by_key(&seq, |&i| self.rows[i].seq)
        {
            target = (offsets[i] + self.rows[indices[i]].preview.hit_center(&metrics, byte)
                - height * 0.5)
                .clamp(0., bottom);
        }
        let mut offset = target;
        theme::edge_scroll(ui, f32::from(panes::FEED_PAD), |ui, width| {
            let output = ScrollArea::vertical()
                .id_salt("log")
                .vertical_scroll_offset(target)
                .max_height(height)
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    ui.set_width(width);
                    ui.set_min_height(content);
                    let start = offsets
                        .partition_point(|y| *y <= viewport.top())
                        .saturating_sub(1)
                        .min(indices.len());
                    let end = offsets
                        .partition_point(|y| *y < viewport.bottom())
                        .min(indices.len());
                    ui.add_space(offsets[start]);
                    ui.skip_ahead_auto_ids(start);
                    for &i in &indices[start..end] {
                        let r = &self.rows[i];
                        let selected = self.selected == Some(r.seq) || previous_menu == Some(r.seq);
                        let (hit, _) = r.row(
                            ui,
                            selected,
                            &metrics,
                            self.find.as_deref().filter(|f| f.record == r.seq),
                        );
                        // egui also associates near misses in the inter-row
                        // gap with a clickable widget. Require an exact hit.
                        let inside = hit.interact_pointer_pos()
                            .is_none_or(|pos| hit.interact_rect.contains(pos));
                        if (inside && hit.secondary_clicked()) || previous_menu == Some(r.seq) {
                            hit.context_menu(|ui| {
                                r.copy_menu(ui, driver);
                                if reuse
                                    && r.reusable(driver)
                                    && menu_item(ui, "paste", l("填入发布区")).clicked()
                                {
                                    self.pending_reuse = Some(r.seq);
                                    ui.close();
                                }
                                if driver == "mqtt" && !r.msg.topic.is_empty()
                                    && !matches!(&self.scope, Topic::Exact(name) if name == &r.msg.topic)
                                    && menu_item(ui, "column-filter", l("只看此主题")).clicked()
                                {
                                    isolate = Some(r.msg.topic.clone());
                                    ui.close();
                                }
                                if let Some(action) = inspect::menu(ui) {
                                    inspect = Some((r.seq, action));
                                    ui.close();
                                }
                                if menu_item(ui, "trash", l("删除本地记录")).clicked() {
                                    ui.close();
                                    remove = Some(r.seq);
                                }
                            });
                            if hit.context_menu_opened() {
                                self.menu_row = Some(r.seq);
                            }
                        } else if inside && hit.clicked() {
                            select = Some((r.seq, r.detail_mode()));
                        }
                    }
                    if indices.is_empty() {
                        let empty = if !self.search.is_empty() && !self.rows.is_empty() {
                            "无匹配项"
                        } else {
                            "暂无消息"
                        };
                        ui.centered_and_justified(|ui| ui.weak(l(empty)));
                    }
                });
            offset = output.state.offset.y;
            output
        });
        let detached = self.position.detached();
        self.position.track(
            &self.rows,
            &self.layout,
            offset,
            target,
            bottom,
            self.selected.is_some(),
        );
        if detached != self.position.detached() {
            ui.ctx().request_repaint();
        }
        if let Some(topic) = isolate {
            self.isolate_topic(topic);
            ui.ctx().request_repaint();
        }
        self.inspect(ui, inspect);
        if let Some(seq) = remove {
            self.remove_local(seq);
            ui.ctx().request_repaint();
            return feed::Change::Removed(seq);
        }
        if let Some((seq, mode)) = select {
            self.select(seq, mode);
            ui.ctx().request_repaint();
            return feed::Change::Selected;
        }
        feed::Change::None
    }
    fn detail(
        &mut self,
        ui: &mut Ui,
        height: f32,
        draft: &mut Composer,
        protected: bool,
        (v5, interval, confirm): (bool, &mut u32, &mut Option<Message>),
    ) {
        let Some(r) = self.current() else { return };
        let m = &r.msg;
        let seq = r.seq;
        let mut mode = self.mode;
        let mut reuse = false;
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            r.direction(ui);
            let modes = [l("原始值"), l("格式化"), "Base64", "Hex", l("对比上一条")];
            theme::combo("display")
                .width(98.)
                .show_index(ui, &mut mode, modes.len(), |i| modes[i]);
            copy(ui, &self.rendered);
            if !protected && !m.body.is_empty() {
                reuse = icon(ui, "paste", "填入发布区");
            }
            ui.separator();
            let anchor = action(ui, l("消息详情"), Role::SubtleIcon("mqtt-details"));
            match r.details(ui, &anchor, v5, !protected) {
                Some(DetailAction::Reply) => {
                    *interval = 0;
                    *draft = Composer {
                        topic: m.response.clone(),
                        correlation: STANDARD.encode(&m.correlation),
                        ..Default::default()
                    };
                }
                Some(DetailAction::Clear) => {
                    *confirm = Some(Message {
                        topic: m.topic.clone(),
                        qos: 1,
                        retain: true,
                        ..Default::default()
                    });
                }
                None => {}
            }
            close = icon(ui, "dismiss", "关闭");
        });
        if reuse {
            self.pending_reuse = Some(seq);
        }
        if mode != self.mode {
            self.select(seq, mode)
        }
        ScrollArea::vertical()
            .id_salt(("message", seq))
            .max_height((height - 38.).max(36.))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.mode == 4
                    && let Some(table) = self.diff.as_mut()
                {
                    table.show(ui, (height - 46.).max(146.));
                    return;
                }
                let mut text = if self.mode == 4 {
                    inspect::preview(ui, &self.rendered)
                } else {
                    self.rendered.as_str()
                };
                ui.add(
                    TextEdit::multiline(&mut text)
                        .code_editor()
                        .frame(false)
                        .desired_width(f32::INFINITY)
                        .layouter(&mut value_format::layout),
                );
            });
        if close {
            self.deselect();
        }
    }
}
