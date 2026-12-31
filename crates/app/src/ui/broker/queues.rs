//! Broker navigation and message tools share presentation, never protocol state.
use super::*;
mod health;
#[cfg(test)]
mod lab;
mod panels;
#[cfg(test)]
mod publish_tests;
mod replay;
#[cfg(test)]
mod scroll;
mod watch;
use crate::queue::{self, Item, Request};
use tokio::sync::oneshot;

type Response = Result<Vec<Item>, &'static str>;
struct Pending {
    task: tokio::task::JoinHandle<()>,
    rx: oneshot::Receiver<Response>,
    req: Request,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}
#[derive(Default)]
pub(crate) struct Workspace {
    pub(crate) link: crate::storage::topics::Link,
    opening: bool,
    pub(crate) connection_time: Option<crate::task::Opening>,
    inspect_next: Option<u64>,
    recent: Vec<String>,
    restore_recent: bool,
    monitors: watch::Monitors,
    started: bool,
    pending: Option<Pending>,
    error: &'static str,
    notice: ErrorNotice,
    status: &'static str,
    resources: Vec<Item>,
    partitions: Vec<Item>,
    history: History,
    filter: String,
    idle_only: bool,
    tab: usize,
    sidebar: bool,
    request: Request,
    panes: panes::Panes,
    confirm: Option<Request>,
    password: Zeroizing<String>,
    drafts: BTreeMap<String, (String, bool)>,
    group: String,
    seek: panels::Seek,
    read_tag: String,
    read_key: String,
    filter_draft: (String, String),
    replay: Option<Box<replay::Draft>>,
    compose: bool,
    format: bool,
    valid_json: Option<bool>,
    new_name: String,
    count: u32,
    exchange_kind: usize,
}
const TEMPLATE: &str = "{\n  \"message\": \"hello\"\n}";
const DRAFT_LIMIT: usize = 128;
const DRAFT_BYTES: usize = 16 * 1024 * 1024;
pub(super) const PAYLOAD_BYTES: usize = 1 << 20;
fn resource_label(item: &Item, exchanges: bool) -> &str {
    // Keep the empty AMQP exchange distinct from a literal "(default)".
    if exchanges && item.name.is_empty() {
        l("默认")
    } else {
        &item.name
    }
}
fn input(ui: &mut Ui, label: &str, value: &mut String, w: f32) -> bool {
    ui.add_sized(
        vec2(w, theme::CONTROL),
        crate::ui::theme::entry(
            crate::ui::theme::line_edit(value)
                .margin(egui::Margin::symmetric(9, 0))
                .hint_text(label)
                .char_limit(512),
        ),
    )
    .on_hover_text(label)
    .changed()
}
// Keep the first line aligned with a single-line code field at any
// configured font size. Leave room for one over-limit character so the
// validation path never sends a silently truncated payload.
fn payload_edit<'a>(ui: &Ui, value: &'a mut String, limit: usize) -> impl egui::Widget + 'a {
    let line = ui.text_style_height(&egui::TextStyle::Monospace);
    let pad = ((theme::CONTROL - line) * 0.5).round().max(0.) as i8;
    theme::entry(
        TextEdit::multiline(value)
            .desired_rows(1)
            .margin(egui::Margin::symmetric(9, pad))
            .font(egui::TextStyle::Monospace)
            .char_limit(limit + 1),
    )
}
fn icon(ui: &mut Ui, name: &str, title: &str) -> bool {
    icon_button(ui, name, l(title), vec2(28., 28.)).clicked()
}
// Reserve the translated button width before a horizontal_wrapped row positions it.
// A nested add_enabled_ui alone inherits the remaining width, then overflows it.
fn primary_action(ui: &mut Ui, text: &str, enabled: bool) -> bool {
    let width = crate::ui::controls::action_width(ui, text, Role::Primary);
    ui.allocate_ui_with_layout(
        vec2(width, theme::CONTROL),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            if !enabled {
                ui.disable();
            }
            primary(ui, text)
        },
    )
    .inner
}
fn label(op: &str) -> &'static str {
    l(match op {
        "ack" => "取出并确认一条",
        "requeue" => "取出并重新入队",
        "declare" => "新建队列",
        "exchange" => "新建交换机",
        "bind" => "绑定队列",
        "create" => "新建主题",
        "publish" => "发布",
        _ => "读取",
    })
}
impl Workspace {
    fn valid_payload(&mut self) -> bool {
        let text = &self.request.payload;
        text.len() <= PAYLOAD_BYTES
            && !text.trim().is_empty()
            && (!self.format
                || *self
                    .valid_json
                    .get_or_insert_with(|| serde_json::from_str::<serde_json::Value>(text).is_ok()))
    }
    pub(super) fn open(&mut self, secret: &Zeroizing<String>) {
        if self.pending.is_none()
            && self.confirm.is_none()
            && (!self.started || self.tab == 0 && self.resources.is_empty())
        {
            if !secret.is_empty() {
                self.password.clone_from(secret);
            }
            self.opening = true;
            self.started = false;
        }
    }
    pub(crate) fn live(&self) -> bool {
        !self.monitors.is_empty() || self.has_work()
    }
    pub(crate) fn has_work(&self) -> bool {
        self.pending.is_some()
            || self.confirm.is_some()
            || self.replay.is_some()
            || !self.drafts.is_empty()
            || (!self.request.payload.is_empty() && self.request.payload != TEMPLATE)
    }
    fn start(&mut self, ui: &Ui, p: &Profile, rt: &Runtime, op: &str) {
        if self.pending.is_some() || self.confirm.is_some() {
            return;
        }
        // Recheck the final bytes, including any edits in the button frame.
        if op == "publish"
            && let Some(draft) = self.replay.as_ref()
        {
            if p.protect || p.driver != "kafka" || draft.target != self.request.target {
                return;
            }
            if let Some(request) = draft.request() {
                self.dispatch(ui, p, rt, request);
            } else {
                self.error = "格式无效";
            }
            return;
        }
        if op == "publish" {
            self.valid_json = None;
            if !self.valid_payload() {
                self.error = if self.request.payload.len() > PAYLOAD_BYTES {
                    "内容超过 1 MiB，无法应用。"
                } else {
                    "格式无效"
                };
                return;
            }
        }
        let mut r = self.request.clone();
        r.op = op.into();
        if op != "publish" {
            r.payload.clear();
        }
        if matches!(op, "read" | "requeue") {
            r.key.clone_from(&self.read_key);
            r.tags.clone_from(&self.read_tag);
        }
        if op == "lag" {
            r.key.clone_from(&self.group);
        }
        if matches!(op, "create" | "declare") {
            r.target.clone_from(&self.new_name);
            r.partition = self.count;
        }
        if op == "exchange" {
            r.target.clone_from(&self.new_name);
            r.key = ["direct", "topic", "fanout", "headers"][self.exchange_kind].into();
        }
        // The composer already has an explicit send action. Keep publish classified
        // as a write for read-only connections, broker receipts and MCP policy.
        if r.write() && p.protect {
            return;
        }
        if op == "publish" {
            if self.rabbit() && !r.exchange.is_empty() {
                r.target.clone_from(&r.key);
            } else if p.rocket_proxy {
                r.broker = "auto".into();
                r.partition = 0;
            }
        } else if r.write() {
            self.confirm = Some(r);
            return;
        }
        self.dispatch(ui, p, rt, r);
    }
    fn dispatch(&mut self, ui: &Ui, p: &Profile, rt: &Runtime, req: Request) {
        self.error = "";
        self.status = "";
        self.history.last_send = None;
        if req.op == "read" {
            self.stop_current();
        }
        if req.op == "list" {
            self.connection_time = Some(crate::task::Opening::start());
        }
        self.pending = Some(self.launch(ui.ctx(), p, rt, req));
    }
    fn launch(&self, ctx: &egui::Context, p: &Profile, rt: &Runtime, req: Request) -> Pending {
        let profile = p.clone();
        let password = self.password.clone();
        let r = req.clone();
        let ctx = ctx.clone();
        let (tx, rx) = oneshot::channel();
        let timing = self.connection_time.clone().filter(|_| req.op == "list");
        let task = rt.spawn(async move {
            let result = async {
                let secret = if password.is_empty() {
                    profile.password()?
                } else {
                    password
                };
                queue::run(&profile, &secret, &r).await
            }
            .await;
            if let Some(clock) = timing {
                clock.finish(result.is_ok());
            }
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        Pending { task, rx, req }
    }
    fn poll(&mut self, ui: &Ui, p: &Profile, rt: &Runtime) {
        let Some(job) = &mut self.pending else { return };
        let result = match job.rx.try_recv() {
            Ok(r) => r,
            Err(oneshot::error::TryRecvError::Closed) => Err("操作结果未知，请先核实服务器状态。"),
            Err(_) => {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
                return;
            }
        };
        let req = job.req.clone();
        self.pending = None;
        if result.is_ok()
            && matches!(
                req.op.as_str(),
                "detail" | "read" | "requeue" | "ack" | "publish"
            )
            && (req.op != "publish" || req.exchange.is_empty())
        {
            self.remember(&req.target);
        }
        match result {
            Err(e) => self.error = e,
            Ok(items) => match req.op.as_str() {
                "list" | "groups" | "brokers" | "exchanges" | "bindings" => {
                    self.resources = items;
                    if req.op == "list"
                        && std::mem::take(&mut self.restore_recent)
                        && self.request.target.is_empty()
                        && self.request.payload == TEMPLATE
                        && self.replay.is_none()
                        && let Some(name) = self
                            .recent
                            .iter()
                            .find(|n| self.resources.iter().any(|i| i.name == **n))
                            .cloned()
                        && self.switch(name)
                        && !self.rabbit()
                    {
                        self.start(ui, p, rt, "detail");
                    }
                }
                "detail" | "lag" => {
                    if req.op == "lag"
                        && self.request.op == "rocketmq"
                        && let Some(i) = items.first()
                        && let Some(v) = self
                            .partitions
                            .iter_mut()
                            .find(|v| v.key == i.key && v.partition == i.partition)
                    {
                        v.info.clone_from(&i.info);
                        v.metrics = i.metrics;
                        return;
                    }
                    self.partitions = items;
                    if !self.partitions.iter().any(|v| {
                        v.key == self.request.broker && v.partition as u32 == self.request.partition
                    }) && let Some(first) = self.partitions.first()
                    {
                        self.request.broker.clone_from(&first.key);
                        self.request.partition = first.partition as u32;
                        self.reset_feed();
                    }
                }
                "create" | "declare" | "bind" | "exchange" => {
                    self.status = "已完成";
                    self.new_name.clear();
                    self.started = false;
                    self.tab = 0;
                }
                _ => {
                    let sent = req.op == "publish";
                    if sent && items.len() != 1 {
                        self.error = "操作结果未知，请先核实服务器状态。";
                        return;
                    }
                    if !sent {
                        // Never hide the one message just removed by an explicit ACK.
                        self.replace_history(req.op != "ack");
                    }
                    for item in items {
                        // Only filter the fetched batch. Never hide an acknowledged delivery.
                        if matches!(req.op.as_str(), "read" | "requeue")
                            && self.request.op != "rocketmq"
                            && !req.key.is_empty()
                            && req.key != item.key
                        {
                            continue;
                        }
                        self.append(item, sent);
                    }
                    if sent && self.history.last_send.is_none() {
                        self.error = "操作结果未知，请先核实服务器状态。";
                        return;
                    }
                    self.status = if sent {
                        "已发布"
                    } else if self.history.rows.is_empty() {
                        "暂无消息"
                    } else {
                        "已完成"
                    };
                }
            },
        }
    }
    fn append(&mut self, item: Item, sent: bool) {
        let from_route = !sent
            && !self.rabbit()
            && item.name == self.request.target
            && item.partition >= 0
            && item.partition as u32 == self.request.partition;
        // Observing a record outside a cached broker range disproves that
        // snapshot. Only a fresh broker query can provide a new end offset.
        if !self.rabbit()
            && item.name == self.request.target
            && item.offset >= 0
            && let Some(part) = self
                .partitions
                .iter_mut()
                .find(|p| p.partition == item.partition && p.key == self.request.broker)
            && let Some(metrics) = part.metrics
            && (metrics.end.is_some_and(|n| item.offset >= n)
                || metrics.start.is_some_and(|n| item.offset < n))
        {
            part.metrics = None;
            part.info = "—".into();
        }
        let mut properties = vec![(
            (if self.rabbit() && sent && !item.info.is_empty() {
                "Routing key"
            } else if self.rabbit() {
                l("队列")
            } else {
                l("主题")
            })
            .to_owned(),
            item.name.clone(),
        )];
        if !self.rabbit() && item.partition >= 0 {
            properties.push((
                l(if self.request.op == "kafka" {
                    "分区"
                } else {
                    "队列"
                })
                .to_owned(),
                item.partition.to_string(),
            ));
            properties.push((l("位点").to_owned(), item.offset.to_string()));
            properties.push(("Broker".into(), self.request.broker.clone()));
        }
        if item.kafka.is_none() && !(self.rabbit() && sent && !item.info.is_empty()) {
            properties.push((
                if self.rabbit() { "Routing key" } else { "Key" }.into(),
                item.key.clone(),
            ));
        }
        properties.push((
            if self.rabbit() {
                "Exchange"
            } else if sent {
                "Message ID"
            } else {
                "Tag"
            }
            .into(),
            item.info.clone(),
        ));
        let packet = item.kafka.map(|fields| {
            Box::new(Packet {
                target: item.name.clone(),
                partition: item.partition,
                offset: item.offset,
                null_body: item.body.is_none(),
                fields,
            })
        });
        let mut topic = item.name;
        if !self.rabbit() && item.partition >= 0 {
            topic += &format!("  ·  {}  /  {}", item.partition, item.offset);
        }
        let key = if sent && self.rabbit() {
            String::new()
        } else {
            item.key
        };
        for v in [key, item.info] {
            if !v.is_empty() {
                if !topic.is_empty() {
                    topic += "  ·  ";
                }
                topic += &v;
            }
        }
        let Ok(body) = STANDARD.decode(item.body.unwrap_or_default()) else {
            self.error = "格式无效";
            return;
        };
        // A fresh history starts at its tail. Appends must respect the
        // reader's anchor, selection and in-message search like MQTT does.
        self.history.push_with_packet(
            Message {
                topic,
                body,
                content_type: "fdshell/queue".into(),
                properties,
                ..Default::default()
            },
            sent,
            packet,
        );
        if from_route {
            self.monitors
                .bind(&self.request, item.offset, self.history.seq);
        }
        if let Some(last) = self.history.rows.back_mut() {
            last.queue = true;
            last.observed = None;
            if item.time > 0 {
                last.time = item.time as u64;
            }
        }
        if sent {
            self.history.published("已发布");
        }
    }
    fn rabbit(&self) -> bool {
        self.request.op == "rabbitmq"
    }
    fn switch(&mut self, target: String) -> bool {
        if target == self.request.target {
            return true;
        }
        if self.replay.is_some() {
            self.error = "请先关闭复现草稿，再切换主题。";
            self.compose = true;
            return false;
        }
        // Test the final size before moving either draft. Opening a saved
        // destination frees its slot even when the cache is full.
        let edited = !self.request.payload.is_empty() && self.request.payload != TEMPLATE;
        if edited {
            let held = self.drafts.iter().filter(|(name, _)| **name != target);
            let bytes = held.map(|(_, (s, _))| s.len()).sum::<usize>();
            if (self.drafts.len() >= DRAFT_LIMIT && !self.drafts.contains_key(&target))
                || bytes.saturating_add(self.request.payload.len()) > DRAFT_BYTES
            {
                self.error = "请先清理主题草稿";
                return false;
            }
        }
        let (payload, format) = self
            .drafts
            .remove(&target)
            .unwrap_or_else(|| (TEMPLATE.into(), true));
        if edited {
            let mut text = std::mem::take(&mut self.request.payload);
            text.shrink_to_fit();
            self.drafts.insert(
                std::mem::take(&mut self.request.target),
                (text, self.format),
            );
        }
        self.format = format;
        self.valid_json = None;
        self.request = Request {
            op: self.request.op.clone(),
            payload,
            target,
            offset: -1,
            limit: self.request.limit,
            ..Default::default()
        };
        self.reset_route();
        true
    }
    fn can_reuse(&self, p: &Profile) -> bool {
        !p.protect && self.pending.is_none() && self.confirm.is_none() && self.replay.is_none()
    }
    fn resolve_reuse(&mut self, ctx: &egui::Context, p: &Profile) {
        if self.history.pending_reuse.is_none() {
            return;
        }
        let allowed = self.can_reuse(p);
        let edited = !self.request.payload.is_empty() && self.request.payload != TEMPLATE;
        let Some(msg) = self.history.reuse_message(ctx, p, allowed, edited) else {
            return;
        };
        let Ok(body) = std::str::from_utf8(&msg.body) else {
            return;
        };
        self.request.payload = body.to_owned();
        self.format = serde_json::from_str::<serde::de::IgnoredAny>(body).is_ok();
        self.valid_json = Some(self.format);
        self.compose = true;
        ctx.request_repaint();
    }
    fn reset_route(&mut self) {
        self.history.pending_reuse = None;
        self.request.broker.clear();
        self.request.partition = 0;
        self.request.offset = -1;
        self.request.timestamp = 0;
        self.reset_feed();
        self.partitions.clear();
        self.read_tag.clear();
        self.read_key.clear();
        self.error = "";
    }
    pub(crate) fn show(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime) {
        if let Some(result) = self.link.take() {
            match result {
                Ok(s) => {
                    self.recent = s.recent;
                    self.restore_recent = true;
                }
                Err(e) => self.error = e,
            }
        }
        self.poll(ui, p, rt);
        let narrow = ui.available_width() < 790.;
        if self.request.op.is_empty() {
            self.request = Request {
                op: p.driver.clone(),
                offset: -1,
                limit: 20,
                payload: TEMPLATE.into(),
                ..Default::default()
            };
            self.request.target.clone_from(&p.rocket_topic);
            self.sidebar = true;
            self.count = 1;
            self.format = true;
        }
        let need_password = !p.user.is_empty() && !p.has_password() && self.password.is_empty();
        if need_password {
            self.opening = false;
        }
        if !self.started
            && !self.link.loading()
            && !need_password
            && (self.opening
                || self.password.is_empty()
                || self.status == "已完成"
                || ui.input(|i| i.key_pressed(egui::Key::Enter)))
        {
            self.opening = false;
            self.started = true;
            self.start(ui, p, rt, "list");
        }
        let rect = ui.available_rect_before_wrap();
        let busy = self.pending.is_some();
        ui.spacing_mut().item_spacing = vec2(7., 5.);
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.spacing_mut().interact_size.y = theme::CONTROL;
                ui.horizontal_wrapped(|ui| {
                    if narrow && icon(ui, "workspace", "消息队列") {
                        self.sidebar = !self.sidebar;
                    }
                    glyph(ui, &p.driver, 18.);
                    ui.strong(p.label()).on_hover_text(p.target());
                    if p.driver == "rocketmq" {
                        ui.caption(if p.rocket_proxy { "gRPC" } else { "Remoting" });
                        if !p.rocket_ns.is_empty() {
                            ui.add(egui::Label::new(&p.rocket_ns).truncate());
                        }
                    }
                    if self.rabbit() {
                        ui.monospace(&p.database);
                    }
                    self.monitor_menu(ui, busy);
                    if p.tls {
                        glyph(ui, "permissions", 16.);
                    }
                    if p.protect {
                        readonly_mark(ui);
                    }
                    if !p.user.is_empty() && !p.has_password() {
                        ui.add_sized(
                            vec2(145., theme::CONTROL),
                            crate::ui::theme::entry(
                                crate::ui::theme::line_edit(&mut *self.password)
                                    .margin(egui::Margin::symmetric(9, 0))
                                    .password(true)
                                    .hint_text(l("密码")),
                            ),
                        );
                        if ui
                            .add_enabled_ui(!busy && !self.password.is_empty(), |ui| {
                                primary(ui, l("连接"))
                            })
                            .inner
                        {
                            self.started = true;
                            self.start(ui, p, rt, "list");
                        }
                    }
                    ui.separator();
                    let showing_error = self.notice.show(ui, &mut self.error);
                    if !showing_error && busy {
                        ui.caption(l("处理中"));
                    } else if !showing_error
                        && !self.history.receipt(ui)
                        && !self.status.is_empty()
                        && self.status != "已发布"
                    {
                        ui.caption(l(self.status));
                    }
                    if !self.request.target.is_empty() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&self.request.target).monospace())
                                    .truncate(),
                            );
                        });
                    }
                });
            });
        ui.separator();
        if busy {
            progress_line(ui, rect);
        }
        let mut area = ui.available_rect_before_wrap();
        if !narrow || self.sidebar {
            let mut side = area;
            if !narrow {
                side.max.x = side.left()
                    + panes::extent(
                        self.panes.sidebar,
                        area.width(),
                        (area.width() * 0.26).clamp(264., 340.),
                        258.,
                        490.,
                    );
            }
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(side.shrink2(vec2(f32::from(panes::SIDE_PAD), 0.))),
                |ui| {
                    ui.set_clip_rect(side.intersect(ui.clip_rect()));
                    ui.add_enabled_ui(!busy, |ui| self.navigation(ui, p, rt));
                },
            );
            if !narrow {
                let mut grip = side;
                grip.min.x = side.right() - 4.;
                grip.max.x += 4.;
                panes::divider(
                    ui,
                    "queue-side",
                    grip,
                    false,
                    &mut self.panes.sidebar,
                    area.width(),
                );
                area.min.x = side.right() + 3.;
            }
        }
        if !narrow || !self.sidebar {
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(area.shrink2(vec2(f32::from(panes::FEED_PAD), 0.))),
                |ui| {
                    ui.set_clip_rect(area.intersect(ui.clip_rect()));
                    self.console(ui, p, rt, busy || need_password);
                },
            );
        }
        if let Some(r) = &self.confirm {
            let decision = details::Confirmation {
                title: label(&r.op),
                action: label(&r.op),
                destructive: r.op == "ack",
                enabled: self.pending.is_none(),
            }
            .show(ui.ctx(), "queue-confirm", p, |ui| {
                let target = if self.rabbit() {
                    match r.op.as_str() {
                        "exchange" => l("交换机"),
                        _ => l("队列"),
                    }
                } else {
                    l("主题")
                };
                let mut values = vec![(target, r.target.clone())];
                if self.rabbit() {
                    values.push(("Virtual host", p.database.clone()));
                    if r.op == "bind" {
                        values.push((l("交换机"), r.exchange.clone()));
                        values.push(("Routing key", r.key.clone()));
                    }
                    if r.op == "exchange" {
                        values.push((l("交换机类型"), r.key.clone()));
                    }
                } else if r.op == "create" {
                    values.push((l("分区数"), r.partition.to_string()));
                }
                if r.op == "requeue" {
                    values.push((l("条数"), r.limit.to_string()));
                    values.push((l("当前批次的路由键"), r.key.clone()));
                }
                for (name, value) in values {
                    details::target(ui, name, &value);
                }
                if r.op == "ack" {
                    ui.colored_label(theme::colors(ui).failure, l("确认后将移除一条消息。"));
                }
                if r.op == "requeue" {
                    ui.label(l("重新入队可能改变消息顺序和投递状态。"));
                }
            });
            if decision == Some(true)
                && let Some(r) = self.confirm.take()
            {
                self.dispatch(ui, p, rt, r);
            } else if decision == Some(false) {
                self.confirm = None;
            }
        }
    }
    fn navigation(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime) {
        let rabbit = self.rabbit();
        let tabs: &[(&str, &str)] = match p.driver.as_str() {
            "kafka" => &[
                ("主题", "list"),
                ("消费组", "groups"),
                ("Broker", "brokers"),
            ],
            "rabbitmq" => &[
                ("队列", "list"),
                ("交换机", "exchanges"),
                ("绑定", "bindings"),
            ],
            _ => &[("主题", "list")],
        };
        let old = self.tab;
        if tabs.len() > 1 {
            theme::segments(
                ui,
                &mut self.tab,
                &tabs.iter().map(|(s, _)| l(s)).collect::<Vec<_>>(),
            );
        } else {
            control_row(ui, |ui| {
                ui.strong(l("主题"));
            });
        }
        control_row(ui, |ui| {
            let can_create =
                !p.protect && (self.tab == 0 && p.driver == "kafka" || rabbit && self.tab < 2);
            let w = (ui.available_width() - if can_create { 74. } else { 36. }).max(56.);
            ui.allocate_ui(vec2(w, theme::CONTROL), |ui| {
                search_box(ui, &mut self.filter, l("搜索"), "", theme::CONTROL);
            });
            if icon(ui, "reload", "刷新") || old != self.tab {
                if old != self.tab {
                    self.resources.clear();
                    self.filter.clear();
                    self.new_name.clear();
                    self.exchange_kind = 0;
                }
                self.started = true;
                self.start(ui, p, rt, tabs[self.tab].1);
            }
            if can_create {
                let op = if !rabbit {
                    "create"
                } else if self.tab == 0 {
                    "declare"
                } else {
                    "exchange"
                };
                self.create_panel(ui, p, rt, op);
            }
        });
        if self.pending.is_some() && self.resources.is_empty() {
            loading_panel(ui, ui.available_rect_before_wrap(), false);
            return;
        }
        let queues = rabbit && self.tab == 0;
        if queues {
            let idle = self
                .resources
                .iter()
                .filter(|v| v.metrics.is_some_and(|m| m.idle()))
                .count();
            if idle > 0 || self.idle_only {
                theme::checkbox(
                    ui,
                    &mut self.idle_only,
                    &format!("{}   {idle}", l("有积压且无消费者")),
                );
            }
        }
        if self.tab == 0 {
            self.recent_menu(ui, p, rt);
        }
        let term = self.filter.to_lowercase();
        let exchanges = tabs[self.tab].1 == "exchanges";
        let filtered = self
            .resources
            .iter()
            .filter(|v| !queues || !self.idle_only || v.metrics.is_some_and(|m| m.idle()))
            .filter(|v| {
                crate::search::contains(resource_label(v, exchanges), &term)
                    || crate::search::contains(&v.info, &term)
            })
            .collect::<Vec<_>>();
        if filtered.is_empty() && !self.resources.is_empty() {
            ui.weak(l("无匹配项"));
            return;
        }
        let mut chosen = None;
        let symbol = match tabs[self.tab].1 {
            "bindings" => "transfer",
            "exchanges" => "sync-data",
            "groups" => "workspace",
            "brokers" => "host-address",
            _ if rabbit => "queues",
            _ => "hash",
        };
        theme::edge_scroll(ui, f32::from(panes::SIDE_PAD), |ui, width| {
            egui::ScrollArea::vertical()
                .id_salt("queue-resources")
                .auto_shrink([false, true])
                .show_rows(ui, 31., filtered.len(), |ui, range| {
                    ui.set_width(width);
                    for i in range {
                        let v = filtered[i];
                        let hit = styled_row(
                            ui,
                            symbol,
                            resource_label(v, exchanges),
                            match tabs[self.tab].1 {
                                "groups" => v.name == self.group,
                                "exchanges" => v.name == self.request.exchange,
                                "bindings" | "brokers" => false,
                                _ => v.name == self.request.target,
                            },
                            31.,
                            RowStyle::Code,
                            &v.info,
                        );
                        if hit.clicked() {
                            chosen = Some(i);
                        }
                    }
                })
        });
        if let Some(i) = chosen {
            let v = filtered[i];
            let name = v.name.clone();
            match tabs[self.tab].1 {
                "groups" => {
                    if self.group != name {
                        self.reset_lag();
                    }
                    self.group = name;
                    if !self.request.target.is_empty() {
                        self.start(ui, p, rt, "lag");
                    }
                }
                "exchanges" => {
                    self.request.exchange = name;
                    self.compose = !p.protect;
                }
                "bindings" | "brokers" => {
                    ui.ctx().copy_text(format!("{}  {}", name, v.info));
                    return;
                }
                _ => {
                    if !self.switch(name) {
                        return;
                    }
                    self.remember(&self.request.target.clone());
                    if !rabbit {
                        self.start(ui, p, rt, "detail");
                    }
                }
            }
            self.sidebar = false;
        }
    }

    fn message_search(&mut self, ui: &mut Ui, kafka: bool, reserve: f32) {
        if kafka {
            self.history.search_field.picker(ui);
        }
        self.history.search_bar(ui, ui.available_width() - reserve);
    }

    fn console(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime, blocked: bool) {
        if self.history.returned_to_console(ui.ctx()) {
            self.inspect_next = None;
        }
        let rabbit = self.rabbit();
        let mut cmd = "";
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = theme::CONTROL;
            ui.add_enabled_ui(!blocked, |ui| {
                let mut target = self.request.target.clone();
                if input(
                    ui,
                    l(if rabbit { "队列" } else { "主题" }),
                    &mut target,
                    if p.driver == "rocketmq" {
                        (ui.available_width()
                            - if self.request.timestamp > 0 {
                                658.
                            } else {
                                572.
                            })
                        .clamp(160., 334.)
                    } else if p.driver == "kafka" {
                        (ui.available_width()
                            - if self.request.timestamp > 0 {
                                530.
                            } else {
                                444.
                            })
                        .clamp(135., 340.)
                    } else {
                        (ui.available_width() * 0.44).clamp(135., 340.)
                    },
                ) {
                    // Manual entry must not overwrite a stored draft when the
                    // user later switches back through the resource list.
                    self.switch(target);
                }
                if !rabbit {
                    if icon(ui, "reload", "分区与位点") {
                        cmd = "detail";
                    }
                    if p.driver == "rocketmq" && input(ui, "Broker", &mut self.request.broker, 124.)
                    {
                        self.reset_feed();
                    }
                    ui.label(l(if p.driver == "kafka" {
                        "分区"
                    } else {
                        "队列"
                    }));
                    if ui
                        .add(crate::ui::theme::number(
                            egui::DragValue::new(&mut self.request.partition)
                                .range(0..=i32::MAX as u32),
                        ))
                        .changed()
                    {
                        self.reset_feed();
                    }
                    ui.separator();
                    self.seek_panel(ui);
                }
                self.filters(ui);
                ui.allocate_ui_with_layout(
                    vec2(80., theme::CONTROL),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(l("条数"));
                        ui.add(crate::ui::theme::number(
                            egui::DragValue::new(&mut self.request.limit).range(1..=100),
                        ));
                    },
                );
            });
            let ready = !blocked && !self.request.target.trim().is_empty();
            self.watch_control(ui, p, ready);
            let op = if rabbit { "requeue" } else { "read" };
            if primary_action(ui, label(op), ready && (!rabbit || !p.protect)) {
                cmd = op;
            }
            if rabbit {
                ui.allocate_ui_with_layout(
                    vec2(28., 28.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if !ready || p.protect {
                            ui.disable();
                        }
                        let anchor = icon_button(ui, "more-actions", l("更多操作"), vec2(28., 28.));
                        egui::Popup::menu(&anchor)
                            .frame(theme::popup(ui))
                            .show(|ui| {
                                ui.set_width(190.);
                                if menu_item(ui, "trash", label("ack")).clicked() {
                                    cmd = "ack";
                                    ui.close();
                                }
                            });
                    },
                );
            }
        });
        ui.add_enabled_ui(!blocked, |ui| {
            if rabbit && p.protect {
                ui.caption(l("取消息会改变投递状态，需要写权限。"));
            }
            if !rabbit {
                control_row(ui, |ui| {
                    ui.caption(l("消费组"));
                    let width = (ui.available_width() - 150.).clamp(90., 190.);
                    if input(ui, "Group ID", &mut self.group, width) {
                        self.reset_lag();
                    }
                    if ui
                        .add_enabled_ui(
                            !self.group.is_empty() && !self.request.target.is_empty(),
                            |ui| secondary(ui, l("查询积压")),
                        )
                        .inner
                    {
                        cmd = "lag";
                    }
                });
            }
        });
        if !self.partitions.is_empty() {
            ui.add_enabled_ui(!blocked, |ui| self.distribution(ui));
        } else if rabbit && self.tab == 0 {
            self.rabbit_snapshot(ui);
        }
        ui.separator();
        self.show_cached();
        self.history.reconcile();
        let inspect = self.inspect_next.take();
        if !self.history.find_bar(ui) {
            let kafka_search = p.driver == "kafka";
            let stacked =
                (kafka_search && ui.available_width() < 540.) || ui.available_width() < 400.;
            if stacked {
                control_row(ui, |ui| self.message_search(ui, kafka_search, 0.));
            }
            control_row(ui, |ui| {
                let reserve = if self.history.current().is_some() {
                    278.
                } else {
                    132.
                };
                if !stacked {
                    self.message_search(ui, kafka_search, reserve);
                }
                self.history.reconcile();
                self.history.find_button(ui);
                if let Some(r) = self.history.current() {
                    if let Some(draft) = panels::inspect(
                        ui,
                        r,
                        inspect == Some(r.seq),
                        !p.protect && !blocked && self.replay.is_none() && p.driver == "kafka",
                    ) {
                        self.replay = Some(Box::new(draft));
                        self.compose = true;
                    }
                    if !r.msg.body.is_empty() && icon(ui, "copy", r.copy_label()) {
                        r.copy_body(ui);
                    }
                    if self.can_reuse(p) && r.reusable(&p.driver) && icon(ui, "paste", "填入发布区")
                    {
                        self.history.pending_reuse = Some(r.seq);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !p.protect
                        && action(
                            ui,
                            l(if self.compose {
                                "收起发布区"
                            } else {
                                "写消息"
                            }),
                            Role::SubtleIcon(if self.compose { "collapse" } else { "publish" }),
                        )
                        .clicked()
                    {
                        self.compose = !self.compose;
                    }
                    let total = self.history.rows.len();
                    if self.history.search.is_empty() {
                        ui.caption(total.to_string());
                    } else {
                        let visible: usize = self.history.counts().iter().sum();
                        ui.caption(format!("{visible}/{total}"));
                    }
                });
            });
        }
        let area = ui.available_rect_before_wrap();
        let mut log = area;
        if self.compose && !p.protect {
            let height = panes::extent(self.panes.compose, area.height(), 205., 120., 90.)
                .min(area.height());
            let mut grip = area;
            grip.min.y = area.bottom() - height;
            grip.max.y = grip.top() + 8.;
            log.max.y = grip.top();
            panes::divider(
                ui,
                "queue-compose",
                grip,
                true,
                &mut self.panes.compose,
                area.height(),
            );
            let mut editor = area;
            editor.min.y = grip.bottom() + 4.;
            ui.scope_builder(egui::UiBuilder::new().max_rect(editor), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(editor));
                egui::ScrollArea::vertical()
                    .id_salt("queue-payload")
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!blocked, |ui| {
                            if let Some(draft) = &mut self.replay {
                                match draft.editor(ui, editor.height()) {
                                    replay::Intent::Close => {
                                        self.replay = None;
                                        self.error = "";
                                    }
                                    replay::Intent::Publish => cmd = "publish",
                                    replay::Intent::None => {}
                                }
                                return;
                            }
                            ui.horizontal_wrapped(|ui| {
                                if rabbit {
                                    input(ui, "Exchange", &mut self.request.exchange, 136.);
                                    if !self.request.exchange.is_empty() {
                                        input(ui, "Routing key", &mut self.request.key, 150.);
                                    } else {
                                        ui.caption(l("默认交换机按队列名路由"));
                                    }
                                    if !self.request.exchange.is_empty()
                                        && !self.request.target.is_empty()
                                        && self.request.target.len() <= 255
                                        && self.request.exchange.len() <= 255
                                        && self.request.key.len() <= 255
                                        && secondary(ui, l("绑定"))
                                    {
                                        cmd = "bind";
                                    }
                                } else if p.driver == "rocketmq" {
                                    input(ui, "Tag", &mut self.request.tags, 120.);
                                    input(ui, "Key", &mut self.request.key, 142.);
                                } else if p.driver == "kafka" {
                                    input(ui, "Key", &mut self.request.key, 150.);
                                }
                                theme::checkbox(ui, &mut self.format, "JSON");
                                let valid = self.valid_payload();
                                if self.request.payload.len() > PAYLOAD_BYTES {
                                    ui.colored_label(
                                        theme::colors(ui).failure,
                                        l("内容超过 1 MiB，无法应用。"),
                                    );
                                }
                                if icon(ui, "format", "格式化") {
                                    if let Some(text) =
                                        crate::ui::value_format::json(&self.request.payload, false)
                                    {
                                        self.request.payload = text;
                                        self.format = true;
                                        self.valid_json = None;
                                    } else {
                                        self.error = "格式无效";
                                    }
                                }
                                let bad_tag = p.driver == "rocketmq"
                                    && (self.request.tags == "*"
                                        || self.request.tags.contains("||"));
                                if bad_tag {
                                    ui.colored_label(
                                        theme::colors(ui).failure,
                                        l("发布仅支持单个标签"),
                                    );
                                }
                                let internal = p.driver == "kafka"
                                    && queue::KAFKA_INTERNAL
                                        .contains(&self.request.target.as_str());
                                if internal {
                                    ui.colored_label(theme::colors(ui).warn, l("内部主题只读"));
                                }
                                let can_send = valid
                                    && !internal
                                    && !bad_tag
                                    && if rabbit && !self.request.exchange.is_empty() {
                                        !self.request.exchange.trim().is_empty()
                                            && self.request.exchange.len() <= 255
                                            && self.request.key.len() <= 255
                                    } else {
                                        !self.request.target.trim().is_empty()
                                            && (!rabbit || self.request.target.len() <= 255)
                                    };
                                if primary_action(ui, l("发布"), can_send) {
                                    cmd = "publish";
                                }
                            });
                            if ui
                                .add_sized(
                                    vec2(ui.available_width(), (editor.height() - 54.).max(68.)),
                                    payload_edit(ui, &mut self.request.payload, PAYLOAD_BYTES),
                                )
                                .changed()
                            {
                                self.valid_json = None;
                            }
                        });
                    });
            });
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(log), |ui| {
            ui.shrink_clip_rect(log.with_max_x(log.right() + f32::from(panes::FEED_PAD)));
            if blocked && self.pending.is_some() && self.history.rows.is_empty() {
                loading_panel(ui, log, false);
            } else {
                let reuse = self.can_reuse(p);
                match self
                    .history
                    .message_list(ui, log.height().max(1.), &p.driver, reuse)
                {
                    feed::Change::Selected => {
                        self.inspect_next = self.history.selected;
                        ui.ctx().request_repaint();
                    }
                    feed::Change::Removed(seq) => {
                        self.monitors.forget(seq);
                        self.inspect_next = None;
                    }
                    feed::Change::None => {}
                }
            }
        });
        if !cmd.is_empty() && self.history.pending_reuse.is_none() {
            self.start(ui, p, rt, cmd);
        }
        self.resolve_reuse(ui.ctx(), p);
    }
}

