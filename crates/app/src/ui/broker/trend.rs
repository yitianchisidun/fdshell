//! Choose numeric JSON paths from the inspected record. Keep choices within this tab.
use super::*;
use crate::ui::{cells, picker_keys, search_input};
use egui::{RichText, Sense};

pub(super) const LIMIT: usize = 4;
type Values = [Option<f64>; LIMIT];
type Scope = (bool, String);
#[derive(Default)]
pub(super) struct Preferences {
    picked: VecDeque<(Scope, Vec<String>)>,
    mode: usize,
}
#[derive(Default)]
pub(super) struct Trend {
    pub(super) preferences: Preferences,
    pub(super) chosen: Vec<String>,
    selected: u64,
    fields: Vec<(String, String)>,
    search: String,
    cursor: usize,
    cache: BTreeMap<u64, Values>,
    samples: Vec<Sample>,
}
pub(super) struct Sample {
    pub seq: u64,
    pub time: u64,
    pub values: Values,
}
pub(super) fn label(path: &str) -> &str {
    if path.is_empty() {
        return "$";
    }
    path.strip_prefix('/')
        .filter(|s| !s.is_empty() && !s.contains(['/', '~']))
        .unwrap_or(path)
}
impl Trend {
    #[cfg(test)]
    pub(super) fn values(&self) -> Vec<f64> {
        self.samples
            .iter()
            .filter_map(|row| row.values[0])
            .collect()
    }
    fn load(&mut self, id: u64, scope: &Scope, body: &[u8]) {
        self.fields = fields::parse(body)
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, v)| fields::number(v).is_some())
            .collect();
        self.selected = id;
        self.search.clear();
        let old = std::mem::take(&mut self.chosen);
        if let Some((_, paths)) = self.preferences.picked.iter().find(|(k, _)| k == scope) {
            self.chosen.extend(
                paths
                    .iter()
                    .filter(|k| {
                        self.fields
                            .binary_search_by(|(name, _)| name.cmp(k))
                            .is_ok()
                    })
                    .cloned(),
            );
        }
        if self.chosen.is_empty()
            && let Some((path, _)) = self.fields.first()
        {
            self.chosen.push(path.clone());
        }
        if old != self.chosen {
            self.cache.clear();
        }
        self.samples.clear();
    }
    fn remember(&mut self, scope: Scope) {
        self.cache.clear();
        self.preferences.picked.retain(|(k, _)| *k != scope);
        self.preferences
            .picked
            .push_front((scope, self.chosen.clone()));
        self.preferences.picked.truncate(32);
    }
    fn picker(&mut self, ui: &mut Ui) {
        let multi = self.chosen.len() > 1;
        let width = ui.available_width();
        let right = ui.available_rect_before_wrap().right();
        let p = theme::colors(ui);
        let id = ui.id().with(("trend-fields", self.selected));
        let open = egui::Popup::is_id_open(ui.ctx(), id);
        let hit = ui
            .horizontal(|ui| {
                if width >= 340. {
                    ui.label(l("选择字段"));
                }
                let room = if multi && width >= 340. { 152. } else { 0. };
                let (r, hit) = ui.allocate_exact_size(
                    vec2((ui.available_width() - room).max(64.), 28.),
                    Sense::click(),
                );
                theme::picker_face(ui, r, &hit, open);
                let name = if multi {
                    format!("{} · {}", l("字段"), self.chosen.len())
                } else {
                    label(&self.chosen[0]).to_owned()
                };
                cells::caption(ui, r.with_max_x(r.right() - 22.), &name, true, p.ink);
                hit.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::ComboBox,
                        ui.is_enabled(),
                        format!("{} · {name}", l("选择字段")),
                    )
                });
                if room > 0. {
                    theme::segments(ui, &mut self.preferences.mode, &[l("分图"), l("叠加")]);
                }
                hit
            })
            .inner;
        if multi && width < 340. {
            theme::segments(ui, &mut self.preferences.mode, &[l("分图"), l("叠加")]);
        }
        if !open {
            hit.clone().on_hover_text(self.chosen.join("\n"));
        }
        if hit.clicked() {
            self.search.clear();
            self.cursor = 0;
        }
        let panel = theme::popup(ui).inner_margin(7);
        let anchor = hit.rect.with_max_x(right);
        let inner = anchor.width().min(620.) - panel.total_margin().sum().x;
        egui::Popup::from_toggle_button_response(&hit)
            .id(id)
            .anchor(anchor)
            .align(egui::RectAlign::BOTTOM_START)
            .width(inner)
            .gap(4.)
            .frame(panel)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(inner);
                ui.spacing_mut().item_spacing.y = 3.;
                let search_id = id.with("search");
                let (dir, enter) = picker_keys(ui, search_id);
                let search = search_input(
                    ui,
                    search_id,
                    &mut self.search,
                    l("搜索字段"),
                    &self.fields.len().to_string(),
                    28.,
                    512,
                );
                if !open || ui.is_sizing_pass() {
                    search.request_focus();
                }
                ui.caption(l("单击字段切换，勾选可同时查看最多 4 项"));
                let term = self.search.trim().to_lowercase();
                let items: Vec<_> = self
                    .fields
                    .iter()
                    .filter(|(name, _)| crate::search::contains(name, &term))
                    .collect();
                if items.is_empty() {
                    ui.weak(l("无匹配项"));
                    return;
                }
                if search.changed() {
                    self.cursor = 0;
                } else if !open {
                    self.cursor = items
                        .iter()
                        .position(|(path, _)| self.chosen.contains(path))
                        .unwrap_or(0);
                }
                self.cursor =
                    (self.cursor + items.len()).wrapping_add_signed(dir as isize) % items.len();
                let mut select = enter.then_some(self.cursor);
                let height = (ui.ctx().content_rect().height() * 0.39).clamp(60., 275.);
                let height = height.min(items.len() as f32 * 31.);
                let mut area = egui::ScrollArea::vertical()
                    .min_scrolled_height(height)
                    .max_height(height)
                    .id_salt(id);
                if dir != 0 || search.changed() || !open {
                    area = area
                        .vertical_scroll_offset((self.cursor as f32 * 31. - height * 0.5).max(0.));
                }
                area.show_rows(ui, 28., items.len(), |ui, range| {
                    for i in range {
                        let (path, value) = items[i];
                        ui.push_id(i, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.;
                                let mut checked = self.chosen.contains(path);
                                let enabled = if checked {
                                    self.chosen.len() > 1
                                } else {
                                    self.chosen.len() < LIMIT
                                };
                                if ui
                                    .add_enabled_ui(enabled, |ui| {
                                        theme::check_slot(
                                            ui,
                                            &mut checked,
                                            label(path),
                                            vec2(28., 28.),
                                        )
                                    })
                                    .inner
                                    .changed()
                                {
                                    if checked {
                                        self.chosen.push(path.clone());
                                    } else {
                                        self.chosen.retain(|k| k != path);
                                    }
                                    search.request_focus();
                                }
                                let (row, hit) = ui.allocate_exact_size(
                                    vec2((ui.available_width() - 6.).max(1.), 28.),
                                    Sense::click(),
                                );
                                if hit.hovered() || self.cursor == i && search.has_focus() {
                                    ui.painter().rect_filled(row, 7., p.hover);
                                }
                                let value_w = (value.len() as f32 * 8. + 24.)
                                    .clamp(62., (row.width() * 0.42).max(62.));
                                let sep = row.right() - value_w;
                                cells::caption(
                                    ui,
                                    row.with_max_x(sep),
                                    label(path),
                                    true,
                                    if checked { p.blue } else { p.ink },
                                );
                                cells::cell(ui, row.with_min_x(sep), value, true, p.muted, true);
                                hit.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        true,
                                        label(path),
                                    )
                                });
                                if hit
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(format!("{}   {value}", label(path)))
                                    .clicked()
                                {
                                    select = Some(i);
                                }
                            });
                        });
                    }
                });
                if let Some(i) = select {
                    self.chosen = vec![items[i].0.clone()];
                    ui.close();
                }
            });
    }
}
impl History {
    pub(super) fn focus_field(&mut self, id: u64, path: String) {
        let Ok(i) = self.rows.binary_search_by_key(&id, |r| r.seq) else {
            return;
        };
        let r = &self.rows[i];
        let scope = (r.out, r.source().to_owned());
        if self.trend.selected != id {
            self.trend.load(id, &scope, &r.msg.body);
        }
        if self.trend.fields.iter().any(|(field, _)| *field == path) {
            self.trend.chosen = vec![path];
            self.trend.remember(scope);
        }
    }

