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
        self.listening = false;
    }
    fn unpin(&mut self) {
        self.pin = None;
        self.previous = false;
        self.removed = true;
        self.comparison.clear();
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
        }
    }
    // Coalesce invalidations when one append evicts a batch of records.
    pub(super) fn refresh_comparison(&mut self) {
        if std::mem::take(&mut self.analysis.dirty)
            && self.mode == 4
            && let Some(row) = self.current()
        {
            self.rendered = self.compare(row);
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
        if refresh
            && self.mode == 4
            && let Some(r) = self.current()
        {
            self.rendered = self.compare(r);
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
            ui.set_width((ctx.content_rect().width() - 70.).clamp(230., 610.));
            theme::dialog_heading(ui, l(["对比字段", "查找关联记录", "趋势"][a.tab]));
            ui.add(egui::Label::new(header).truncate());
            let height = (ctx.content_rect().height() - 340.).clamp(60., 340.);
            egui::ScrollArea::vertical()
                .id_salt("inspection-body")
                .max_height((ctx.content_rect().height() - 170.).max(76.))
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
                            copy(ui, &a.comparison);
                        });
                        refresh |= crate::ui::search_input(
                            ui,
                            ui.id().with("ignored"),
                            &mut a.ignore,
                            l("忽略路径，以逗号分隔"),
                            "/timestamp",
                            28.,
                            512,
                        )
                        .changed();
                        if refresh || a.comparison.is_empty() {
                            a.comparison = self.comparison(row, a);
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
                        let selected = self.selected.replace(id);
                        self.chart(ui, height);
                        self.selected = selected;
                    }
                });
            ui.separator();
            close = secondary(ui, l("关闭"));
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
