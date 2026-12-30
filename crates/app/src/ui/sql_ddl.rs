//! A table-scoped definition preview. Its area never participates in grid layout.
use super::shortcuts::Action;
use super::{Profile, egui, icon_button, localize as l, sql_grid, theme, viewer};
use crate::catalog::Browser;
use crate::files::find::Hits;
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
            if let Some(sql) = &b.actions.ddl {
                let title = b
                    .preview
                    .as_ref()
                    .map(|v| v.table.label(p.driver == "mysql"))
                    .unwrap_or_default();
                preview(
                    ui,
                    key,
                    &title,
                    &sql.sql,
                    Some(&sql.offsets),
                    max_height + 24.,
                );
            } else {
                egui::Frame::new().inner_margin(12).show(ui, |ui| {
                    if let Some(msg) = b.actions.ddl_error {
                        ui.colored_label(theme::colors(ui).failure, l(msg));
                    } else {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), 32.),
                            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                            super::inline_loading,
                        );
                    }
                });
            }
        });
    if visible.is_some() {
        // Keep the same Escape from discarding a draft or closing the grid search.
        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    }
    if !Popup::is_id_open(ui.ctx(), key) {
        ui.data_mut(|d| d.remove::<Search>(key.with("ddl-find")));
        b.actions.dismiss_ddl();
    }
}

#[derive(Default, Clone)]
struct Search {
    query: String,
    hits: Hits,
    at: usize,
    open: bool,
    jump: bool,
}

impl Search {
    fn toolbar(&mut self, ui: &mut Ui, id: Id, title: &str, sql: &str) {
        let keys =
            ui.is_enabled() && (!Popup::is_any_open(ui.ctx()) || Popup::is_id_open(ui.ctx(), id));
        let mut focus = keys && Action::Find.take(ui.ctx());
        let mut close = self.open
            && keys
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        self.open |= focus;
        let input = id.with("ddl-input");
        let mut step = None;
        let width = ui.available_width();
        let dismiss = !self.open && Popup::is_id_open(ui.ctx(), id);
        ui.spacing_mut().item_spacing = vec2(super::theme::FIND_GAP, 0.);
        ui.horizontal(|ui| {
            ui.set_height(28.);
            if self.open {
                let n = self.hits.len;
                let count = if self.query.is_empty() {
                    String::new()
                } else if n == 0 {
                    "0".into()
                } else {
                    format!("{}/{n}", self.at + 1)
                };
                let trailing = super::theme::FIND_SLOT * 4.;
                let w = (width - trailing).clamp(48., 340.);
                ui.add_space((width - w - trailing).max(0.));
                let response = ui
                    .allocate_ui_with_layout(
                        vec2(w, 28.),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(w);
                            super::search_input(
                                ui,
                                input,
                                &mut self.query,
                                l("搜索"),
                                &count,
                                28.,
                                256,
                            )
                        },
                    )
                    .inner;
                if response.changed() {
                    // ASCII folding preserves byte positions in identifiers and UTF-8 comments.
                    self.hits = if self.query.is_empty() {
                        Hits::default()
                    } else {
                        Hits::literal(&sql.to_ascii_lowercase(), &self.query.to_ascii_lowercase())
                    };
                    self.at = 0;
                    self.jump = true;
                }
                if keys && response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    step = Some(ui.input(|i| i.modifiers.shift));
                } else if keys && Action::Previous.take(ui.ctx()) {
                    step = Some(true);
                } else if keys && Action::Next.take(ui.ctx()) {
                    step = Some(false);
                }
                step = super::search_step(ui, self.hits.len > 0).or(step);
                close |= crate::ui::close_button(ui).clicked();
                if let Some(back) = step
                    && self.hits.len > 0
                {
                    let n = self.hits.len;
                    self.at = if back {
                        (self.at + n - 1) % n
                    } else {
                        (self.at + 1) % n
                    };
                    self.jump = true;
                    focus = true;
                }
                if focus || step.is_some() {
                    response.request_focus();
                }
            } else {
                let label = (width - if dismiss { 93. } else { 62. }).max(1.);
                ui.allocate_ui_with_layout(
                    vec2(label, 28.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(label);
                        ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate());
                    },
                );
                if icon_button(
                    ui,
                    "search",
                    &Action::Find.hint(ui.ctx(), l("搜索")),
                    super::TOOL_BUTTON,
                )
                .clicked()
                {
                    self.open = true;
                    ui.memory_mut(|m| m.request_focus(input));
                    ui.ctx().request_repaint();
                }
            }
            let button = icon_button(ui, "copy-path", l("复制"), super::TOOL_BUTTON);
            #[cfg(test)]
            ui.data_mut(|d| d.insert_temp(id.with("copy-rect"), button.rect));
            if button.clicked() {
                ui.ctx().copy_text(sql.to_owned());
            }
            if dismiss && super::close_button(ui).clicked() {
                ui.close();
            }
        });
        if close {
            ui.memory_mut(|m| m.surrender_focus(input));
            *self = Self::default();
        }
        if close || self.jump {
            ui.ctx().request_repaint();
        }
    }

    // Paint behind the selectable label. The syntax and copied text stay intact.
    fn line(&self, ui: &mut Ui, text: &str, base: usize, jump: bool) {
        if text.is_empty() {
            ui.add_space(20.);
            return;
        }
        let job = viewer::syntax_job(
            text,
            "sql",
            ui.visuals().dark_mode,
            ui.visuals().text_color(),
        );
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        let origin = ui.next_widget_position();
        let mut byte = 0;
        let mut col = 0;
        if let Some(row) = galley.rows.first() {
            for i in self.hits.lower(base as u64)..self.hits.len {
                let Some(hit) = self.hits.get(i).map(|n| n as usize) else {
                    break;
                };
                if hit >= base + text.len() {
                    break;
                }
                let a = hit - base;
                let b = a + self.query.len();
                let (Some(before), Some(word)) = (text.get(byte..a), text.get(a..b)) else {
                    continue;
                };
                col += before.chars().count();
                let left = row.x_offset(col);
                col += word.chars().count();
                byte = b;
                let rect = egui::Rect::from_min_size(
                    origin + vec2(left, 0.),
                    vec2(row.x_offset(col) - left, 20.),
                );
                ui.painter()
                    .rect_filled(rect, 2., super::file_find::ink(ui, i == self.at));
                if jump && i == self.at {
                    ui.scroll_to_rect(rect, Some(egui::Align::Center));
                }
            }
        }
        ui.add(egui::Label::new(galley).extend().selectable(true));
    }
}

