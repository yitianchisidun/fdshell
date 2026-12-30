use super::view::{copy, icon};
use super::*;

#[derive(Default)]
pub(super) struct Analysis {
    pub pin: Option<u64>,
    pub ignore: String,
    pub inspect: Option<u64>,
    pub listening: bool,
    pub removed: bool,
    pub previous: bool,
    pub dirty: bool,
    trace: trace::Trace,
    comparison: String,
    table: Option<Box<comparison::Table>>,
    tab: usize,
}
pub(super) enum Action {
    Pin,
    Diff,
    Trace,
    Trend,
}
impl Analysis {
    pub(super) fn active_pin(&self) -> Option<u64> {
        self.pin.filter(|_| !self.previous)
    }
    pub(super) fn menu(&self, ui: &mut Ui, r: &Record) -> Option<Action> {
        let pin = if self.pin == Some(r.seq) {
            ("unpin-column", "取消固定基准", Action::Pin)
        } else {
            ("pin-column", "固定为基准", Action::Pin)
        };
        for (icon, name, act) in [
            pin,
            ("sync-data", "对比字段", Action::Diff),
            ("search", "查找关联记录", Action::Trace),
            ("pulse", "趋势", Action::Trend),
        ] {
            if menu_item(ui, icon, l(name)).clicked() {
                return Some(act);
            }
        }
        ui.separator();
        None
    }
    fn close(&mut self) {
        self.inspect = None;
        self.trace = trace::Trace::default();
        self.comparison = String::new();
        self.table = None;
        self.listening = false;
    }
    fn unpin(&mut self) {
        self.pin = None;
        self.previous = false;
        self.removed = true;
        self.comparison.clear();
        self.table = None;
    }
}
impl History {
    pub(super) fn removed(&mut self, id: u64) {
        if self.analysis.inspect == Some(id) {
            self.analysis.close();
        }
        if self.analysis.pin == Some(id) {
            self.analysis.unpin();
        }
        if self.mode == 4
            && self
                .selected
                .is_some_and(|seq| id < seq || self.analysis.removed)
        {
            self.analysis.dirty = true;
        }
        if self.analysis.inspect.is_some_and(|i| id < i) && self.analysis.active_pin().is_none() {
            self.analysis.comparison.clear();
            self.analysis.table = None;
        }
    }
    // Coalesce invalidations when one append evicts a batch of records.
    pub(super) fn refresh_comparison(&mut self) {
        if std::mem::take(&mut self.analysis.dirty) && self.mode == 4 {
            self.update_diff();
        }
    }
    pub(super) fn inspect(&mut self, ui: &Ui, action: Option<(u64, Action)>) {
        let ctx = ui.ctx();
        let mut a = std::mem::take(&mut self.analysis);
        if std::mem::take(&mut a.removed) {
            feedback::post(ctx, feedback::Tone::Warning, "基准消息已移除");
        }
        let mut refresh = false;
        if let Some((id, act)) = action {
            a.close();
            a.inspect = Some(id);
            a.tab = match act {
                Action::Pin => {
                    a.pin = (a.pin != Some(id)).then_some(id);
                    a.previous = false;
                    a.inspect = None;
                    feedback::success(
                        ctx,
                        if a.pin.is_some() {
                            "已固定基准"
                        } else {
                            "已取消固定基准"
                        },
                    );
                    refresh = true;
                    0
                }
                Action::Diff => 0,
                Action::Trace => {
                    if let Some(r) = self.record(id) {
                        a.trace = trace::Trace::open(self, r);
                    }
                    1
                }
                Action::Trend => 2,
            };
            ctx.request_repaint();
        }
        if let Some(id) = a.inspect {
            refresh |= self.inspector(ui, id, &mut a);
        }
        self.analysis = a;
        if refresh && self.mode == 4 {
            self.update_diff();
        }
    }
    fn inspector(&mut self, ui: &Ui, id: u64, a: &mut Analysis) -> bool {
        let Some(r) = self.record(id) else {
            a.close();
            return false;
        };
        let ctx = ui.ctx();
        let header = if a.tab == 2 {
            format!("{} · {}", r.label(), r.msg.topic)
        } else {
            format!("#{id} · {} · {} · {}", r.label(), r.stamp(), r.msg.topic)
        };
        let mut refresh = false;
        let mut close = false;
        let mut jump = None;
        let dialog = theme::dialog(ctx, ui.id().with(("message-inspect", id))).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 70.).clamp(230., 720.));
            // Modal areas start at 400 pt. Let the screen bound the plot and
            // its labels together instead of clipping the time axis.
            ui.set_max_height((ctx.content_rect().height() - 64.).max(120.));
            close = theme::inspection_heading(ui, l(["对比字段", "查找关联记录", "趋势"][a.tab]));
            ui.add(egui::Label::new(header).truncate());
            if a.tab == 2 {
                ui.add_space(5.);
            }
            let body = (ctx.content_rect().height() - 150.).max(80.);
            let height = (body - if a.tab == 0 { 73. } else { 0. }).clamp(146., 412.);
            egui::ScrollArea::vertical()
                .id_salt(("inspection-body", a.tab, id))
                .max_height(body)
                .show(ui, |ui| match a.tab {
                    0 => {
                        let Some(row) = self.record(id) else { return };
                        ui.horizontal_wrapped(|ui| {
                            if let Some(pin) = a.pin {
                                for (prev, label) in [
                                    (true, l("对比上一条").to_owned()),
                                    (false, format!("{} #{pin}", l("固定基准"))),
                                ] {
                                    if theme::option(ui, a.previous == prev, label).clicked() {
                                        a.previous = prev;
                                        refresh = true;
                                    }
                                }
                                if icon(ui, "unpin-column", "取消固定基准") {
                                    a.unpin();
                                    refresh = true;
                                }
                            } else {
                                ui.label(l("对比上一条"));
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    copy(ui, &a.comparison);
                                },
                            );
                        });
                        refresh |= crate::ui::search_input(
                            ui,
                            ui.id().with("ignored"),
                            &mut a.ignore,
                            l("忽略路径，以逗号分隔"),
                            "",
                            28.,
                            512,
                        )
                        .changed();
                        if refresh || a.comparison.is_empty() {
                            (a.comparison, a.table) = self.comparison(row, a);
                        }
                        if let Some(table) = &mut a.table {
                            if let Some(path) = table.show(ui, height) {
                                self.focus_field(id, path);
                                a.tab = 2;
                                ctx.request_repaint();
                            }
                            return;
                        }
                        egui::ScrollArea::both().max_height(height).show(ui, |ui| {
                            let text = preview(ui, &a.comparison);
                            ui.monospace(text);
                        });
                    }
                    1 => {
                        let Some(r) = self.record(id) else { return };
                        if r.out && !r.msg.response.is_empty() && !a.listening {
                            ui.label(l("未监听响应主题"));
                        }
                        jump = a.trace.show(ui, self, r, height);
                    }
                    _ => {
                        if a.table.is_some() && theme::option(ui, false, l("返回对比")).clicked()
                        {
                            a.tab = 0;
                            ctx.request_repaint();
                            return;
                        }
                        let selected = self.selected.replace(id);
                        self.chart(ui, height);
                        self.selected = selected;
                    }
                });
        });
        if let Some(seq) = jump
            && let Some(r) = self.record(seq)
        {
            let mode = r.detail_mode();
            if !self.visible(r) {
                self.scope = Topic::All;
                self.direction = None;
                self.search.clear();
            }
            self.find = None;
            self.select(seq, mode);
            self.locate = Some(seq);
            ctx.request_repaint();
            close = true;
        }
        if close || theme::cancel_edit(&dialog) {
            a.close();
        }
        refresh
    }
}
// Keep the full text available to Copy without laying out multi-megabyte labels.
pub(super) fn preview<'a>(ui: &mut Ui, text: &'a str) -> &'a str {
    if text.len() <= 65536 {
        return text;
    }
    ui.caption(l("仅预览前 4 KiB"));
    &text[..text.floor_char_boundary(4096)]
}
#[test]
fn responses_match_direction_topic_and_bytes() {
    let mut h = History::default();
    for (out, topic, bytes) in [
        (true, "req", 255),
        (false, "reply", 255),
        (false, "reply", 0),
        (false, "other", 255),
    ] {
        h.push(
            Message {
                topic: topic.into(),
                response: "reply".into(),
                correlation: vec![0, bytes],
                ..Default::default()
            },
            out,
        );
    }
    assert!(h.rows[0].paired(&h.rows[1]));
    assert!(h.rows[1].paired(&h.rows[0]));
    assert!(!h.rows[0].paired(&h.rows[2]));
    assert!(!h.rows[0].paired(&h.rows[3]));
}

