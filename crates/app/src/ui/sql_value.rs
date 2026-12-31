//! Table actions share the browser lease. No database I/O on the UI thread.
use super::{Profile, egui, icon_button, localize as l, secondary, theme};
use crate::catalog::{Browser, edit::Editor};
use egui::{Align, Key, Layout, Modifiers, Rect, Ui, vec2};
use tokio::runtime::Runtime;
const BUTTON: egui::Vec2 = crate::ui::TOOL_BUTTON;

pub(super) fn commands(ui: &mut Ui, b: &mut Browser, p: &Profile, rt: &Runtime) {
    ui.separator();
    let writable = !p.protect && !b.target().protect;
    let can_append = b.available()
        && writable
        && b.preview
            .as_ref()
            .is_some_and(|v| v.table.base && v.excluded.contains(&false));
    if ui
        .add_enabled_ui(can_append, |ui| {
            icon_button(ui, "row-add", l("新增行"), BUTTON).clicked()
        })
        .inner
        && let Err(msg) = b.append_row(p)
    {
        b.note = Some(msg);
    }

    let Some(v) = &b.preview else { return };
    let enabled = b.available();
    let ddl_open = super::sql_ddl::open(ui.ctx(), p, b);
    let a = &mut b.actions;
    let selected = !a.rows.is_empty();
    let unlocked = !ddl_open && !ui.ctx().wants_keyboard_input() && super::database::shortcuts(ui);
    let can_delete = enabled
        && selected
        && writable
        && a.rows
            .iter()
            .all(|&r| r >= v.rows.len() || v.has_row_key(r));
    let restore = selected
        && b.editor
            .as_ref()
            .is_some_and(|e| a.rows.is_subset(&e.removed));
    let can_copy =
        enabled && selected && v.can_insert_sql() && !v.wide && !v.excluded.contains(&true);
    let toggle = ui
        .add_enabled_ui(can_delete, |ui| {
            icon_button(
                ui,
                if restore { "cell-undo" } else { "remove-rows" },
                l(if restore {
                    "恢复选中行 · Delete"
                } else {
                    "标记删除 · Delete"
                }),
                BUTTON,
            )
            .clicked()
        })
        .inner
        || can_delete && unlocked && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete));
    if ui
        .add_enabled_ui(can_copy, |ui| {
            icon_button(ui, "copy-ddl", l("复制 INSERT SQL"), BUTTON).clicked()
        })
        .inner
        || can_copy && unlocked && ui.input(|i| i.events.contains(&egui::Event::Copy))
    {
        match v.insert_sql_for(&p.driver, a.rows.iter().copied(), b.editor.as_ref()) {
            Ok(sql) => ui.ctx().copy_text(sql),
            Err(msg) => super::feedback::post(ui.ctx(), super::feedback::Tone::Warning, msg),
        }
    }
    if toggle && let Err(msg) = b.stage_delete(p) {
        b.note = Some(msg);
    }
    ui.separator();
    edit_controls(ui, b, p, rt);
    let width = ui.max_rect().width();
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        super::studio::table_buttons(ui, b);
        super::sql_ddl::button(ui, b, p, rt, width);
    });
}

fn edit_controls(ui: &mut Ui, b: &mut Browser, p: &Profile, rt: &Runtime) {
    let saving = b.saving();
    let active = b.available() && !p.protect && !b.target().protect;
    let ready = active
        && b.editor
            .as_ref()
            .is_some_and(|e| e.dirty() && e.value.len() <= crate::catalog::edit::VALUE_LIMIT);
    let find = super::sql_grid::data_id(p, b).with("find");
    let shortcuts =
        !super::sql_ddl::open(ui.ctx(), p, b) && super::database::shortcuts(ui) && b.note.is_none();
    let mut save = ui
        .add_enabled_ui(ready, |ui| {
            icon_button(
                ui,
                "cell-save",
                &crate::ui::shortcuts::Action::Save.hint(ui.ctx(), l("保存")),
                BUTTON,
            )
            .clicked()
        })
        .inner;
    let mut undo = ui
        .add_enabled_ui(active && b.dirty(), |ui| {
            icon_button(ui, "cell-undo", l("撤销修改"), BUTTON).clicked()
        })
        .inner;
    if saving {
        return;
    }
    if shortcuts && b.editor.is_some() {
        save |= crate::ui::shortcuts::Action::Save.take(ui.ctx());
        if let Some(e) = b.editor.as_mut()
            && e.inline
            && ui.data(|d| d.get_temp::<usize>(find).is_none())
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            undo = e.revert_current();
        }
    }
    if undo {
        if b.editor.as_ref().is_some_and(|e| e.added > 0) {
            b.actions = Default::default();
        }
        b.editor = None;
    } else if ready
        && save
        && let Err(msg) = b.save_cell(p, rt, ui.ctx())
    {
        b.note = Some(msg);
    }
}

