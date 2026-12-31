use super::view::copy;
use super::*;

#[derive(Default)]
pub(super) struct Analysis {
    pub ignore: String,
    pub inspect: Option<u64>,
    pub listening: bool,
    pub dirty: bool,
    trace: trace::Trace,
    comparison: String,
    table: Option<Box<comparison::Table>>,
    action: Action,
}
#[derive(Default, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Action {
    #[default]
    Diff,
    Trace,
}
pub(super) fn menu(ui: &mut Ui) -> Option<Action> {
    for (icon, name, act) in [
        ("sync-data", "对比字段", Action::Diff),
        ("search", "查找关联记录", Action::Trace),
    ] {
        if menu_item(ui, icon, l(name)).clicked() {
            return Some(act);
        }
    }
    ui.separator();
    None
}
impl Analysis {
    fn close(&mut self) {
        self.inspect = None;
        self.trace = trace::Trace::default();
        self.comparison = String::new();
        self.table = None;
        self.listening = false;
    }
}
impl History {
    pub(super) fn removed(&mut self, id: u64) {
        if self.analysis.inspect == Some(id) {
            self.analysis.close();
        }
        if self.mode == 4 && self.selected.is_some_and(|seq| id < seq) {
            self.analysis.dirty = true;
        }
        if self.analysis.inspect.is_some_and(|i| id < i) {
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
        let mut refresh = false;
        if let Some((id, act)) = action {
            a.close();
            a.inspect = Some(id);
            a.action = act;
            if act == Action::Trace
                && let Some(r) = self.record(id)
            {
                a.trace = trace::Trace::open(self, r);
            }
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
        let header = format!("#{id} · {} · {} · {}", r.label(), r.stamp(), r.msg.topic);
        let mut refresh = false;
        let mut close = false;
        let mut jump = None;
        let dialog = theme::dialog(ctx, ui.id().with(("message-inspect", id))).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 70.).clamp(230., 720.));
            ui.set_max_height((ctx.content_rect().height() - 64.).max(120.));
            close = theme::inspection_heading(
                ui,
                l(match a.action {
                    Action::Diff => "对比字段",
                    Action::Trace => "查找关联记录",
                }),
            );
            ui.add(egui::Label::new(header).truncate());
            let body = (ctx.content_rect().height() - 150.).max(80.);
            let height = (body - if a.action == Action::Diff { 73. } else { 0. }).clamp(146., 412.);
            egui::ScrollArea::vertical()
                .id_salt(("inspection-body", a.action, id))
                .max_height(body)
                .show(ui, |ui| match a.action {
                    Action::Diff => {
                        let Some(row) = self.record(id) else { return };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(l("对比上一条"));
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
                            table.show(ui, height);
                            return;
                        }
                        egui::ScrollArea::both().max_height(height).show(ui, |ui| {
                            let text = preview(ui, &a.comparison);
                            ui.monospace(text);
                        });
                    }
                    Action::Trace => {
                        let Some(r) = self.record(id) else { return };
                        if r.out && !r.msg.response.is_empty() && !a.listening {
                            ui.label(l("未监听响应主题"));
                        }
                        jump = a.trace.show(ui, self, r, height);
                    }
                });
        });
        if let Some(seq) = jump
            && let Some(r) = self.record(seq)
        {
            let mode = r.detail_mode();
            if !self.visible(r) {
                self.before_isolation = None;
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
fn previous_visible_updates_on_removal_and_clear() {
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
    h.select(3, 4);
    assert!(h.rendered.contains("#2 → #3"));
    h.remove_local(2);
    assert!(h.rendered.contains("#1 → #3"));
    h.clear_visible();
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
        for tab in 0..2 {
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
                }
            }
            assert_eq!(h.analysis.inspect, None, "{name} {tab} {pos:?}");
        }
    }
    Ok(())
}
