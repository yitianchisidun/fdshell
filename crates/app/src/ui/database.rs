//! Catalog and bounded table previews use the same database session.
use super::{Desktop, Profile, localize as l, theme};
use crate::catalog::{Browser, Request};
use crate::ui::theme::Caption as _;
use eframe::egui::{self, Align, Layout, Rect, Ui, vec2};

use super::cells::{caption, line};
use super::navigation::Filter;
use super::pager::{Total, jump};
// Show only the current bounded metadata page. Expanding a node does no I/O.
pub(super) fn tree(
    ui: &mut Ui,
    p: &Profile,
    b: &mut Browser,
    depth: super::TreeLevel,
    (selected, hide): (bool, bool),
    filter: Filter<'_>,
    query: &mut Option<super::queries::Command>,
) -> Option<Option<usize>> {
    let mut choice = None;
    let database = depth.child();
    let group = database.child();
    let title = b.target().database.clone();
    let id = ui.id().with(("search-db", &title));
    let mut open = filter.open(ui, id, !b.tree.collapsed);
    ui.horizontal(|ui| {
        database.indent(ui);
        let hit = super::branch(ui, "sql", &title, "", open, selected && b.preview.is_none());
        hit.context_menu(|ui| super::studio::db_menu(ui, p, &title, false));
        if super::navigation_click(&hit) {
            if super::arrow_clicked(&hit) {
                open = !open;
            } else {
                open = true;
                choice = Some(None);
            }
        }
    });
    if filter.active() {
        filter.set(ui, id, open);
    } else {
        b.tree.collapsed = !open;
    }
    if !open {
        return choice;
    }
    let filter = filter.below(&title);
    if p.driver == "postgres" && !b.tree.schemas.is_empty() {
        for i in 0..b.tree.schemas.len() {
            let schema = &b.tree.schemas[i];
            let current = b.tree.schema == *schema;
            if !(filter.accepts(schema) || current && filter.contents(b)) {
                continue;
            }
            if !current && super::navigation::skip_leaf(ui) {
                continue;
            }
            let schema = schema.clone();
            let schema = &schema;
            let id = ui.id().with(("search-schema", schema));
            let mut open = current && filter.open(ui, id, !b.tree.schema_closed);
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    group.indent(ui);
                    let hit = super::branch(ui, "folder", schema, "", open, current);
                    hit.context_menu(|ui| super::studio::schema_menu(ui, b.target(), schema));
                    if super::navigation_click(&hit) {
                        if current {
                            let arrow = super::arrow_clicked(&hit);
                            open = !arrow || !open;
                            if !arrow {
                                choice = Some(None);
                            }
                            if filter.active() {
                                filter.set(ui, id, open)
                            } else {
                                b.tree.schema_closed = !open;
                            }
                        } else {
                            super::studio::choose_schema(ui, b.target(), schema);
                        }
                    }
                })
            });
            if open {
                choice = groups(
                    ui,
                    p,
                    b,
                    group.child(),
                    (selected, true),
                    filter.below(schema),
                    query,
                )
                .or(choice);
            }
        }
        return choice;
    }
    groups(ui, p, b, group, (selected, hide), filter, query).or(choice)
}
fn groups(
    ui: &mut Ui,
    p: &Profile,
    b: &mut Browser,
    group: super::TreeLevel,
    (selected, hide): (bool, bool),
    filter: Filter<'_>,
    query: &mut Option<super::queries::Command>,
) -> Option<Option<usize>> {
    let title = b.target().database.clone();
    let mut choice = None;
    let enabled = b.available();
    for base in [true, false] {
        let (label, icon, open) = if base {
            ("表", "grid", !b.tree.tables_closed)
        } else {
            (super::navigation::view_label(b), "view", b.tree.views_open)
        };
        let child = filter.below(l(label));
        let matches = |t: &crate::catalog::Table| t.base == base && child.table(t);
        let count = b.page.tables.iter().filter(|t| matches(t)).count();
        if child.active() && count == 0 {
            continue;
        }
        let id = ui.id().with(("search-kind", &title, base));
        let open = filter.open(ui, id, open);
        ui.horizontal(|ui| {
            group.indent(ui);
            let hit = super::branch(ui, icon, l(label), &count.to_string(), open, false);
            hit.context_menu(|ui| {
                if base {
                    super::studio::db_menu(ui, p, &title, true)
                } else {
                    super::studio::view_menu(ui, b.target(), &b.tree.schema, None)
                }
            });
            if super::navigation_click(&hit) {
                if filter.active() {
                    filter.set(ui, id, !open);
                } else if base {
                    b.tree.tables_closed = open;
                } else {
                    b.tree.views_open = !open;
                }
            }
        });
        if !open {
            continue;
        }
        for (i, t) in b.page.tables.iter().enumerate().filter(|(_, t)| matches(t)) {
            if super::navigation::skip_leaf(ui) {
                continue;
            }
            let current = selected
                && b.preview
                    .as_ref()
                    .is_some_and(|v| v.table.name == t.name && v.table.schema == t.schema);
            ui.horizontal(|ui| {
                group.child().indent(ui);
                let rect =
                    egui::Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 28.));
                if !ui.is_rect_visible(rect) {
                    ui.allocate_space(rect.size());
                    return;
                }
                ui.add_enabled_ui(!base || enabled, |ui| {
                    let pick = ui.id().with((p.id, &t.schema, &t.name));
                    let hit = super::tree_leaf(
                        ui,
                        icon,
                        &t.label(hide || p.driver == "mysql"),
                        current || super::picked(ui, pick),
                    );
                    let open = super::navigation_click(&hit);
                    if open {
                        super::pick(ui, &hit, pick);
                    }
                    if !base {
                        hit.context_menu(|ui| {
                            super::studio::view_menu(ui, b.target(), &t.schema, Some(t))
                        });
                        if open {
                            super::studio::view_open(ui, b.target(), t);
                        }
                        return;
                    }
                    hit.context_menu(|ui| {
                        super::studio::table_menu(ui, b.target(), t);
                        if super::menu_item(ui, "new-query", l("新建查询")).clicked() {
                            *query =
                                Some(super::queries::Command::New(p.id, Some(t.clone()), true));
                            ui.close();
                        }
                    });
                    if open {
                        choice = Some(Some(i));
                    }
                });
            });
        }
    }
    super::studio::routines(ui, b, group, filter);
    choice
}
fn row_count(n: u64) -> String {
    if n < 1_000_000 {
        return n.to_string();
    }
    for (factor, suffix) in [
        (1_000_000_000_000_000_000, "E"),
        (1_000_000_000_000_000, "P"),
        (1_000_000_000_000, "T"),
        (1_000_000_000, "G"),
        (1_000_000, "M"),
    ] {
        if n >= factor {
            return format!("{:.1} {suffix}", n as f64 / factor as f64);
        }
    }
    n.to_string()
}

