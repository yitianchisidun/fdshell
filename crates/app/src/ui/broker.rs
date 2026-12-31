//! Per-tab MQTT state. Never share a client, a draft or a subscription with MCP.
use super::*;
use crate::{
    locale::localize as l,
    mqtt::{self, Action, Event, Message, Receipt},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::{Duration, Instant, SystemTime},
};
use tokio::runtime::Runtime;
use zeroize::Zeroizing;
pub(super) mod archive;
mod comparison;
mod details;
mod feed;
mod fields;
mod find;
mod inspect;
mod options;
mod panes;
pub(crate) mod queues;
mod receipt;
mod scope;
mod settings;
#[cfg(test)]
mod tests;
mod topics;
mod trace;
use scope::Topic;
mod view;
pub(in crate::ui) use settings::settings;

use theme::control_row;

#[derive(Default)]
struct Composer {
    topic: String,
    body: String,
    qos: u8,
    retain: bool,
    format: usize,
    expiry: u32,
    response: String,
    correlation: String,
    content_type: String,
    properties: Vec<(String, String)>,
}
const HELLO: &str = r#"{"message":"hello"}"#;
const EDITOR_LIMIT: usize = 2 * mqtt::MAX;
impl Composer {
    fn new_publish() -> Self {
        Self {
            format: 1,
            body: HELLO.into(),
            ..Default::default()
        }
    }
    fn has_content(&self) -> bool {
        !self.body.trim().is_empty() && mqtt::topic(&self.topic, false)
    }

    fn message(&self) -> Option<Message> {
        if !self.has_content()
            || (self.body.len() > EDITOR_LIMIT && self.body.chars().count() > EDITOR_LIMIT)
        {
            return None;
        }
        let body = match self.format {
            1 => {
                super::value_format::json(&self.body, true)?;
                self.body.as_bytes().to_vec()
            }
            2 => STANDARD.decode(self.body.trim()).ok()?,
            3 => mqtt::decode_hex(&self.body)?,
            _ => self.body.as_bytes().to_vec(),
        };
        let properties = self
            .properties
            .iter()
            .filter(|(k, v)| !k.is_empty() || !v.is_empty())
            .map(|(k, v)| (!k.trim().is_empty()).then(|| (k.clone(), v.clone())))
            .collect::<Option<_>>()?;
        let m = Message {
            topic: self.topic.clone(),
            body,
            qos: self.qos,
            retain: self.retain,
            expiry: (self.expiry > 0).then_some(self.expiry),
            response: self.response.clone(),
            correlation: STANDARD.decode(self.correlation.trim()).ok()?,
            content_type: self.content_type.clone(),
            properties,
        };
        m.valid().then_some(m)
    }
    fn reuse(&mut self, m: &Message) {
        self.topic.clone_from(&m.topic);
        self.qos = m.qos;
        // Reusing a payload must not inherit delivery options from a prior draft.
        self.retain = false;
        self.expiry = 0;
        self.properties.clear();
        self.response.clear();
        self.correlation.clear();
        self.content_type.clear();
        if let Ok(s) = std::str::from_utf8(&m.body)
            && !s.trim().is_empty()
            && !s
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            self.body = s.into();
            // A leading '[' is also common in device logs. Check that
            // the JSON editor can actually submit these bytes.
            self.format = usize::from(
                value_format::language(s) == "json" && value_format::json(s, true).is_some(),
            );
        } else {
            self.body = STANDARD.encode(&m.body);
            self.format = 2;
        }
    }
}
struct Packet {
    target: String,
    partition: i32,
    offset: i64,
    null_body: bool,
    fields: crate::queue::KafkaFields,
}
impl Packet {
    fn size(&self) -> usize {
        self.target.len()
            + self.fields.key.as_ref().map_or(0, String::len)
            + self
                .fields
                .headers
                .iter()
                .map(|h| {
                    std::mem::size_of_val(h)
                        + h.name.len()
                        + h.value.as_ref().map_or(0, String::len)
                })
                .sum::<usize>()
    }
}
struct Record {
    queue: bool,
    packet: Option<Box<Packet>>,
    seq: u64,
    time: u64,
    observed: Option<Instant>,
    msg: Message,
    out: bool,
    live_send: bool,
    preview: feed::Preview,
}
impl Record {
    fn reusable(&self, driver: &str) -> bool {
        !self.msg.body.is_empty()
            && if self.queue {
                matches!(driver, "kafka" | "rocketmq" | "rabbitmq")
                    && !self.preview.binary
                    && self.msg.body.len() <= queues::PAYLOAD_BYTES
                    && self.msg.body.iter().any(|c| !c.is_ascii_whitespace())
            } else {
                driver == "mqtt"
            }
    }
    fn detail_mode(&self) -> usize {
        if self.preview.binary || std::str::from_utf8(&self.msg.body).is_err() {
            3
        } else {
            1
        }
    }
    fn on_screen(&self, paused: Option<u64>) -> bool {
        self.live_send || paused.is_none_or(|end| self.seq <= end)
    }
    fn size(&self) -> usize {
        self.msg.size() + self.packet.as_deref().map_or(0, Packet::size)
    }
}