    pub(super) fn chart(&mut self, ui: &mut Ui, height: f32) {
        let Some(id) = self.selected else { return };
        if self.trend.selected != id {
            let Ok(i) = self.rows.binary_search_by_key(&id, |m| m.seq) else {
                return;
            };
            let row = &self.rows[i];
            self.trend
                .load(id, &(row.out, row.source().to_owned()), &row.msg.body);
        }
        if self.trend.chosen.is_empty() {
            ui.weak(l("此消息没有数值字段"));
            return;
        }
        let y = ui.cursor().top();
        if self.trend.fields.len() > 1 {
            let old = self.trend.chosen.clone();
            self.trend.picker(ui);
            if old != self.trend.chosen {
                let Some(r) = self.record(id) else { return };
                let key = (r.out, r.source().to_owned());
                self.trend.remember(key);
                ui.ctx().request_repaint();
            }
        } else {
            let path = label(&self.trend.chosen[0]);
            ui.add(egui::Label::new(RichText::new(path).monospace().strong()).truncate())
                .on_hover_text(path);
        }
        let Some(r) = self.record(id) else { return };
        let rows: Vec<_> = self
            .rows
            .iter()
            .rev()
            .filter(|s| s.out == r.out && s.source() == r.source() && self.visible(s))
            .take(100)
            .map(|s| (s.seq, s.time))
            .collect();
        let trend = &mut self.trend;
        trend.cache.retain(|seq, _| {
            rows.binary_search_by(|(id, _)| id.cmp(seq).reverse())
                .is_ok()
        });
        trend.samples.clear();
        let start = Instant::now();
        for (n, (seq, time)) in rows.into_iter().rev().enumerate() {
            if let std::collections::btree_map::Entry::Vacant(slot) = trend.cache.entry(seq) {
                let Ok(i) = self.rows.binary_search_by_key(&seq, |m| m.seq) else {
                    continue;
                };
                if n >= 4 && start.elapsed() > Duration::from_millis(4) {
                    ui.ctx().request_repaint();
                    ui.weak(l("加载中…"));
                    return;
                }
                let f = fields::parse(&self.rows[i].msg.body).ok();
                slot.insert(std::array::from_fn(|i| {
                    fields::number(f.as_ref()?.get(trend.chosen.get(i)?)?)
                }));
            }
            trend.samples.push(Sample {
                seq,
                time,
                values: trend.cache[&seq],
            });
        }
        graph::draw(
            ui,
            height - (ui.cursor().top() - y),
            &trend.samples,
            &trend.chosen,
            trend.preferences.mode == 1,
            id,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::ops_lab::{self, TestResult};
    use egui::{Event, Key, Pos2, Rect};
    fn add(h: &mut History, topic: &str, body: serde_json::Value) {
        h.push(
            Message {
                topic: topic.into(),
                body: body.to_string().into_bytes(),
                ..Default::default()
            },
            false,
        );
    }
    #[test]
    fn choose_late_path_by_keyboard_and_remember_by_topic() -> TestResult {
        let ctx = ops_lab::scene();
        let mut h = History::default();
        let mut data = serde_json::json!({"z":{"sensor":11}});
        for i in 0..256 {
            data[format!("x{i:03}")] = i.into();
        }
        add(&mut h, "a", data.clone());
        add(&mut h, "a", serde_json::json!({"x000":0}));
        data["z"]["sensor"] = 21.into();
        add(&mut h, "a", data.clone());
        add(&mut h, "b", data);
        h.select(3, 5);
        let mut paint = |ui: &mut Ui| {
            ui.set_width(620.);
            h.chart(ui, 360.);
        };
        ops_lab::click(&ctx, "x000", &mut paint)?;
        ops_lab::frame(&ctx, vec![Event::Text("SENSOR".into())], &mut paint);
        ops_lab::frame(
            &ctx,
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
            &mut paint,
        );
        ops_lab::frame(&ctx, vec![], &mut paint);
        assert_eq!(h.trend.chosen, ["/z/sensor"]);
        assert_eq!(h.trend.values(), [11., 21.]);
        assert!(h.trend.samples[1].values[0].is_none());
        h.focus_field(3, "/x006".into());
        ops_lab::frame(&ctx, vec![], |ui| h.chart(ui, 380.));
        assert_eq!(h.trend.values(), [6., 6.]);
        h.focus_field(3, "/z/sensor".into());
        for (id, path) in [(4, "/x000"), (2, "/x000"), (1, "/z/sensor")] {
            h.select(id, 5);
            ops_lab::frame(&ctx, vec![], |ui| h.chart(ui, 380.));
            assert_eq!(h.trend.chosen, [path]);
        }
        Ok(())
    }

    #[test]
    fn trend_field_picker_frames() -> TestResult {
        let root = std::env::var_os("FDSHELL_PICKER_PREVIEW").map(std::path::PathBuf::from);
        let rt = Runtime::new()?;
        for (theme, name, width) in [
            (egui::Theme::Light, "light", 820.),
            (egui::Theme::Dark, "dark", 420.),
        ] {
            let ctx = ops_lab::scene();
            ctx.set_theme(theme);
            theme::reduce_motion(&ctx, true);
            let mut cap = root
                .as_ref()
                .map(|_| crate::ui::test_frame::Capture::new(&rt, &ctx))
                .transpose()?;
            let mut h = History::default();
            for i in 0..14 {
                add(
                    &mut h,
                    "thing/product/demo-01/osd",
                    serde_json::json!({"data":{"battery":{"power":78-i/3,"voltage":12520-i*3},"temperature":19.+f64::from(i%5)*0.75,"current":32+i%4,"rpm":600+7*i}}),
                );
                h.rows.back_mut().ok_or("row")?.time = 1798513286000 + i as u64 * 1000;
            }
            let mut pos = Pos2::ZERO;
            for frame in 0..24 {
                let events = match frame {
                    4 | 10 | 14 | 19 => vec![Event::PointerMoved(pos)],
                    5 | 6 | 11 | 12 | 15 | 16 | 20 | 21 => vec![Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: matches!(frame, 5 | 11 | 15 | 20),
                        modifiers: Default::default(),
                    }],
                    _ => vec![],
                };
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 620.))),
                        time: Some(frame as f64 * 0.1),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            h.inspect(ui, (frame == 0).then_some((14, inspect::Action::Trend)))
                        });
                    },
                );
                if let (Some(root), Some(cap)) = (&root, &mut cap) {
                    let path = root.join(format!("fields-{name}-{frame}.png"));
                    cap.push(
                        &ctx,
                        &output,
                        matches!(frame, 9 | 13 | 18 | 23).then_some(path.as_path()),
                    )?;
                }
                let location = |name: &str| {
                    output.shapes.iter().rev().find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == name => {
                            Some(t.pos + vec2(0., t.galley.size().y * 0.5))
                        }
                        _ => None,
                    })
                };
                match frame {
                    3 => pos = location("/data/battery/power").ok_or("picker")? + vec2(16., 0.),
                    9 => pos = location("/data/temperature").ok_or("temperature")? - vec2(24., 0.),
                    13 => pos = egui::pos2(width * 0.5, 112.),
                    18 => pos = location(l("叠加")).ok_or("overlay")? + vec2(10., 0.),
                    _ => {}
                }
            }
            assert_eq!(h.trend.chosen, ["/data/battery/power", "/data/temperature"]);
            assert_eq!(
                h.trend.samples[1].values,
                [Some(78.), Some(19.75), None, None]
            );
            assert_eq!(h.trend.preferences.mode, 1);
        }
        Ok(())
    }
}