#[test]
fn pin_survives_filters_and_previous_mode_but_not_removal_or_clear() {
    let mut h = History::default();
    for n in 1..=3 {
        h.push(
            Message {
                topic: "meter".into(),
                body: format!(r#"{{"value":{n}}}"#).into_bytes(),
                ..Default::default()
            },
            false,
        );
    }
    h.analysis.pin = Some(1);
    h.search = "3".into();
    h.select(3, 4);
    assert!(h.rendered.contains("#1 → #3"));
    h.analysis.previous = true;
    assert!(h.baseline(&h.rows[2], h.analysis.active_pin()).is_none());
    assert_eq!(h.analysis.pin, Some(1));
    h.search.clear();
    assert!(h.compare(&h.rows[2]).contains("#2 → #3"));
    h.analysis.previous = false;
    h.remove_local(1);
    assert!(h.analysis.removed && h.analysis.pin.is_none());
    assert!(h.rendered.contains("#2 → #3"));
    h.analysis.pin = Some(2);
    h.clear_visible();
    assert!(h.analysis.pin.is_none() && h.analysis.removed);
    assert!(h.rendered.is_empty());
}

#[test]
fn fallback_keeps_binary_and_line_endings_distinct() {
    for (a, b, expected) in [
        (&b"x\n"[..], &b"x"[..], "− x\n+ x"),
        (&b"\xff"[..], &b"/w=="[..], "Base64"),
        (
            &br#"{"x":1,"x":1}"#[..],
            &b"{}"[..],
            l("存在重复字段，显示原文。"),
        ),
    ] {
        let mut h = History::default();
        for data in [a, b] {
            h.push(
                Message {
                    body: data.to_vec(),
                    ..Default::default()
                },
                false,
            );
        }
        assert!(h.compare(&h.rows[1]).contains(expected));
    }
}

#[test]
fn analysis_sheets_have_accessible_close_and_stable_content() -> crate::ui::ops_lab::TestResult {
    use crate::ui::{ops_lab, test_frame::Capture};
    let root = std::env::var_os("FDSHELL_PICKER_PREVIEW").map(std::path::PathBuf::from);
    let rt = Runtime::new()?;
    for (name, width, scheme) in [
        ("light", 850., egui::Theme::Light),
        ("dark", 420., egui::Theme::Dark),
    ] {
        let ctx = ops_lab::scene();
        ctx.set_theme(scheme);
        theme::reduce_motion(&ctx, true);
        let mut cap = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
        let mut h = History::default();
        for i in 0..14 {
            let mut data = serde_json::json!({"bid":format!("e3410ac7-7250-40fc-9a8c-e450d2c0b4{i:02}"),"data":{
                "acc_time":51193555+i/3,"battery":{"power":56+i,"voltage":12510+i},"position":{"latitude":30.49861,"longitude":120.01721}
            }});
            if i == 13 {
                data["data"]["temperature"] = 17.9.into();
                data["data"]["voltage"] = 12220.into();
            } else {
                data["data"]["air_conditioner"] = serde_json::json!({"state":0,"switch_time":0});
            }
            h.push(
                Message {
                    topic: "thing/product/demo-01/osd".into(),
                    body: serde_json::to_vec(&data)?,
                    ..Default::default()
                },
                false,
            );
            h.rows.back_mut().ok_or("missing row")?.time = 1798513286000 + i * 1000;
        }
        for tab in 0..3 {
            let mut pos = egui::Pos2::ZERO;
            for frame in 0..11 {
                let events = match frame {
                    8 => vec![egui::Event::PointerMoved(pos)],
                    9 | 10 => vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: frame == 9,
                        modifiers: Default::default(),
                    }],
                    _ => vec![],
                };
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, 620.),
                        )),
                        time: Some((tab * 12 + frame) as f64 * 0.1),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let action = (frame == 0).then_some((
                                14,
                                match tab {
                                    0 => Action::Diff,
                                    1 => Action::Trend,
                                    _ => Action::Trace,
                                },
                            ));
                            h.inspect(ui, action);
                        });
                    },
                );
                if let (Some(root), Some(cap)) = (&root, &mut cap) {
                    let path = root.join(format!("sheet-{name}-{tab}.png"));
                    cap.push(&ctx, &out, (frame == 7).then_some(path.as_path()))?;
                }
                if frame == 7 {
                    pos = ctx
                        .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("inspection-close")))
                        .ok_or("close")?
                        .center();
                    assert!(
                        pos.x > width * 0.68 && pos.x < width && pos.y > 0.,
                        "{name} {pos:?}"
                    );
                    assert_eq!(h.analysis.inspect, Some(14));
                    if tab == 0 {
                        assert!(h.analysis.table.is_some());
                    }
                    if tab == 1 {
                        assert_eq!(h.trend.values().len(), 14);
                        for shape in &out.shapes {
                            if let egui::Shape::Text(t) = &shape.shape {
                                assert!(
                                    t.pos.x + t.galley.size().x <= width + 1.,
                                    "{} outside {width}",
                                    t.galley.text()
                                );
                            }
                        }
                        assert!(
                            out.shapes
                                .iter()
                                .any(|s| matches!(&s.shape,egui::Shape::Text(t)
                            if t.galley.text().contains("#14") && s.clip_rect.contains(t.pos))),
                            "trend sample readout must be visible without scrolling"
                        );
                    }
                }
            }
            assert_eq!(h.analysis.inspect, None, "{name} {tab} {pos:?}");
        }
    }
    Ok(())
}