pub(super) fn preview(
    ui: &mut Ui,
    id: Id,
    title: &str,
    sql: &str,
    offsets: Option<&[usize]>,
    height: f32,
) {
    let key = id.with("ddl-find");
    let mut find = ui
        .data_mut(|d| d.remove_temp::<Search>(key))
        .unwrap_or_default();
    ui.spacing_mut().item_spacing.y = 0.;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(7, 4))
        .show(ui, |ui| find.toolbar(ui, id, title, sql));
    ui.separator();
    let jump = std::mem::take(&mut find.jump);
    let target = jump
        .then(|| find.hits.get(find.at))
        .flatten()
        .map(|n| n as usize);
    let local;
    let offsets = if let Some(offsets) = offsets {
        offsets
    } else {
        local = crate::catalog::definition_lines(sql);
        &local
    };
    let room = (height - 42.).max(20.);
    let mut scroll = egui::ScrollArea::both()
        .id_salt(id.with("code"))
        .max_height(room)
        .auto_shrink([false, true]);
    if let Some(byte) = target {
        let line = offsets.partition_point(|&p| p <= byte).saturating_sub(1);
        scroll = scroll.vertical_scroll_offset((line as f32 * 20. - room * 0.45).max(0.));
    }
    scroll.show_rows(ui, 20., offsets.len() - 1, |ui, range| {
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(12, 0))
            .show(ui, |ui| {
                for row in range {
                    let text = sql[offsets[row]..offsets[row + 1]].trim_end_matches(['\r', '\n']);
                    find.line(ui, text, offsets[row], jump);
                }
            });
    });
    if find.open {
        ui.data_mut(|d| d.insert_temp(key, find));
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
                let start = rect.right_top() + vec2(-3., 54.);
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
            let shortcut = |key, modifiers| Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            let query = key.with("ddl-input");
            frame(&mut b, vec![shortcut(Key::F, Modifiers::COMMAND)]);
            assert!(ctx.memory(|m| m.has_focus(query)));
            frame(&mut b, vec![Event::Text("SAMPLE_COLUMN".to_owned())]);
            let state = || {
                ctx.data(|d| {
                    d.get_temp::<Search>(key.with("ddl-find"))
                        .map(|s| (s.at, s.hits.len))
                })
            };
            assert_eq!(state(), Some((0, lines)));
            frame(&mut b, vec![shortcut(Key::F3, Modifiers::SHIFT)]);
            assert_eq!(state(), Some((lines - 1, lines)));
            frame(&mut b, vec![shortcut(Key::Enter, Modifiers::NONE)]);
            assert_eq!(state(), Some((0, lines)));
            frame(&mut b, vec![shortcut(Key::Escape, Modifiers::NONE)]);
            assert_eq!(state(), None);
            assert!(open(&ctx, &p, &b));
            frame(&mut b, vec![]);
            let copy_rect = ctx
                .data(|d| d.get_temp::<Rect>(key.with("copy-rect")))
                .ok_or("copy button")?;
            assert!(
                (rect.right() - copy_rect.right() - (10. + theme::ICON_BUTTON)).abs() < 2.,
                "{rect:?} {copy_rect:?}"
            );
            let copy = click(&mut b, copy_rect.center());
            assert!(
                copy.platform_output
                    .commands
                    .iter()
                    .any(|c| matches!(c,egui::OutputCommand::CopyText(v) if v==&sql)),
                "copy {rect:?}"
            );
            assert!(open(&ctx, &p, &b));
            if lines > 100 {
                click(&mut b, egui::pos2(rect.right() - 18., copy_rect.center().y));
            } else {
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
            }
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
