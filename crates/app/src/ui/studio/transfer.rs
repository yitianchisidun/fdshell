//! One selector for the connection tree, table group, catalog and open table.
use super::*;
mod source;
use crate::ui::{self, theme::Caption as _};
use std::collections::BTreeSet;
#[derive(Default)]
pub(super) struct Options {
    pub chosen: BTreeSet<usize>,
    pub(super) target_step: bool,
    search: String,
    matches: Vec<usize>,
    matched_selection: usize,
    names: Vec<String>,
    database_filter: String,
    lookup: Option<Task<Vec<String>>>,
    pub(super) confirm: String,
    pub(super) review: Option<Task<manage::migrate::Blueprint>>,
    engine: usize,
    source: Option<source::Source>,
}
pub(super) fn initial_selection(source: Option<&Table>, tables: &[Table]) -> BTreeSet<usize> {
    tables
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            source
                .filter(|s| s.schema == t.schema && s.name == t.name)
                .map(|_| i)
        })
        .collect()
}
#[test]
fn selection_is_scoped_and_independent_of_comment() {
    let table = |schema: &str| Table {
        schema: schema.into(),
        name: "items".into(),
        comment: String::new(),
        base: true,
    };
    let rows = [table("public"), table("sales")];
    let mut t = table("sales");
    t.comment = "live metadata".into();
    let mut chosen = initial_selection(Some(&t), &rows);
    assert_eq!(chosen, BTreeSet::from([1]));
    chosen.insert(0);
    chosen.remove(&1);
    assert_eq!(chosen, BTreeSet::from([0]));
    assert!(initial_selection(None, &rows).is_empty());
    assert!(initial_selection(Some(&table("missing")), &rows).is_empty());
}
const ROW: f32 = 30.;
pub(super) const SPLIT: f32 = 642.;

fn section(ui: &mut Ui, icon: &str, title: &str) {
    ui::glyph(ui, icon, theme::ICON);
    ui.label(ui::bold(title, theme::BODY));
}

fn field(ui: &mut Ui, text: &mut String, hint: &str) -> egui::Response {
    let hint = ui::placeholder(ui, hint);
    ui.add_sized(
        [ui.available_width(), ROW],
        crate::ui::theme::entry(
            crate::ui::theme::line_edit(text)
                .margin(egui::Margin::symmetric(9, 0))
                .hint_text(hint),
        ),
    )
}

impl Options {
    #[cfg(test)]
    pub(super) fn looking_up(&self) -> bool {
        self.lookup.is_some()
    }
    pub(super) fn cancel_source(&mut self) -> bool {
        self.source.take().is_some()
    }

    fn choose_visible(&mut self, count: usize, selected: bool) {
        if self.search.is_empty() {
            self.choose(0..count, selected);
        } else {
            let matches = std::mem::take(&mut self.matches);
            self.choose(matches.iter().copied(), selected);
            self.matched_selection = if selected { matches.len() } else { 0 };
            self.matches = matches;
        }
    }

    fn choose(&mut self, indices: impl Iterator<Item = usize>, selected: bool) {
        for i in indices {
            if selected {
                self.chosen.insert(i);
            } else {
                self.chosen.remove(&i);
            }
        }
        self.confirm.clear();
    }
}

impl Dialog {
    pub(super) fn load_tables(&mut self, app: &Desktop, ctx: &Context) {
        let from = app.sql_session(&self.p);
        self.error = None;
        self.choices = Some(Task::start(
            &app.runtime,
            ctx,
            manage::UNKNOWN,
            async move {
                tokio::time::timeout(
                    crate::catalog::metadata_timeout(&from, 30),
                    manage::transfer::list(&from),
                )
                .await
                .map_err(|_| crate::catalog::TIMEOUT)?
            },
        ));
    }

