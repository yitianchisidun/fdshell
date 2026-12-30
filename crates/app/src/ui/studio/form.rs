use super::*;
use crate::ui::{self, theme::Caption as _};
use egui::{Align, Layout};
mod progress;
fn input(ui: &mut Ui, v: &mut String, title: &str) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let width = [
        "表空间名称",
        "原表空间",
        "初始大小 (MB)",
        "数据文件",
        "新名称",
        "服务器目录",
        title,
    ]
    .into_iter()
    .map(|key| {
        ui.painter()
            .layout_no_wrap(l(key).into(), font.clone(), ui.visuals().text_color())
            .size()
            .x
    })
    .fold(0.0_f32, f32::max)
    .ceil();
    let mut edit = |ui: &mut Ui| {
        ui.add_sized(
            vec2(ui.available_width(), theme::CONTROL),
            theme::entry(theme::line_edit(v)),
        );
    };
    if ui.available_width() < width + 158. {
        ui.label(l(title));
        (edit)(ui);
    } else {
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                vec2(width, theme::CONTROL),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(width);
                    ui.label(l(title));
                },
            );
            (edit)(ui);
        });
    }
}
impl Dialog {
    fn poll_form(&mut self, ctx: &Context) {
        if let Some(result) = self.transfer.review.as_mut().and_then(Task::poll) {
            self.transfer.review = None;
            self.transfer.confirm.clear();
            match result {
                Ok(mapping) => self.plan.mapping = Some(mapping),
                Err(e) => {
                    feedback::post(ctx, feedback::Tone::Failure, "检查失败");
                    self.error = Some(e);
                }
            }
        }
        if let Some(res) = self.settings.as_mut().and_then(Task::poll) {
            self.settings = None;
            match res {
                Ok(settings) => self.plan.properties = Some(settings),
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(r) = self.choices.as_mut().and_then(Task::poll) {
            self.choices = None;
            match r {
                Ok(b) => {
                    self.transfer.chosen = initial_selection(self.plan.table.take().as_ref(), &b);
                    self.tables = b;
                }
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(rx) = &mut self.picker {
            match rx.try_recv() {
                Ok(path) => {
                    self.plan.path = path.and_then(|v| v.into_iter().next());
                    self.picker = None;
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
                Err(_) => {
                    self.error = Some("无法选择文件。");
                    self.picker = None;
                }
            }
        }
    }
    pub(super) fn show(&mut self, app: &mut Desktop, ctx: &Context) -> bool {
        self.poll_form(ctx);
        let mut run = false;
        let mut cancel = false;
        let op = self.plan.op;
        let title = op.title();
        let reviewing = self.transfer.review.is_some();
        let preflight = op == Action::Migrate && self.plan.mapping.is_none();
        let busy = reviewing
            || self.settings.is_some()
            || self.work.is_some()
            || self.choices.is_some()
            || self.picker.is_some();
        let response = ui::modal(ctx, "database-operation").show(ctx, |ui| {
            let select = op.sync() || op == Action::Export;
            let empty = select && self.tables.is_empty() && self.choices.is_none();
            let limit = if op.sync() { 738. } else { 578. };
            ui.set_width((ctx.content_rect().width() - 64.).clamp(245., limit));
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            let mut switching = false;
            if busy && (self.work.is_some() || reviewing) && let Some(status) = self.plan.meter.snapshot() {
                cancel = progress::show(ui, &self.p, &self.plan, &status, reviewing);
                return;
            }
            if op.sync() {
                ui.horizontal(|ui| {
                    ui::glyph(
                        ui,
                        if op == Action::Migrate {
                            "transfer"
                        } else if op == Action::SyncData {
                            "sync-data"
                        } else {
                            "sync-schema"
                        },
                        20.,
                    );
                    crate::ui::theme::dialog_heading(ui, l(title));
                    switching = self.migration_source(ui, app, busy);
                });
            } else {
                crate::ui::theme::dialog_heading(ui, l(title));
            }
            if switching {
                self.source_form(ui, app);
                return;
            }
            let mut path = if op == Action::Migrate {
                format!("{}  /  {}", self.p.label(), self.p.name)
            } else {
                self.p.name.clone()
            };
            if !self.p.database.is_empty() {
                path.push_str("  /  ");
                path.push_str(&self.p.database);
            }
            if let Some(t) = &self.plan.table
                && !op.sync()
                && op != Action::Export
            {
                path.push_str("  /  ");
                path.push_str(&t.label(self.p.driver != "postgres"));
            }
            ui.add(
                egui::Label::new(
                    egui::RichText::new(path)
                        .size(theme::CAPTION)
                        .color(theme::colors(ui).muted),
                )
                .wrap(),
            );
            ui.separator();
            let compact = op.sync() && ui.available_width() < transfer::SPLIT;
            let selecting = compact && !self.transfer.target_step && self.plan.mapping.is_none();
            let max_height = (ctx.content_rect().height() - 174.).max(90.);
            if self.choices.is_some() {
                let width = ui.available_width();
                let desired: f32 = if op.sync() && !compact { 330. } else { 424. };
                let (r, _) = ui.allocate_exact_size(
                    vec2(width, desired.min(max_height)),
                    egui::Sense::hover(),
                );
                ui::loading_panel(ui, r, false);
                ui.separator();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_enabled_ui(false, |ui| {
                        ui::primary(ui, l(if selecting { "下一步" } else { op.title() }))
                    });
                    cancel = ui::secondary(ui, l("取消"));
                });
                return;
            }
            if busy {
                if self.picker.is_some() {
                    // Keep the export form in place behind the native file picker.
                    ui.disable();
                } else {
                    cancel = progress::waiting(ui, self.work.is_some());
                    return;
                }
            }
            let file = op.transfer();
            let ddl = !file;
            let mut ready = true;
            egui::ScrollArea::vertical()
                .id_salt(("operation-body", compact, selecting))
                .max_height(max_height)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    if compact && !selecting && !empty && self.plan.mapping.is_none() {
                        ui.horizontal(|ui| {
                            if ui::page_arrow(ui, true, l("上一步")) {
                                self.transfer.target_step = false;
                            }
                            ui.caption(format!(
                                "{}   {} / {}",
                                l("源表"),
                                self.transfer.chosen.len(),
                                self.tables.len()
                            ));
                        });
                    }
                    {
                        match op {
                            Action::CreateSchema => input(ui, &mut self.plan.name, "模式名称"),
                            Action::RenameSchema => {
                                ui.label(format!("{}   {}",l("模式名称"),self.plan.schema));
                                input(ui,&mut self.plan.name,"新名称");
                            }
                            Action::RenameSpace => {
                                input(ui,&mut self.plan.schema,"原表空间");
                                input(ui,&mut self.plan.name,"新名称");
                            }
                            Action::CreateSpace => {
                                input(ui,&mut self.plan.name,"表空间名称");
                                if self.p.driver=="dm" {
                                    input(ui,&mut self.plan.location,"数据文件");
                                    input(ui,&mut self.plan.size_mb,"初始大小 (MB)");
                                    ui.caption(l("填写服务器上新 .dbf 文件的绝对路径，默认不自动扩展。"));
                                } else {
                                    input(ui,&mut self.plan.location,"服务器目录");
                                    ui.caption(l("填写服务器上已有空目录的绝对路径，所有者须为数据库服务账号。"));
                                }
                            }
                            Action::EditDb => {
                                let allowed = self.plan.check(&self.p);
                                if let Some(settings) = self.plan.properties.as_mut() {
                                    let pg = self.p.driver == "postgres";
                                    let can_rename = pg
                                        && !matches!(
                                            self.p.database.to_ascii_lowercase().as_str(),
                                            "postgres" | "template0" | "template1"
                                        );
                                    if can_rename {
                                        ui.add_enabled_ui(!settings.changed(), |ui| {
                                            input(ui, &mut self.plan.name, "数据库名称");
                                        });
                                    } else if !pg {
                                        ui.caption(l(
                                            "MySQL 不支持整库改名。可新建目标库后迁移并核对数据。",
                                        ));
                                    }
                                    let renaming = self.plan.name != self.p.database;
                                    ui.add_enabled_ui(allowed.is_ok() && !renaming, |ui| {
                                        attributes(ui, settings, pg)
                                    });
                                    ready = (settings.changed() || renaming)
                                        && allowed.is_ok()
                                        && !self.plan.name.trim().is_empty();
                                } else {
                                    ready = false;
                                }
                                if let Err(msg) = allowed {
                                    ui.caption(l(msg));
                                }
                            }
                            Action::CreateDb => input(ui, &mut self.plan.name, "数据库名称"),
                            op if op.transfer() => ready = self.files(ui, app),
                            _ => {}
                        }
                    }
                    if ddl {
                        if let Ok(sql) = self.plan.statement(&self.p) {
                            ui.add_space(6.);
                            egui::Frame::new()
                                .fill(theme::colors(ui).side)
                                .corner_radius(theme::RADIUS)
                                .inner_margin(10)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(ui::viewer::syntax_job(
                                        &sql,
                                        "sql",
                                        ui.visuals().dark_mode,
                                        ui.visuals().text_color(),
                                    ));
                                });
                        } else {
                            ready = false;
                        }
                    }
                    if self.plan.renaming_database(&self.p) {
                        ui.caption(l("改名后需重新配置相关连接。输入原库名确认。"));
                        ui.add_sized(
                            vec2(ui.available_width(), theme::CONTROL),
                            theme::entry(theme::line_edit(&mut self.confirm)),
                        );
                        ready &= self.confirm == self.p.database;
                    }
                    if self.plan.destructive() {
                        let target = if op == Action::DropDb {
                            &self.p.database
                        } else if op == Action::Alter {
                            self.plan
                                .fields
                                .get(self.plan.selected)
                                .map_or("", |f| f.name.as_str())
                        } else {
                            self.plan.table.as_ref().map_or("", |t| t.name.as_str())
                        };
                        ui.colored_label(
                            theme::colors(ui).failure,
                            format!("此操作无法撤销。输入「{target}」确认。"),
                        );
                        ui.add_sized(
                            vec2(ui.available_width(), theme::CONTROL),
                            crate::ui::theme::entry(crate::ui::theme::line_edit(&mut self.confirm)),
                        );
                        ready &= !target.is_empty() && self.confirm == target;
                    }
                });
            if let Some(e) = self.error
                && !empty
            {
                ui.colored_label(theme::colors(ui).failure, l(e));
            }
            ready &= !busy && (op != Action::Alter || !self.plan.fields.is_empty());
            ui.separator();
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), theme::CONTROL),
                Layout::right_to_left(Align::Center),
                |ui| {
                    if empty {
                        if ui::primary(ui, l("重试")) {
                            self.load_tables(app, ctx);
                        }
                        cancel = ui::secondary(ui, l("取消"));
                        return;
                    }
                    if selecting {
                        if ui
                            .add_enabled_ui(!busy && !self.transfer.chosen.is_empty(), |ui| {
                                ui::primary(ui, l("下一步"))
                            })
                            .inner
                        {
                            self.transfer.target_step = true;
                        }
                        cancel = ui::secondary(ui, l("取消"));
                        return;
                    }
                    run = ui
                        .add_enabled_ui(ready, |ui| {
                            if (op == Action::SyncData && self.plan.mirror)
                                || self.plan.destructive()
                            {
                                ui::danger(ui, l(op.title()))
                            } else {
                                ui::primary(
                                    ui,
                                    l(if preflight {
                                        "预检"
                                    } else if op == Action::EditDb {
                                        "保存"
                                    } else if op == Action::Alter {
                                        "应用修改"
                                    } else {
                                        title
                                    }),
                                )
                            }
                        })
                        .inner;
                    cancel = ui::secondary(ui, l("取消"));
                },
            );
        });
        if !busy && theme::cancel_edit(&response) {
            return self.transfer.cancel_source();
        }
        if cancel {
            if self.work.is_some() && op == Action::Export {
                if !self.plan.meter.cancel() {
                    return true;
                }
                feedback::post(ctx, feedback::Tone::Warning, "已取消");
            } else if reviewing {
                self.transfer.review = None;
                feedback::post(ctx, feedback::Tone::Warning, "已取消");
                return true;
            }
            return false;
        }
        if run {
            if self.plan.renaming_database(&self.p) {
                if self.confirm != self.p.database || app.guard_table_draft(ctx, self.p.id) {
                    return true;
                }
                // Release only our idle catalog connection. Never terminate another session.
                if let Some(browser) = app
                    .databases
                    .get_mut(&self.p.id)
                    .filter(|b| b.target().same_target(&self.p))
                {
                    if !browser.available() {
                        self.error = Some("该库仍有活动连接，请先断开相关会话。");
                        return true;
                    }
                    browser.stop();
                }
            }
            return self.submit(app, ctx);
        }
        true
    }
    pub(super) fn submit(&mut self, app: &Desktop, ctx: &Context) -> bool {
        let op = self.plan.op;
        {
            let mut p = self.p.clone();
            if !app.profile(p.id).is_some_and(|base| {
                p.database.clone_from(&base.database);
                base.same_target(&p)
            }) {
                self.error = Some("连接配置已变化。");
                return true;
            }
            let p = app.sql_session(&self.p);
            self.plan.progress = Default::default();
            let mut plan = self.plan.clone();
            plan.tables = self
                .transfer
                .chosen
                .iter()
                .filter_map(|&i| self.tables.get(i).cloned())
                .collect();
            if plan.op.sync() {
                self.plan.tables.clone_from(&plan.tables);
            }
            if (plan.op.sync() || plan.op == Action::Export) && plan.tables.is_empty() {
                self.error = Some("请选择源表。");
                return true;
            }
            let preflight = op == Action::Migrate && plan.mapping.is_none();
            if plan.op.sync()
                && !plan.destination.as_ref().is_some_and(|d| {
                    !d.protect
                        && !d.database.is_empty()
                        && (preflight || d.database == self.transfer.confirm)
                })
            {
                self.error = Some("输入目标库名确认");
                return true;
            }
            if let Some(dst) = &plan.destination {
                if !app.profile(dst.id).is_some_and(|base| {
                    let mut updated = base.clone();
                    updated.database.clone_from(&dst.database);
                    updated.same_target(dst)
                }) {
                    self.error = Some("目标连接已变化。");
                    return true;
                }
                if app.guard_table_draft(ctx, dst.id) {
                    self.error = Some("请先处理目标库未保存的修改。");
                    return true;
                }
                if app.databases.get(&dst.id).is_some_and(|b| b.loading()) {
                    self.error = Some("请等待目标库加载完成。");
                    return true;
                }
            }
            // Resolve the destination independently, only after validating both profiles.
            if let Some(dst) = plan.destination.as_mut() {
                *dst = app.sql_session(dst);
            }
            self.error = None;
            self.confirm.clear();
            self.plan.meter = manage::meter::Meter::start(&plan, plan.tables.len());
            plan.meter = self.plan.meter.clone();
            if preflight {
                self.transfer.confirm.clear();
                self.transfer.review = Some(Task::start(
                    &app.runtime,
                    ctx,
                    manage::UNKNOWN,
                    async move {
                        tokio::time::timeout(
                            Duration::from_secs(120),
                            manage::migrate::review(&p, &plan),
                        )
                        .await
                        .map_err(|_| crate::catalog::TIMEOUT)?
                    },
                ));
                ctx.request_repaint();
                return true;
            }
            self.work = Some(Task::start(
                &app.runtime,
                ctx,
                manage::UNKNOWN,
                async move {
                    let seconds = if op.transfer() { 1800 } else { 30 };
                    tokio::time::timeout(Duration::from_secs(seconds), manage::execute(&p, &plan))
                        .await
                        .map_err(|_| manage::UNKNOWN)?
                },
            ));
            ctx.request_repaint();
        }
        true
    }
}

