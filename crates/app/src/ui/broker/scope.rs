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
    fn matches(&self, name: &str) -> bool {
        match self {
            Self::All => true,
            Self::Exact(s) => s == name,
            Self::Prefix(prefix) => name.starts_with(prefix),
            Self::Filter(f) => mqtt::accepts(filter_part(f), name),
        }
    }
}
// Topic, preview and payload are immutable for a record's lifetime. Pause,
// topic scope and direction are independent of this case-sensitive search.
#[derive(Default)]
pub(super) struct SearchCache {
    query: String,
    hits: std::collections::HashMap<u64, bool>,
}
impl SearchCache {
    fn matches(&mut self, query: &str, seq: u64, scan: impl FnOnce() -> bool) -> bool {
        if self.query != query {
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
    fn matches_text(&self, r: &Record) -> bool {
        if self.search.is_empty() {
            return true;
        }
        let scan = || {
            r.msg.topic.contains(&self.search)
                || r.preview.text.contains(&self.search)
                || std::str::from_utf8(&r.msg.body).is_ok_and(|s| s.contains(&self.search))
        };
        if r.msg.topic.len() + r.preview.text.len() + r.msg.body.len() < 1024 {
            return scan();
        }
        self.search_cache
            .borrow_mut()
            .matches(&self.search, r.seq, scan)
    }
    fn in_scope(&self, r: &Record) -> bool {
        self.paused.is_none_or(|n| r.seq <= n)
            && self.scope.matches(&r.msg.topic)
            && self.matches_text(r)
    }
    pub(super) fn visible(&self, r: &Record) -> bool {
        self.direction.is_none_or(|out| r.out == out) && self.in_scope(r)
    }
    pub(super) fn counts(&self) -> [usize; 2] {
        let mut n = [0, 0];
        for r in &self.rows {
            if self.in_scope(r) {
                n[usize::from(r.out)] += 1;
            }
        }
        n
    }
    pub(super) fn reconcile(&mut self) {
        if self.selected.is_some() && self.current().is_none_or(|r| !self.visible(r)) {
            if let Some(r) = self.rows.iter().rev().find(|r| self.visible(r)) {
                self.select(r.seq, self.mode);
            } else {
                self.selected = None;
                self.rendered.clear();
            }
            self.reveal_latest = true;
        }
    }
    pub(super) fn clear_visible(&mut self) {
        let mut rows = std::mem::take(&mut self.rows);
        rows.retain(|r| !self.visible(r));
        self.rows = rows;
        self.search_cache.get_mut().hits.clear();
        self.size = self.rows.iter().map(|r| r.msg.size()).sum();
        self.selected = None;
        self.rendered.clear();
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
                cache.matches("温度", seq, || {
                    calls += 1;
                    seq == 1
                }),
                seq == 1
            );
        }
    }
    assert_eq!(calls, 2);
    cache.evict(1);
    assert!(!cache.matches("温度", 1, || false));
    assert!(cache.matches("湿度", 2, || true));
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
    pub(super) fn focus_topic(&mut self, next: Topic) {
        if self.switch_draft(&next) {
            self.history.scope = next;
            self.history.reveal_latest = true;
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