// Preserve access to all metadata. Narrow panes scroll rather than hide columns.
const MIN_LIST_WIDTH: f32 = 710.;
fn table_widths(width: f32) -> [f32; 6] {
    let base = [166., 122., 102., 114., 76., 130.];
    let weights = [0.30, 0.27, 0.115, 0.115, 0.07, 0.13];
    let spare = (width - base.iter().sum::<f32>()).max(0.);
    std::array::from_fn(|i| base[i] + spare * weights[i])
}

fn grid(
    ui: &mut Ui,
    b: &Browser,
    hide: bool,
    query: &mut Option<crate::catalog::Table>,
) -> Option<Request> {
    let mut choice = None;
    let ink = ui.visuals().text_color();
    let muted = ui.visuals().weak_text_color();
    let mono = super::theme::colors(ui).blue;
    let width = ui.available_width().max(MIN_LIST_WIDTH);
    let widths = table_widths(width);
    let mut left = 0.;
    let ranges = widths.map(|w| {
        let x = left;
        left += w;
        (x, w)
    });
    let cell = |r: Rect, i: usize| {
        Rect::from_min_size(r.min + vec2(ranges[i].0, 0.), vec2(ranges[i].1, r.height()))
    };
    let (header, _) = ui.allocate_exact_size(vec2(width, 35.), egui::Sense::hover());
    ui.painter().rect_filled(header, 0., super::rail_color(ui));
    for (i, name) in ["表名", "注释", "行数 ≈", "表大小 ≈", "字段数", "主键"]
        .iter()
        .enumerate()
    {
        let r = cell(header, i);
        super::sql_grid::separator(ui, r);
        super::cells::header(ui, r, l(name), muted, matches!(i, 2..=4));
    }
    line(ui, header);
    let mut count = 0;
    let term = b.filter.trim().to_lowercase();
    let selected = ui
        .id()
        .with(("selected-table", b.scope(), b.page.index, &b.current));
    for (i, t) in b.page.tables.iter().enumerate() {
        if b.current != b.filter.trim()
            && !term.is_empty()
            && ![&t.name, &t.comment, &t.schema]
                .iter()
                .any(|s| crate::search::contains(s, &term))
            && !(term.contains(['.', ' '])
                && format!("{}.{} {}", t.schema, t.name, t.comment)
                    .to_lowercase()
                    .contains(&term))
        {
            continue;
        }
        count += 1;
        let (rect, hit) = ui.allocate_exact_size(vec2(width, 36.), egui::Sense::click());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let open = super::navigation_click(&hit);
        if open {
            ui.data_mut(|d| d.insert_temp(selected, i));
        }
        super::theme::band(ui, rect, count - 1);
        super::theme::table_row(
            ui,
            rect,
            &hit,
            ui.data(|d| d.get_temp::<usize>(selected) == Some(i)),
        );
        for n in 1..widths.len() {
            super::sql_grid::separator(ui, cell(rect, n));
        }
        let mut first = cell(rect, 0);
        super::paint_glyph(
            ui,
            if t.base { "grid" } else { "view" },
            Rect::from_center_size(first.left_center() + vec2(19., 0.), vec2(15., 15.)),
        );
        first.min.x += 23.;
        caption(ui, first, &t.label(hide), true, mono);
        let comment = super::cells::cell(
            ui,
            cell(rect, 1),
            if t.comment.is_empty() {
                "—"
            } else {
                &t.comment
            },
            false,
            ink,
            false,
        );
        if comment && ui.rect_contains_pointer(cell(rect, 1)) {
            super::cells::overflow(&hit, true, &t.comment);
        }
        let stat = &b.page.stats[i];
        let number = |col, value: Option<String>| {
            super::cells::cell(
                ui,
                cell(rect, col),
                value.as_deref().unwrap_or("—"),
                true,
                if value.is_some() { ink } else { muted },
                true,
            );
        };
        number(2, stat.rows.map(row_count));
        number(3, stat.bytes.map(super::ssh::file_size));
        number(4, stat.fields.map(|n| n.to_string()));
        let pk = stat.primary.as_deref();
        let truncated = super::cells::cell(
            ui,
            cell(rect, 5),
            pk.unwrap_or(if stat.fields.is_some() && t.base {
                l("无")
            } else {
                "—"
            }),
            true,
            if pk.is_some() { ink } else { muted },
            false,
        );
        if truncated
            && ui.rect_contains_pointer(cell(rect, 5))
            && let Some(key) = pk
        {
            super::cells::overflow(&hit, true, key);
        }
        line(ui, rect);
        let hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
        if t.base {
            hit.context_menu(|ui| {
                super::studio::table_menu(ui, b.target(), t);
                if super::menu_item(ui, "new-query", l("新建查询")).clicked() {
                    *query = Some(t.clone());
                    ui.close();
                }
            });
            if open {
                choice = Some(Request::Open(i));
            }
        } else {
            hit.context_menu(|ui| super::studio::view_menu(ui, b.target(), &t.schema, Some(t)));
            if open {
                super::studio::view_open(ui, b.target(), t);
            }
        }
    }
    if count == 0 {
        ui.add_space(24.);
        ui.vertical_centered(|ui| ui.caption(l("没有匹配项")));
    }
    choice
}
pub(super) fn turn(ui: &mut Ui, previous: bool, enabled: bool) -> bool {
    ui.add_enabled_ui(enabled, |ui| {
        super::page_arrow(ui, previous, l(if previous { "上一页" } else { "下一页" }))
    })
    .inner
}
const BUTTON: egui::Vec2 = crate::ui::TOOL_BUTTON;

