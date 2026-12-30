//! Find in a single displayed payload, independent of record filtering and wire bytes.
use super::*;
use crate::{
    files::find::Hits,
    ui::{controls, shortcuts::Action as Shortcut},
};
use egui::{Key, Modifiers};

#[derive(Default)]
pub(super) struct BodyFind {
    pub(super) record: u64,
    pub(super) hits: Hits,
    query: String,
    at: usize,
    jump: bool,
}
impl BodyFind {
    fn refresh(&mut self, r: &Record, changed: bool) {
        if changed || r.seq != self.record {
            self.record = r.seq;
            self.hits = Hits::literal(&r.preview.text, &self.query);
            self.at = 0;
            self.jump = true;
        }
    }
    fn step(&mut self, back: bool) {
        let n = self.hits.len;
        if n != 0 {
            self.at = if back {
                (self.at + n - 1) % n
            } else {
                (self.at + 1) % n
            };
            self.jump = true;
        }
    }
    pub(super) fn take_jump(&mut self) -> Option<(u64, usize)> {
        if !std::mem::take(&mut self.jump) {
            return None;
        }
        Some((self.record, self.hits.get(self.at)? as usize))
    }
    // A line may start halfway through a match. Soft wrap separators do not
    // consume bytes in the indexed text. Walk each visible line only once.
    pub(super) fn paint(
        &self,
        ui: &Ui,
        brush: &egui::Painter,
        pos: egui::Pos2,
        body: &egui::Galley,
        starts: &[u32],
        first: usize,
    ) {
        let mut raw = 0;
        for (n, (row, line)) in body.rows.iter().zip(body.text().split('\n')).enumerate() {
            let start = starts.get(first + n).map_or(raw, |&v| v as usize);
            let end = start + line.len();
            raw = end + 1;
            let mut byte = 0;
            let mut col = 0;
            let begin = start.saturating_sub(self.query.len().saturating_sub(1));
            for i in self.hits.lower(begin as u64)..self.hits.len {
                let Some(hit) = self.hits.get(i).map(|v| v as usize) else {
                    break;
                };
                if hit >= end {
                    break;
                }
                let a = hit.saturating_sub(start);
                let b = (hit + self.query.len()).min(end) - start;
                let (Some(gap), Some(span)) = (line.get(byte..a), line.get(a..b)) else {
                    continue;
                };
                col += gap.chars().count();
                let left = row.x_offset(col);
                col += span.chars().count();
                byte = b;
                let rect = egui::Rect::from_min_size(
                    pos + row.pos.to_vec2() + vec2(left, 0.),
                    vec2(row.x_offset(col) - left, row.height()),
                );
                brush.rect_filled(rect, 2., crate::ui::file_find::ink(ui, i == self.at));
            }
        }
    }
}
impl History {
    pub(super) fn find_button(&mut self, ui: &mut Ui) {
        if self.current().is_some_and(|r| !r.msg.body.is_empty())
            && icon_button(
                ui,
                "search",
                &Shortcut::Find.hint(ui.ctx(), l("查找消息正文")),
                crate::ui::TOOL_BUTTON,
            )
            .clicked()
        {
            self.find = Some(Box::default());
            ui.ctx().request_repaint();
        }
    }
    pub(super) fn find_bar(&mut self, ui: &mut Ui) -> bool {
        let keys = crate::ui::database::shortcuts(ui);
        let Some(seq) = self.selected else {
            self.find = None;
            return false;
        };
        let shortcut = keys && Shortcut::Find.take(ui.ctx());
        if !shortcut && self.find.is_none() {
            return false;
        }
        let Some(record) = self
            .rows
            .binary_search_by_key(&seq, |r| r.seq)
            .ok()
            .and_then(|i| self.rows.get(i))
        else {
            self.find = None;
            return false;
        };
        let find = self.find.get_or_insert_with(Box::default);
        let focus = shortcut || find.record != record.seq;
        let mut close = false;
        let id = ui.id().with("find-body");
        let ime = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))));
        let keyboard = keys && !ime;
        let mut step = None;
        if keyboard && ui.memory(|m| m.has_focus(id)) {
            step = ui.input_mut(|i| {
                if i.consume_key(Modifiers::SHIFT, Key::Enter) {
                    Some(true)
                } else if i.consume_key(Modifiers::NONE, Key::Enter) {
                    Some(false)
                } else {
                    None
                }
            });
        }
        if keyboard {
            close = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
            if Shortcut::Previous.take(ui.ctx()) {
                step = Some(true)
            } else if Shortcut::Next.take(ui.ctx()) {
                step = Some(false)
            }
        }
        let w = ui.available_width().min(484.);
        theme::find_panel(ui, (w - 10.).max(1.), |ui| {
            ui.horizontal(|ui| {
                let n = find.hits.len;
                let count = if find.query.is_empty() {
                    String::new()
                } else if n == 0 {
                    "0".into()
                } else {
                    format!("{}/{n}", find.at + 1)
                };
                let input = ui
                    .allocate_ui_with_layout(
                        vec2(
                            (ui.available_width() - theme::FIND_STEP_WIDTH).max(82.),
                            28.,
                        ),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            controls::search_input(
                                ui,
                                id,
                                &mut find.query,
                                l("查找消息正文"),
                                &count,
                                28.,
                                256,
                            )
                        },
                    )
                    .inner;
                if focus {
                    input.request_focus();
                }
                find.refresh(record, input.changed());
                if let Some(back) = controls::search_step(ui, find.hits.len > 0) {
                    step = Some(back);
                    input.request_focus();
                }
                close |= crate::ui::close_button(ui).clicked();
                if let Some(back) = step {
                    find.step(back);
                }
                if find.jump || focus || close {
                    ui.ctx().request_repaint();
                }
            });
        });
        if close {
            ui.memory_mut(|m| m.surrender_focus(id));
            self.find = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{ops_lab, test_frame::Capture};
    use egui::{Event, Key, Modifiers};
    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        }
    }
    #[test]
    fn clicking_another_record_keeps_the_query_and_refreshes_hits() -> ops_lab::TestResult {
        let ctx = ops_lab::scene();
        let mut h = History::default();
        for text in ["温度", "温度 温度"] {
            h.push(
                Message {
                    topic: "lab".into(),
                    body: text.as_bytes().to_vec(),
                    ..Default::default()
                },
                false,
            );
        }
        h.select(1, 1);
        let draw = |h: &mut History, ui: &mut Ui| {
            h.find_bar(ui);
            h.list(ui, 360., "mqtt");
        };
        for events in [
            vec![key(Key::F, Modifiers::COMMAND)],
            vec![],
            vec![Event::Text("温度".into())],
        ] {
            ops_lab::frame(&ctx, events, |ui| draw(&mut h, ui));
        }
        ops_lab::click(&ctx, "温度 温度", |ui| draw(&mut h, ui))?;
        ops_lab::frame(&ctx, vec![], |ui| draw(&mut h, ui));
        let f = h.find.as_ref().ok_or("lost body search")?;
        assert_eq!((f.record, f.hits.len, f.at), (2, 2, 0));
        assert_eq!(f.query, "温度");
        Ok(())
    }
    #[test]
    fn message_find_offsets_refresh_on_record_change_and_clear() -> ops_lab::TestResult {
        let mut h = History::default();
        h.push(
            Message {
                topic: "a".into(),
                body: "中😀中😀".as_bytes().into(),
                ..Default::default()
            },
            false,
        );
        h.push(
            Message {
                topic: "b".into(),
                body: vec![255, 1, 20, 255],
                ..Default::default()
            },
            true,
        );
        let mut f = BodyFind {
            query: "😀".into(),
            ..Default::default()
        };
        f.refresh(&h.rows[0], false);
        assert_eq!(f.take_jump(), Some((1, 3)));
        f.step(true);
        assert_eq!(f.take_jump(), Some((1, 10)));
        f.refresh(&h.rows[0], false);
        assert_eq!(f.take_jump(), None);
        f.refresh(&h.rows[1], false);
        assert_eq!(f.hits.len, 0);
        f.query = "FF".into();
        f.refresh(&h.rows[1], true);
        assert_eq!(f.hits.len, 2);
        assert_eq!(f.take_jump(), Some((2, 4)));
        h.find = Some(Box::new(f));
        h.clear_visible();
        assert!(h.find.is_none());
        let dense = "a".repeat(mqtt::MAX);
        let hits = Hits::literal(&dense, "a");
        assert_eq!(hits.len, dense.len());
        assert_eq!(hits.get(65536), Some(65536));
        assert_eq!(hits.get(hits.len - 1), Some(dense.len() as u64 - 1));
        assert_eq!(Hits::literal(&dense, "").len, 0);
        Ok(())
    }
    #[test]
    fn wrapped_unicode_highlight_covers_both_display_lines() {
        let ctx = ops_lab::scene();
        let mut h = History::default();
        let mut mark = egui::Color32::TRANSPARENT;
        let out = ops_lab::frame(&ctx, vec![], |ui| {
            let m = feed::Metrics::new(ui);
            let n = m.columns;
            h.push(
                Message {
                    topic: "test".into(),
                    body: format!("{}中文", "x".repeat(n - 2)).into_bytes(),
                    ..Default::default()
                },
                false,
            );
            let mut f = BodyFind {
                query: "中文".into(),
                ..Default::default()
            };
            f.refresh(&h.rows[0], true);
            mark = crate::ui::file_find::ink(ui, true);
            h.rows[0].row(ui, true, &m, Some(&f));
        });
        let ys: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == mark => Some(r.rect.top()),
                _ => None,
            })
            .collect();
        assert_eq!(ys.len(), 2);
        assert!((ys[1] - ys[0] - 20.).abs() < 1.);
    }
    #[test]
    fn message_find_frames() -> ops_lab::TestResult {
        let root = std::env::var_os("FDSHELL_PICKER_PREVIEW").map(std::path::PathBuf::from);
        let rt = Runtime::new()?;
        for (name, width, scheme, glass) in [
            ("night", 396., egui::Theme::Dark, true),
            ("day", 700., egui::Theme::Light, true),
            ("flat", 396., egui::Theme::Light, false),
        ] {
            let ctx = ops_lab::scene();
            ctx.set_theme(scheme);
            theme::reduce_motion(&ctx, true);
            theme::glass::set_enabled(&ctx, glass);
            let mut cap = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
            let mut h = History {
                search: "sensor".into(),
                ..Default::default()
            };
            let payload = (0..160)
                .map(|i| {
                    format!(
                        r#""device_{i}": "{}""#,
                        if i % 60 == 0 {
                            "温度异常"
                        } else {
                            "正常"
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let msg = format!("{{{payload}}}").into_bytes();
            h.push(
                Message {
                    topic: "sensor/17/state".into(),
                    body: msg.clone(),
                    ..Default::default()
                },
                false,
            );
            h.select(1, 1);
            for frame in 0..17 {
                let events = match frame {
                    1 => vec![key(Key::F, Modifiers::COMMAND)],
                    3 => vec![Event::Text("温度异常".into())],
                    5 => vec![key(Key::Enter, Modifiers::NONE)],
                    8 => vec![key(Key::F3, Modifiers::NONE)],
                    10 => vec![key(Key::Enter, Modifiers::NONE)],
                    12 => vec![key(Key::Enter, Modifiers::SHIFT)],
                    14 => vec![key(Key::Escape, Modifiers::NONE)],
                    _ => vec![],
                };
                let out = ctx.run(
                    egui::RawInput {
                        time: Some(frame as f64 * 0.1),
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, 335.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            if !h.find_bar(ui) {
                                h.find_button(ui);
                            }
                            ui.separator();
                            h.list(ui, ui.available_height(), "mqtt");
                        });
                    },
                );
                if let (Some(root), Some(cap)) = (&root, &mut cap) {
                    let path = root.join(format!("message-{name}-{frame}.png"));
                    cap.push(
                        &ctx,
                        &out,
                        ([4, 7, 13].contains(&frame)).then_some(path.as_path()),
                    )?;
                }
                if [4, 7, 9, 11, 13].contains(&frame) {
                    let target = match frame {
                        4 | 11 => 0,
                        7 => 1,
                        _ => 2,
                    };
                    let f = h.find.as_ref().ok_or("search was not opened")?;
                    assert_eq!((f.at, f.hits.len), (target, 3));
                    let needle = format!("device_{}\"", target * 60);
                    assert!(out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().contains(&needle))),"did not reveal {needle} {frame}");
                }
            }
            assert!(h.find.is_none());
            assert_eq!(h.search, "sensor");
            assert_eq!(h.rows[0].msg.body, msg);
        }
        Ok(())
    }
}