#[cfg(test)]
pub(in crate::ui) fn preview(ui: &mut Ui, driver: &str, rt: &Runtime) {
    let mut p = Profile::new(driver);
    p.protect = false;
    p.name = "lab".into();
    p.host = "localhost".into();
    let mut w = Workspace {
        started: true,
        compose: true,
        format: true,
        request: Request {
            op: driver.into(),
            target: "orders.events".into(),
            limit: 20,
            offset: -1,
            payload: TEMPLATE.into(),
            ..Default::default()
        },
        ..Default::default()
    };
    for t in [
        "orders.events",
        "orders.retry",
        "billing.paid",
        "inventory.sync",
    ] {
        w.resources.push(Item {
            name: t.into(),
            metrics: (driver == "rabbitmq").then_some(queue::Metrics {
                ready: Some(42),
                unacked: Some(8),
                consumers: Some(3),
                ..Default::default()
            }),
            info: if driver == "kafka" {
                "6 P".into()
            } else {
                String::new()
            },
            ..Default::default()
        });
    }
    if !w.rabbit() {
        for i in 0..6 {
            w.partitions.push(Item {
                name: format!("{}{i}", if driver == "rocketmq" { "Q" } else { "P" }),
                key: if driver == "rocketmq" {
                    "broker-a".into()
                } else {
                    String::new()
                },
                partition: i,
                metrics: (driver == "kafka").then_some(queue::Metrics {
                    start: Some(0),
                    end: Some([245, 123, 325, 96, 165, 143][i as usize]),
                    ..Default::default()
                }),
                info: if driver == "rocketmq" {
                    "broker-a".into()
                } else {
                    format!("[0, {})", [245, 123, 325, 96, 165, 143][i as usize])
                },
                ..Default::default()
            });
        }
    }
    for i in 0..3 {
        w.append(
            Item {
                name: "orders.events".into(),
                key: format!("ord-102{i}"),
                offset: 242 + i,
                body: Some(STANDARD.encode(br#"{"orderId":1025,"state":"paid","currency":"CNY"}"#)),
                ..Default::default()
            },
            i == 1,
        );
    }
    if driver == "rocketmq" {
        w.request.broker = "broker-a".into();
    }
    if ui
        .ctx()
        .data(|d| d.get_temp::<String>(egui::Id::new("queue-panel")))
        .as_deref()
        == Some(l("消息详情"))
    {
        w.history.select(2, 0);
    }
    if ui
        .ctx()
        .data(|d| d.get_temp::<String>(egui::Id::new("queue-panel")))
        .as_deref()
        == Some(l("新建交换机"))
    {
        w.tab = 1;
        w.new_name = "orders".into();
    }
    w.show(ui, &p, rt);
}

#[test]
fn switching_topic_restores_local_payload_and_resets_routing() {
    let mut w = Workspace {
        request: Request {
            op: "rocketmq".into(),
            target: "first".into(),
            broker: "first-broker".into(),
            payload: "first draft".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    w.switch("second".into());
    assert!(w.request.broker.is_empty());
    assert_eq!(w.request.payload, TEMPLATE);
    assert!(w.format);
    w.switch("first".into());
    assert_eq!(w.request.payload, "first draft");
    assert!(!w.format);
}

#[test]
fn queue_draft_limit_never_discards_the_current_or_destination_payload() {
    for driver in ["kafka", "rocketmq", "rabbitmq"] {
        let mut w = Workspace::default();
        w.request.op = driver.into();
        for i in 0..DRAFT_LIMIT {
            assert!(w.switch(i.to_string()));
            w.request.payload = format!("draft {i}");
            w.format = false;
        }
        assert!(w.switch("current".into()));
        w.request.payload = "current draft".into();
        w.request.key = "not forwarded".into();
        assert!(!w.switch("new".into()));
        assert_eq!(w.request.target, "current");
        assert_eq!(w.request.payload, "current draft");
        assert_eq!(w.request.key, "not forwarded");
        assert!(w.switch("0".into()));
        assert_eq!(w.request.payload, "draft 0");
        assert!(!w.format);
        assert!(w.request.key.is_empty());
        assert_eq!(w.drafts.len(), DRAFT_LIMIT);
        w.request.payload.clear();
        assert!(w.switch("current".into()));
        assert_eq!(w.request.payload, "current draft");
        assert!(w.format);
    }
}

#[test]
fn queue_payload_uses_wire_bytes_and_revalidates_when_switching() {
    let mut w = Workspace::default();
    assert!(w.switch("json".into()));
    assert!(w.valid_payload());
    assert_eq!(w.valid_json, Some(true));
    assert!(w.switch("other".into()));
    assert_eq!(w.valid_json, None);
    w.request.payload = "{".into();
    assert!(!w.valid_payload());
    assert_eq!(w.valid_json, Some(false));
    w.format = false;
    assert!(w.valid_payload());
    w.request.payload = "a".repeat(PAYLOAD_BYTES - 3);
    w.request.payload.push('温');
    assert!(w.valid_payload());
    w.request.payload.push('a');
    assert!(!w.valid_payload());
    w.request.payload = "a".repeat(PAYLOAD_BYTES + 1);
    assert!(!w.valid_payload());
    assert!(w.switch("json".into()));
    assert!(w.format && w.valid_payload());
}

#[test]
fn queue_publish_rechecks_the_final_payload_before_dispatch() -> std::io::Result<()> {
    // No worker threads: even a regression cannot run a broker request.
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let ctx = egui::Context::default();
    let mut p = Profile::new("kafka");
    p.protect = false;
    let mut w = Workspace::default();
    assert!(w.switch("sample".into()));
    assert!(w.valid_payload());
    w.request.payload = "{broken".into();
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| w.start(ui, &p, &rt, "publish"));
    });
    assert!(w.pending.is_none());
    assert_eq!(w.error, "格式无效");
    assert_eq!(w.request.payload, "{broken");
    Ok(())
}
