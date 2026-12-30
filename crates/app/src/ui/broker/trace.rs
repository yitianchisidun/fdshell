//! A bounded local scan. Freeze the candidate IDs once and never request more data.
use super::*;

#[derive(Default)]
pub(super) struct Trace {
    path: String,
    secs: u32,
    source: String,
    choices: Vec<String>,
    scan: Option<Scan>,
}

struct Scan {
    ids: Vec<u64>,
    next: usize,
    hits: Vec<u64>,
    skipped: usize,
    stopped: bool,
    key: Option<Match>,
    term: Option<String>,
}
enum Match {
    Response,
    Json(String),
    Values(BTreeSet<String>),
}

impl Record {
    pub(super) fn source(&self) -> &str {
        if self.queue {
            self.msg
                .properties
                .first()
                .map_or(&self.msg.topic, |(_, v)| v)
        } else {
            &self.msg.topic
        }
    }
    fn elapsed_from(&self, r: &Record) -> i128 {
        match (self.observed, r.observed) {
            (Some(m), Some(start)) if m >= start => m.duration_since(start).as_millis() as i128,
            (Some(m), Some(start)) => -(start.duration_since(m).as_millis() as i128),
            _ => i128::from(self.time) - i128::from(r.time),
        }
    }
    pub(super) fn paired(&self, other: &Record) -> bool {
        let (a, b) = if self.out {
            (self, other)
        } else {
            (other, self)
        };
        a.out
            && !b.out
            && a.observed.is_some() == b.observed.is_some()
            && !a.queue
            && !b.queue
            && !a.msg.response.is_empty()
            && a.msg.response == b.msg.topic
            && !a.msg.correlation.is_empty()
            && a.msg.correlation == b.msg.correlation
    }
    fn keys(&self, field: &str) -> BTreeSet<String> {
        if let Some(p) = &self.packet {
            if field.is_empty() {
                return p
                    .fields
                    .key
                    .iter()
                    .filter(|v| !v.is_empty())
                    .cloned()
                    .collect();
            }
            // The bridge preserves duplicate header names and transports both parts as Base64.
            let encoded = STANDARD.encode(field);
            return p
                .fields
                .headers
                .iter()
                .filter(|h| h.name == encoded)
                .filter_map(|h| h.value.as_ref())
                .filter(|v| !v.is_empty())
                .cloned()
                .collect();
        }
        self.msg
            .properties
            .iter()
            .filter(|(k, v)| {
                !v.is_empty()
                    && if field.is_empty() {
                        self.queue && matches!(k.as_str(), "Key" | "Routing key")
                    } else {
                        k == field
                    }
            })
            .map(|(_, v)| v.clone())
            .collect()
    }
}
impl Match {
    fn new(r: &Record, field: &str) -> Option<Self> {
        if field.starts_with('/') {
            return fields::pointer(&r.msg.body, field).ok()?.map(Self::Json);
        }
        if field.is_empty() && !r.queue {
            return (!r.msg.correlation.is_empty() && (!r.out || !r.msg.response.is_empty()))
                .then_some(Self::Response);
        }
        let keys = r.keys(field);
        (!keys.is_empty()).then_some(Self::Values(keys))
    }
    // Copy only on explicit request. Do not share message contents between
    // host sessions or pass a filter to a remote server automatically.
    fn log_term(&self, r: &Record) -> Option<String> {
        let term = match self {
            Self::Json(raw) if raw.starts_with('"') => serde_json::from_str::<String>(raw).ok()?,
            Self::Json(raw) => raw.clone(),
            Self::Response => std::str::from_utf8(&r.msg.correlation).ok()?.to_owned(),
            Self::Values(keys) if keys.len() == 1 => {
                let k = keys.first()?;
                if r.packet.is_some() {
                    String::from_utf8(STANDARD.decode(k).ok()?).ok()?
                } else {
                    k.clone()
                }
            }
            Self::Values(_) => return None,
        };
        (!term.trim().is_empty() && term.len() <= 512 && !term.contains(char::is_control))
            .then_some(term)
    }
    fn matches(&self, path: &str, r: &Record, m: &Record) -> Result<bool, &'static str> {
        Ok(match self {
            Self::Response => r.paired(m),
            Self::Json(key) => fields::pointer(&m.msg.body, path)?.as_ref() == Some(key),
            Self::Values(keys) => !keys.is_disjoint(&m.keys(path)),
        })
    }
}