    fn select_tables(&mut self, ui: &mut Ui, wide: bool) -> bool {
        let single_schema = self.p.driver != "postgres";
        let state = &mut self.transfer;
        let count = self.tables.len();
        ui.horizontal(|ui| {
            section(ui, "grid", l("源表"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.caption(format!("{} / {count}", state.chosen.len()));
            });
        });
        let changed = ui::search_box(ui, &mut state.search, l("搜索表"), "", ROW).changed();
        if changed {
            let q = state.search.to_lowercase();
            state.matches.clear();
            if !q.is_empty() {
                state
                    .matches
                    .extend(self.tables.iter().enumerate().filter_map(|(i, t)| {
                        t.label(single_schema)
                            .to_lowercase()
                            .contains(&q)
                            .then_some(i)
                    }));
            }
        }
        let filtered = !state.search.is_empty();
        let len = if filtered { state.matches.len() } else { count };
        let rows = if wide {
            7
        } else {
            ((ui.ctx().content_rect().height() - 310.) / ROW)
                .floor()
                .clamp(2., 6.) as usize
        };
        let height = ROW * rows.min(count) as f32;
        let mut selection_changed = false;
        egui::Frame::new()
            .stroke(egui::Stroke::new(1_f32, theme::colors(ui).line))
            .corner_radius(theme::RADIUS)
            .inner_margin(4)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.;
                if len == 0 {
                    ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
                        ui.set_min_height(height);
                        ui::empty_notice(ui, l("没有匹配项"));
                    });
                    return;
                }
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt(("transfer-list", self.p.id, &self.p.database))
                    .auto_shrink([false, false])
                    .max_height(height);
                if changed {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                let out = scroll.show_rows(ui, ROW, len, |ui, range| {
                    for index in range {
                        let i = if filtered {
                            state.matches[index]
                        } else {
                            index
                        };
                        let mut on = state.chosen.contains(&i);
                        let name = self.tables[i].label(single_schema);
                        let (rect, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), ROW),
                            egui::Sense::hover(),
                        );
                        let mut row = ui.new_child(
                            egui::UiBuilder::new()
                                .id_salt(("source-table", i))
                                .max_rect(rect.shrink2(vec2(6., 0.)))
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                        );
                        theme::band(ui, rect, index);
                        row.spacing_mut().item_spacing.x = 0.;
                        let tick = theme::checkbox(&mut row, &mut on, "");
                        let area = row.available_rect_before_wrap();
                        let hit = row
                            .interact(area, row.id().with("name"), egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        theme::surface(&row, area, &hit, Some(&tick), false, theme::RADIUS);
                        let clipped = ui::cells::cell(
                            &row,
                            area,
                            &name,
                            false,
                            theme::colors(&row).ink,
                            false,
                        );
                        ui::cells::overflow(&hit, clipped, &name);
                        hit.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::Checkbox,
                                row.is_enabled(),
                                on,
                                &name,
                            )
                        });
                        if hit.clicked() {
                            on = !on;
                        }
                        if tick.changed() || hit.clicked() {
                            state.choose(std::iter::once(i), on);
                            selection_changed = true;
                        }
                    }
                });
                ui::chrome::protect_scroll(ui.ctx(), &out);
            });
        ui.horizontal(|ui| {
            if filtered && (changed || selection_changed) {
                state.matched_selection = state
                    .matches
                    .iter()
                    .filter(|i| state.chosen.contains(i))
                    .count();
            }
            let selected = if filtered {
                state.matched_selection
            } else {
                state.chosen.len()
            };
            let all = ui
                .add_enabled_ui(selected < len, |ui| ui::secondary(ui, l("全选")))
                .inner;
            let clear = ui
                .add_enabled_ui(selected > 0, |ui| ui::secondary(ui, l("清空")))
                .inner;
            if all || clear {
                state.choose_visible(count, all);
                selection_changed = true;
            }
        });
        if selection_changed {
            self.plan.mirror = false;
            self.plan.mapping = None;
        }
        !state.chosen.is_empty()
    }
    fn destination(&mut self, ui: &mut Ui, app: &Desktop) -> bool {
        let plan = &mut self.plan;
        let state = &mut self.transfer;
        if let Some(r) = state.lookup.as_mut().and_then(Task::poll) {
            state.lookup = None;
            match r {
                Ok(names) => state.names = names,
                Err(e) => self.error = Some(e),
            }
        }
        let migration = plan.op == Action::Migrate;
        let driver = if migration {
            let options = match self.p.driver.as_str() {
                "mysql" => &[("postgres", "PostgreSQL"), ("dm", "DM8")][..],
                "postgres" => &[("mysql", "MySQL"), ("dm", "DM8")][..],
                _ => &[
                    ("mysql", "MySQL"),
                    ("postgres", "PostgreSQL"),
                    ("dm", "DM8"),
                ][..],
            };
            ui.horizontal(|ui| section(ui, "sql", l("目标类型")));
            let previous = state.engine;
            theme::segments(
                ui,
                &mut state.engine,
                &options.iter().map(|e| e.1).collect::<Vec<_>>(),
            );
            if previous != state.engine {
                state.lookup = None;
                state.names.clear();
                state.database_filter.clear();
                state.confirm.clear();
                plan.destination = None;
                plan.mapping = None;
                plan.schema = "public".into();
                self.error = None;
            }
            options[state.engine].0
        } else {
            ui.horizontal(|ui| section(ui, "sql", l("写入目标")));
            &self.p.driver
        };
        ui.spacing_mut().interact_size.y = ROW;
        let mut picked = None;
        theme::combo("sync-destination")
            .width(ui.available_width())
            .truncate()
            .selected_text(
                plan.destination
                    .as_ref()
                    .map_or(l("选择目标连接"), |p| p.name.as_str()),
            )
            .show_ui(ui, |ui| {
                for p in app.book.profiles.iter().filter(|p| p.driver == driver) {
                    let selected = plan.destination.as_ref().is_some_and(|d| d.id == p.id);
                    if ui
                        .add_enabled_ui(!p.protect, |ui| {
                            crate::ui::theme::option(
                                ui,
                                selected,
                                format!(
                                    "{}   ·   {}  {}",
                                    p.name,
                                    p.target(),
                                    if p.protect { l("只读") } else { "" }
                                ),
                            )
                        })
                        .inner
                        .clicked()
                    {
                        picked = Some(p.clone());
                    }
                }
            });
        if let Some(mut p) = picked {
            plan.mirror = false;
            state.confirm.clear();
            state.names.clear();
            state.database_filter.clear();
            self.error = None;
            let scope = app.sql_session(&p);
            p.database.clear();
            plan.destination = Some(p);
            state.lookup = Some(Task::start(
                &app.runtime,
                ui.ctx(),
                manage::UNKNOWN,
                async move {
                    tokio::time::timeout(
                        crate::catalog::metadata_timeout(&scope, 12),
                        crate::catalog::directory::matching_names(scope, String::new()),
                    )
                    .await
                    .map_err(|_| crate::catalog::TIMEOUT)?
                },
            ));
        }
        let pending = state.lookup.is_some();
        let dst = plan.destination.as_mut();
        if dst.is_none() || pending {
            ui.add_enabled_ui(false, |ui| {
                theme::combo("sync-database")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(l("选择数据库"))
                    .show_ui(ui, |_| {});
            });
            if pending {
                ui::progress_line(ui, ui.available_rect_before_wrap());
            }
        } else if let Some(dst) = dst {
            if state.names.is_empty() {
                if field(ui, &mut dst.database, l("目标数据库")).changed() {
                    state.confirm.clear();
                    plan.mirror = false;
                }
            } else {
                theme::combo("sync-database")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(if dst.database.is_empty() {
                        l("选择数据库")
                    } else {
                        dst.database.as_str()
                    })
                    .show_ui(ui, |ui| {
                        ui::search_box(
                            ui,
                            &mut state.database_filter,
                            l("搜索或输入库名"),
                            "",
                            ROW,
                        );
                        let term = state.database_filter.trim();
                        if !term.is_empty()
                            && !state.names.iter().any(|db| db == term)
                            && crate::ui::theme::option(
                                ui,
                                false,
                                format!("{}  {term}", l("使用此库")),
                            )
                            .clicked()
                        {
                            dst.database = term.to_owned();
                            plan.mirror = false;
                            state.confirm.clear();
                        }
                        let q = term.to_lowercase();
                        for db in state
                            .names
                            .iter()
                            .filter(|db| q.is_empty() || db.to_lowercase().contains(&q))
                        {
                            if crate::ui::theme::choice(ui, &mut dst.database, db.clone(), db)
                                .changed()
                            {
                                state.confirm.clear();
                                plan.mirror = false;
                            }
                        }
                    });
            }
        }
        ui.separator();
        if migration {
            if driver == "postgres" {
                ui.horizontal(|ui| {
                    ui.caption(l("目标模式"));
                    field(ui, &mut plan.schema, "public");
                });
            }
            ui.horizontal_wrapped(|ui| {
                crate::ui::theme::choice(ui, &mut plan.mode, 0, l("仅结构"));
                crate::ui::theme::choice(ui, &mut plan.mode, 2, l("结构和数据"));
            });
            ui.caption(l("仅迁移列、非空约束和主键，不覆盖已有表。"));
        } else if plan.op == Action::SyncData {
            if ui
                .add_enabled_ui(plan.destination.is_some() && !pending, |ui| {
                    theme::checkbox(ui, &mut plan.mirror, l("删除目标表中源表没有的行"))
                })
                .inner
                .changed()
            {
                state.confirm.clear();
            }
            if plan.mirror {
                ui.colored_label(theme::colors(ui).failure, l("源表为空时将清空对应目标表。"));
            }
        } else {
            ui.caption(l("补齐缺失的表、列和键，保留目标独有结构。"));
            if self.p.driver == "mysql" {
                ui.caption(l("MySQL 逐表提交，失败时已完成的变更会保留。"));
            }
        }
        ui.separator();
        let target = plan
            .destination
            .as_ref()
            .filter(|p| !pending && !p.protect && !p.database.trim().is_empty() && p.valid());
        let same = target.is_some_and(|dst| {
            dst.host.eq_ignore_ascii_case(&self.p.host)
                && dst.port == self.p.port
                && dst.database.eq_ignore_ascii_case(&self.p.database)
        });
        if same {
            ui.colored_label(theme::colors(ui).failure, l("源库和目标库相同。"));
        } else if let Some(dst) = target {
            ui.horizontal_wrapped(|ui| {
                ui.caption(&self.p.database);
                ui::glyph(ui, "next-page", 13.);
                ui.add(egui::Label::new(ui::bold(&dst.database, theme::BODY)).wrap());
            });
        }
        if migration {
            return !same
                && target.is_some()
                && (driver != "postgres" || !plan.schema.trim().is_empty());
        }
        ui.add_enabled_ui(target.is_some() && !same, |ui| {
            field(ui, &mut state.confirm, l("输入目标库名确认"));
        });
        !same && target.is_some_and(|dst| state.confirm == dst.database)
    }
    fn mapping_preview(&mut self, ui: &mut Ui) -> bool {
        let (Some(mapping), Some(dst)) = (&self.plan.mapping, &self.plan.destination) else {
            return false;
        };
        let mut back = false;
        ui.horizontal_wrapped(|ui| {
            back = ui::page_arrow(ui, true, l("上一步"));
            section(ui, &dst.driver, l("写入目标"));
            ui.label(format!("{}  /  {}", dst.name, dst.database));
            if dst.driver == "postgres" {
                ui.monospace(&self.plan.schema);
            }
            ui.caption(l(if self.plan.mode == 0 {
                "仅结构"
            } else {
                "结构和数据"
            }));
        });
        ui.caption(l("仅迁移列、非空约束和主键，不覆盖已有表。"));
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("migration-preview")
            .max_height((ui.ctx().content_rect().height() - 360.).clamp(90., 265.))
            .show_rows(ui, ROW, mapping.lines.len(), |ui, rows| {
                for i in rows {
                    let text = &mapping.lines[i];
                    let (rect, hit) = ui
                        .allocate_exact_size(vec2(ui.available_width(), ROW), egui::Sense::hover());
                    theme::band(ui, rect, i);
                    let clipped = ui::cells::cell(
                        ui,
                        rect.shrink2(vec2(6., 0.)),
                        text,
                        false,
                        theme::colors(ui).ink,
                        false,
                    );
                    ui::cells::overflow(&hit, clipped, text);
                }
            });
        ui.separator();
        if back {
            self.plan.mapping = None;
            self.transfer.confirm.clear();
            self.error = None;
            return false;
        }
        field(ui, &mut self.transfer.confirm, l("输入目标库名确认"));
        !dst.database.is_empty() && self.transfer.confirm == dst.database
    }

    pub(super) fn files(&mut self, ui: &mut Ui, app: &Desktop) -> bool {
        let op = self.plan.op;
        let export = op == Action::Export;
        if (export || op.sync()) && self.tables.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(16.);
                ui::glyph(ui, "grid", 22.);
                if let Some(error) = self.error {
                    ui.colored_label(theme::colors(ui).failure, l(error));
                } else {
                    ui.label(l("没有可用的普通表。"));
                }
                ui.add_space(16.);
            });
            return false;
        }
        if op == Action::Migrate && self.plan.mapping.is_some() {
            let ready = self.mapping_preview(ui);
            transfer_outcome(ui, &self.plan);
            return ready;
        }
        if op.sync() {
            let ready = if ui.available_width() >= SPLIT {
                ui.spacing_mut().item_spacing.x = 22.;
                ui.columns(2, |cols| {
                    for c in cols.iter_mut() {
                        c.spacing_mut().item_spacing.x = theme::GUTTER;
                    }
                    let selected = self.select_tables(&mut cols[0], true);
                    let valid = self.destination(&mut cols[1], app);
                    selected && valid
                })
            } else if self.transfer.target_step {
                self.destination(ui, app) && !self.transfer.chosen.is_empty()
            } else {
                self.select_tables(ui, false);
                false
            };
            transfer_outcome(ui, &self.plan);
            return ready;
        }
        let ready = !export || self.select_tables(ui, false);
        let plan = &mut self.plan;
        if export {
            transfer_outcome(ui, plan);
            ui.horizontal_wrapped(|ui| {
                for (i, name) in ["仅结构", "仅数据", "结构和数据"].iter().enumerate() {
                    if crate::ui::theme::choice(ui, &mut plan.mode, i, l(name)).changed() {
                        plan.json = false;
                        plan.path = None;
                    }
                }
                if plan.mode == 1 && self.transfer.chosen.len() == 1 {
                    ui.separator();
                    for (v, title) in [(false, "SQL"), (true, "JSONL")] {
                        if crate::ui::theme::choice(ui, &mut plan.json, v, title).changed() {
                            plan.path = None;
                        }
                    }
                } else if plan.json {
                    plan.path = None;
                    plan.json = false;
                }
            });
            if plan.mode != 1 {
                ui.horizontal_wrapped(|ui| {
                    for (native, name) in [(true, "原生 SQL"), (false, "应用回导")] {
                        if theme::choice(ui, &mut plan.native_ddl, native, l(name)).changed() {
                            plan.path = None;
                        }
                    }
                });
                ui.caption(l(if plan.native_ddl {
                    "导出所选表的原生定义，请用数据库工具恢复。"
                } else {
                    "仅导出应用可回导的结构，遇到不支持的定义会停止。"
                }));
            }
        }
        ui.horizontal_wrapped(|ui| {
            if ui::secondary(
                ui,
                l(if export {
                    "选择保存位置"
                } else {
                    "选择文件"
                }),
            ) {
                let pick = if export {
                    Pick::Export(if plan.json { "jsonl" } else { "sql" })
                } else {
                    Pick::Rows
                };
                match pick.open(ui.ctx().clone()) {
                    Ok(rx) => self.picker = Some(rx),
                    Err(e) => self.error = Some(e),
                }
            }
            if let Some(path) = &plan.path {
                ui.add(
                    egui::Label::new(path.file_name().unwrap_or_default().to_string_lossy())
                        .truncate(),
                )
                .on_hover_text(path.to_string_lossy());
            }
        });
        if !export {
            if plan
                .path
                .as_ref()
                .and_then(|p| p.extension())
                .is_some_and(|e| e.eq_ignore_ascii_case("sql"))
            {
                theme::checkbox(ui, &mut plan.with_ddl, l("创建表结构"));
                if plan.with_ddl && self.p.driver == "mysql" {
                    ui.caption(l("MySQL 建表会立即生效，后续失败不会撤销已建表。"));
                }
            }
            ui.caption(l("SQL 按表名导入，JSONL 按文件名或所选表追加。"));
        }
        ready && plan.path.is_some()
    }
}

