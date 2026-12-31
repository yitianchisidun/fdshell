//! Subscription filters can select many records. Only concrete names seed a draft.
use super::*;
#[derive(Clone, Hash, Default, PartialEq, Eq, Ord, PartialOrd)]
pub(super) enum Topic {
    #[default]
    All,
    Exact(String),
    Prefix(String),
    Filter(String),
}
fn filter_part(s: &str) -> &str {
    s.strip_prefix("$share/")
        .and_then(|rest| rest.split_once('/'))
        .map_or(s, |(_, f)| f)
}
impl Topic {
    pub(super) fn subscription(s: &str) -> Self {
        if s.starts_with("$share/") || s.contains(['+', '#']) {
            Self::Filter(s.into())
        } else {
            Self::Exact(s.into())
        }
    }
    pub(super) fn label(&self) -> &str {
        match self {
            Self::All => "",
            Self::Exact(s) | Self::Prefix(s) | Self::Filter(s) => s,
        }
    }
    pub(super) fn target(&self) -> &str {
        match self {
            Self::Exact(name) => name,
            Self::Filter(s) if !s.contains(['+', '#']) => filter_part(s),
            _ => "",
        }
    }
    pub(super) fn matches(&self, name: &str) -> bool {
        match self {
            Self::All => true,
            Self::Exact(s) => s == name,
            Self::Prefix(prefix) => name.starts_with(prefix),
            Self::Filter(f) => mqtt::accepts(filter_part(f), name),
        }
    }
}
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchField {
    #[default]
    Message,
    Key,
    HeaderName,
    HeaderValue,
}
impl SearchField {
    pub(super) fn picker(&mut self, ui: &mut Ui) {
        let items = [
            (Self::Message, l("主题与正文")),
            (Self::Key, "Key"),
            (Self::HeaderName, l("消息头名称")),
            (Self::HeaderValue, l("消息头值")),
        ];
        theme::combo("record-search-field")
            .width(114.)
            .truncate()
            .selected_text(items.iter().find(|(k, _)| k == self).map_or("", |i| i.1))
            .show_ui(ui, |ui| {
                for (key, label) in items {
                    theme::choice(ui, self, key, label);
                }
            });
    }

    fn matches(self, r: &Record, query: &str) -> bool {
        // Explicit scopes keep sensitive header values out of ordinary
        // searches. Decode at most once per query and record. Preserve
        // duplicate names and match binary fields by their Base64 display.
        if self == Self::Message {
            return r.msg.topic.contains(query)
                || r.preview.text.contains(query)
                || std::str::from_utf8(&r.msg.body).is_ok_and(|s| s.contains(query));
        }
        let Some(packet) = r.packet.as_deref() else {
            return false;
        };
        let has = |raw: &str| {
            let Ok(decoded) = STANDARD.decode(raw) else {
                return false;
            };
            if let Ok(text) = std::str::from_utf8(&decoded)
                && !text.chars().any(char::is_control)
            {
                text.contains(query)
            } else {
                raw.contains(query)
            }
        };
        match self {
            Self::Key => packet.fields.key.as_deref().is_some_and(has),
            Self::HeaderName => packet.fields.headers.iter().any(|h| has(&h.name)),
            Self::HeaderValue => packet
                .fields
                .headers
                .iter()
                .any(|h| h.value.as_deref().is_some_and(has)),
            Self::Message => false,
        }
    }
}