impl Scan {
    fn active(&self) -> bool {
        !self.stopped && self.key.is_some() && self.next < self.ids.len()
    }
    fn advance(&mut self, h: &History, r: &Record, path: &str) {
        let Some(key) = &self.key else { return };
        let start = Instant::now();
        while self.active() {
            let id = self.ids[self.next];
            self.next += 1;
            match h.record(id).map(|m| key.matches(path, r, m)) {
                Some(Ok(true)) => self.hits.push(id),
                Some(Ok(false)) => {}
                _ => self.skipped += 1,
            }
            if start.elapsed() >= Duration::from_millis(2) {
                break;
            }
        }
        if let Some(first) = h.rows.front() {
            let lost = self.hits.partition_point(|id| *id < first.seq);
            self.skipped += lost;
            self.hits.drain(..lost);
        }
    }
}
impl Trace {
    pub(super) fn open(h: &History, r: &Record) -> Self {
        let choices = fields::parse(&r.msg.body)
            .unwrap_or_default()
            .into_iter()
            .filter(|(path, v)| !path.is_empty() && fields::scalar(v))
            .map(|(path, _)| path)
            .take(128)
            .collect();
        let mut t = Self {
            choices,
            ..Default::default()
        };
        if Match::new(r, "").is_some() {
            t.start(h, r);
        }
        t
    }
    fn start(&mut self, h: &History, r: &Record) {
        let ids = h
            .rows
            .iter()
            .filter(|m| {
                m.seq != r.seq
                    && m.on_screen(h.paused)
                    && (self.secs == 0 || m.elapsed_from(r).abs() <= i128::from(self.secs) * 1000)
                    && (self.source.is_empty() || m.source() == self.source)
            })
            .map(|m| m.seq)
            .collect();
        let key = Match::new(r, &self.path);
        self.scan = Some(Scan {
            ids,
            next: 0,
            hits: vec![],
            skipped: 0,
            stopped: false,
            term: key.as_ref().and_then(|key| key.log_term(r)),
            key,
        });
    }
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        h: &History,
        r: &Record,
        height: f32,
    ) -> Option<u64> {
        ui.caption(l("仅查本会话已加载的可见时间范围。留空匹配回执或 Key。"));
        let mut changed = false;
        ui.horizontal(|ui| {
            if !self.choices.is_empty() {
                theme::combo("trace-path")
                    .width(70.)
                    .selected_text("JSON")
                    .show_ui(ui, |ui| {
                        for path in &self.choices {
                            if theme::option(ui, self.path == *path, path).clicked() {
                                self.path.clone_from(path);
                                changed = true;
                                ui.close();
                            }
                        }
                    });
            }
            changed |= crate::ui::search_input(
                ui,
                ui.id().with("path"),
                &mut self.path,
                l("字段路径或消息头"),
                "/tid",
                28.,
                512,
            )
            .changed();
        });
        theme::wrapped_controls(ui, |ui| {
            changed |= ui
                .allocate_ui(vec2(186., 28.), |ui| {
                    crate::ui::search_box(ui, &mut self.source, l("主题或队列"), "", 28.)
                })
                .inner
                .changed();
            ui.label("±");
            changed |= ui
                .add(theme::number(
                    egui::DragValue::new(&mut self.secs)
                        .range(0..=86400)
                        .suffix(" s"),
                ))
                .changed();
            if changed {
                self.scan = None;
            }
            if let Some(scan) = self.scan.as_mut().filter(|s| s.active()) {
                if secondary(ui, l("停止")) {
                    scan.stopped = true;
                }
            } else if primary(ui, l("查找")) {
                self.start(h, r);
            }
        });
        let scan = self.scan.as_mut()?;
        if scan.key.is_none() {
            ui.label(l("没有可匹配的值，请选择字段。"));
            return None;
        }
        if let Some(term) = &scan.term {
            ui.horizontal(|ui| {
                if secondary(ui, l("复制关联值")) {
                    ui.ctx().copy_text(term.clone());
                }
                ui.add(egui::Label::new(egui::RichText::new(term).monospace()).truncate())
                    .on_hover_text(l("可粘贴到日志时间线或全文件查找"));
            });
        }
        scan.advance(h, r, &self.path);
        if scan.active() {
            ui.ctx().request_repaint();
        }
        ui.caption(format!(
            "{} {}/{}  ·  {} {}",
            l("已检查"),
            scan.next,
            scan.ids.len(),
            l("匹配记录"),
            scan.hits.len()
        ));
        if scan.stopped || scan.skipped > 0 {
            ui.caption(l("搜索不完整，部分记录未检查。"));
        } else if !scan.active() && scan.hits.is_empty() {
            ui.label(l("未观察到匹配消息"));
        }
        let mut jump = None;
        egui::ScrollArea::vertical().max_height(height).show_rows(
            ui,
            26.,
            scan.hits.len(),
            |ui, range| {
                for &id in &scan.hits[range] {
                    if let Some(m) = h.record(id) {
                        let elapsed = m.elapsed_from(r);
                        let text = format!(
                            "#{id} · {} · {} · {elapsed:+} ms · {}",
                            m.label(),
                            m.stamp(),
                            m.msg.topic
                        );
                        if ui
                            .add(
                                egui::Label::new(text)
                                    .truncate()
                                    .sense(egui::Sense::click()),
                            )
                            .clicked()
                        {
                            jump = Some(id);
                        }
                    }
                }
            },
        );
        jump
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finish(trace: &mut Trace, h: &History, row: usize) -> Result<(), &'static str> {
        let scan = trace.scan.as_mut().ok_or("scan missing")?;
        while scan.active() {
            scan.advance(h, &h.rows[row], &trace.path);
        }
        Ok(())
    }
    #[test]
    fn response_snapshot_preserves_duplicates_and_freeze_even_before_ack()
    -> Result<(), &'static str> {
        let mut h = History::default();
        let start = Instant::now();
        let msg = || Message {
            topic: "reply".into(),
            response: "reply".into(),
            correlation: vec![0, 255],
            properties: vec![("Key".into(), "unsafe".into())],
            ..Default::default()
        };
        for out in [false, false, true, false] {
            h.push(msg(), out);
        }
        for r in &mut h.rows {
            r.time = 123;
            r.observed = Some(if r.out {
                start
            } else {
                start + Duration::from_millis(20)
            });
        }
        h.paused = Some(3);
        h.scope = Topic::Exact("requests".into());
        let mut trace = Trace::open(&h, &h.rows[2]);
        h.push(msg(), false);
        finish(&mut trace, &h, 2)?;
        assert_eq!(trace.scan.as_ref().ok_or("scan")?.hits, [1, 2]);
        assert_eq!(h.rows[0].elapsed_from(&h.rows[2]), 20);
        assert_eq!(h.paused, Some(3));
        assert!(h.selected.is_none());
        h.rows[0].observed = None;
        assert!(!h.rows[0].paired(&h.rows[2]));
        assert!(Match::Response.log_term(&h.rows[2]).is_none());
        assert_eq!(
            Match::Json(r#""e\u0061""#.into())
                .log_term(&h.rows[2])
                .as_deref(),
            Some("ea")
        );
        assert!(
            Match::Json(r#""a\nb""#.into())
                .log_term(&h.rows[2])
                .is_none()
        );
        h.rows[2].msg.correlation.clear();
        assert!(Match::new(&h.rows[2], "").is_none());
        Ok(())
    }

    #[test]
    fn json_lookup_is_exact_scoped_cancellable_and_reports_skips() -> Result<(), &'static str> {
        let mut h = History::default();
        for (name, body, time) in [
            ("request", r#"{"trace":{"id":1}}"#, 5000),
            ("reply", r#"{"trace":{"id":"1"}}"#, 5000),
            ("reply", r#"{"trace":{"id":1}}"#, 4000),
            ("reply", r#"{"trace":{"id":1}}"#, 6001),
            ("reply", r#"{"trace":{"id":1,"id":2}}"#, 5000),
            ("other", r#"{"trace":{"id":1}}"#, 5000),
        ] {
            h.push(
                Message {
                    topic: name.into(),
                    body: body.as_bytes().to_vec(),
                    ..Default::default()
                },
                false,
            );
            let row = h.rows.back_mut().ok_or("row")?;
            row.observed = None;
            row.time = time;
        }
        let mut trace = Trace {
            path: "/trace/id".into(),
            secs: 1,
            source: "reply".into(),
            ..Default::default()
        };
        trace.start(&h, &h.rows[0]);
        let scan = trace.scan.as_mut().ok_or("scan")?;
        scan.stopped = true;
        scan.advance(&h, &h.rows[0], &trace.path);
        assert_eq!(scan.next, 0);
        trace.start(&h, &h.rows[0]);
        finish(&mut trace, &h, 0)?;
        let scan = trace.scan.ok_or("scan")?;
        assert_eq!(scan.hits, [3]);
        assert_eq!((scan.next, scan.skipped), (3, 1));
        Ok(())
    }

    #[test]
    fn kafka_binary_keys_and_duplicate_headers_match_without_decoding_values()
    -> Result<(), &'static str> {
        let mut h = History::default();
        for i in 0..3 {
            let fields = crate::queue::KafkaFields {
                key: Some(STANDARD.encode([255, i % 2])),
                headers: [None, Some(i), Some(20 + i % 2)]
                    .map(|n| crate::queue::KafkaHeader {
                        name: STANDARD.encode("trace-id"),
                        value: n.map(|n| STANDARD.encode([0, 255, n])),
                    })
                    .to_vec(),
            };
            h.push_with_packet(
                Message::default(),
                false,
                Some(Box::new(Packet {
                    target: "events".into(),
                    partition: 0,
                    offset: i.into(),
                    null_body: false,
                    fields,
                })),
            );
        }
        for field in ["", "trace-id"] {
            let mut t = Trace {
                path: field.into(),
                ..Default::default()
            };
            t.start(&h, &h.rows[0]);
            finish(&mut t, &h, 0)?;
            assert_eq!(t.scan.ok_or("scan")?.hits, [3]);
        }
        Ok(())
    }

    #[test]
    fn queue_keys_are_local_and_mqtt_properties_cannot_spoof_a_queue() -> Result<(), &'static str> {
        for field in ["Routing key", "Key"] {
            let mut h = History::default();
            for key in ["a", "ab", "a"] {
                h.push(
                    Message {
                        topic: "decorated".into(),
                        content_type: "fdshell/queue".into(),
                        properties: vec![
                            ("source".into(), "events".into()),
                            (field.into(), key.into()),
                        ],
                        ..Default::default()
                    },
                    false,
                );
                let r = h.rows.back_mut().ok_or("row")?;
                assert_eq!(r.source(), "decorated");
                assert!(Match::new(r, "").is_none());
                r.queue = true;
                assert_eq!(r.source(), "events");
            }
            let mut trace = Trace::open(&h, &h.rows[0]);
            finish(&mut trace, &h, 0)?;
            assert_eq!(trace.scan.ok_or("scan")?.hits, [3]);
        }
        Ok(())
    }
}
