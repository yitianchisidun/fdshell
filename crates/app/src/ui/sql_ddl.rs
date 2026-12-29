//! A table-scoped definition preview. Its area never participates in grid layout.
use super::{Profile, egui, icon_button, localize as l, sql_grid, theme, viewer};
use crate::catalog::Browser;
use egui::{Context, Id, Popup, RectAlign, Ui, vec2};
use tokio::runtime::Runtime;

fn id(p: &Profile, b: &Browser) -> Id {
    sql_grid::data_id(p, b).with("definition")
}
pub(super) fn open(ctx: &Context, p: &Profile, b: &Browser) -> bool {
    Popup::is_id_open(ctx, id(p, b))
}

pub(super) fn button(ui: &mut Ui, b: &mut Browser, p: &Profile, rt: &Runtime, bar_width: f32) {
    let key = id(p, b);
    if !b.actions.busy()
        && b.actions.ddl.is_none()
        && b.actions.ddl_error.is_none()
        && open(ui.ctx(), p, b)
    {
        // The same table may have been refreshed or parked while the area was hidden.
        Popup::close_id(ui.ctx(), key);
    }
    let was_open = open(ui.ctx(), p, b);
    let hit = ui
        .add_enabled_ui(!b.loading() && !b.saving(), |ui| {
            theme::compact_option(ui, was_open, "DDL", Some([48., 28.]), false)
        })
        .inner;
    let hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
    if hit.clicked()
        && !was_open
        && let Err(err) = b.read_ddl(rt, ui.ctx())
    {
        b.actions.ddl_error = Some(err);
    }
    let width = (bar_width.min(hit.rect.right() - ui.ctx().content_rect().left()) - 18.).max(160.);
    let space = ui.ctx().content_rect().bottom() - hit.rect.bottom();
    let max_height = (space - 42.).max(32.);
    let visible = Popup::from_toggle_button_response(&hit)
        .id(key)
        .align(RectAlign::BOTTOM_END)
        .align_alternatives(&[])
        .gap(6.)
        .frame(theme::popup(ui).inner_margin(0))
        .width(width)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(6., 2.);
            // Do not inherit the previous frame's loading or error height.
            ui.set_max_height(max_height + 24.);
            let corner = ui.cursor().min + vec2(width - 40., 6.);
            egui::Frame::new()
                .fill(crate::ui::rail_color(ui))
                .corner_radius(theme::RADIUS)
                .inner_margin(egui::Margin {
                    left: 14,
                    // Keep the scroll thumb and selectable SQL outside the copy hit box.
                    right: 46,
                    top: 12,
                    bottom: 12,
                })
                .show(ui, |ui| {
                    ui.set_width(width - 60.);
                    if let Some(sql) = &b.actions.ddl {
                        ui.set_max_height(max_height);
                        code(ui, &sql.sql, &sql.offsets, max_height);
                    } else if let Some(msg) = b.actions.ddl_error {
                        ui.colored_label(theme::colors(ui).failure, l(msg));
                    } else {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), 32.),
                            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                            super::inline_loading,
                        );
                    }
                });
            if let Some(sql) = &b.actions.ddl {
                let rect = egui::Rect::from_min_size(corner, crate::ui::TOOL_BUTTON);
                ui.painter()
                    .rect_filled(rect, theme::RADIUS, crate::ui::rail_color(ui));
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                if icon_button(&mut child, "copy-ddl", l("复制"), rect.size()).clicked() {
                    ui.ctx().copy_text(sql.sql.clone());
                }
            }
        });
    if visible.is_some() {
        // Keep the same Escape from discarding a draft or closing the grid search.
        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    }
    if !Popup::is_id_open(ui.ctx(), key) {
        b.actions.dismiss_ddl();
    }
}