pub(super) fn tools(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    let bar = egui::Frame::NONE
        .inner_margin(egui::Margin::symmetric(8, super::cells::TOOL_INSET))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(4., 0.);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 30.),
                Layout::left_to_right(Align::Center),
                body,
            );
        });
    line(ui, bar.response.rect);
}

// A menu, inline picker or confirmation owns the keyboard until it closes.
pub(super) fn shortcuts(ui: &Ui) -> bool {
    ui.is_enabled()
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.ctx().memory(|m| m.top_modal_layer().is_none())
}

fn refresh_key(ui: &Ui) -> bool {
    shortcuts(ui) && super::shortcuts::Action::Refresh.take(ui.ctx())
}

fn catalog_find(ui: &mut Ui, id: egui::Id, term: &mut String, hint: &str) -> (bool, bool) {
    let keys = shortcuts(ui);
    let focus = keys && crate::ui::shortcuts::Action::Find.take(ui.ctx());
    if !focus && !ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        return (false, false);
    }
    let mut close =
        keys && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let mut enter = false;
    let width = (ui.available_width() - 44.).clamp(150., 320.);
    egui::Area::new(id)
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(ui.available_rect_before_wrap().right_top() - vec2(8., 34.))
        .movable(false)
        .show(ui.ctx(), |ui| {
            theme::find_panel(ui).show(ui, |ui| {
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        vec2(width - 38., 30.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(width - 38.);
                            let r = super::search_box(ui, term, l(hint), "", 30.);
                            enter = keys
                                && r.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if focus || enter {
                                r.request_focus();
                            }
                        },
                    );
                    close |= super::icon_button(ui, "dismiss", l("关闭"), BUTTON).clicked();
                });
            });
        });
    if close {
        term.clear();
    }
    ui.data_mut(|d| d.insert_temp(id, !close));
    (enter && !close, close)
}

