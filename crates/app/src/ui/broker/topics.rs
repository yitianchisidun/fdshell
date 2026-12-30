//! A broker does not expose a list of topics. Index only the bounded local history.
use super::*;

#[test]
fn trend_cache_tracks_pause_clear_and_message_direction() {
    let ctx = crate::ui::ops_lab::scene();
    let mut history = History::default();
    let reading = |n: u64| Message {
        topic: "lab/meter".into(),
        body: format!(r#"{{"value":{n}}}"#).into_bytes(),
        ..Default::default()
    };
    for i in 1..=110 {
        history.push(reading(i), false);
    }
    history.push(reading(202), true);
    history.select(7, 5);
    let draw = |h: &mut History| {
        crate::ui::ops_lab::frame(&ctx, vec![], |ui| h.chart(ui, 180.));
    };
    draw(&mut history);
    assert_eq!(history.trend.values().len(), 100);
    assert_eq!(history.trend.values().first(), Some(&11.));
    assert_eq!(history.trend.values().last(), Some(&110.));
    history.paused = Some(10);
    draw(&mut history);
    assert_eq!(history.trend.values().len(), 10);
    history.clear_visible();
    history.paused = None;
    history.select(111, 5);
    draw(&mut history);
    assert_eq!(history.trend.values(), [202.]);
}

// A frozen feed may interleave hidden deliveries with live sends. The
// revision tracks visible appends, selective clears and index-changing evictions.
// Retain only the first row index and count per topic, never payloads or names.
#[derive(Default)]
pub(super) struct TopicCounts {
    stamp: Option<(u64, Option<u64>)>,
    entries: Vec<(usize, usize)>,
}

impl TopicCounts {
    fn update(&mut self, rows: &VecDeque<Record>, revision: u64, paused: Option<u64>) {
        let stamp = Some((revision, paused));
        if self.stamp == stamp {
            return;
        }
        let mut counts = BTreeMap::new();
        for (i, r) in rows.iter().enumerate() {
            if !r.on_screen(paused) {
                continue;
            }
            counts.entry(r.msg.topic.as_str()).or_insert((i, 0)).1 += 1;
        }
        self.entries.clear();
        self.entries.extend(counts.into_values());
        self.stamp = stamp;
    }
}

#[test]
fn topic_counts_track_pause_clear_and_rolling_history() {
    let mut h = History::default();
    let msg = |name: &str| Message {
        topic: name.into(),
        ..Default::default()
    };
    let check = |h: &mut History, expected: &[(usize, usize)]| {
        h.topic_counts.update(&h.rows, h.revision, h.paused);
        assert_eq!(h.topic_counts.entries, expected);
    };
    h.push(msg("b"), true);
    h.push(msg("a"), false);
    h.push(msg("a"), false);
    check(&mut h, &[(1, 2), (0, 1)]);
    h.paused = Some(2);
    check(&mut h, &[(1, 1), (0, 1)]);
    // An echo may arrive before the publish acknowledgement.
    h.push(msg("c"), true);
    h.published("服务器已确认");
    check(&mut h, &[(1, 1), (0, 1), (3, 1)]);
    h.direction = Some(true);
    h.clear_visible();
    check(&mut h, &[(0, 1)]);
    h.paused = None;
    check(&mut h, &[(0, 2)]);
    for _ in 2..5000 {
        h.push(msg("b"), true);
    }
    check(&mut h, &[(0, 2), (2, 4998)]);
    h.push(msg("b"), true);
    check(&mut h, &[(0, 1), (1, 4999)]);
    check(&mut h, &[(0, 1), (1, 4999)]);
}

impl History {
    pub(super) fn topic_tree(&mut self, ui: &mut Ui) -> Option<Topic> {
        self.topic_counts
            .update(&self.rows, self.revision, self.paused);
        // Flat visual rows prevent recursion on very deep, untrusted topics.
        let mut entries = Vec::new();
        let mut last = "";
        for &(index, n) in &self.topic_counts.entries {
            let name = self.rows[index].msg.topic.as_str();
            let mut start = 0;
            let mut depth = 0;
            let mut hidden = false;
            for (i, _) in name.match_indices('/').take(8) {
                let branch = &name[..=i];
                if !last.starts_with(branch) {
                    entries.push((branch, &name[start..i], depth, None));
                }
                if self.folded.contains(branch) {
                    hidden = true;
                    break;
                }
                start = i + 1;
                depth += 1;
            }
            if !hidden {
                entries.push((name, &name[start..], depth, Some(n)));
            }
            last = name;
        }
        let mut chosen = None;
        theme::edge_scroll(ui, f32::from(panes::SIDE_PAD), |ui, width| {
            egui::ScrollArea::vertical()
                .id_salt("topics")
                .auto_shrink([false, true])
                .show_rows(ui, 28., entries.len(), |ui, range| {
                    ui.set_width(width);
                    for i in range {
                        let (key, label, depth, n) = entries[i];
                        ui.horizontal(|ui| {
                            ui.add_space(depth as f32 * 11.);
                            if n.is_none() {
                                let closed = self.folded.contains(key);
                                if icon_button(
                                    ui,
                                    if closed { "next-page" } else { "chevron-down" },
                                    l(if closed { "展开" } else { "折叠" }),
                                    vec2(18., 26.),
                                )
                                .clicked()
                                    && !self.folded.remove(key)
                                {
                                    if self.folded.len() >= 512 {
                                        self.folded.pop_first();
                                    }
                                    self.folded.insert(key.into());
                                }
                            }
                            let suffix = n.map(|count| count.to_string()).unwrap_or_default();
                            let hit = styled_row(
                                ui,
                                if n.is_none() { "folder" } else { "hash" },
                                if label.is_empty() { "/" } else { label },
                                self.scope.label() == key
                                    && matches!(self.scope, Topic::Prefix(_)) == n.is_none(),
                                28.,
                                RowStyle::Label,
                                &suffix,
                            )
                            .on_hover_text(key);
                            if hit.clicked() {
                                chosen = Some(if n.is_none() {
                                    Topic::Prefix(key.into())
                                } else {
                                    Topic::Exact(key.into())
                                });
                            }
                        });
                    }
                })
        });
        chosen
    }
    pub(super) fn baseline(&self, row: &Record, pin: Option<u64>) -> Option<&Record> {
        if let Some(id) = pin {
            return self.record(id);
        }
        self.rows.iter().rev().find(|r| {
            r.seq < row.seq && r.source() == row.source() && r.out == row.out && self.visible(r)
        })
    }
    pub(super) fn update_diff(&mut self) {
        if let Some(row) = self.current() {
            (self.rendered, self.diff) = self.comparison(row, &self.analysis);
        }
    }
    #[cfg(test)]
    pub(super) fn compare(&self, row: &Record) -> String {
        self.comparison(row, &self.analysis).0
    }
    pub(super) fn comparison(
        &self,
        row: &Record,
        a: &inspect::Analysis,
    ) -> (String, Option<Box<comparison::Table>>) {
        let Some(previous) = self.baseline(row, a.active_pin()) else {
            return (l("没有上一条消息").into(), None);
        };
        let mut lines = format!("#{} → #{}\n", previous.seq, row.seq);
        match fields::compare(&previous.msg.body, &row.msg.body, &a.ignore) {
            Ok((s, mut table)) => {
                lines.push_str(&s);
                table.ids = [previous.seq, row.seq];
                return (lines, Some(table));
            }
            Err(e) => {
                lines.push_str(l(e));
                lines.push('\n');
            }
        }
        // Compare both sides in the same encoding. Preserve trailing line endings.
        let (a, b) = match (
            std::str::from_utf8(&previous.msg.body),
            std::str::from_utf8(&row.msg.body),
        ) {
            (Ok(x), Ok(y)) if !x.contains('\0') && !y.contains('\0') => {
                (x.to_owned(), y.to_owned())
            }
            _ => {
                lines.push_str("Base64\n");
                (
                    STANDARD.encode(&previous.msg.body),
                    STANDARD.encode(&row.msg.body),
                )
            }
        };
        let mut left = a.split_inclusive('\n');
        let mut right = b.split_inclusive('\n');
        loop {
            let pair = (left.next(), right.next());
            if pair == (None, None) {
                break;
            }
            if pair.0 == pair.1 {
                continue;
            }
            for (tag, line) in [("− ", pair.0), ("+ ", pair.1)] {
                if let Some(s) = line {
                    lines.push_str(tag);
                    lines.push_str(s);
                    if !s.ends_with('\n') {
                        lines.push_str(" ⏎∅\n");
                    }
                }
            }
        }
        if a == b {
            lines.push_str(l("没有字段变化"));
        }
        (lines, None)
    }
}

#[test]
fn nested_trend_ignores_duplicate_keys_and_preserves_sequence() {
    let ctx = crate::ui::ops_lab::scene();
    let mut h = History::default();
    for data in [
        r#"{"a/b":[{"n":3}]}"#,
        r#"{"a/b":[{"n":7,"n":9}]}"#,
        r#"{"a/b":[{"n":5}]}"#,
    ] {
        h.push(
            Message {
                body: data.as_bytes().to_vec(),
                ..Default::default()
            },
            false,
        );
    }
    h.select(3, 5);
    crate::ui::ops_lab::frame(&ctx, vec![], |ui| h.chart(ui, 180.));
    assert_eq!(
        h.trend.chosen.first().map(String::as_str),
        Some("/a~1b/0/n")
    );
    assert_eq!(h.trend.values(), [3., 5.]);
}