fn code(ui: &mut Ui, sql: &str, offsets: &[usize], max_height: f32) {
    let scroll = egui::ScrollArea::both()
        .max_height(max_height)
        .auto_shrink([false, true]);
    let draw = |ui: &mut Ui, text: &str| {
        let job = viewer::syntax_job(
            text,
            "sql",
            ui.visuals().dark_mode,
            ui.visuals().text_color(),
        );
        ui.add(egui::Label::new(job).extend().selectable(true));
    };
    if offsets.is_empty() {
        scroll.show(ui, |ui| draw(ui, sql));
    } else {
        // Large definitions need only the visible lines. Copy still uses the full text.
        ui.spacing_mut().item_spacing.y = 0.;
        scroll.show_rows(ui, 20., offsets.len() - 1, |ui, range| {
            for row in range {
                let text = sql[offsets[row]..offsets[row + 1]].trim_end_matches(['\r', '\n']);
                if text.is_empty() {
                    ui.add_space(20.);
                } else {
                    draw(ui, text);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::{database, sql_value};
    use super::*;
    use crate::catalog::{List, Preview};
    use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect};
    #[test]
    fn sql_ddl_popover_keeps_table_and_draft() -> Result<(), &'static str> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|_| "rt")?;
        let mut p = Profile::new("postgres");
        p.protect = false;
        for (w, h, lines) in [(530., 320., 850), (1240., 740., 3)] {
            let ctx = Context::default();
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
            b.preview = Some(Preview::fixture());
            b.actions.select(4, Modifiers::NONE);
            b.edit_cell(&p, 4, 0)?;
            b.editor.as_mut().ok_or("editor")?.value = "849".into();
            let key = id(&p, &b);
            let frame = |b: &mut Browser, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(w, h))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            assert!(!sql_value::poll(ui, b, &p, &rt));
                            database::tools(ui, |ui| sql_value::commands(ui, b, &p, &rt));
                            ui.label("current table");
                        });
                    },
                )
            };
            let click = |b: &mut Browser, pos| {
                frame(b, vec![Event::PointerMoved(pos)]);
                let event = |pressed| {
                    vec![Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    }]
                };
                frame(b, event(true));
                frame(b, event(false))
            };
            let text = |out: &egui::FullOutput, name: &str| {
                out.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == name => {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
            };
            let normal = frame(&mut b, vec![]);
            let title = text(&normal, "current table").ok_or("table")?;
            let anchor = text(&normal, "DDL").ok_or("button")?;
            click(&mut b, anchor);
            assert!(open(&ctx, &p, &b) && b.actions.busy());
            // The current-thread runtime is not driven. Substitute a local read result.
            frame(&mut b, vec![]);
            b.actions.dismiss_ddl();
            let sql = format!(
                "CREATE TABLE items (\n{}id int);",
                "  sample_column varchar(64),\n".repeat(lines)
            );
            b.actions.ddl = Some(sql.clone().into());
            frame(&mut b, vec![]);
            let preview = frame(&mut b, vec![]);
            assert_eq!(text(&preview, "current table"), Some(title));
            let rect = ctx.memory(|m| m.area_rect(key)).ok_or("popover")?;
            assert!(
                rect.top() > anchor.y
                    && rect.right() <= w
                    && rect.left() >= 0.
                    && rect.bottom() < h
                    && (lines < 100 || rect.bottom() > h - 50.),
                "{rect:?}"
            );
            assert!(
                rect.width() > w.min(940.) * 0.8
                    && rect.height() > 56.
                    && (lines > 100 || rect.height() < 155.),
                "{rect:?}"
            );
            if lines > 100 {
                let first = |out: &egui::FullOutput| {
                    out.shapes.iter().any(|s| matches!(
                    &s.shape,egui::Shape::Text(t) if t.galley.text().starts_with("CREATE TABLE")
                ))
                };
                assert!(first(&preview));
                let start = rect.right_top() + vec2(-48., 19.);
                let end = start + vec2(0., 98.);
                let drag = |pos, pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                for _ in 0..8 {
                    frame(&mut b, vec![Event::PointerMoved(start)]);
                }
                frame(&mut b, vec![drag(start, true)]);
                frame(&mut b, vec![Event::PointerMoved(end)]);
                frame(&mut b, vec![drag(end, false)]);
                assert!(
                    !first(&frame(&mut b, vec![])),
                    "dragging the thumb must scroll"
                );
            }
            let copy = click(&mut b, rect.right_top() + vec2(-20., 20.));
            assert!(
                copy.platform_output
                    .commands
                    .iter()
                    .any(|c| matches!(c,egui::OutputCommand::CopyText(v) if v==&sql)),
                "copy {rect:?}"
            );
            assert!(open(&ctx, &p, &b));
            frame(
                &mut b,
                vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
            assert!(!open(&ctx, &p, &b) && b.actions.ddl.is_none());
            // Simulate a metadata error in place, then dismiss it with the same toggle.
            click(&mut b, anchor);
            b.actions.dismiss_ddl();
            b.actions.ddl_error = Some("metadata unavailable");
            frame(&mut b, vec![]);
            let error = frame(&mut b, vec![]);
            assert!(text(&error, "metadata unavailable").is_some());
            click(&mut b, anchor);
            assert!(!open(&ctx, &p, &b) && b.actions.ddl_error.is_none());
            for pos in [anchor, egui::pos2(40., h - 20.)] {
                click(&mut b, anchor);
                assert!(open(&ctx, &p, &b));
                click(&mut b, pos);
                assert!(!open(&ctx, &p, &b) && b.available());
            }
            assert!(b.actions.rows.contains(&4));
            assert_eq!(b.editor.as_ref().ok_or("lost draft")?.value, "849");
        }
        Ok(())
    }
}
