//! Broker snapshots. Reading a graph never fetches a message or commits an offset.
use super::*;
use crate::queue::Metrics;

impl Metrics {
    fn span(&self) -> Option<i64> {
        let base = self.committed.or(self.start)?;
        let end = self.end?;
        (0..=end).contains(&base).then(|| end - base)
    }
    pub(super) fn idle(&self) -> bool {
        self.ready.is_some_and(|v| v > 0) && self.consumers == Some(0)
    }
}
fn value(n: Option<i64>) -> String {
    n.map_or_else(|| "—".into(), |v| v.to_string())
}
fn bar(ui: &Ui, rect: egui::Rect, fill: f32, fg: egui::Color32, bg: egui::Color32) {
    ui.painter().rect_filled(rect, 2., bg);
    if fill > 0. {
        let mut mark = rect;
        mark.set_width((rect.width() * fill).max(2.));
        ui.painter().rect_filled(mark, 2., fg);
    }
}
impl Workspace {
    pub(super) fn rabbit_snapshot(&self, ui: &mut Ui) {
        let Some(m) = self
            .resources
            .iter()
            .find(|r| r.name == self.request.target)
            .and_then(|r| r.metrics.as_ref())
        else {
            return;
        };
        let pal = theme::colors(ui);
        egui::Frame::new()
            .fill(pal.side)
            .corner_radius(6.)
            .inner_margin(9)
            .show(ui, |ui| {
                ui.columns(3, |cols| {
                    for (col, (title, n, color)) in cols.iter_mut().zip([
                        ("待投递", m.ready, pal.indicator),
                        ("待确认", m.unacked, pal.warn),
                        (
                            "消费者",
                            m.consumers,
                            if m.idle() { pal.failure } else { pal.heading },
                        ),
                    ]) {
                        col.horizontal(|ui| {
                            ui.caption(l(title));
                            ui.colored_label(color, RichText::new(value(n)).strong().monospace());
                        });
                    }
                });
                if let (Some(a), Some(b)) = (m.ready, m.unacked) {
                    let total = a as f32 + b as f32;
                    let (rect, _) = ui
                        .allocate_exact_size(vec2(ui.available_width(), 4.), egui::Sense::hover());
                    bar(
                        ui,
                        rect,
                        a as f32 / total.max(1.),
                        pal.indicator,
                        if total > 0. { pal.warn } else { pal.line },
                    );
                }
                if m.idle() {
                    ui.colored_label(pal.failure, l("有待投递消息，当前无消费者"));
                }
            });
    }
    pub(super) fn reset_lag(&mut self) {
        for v in &mut self.partitions {
            if v.metrics.as_ref().is_some_and(|m| m.committed.is_some()) {
                v.metrics = None;
                v.info.clone_from(&v.key);
            }
        }
    }
    fn select_partition(&mut self, index: usize) {
        let v = &self.partitions[index];
        if self.request.partition != v.partition as u32 || self.request.broker != v.key {
            self.request.partition = v.partition as u32;
            self.request.broker.clone_from(&v.key);
            self.history = History::default();
            self.status = "";
        }
    }
    pub(super) fn distribution(&mut self, ui: &mut Ui) {
        let pal = theme::colors(ui);
        let lag = self
            .partitions
            .iter()
            .any(|v| v.metrics.as_ref().is_some_and(|m| m.committed.is_some()));
        let peak = self
            .partitions
            .iter()
            .enumerate()
            .filter_map(|(i, v)| Some((i, v.metrics.as_ref()?.span()?)))
            .max_by_key(|t| t.1);
        let selected = self
            .partitions
            .iter()
            .find(|v| v.partition as u32 == self.request.partition && v.key == self.request.broker);
        let mut focus = None;
        if lag || peak.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = theme::CONTROL;
                ui.caption(l(if lag { "消费积压" } else { "位点跨度" }))
                    .on_hover_text(l("按位点差比较，可能包含已清理的记录"));
                if let Some(v) = selected {
                    ui.monospace(format!(
                        "{}  {}",
                        v.name,
                        v.info.split("  ·").next().unwrap_or_default()
                    ))
                    .on_hover_text(&v.info);
                }
                ui.separator();
                if let Some((i, n)) = peak
                    && n > 0
                    && self
                        .partitions
                        .iter()
                        .filter(|r| r.metrics.as_ref().and_then(Metrics::span).is_some())
                        .nth(1)
                        .is_some()
                    && secondary(
                        ui,
                        &format!("{}  {}  ·  {}", l("定位最大值"), self.partitions[i].name, n),
                    )
                {
                    focus = Some(i);
                }
                if let Some(offset) = selected
                    .and_then(|v| v.metrics.as_ref())
                    .and_then(|m| m.span().and(m.committed.or(m.start)))
                    && secondary(
                        ui,
                        l(if lag {
                            "设为提交位点"
                        } else {
                            "设为最早位点"
                        }),
                    )
                {
                    self.request.offset = offset;
                    self.request.timestamp = 0;
                }
            });
        }
        let width =
            ((ui.available_width() + 6.) / self.partitions.len() as f32 - 6.).clamp(94., 155.);
        let mut clicked = focus;
        egui::ScrollArea::horizontal()
            .id_salt("partitions")
            .show_viewport(ui, |ui, viewport| {
                let pitch = width + 6.;
                let height = if lag || peak.is_some() { 44. } else { 30. };
                // Keep the floating scrollbar below both the lag bars and the click targets.
                let span = pitch * self.partitions.len() as f32 - 6.;
                let track = if span > viewport.width() + 0.5 {
                    ui.spacing().scroll.bar_width + 2.
                } else {
                    0.
                };
                let (area, _) =
                    ui.allocate_exact_size(vec2(span, height + track), egui::Sense::hover());
                let bounds = |i: usize| {
                    egui::Rect::from_min_size(
                        area.min + vec2(i as f32 * pitch, 0.),
                        vec2(width, height),
                    )
                };
                if let Some(i) = focus {
                    ui.scroll_to_rect(bounds(i), Some(egui::Align::Center));
                }
                for i in (viewport.left() / pitch) as usize
                    ..((viewport.right() / pitch).ceil() as usize).min(self.partitions.len())
                {
                    let v = &self.partitions[i];
                    let rect = bounds(i);
                    let hit = ui.interact(rect, ui.id().with(i), egui::Sense::click());
                    let active = v.partition as u32 == self.request.partition
                        && self.request.broker == v.key;
                    let n = v.metrics.as_ref().and_then(Metrics::span);
                    let color = if lag && n.is_some_and(|v| v > 0) {
                        pal.warn
                    } else {
                        pal.indicator
                    };
                    theme::tile(ui, rect, &hit, active);
                    let inner = rect.shrink2(vec2(8., 6.));
                    let painter = ui.painter().with_clip_rect(inner);
                    let left = painter.text(
                        inner.left_top() + vec2(0., 9.),
                        egui::Align2::LEFT_CENTER,
                        &v.name,
                        egui::FontId::monospace(13.),
                        if active { pal.indicator } else { pal.heading },
                    );
                    if lag || peak.is_some() {
                        let mut right = inner;
                        right.set_left(left.right() + 4.);
                        painter.with_clip_rect(right).text(
                            inner.right_top() + vec2(0., 9.),
                            egui::Align2::RIGHT_CENTER,
                            value(n),
                            egui::FontId::monospace(12.),
                            pal.heading,
                        );
                        let mut line = inner;
                        line.set_top(inner.bottom() - 4.);
                        bar(
                            ui,
                            line,
                            n.unwrap_or_default() as f32 / peak.map_or(1, |v| v.1.max(1)) as f32,
                            color,
                            pal.line,
                        );
                    } else {
                        let mut right = inner;
                        right.set_left(left.right() + 4.);
                        painter.with_clip_rect(right).text(
                            inner.right_top() + vec2(0., 9.),
                            egui::Align2::RIGHT_CENTER,
                            &v.key,
                            egui::FontId::proportional(12.),
                            pal.muted,
                        );
                    }
                    if hit
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(format!("{}  {}  {}", v.key, v.name, v.info))
                        .clicked()
                    {
                        clicked = Some(i);
                    }
                }
            });
        if let Some(i) = clicked {
            self.select_partition(i);
        }
    }
}