#[derive(Default)]
struct History {
    rows: VecDeque<Record>,
    size: usize,
    seq: u64,
    selected: Option<u64>,
    menu_row: Option<u64>,
    pending_reuse: Option<u64>,
    last_console: Option<u64>,
    paused: Option<u64>,
    // Hidden arrivals never invalidate the virtual list unless they evict a row.
    revision: u64,
    last_send: Option<receipt::Published>,
    locate: Option<u64>,
    direction: Option<bool>,
    search: String,
    find: Option<Box<find::BodyFind>>,
    search_field: scope::SearchField,
    search_cache: std::cell::RefCell<scope::SearchCache>,
    scope: Topic,
    before_isolation: Option<Topic>,
    reveal_latest: bool,
    position: feed::Position,
    layout: feed::Layout,
    topic_counts: topics::TopicCounts,
    folded: std::collections::BTreeSet<String>,
    mode: usize,
    rendered: String,
    diff: Option<Box<comparison::Table>>,
    analysis: inspect::Analysis,
}
impl History {
    fn push(&mut self, msg: Message, out: bool) {
        self.push_with_packet(msg, out, None);
    }
    fn push_with_packet(&mut self, msg: Message, out: bool, packet: Option<Box<Packet>>) {
        let time = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        self.seq += 1;
        let preview = feed::Preview::new(&msg.body);
        let record = Record {
            seq: self.seq,
            queue: packet.is_some(),
            packet,
            time,
            observed: Some(Instant::now()),
            msg,
            out,
            live_send: false,
            preview,
        };
        if self.paused.is_none() {
            self.revision += 1;
        }
        self.size += record.size();
        self.rows.push_back(record);
        while (self.size > 16 * 1024 * 1024 || self.rows.len() > 5000)
            && let Some(old) = self.rows.pop_front()
        {
            self.revision += 1;
            self.size -= old.size();
            self.search_cache.get_mut().evict(old.seq);
            if self.selected == Some(old.seq) {
                self.deselect();
            }
            self.removed(old.seq);
        }
    }
    fn deselect(&mut self) {
        self.selected = None;
        self.find = None;
        self.rendered = String::new();
        self.diff = None;
    }
    fn current(&self) -> Option<&Record> {
        self.record(self.selected?)
    }
    fn record(&self, seq: u64) -> Option<&Record> {
        self.rows
            .get(self.rows.binary_search_by_key(&seq, |r| r.seq).ok()?)
    }
    fn remove_local(&mut self, seq: u64) {
        let Ok(i) = self.rows.binary_search_by_key(&seq, |r| r.seq) else {
            return;
        };
        let Some(row) = self.rows.remove(i) else {
            return;
        };
        self.revision += 1;
        self.size -= row.size();
        self.search_cache.get_mut().evict(seq);
        if self.selected == Some(seq) {
            self.deselect();
        }
        self.removed(seq);
        self.refresh_comparison();
    }
    fn select(&mut self, seq: u64, mode: usize) {
        self.selected = Some(seq);
        self.mode = mode;
        self.diff = None;
        if mode == 4 {
            self.update_diff();
            return;
        }
        if let Some(r) = self.current() {
            self.rendered = match mode {
                2 => STANDARD.encode(&r.msg.body),
                3 => {
                    use std::fmt::Write;
                    let mut hex = String::with_capacity(r.msg.body.len() * 3);
                    for byte in &r.msg.body {
                        let _ = write!(hex, "{byte:02x} ");
                    }
                    hex
                }
                _ => {
                    let s = String::from_utf8_lossy(&r.msg.body);
                    if mode == 1 {
                        value_format::json(&s, false).or_else(|| value_format::xml(&s, false))
                    } else {
                        None
                    }
                    .unwrap_or_else(|| s.into_owned())
                }
            };
        }
    }
}
#[derive(Default)]
struct ErrorNotice(Option<(&'static str, Instant)>);
impl ErrorNotice {
    fn visible(&mut self, error: &mut &'static str, now: Instant) -> bool {
        if error.is_empty() {
            self.0 = None;
            return false;
        }
        let (prev, until) = self.0.get_or_insert((*error, now + Duration::from_secs(8)));
        if prev != error {
            *prev = *error;
            *until = now + Duration::from_secs(8);
        }
        if now >= *until {
            *error = "";
            self.0 = None;
            return false;
        }
        true
    }
    fn show(&mut self, ui: &mut Ui, error: &mut &'static str) -> bool {
        let now = Instant::now();
        if !self.visible(error, now) {
            return false;
        }
        let Some((_, until)) = self.0 else {
            return false;
        };
        ui.ctx()
            .request_repaint_after(until.saturating_duration_since(now));
        ui.colored_label(theme::colors(ui).failure, l(error));
        if icon_button(ui, "dismiss", l("关闭"), vec2(26., 26.)).clicked() {
            self.0 = None;
            *error = "";
        }
        true
    }
}
#[derive(Default)]
pub(crate) struct Workspace {
    file: Option<crate::task::Task<archive::Batch>>,
    session: Option<mqtt::Session>,
    pub(crate) connection_time: Option<crate::task::Opening>,
    ready: bool,
    pending: Option<Action>,
    submitted: Option<Instant>,
    error: &'static str,
    notice: ErrorNotice,
    retries: u32,
    retry: Option<Instant>,
    password: Zeroizing<String>,
    pub(super) link: crate::storage::topics::Link,
    subs: BTreeMap<String, u8>,
    paused: BTreeSet<String>,
    confirmed: BTreeSet<String>,
    pausing: bool,
    restore: VecDeque<(String, u8)>,
    filter: String,
    sub_q: u8,
    history: History,
    draft: Composer,
    will: Composer,
    use_will: bool,
    interval: u32,
    options_open: bool,
    options_tab: usize,
    draft_scope: Topic,
    drafts: BTreeMap<Topic, (Composer, u32)>,
    panes: panes::Panes,
    restoring: bool,
    timer: Option<(Instant, Message, Duration)>,
    confirm: Option<Message>,
    sidebar: bool,
}
impl Workspace {
    pub(super) fn with_publish_template() -> Self {
        Self {
            draft: Composer::new_publish(),
            ..Default::default()
        }
    }

    pub(super) fn live(&self) -> bool {
        self.session.is_some() || self.retry.is_some() || self.protected()
    }
    pub(super) fn protected(&self) -> bool {
        self.file.is_some()
            || self.use_will
            || !self.drafts.is_empty()
            || self.draft.edited(&self.draft_scope, self.interval)
    }
    fn connect(&mut self, ctx: &egui::Context, p: &Profile, rt: &Runtime) {
        self.error = "";
        self.retry = None;
        let will = if self.use_will {
            let Some(m) = self
                .will
                .message()
                .filter(|m| !p.protect && m.body.len() <= 65535)
            else {
                self.error = mqtt::INVALID;
                return;
            };
            Some(m)
        } else {
            None
        };
        let secret = if !self.password.is_empty() {
            self.password.clone()
        } else {
            match p.password() {
                Ok(s) => s,
                Err(e) => {
                    self.error = e;
                    return;
                }
            }
        };
        let ctx = ctx.clone();
        let session = mqtt::start(rt, p.clone(), secret, will, move || {
            ctx.request_repaint_after(Duration::from_millis(25))
        });
        self.connection_time = Some(session.opening.clone());
        self.session = Some(session);
    }
    fn plan_restore(&mut self, p: &Profile) {
        self.restore = self
            .subs
            .iter()
            .filter(|(f, _)| !self.paused.contains(*f) && !(p.protect && f.starts_with("$share/")))
            .map(|(f, q)| (f.clone(), *q))
            .collect();
    }
    fn save_subscriptions(&self) {
        self.link.save(crate::storage::topics::Saved {
            subscriptions: self
                .subs
                .iter()
                .map(|(f, q)| (f.clone(), *q, !self.paused.contains(f)))
                .collect(),
            ..Default::default()
        });
    }
    fn forget(&mut self, f: &str) {
        self.subs.remove(f);
        self.paused.remove(f);
        if self.history.scope == Topic::subscription(f) {
            self.focus_topic(Topic::All);
        }
        if self.filter == f {
            self.filter.clear();
        }
        self.save_subscriptions();
    }
    fn can_forget_locally(&self, p: &Profile, f: &str) -> bool {
        self.paused.contains(f)
            || (self.session.is_none()
                && self.retry.is_none()
                && p.mqtt
                    .as_ref()
                    .is_some_and(|s| s.clean && (!s.v5 || s.expiry == 0)))
    }
    fn change_listener(&mut self, p: &Profile, f: String, remove: bool) {
        if self.link.loading() || self.pending.is_some() || !self.restore.is_empty() {
            return;
        }
        let Some(q) = self.subs.get(&f).copied() else {
            return;
        };
        if remove && self.can_forget_locally(p, &f) {
            self.forget(&f);
        } else if self.ready {
            if remove || self.confirmed.contains(&f) {
                self.send(Action::Unsubscribe(f), p);
                self.pausing = !remove && self.pending.is_some();
            } else {
                self.send(Action::Subscribe(f, q), p);
                self.restoring = self.pending.is_some();
            }
        }
    }
    fn stop(&mut self) {
        self.session = None;
        self.ready = false;
        self.timer = None;
        self.retry = None;
        self.confirm = None;
        self.confirmed.clear();
        self.pausing = false;
        self.restore.clear();
        self.restoring = false;
        self.submitted = None;
        if self.pending.take().is_some() {
            self.error = mqtt::PENDING
        }
    }
    fn send(&mut self, a: Action, p: &Profile) {
        if !self.ready || self.pending.is_some() {
            return;
        }
        if matches!(a, Action::Publish(_)) {
            self.history.last_send = None;
        }
        if !a.valid(p.protect) {
            self.error = mqtt::INVALID;
            return;
        }
        if self
            .session
            .as_ref()
            .is_some_and(|s| s.actions.try_send(a.clone()).is_ok())
        {
            self.submitted = matches!(a, Action::Publish(_)).then(Instant::now);
            self.pending = Some(a);
            self.error = "";
        } else {
            self.error = mqtt::LOST;
            self.timer = None
        }
    }
    fn complete(&mut self, result: mqtt::Result<Receipt>) {
        if result.is_ok() {
            self.error = "";
        }
        let pausing = std::mem::take(&mut self.pausing);
        let restoring = std::mem::take(&mut self.restoring);
        let a = self.pending.take();
        let submitted = self.submitted.take();
        match (a, result) {
            (Some(Action::Subscribe(f, _)), Ok(Receipt::Subscribed(q))) => {
                if !restoring && self.filter == f {
                    self.focus_topic(Topic::subscription(&f));
                    self.filter.clear();
                    self.sidebar = false;
                }
                self.confirmed.insert(f.clone());
                let resumed = self.paused.remove(&f);
                if resumed || self.subs.get(&f) != Some(&q) {
                    self.subs.insert(f, q);
                    self.save_subscriptions();
                }
            }
            (Some(Action::Unsubscribe(f)), Ok(Receipt::Removed)) => {
                self.confirmed.remove(&f);
                if pausing {
                    self.paused.insert(f);
                    self.save_subscriptions();
                } else {
                    self.forget(&f);
                }
            }
            (Some(Action::Publish(m)), Ok(result @ (Receipt::Sent | Receipt::Confirmed))) => {
                self.history.push(m, true);
                // A response may arrive before the broker acknowledgement.
                if let Some(row) = self.history.rows.back_mut()
                    && submitted.is_some()
                {
                    row.observed = submitted;
                }
                self.history.published(if matches!(result, Receipt::Sent) {
                    "已发出 · QoS 0"
                } else {
                    "服务器已确认"
                });
            }
            (_, Err(e)) => {
                self.timer = None;
                self.error = e;
            }
            _ => self.error = mqtt::PENDING,
        }
    }
    pub(crate) fn poll(&mut self, ctx: &egui::Context, p: &Profile, rt: &Runtime) {
        if let Some(result) = self.link.take() {
            match result {
                Ok(saved) => {
                    for (f, q, on) in saved.subscriptions {
                        if !on {
                            self.paused.insert(f.clone());
                        }
                        self.subs.insert(f, q);
                    }
                    if self.ready {
                        self.plan_restore(p);
                    }
                }
                Err(e) => self.error = e,
            }
        }
        self.poll_file(ctx);
        for _ in 0..128 {
            let Some(session) = &mut self.session else {
                break;
            };
            match session.events.try_recv() {
                Ok(Event::Ready) => {
                    self.ready = true;
                    self.retries = 0;
                    self.plan_restore(p);
                }
                Ok(Event::Message(m)) => {
                    self.history.push(m, false);
                }
                Ok(Event::Done(r)) => self.complete(r),
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                x => {
                    let e = if let Ok(Event::Error(e)) = x {
                        e
                    } else {
                        mqtt::LOST
                    };
                    let retry = (self.ready || self.retries > 0)
                        && p.mqtt.as_ref().is_some_and(|s| s.reconnect)
                        && matches!(
                            e,
                            mqtt::LOST | mqtt::CONNECT_TIMEOUT | crate::queue::NETWORK
                        );
                    self.error = e;
                    self.stop();
                    if retry {
                        self.retries = (self.retries + 1).min(6);
                        self.retry = Some(Instant::now() + Duration::from_secs(1 << self.retries));
                    }
                    break;
                }
            }
        }
        if self.session.as_ref().is_some_and(|s| !s.events.is_empty()) {
            ctx.request_repaint();
        }
        if let Some(at) = self.retry {
            if at <= Instant::now() {
                self.connect(ctx, p, rt)
            } else {
                ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
            }
        }
        if self.ready && self.pending.is_none() {
            if let Some((f, q)) = self.restore.pop_front() {
                self.send(Action::Subscribe(f, q), p);
                self.restoring = self.pending.is_some();
            } else if let Some((at, m, period)) = &mut self.timer {
                if Instant::now() >= *at {
                    let m = m.clone();
                    *at = Instant::now() + *period;
                    self.send(Action::Publish(m), p);
                } else {
                    ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
                }
            }
        }
    }
}

impl Desktop {
    pub(super) fn open_messages(&mut self, ctx: &egui::Context, p: &Profile) {
        if p.queue() {
            let w = self.queues.entry(p.id).or_default();
            w.link.attach(&mut self.topics, self.vault.as_ref(), p, ctx);
            w.open(&self.secret);
        } else {
            let w = self
                .brokers
                .entry(p.id)
                .or_insert_with(Workspace::with_publish_template);
            w.link.attach(&mut self.topics, self.vault.as_ref(), p, ctx);
            if w.session.is_none() && w.retry.is_none() && !w.use_will && p.mqtt.is_some() {
                if !self.secret.is_empty() {
                    w.password.clone_from(&self.secret);
                }
                if p.user.is_empty() || p.has_password() || !w.password.is_empty() {
                    w.retries = 0;
                    w.connect(ctx, p, &self.runtime);
                }
            }
        }
    }
}