fn attributes(ui: &mut Ui, s: &mut manage::Properties, pg: bool) {
    if pg {
        egui::Grid::new("attributes")
            .spacing(vec2(18., 10.))
            .show(ui, |ui| {
                for (key, val) in [("编码", &s.original.0), ("排序规则", &s.original.1)] {
                    ui.caption(l(key));
                    ui.monospace(val);
                    ui.end_row();
                }
                ui.label(l("连接数上限"));
                ui.add(crate::ui::theme::entry(
                    crate::ui::theme::line_edit(&mut s.limit).desired_width(100.),
                ));
                ui.caption(l("−1 表示不限"));
                ui.end_row();
            });
        return;
    }
    let width = ui.available_width();
    ui.label(l("字符集"));
    theme::combo("db-charset")
        .width(width)
        .selected_text(s.options.get(s.selected).map_or(&s.original.0, |v| &v.0))
        .show_ui(ui, |ui| {
            let mut last = None;
            for (i, (name, _)) in s.options.iter().enumerate() {
                if last == Some(name) {
                    continue;
                }
                last = Some(name);
                let current = s.options.get(s.selected).is_some_and(|e| e.0 == *name);
                if crate::ui::theme::option(ui, current, name).clicked() && !current {
                    s.selected = i;
                }
            }
        });
    ui.label(l("排序规则"));
    let (charset, collation) = s
        .options
        .get(s.selected)
        .map_or((&s.original.0, &s.original.1), |v| (&v.0, &v.1));
    theme::combo("db-collation")
        .width(width)
        .selected_text(collation)
        .show_ui(ui, |ui| {
            for (i, (set, rule)) in s.options.iter().enumerate() {
                if set == charset {
                    crate::ui::theme::choice(ui, &mut s.selected, i, rule);
                }
            }
        });
}