fn toolbar(
    ui: &mut Ui,
    p: &Profile,
    rt: &tokio::runtime::Runtime,
    b: &mut Browser,
    new_query: &mut Option<bool>,
    index: &mut bool,
    edit: &mut bool,
) -> Option<Request> {
    let data = b.preview.is_some();
    let active = b.available();
    let mut refresh = false;
    tools(ui, |ui| {
        let query = super::icon_button(ui, "new-query", l("新建查询"), BUTTON);
        if query.clicked() {
            *new_query = Some(false);
        }
        query.context_menu(|ui| {
            if super::menu_item(ui, "new-query", l("另开查询")).clicked() {
                *new_query = Some(true);
                ui.close();
            }
        });
        if ui
            .add_enabled_ui(!b.loading(), |ui| {
                let (icon, title) = if data {
                    ("grid", "表清单")
                } else {
                    ("sql", "数据库")
                };
                super::icon_button(ui, icon, l(title), BUTTON).clicked()
            })
            .inner
        {
            if data {
                b.focus(None);
            } else {
                *index = true;
            }
        }
        if b.loading() {
            if super::icon_button(ui, "dismiss", l("取消"), BUTTON).clicked() {
                b.stop();
            }
        } else {
            refresh = ui
                .add_enabled_ui(active, |ui| {
                    super::icon_button(ui, "reload", l("刷新"), BUTTON).clicked()
                })
                .inner;
        }
        if data {
            if p.protect || b.target().protect {
                *edit =
                    super::icon_button(ui, "read-only", l("只读保护 · 编辑连接"), BUTTON).clicked();
            }
            super::sql_value::commands(ui, b, p, rt);
        } else {
            super::studio::table_group(ui, b.target());
            if !b.tree.schemas.is_empty() {
                super::theme::combo("schema-select")
                    .width(ui.available_width().clamp(78., 185.) - 24.)
                    .truncate()
                    .selected_text(if b.tree.schema.is_empty() {
                        l("全部模式")
                    } else {
                        &b.tree.schema
                    })
                    .show_ui(ui, |ui| {
                        for name in
                            std::iter::once("").chain(b.tree.schemas.iter().map(String::as_str))
                        {
                            if crate::ui::theme::option(
                                ui,
                                b.tree.schema == name,
                                if name.is_empty() {
                                    l("全部模式")
                                } else {
                                    name
                                },
                            )
                            .clicked()
                            {
                                super::studio::choose_schema(ui, b.target(), name);
                            }
                        }
                    });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                *edit = super::icon_button(ui, "rename", l("编辑连接"), BUTTON).clicked();
            });
        }
    });
    if !data && !b.loading() {
        let (enter, close) = catalog_find(
            ui,
            ui.id().with("tables-find"),
            &mut b.filter,
            "按表名或注释筛选",
        );
        refresh |= enter || (close && !b.current.is_empty());
    }
    (active && (refresh || refresh_key(ui))).then_some(if data {
        Request::Reload
    } else {
        Request::Refresh
    })
}
impl Desktop {
    pub(super) fn confirm_table_refresh(&mut self, ctx: &egui::Context) {
        let Some((b, slot)) = self
            .databases
            .values_mut()
            .find_map(|b| b.reload_prompt.map(|slot| (b, slot)))
        else {
            return;
        };
        let mut refresh = false;
        let mut cancel = false;
        let dialog = super::modal(ctx, "table-refresh").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 56.).clamp(216., 380.));
            crate::ui::theme::dialog_heading(ui, l("刷新并放弃修改？"));
            ui.add_space(6.);
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() * 0.3).clamp(60., 112.))
                .show(ui, |ui| {
                    ui.add(egui::Label::new(&b.target().name).wrap());
                    ui.add(
                        egui::Label::new(egui::RichText::new(b.title(slot, false)).monospace())
                            .wrap(),
                    );
                });
            ui.caption(l("刷新成功后，此表未保存的修改将丢失。"));
            ui.add_space(14.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                refresh = super::danger(ui, l("放弃并刷新"));
                cancel = super::secondary(ui, l("取消"));
            });
        });
        if cancel || dialog.should_close() {
            b.reload_prompt = None;
        } else if refresh {
            b.browse(
                &b.target().clone(),
                Request::ConfirmReload(slot),
                &self.runtime,
                ctx,
            );
        }
    }
    pub(super) fn database_page(&mut self, ui: &mut Ui, p: &Profile) {
        let Some(b) = self.databases.get_mut(&p.id) else {
            return;
        };
        b.refresh_invalidated(&self.runtime, ui.ctx());
        b.count_rows(&self.runtime, ui.ctx(), false);
        let hide = self.book.hide_schema || p.driver == "mysql";
        let mut new_query = None;
        let mut index = false;
        let mut edit = false;
        ui.spacing_mut().item_spacing.y = 0.;
        if super::sql_value::poll(ui, b, p, &self.runtime) {
            return;
        }
        let mut request = ui
            .push_id(("db-tools", p.id, b.scope()), |ui| {
                toolbar(
                    ui,
                    p,
                    &self.runtime,
                    b,
                    &mut new_query,
                    &mut index,
                    &mut edit,
                )
            })
            .inner;
        if index && let Some(list) = self.db_lists.get_mut(&p.id) {
            list.visible = true;
            return;
        }
        if let Some(force) = new_query {
            let table = b.preview.as_ref().map(|v| v.table.clone());
            self.new_query(p.id, table.as_ref(), force);
            return;
        }
        if edit {
            self.connection_action(ui.ctx(), p.id, super::tabs::Action::Edit);
            return;
        }
        let busy = b.loading() || b.saving();
        let content = ui.available_rect_before_wrap();
        if busy {
            super::hold_content(ui);
        }
        let active = b.available() && !b.dirty();
        let filtered = b.preview.is_none() && b.current != b.filter.trim();
        let mut query_table = None;
        let footer = if b.preview.is_none() && !b.page.more && b.page.index == 0 {
            0.
        } else {
            38.
        };
        ui.spacing_mut().item_spacing.y = 0.;
        let height = (ui.available_height() - footer).max(80.);
        let scroll = egui::ScrollArea::both()
            .id_salt((
                "sql-browser",
                p.id,
                b.scope(),
                b.preview.is_none().then_some(b.page.index),
                b.preview
                    .as_ref()
                    .map(|v| (&v.table.schema, &v.table.name, v.index, v.size)),
                b.preview.is_none().then_some(&b.current),
            ))
            .max_height(height)
            .auto_shrink([false, false]);
        if let Some(v) = &b.preview {
            let id = super::sql_grid::data_id(p, b);
            let writable = !p.protect && !b.target().protect;
            let mut find =
                super::sql_grid::find(ui, id, v, &mut b.search, &mut b.field, &mut b.matches);
            find.ansi_quotes = p.driver != "mysql";
            let height = (ui.available_height() - footer).max(32.);
            let scroll = scroll.max_height(height);
            find.viewport_height = Some(height);
            find.actions = Some(&mut b.actions);
            find.writable = writable;
            find.notes = Some(&b.scratch);
            find.editor = b.editor.as_mut();
            let count = v.rows.len() + find.editor.as_ref().map_or(0, |e| e.added);
            let rows = (0..count).collect::<Vec<_>>();
            super::sql_grid::draw(ui, scroll, v, &rows, v.index * v.size, &mut find);
            if let Some(j) = find.sort
                && active
            {
                request = Some(Request::Sort(j));
            }
            let stepping = find.stepping;
            let mut target = find.edit;
            let mut detail = find.detail;
            if let Some((r, c)) = target
                && (p.protect
                    || v.excluded[c]
                    || (r < v.rows.len()
                        && (v.pk.is_empty() || v.rows[r][c].chars().count() > 256)))
            {
                detail = target.take();
            }
            if let Some((r, c)) = detail
                && let Some((name, ty)) = v.columns.get(c)
            {
                super::studio::inspect(ui, p.id, r, c, name, ty, find.anchor);
            }
            if find.leave_editor && target.is_none() && !b.saving() {
                if !b.dirty() {
                    b.editor = None;
                } else if let Some(e) = b.editor.as_mut()
                    && e.value.len() <= crate::catalog::edit::VALUE_LIMIT
                {
                    e.inline = false;
                }
            }
            if let Some((row, col)) = target {
                if let Err(msg) = b.edit_cell(p, row, col) {
                    super::feedback::post(ui.ctx(), super::feedback::Tone::Warning, msg);
                } else if stepping && let Some(e) = b.editor.as_mut() {
                    e.reveal = true;
                    ui.ctx().request_repaint();
                }
            }
        } else if let Some(choice) = scroll
            .show(ui, |ui| grid(ui, b, hide, &mut query_table))
            .inner
            && active
        {
            request = Some(choice);
        }
        if footer > 0. {
            let y = ui.cursor().top();
            let x = ui.max_rect().x_range();
            ui.painter()
                .hline(x, y, ui.visuals().widgets.noninteractive.bg_stroke);
        }
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(12, 1))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                if let Some(v) = &b.preview {
                    let mut size = v.size;
                    let start = v.index * v.size;
                    let summary = if v.rows.is_empty() {
                        "0".to_owned()
                    } else {
                        format!(
                            "{}–{}",
                            start + usize::from(!v.rows.is_empty()),
                            start + v.rows.len()
                        )
                    };
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if turn(ui, false, active && v.more && !v.pk.is_empty()) {
                            request = Some(Request::Turn(false));
                        }
                        let total = if v.index > 0 && v.rows.is_empty() {
                            Total::Unknown
                        } else {
                            Total::rows(v.index, v.size, v.more, b.total(), b.estimate(&v.table))
                        };
                        if v.pk.is_empty() && v.more {
                            let label = total.label(v.index);
                            if b.total().is_none() && !b.counting() {
                                if ui
                                    .add_enabled(active, super::plain(label))
                                    .on_hover_text(l("统计精确总数"))
                                    .clicked()
                                {
                                    request = Some(Request::Count);
                                }
                            } else {
                                ui.caption(label)
                                    .on_hover_text(l(crate::catalog::paging::SINGLE));
                            }
                        } else {
                            let seek = ui
                                .push_id(("page-jump", p.id, b.scope()), |ui| {
                                    ui.add_enabled_ui(active, |ui| {
                                        jump(
                                            ui,
                                            v.index,
                                            total,
                                            v.more && b.total().is_none() && !b.counting(),
                                        )
                                    })
                                    .inner
                                })
                                .inner;
                            if seek.count {
                                request = Some(Request::Count);
                            } else if let Some(index) = seek.page {
                                request = Some(Request::Jump(index));
                            }
                        }
                        if turn(ui, true, active && v.index > 0) {
                            request = Some(Request::Turn(true));
                        }
                        // The combo creates its own horizontal row. Give it the same
                        // centered 28-point control box as the adjacent page arrows.
                        let (slot, _) =
                            ui.allocate_exact_size(vec2(114., 28.), egui::Sense::hover());
                        let mut picker = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(slot)
                                .layout(Layout::top_down(Align::Min)),
                        );
                        picker.spacing_mut().interact_size.y = 28.;
                        picker.add_enabled_ui(active, |ui| {
                            crate::ui::theme::combo("result-size")
                                .width(114.)
                                .selected_text(format!("{} {}", size, l("行 / 页")))
                                .show_ui(ui, |ui| {
                                    for n in crate::catalog::page_sizes(v.columns.len()) {
                                        crate::ui::theme::choice(
                                            ui,
                                            &mut size,
                                            n,
                                            format!("{} {}", n, l("行 / 页")),
                                        );
                                    }
                                });
                        });
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            if b.counting() {
                                ui.caption(format!("{summary}   ·   {}…", l("统计总行数")));
                            } else if v.pk.is_empty() && v.more {
                                ui.caption(summary)
                                    .on_hover_text(l(crate::catalog::paging::SINGLE));
                            } else {
                                ui.caption(summary);
                            }
                        });
                    });
                    if size != v.size {
                        request = Some(Request::Resize(size));
                    }
                } else {
                    if b.page.more || b.page.index > 0 {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if turn(ui, false, active && !filtered && b.page.more) {
                                request = Some(Request::Next);
                            }
                            if let Some(index) = ui
                                .add_enabled_ui(active && !filtered, |ui| {
                                    jump(
                                        ui,
                                        b.page.index,
                                        Total::remote_page(
                                            b.page.index,
                                            b.page.more,
                                            b.page.tables.is_empty(),
                                        ),
                                        false,
                                    )
                                    .page
                                })
                                .inner
                            {
                                request = Some(Request::JumpList(index));
                            }
                            if turn(ui, true, active && !filtered && b.page.index > 0) {
                                request = Some(Request::Prev);
                            }
                        });
                    }
                }
            });
        if busy {
            super::progress_line(ui, content);
        }
        if let Some(t) = query_table {
            self.new_query(p.id, Some(&t), true);
            return;
        }
        if !busy && let Some(req) = request {
            b.browse(p, req, &self.runtime, ui.ctx());
        }
    }
}