pub(super) fn field_button(ui: &Ui, cell: Rect, pos: (usize, usize)) -> egui::Response {
    let rect = Rect::from_center_size(cell.right_center() - vec2(6., 0.), vec2(12., 26.));
    let more = ui.interact(
        rect,
        ui.id().with(("value-tools", pos)),
        egui::Sense::click(),
    );
    more.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), l("更多操作"))
    });
    super::paint_glyph(
        ui,
        "field-more",
        Rect::from_center_size(rect.center(), vec2(14., 14.)),
    );
    more.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(l("更多操作"))
}

// The row keeps the neutral selection. Give the current field one precise
// boundary and a faint accent, without covering a search hit or moving text.
pub(super) fn active_cell(ui: &Ui, cell: Rect, search_hit: bool) {
    let accent = theme::colors(ui).primary;
    let tint = if search_hit {
        egui::Color32::TRANSPARENT
    } else {
        accent.gamma_multiply(if ui.visuals().dark_mode { 0.14 } else { 0.10 })
    };
    ui.painter().rect(
        cell.shrink(0.75),
        3.,
        tint,
        egui::Stroke::new(1.25_f32, accent.gamma_multiply(0.82)),
        egui::StrokeKind::Inside,
    );
}

pub(super) fn inline(
    ui: &mut Ui,
    cell: Rect,
    e: &mut Editor,
    right: bool,
    info: Option<&crate::catalog::ColumnInfo>,
) -> bool {
    active_cell(ui, cell, false);
    let r = cell.shrink2(vec2(11., 1.));

    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("editor", e.position()))
            .max_rect(r)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_clip_rect(ui.clip_rect().intersect(r));
    child.visuals_mut().selection.bg_fill = theme::text_selection(ui);
    let saving = e.saving();
    let inserting = e.inserting();
    let default = inserting && e.null && !e.explicit_null;
    let hit = child.add(
        theme::embedded_edit(&mut e.value)
            .lock_focus(inserting)
            .horizontal_align(if right { Align::Max } else { Align::Min })
            .desired_width(r.width())
            .font(egui::FontId::monospace(13.))
            .hint_text(if default {
                info.filter(|i| i.default.is_some())
                    .map_or("", |i| i.hint())
            } else {
                ""
            })
            .interactive(!saving),
    );
    if inserting && !saving {
        if hit.has_focus() && ui.input(|i| i.key_pressed(Key::Tab)) {
            e.tab = Some(ui.input(|i| i.modifiers.shift));
        }
        hit.context_menu(|ui| {
            if crate::ui::theme::option(ui, !e.changed(), "DEFAULT").clicked() {
                e.revert_current();
                ui.close();
            }
            if info.is_none_or(|i| i.nullable)
                && crate::ui::theme::option(ui, e.null && e.explicit_null, "NULL").clicked()
            {
                e.null = true;
                e.explicit_null = true;
                e.value.clear();
                ui.close();
            }
            if is_text(e.field().1)
                && crate::ui::theme::option(ui, !e.null && e.value.is_empty(), "''").clicked()
            {
                e.null = false;
                e.value.clear();
                ui.close();
            }
        });
    }
    if hit.changed() {
        ui.ctx().request_repaint();
        e.null = inserting && e.value.is_empty() && info.is_some_and(|i| i.automatic);
        e.explicit_null = false;
    }
    if hit.lost_focus()
        && ui.input(|i| i.key_pressed(Key::Enter))
        && e.value.len() <= crate::catalog::edit::VALUE_LIMIT
    {
        e.inline = false;
        ui.ctx().request_repaint();
    }
    let started = std::mem::take(&mut e.focus);
    if started {
        hit.request_focus();
    }
    if !e.inline || saving {
        return false;
    }
    let more = field_button(ui, cell, e.position());
    let ty = e.field().1;
    let temporal = is_time(ty);
    let choices = info.map_or(&[][..], |i| i.choices.as_slice());
    // Multi-bit strings, binary, arrays and other structured types must open
    // the full editor. Never present a boolean shortcut for an arbitrary mask.
    let kind = base_type(ty);
    let flag = matches!(kind.as_ref(), "bool" | "boolean")
        || kind == "bit"
            && info.is_none_or(|i| {
                i.declaration.eq_ignore_ascii_case("bit")
                    || i.declaration.eq_ignore_ascii_case("bit(1)")
            });
    if choices.is_empty() && !temporal && !flag && !quick::numeric(ty) && kind != "uuid" {
        return more.clicked();
    }
    let popup = more.id.with("quick");
    let bounds = ui.ctx().content_rect();
    let above = cell.top() - bounds.top();
    let below = bounds.bottom() - cell.bottom();
    let space = (above.max(below) - 26.).max(60.);
    let nullable = !e.primary() && info.is_none_or(|i| i.nullable);
    let number = quick::numeric(ty);
    let width = if temporal {
        256.
    } else if !choices.is_empty() {
        214.
    } else if number {
        if nullable { 145. } else { 72. }
    } else {
        138.
    };
    let right = number
        || cell.left() + width + 22. > bounds.right() && cell.right() - width > bounds.left();
    let side = match (above > below, right) {
        (true, true) => egui::RectAlign::TOP_END,
        (true, false) => egui::RectAlign::TOP_START,
        (false, true) => egui::RectAlign::BOTTOM_END,
        (false, false) => egui::RectAlign::BOTTOM_START,
    };
    if started && (temporal || !choices.is_empty()) {
        egui::Popup::open_id(ui.ctx(), popup);
    }
    egui::Popup::from_toggle_button_response(&more)
        .id(popup)
        .anchor(cell)
        .align(side)
        .align_alternatives(&[])
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(theme::popup(ui).inner_margin(if number { 4 } else { 8 }))
        .gap(4.)
        .width(width)
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(4., 4.);
            if number {
                ui.horizontal(|ui| {
                    for (icon, label, inc) in [("remove-rows", "−1", false), ("add", "+1", true)]
                    {
                        if icon_button(ui, icon, label, vec2(34., 27.)).clicked() {
                            let default = info
                                .and_then(|i| i.default.as_deref())
                                .filter(|v| v.parse::<f64>().is_ok())
                                .unwrap_or("");
                            let input = if e.null && e.inserting() && !e.explicit_null {
                                default
                            } else {
                                &e.value
                            };
                            if let Some(n) = quick::step(input, inc) {
                                e.value = n;
                                e.null = false;
                                e.explicit_null = false;
                            } else {
                                super::feedback::post(
                                    ui.ctx(),
                                    super::feedback::Tone::Warning,
                                    "请先输入有效数字",
                                );
                            }
                        }
                    }
                    if nullable {
                        ui.separator();
                        if crate::ui::theme::option(
                            ui,
                            e.null && (!e.inserting() || e.explicit_null),
                            "NULL",
                        )
                        .clicked()
                        {
                            e.null = true;
                            e.explicit_null = true;
                            e.value.clear();
                        }
                    }
                });
                return;
            }
            let mut body = |ui: &mut Ui| {
                let (name, ty) = e.field();
                let mut null = e.null && (!e.inserting() || e.explicit_null);
                let was_null = null;
                let next = if !choices.is_empty() {
                    let mut next = None;
                    for option in choices {
                        let label = if option.is_empty() { "''" } else { option };
                        if ty.eq_ignore_ascii_case("set") {
                            let mut checked = e.value.split(',').any(|v| v == option);
                            if theme::checkbox(ui, &mut checked, label).changed() {
                                next = Some(
                                    choices
                                        .iter()
                                        .filter(|x| {
                                            if *x == option {
                                                checked
                                            } else {
                                                e.value.split(',').any(|v| v == *x)
                                            }
                                        })
                                        .cloned()
                                        .collect::<Vec<_>>()
                                        .join(","),
                                );
                            }
                        } else if crate::ui::theme::option(ui, !e.null && &e.value == option, label)
                            .clicked()
                        {
                            next = Some(option.clone());
                            ui.close();
                        }
                    }
                    next
                } else if temporal {
                    time_picker(ui, ty, &e.value, info, nullable.then_some(&mut null), space)
                } else {
                    ui.horizontal(|ui| fill_value(ui, name, ty, &e.value)).inner
                };
                if let Some(v) = next {
                    e.null = false;
                    e.explicit_null = false;
                    e.value = v;
                    ui.ctx().request_repaint();
                }
                if null != was_null
                    || nullable && !temporal && theme::checkbox(ui, &mut null, "NULL").changed()
                {
                    e.null = null;
                    e.explicit_null = null;
                    e.value.clear();
                }
            };
            if choices.is_empty() {
                body(ui);
            } else {
                egui::ScrollArea::vertical()
                    .max_height(space)
                    .auto_shrink([false, true])
                    .show(ui, body);
            }
        });
    false
}
mod quick;
pub(super) use quick::{base_type, is_text, numeric};
use quick::{is_time, time_picker};
pub(super) fn fill_value(ui: &mut Ui, name: &str, ty: &str, value: &str) -> Option<String> {
    let raw = ty;
    let kind = base_type(ty);
    let ty = kind.as_ref();
    let mut fill = None;
    if quick::numeric(ty) {
        for (label, inc) in [("−", false), ("+", true)] {
            if ui.add_sized([50., 28.], super::plain(label)).clicked() {
                fill = quick::step(value, inc);
            }
        }
    } else if matches!(ty, "bool" | "boolean" | "bit") {
        let values = if ty == "bit" {
            ["1", "0"]
        } else {
            ["true", "false"]
        };
        for v in values {
            if secondary(ui, v) {
                fill = Some(v.to_owned());
            }
        }
    } else if is_time(ty) {
        super::theme::combo(ui.next_auto_id().with("quick-date"))
            .width(78.)
            .selected_text(l(
                if matches!(quick::base_type(ty).as_ref(), "time" | "timetz") {
                    "时间"
                } else {
                    "日期"
                },
            ))
            .show_ui(ui, |ui| {
                ui.set_width(256.);
                fill = time_picker(
                    ui,
                    raw,
                    value,
                    None,
                    None,
                    ui.ctx().content_rect().height() - 32.,
                );
            });
    } else if (ty == "uuid" || name.to_ascii_lowercase().contains("uuid")) && secondary(ui, "UUID")
    {
        let mut n = [0u8; 16];
        if getrandom::fill(&mut n).is_ok() {
            n[6] = (n[6] & 15) | 64;
            n[8] = (n[8] & 63) | 128;
            let s = format!("{:032x}", u128::from_be_bytes(n));
            fill = Some(format!(
                "{}-{}-{}-{}-{}",
                &s[..8],
                &s[8..12],
                &s[12..16],
                &s[16..20],
                &s[20..]
            ));
        }
    }
    fill
}
pub(super) fn notice(ui: &Ui, note: &mut Option<&'static str>) -> bool {
    let Some(message) = *note else {
        return false;
    };
    if matches!(message, "请先输入 SQL。" | "请在空白查询中打开 SQL 文件。") {
        super::feedback::post(ui.ctx(), super::feedback::Tone::Warning, message);
        *note = None;
        return false;
    }
    let mut close = false;
    let response = super::modal(ui.ctx(), "db-notice").show(ui.ctx(), |ui| {
        ui.set_width((ui.ctx().content_rect().width() - 56.).clamp(210., 340.));
        ui.label(l(message));
        ui.add_space(12.);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            close = super::primary(ui, l("知道了"));
        });
    });
    if close || response.should_close() {
        *note = None;
    }
    true
}
pub(super) fn poll(ui: &mut Ui, b: &mut Browser, _p: &Profile, _rt: &Runtime) -> bool {
    if let Some(msg) = b.editor.as_mut().and_then(|e| e.error.take()) {
        b.note = Some(msg);
    }
    if let Some(Err(msg)) = b.poll_action() {
        b.actions.ddl_error = Some(msg);
    }
    notice(ui, &mut b.note);
    false
}