#[test]
fn observed_offset_invalidates_only_contradicted_snapshot() {
    let partition = |partition| Item {
        partition,
        metrics: Some(Metrics {
            start: Some(2),
            end: Some(7),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut state = Workspace {
        request: Request {
            op: "kafka".into(),
            target: "lab".into(),
            ..Default::default()
        },
        partitions: vec![partition(0), partition(1)],
        ..Default::default()
    };
    let item = |name: &str, offset| Item {
        name: name.into(),
        offset,
        ..Default::default()
    };
    state.append(item("other", 7), false);
    state.append(item("lab", 6), false);
    assert!(state.partitions[0].metrics.is_some());
    state.append(item("lab", 7), true);
    assert!(state.partitions[0].metrics.is_none());
    assert!(state.partitions[1].metrics.is_some());
}

#[test]
fn invalid_offsets_and_unknown_counts_are_not_zero() {
    let mut m = Metrics {
        end: Some(30),
        committed: Some(-1),
        ready: Some(2),
        ..Default::default()
    };
    assert_eq!(m.span(), None);
    assert!(!m.idle());
    m.committed = Some(11);
    m.consumers = Some(0);
    assert_eq!(m.span(), Some(19));
    assert!(m.idle());
    m.committed = Some(35);
    assert_eq!(m.span(), None);
}
#[tokio::test]
#[ignore = "Reads only from the loopback queue lab"]
async fn queue_metrics_lab() -> Result<(), Box<dyn std::error::Error>> {
    for (driver, port) in [("kafka", 19092), ("rocketmq", 19876), ("rabbitmq", 15673)] {
        let mut p = Profile::new(driver);
        p.host = "127.0.0.1".into();
        p.port = port;
        p.name = "lab".into();
        p.tls = false;
        p.protect = true;
        let mut req = Request {
            op: "detail".into(),
            target: "fdshell-demo".into(),
            limit: 10,
            ..Default::default()
        };
        let mut secret = "";
        if driver == "rabbitmq" {
            p.user = "guest".into();
            p.management = "15674".into();
            req.op = "list".into();
            secret = "guest";
        }
        let rows = queue::run(&p, secret, &req).await?;
        eprintln!("{driver} {} rows", rows.len());
        assert!(!rows.is_empty());
        if driver == "kafka" {
            req.op = "lag".into();
            req.key = "fdshell-lab-monitor".into();
            let offsets = queue::run(&p, secret, &req).await?;
            assert_eq!(offsets.len(), rows.len());
            assert!(offsets.iter().all(|r| {
                r.metrics
                    .as_ref()
                    .is_some_and(|m| m.committed.is_some() && m.end.is_some())
            }));
            eprintln!("kafka lag {} partitions", offsets.len());
        }
        match driver {
            "rabbitmq" => {
                let m = rows
                    .iter()
                    .find(|v| v.name == req.target)
                    .and_then(|v| v.metrics.as_ref())
                    .ok_or("no queue")?;
                eprintln!(
                    "ready {:?} unacked {:?} consumers {:?}",
                    m.ready, m.unacked, m.consumers
                );
                assert!(m.ready.is_some() && m.unacked.is_some() && m.consumers.is_some());
            }
            "kafka" => assert!(
                rows.iter()
                    .all(|r| r.metrics.as_ref().and_then(Metrics::span).is_some())
            ),
            _ => assert!(rows.iter().all(|r| !r.key.is_empty())),
        }
    }
    Ok(())
}