pub(super) enum Browse {
    Cancel,
    Edit,
    Open(String),
    Page(crate::catalog::directory::Cursor),
}
pub(super) fn directory(
    ui: &mut Ui,
    p: &Profile,
    page: &mut crate::catalog::directory::Page,
    busy: bool,
) -> Option<Browse> {
    let mut action = None;
    ui.spacing_mut().item_spacing.y = 0.;
    tools(ui, |ui| {
        if busy {
            if super::icon_button(ui, "dismiss", l("取消"), BUTTON).clicked() {
                action = Some(Browse::Cancel);
            }
            super::hold_content(ui);
        } else if super::icon_button(ui, "reload", l("刷新"), BUTTON).clicked() || refresh_key(ui)
        {
            action = Some(Browse::Page(Default::default()));
        }
        if page.more || page.index != 0 {
            for reverse in [true, false] {
                let next = page.step(reverse);
                if turn(ui, reverse, next.is_some()) {
                    action = next.map(Browse::Page);
                }
                if reverse
                    && let Some(index) = jump(
                        ui,
                        page.index,
                        Total::remote_page(page.index, page.more, page.rows.is_empty()),
                        false,
                    )
                    .page
                {
                    action = Some(Browse::Page(crate::catalog::directory::Cursor::jump(index)));
                }
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if super::icon_button(ui, "rename", l("编辑连接"), BUTTON).clicked() {
                action = Some(Browse::Edit);
            }
        });
    });
    if busy {
        super::progress_line(ui, ui.available_rect_before_wrap().translate(vec2(0., -2.)));
        super::hold_content(ui);
    }
    if catalog_find(
        ui,
        ui.id().with(("db-find", p.id)),
        &mut page.filter,
        "数据库名称",
    )
    .0 && !busy
        && !page.filter.is_empty()
    {
        action = Some(Browse::Open(page.filter.clone()));
    }
    let term = page.filter.to_lowercase();
    ui.spacing_mut().item_spacing.y = 0.;
    let width = ui.available_width();
    let cols = if width < 465. { 2 } else { 3 };
    let col = |r: Rect, n: usize| {
        let xs = if cols == 3 {
            [0., 0.40, 0.65, 1.]
        } else {
            [0., 0.62, 1., 1.]
        };
        Rect::from_min_max(
            r.min + vec2(width * xs[n], 0.),
            r.left_bottom() + vec2(width * xs[n + 1], 0.),
        )
    };
    let ink = ui.visuals().text_color();
    let muted = ui.visuals().weak_text_color();
    let (header, _) = ui.allocate_exact_size(vec2(width, 35.), egui::Sense::hover());
    ui.painter().rect_filled(header, 0., super::rail_color(ui));
    for (i, name) in ["数据库名称", "字符集", "文本比较规则"]
        .into_iter()
        .take(cols)
        .enumerate()
    {
        super::sql_grid::separator(ui, col(header, i));
        super::cells::header(ui, col(header, i), l(name), muted, false);
    }
    line(ui, header);
    let rows = page
        .rows
        .iter()
        .filter(|(name, _, _)| crate::search::contains(name, &term))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        ui.centered_and_justified(|ui| ui.label(l("没有匹配的数据库")));
    } else {
        egui::ScrollArea::vertical()
            .id_salt(("db-index", p.id, page.index))
            .auto_shrink([false, false])
            .show_rows(ui, 36., rows.len(), |ui, range| {
                for i in range {
                    let (name, encoding, collation) = rows[i];
                    let (rect, hit) =
                        ui.allocate_exact_size(vec2(width, 36.), egui::Sense::click());
                    let hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let pick = ui.id().with((p.id, name));
                    hit.context_menu(|ui| super::studio::db_menu(ui, p, name, false));
                    if !busy && super::navigation_click(&hit) {
                        super::pick(ui, &hit, pick);
                        action = Some(Browse::Open(name.clone()));
                    }
                    super::theme::band(ui, rect, i);
                    super::theme::table_row(ui, rect, &hit, super::picked(ui, pick));
                    for n in 1..cols {
                        super::sql_grid::separator(ui, col(rect, n));
                    }
                    let mut first = col(rect, 0);
                    super::paint_glyph(
                        ui,
                        "sql",
                        Rect::from_center_size(first.left_center() + vec2(20., 0.), vec2(16., 16.)),
                    );
                    first.min.x += 24.;
                    caption(ui, first, name, true, ink);
                    caption(ui, col(rect, 1), encoding, false, muted);
                    if cols == 3 {
                        caption(ui, col(rect, 2), collation, false, muted);
                    }
                    line(ui, rect);
                }
            });
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Browser {
        let page = crate::catalog::List {
            tables: (0..100)
                .map(|i| crate::catalog::Table {
                    schema: "public".into(),
                    name: format!("orders_{i}"),
                    base: true,
                    comment: "orders".into(),
                })
                .collect(),
            stats: vec![
                crate::catalog::Estimate {
                    rows: Some(100_000_000),
                    bytes: Some(5_870_977_024),
                    fields: Some(7),
                    primary: Some("id".into())
                };
                100
            ],
            index: 0,
            more: true,
        };
        Browser::from_page(page, None, &Profile::new("postgres"), 1)
    }
    #[test]
    fn refresh_key_belongs_to_the_foreground_layer() {
        let ctx = egui::Context::default();
        for popup in [false, true] {
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::F5,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if popup {
                        egui::Popup::open_id(ctx, ui.id().with("actions"));
                    }
                    assert_eq!(refresh_key(ui), !popup);
                    assert!(!refresh_key(ui));
                });
            });
        }
    }
    #[test]
    fn database_frames() {
        let p = Profile::new("mysql");
        let b = fixture();
        let mut page = crate::catalog::directory::Page {
            handoff: None,
            login: None,
            rows: (0..200)
                .map(|i| {
                    (
                        format!("db_{i}"),
                        "utf8mb4".into(),
                        "utf8mb4_general_ci".into(),
                    )
                })
                .collect(),
            index: 0,
            more: true,
            visible: true,
            filter: String::new(),
        };
        super::super::frame_tests::measure("databases-200", |ui, _| {
            directory(ui, &p, &mut page, false);
        });
        super::super::frame_tests::measure("tables-100", |ui, i| {
            egui::ScrollArea::both()
                .vertical_scroll_offset((i % 20) as f32 * 60.)
                .show(ui, |ui| {
                    grid(ui, &b, false, &mut None);
                });
        });
    }
    #[test]
    fn grid_balances_names_estimates_and_keys() {
        for width in [460., 500., 739., 740., 900., 1232., 1620., 2560.] {
            let cols = table_widths(width);
            let actual = width.max(MIN_LIST_WIDTH);
            assert!((cols.iter().sum::<f32>() - actual).abs() < 0.01);
            assert!(cols[2] >= 102. && cols[3] >= 114.);
            assert!(cols[0] + cols[1] <= actual * 0.57);
            assert!(cols[4] >= 76. && cols[5] >= 130.);
        }
    }
    #[test]
    fn first_click_opens_table_and_repeat_is_consumed() {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        let b = fixture();
        let pos = egui::pos2(72., 67.);
        let mut opens = Vec::new();
        for tick in 0..5 {
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if tick > 0 {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: tick % 2 == 1,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(tick as f64 * 0.05),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        if let Some(Request::Open(i)) = grid(ui, &b, false, &mut None) {
                            opens.push((tick, i));
                        }
                    });
                },
            );
        }
        assert_eq!(opens, [(2, 0)]);
    }
}