// Topic, preview and payload are immutable for a record's lifetime. Pause,
// topic scope and direction are independent of this case-sensitive search.
#[derive(Default)]
pub(super) struct SearchCache {
    field: SearchField,
    query: String,
    hits: std::collections::HashMap<u64, bool>,
}
impl SearchCache {
    fn matches(
        &mut self,
        field: SearchField,
        query: &str,
        seq: u64,
        scan: impl FnOnce() -> bool,
    ) -> bool {
        if self.query != query || self.field != field {
            self.field = field;
            self.query.clear();
            self.query.push_str(query);
            self.hits.clear();
        }
        *self.hits.entry(seq).or_insert_with(scan)
    }
    pub(super) fn evict(&mut self, seq: u64) {
        self.hits.remove(&seq);
    }
}
impl History {
    pub(super) fn matches_text(&self, r: &Record) -> bool {
        if self.search.is_empty() {
            return true;
        }
        let scan = || self.search_field.matches(r, &self.search);
        if self.search_field == SearchField::Message
            && r.msg.topic.len() + r.preview.text.len() + r.msg.body.len() < 1024
        {
            return scan();
        }
        self.search_cache
            .borrow_mut()
            .matches(self.search_field, &self.search, r.seq, scan)
    }
    pub(super) fn in_scope(&self, r: &Record) -> bool {
        r.on_screen(self.paused) && self.scope.matches(&r.msg.topic) && self.matches_text(r)
    }
    pub(super) fn visible(&self, r: &Record) -> bool {
        self.direction.is_none_or(|out| r.out == out) && self.in_scope(r)
    }
    pub(super) fn counts(&self) -> [usize; 2] {
        if self.layout.matches(self) {
            return self.layout.counts;
        }
        let mut n = [0, 0];
        for r in &self.rows {
            if self.in_scope(r) {
                n[usize::from(r.out)] += 1;
            }
        }
        n
    }
    // A temporary view of one emitter must never redirect a pending publish
    // or replace the wildcard subscription that was being investigated.
    pub(super) fn isolate_topic(&mut self, topic: String) {
        let previous = std::mem::replace(&mut self.scope, Topic::Exact(topic));
        self.before_isolation.get_or_insert(previous);
        self.reconcile();
    }
    pub(super) fn reconcile(&mut self) {
        self.refresh_comparison();
        if self.selected.is_some() && self.current().is_none_or(|r| !self.visible(r)) {
            if let Some(r) = self.rows.iter().rev().find(|r| self.visible(r)) {
                self.select(r.seq, self.mode);
            } else {
                self.deselect();
            }
            self.reveal_latest = !self.position.stopped;
        }
    }
    pub(super) fn clear_visible(&mut self) {
        let mut rows = std::mem::take(&mut self.rows);
        rows.retain(|r| !self.visible(r));
        self.revision += 1;
        self.rows = rows;
        self.search_cache.get_mut().hits.clear();
        self.size = self.rows.iter().map(Record::size).sum();
        self.deselect();
        if let Some(id) = self.analysis.inspect
            && self.record(id).is_none()
        {
            self.removed(id);
        }
    }
}

#[test]
fn mqtt_overflow_marker_is_checked_before_decoding_or_scheduling() {
    let mut draft = Composer {
        topic: "lab".into(),
        format: 3,
        body: "00".repeat(mqtt::MAX),
        ..Default::default()
    };
    draft.body.push(' ');
    assert!(draft.message().is_none());
    draft.body = "a".repeat(mqtt::MAX + 1);
    draft.format = 0;
    assert!(draft.message().is_none());
    draft.body.pop();
    assert!(draft.message().is_some());
}

#[test]
fn search_reuses_hits_and_misses_until_the_query_or_record_changes() {
    let mut cache = SearchCache::default();
    let mut calls = 0;
    for _ in 0..100 {
        for seq in 1..=2 {
            assert_eq!(
                cache.matches(SearchField::Message, "温度", seq, || {
                    calls += 1;
                    seq == 1
                }),
                seq == 1
            );
        }
    }
    assert_eq!(calls, 2);
    cache.evict(1);
    assert!(!cache.matches(SearchField::Message, "温度", 1, || false));
    assert!(cache.matches(SearchField::Message, "湿度", 2, || true));
}

