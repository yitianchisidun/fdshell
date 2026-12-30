//! One comparison feeds the detail pane, inspection sheet and text copy.
use super::*;
use crate::ui::cells;
use egui::{Rect, Sense, pos2};

#[derive(Default)]
pub(super) struct Table {
    pub ids: [u64; 2],
    pub skipped: usize,
    filter: usize,
    rows: Vec<Change>,
    groups: [Vec<usize>; 4],
}
struct Change {
    path: String,
    numeric: Option<String>,
    values: [Option<String>; 2],
    kind: usize,
}
fn labels() -> [&'static str; 4] {
    [l("全部"), l("已修改"), l("已新增"), l("已移除")]
}
fn columns(r: Rect, compact: bool) -> [Rect; 4] {
    if compact {
        let top = r.with_max_y(r.top() + 23.);
        let bottom = r.with_min_y(r.top() + 22.);
        let split = r.left() + 87.;
        return [
            top.with_max_x(split),
            top.with_min_x(split),
            bottom.with_max_x(r.center().x),
            bottom.with_min_x(r.center().x),
        ];
    }
    let left = r.left();
    let status = (r.width() * 0.14).clamp(52., 95.);
    let field = (r.width() - status) * 0.42;
    let a = left + status;
    let b = a + field;
    let c = (b + r.right()) * 0.5;
    let part = |x, y| Rect::from_min_max(pos2(x, r.top()), pos2(y, r.bottom()));
    [part(left, a), part(a, b), part(b, c), part(c, r.right())]
}
impl Table {
    pub(super) fn add(&mut self, path: &str, old: Option<&String>, new: Option<&String>) {
        let kind = if old.is_none() {
            2
        } else if new.is_none() {
            3
        } else {
            1
        };
        self.groups[0].push(self.rows.len());
        self.groups[kind].push(self.rows.len());
        self.rows.push(Change {
            numeric: new.and_then(|s| fields::number(s)).map(|_| path.to_owned()),
            path: if path.is_empty() {
                "$".into()
            } else {
                path.escape_debug().to_string()
            },
            values: [old.cloned(), new.cloned()],
            kind,
        });
    }
    pub(super) fn show(&mut self, ui: &mut Ui, height: f32) -> Option<String> {
        let mut chart = None;
        let p = theme::colors(ui);
        let titles = [
            format!("{}  #{}", l("原值"), self.ids[0]),
            format!("{}  #{}", l("当前值"), self.ids[1]),
        ];
        if self.skipped > 0 {
            ui.caption(format!("{}  {}", l("已忽略"), self.skipped));
        }
        if self.rows.is_empty() {
            ui.weak(l("没有字段变化"));
            return None;
        }
        let names = labels();
        let tabs: [String; 4] =
            std::array::from_fn(|i| format!("{}  {}", names[i], self.groups[i].len()));
        theme::segments(ui, &mut self.filter, &tabs.each_ref().map(String::as_str));
        let rows = &self.groups[self.filter];
        if rows.is_empty() {
            ui.vertical_centered(|ui| ui.weak(l("没有字段变化")));
            return None;
        }
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.), Sense::hover());
        let compact = head.width() < 560.;
        let row_height = if compact { 51. } else { 42. };
        let [kind, key, mut old, mut new] = columns(head, compact);
        if compact {
            old.min.y = head.top();
            new.min.y = head.top();
        } else {
            cells::header(ui, kind, l("状态"), p.muted, false);
            cells::header(ui, key, l("字段"), p.muted, false);
        }
        cells::header(ui, old, &titles[0], p.muted, false);
        cells::header(ui, new, &titles[1], p.muted, false);
        cells::line(ui, head);
        let id = ui.id().with(("changes", self.ids, self.filter));
        egui::ScrollArea::vertical()
            .id_salt(id)
            .auto_shrink([false, false])
            .max_height((height - 78.).max(65.))
            .show_rows(ui, row_height, rows.len(), |ui, range| {
                for i in range {
                    let row = &self.rows[rows[i]];
                    let (r, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), row_height),
                        Sense::hover(),
                    );
                    let hit = ui
                        .interact(r, id.with(&row.path), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if hit.hovered() || hit.has_focus() {
                        ui.painter().rect_filled(r, 7., p.hover);
                    }
                    let [badge, mut name, old, new] = columns(r, compact);
                    let color = [p.ink, p.blue, p.success, p.failure][row.kind];
                    cells::caption(ui, badge, names[row.kind], false, color);
                    let (prefix, field) = row.path.rsplit_once('/').unwrap_or(("", &row.path));
                    if !compact && !prefix.is_empty() {
                        let mut path = name;
                        name.max.y = name.center().y + 1.;
                        path.min.y = name.max.y;
                        cells::caption(ui, path, prefix, true, p.muted);
                    }
                    cells::caption(
                        ui,
                        name,
                        if field.is_empty() {
                            "\"\""
                        } else if compact {
                            &row.path
                        } else {
                            field
                        },
                        true,
                        p.ink,
                    );
                    for (col, value) in [old, new].into_iter().zip(&row.values) {
                        let text = value.as_deref().unwrap_or("—");
                        let short = &text[..text.floor_char_boundary(512)];
                        let budget = ((col.width() - 22.) / 8.2) as usize;
                        let abbreviated;
                        let short = if text.is_ascii() && short.len() > budget && budget >= 9 {
                            let m = (budget - 3) / 2;
                            abbreviated = format!("{}…{}", &text[..m], &text[text.len() - m..]);
                            &abbreviated
                        } else {
                            short
                        };
                        cells::caption(
                            ui,
                            col,
                            short,
                            true,
                            if value.is_none() { p.muted } else { p.ink },
                        );
                    }
                    cells::line(ui, r);
                    let screen = ui.ctx().content_rect();
                    let width = (screen.width() - 66.).clamp(170., 460.);
                    theme::anchored_panel(
                        ui,
                        egui::Popup::from_toggle_button_response(&hit),
                        r,
                        width,
                    )
                    .show(|ui| {
                        ui.set_width(width);
                        ui.allocate_ui_with_layout(
                            vec2(width, 28.),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if close_button(ui).clicked() {
                                    ui.close();
                                }
                                view::copy(ui, &row.path);
                                if let Some(path) = &row.numeric
                                    && view::icon(ui, "pulse", "查看字段趋势")
                                {
                                    chart = Some(path.clone());
                                    ui.close();
                                }
                                ui.with_layout(
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&row.path).monospace().strong(),
                                            )
                                            .wrap(),
                                        );
                                    },
                                );
                            },
                        );
                        egui::ScrollArea::vertical()
                            .max_height((screen.height() * 0.36).clamp(80., 290.))
                            .show(ui, |ui| {
                                for (title, value) in titles.iter().zip(&row.values) {
                                    ui.horizontal(|ui| {
                                        ui.strong(title);
                                        if let Some(s) = value {
                                            view::copy(ui, s);
                                        }
                                    });
                                    let text = value.as_deref().unwrap_or("—");
                                    ui.add(
                                        egui::Label::new(egui::RichText::new(text).monospace())
                                            .wrap(),
                                    );
                                }
                            });
                    });
                }
            });
        chart
    }
}

#[test]
fn categories_distinguish_missing_from_null_and_keep_full_values() -> Result<(), &'static str> {
    let (text, table) = fields::compare(
        br#"{"a":null,"c":1,"skip":0}"#,
        br#"{"b":null,"c":2,"skip":1}"#,
        "/skip",
    )?;
    assert_eq!(table.groups.each_ref().map(Vec::len), [3, 1, 1, 1]);
    assert_eq!(table.rows[0].values, [Some("null".into()), None]);
    assert_eq!(table.rows[1].values, [None, Some("null".into())]);
    assert!(text.contains("(+1)") && !text.contains("/skip"));
    assert_eq!(table.skipped, 1);
    assert!(table.rows[0].numeric.is_none() && table.rows[1].numeric.is_none());
    assert_eq!(table.rows[2].numeric.as_deref(), Some("/c"));
    Ok(())
}