#[cfg(test)]
mod tests {
    use super::super::database::tools;
    use super::*;
    use crate::catalog::{List, Preview};
    #[test]
    fn append_at_bottom_of_empty_and_full_tables() -> Result<(), &'static str> {
        let mut p = Profile::new("postgres");
        p.protect = false;
        for empty in [false, true] {
            let mut b = Browser::from_page(
                List {
                    tables: vec![],
                    stats: vec![],
                    index: 0,
                    more: false,
                },
                None,
                &p,
                0,
            );
            let mut v = Preview::fixture();
            if empty {
                v.rows.clear();
                v.nulls.clear();
                v.pk.clear();
            }
            let count = v.rows.len();
            v.info = vec![
                Some(crate::catalog::ColumnInfo {
                    key: None,
                    utc: false,
                    declaration: "integer".into(),
                    time_precision: None,
                    nullable: false,
                    choices: vec![],
                    default: Some("17".into()),
                    automatic: false,
                    literal: true,
                    comment: String::new(),
                });
                v.columns.len()
            ];
            b.preview = Some(v);
            b.append_row(&p)?;
            let e = b.editor.as_ref().ok_or("draft")?;
            assert_eq!(e.position().0, count);
            assert_eq!(e.value, "17");
            assert!(!e.changed() && b.dirty() && b.actions.rows.contains(&count));
            let ctx = egui::Context::default();
            crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(540., 260.))),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            if let Some(v) = &b.preview {
                                let mut grid = super::super::sql_grid::Grid::default();
                                grid.editor = b.editor.as_mut();
                                grid.actions = Some(&mut b.actions);
                                super::super::sql_grid::draw(
                                    ui,
                                    egui::ScrollArea::both(),
                                    v,
                                    &(0..count + 1).collect::<Vec<_>>(),
                                    0,
                                    &mut grid,
                                );
                            }
                        });
                    },
                );
            }
            assert!(ctx.memory(|m| m.top_modal_layer().is_none()));
            assert!(!b.editor.as_ref().ok_or("missing")?.focus);
            b.stage_delete(&p)?;
            assert!(!b.dirty() && b.actions.rows.is_empty());
        }
        Ok(())
    }
    #[test]
    fn numeric_editor_keeps_position_and_toolbar() -> Result<(), &'static str> {
        const VALUE: &str = "5571136641302528";
        let mut p = Profile::new("postgres");
        p.protect = false;
        let mut b = Browser::from_page(
            List {
                tables: vec![],
                stats: vec![],
                index: 0,
                more: false,
            },
            None,
            &p,
            0,
        );
        let mut v = Preview::fixture();
        v.rows[0][0] = VALUE.into();
        b.preview = Some(v);
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|_| "runtime")?;
        let ctx = egui::Context::default();
        let frame = |b: &mut Browser| {
            let mut top = 0.;
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(780., 480.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        tools(ui, |ui| commands(ui, b, &p, &rt));
                        let r = Rect::from_min_size(ui.cursor().min, vec2(220., 32.));
                        top = r.top();
                        if let Some(e) = b.editor.as_mut() {
                            inline(ui, r, e, true, None);
                        } else {
                            super::super::cells::cell(
                                ui,
                                r,
                                VALUE,
                                true,
                                ui.visuals().text_color(),
                                true,
                            );
                        }
                    });
                },
            );
            let pos = out
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == VALUE => Some(t.pos),
                    _ => None,
                })
                .ok_or("text missing")?;
            Ok::<_, &'static str>((top, pos))
        };
        frame(&mut b)?;
        let (before, origin) = frame(&mut b)?;
        b.edit_cell(&p, 0, 0)?;
        for _ in 0..2 {
            let (after, edit) = frame(&mut b)?;
            assert_eq!(before, after);
            assert!(origin.distance(edit) <= 1.5, "{origin:?} -> {edit:?}");
        }
        assert!(!b.dirty());
        b.editor.as_mut().ok_or("missing")?.value.push('1');
        assert!(b.dirty());
        b.editor.as_mut().ok_or("missing")?.value.pop();
        assert!(!b.dirty());
        Ok(())
    }
}