#[test]
fn cached_message_search_respects_pause_direction_and_partial_clear() {
    let mut h = History::default();
    for out in [false, true] {
        h.push(
            Message {
                topic: "lab".into(),
                body: "温度".repeat(512).into_bytes(),
                ..Default::default()
            },
            out,
        );
    }
    h.search = "温度".into();
    assert_eq!(h.counts(), [1, 1]);
    assert_eq!(h.search_cache.borrow().hits.len(), 2);
    h.paused = Some(1);
    assert_eq!(h.counts(), [1, 0]);
    h.paused = None;
    h.direction = Some(true);
    h.clear_visible();
    assert!(h.search_cache.borrow().hits.is_empty());
    assert_eq!(h.counts(), [1, 0]);
    h.search = "湿度".into();
    assert_eq!(h.counts(), [0, 0]);
}
impl Composer {
    pub(super) fn edited(&self, scope: &Topic, interval: u32) -> bool {
        self.topic != scope.target()
            || (self.body != HELLO || self.format != 1)
                && (!self.body.is_empty() || self.format != 0)
            || self.qos != 0
            || self.retain
            || self.extras(interval)
    }
    pub(super) fn blocked(&self, ready: bool, busy: bool, options: bool) -> Option<&'static str> {
        if !ready {
            Some("请先连接")
        } else if busy {
            Some("等待服务器确认")
        } else if options {
            Some("请先关闭发布选项")
        } else if self.topic.trim().is_empty() {
            Some("请填写发布主题")
        } else if !mqtt::topic(&self.topic, false) {
            Some("发布主题不能含通配符")
        } else if self.body.trim().is_empty() {
            Some("请填写消息内容")
        } else {
            None
        }
    }
}
impl Workspace {
    pub(super) fn clear_topic_filter(&mut self) {
        if let Some(previous) = self.history.before_isolation.take() {
            self.history.scope = previous;
            self.history.reconcile();
        } else {
            self.focus_topic(Topic::All);
        }
    }
    pub(super) fn focus_topic(&mut self, next: Topic) {
        if self.switch_draft(&next) {
            self.history.before_isolation = None;
            self.history.scope = next;
            self.history.reveal_latest = !self.history.position.stopped;
            self.history.reconcile();
        }
    }
    // Inspecting a concrete message under a wildcard must not narrow the stream
    // or replace an in-progress manual publish.
    pub(super) fn follow_record(&mut self) {
        if self.history.scope.target().is_empty()
            && !self.draft.edited(&self.draft_scope, self.interval)
            && let Some(r) = self.history.current()
        {
            self.switch_draft(&Topic::Exact(r.msg.topic.clone()));
        }
    }
    fn switch_draft(&mut self, next: &Topic) -> bool {
        if &self.draft_scope == next {
            return true;
        }
        let edited = self.draft.edited(&self.draft_scope, self.interval);
        if edited && self.drafts.len() >= 128 && !self.drafts.contains_key(next) {
            self.error = "请先清理主题草稿";
            return false;
        }
        let (draft, interval) = self.drafts.remove(next).unwrap_or_else(|| {
            (
                Composer {
                    topic: next.target().into(),
                    ..Composer::new_publish()
                },
                0,
            )
        });
        let previous = std::mem::replace(&mut self.draft_scope, next.clone());
        let old = std::mem::replace(&mut self.draft, draft);
        let old_interval = std::mem::replace(&mut self.interval, interval);
        if edited {
            self.drafts.insert(previous, (old, old_interval));
        }
        self.options_open = false;
        self.confirm = None;
        true
    }
}

#[test]
fn kafka_search_is_scoped_and_preserves_packet_accounting() {
    let mut h = History::default();
    for n in 0..2 {
        h.push_with_packet(
            Message {
                topic: "lab".into(),
                body: b"notice".to_vec(),
                ..Default::default()
            },
            false,
            Some(Box::new(Packet {
                target: "lab".into(),
                partition: 0,
                offset: n,
                null_body: false,
                fields: crate::queue::KafkaFields {
                    key: Some(STANDARD.encode([255, n as u8])),
                    headers: [
                        None,
                        Some("first"),
                        Some(if n == 0 { "secret" } else { "different" }),
                    ]
                    .map(|v| crate::queue::KafkaHeader {
                        name: STANDARD.encode("trace-id"),
                        value: v.map(|s| STANDARD.encode(s)),
                    })
                    .to_vec(),
                },
            })),
        );
    }
    for (field, term, count) in [
        (SearchField::Message, "secret", 0),
        (SearchField::HeaderName, "trace-id", 2),
        (SearchField::HeaderValue, "trace-id", 0),
        (SearchField::HeaderValue, "first", 2),
        (SearchField::Key, "/wA=", 1),
        (SearchField::Message, "/wA=", 0),
        (SearchField::HeaderValue, "secret", 1),
    ] {
        h.search = term.into();
        h.search_field = field;
        assert_eq!(h.counts(), [count, 0]);
    }
    let size = h.rows[1].size();
    h.clear_visible();
    assert_eq!((h.rows.len(), h.size), (1, size));
    assert!(h.search_cache.borrow().hits.is_empty());
}
