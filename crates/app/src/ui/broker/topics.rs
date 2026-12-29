//! A broker does not expose a list of topics. Index only the bounded local history.
use super::*;
use egui::{Stroke, pos2};

#[derive(Default)]
pub(super) struct Trend {
    pub(super) field: Option<String>,
    ids: Vec<u64>,
    pub(super) values: Vec<f64>,
}

fn numeric(value: &serde_json::Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite() && v.abs() < 1e100)
}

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
    assert_eq!(history.trend.values.len(), 100);
    assert_eq!(history.trend.values.first(), Some(&11.));
    assert_eq!(history.trend.values.last(), Some(&110.));
    history.paused = Some(10);
    draw(&mut history);
    assert_eq!(history.trend.values.len(), 10);
    history.clear_visible();
    history.paused = None;
    history.select(111, 5);
    draw(&mut history);
    assert_eq!(history.trend.values, [202.]);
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
    pub(super) fn compare(&self, row: &Record) -> String {
        let Some(previous) = self.rows.iter().rev().find(|r| {
            r.seq < row.seq && r.msg.topic == row.msg.topic && r.out == row.out && self.visible(r)
        }) else {
            return l("没有上一条消息").into();
        };
        let text = |r: &Record| match std::str::from_utf8(&r.msg.body) {
            Ok(s) => value_format::json(s, false).unwrap_or_else(|| s.to_owned()),
            Err(_) => STANDARD.encode(&r.msg.body),
        };
        let a = text(previous);
        let b = text(row);
        let mut lines = String::new();
        let mut left = a.lines();
        let mut right = b.lines();
        loop {
            match (left.next(), right.next()) {
                (None, None) => break,
                (Some(x), Some(y)) if x == y => {
                    lines.push_str("  ");
                    lines.push_str(x);
                    lines.push('\n');
                }
                (x, y) => {
                    for (tag, line) in [("− ", x), ("+ ", y)] {
                        if let Some(s) = line {
                            lines.push_str(tag);
                            lines.push_str(s);
                            lines.push('\n');
                        }
                    }
                }
            }
        }
        lines
    }
    pub(super) fn chart(&mut self, ui: &mut Ui, height: f32) {
        let Some(r) = self.current() else { return };
        let parse = |m: &Message| {
            if m.body.len() <= 16384 {
                serde_json::from_slice::<serde_json::Value>(&m.body).ok()
            } else {
                None
            }
        };
        let value = parse(&r.msg);
        let fields: Vec<_> = value
            .as_ref()
            .and_then(|v| v.as_object())
            .into_iter()
            .flatten()
            .filter(|(_, v)| numeric(v).is_some())
            .map(|(k, _)| k.as_str())
            .collect();
        let mut key = self
            .trend
            .field
            .as_deref()
            .filter(|k| fields.contains(k))
            .or_else(|| fields.first().copied());
        let title = |s: &str| {
            let mut s = s.escape_debug().take(33).collect::<String>();
            if s.chars().count() > 32 {
                s.pop();
                s.push('…');
            }
            if s.trim().is_empty() {
                s = "\"\"".into();
            }
            s
        };
        let mut height = height;
        if fields.len() > 1 {
            let menu = theme::combo("trend-field")
                .width(ui.available_width().min(260.))
                .selected_text(title(key.unwrap_or_default()))
                .show_ui(ui, |ui| {
                    for (i, field) in fields.iter().enumerate() {
                        ui.push_id(i, |ui| {
                            crate::ui::theme::choice(ui, &mut key, Some(*field), title(field))
                                .on_hover_text(*field);
                        });
                    }
                });
            height -= menu.response.rect.height() + ui.spacing().item_spacing.y;
        }
        // A record is immutable. Reuse the parsed samples while the selected
        // field and the exact visible sequence (including pauses) are unchanged.
        let rows = self
            .rows
            .iter()
            .rev()
            .filter(|s| s.out == r.out && s.msg.topic == r.msg.topic && self.visible(s))
            .take(100)
            .collect::<Vec<_>>();
        if self.trend.field.as_deref() != key
            || !self
                .trend
                .ids
                .iter()
                .copied()
                .eq(rows.iter().map(|s| s.seq))
        {
            self.trend = Trend {
                field: key.map(str::to_owned),
                ids: rows.iter().map(|s| s.seq).collect(),
                values: rows
                    .iter()
                    .rev()
                    .filter_map(|s| {
                        let v = parse(&s.msg)?;
                        numeric(if let Some(k) = key { v.get(k)? } else { &v })
                    })
                    .collect(),
            };
        }
        let samples = &self.trend.values;
        if samples.len() < 2 {
            ui.weak(l("需要数值样本"));
            return;
        }
        let lo = samples.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = samples.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let (rect, hit) = ui.allocate_exact_size(
            vec2(ui.available_width(), height.max(54.)),
            egui::Sense::hover(),
        );
        let mut area = rect.shrink2(vec2(8., 8.));
        let origin = area.left_top();
        area.min.y += 21.;
        let p = ui.painter_at(rect);
        let gap = area.width() / (samples.len() - 1) as f32;
        let values = samples
            .iter()
            .enumerate()
            .map(|(i, v)| {
                pos2(
                    area.left() + gap * i as f32,
                    area.bottom() - area.height() * ((v - lo) / (hi - lo).max(f64::EPSILON)) as f32,
                )
            })
            .collect::<Vec<_>>();
        let color = theme::colors(ui).blue;
        p.add(egui::Shape::line(
            values.clone(),
            Stroke::new(1.8_f32, color),
        ));
        let i = hit.hover_pos().map_or(samples.len() - 1, |pos| {
            (((pos.x - area.left()) / gap).round() as usize).min(samples.len() - 1)
        });
        p.circle_filled(values[i], 3.5, color);
        let label = format!(
            "{}  {}  ·  {}/{}",
            if fields.len() == 1 {
                title(fields[0])
            } else {
                String::new()
            },
            samples[i],
            i + 1,
            samples.len()
        );
        p.text(
            origin,
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::monospace(13.),
            ui.visuals().text_color(),
        );
    }
}
