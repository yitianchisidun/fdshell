//! One tab owns the target, the current metadata and one pending DDL operation.
use super::*;
mod grid;
use crate::ui::{self, theme::Caption as _};
use egui::{Key, Modifiers, ScrollArea, TextEdit};
use manage::{
    Column,
    schema::{self, Snapshot},
};
pub(in crate::ui) struct Sheet {
    form: Dialog,
    initial: Plan,
    section: usize,
    part: [usize; 4],
    loading: Option<Task<Snapshot>>,
    data: Snapshot,
    discard: bool,
    filter: String,
    focus_new: bool,
    cleared_name: bool,
}
impl Desktop {
    pub(super) fn open_structure(&mut self, ctx: &Context, p: Profile, mut plan: Plan) {
        let title = match (&plan.table, plan.op) {
            (Some(t), Action::Alter) => {
                if let Some((&k, _)) = self.studio.structures.iter().find(|(_, s)| {
                    s.form.p == p
                        && s.form.plan.op == Action::Alter
                        && s.form.plan.table.as_ref() == Some(t)
                }) {
                    self.focus_query(k);
                    return;
                }
                format!("{} · 结构", t.name)
            }
            (Some(t), _) => {
                plan.name = format!("{}_copy", t.name);
                plan.schema.clone_from(&t.schema);
                "复制表结构".into()
            }
            _ => "新建表".into(),
        };
        let Ok(k) = self
            .queries
            .insert(crate::query::Document::new(&p, None, title))
        else {
            return;
        };
        let initial = plan.clone();
        let form = Dialog {
            p,
            plan,
            confirm: String::new(),
            error: None,
            picker: None,
            work: None,
            tables: vec![],
            settings: None,
            choices: None,
            transfer: Default::default(),
        };
        let mut sheet = Sheet {
            form,
            initial,
            section: 0,
            part: [0; 4],
            loading: None,
            data: Default::default(),
            discard: false,
            filter: String::new(),
            focus_new: false,
            cleared_name: false,
        };
        sheet.reload(self, ctx);
        self.studio.structures.insert(k, sheet);
        self.focus_query(k);
    }
    pub(super) fn poll_structures(&mut self, ctx: &Context) {
        if let Some((id, res)) = self
            .studio
            .copy_table
            .as_mut()
            .and_then(|(id, t)| t.poll().map(|res| (*id, res)))
        {
            self.studio.copy_table = None;
            match res {
                Ok(s) => {
                    ctx.copy_text(s.finish(self.databases.get_mut(&id).map(Box::as_mut)));
                    feedback::success(ctx, "已复制表结构 SQL");
                }
                Err(msg) => feedback::post(ctx, feedback::Tone::Failure, msg),
            }
        }
        let mut done = vec![];
        for (&k, s) in &mut self.studio.structures {
            if let Some(res) = s.form.work.as_mut().and_then(Task::poll) {
                s.form.work = None;
                match res {
                    Ok(_) => done.push(k),
                    Err(e) => s.form.error = Some(e),
                }
            }
        }
        for k in done {
            let Some(mut s) = self.studio.structures.remove(&k) else {
                continue;
            };
            self.after_studio(ctx, &s.form, 0);
            let p = &s.form.p;
            let a = &s.form.plan;
            let t = if a.op == Action::Create {
                Table {
                    schema: if p.driver == "postgres" {
                        a.schema.trim().into()
                    } else {
                        p.database.clone()
                    },
                    name: a.name.trim().into(),
                    base: true,
                    comment: String::new(),
                }
            } else if let Some(mut t) = a.table.clone() {
                if a.change == 3 {
                    t.name = a.name.trim().into();
                }
                t
            } else {
                self.dismiss_query(k);
                continue;
            };
            if let Some(d) = self.queries.open.get_mut(&k) {
                d.doc.title = format!("{} · 结构", t.name);
                self.shell.tabs.invalidate_filter();
                d.doc.text.clear();
                d.refresh();
            }
            s.initial = Plan::new(Action::Alter, Some(t));
            s.section = 0;
            s.data = Default::default();
            s.reload(self, ctx);
            self.studio.structures.insert(k, s);
        }
    }
}
impl Sheet {
    pub(in crate::ui) fn writing(&self) -> bool {
        self.form.work.is_some()
    }
    fn reload(&mut self, app: &Desktop, ctx: &Context) {
        if self.initial.op == Action::Alter {
            self.initial.change = page_action(self.section);

            self.initial.baseline = None;
        }
        self.part = [0; 4];
        self.cleared_name = false;
        self.focus_new = false;
        self.form.plan = self.initial.clone();
        self.form.error = None;
        self.form.confirm.clear();
        self.filter.clear();
        self.discard = false;
        if let Some(t) = self.initial.table.clone() {
            let p = app.sql_session(&self.form.p);
            self.loading = Some(Task::start(
                &app.runtime,
                ctx,
                manage::UNKNOWN,
                async move {
                    tokio::time::timeout(
                        crate::catalog::metadata_timeout(&p, 20),
                        schema::snapshot(&p, &t),
                    )
                    .await
                    .map_err(|_| crate::catalog::TIMEOUT)?
                },
            ));
        }
    }
    pub(in crate::ui) fn dirty(&self) -> bool {
        let a = &self.form.plan;
        self.cleared_name
            || !a.parts.is_empty()
            || a.name != self.initial.name
            || a.schema != self.initial.schema
            || if a.op == Action::Alter && a.change == 6 {
                grid::from_field(a, &self.data, a.selected, &self.form.p.driver).as_ref()
                    != a.columns.first()
            } else {
                a.columns != self.initial.columns
            }
            || a.extra != self.initial.extra
            || matches!(a.change, 2 | 4 | 5 | 9..=11 | 13)
    }
    fn target(&self) -> &str {
        let a = &self.form.plan;
        if (9..=11).contains(&a.change) {
            &a.name
        } else {
            a.fields.get(a.selected).map_or("", |f| f.name.as_str())
        }
    }
    pub(in crate::ui) fn show(&mut self, app: &mut Desktop, ui: &mut Ui, k: u64) {
        if let Some(result) = self.loading.as_mut().and_then(Task::poll) {
            self.loading = None;
            match result {
                Ok(data) => {
                    let mut baseline = data.rows.clone();
                    baseline.sort();
                    self.initial.baseline = Some(baseline);
                    if self.form.p.driver == "dm" && self.form.plan.op == Action::Create {
                        self.initial.clone_ddl = Some(data.ddl.clone());
                        self.form.plan.clone_ddl.clone_from(&self.initial.clone_ddl);
                    }
                    self.form.plan.baseline.clone_from(&self.initial.baseline);
                    self.form.plan.fields = data.fields.clone();
                    self.initial.fields = data.fields.clone();
                    self.data = data;
                }
                Err(e) => self.form.error = Some(e),
            }
        }
        let ctx = ui.ctx().clone();
        let busy = self.writing() || self.loading.is_some();
        let read_only = self.form.plan.check(&self.form.p).err();
        let create = self.form.plan.op == Action::Create;
        let clone = create && self.form.plan.table.is_some();
        let ready = !busy
            && read_only.is_none()
            && (self.form.plan.table.is_none()
                || (!self.form.plan.fields.is_empty() && self.form.plan.baseline.is_some()));
        let mut apply = false;
        let mut reset = false;
        let plan = &self.form.plan;
        let validation = plan.statement(&self.form.p);
        let valid = ready
            && (clone || self.dirty())
            && validation.is_ok()
            && (!plan.destructive()
                || !self.target().is_empty() && self.form.confirm == self.target());
        ui.horizontal_wrapped(|ui| {
            if read_only.is_none() {
                ui.add_enabled_ui(valid, |ui| {
                    apply = icon_button(
                        ui,
                        "save",
                        &crate::ui::shortcuts::Action::Save.hint(ui.ctx(), l("应用")),
                        ui::TOOL_BUTTON,
                    )
                    .clicked();
                });
                if !create && self.dirty() && !busy && ui::secondary(ui, "撤销") {
                    self.form.plan = self.initial.clone();
                    self.cleared_name = false;
                    self.focus_new = false;
                    if (1..=3).contains(&self.section) {
                        self.form.plan.change = operation(self.section);
                    }
                    if self.section == 4 {
                        self.form.plan.change = 3;
                    }
                    self.form.error = None;
                    self.form.confirm.clear();
                    self.filter.clear();
                    self.discard = false;
                }
                ui.separator();
                let edit = ready && !clone && self.section != 4 && (create || !self.dirty());
                ui.add_enabled_ui(edit, |ui| {
                    if icon_button(ui, "add", l("添加"), ui::TOOL_BUTTON).clicked() {
                        self.add();
                    }
                });
                let has = if create {
                    if self.section == 0 {
                        self.form.plan.columns.len() > 1
                    } else {
                        self.section < 4
                            && self
                                .form
                                .plan
                                .parts
                                .iter()
                                .any(|v| v.change == operation(self.section))
                    }
                } else {
                    self.section == 0 && !self.form.plan.fields.is_empty()
                };
                ui.add_enabled_ui(edit && has, |ui| {
                    if icon_button(ui, "trash", l("删除"), ui::TOOL_BUTTON).clicked() {
                        self.remove();
                    }
                });
            }
            ui.add_enabled_ui(!busy, |ui| {
                reset = icon_button(ui, "reload", l("刷新并还原"), ui::TOOL_BUTTON).clicked();
            });
            ui.separator();
            let labels: &[&str] = &["字段", "索引", "外键", "触发器", "高级"];
            let mut tab = self.section;
            let width = (labels.len() as f32 * 82.).min(ui.available_width().max(180.));
            ui.allocate_ui_with_layout(
                vec2(width, 33.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| theme::segments(ui, &mut tab, labels),
            );
            if self.section != tab && !create && !self.dirty() {
                self.form.plan.change = page_action(tab);
                self.form.plan.columns.clone_from(&self.initial.columns);
            }
            self.section = tab;
            if read_only.is_some() {
                ui::readonly_mark(ui);
            }
        });
        ui.separator();
        let shortcuts = ui.is_enabled()
            && !egui::Popup::is_any_open(ui.ctx())
            && !ui.ctx().memory(|m| m.top_modal_layer().is_some());
        if shortcuts && !self.discard && valid && crate::ui::shortcuts::Action::Save.take(ui.ctx())
        {
            apply = true;
        }
        if reset {
            if self.dirty() {
                self.discard = true;
            } else {
                self.reload(app, &ctx);
            }
        }
        if self.discard {
            ui.horizontal_wrapped(|ui| {
                ui.label("放弃当前结构修改？");
                if ui::danger(ui, "还原") {
                    self.reload(app, &ctx);
                }
                if ui::secondary(ui, "取消")
                    || (shortcuts && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)))
                {
                    self.discard = false;
                }
            });
        }
        if let Some(e) = self
            .form
            .error
            .or(read_only.filter(|_| !self.form.p.protect))
        {
            ui.colored_label(theme::colors(ui).failure, l(e));
        }
        if busy {
            ui::progress_line(ui, ui.available_rect_before_wrap());
        }
        if self.loading.is_some() && self.data.fields.is_empty() {
            ui::loading_content(ui, false);
            return;
        }
        let wide = ui.available_width() >= 805.;
        let enabled = ready && !self.writing();
        if read_only.is_some() {
            self.content(ui, false);
        } else if wide {
            egui::SidePanel::right(egui::Id::new(("structure-properties", k)))
                .default_width(244.)
                .width_range(220. ..=360.)
                .show_inside(ui, |ui| self.panel(ui, enabled));
            self.content(ui, enabled);
        } else {
            ScrollArea::vertical()
                .id_salt(("structure-stack", k))
                .show(ui, |ui| {
                    ui.allocate_ui(vec2(ui.available_width(), 240.), |ui| {
                        self.content(ui, enabled)
                    });
                    ui.separator();
                    self.panel(ui, enabled);
                });
        }
        if apply
            && self.form.plan.statement(&self.form.p).is_ok()
            && (!self.form.plan.destructive()
                || (!self.target().is_empty() && self.form.confirm == self.target()))
            && (clone || self.dirty())
            && !reset
            && !self.discard
            && !app.guard_table_draft(&ctx, self.form.p.id)
        {
            if app
                .databases
                .get(&self.form.p.id)
                .is_some_and(|b| b.loading())
            {
                self.form.error = Some("请等待当前表加载完成。");
            } else {
                self.form.submit(app, &ctx);
            }
        }
        if let Some(d) = app.queries.open.get_mut(&k) {
            let dirty = self.dirty();
            if dirty != d.dirty() {
                d.doc.text = if dirty { "DDL".into() } else { String::new() };
                d.refresh();
            }
        }
    }
    fn remove(&mut self) {
        let a = &mut self.form.plan;
        if a.op == Action::Create {
            if self.section != 0 {
                let part = &mut self.part[self.section];
                if let Some((idx, _)) = a
                    .parts
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| v.change == operation(self.section))
                    .nth(*part)
                {
                    a.parts.remove(idx);
                    *part = part.saturating_sub(1);
                }
                return;
            }
            a.columns.remove(a.selected);
            a.selected = a.selected.min(a.columns.len() - 1);
        } else {
            a.change = 2;
            self.form.confirm.clear();
        }
    }
    fn add(&mut self) {
        self.focus_new = self.section == 0;
        self.form.error = None;
        self.form.confirm.clear();
        let a = &mut self.form.plan;
        if a.op == Action::Create {
            if self.section != 0 {
                let change = operation(self.section);
                self.part[self.section] = a.parts.iter().filter(|v| v.change == change).count();
                a.parts.push(schema::Part {
                    change,
                    ..Default::default()
                });
                return;
            }
            self.filter.clear();
            a.columns.push(Column::default());
            a.selected = a.columns.len() - 1;
        } else {
            a.change = operation(self.section);
            a.name.clear();
            a.columns[0] = Column::default();
            a.extra = Default::default();
            self.filter.clear();
        }
    }

    fn content(&mut self, ui: &mut Ui, enabled: bool) {
        let dirty = self.dirty();
        let p = &self.form.p;
        let a = &mut self.form.plan;
        let new = a.op == Action::Create && a.table.is_none();
        ui.horizontal_wrapped(|ui| {
            ui.caption(format!("{}  /  {}", p.name, p.database));
            if a.op == Action::Create {
                ui.add_enabled_ui(enabled, |ui| {
                    if p.driver == "postgres" {
                        ui.add(crate::ui::theme::entry(
                            crate::ui::theme::line_edit(&mut a.schema)
                                .desired_width(95.)
                                .hint_text("模式"),
                        ));
                    }
                    ui.add(crate::ui::theme::entry(
                        crate::ui::theme::line_edit(&mut a.name)
                            .desired_width(165.)
                            .hint_text("表名"),
                    ));
                });
            }
            if let Some(t) = &a.table {
                ui.strong(t.label(p.driver != "postgres"));
            }
        });
        ui.separator();
        if self.section == 4 {
            let pending = a.statement(p).ok();
            let sql = pending.as_deref().unwrap_or(&self.data.ddl);
            ui.horizontal(|ui| {
                ui.strong(if pending.is_some() {
                    "待应用 SQL"
                } else {
                    "当前定义"
                });
                if !sql.is_empty()
                    && icon_button(ui, "copy-ddl", l("复制 SQL"), ui::TOOL_BUTTON).clicked()
                {
                    ui.ctx().copy_text(sql.into());
                }
            });
            if sql.is_empty() {
                if let Some(err) = self.data.ddl_error {
                    ui.colored_label(theme::colors(ui).failure, l(err));
                } else {
                    ui.caption("填写表名和字段后预览 SQL");
                }
            } else {
                ScrollArea::vertical()
                    .id_salt("sql-preview")
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(ui::viewer::syntax_job(
                                sql,
                                "sql",
                                ui.visuals().dark_mode,
                                ui.visuals().text_color(),
                            ))
                            .wrap()
                            .selectable(true),
                        );
                    });
            }
            return;
        }
        if self.section == 0 {
            self.field_grid(ui, enabled);
        } else {
            if new {
                let section = self.section;
                ScrollArea::vertical()
                    .id_salt(("new-part", section))
                    .show(ui, |ui| {
                        let mut any = false;
                        for (i, v) in a
                            .parts
                            .iter()
                            .filter(|part| part.change == operation(section))
                            .enumerate()
                        {
                            any = true;
                            let title = if v.name.is_empty() {
                                "未命名"
                            } else {
                                &v.name
                            };
                            ui.horizontal_wrapped(|ui| {
                                crate::ui::theme::choice(ui, &mut self.part[section], i, title);
                                ui.caption(&v.extra.columns);
                                if v.extra.unique {
                                    ui.strong("UNIQUE");
                                }
                                if section == 2 {
                                    ui.label(format!(
                                        "→ {} ({})",
                                        v.extra.reference, v.extra.remote
                                    ));
                                }
                                if section == 3 {
                                    ui.label(schema::EVENTS[v.extra.event]);
                                }
                            });
                            ui.separator();
                        }
                        if !any {
                            ui.caption(
                                [
                                    "",
                                    "点击 + 添加索引",
                                    "点击 + 添加外键",
                                    "点击 + 添加触发器",
                                ][section],
                            );
                        }
                    });
                return;
            }
            let kind = self.section.to_string();
            let mut found = false;
            ScrollArea::vertical()
                .id_salt(("objects", self.section))
                .show(ui, |ui| {
                    for (_, name, definition) in self.data.rows.iter().filter(|r| r.0 == kind) {
                        found = true;
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(name);
                            if icon_button(ui, "copy-ddl", l("复制定义"), ui::TOOL_BUTTON).clicked()
                            {
                                ui.ctx().copy_text(definition.clone());
                            }
                            if enabled
                                && !dirty
                                && a.op == Action::Alter
                                && name != "PRIMARY"
                                && icon_button(ui, "trash", l("删除"), ui::TOOL_BUTTON).clicked()
                            {
                                a.change = self.section + 8;
                                a.name = name.clone();
                                self.form.confirm.clear();
                            }
                        });
                        ui.add(
                            egui::Label::new(ui::viewer::syntax_job(
                                definition,
                                "sql",
                                ui.visuals().dark_mode,
                                ui.visuals().text_color(),
                            ))
                            .wrap()
                            .selectable(true),
                        );
                        ui.separator();
                    }
                    if !found {
                        ui.caption(["", "暂无索引", "暂无外键", "暂无可见触发器"][self.section]);
                    }
                });
        }
    }
    fn panel(&mut self, ui: &mut Ui, enabled: bool) {
        let pg = self.form.p.driver == "postgres";
        let title = self.target().to_owned();
        let dirty = self.dirty();
        let d = &mut self.form;
        let driver = d.p.driver.as_str();
        let a = &mut d.plan;
        ScrollArea::vertical()
            .id_salt("attributes")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                egui::Frame::new().inner_margin(10).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 7.;
                    ui.add_enabled_ui(enabled, |ui| {
                        if a.op == Action::Create {
                            if a.table.is_some() {
                                ui.caption("仅复制结构与索引，不含数据、外键和触发器。");
                            } else if (1..=3).contains(&self.section) {
                                if let Some(part) = a
                                    .parts
                                    .iter_mut()
                                    .filter(|v| v.change == operation(self.section))
                                    .nth(self.part[self.section])
                                {
                                    object(
                                        ui,
                                        &mut part.name,
                                        part.change,
                                        &mut part.extra,
                                        driver,
                                    );
                                }
                            } else if self.section == 4 {
                                if driver == "mysql" {
                                    input(ui, "引擎", &mut a.extra.engine);
                                    input(ui, "字符集", &mut a.extra.charset);
                                    input(ui, "表注释", &mut a.extra.comment);
                                }
                                ui.caption(format!("{} 个字段", a.columns.len()));
                                if !pg && !a.parts.is_empty() {
                                    ui.caption("逐条应用，失败时已建对象会保留。");
                                }
                            } else {
                                ui.horizontal(|ui| {
                                    ui.strong(format!("字段  {}", a.selected + 1));
                                    for (up, text) in [(true, "↑"), (false, "↓")] {
                                        let next = if up {
                                            a.selected.saturating_sub(1)
                                        } else {
                                            (a.selected + 1).min(a.columns.len() - 1)
                                        };
                                        if ui
                                            .add_enabled_ui(next != a.selected, |ui| {
                                                theme::compact_option(
                                                    ui,
                                                    false,
                                                    text,
                                                    Some([28., 28.]),
                                                    false,
                                                )
                                            })
                                            .inner
                                            .on_hover_text(if up { "上移" } else { "下移" })
                                            .clicked()
                                        {
                                            a.columns.swap(a.selected, next);
                                            a.selected = next;
                                        }
                                    }
                                });
                                column(
                                    ui,
                                    &mut a.columns[a.selected],
                                    driver,
                                    false,
                                    &mut self.filter,
                                );
                            }
                        } else {
                            let ops = [
                                "添加字段",
                                "重命名字段",
                                "删除字段",
                                "重命名表",
                                "添加唯一约束",
                                "设为主键",
                                "修改类型",
                                "添加索引",
                                "添加外键",
                                "删除索引",
                                "删除外键",
                                "删除触发器",
                                "添加触发器",
                                "更改可空性",
                            ];
                            if dirty || (9..=11).contains(&a.change) {
                                ui.strong(ops[a.change]);
                            } else if self.section == 0 {
                                ui.strong("字段操作");
                                let mut action = a.change;
                                theme::combo("operation")
                                    .width(ui.available_width())
                                    .selected_text(ops[action])
                                    .show_ui(ui, |ui| {
                                        for i in [1, 6, 4, 5, 2, 0] {
                                            let known = i != 6
                                                || grid::from_field(
                                                    a, &self.data, a.selected, driver,
                                                )
                                                .is_some();
                                            ui.add_enabled_ui(known, |ui| {
                                                crate::ui::theme::choice(ui, &mut action, i, ops[i])
                                            })
                                            .response
                                            .on_disabled_hover_text(l(
                                                "请从字段列明确选择新类型。",
                                            ));
                                        }
                                    });
                                if action != a.change {
                                    self.filter.clear();
                                    d.confirm.clear();
                                    a.name.clear();
                                    a.extra = Default::default();
                                    a.change = action;
                                    a.columns[0] = if action == 6 {
                                        grid::from_field(a, &self.data, a.selected, driver)
                                            .unwrap_or_default()
                                    } else {
                                        Default::default()
                                    };
                                }
                            } else {
                                ui.strong(ops[a.change]);
                            }
                            if matches!(a.change, 1 | 2 | 4 | 5 | 6 | 13)
                                && let Some(f) = a.fields.get(a.selected)
                            {
                                ui.strong(&f.name);
                            }
                            match a.change {
                                0 | 6 => {
                                    column(
                                        ui,
                                        &mut a.columns[0],
                                        driver,
                                        a.change == 6,
                                        &mut self.filter,
                                    );
                                    if a.change == 6 && pg {
                                        ui.caption("转换前请核对字段默认值与现有数据。");
                                    }
                                }
                                1 | 3 => {
                                    input(ui, "新名称", &mut a.name);
                                    if !a.name.is_empty() {
                                        self.cleared_name = false;
                                    }
                                }
                                7 | 8 | 12 => {
                                    object(ui, &mut a.name, a.change, &mut a.extra, driver)
                                }
                                _ => {}
                            }
                            if a.destructive() {
                                ui.colored_label(
                                    theme::colors(ui).failure,
                                    format!("输入「{title}」确认"),
                                );
                                ui.add(crate::ui::theme::entry(crate::ui::theme::line_edit(
                                    &mut d.confirm,
                                )));
                            }
                        }
                    });
                    if enabled && dirty && a.statement(&d.p).is_err() {
                        ui.colored_label(
                            theme::colors(ui).warn,
                            if a.op == Action::Create && a.name.trim().is_empty() {
                                "请填写表名"
                            } else if a.op == Action::Create
                                && a.table.is_none()
                                && a.columns.iter().any(|c| c.name.trim().is_empty())
                            {
                                "请填写字段名"
                            } else {
                                "请检查名称、类型参数和约束"
                            },
                        );
                    }
                    if let Ok(sql) = a.statement(&d.p)
                        && self.section != 4
                    {
                        ui.separator();
                        ui.caption("SQL");
                        ui.add(
                            egui::Label::new(ui::viewer::syntax_job(
                                &sql,
                                "sql",
                                ui.visuals().dark_mode,
                                ui.visuals().text_color(),
                            ))
                            .wrap()
                            .selectable(true),
                        );
                    }
                });
            });
    }
}
fn input(ui: &mut Ui, title: &str, value: &mut String) {
    ui.caption(title);
    ui.add(crate::ui::theme::entry(
        crate::ui::theme::line_edit(value).desired_width(ui.available_width()),
    ));
}
fn choice(ui: &mut Ui, title: &str, index: &mut usize, options: &[&str]) {
    ui.caption(title);
    theme::combo(title)
        .width(ui.available_width())
        .selected_text(options[*index])
        .show_ui(ui, |ui| {
            for (i, s) in options.iter().enumerate() {
                crate::ui::theme::choice(ui, index, i, *s);
            }
        });
}
fn page_action(section: usize) -> usize {
    match section {
        1..=3 => operation(section),
        4 => 3,
        _ => 1,
    }
}
fn operation(section: usize) -> usize {
    [0, 7, 8, 12, 0][section]
}
fn object(ui: &mut Ui, name: &mut String, change: usize, e: &mut schema::Extra, driver: &str) {
    let pg = driver == "postgres";
    input(ui, "名称", name);
    if change == 12 {
        if pg {
            choice(ui, "时机", &mut e.timing, schema::TIMES);
        } else {
            ui.caption("BEFORE  ·  字段赋值");
        }
        choice(
            ui,
            "事件",
            &mut e.event,
            if pg {
                schema::EVENTS
            } else {
                &schema::EVENTS[..2]
            },
        );
        if pg {
            input(ui, "触发器函数", &mut e.function);
        } else {
            input(ui, "写入字段", &mut e.columns);
            input(ui, "取值字段", &mut e.remote);
        }
    } else {
        input(ui, "字段 · 逗号分隔", &mut e.columns);
        if change == 7 {
            theme::checkbox(ui, &mut e.unique, "唯一索引");
        } else {
            input(ui, "引用表 · 可含模式", &mut e.reference);
            input(ui, "引用字段", &mut e.remote);
            let rules = if driver == "dm" {
                schema::DM_RULES
            } else {
                schema::RULES
            };
            choice(ui, "删除规则", &mut e.delete, rules);
            choice(ui, "更新规则", &mut e.update, rules);
        }
    }
}
fn column(ui: &mut Ui, c: &mut Column, driver: &str, only_type: bool, filter: &mut String) {
    let pg = driver == "postgres";
    if only_type {
        ui.caption("类型");
        let ty = grid::types(driver).nth(c.kind).unwrap_or("—");
        grid::type_choice(ui, c, driver, filter, ty, true);
    }
    let ty = grid::types(driver).nth(c.kind).unwrap_or("—");
    match ty {
        "ENUM" | "SET" => {
            ui.caption("选项 · 每行一个");
            crate::ui::form_lines(ui, TextEdit::multiline(&mut c.args), 3);
        }
        "自定义类型" => input(ui, "类型名 · 可含模式", &mut c.args),
        _ => {
            if let Some(rule) = schema::parameters(driver, ty) {
                ui.caption(rule.title);
                let hint = ty
                    .split_once('(')
                    .and_then(|(_, args)| args.strip_suffix(')'))
                    .map_or_else(|| rule.hint(), str::to_owned);
                ui.add(theme::entry(
                    crate::ui::theme::line_edit(&mut c.args)
                        .desired_width(ui.available_width())
                        .hint_text(hint),
                ));
            }
        }
    }
    if pg && !schema::serial(ty) {
        theme::checkbox(ui, &mut c.array, "数组");
        if c.array {
            c.auto = false;
        }
    }
    if schema::integer(ty) {
        ui.horizontal_wrapped(|ui| {
            if driver == "mysql" {
                theme::checkbox(ui, &mut c.unsigned, "无符号");
            }
            if !only_type && !c.array {
                theme::checkbox(ui, &mut c.auto, "自增");
                if c.auto {
                    c.primary = true;
                    c.nullable = false;
                    c.default = None;
                }
            }
        });
    }
    if only_type {
        return;
    }
    if !c.auto && (!schema::serial(ty) || c.default.is_some()) {
        let mut custom = c.default.is_some();
        theme::checkbox(ui, &mut custom, "指定默认值");
        if custom {
            ui.add(crate::ui::theme::entry(crate::ui::theme::line_edit(
                c.default.get_or_insert_default(),
            )));
        } else {
            c.default = None;
        }
    }
    if !pg {
        input(ui, "注释", &mut c.comment);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_designer_tabs_and_frames() -> std::io::Result<()> {
        let ctx = Context::default();
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        for driver in ["mysql", "postgres", "dm"] {
            let mut p = Profile::new(driver);
            p.id = 1;
            p.name = "designer".into();
            p.host = "127.0.0.1".into();
            p.user = "demo".into();
            p.database = "demo".into();
            assert!(p.valid());
            p.protect = false;
            app.book.profiles = vec![p.clone()];
            app.open_structure(&ctx, p, Plan::new(Action::Create, None));
            assert!(app.studio.dialog.is_none());
            let key = app
                .queries
                .active
                .ok_or_else(|| std::io::Error::other("tab"))?;
            let s = app
                .studio
                .structures
                .get_mut(&key)
                .ok_or_else(|| std::io::Error::other("sheet"))?;
            s.form.plan.name = "new_table".into();
            s.form.plan.columns[0].name = "id".into();
            s.form.plan.columns[0].primary = true;
            for section in 1..4 {
                s.section = section;
                s.add();
                s.remove();
                assert!(s.form.plan.parts.is_empty());
            }
            let left = egui::PointerButton::Primary;
            ui::queries::tests::click_labels(
                |ui| s.field_grid(ui, true),
                &[("id", left), ("type:x", left)],
            );
            assert!(
                s.form.plan.columns[0].name.contains('x'),
                "new column accepts inline input"
            );
            ui::frame_tests::measure(&format!("designer-{driver}"), |ui, i| {
                if let Some(s) = app.studio.structures.get_mut(&key) {
                    s.section = i % 5;
                }
                ui.set_max_width(if i == 0 { 480. } else { ui.available_width() });
                app.query_page(ui, key);
            });
            assert!(app.queries.open[&key].dirty());
            let s = app
                .studio
                .structures
                .get_mut(&key)
                .ok_or_else(|| std::io::Error::other("missing sheet"))?;
            s.section = 0;
            let a = &mut s.form.plan;
            a.op = Action::Alter;
            a.change = 1;
            a.table = Some(Table {
                schema: "demo".into(),
                name: "items".into(),
                base: true,
                comment: String::new(),
            });
            a.name.clear();
            a.fields = ["first_id", "second_id"]
                .map(|name| manage::Field {
                    name: name.into(),
                    ty: "int8".into(),
                    nullable: false,
                    generated: false,
                })
                .to_vec();
            s.initial = a.clone();
            ui::queries::tests::click_labels(
                |ui| s.field_grid(ui, true),
                &[("second_id", left), ("type:x", left), ("first_id", left)],
            );
            assert_eq!(s.form.plan.selected, 1);
            assert_eq!(s.form.plan.change, 1);
            assert!(s.form.plan.name.contains('x'));
            assert!(s.form.plan.statement(&s.form.p).is_ok());
            s.form.plan = s.initial.clone();
            s.add();
            ui::queries::tests::click_labels(|ui| s.field_grid(ui, true), &[("type:extra", left)]);
            assert_eq!(s.form.plan.columns[0].name, "extra");
            assert!(s.form.plan.statement(&s.form.p).is_ok());
            app.dismiss_query(key);
            assert!(app.studio.structures.is_empty());
        }
        Ok(())
    }
}
