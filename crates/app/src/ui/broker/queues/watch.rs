//! A watcher only issues read-only snapshots. Never reuse a publish request,
//! commit an offset, or issue basic.get (including requeue) on a timer.
use super::*;

const MAX_ROUTES: usize = 8;
const RECENT: usize = 20;
const PERIOD: Duration = Duration::from_secs(3);

#[derive(Clone, PartialEq, Eq, Debug)]
struct Route {
    target: String,
    broker: String,
    partition: u32,
}
impl Route {
    fn matches(&self, r: &Request) -> bool {
        self.target == r.target && self.partition == r.partition && self.broker == r.broker
    }
    fn from(r: &Request) -> Self {
        Self {
            target: r.target.clone(),
            broker: r.broker.clone(),
            partition: r.partition,
        }
    }
    fn label(&self, rabbit: bool) -> String {
        if rabbit {
            self.target.clone()
        } else if self.broker.is_empty() {
            format!("{} · P{}", self.target, self.partition)
        } else {
            format!("{} · {} / Q{}", self.target, self.broker, self.partition)
        }
    }
}
struct Cached {
    item: Item,
    size: usize,
    row: Option<u64>,
}
struct Watch {
    route: Route,
    due: Instant,
    offset: i64,
    cache: VecDeque<Cached>,
    bytes: usize,
}
impl Watch {
    fn request(&self, rabbit: bool) -> Request {
        let mut r = Request {
            op: "list".into(),
            limit: 20,
            ..Default::default()
        };
        if !rabbit {
            r.op = "read".into();
            r.target.clone_from(&self.route.target);
            r.partition = self.route.partition;
            r.broker.clone_from(&self.route.broker);
            r.offset = self.offset;
        }
        r
    }
    fn keep(&mut self, item: Item) {
        let size = item.body.as_ref().map_or(0, String::len)
            + item.info.len()
            + item.name.len()
            + item.key.len()
            + item.kafka.as_ref().map_or(0, |f| {
                f.key.as_ref().map_or(0, String::len)
                    + f.headers
                        .iter()
                        .map(|h| {
                            h.name.len()
                                + h.value.as_ref().map_or(0, String::len)
                                + std::mem::size_of_val(h)
                        })
                        .sum::<usize>()
            });
        self.bytes += size;
        self.cache.push_back(Cached {
            item,
            size,
            row: None,
        });
        while (self.cache.len() > RECENT || self.bytes > PAYLOAD_BYTES) && self.cache.len() > 1 {
            if let Some(old) = self.cache.pop_front() {
                self.bytes -= old.size;
            }
        }
    }
}
#[derive(Default)]
pub(super) struct Monitors {
    active: Vec<Watch>,
    flight: Option<(Route, Pending)>,
    shown: Option<Route>,
}
impl Monitors {
    // Only incoming records for this exact route can be restored by show_cached.
    // Never rewind the cursor, even if the last displayed record is removed.
    pub(super) fn bind(&mut self, request: &Request, offset: i64, seq: u64) {
        if let Some(i) = self.index(request)
            && let Some(cached) = self.active[i]
                .cache
                .iter_mut()
                .rev()
                .find(|c| c.item.offset == offset)
        {
            cached.row = Some(seq);
        }
    }
    pub(super) fn forget(&mut self, seq: u64) {
        for w in &mut self.active {
            if let Some(i) = w.cache.iter().position(|c| c.row == Some(seq))
                && let Some(cached) = w.cache.remove(i)
            {
                w.bytes -= cached.size;
                return;
            }
        }
    }
    #[cfg(test)]
    pub(super) fn settled(&self) -> bool {
        self.flight.is_none()
    }
    pub(super) fn is_empty(&self) -> bool {
        self.active.is_empty()
    }
    fn index(&self, r: &Request) -> Option<usize> {
        self.active.iter().position(|w| w.route.matches(r))
    }
    fn stop(&mut self, i: usize) {
        let route = self.active.remove(i).route;
        if self.flight.as_ref().is_some_and(|(k, _)| *k == route) {
            self.flight = None;
        }
        if self.shown.as_ref() == Some(&route) {
            self.shown = None;
        }
    }
}
impl Workspace {
    pub(super) fn remember(&mut self, name: &str) {
        if name.is_empty() || self.link.loading() || self.recent.first().is_some_and(|n| n == name)
        {
            return;
        }
        self.recent.retain(|s| s != name);
        self.recent.insert(0, name.into());
        self.recent.truncate(RECENT);
        self.link.save(crate::storage::topics::Saved {
            recent: self.recent.clone(),
            ..Default::default()
        });
    }
    pub(super) fn recent_menu(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime) {
        if self.recent.is_empty() {
            return;
        }
        let mut choice = None;
        theme::combo("queue-recent")
            .width(ui.available_width())
            .selected_text(l("最近访问"))
            .show_ui(ui, |ui| {
                ui.set_width(246.);
                for name in &self.recent {
                    if theme::compact_option(ui, name == &self.request.target, name, None, true)
                        .on_hover_text(name)
                        .clicked()
                    {
                        choice = Some(name.clone());
                        ui.close();
                    }
                }
                ui.separator();
                if secondary(ui, l("清空历史")) {
                    choice = Some(String::new());
                    ui.close();
                }
            });
        if let Some(name) = choice {
            if name.is_empty() {
                self.recent.clear();
                self.link.save(Default::default());
            } else if self.switch(name.clone()) {
                self.remember(&name);
                self.sidebar = false;
                if !self.rabbit() {
                    self.start(ui, p, rt, "detail");
                }
            }
        }
    }
    pub(super) fn stop_current(&mut self) {
        if let Some(i) = self.monitors.index(&self.request) {
            self.monitors.stop(i);
        }
    }
    fn start_current(&mut self) {
        if self.request.target.trim().is_empty()
            || self.monitors.index(&self.request).is_some()
            || self.monitors.active.len() >= MAX_ROUTES
        {
            return;
        }
        let route = Route::from(&self.request);
        self.remember(&route.target);
        self.monitors.active.push(Watch {
            route,
            due: Instant::now(),
            offset: -1,
            cache: Default::default(),
            bytes: 0,
        });
    }
    pub(super) fn watch_control(&mut self, ui: &mut Ui, p: &Profile, ready: bool) {
        let active = self.monitors.index(&self.request).is_some();
        let full = self.monitors.active.len() >= MAX_ROUTES;
        let tip = if full {
            "最多同时监听 8 项"
        } else if self.rabbit() {
            "监听队列积压，不取消息"
        } else {
            "监听当前分区的新消息，不提交位点"
        };
        let enabled = active
            || (ready
                && !full
                && (p.user.is_empty() || p.has_password() || !self.password.is_empty()));
        if view::listener_button(ui, active, enabled, tip) {
            if active {
                self.stop_current();
            } else {
                self.start_current();
            }
            ui.ctx().request_repaint();
        }
    }
    pub(super) fn monitor_menu(&mut self, ui: &mut Ui, busy: bool) {
        if self.monitors.is_empty() {
            return;
        }
        let mut stop = None;
        let mut view = None;
        let rabbit = self.rabbit();
        theme::combo("queue-watch")
            .width(116.)
            .selected_text(format!("{}  {}", l("监听中"), self.monitors.active.len()))
            .show_ui(ui, |ui| {
                ui.set_width(288.);
                for (i, w) in self.monitors.active.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let label = w.route.label(rabbit);
                        ui.allocate_ui_with_layout(
                            vec2(246., 30.),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                if ui
                                    .add_enabled_ui(!busy, |ui| {
                                        styled_row(
                                            ui,
                                            if rabbit { "queues" } else { "hash" },
                                            &label,
                                            w.route.matches(&self.request),
                                            30.,
                                            RowStyle::Code,
                                            "",
                                        )
                                        .on_hover_text(&label)
                                        .clicked()
                                    })
                                    .inner
                                {
                                    view = Some(w.route.clone());
                                    ui.close();
                                }
                            },
                        );
                        if view::listener_button(ui, true, true, "开启监听") {
                            stop = Some(i);
                            ui.close();
                        }
                    });
                }
            });
        if let Some(i) = stop {
            self.monitors.stop(i);
        }
        if let Some(route) = view {
            self.view_watch(route);
        }
    }
    fn view_watch(&mut self, route: Route) {
        if !self.switch(route.target.clone()) {
            return;
        }
        if !route.matches(&self.request) {
            self.request.partition = route.partition;
            self.request.broker = route.broker;
            self.reset_feed();
        }
        self.sidebar = false;
        self.remember(&route.target);
        self.show_cached();
    }
    pub(super) fn replace_history(&mut self, keep_search: bool) {
        // Keep row identities unique across reads, partitions and topic changes.
        let mut next = History {
            seq: self.history.seq,
            ..Default::default()
        };
        // A fetch can replace the entire snapshot. Retain the user's scroll
        // choice, never an anchor from a different topic or partition.
        next.position.stopped = self.history.position.stopped;
        next.trend.preferences = std::mem::take(&mut self.history.trend.preferences);
        next.analysis.removed =
            self.history.analysis.pin.is_some() || self.history.analysis.removed;
        if keep_search {
            next.search = std::mem::take(&mut self.history.search);
            next.search_field = self.history.search_field;
        }
        self.history = next;
        self.inspect_next = None;
    }
    // The inspector and the cache marker belong to the same route as the rows.
    pub(super) fn reset_feed(&mut self) {
        self.replace_history(false);
        self.monitors.shown = None;
        self.status = "";
    }
    pub(super) fn show_cached(&mut self) {
        if self.rabbit()
            || self
                .monitors
                .shown
                .as_ref()
                .is_some_and(|r| r.matches(&self.request))
        {
            return;
        }
        self.monitors.shown = None;
        if let Some(i) = self.monitors.index(&self.request) {
            let w = &self.monitors.active[i];
            self.monitors.shown = Some(w.route.clone());
            let batch = w
                .cache
                .iter()
                .map(|cached| cached.item.clone())
                .collect::<Vec<_>>();
            self.replace_history(true);
            for item in batch {
                self.append(item, false);
            }
        }
    }
    fn receive_watch(&mut self, route: Route, response: Response) {
        let Some(i) = self.monitors.active.iter().position(|w| w.route == route) else {
            return;
        };
        let items = match response {
            Err(e) => {
                self.error = e;
                self.monitors.stop(i);
                return;
            }
            Ok(items) => items,
        };
        if self.rabbit() {
            for w in &mut self.monitors.active {
                w.due = Instant::now() + PERIOD;
                if self.tab == 0
                    && let Some(new) = items.iter().find(|item| item.name == w.route.target)
                    && let Some(old) = self
                        .resources
                        .iter_mut()
                        .find(|item| item.name == w.route.target)
                {
                    old.info.clone_from(&new.info);
                    old.metrics = new.metrics;
                }
            }
            return;
        }
        let visible = route.matches(&self.request);
        for item in items {
            let w = &mut self.monitors.active[i];
            if item.name != route.target
                || item.partition as u32 != route.partition
                || item.offset < w.offset
            {
                continue;
            }
            w.offset = item.offset.saturating_add(1);
            if visible {
                w.keep(item.clone());
                self.append(item, false);
            } else {
                w.keep(item);
            }
        }
    }
    pub(crate) fn poll_monitors(&mut self, ctx: &egui::Context, p: &Profile, rt: &Runtime) {
        if self.monitors.is_empty() {
            return;
        }
        self.show_cached();
        if let Some((route, job)) = &mut self.monitors.flight {
            let result = match job.rx.try_recv() {
                Ok(r) => r,
                Err(oneshot::error::TryRecvError::Closed) => {
                    Err("消息队列请求失败，请检查地址、协议和权限。")
                }
                Err(_) => return,
            };
            let r = route.clone();
            self.monitors.flight = None;
            self.receive_watch(r, result);
        }
        if let Some(w) = self.monitors.active.iter_mut().min_by_key(|w| w.due) {
            let now = Instant::now();
            if w.due > now {
                ctx.request_repaint_after(w.due - now);
                return;
            }
            w.due = now + PERIOD;
            let req = w.request(p.driver == "rabbitmq");
            self.monitors.flight = Some((w.route.clone(), self.launch(ctx, p, rt, req)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watcher_advances_offset_without_moving_the_reader() {
        use crate::ui::ops_lab::{frame, scene};
        for driver in ["kafka", "rocketmq"] {
            let ctx = scene();
            theme::reduce_motion(&ctx, true);
            let mut w = Workspace::default();
            w.request.op = driver.into();
            w.request.target = "events".into();
            w.history.search = "item-".into();
            w.start_current();
            w.show_cached();
            assert_eq!(w.history.search, "item-");
            let route = Route::from(&w.request);
            let row = |offset| Item {
                name: "events".into(),
                offset,
                body: Some(STANDARD.encode(format!("item-{offset}"))),
                ..Default::default()
            };
            let render = |w: &mut Workspace| {
                frame(&ctx, vec![], |ui| {
                    w.history.list(ui, 180., driver);
                })
            };
            let visible = |w: &mut Workspace, body: &str| {
                render(w).shapes.iter().any(|s| {
                    matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == body
                        && s.clip_rect.contains(t.pos + t.galley.size() * 0.5))
                })
            };
            w.receive_watch(route.clone(), Ok((0..12).map(row).collect()));
            assert!(visible(&mut w, "item-11"));
            w.receive_watch(route.clone(), Ok(vec![row(12)]));
            assert!(visible(&mut w, "item-12"));
            w.history.select(13, 1);
            w.history.find = Some(Box::default());
            w.receive_watch(route, Ok((13..20).map(row).collect()));
            assert!(visible(&mut w, "item-12"));
            assert!(!visible(&mut w, "item-19"));
            assert!(w.history.position.detached());
            assert_eq!(w.history.selected, Some(13));
            assert!(w.history.find.is_some());
            assert_eq!(w.monitors.active[0].request(false).offset, 20);
            assert!(w.pending.is_none());
            w.stop_current();
            assert_eq!(w.history.counts(), [20, 0]);
            w.history.search_field = scope::SearchField::Key;
            w.start_current();
            w.show_cached();
            assert_eq!(w.history.search, "item-");
            assert!(w.history.search_field == scope::SearchField::Key);
            assert!(w.switch("second".into()));
            assert!(w.history.search.is_empty());
            assert!(w.history.search_field == scope::SearchField::Message);
        }
    }

    #[test]
    fn background_partitions_are_isolated_and_stopping_drops_late_replies() {
        let mut w = Workspace::default();
        w.request.op = "kafka".into();
        w.request.target = "a".into();
        w.request.payload = "a private draft".into();
        w.start_current();
        let a = Route::from(&w.request);
        w.request.partition = 1;
        w.start_current();
        let b = Route::from(&w.request);
        w.show_cached();
        let row = |partition| Item {
            name: "a".into(),
            offset: 11,
            partition,
            ..Default::default()
        };
        w.receive_watch(a.clone(), Ok(vec![row(0), row(0), row(1)]));
        assert_eq!(w.monitors.active[0].cache.len(), 1);
        assert_eq!(w.monitors.active[0].request(false).offset, 12);
        assert!(w.monitors.active[0].request(false).payload.is_empty());
        assert!(w.history.rows.is_empty());
        w.receive_watch(b.clone(), Ok(vec![row(1)]));
        assert_eq!(w.history.rows.len(), 1);
        w.stop_current();
        w.receive_watch(b, Err("late failure"));
        assert_eq!(w.error, "");
        assert_eq!(w.monitors.active.len(), 1);
        w.request.partition = 0;
        w.show_cached();
        assert_eq!(w.history.rows.len(), 1);
        assert_eq!(w.request.payload, "a private draft");
        assert_eq!(w.recent.len(), 1);
    }
    #[test]
    fn revisiting_a_watched_route_restores_only_its_own_rows() {
        let mut w = Workspace::default();
        w.request.op = "rocketmq".into();
        w.request.target = "events".into();
        for broker in ["east", "west"] {
            w.request.broker = broker.into();
            w.start_current();
            w.receive_watch(
                Route::from(&w.request),
                Ok(vec![Item {
                    name: "events".into(),
                    body: Some(STANDARD.encode(broker)),
                    ..Default::default()
                }]),
            );
        }
        let east = w.monitors.active[0].route.clone();
        w.view_watch(east.clone());
        assert_eq!(w.history.rows[0].msg.body, b"east");
        w.inspect_next = Some(1);
        w.request.partition = 1;
        w.reset_feed();
        w.view_watch(east);
        assert_eq!(w.history.rows.len(), 1);
        assert!(w.inspect_next.is_none());
        w.view_watch(w.monitors.active[1].route.clone());
        assert_eq!(w.history.rows.len(), 1);
        assert_eq!(w.history.rows[0].msg.body, b"west");
        w.stop_current();
        assert_eq!(w.monitors.active[0].route.broker, "east");
    }
    #[test]
    fn local_removal_does_not_rewind_or_cross_routes_or_erase_a_sent_echo() {
        let mut w = Workspace::default();
        w.request.op = "kafka".into();
        w.request.target = "topic".into();
        let item = |partition| Item {
            name: "topic".into(),
            partition,
            offset: 78,
            body: Some(STANDARD.encode("same")),
            ..Default::default()
        };
        for partition in [0, 1] {
            w.request.partition = partition;
            w.start_current();
            w.show_cached();
            w.receive_watch(Route::from(&w.request), Ok(vec![item(partition as i32)]));
        }
        let incoming = w.history.seq;
        w.append(item(1), true);
        let sent = w.history.seq;
        w.history.remove_local(sent);
        w.monitors.forget(sent);
        assert_eq!(w.monitors.active[1].cache.len(), 1);
        w.history.remove_local(incoming);
        w.monitors.forget(incoming);
        assert_eq!(w.monitors.active[1].bytes, 0);
        assert_eq!(w.monitors.active[1].offset, 79);
        w.receive_watch(Route::from(&w.request), Ok(vec![item(1)]));
        w.view_watch(w.monitors.active[0].route.clone());
        assert_eq!(w.history.rows.len(), 1);
        assert!(w.history.rows[0].seq > sent);
        w.view_watch(w.monitors.active[1].route.clone());
        assert!(w.history.rows.is_empty());
    }
    #[test]
    fn rabbit_watch_never_gets_or_acknowledges_deliveries() {
        let mut w = Workspace::default();
        w.request.op = "rabbitmq".into();
        w.request.target = "one".into();
        w.start_current();
        let r = w.monitors.active[0].request(true);
        assert_eq!(r.op, "list");
        assert!(!r.write());
        assert!(r.payload.is_empty());
        for i in 1..=25 {
            w.remember(&i.to_string());
        }
        assert_eq!(w.recent.len(), 20);
        assert_eq!(w.recent[0], "25");
    }
}

#[test]
fn replacing_queue_rows_keeps_the_manual_follow_preference() {
    let mut w = Workspace::default();
    w.history.position.stopped = true;
    w.replace_history(true);
    assert!(w.history.position.stopped);
    w.reset_feed();
    assert!(w.history.position.stopped);
    w.history.position.stopped = false;
    w.replace_history(true);
    assert!(!w.history.position.detached());
}