fn transfer_outcome(ui: &mut Ui, plan: &Plan) {
    if let Ok(progress) = plan.progress.try_lock()
        && !progress.is_empty()
    {
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("transfer-outcome")
            .max_height(114.)
            .show_rows(ui, 22., progress.len(), |ui, rows| {
                for i in rows {
                    let (table, status) = &progress[i];
                    ui.horizontal(|ui| {
                        ui.strong(l(status));
                        ui.add(egui::Label::new(table).truncate());
                    });
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtered_actions_preserve_hidden_tables_and_revoke_confirmation() {
        let mut state = Options {
            chosen: BTreeSet::from([1, 3, 6]),
            matches: vec![2, 3, 5],
            search: "sales".into(),
            confirm: "dst".into(),
            ..Default::default()
        };
        state.choose_visible(8, false);
        assert_eq!(state.chosen, BTreeSet::from([1, 6]));
        assert!(state.confirm.is_empty());
        state.choose_visible(8, true);
        assert_eq!(state.chosen, BTreeSet::from([1, 2, 3, 5, 6]));
        state.search.clear();
        state.choose_visible(8, false);
        assert!(state.chosen.is_empty());
    }

    #[test]
    fn sync_layout_respects_width_empty_and_confirmation() -> Result<(), Box<dyn std::error::Error>>
    {
        let ctx = egui::Context::default();
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let app = Desktop::from_book(runtime, &ctx, None, Default::default(), String::new());
        let mut p = Profile::new("mysql");
        p.name = "demo".into();
        p.user = "test".into();
        p.host = "127.0.0.1".into();
        p.database = "source".into();
        let mut dst = p.clone();
        dst.protect = false;
        dst.database = "target".into();
        let mut dialog = Dialog {
            p,
            plan: Plan::new(Action::SyncSchema, None),
            confirm: String::new(),
            error: None,
            picker: None,
            work: None,
            tables: Vec::new(),
            settings: None,
            choices: None,
            transfer: Default::default(),
        };
        dialog.plan.destination = Some(dst);
        dialog.transfer.names.push("target".into());
        let draw = |d: &mut Dialog, width, events| {
            let mut ready = false;
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width, 790.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ready = d.files(ui, &app);
                    });
                },
            );
            (ready, frame)
        };
        let locate = |frame: &egui::FullOutput, text: &str| {
            frame.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
        };
        let (ready, empty) = draw(&mut dialog, 800., vec![]);
        assert!(!ready && locate(&empty, l("写入目标")).is_none());
        assert!(locate(&empty, l("没有可用的普通表。")).is_some());
        dialog.tables = (0..100)
            .map(|i| Table {
                schema: "source".into(),
                name: format!("items_{i}"),
                comment: String::new(),
                base: true,
            })
            .collect();
        dialog.transfer.chosen.insert(0);
        for (w, op) in [(360., Action::SyncSchema), (760., Action::SyncData)] {
            dialog.plan.op = op;
            assert!(!draw(&mut dialog, w, vec![]).0);
            dialog.transfer.confirm = "target".into();
            let (ready, frame) = draw(&mut dialog, w, vec![]);
            let left = locate(&frame, l("源表")).ok_or("source")?;
            if w < SPLIT {
                assert!(!ready && locate(&frame, l("写入目标")).is_none());
                dialog.transfer.target_step = true;
                let (valid, step) = draw(&mut dialog, w, vec![]);
                assert!(valid && locate(&step, l("写入目标")).is_some());
                dialog.transfer.target_step = false;
                draw(&mut dialog, w, vec![]);
            } else {
                let right = locate(&frame, l("写入目标")).ok_or("destination")?;
                assert!(ready && (left.y - right.y).abs() < 1.);
            }
            let first = locate(&frame, "items_0").ok_or("first")?;
            let pos = locate(&frame, "items_1").ok_or("second")?;
            assert!((pos.y - first.y - ROW).abs() < 1.);
            for pressed in [true, false] {
                draw(
                    &mut dialog,
                    w,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
            assert!(dialog.transfer.confirm.is_empty());
        }
        Ok(())
    }

    #[test]
    fn transfer_modal_keeps_its_position_across_frames() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::desktop_fonts());
        theme::install(&ctx);
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        let mut app = Desktop::from_book(runtime, &ctx, None, Default::default(), String::new());
        let mut p = Profile::new("mysql");
        p.database = "demo".into();
        let mut dialog = Dialog {
            p,
            plan: Plan::new(Action::SyncSchema, None),
            confirm: String::new(),
            error: None,
            picker: None,
            work: None,
            tables: (0..20)
                .map(|i| Table {
                    schema: "demo".into(),
                    name: format!("orders_{i}"),
                    comment: String::new(),
                    base: true,
                })
                .collect(),
            settings: None,
            choices: None,
            transfer: Default::default(),
        };
        for op in [
            Action::SyncSchema,
            Action::SyncData,
            Action::Export,
            Action::Migrate,
        ] {
            dialog.plan.op = op;
            for (w, h, scale) in [
                (1536., 824., 1.25),
                (1100., 600., 1.),
                (1000., 512., 1.5),
                (900., 480., 1.75),
                (640., 410., 2.),
            ] {
                ctx.set_pixels_per_point(scale);
                let mut frames = vec![];
                for n in 0..24 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(w, h))),
                        ..Default::default()
                    };
                    let frame = ctx.run(input, |ctx| {
                        assert!(dialog.show(&mut app, ctx));
                    });
                    if n >= 8 {
                        let rect = egui::AreaState::load(&ctx, egui::Id::new("database-operation"))
                            .ok_or("modal")?
                            .rect();
                        let pos = frame.shapes.iter().find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text() == "orders_0" => Some(t.pos),
                            _ => None,
                        });
                        frames.push((rect, pos));
                    }
                }
                assert!(frames[0].1.is_some());
                let center = frames[0].0.center();
                assert!((center.x - w / 2.).abs() * scale <= 1.);
                assert!((center.y - h / 2.).abs() * scale <= 1.);
                assert!(
                    frames.windows(2).all(|a| a[0] == a[1]),
                    "{} at {w}×{h}",
                    op.title()
                );
            }
        }
        Ok(())
    }
}
