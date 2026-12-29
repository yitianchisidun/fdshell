//! Definitions use a dedicated tab. The generated SQL is always visible before submission.
use super::*;
use crate::query::Draft;
use egui::{Key, Modifiers};
pub(in crate::ui) struct Editor {
    pub(super) object: Object,
    pub(super) target: Profile,
    pub(super) new: bool,
    pub(super) delete: bool,
    pub(super) error: Option<&'static str>,
    pub(super) work: Option<Task<()>>,
    read: Option<Task<String>>,
    options: Options,
    body: String,
    pub(super) confirm: bool,
    pub(super) preview: bool,
    pub(super) show_rows: bool,
    page: usize,
    rows: Option<Task<crate::catalog::Preview>>,
    load_error: Option<&'static str>,
}
impl Editor {
    pub(super) fn new(
        target: Profile,
        object: Object,
        read: Option<Task<String>>,
        delete: bool,
    ) -> Self {
        let new = read.is_none();
        let body = if new {
            object.kind.template(&target.driver).to_owned()
        } else {
            String::new()
        };
        Self {
            object,
            target,
            new,
            body,
            read,
            delete,
            error: None,
            work: None,
            options: Options::default(),
            confirm: false,
            preview: false,
            show_rows: false,
            page: 0,
            rows: None,
            load_error: None,
        }
    }
    fn quoted(&self) -> bool {
        self.target.driver != "mysql"
    }
    fn sql(&self) -> Result<String, &'static str> {
        if self.new {
            self.object
                .create_sql(self.quoted(), &self.options, &self.body)
        } else if self.body.trim().is_empty() {
            Err(manage::INVALID)
        } else {
            Ok(self.body.clone())
        }
    }
    pub(super) fn sync(&mut self, d: &mut Draft, initial: bool) {
        d.doc.text = self.sql().unwrap_or_else(|_| {
            format!(
                "{}\n{}\n{} {} {}",
                self.object.name,
                self.body,
                self.options.algorithm,
                self.options.security,
                self.options.check
            )
        });
        if initial {
            d.original.clone_from(&d.doc.text);
        }
        d.refresh();
    }
    fn name(&mut self, ui: &mut Ui) {
        ui.label(ui::bold(l("名称"), 13.));
        ui.add_sized(
            vec2(ui.available_width(), 29.),
            crate::ui::theme::entry(
                crate::ui::theme::line_edit(&mut self.object.name)
                    .hint_text(self.object.kind.keyword().to_ascii_lowercase())
                    .desired_width(f32::INFINITY)
                    .char_limit(128),
            ),
        );
    }
    fn options(&mut self, ui: &mut Ui) {
        if self.target.driver == "dm" {
            self.name(ui);
            return;
        }
        if ui.available_width() > 340. && self.object.kind == Kind::View {
            ui.spacing_mut().item_spacing.y = 6.;
            ui.columns(2, |cols| {
                self.name(&mut cols[0]);
                if !self.quoted() {
                    select(
                        &mut cols[1],
                        "算法",
                        &mut self.options.algorithm,
                        &db::ALGORITHMS,
                    );
                }
            });
            if !self.quoted() {
                ui.columns(2, |cols| {
                    select(
                        &mut cols[0],
                        "安全性",
                        &mut self.options.security,
                        &db::SECURITY,
                    );
                    select(
                        &mut cols[1],
                        "检查选项",
                        &mut self.options.check,
                        &[l("无"), "LOCAL", "CASCADED"],
                    );
                });
            } else {
                select(
                    ui,
                    "检查选项",
                    &mut self.options.check,
                    &[l("无"), "LOCAL", "CASCADED"],
                );
            }
            return;
        }
        self.name(ui);
        if self.object.kind == Kind::View {
            if !self.quoted() {
                select(ui, "算法", &mut self.options.algorithm, &db::ALGORITHMS);
                select(ui, "安全性", &mut self.options.security, &db::SECURITY);
            }
            select(
                ui,
                "检查选项",
                &mut self.options.check,
                &[l("无"), "LOCAL", "CASCADED"],
            );
        }
    }
    fn code(&mut self, ui: &mut Ui, editable: bool, d: &mut Draft) {
        egui::Frame::NONE.inner_margin(14).show(ui, |ui| {
            let size = ui.available_size();
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .id_salt(("body", self.preview))
                .show(ui, |ui| {
                    if self.preview || !editable {
                        let text = if self.preview {
                            &d.doc.text
                        } else {
                            &self.body
                        };
                        let job = ui::viewer::syntax_job(
                            text,
                            "sql",
                            ui.visuals().dark_mode,
                            theme::colors(ui).ink,
                        );
                        ui.add(egui::Label::new(job).selectable(true).extend());
                        return;
                    }
                    if self.new && self.object.kind != Kind::View {
                        let prefix = self
                            .object
                            .prefix(self.quoted(), &self.options)
                            .unwrap_or_else(|_| format!("CREATE {} …", self.object.kind.keyword()));
                        ui.label(
                            egui::RichText::new(prefix)
                                .monospace()
                                .color(theme::colors(ui).blue),
                        );
                    }
                    let mut layout = |ui: &Ui, b: &dyn egui::TextBuffer, _: f32| {
                        ui::viewer::code_layout(ui, b, "sql")
                    };
                    let edit = egui::TextEdit::multiline(&mut self.body)
                        .code_editor()
                        .frame(false)
                        .font(egui::FontId::monospace(14.))
                        .margin(egui::Margin::ZERO)
                        .min_size((size - vec2(6., 30.)).max(vec2(10., 20.)))
                        .desired_width(size.x.max(16.))
                        .char_limit(1024 * 1024)
                        .layouter(&mut layout);
                    if ui::caret::code_edit(ui, edit).response.changed() {
                        self.error = None;
                        self.sync(d, false);
                    }
                });
        });
    }
    fn view(
        &mut self,
        ui: &mut Ui,
        d: &mut Draft,
        rt: &tokio::runtime::Runtime,
        session: impl FnOnce(&Profile) -> Profile,
    ) {
        let mut reload = false;
        if let Some(reply) = self.rows.as_mut().and_then(Task::poll) {
            self.rows = None;
            match reply {
                Ok(v) => {
                    d.view = Some(crate::query::Results::new(&v));
                    d.result = Some(v);
                    self.load_error = None;
                }
                Err(msg) => {
                    self.load_error = Some(msg);
                    if let Some(v) = &d.result {
                        self.page = v.index;
                    }
                }
            }
        }
        ui::database::tools(ui, |ui| {
            if crate::ui::theme::option(ui, !self.show_rows, l("定义")).clicked() {
                self.show_rows = false;
            }
            ui.separator();
            reload = ui
                .add_enabled_ui(self.rows.is_none(), |ui| {
                    ui::icon_button(ui, "reload", l("刷新"), crate::ui::TOOL_BUTTON).clicked()
                })
                .inner;
            ui.weak(l("只读"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.rows.is_none() {
                    if ui::database::turn(ui, false, d.result.as_ref().is_some_and(|v| v.more)) {
                        self.page += 1;
                        reload = true;
                    }
                    if let Some(v) = &d.result
                        && let Some(to) = ui::pager::jump(
                            ui,
                            self.page,
                            ui::pager::Total::remote_page(self.page, v.more, v.rows.is_empty()),
                            false,
                        )
                        .page
                    {
                        self.page = to;
                        reload = true;
                    }
                    if ui::database::turn(ui, true, self.page != 0) {
                        self.page = self.page.saturating_sub(1);
                        reload = true;
                    }
                }
            });
        });
        if self.rows.is_none() && (reload || self.load_error.is_none() && d.result.is_none()) {
            let (p, t, index) = (session(&self.target), self.object.clone(), self.page);
            self.rows = Some(Task::start(
                rt,
                ui.ctx(),
                crate::catalog::CLOSED,
                async move {
                    tokio::time::timeout(
                        crate::catalog::metadata_timeout(&p, 15),
                        db::view_rows(&p, &t, index),
                    )
                    .await
                    .map_err(|_| crate::catalog::CLOSED)?
                },
            ));
        }
        if self.rows.is_some() {
            ui::progress_line(ui, ui.available_rect_before_wrap());
        }
        if let Some(msg) = self.load_error {
            ui.colored_label(ui.visuals().error_fg_color, l(msg));
        }
        if let (Some(v), Some(view)) = (&mut d.result, &mut d.view) {
            let mut grid = ui::sql_grid::find(
                ui,
                ui.id().with("view-grid"),
                v,
                &mut d.search,
                &mut d.field,
                &mut view.matches,
            );
            grid.ansi_quotes = self.quoted();
            grid.actions = Some(&mut view.selection);
            let scroll = egui::ScrollArea::both()
                .id_salt(("view", v.index))
                .auto_shrink([false, false]);
            ui::sql_grid::draw(ui, scroll, v, &view.rows, v.index * v.size, &mut grid);
            if let Some((row, col)) = grid.edit.or(grid.detail) {
                ui::studio::inspect_result(ui, v, row, col, grid.anchor);
            }
            if let Some(sort) = grid.sort {
                view.sort(v, sort);
            }
        }
    }
    fn draw(&mut self, ui: &mut Ui, d: &mut Draft) -> bool {
        let can_write = self.object.check(&self.target).is_ok();
        let editable = can_write
            && (self.new
                || !d.original.is_empty() && (self.quoted() || self.object.kind == Kind::View));
        let busy = self.work.is_some() || self.read.is_some();
        let valid = !self.object.name.trim().is_empty()
            && !self.body.trim().is_empty()
            && self.body.len() <= 1024 * 1024;
        let mut apply = false;
        let confirm = self.confirm || self.delete;
        let can_save = editable && valid && (self.new || d.dirty()) && !busy;
        let save_key = ui.is_enabled()
            && !ui.ctx().memory(|m| m.top_modal_layer().is_some())
            && crate::ui::shortcuts::Action::Save.take(ui.ctx());
        ui::database::tools(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if !self.new
                && !confirm
                && self.object.kind == Kind::View
                && self.work.is_none()
                && crate::ui::theme::option(ui, false, l("数据")).clicked()
            {
                self.show_rows = true;
            }
            if busy {
                ui::inline_loading(ui);
            } else if confirm {
                if ui::secondary(ui, l("取消"))
                    || ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
                {
                    self.delete = false;
                    self.confirm = false;
                    self.preview = false;
                }
                apply = if self.delete {
                    ui::danger(ui, l("确认删除"))
                } else {
                    ui::primary(ui, l("确认保存"))
                };
            } else {
                if editable {
                    if ui
                        .add_enabled_ui(can_save, |ui| ui::primary(ui, l("保存")))
                        .inner
                        || can_save && save_key
                    {
                        self.confirm = true;
                        self.preview = true;
                    }
                    if self.new
                        && ui
                            .add_enabled_ui(valid, |ui| {
                                crate::ui::theme::option(ui, self.preview, "SQL")
                                    .on_hover_text(l("预览 SQL"))
                                    .clicked()
                            })
                            .inner
                    {
                        self.preview = !self.preview;
                    }
                    if self.new && self.object.kind == Kind::View && ui::secondary(ui, l("格式化"))
                    {
                        match crate::query::layout::format_for(
                            &self.body,
                            &self.target.driver,
                            false,
                        ) {
                            Ok(body) => {
                                self.body = body;
                                self.sync(d, false);
                            }
                            Err(e) => self.error = Some(e),
                        }
                    }
                } else {
                    ui.weak(l("只读"));
                }
                if ui
                    .add_enabled_ui(valid, |ui| {
                        ui::icon_button(ui, "copy-ddl", l("复制 SQL"), crate::ui::TOOL_BUTTON)
                            .clicked()
                    })
                    .inner
                {
                    ui.ctx().copy_text(d.doc.text.clone());
                }
            }
            ui.separator();
            let loc = if self.target.driver == "postgres" {
                format!("{} / {}", self.target.database, self.object.schema)
            } else {
                self.target.database.clone()
            };
            let label = format!(
                "{loc}  ·  {}",
                if self.new && !confirm {
                    l(self.object.kind.title())
                } else {
                    &self.object.name
                }
            );
            ui.add(
                egui::Label::new(egui::RichText::new(label).color(theme::colors(ui).muted))
                    .truncate(),
            );
        });
        if busy {
            ui::progress_line(ui, ui.available_rect_before_wrap());
        }
        if let Some(msg) = self.error {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(10.);
                ui.colored_label(ui.visuals().error_fg_color, l(msg));
            });
        }
        if self.read.is_some() {
            return false;
        }
        let edit = editable && !self.preview && !busy && !self.delete && !self.confirm;
        if self.new && edit {
            let old = (
                self.object.name.clone(),
                self.options.algorithm,
                self.options.security,
                self.options.check,
            );
            let wide = ui.available_width() > 620.;
            if wide {
                let width = (ui.available_width() * 0.27).clamp(210., 300.);
                egui::SidePanel::right("object-options")
                    .exact_width(width)
                    .resizable(false)
                    .frame(
                        egui::Frame::new()
                            .fill(crate::ui::rail_color(ui))
                            .inner_margin(14),
                    )
                    .show_inside(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 9.;
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            self.options(ui);
                            if self.object.kind == Kind::View
                                && !self.object.name.is_empty()
                                && d.doc.text.len() < 8192
                            {
                                ui.add_space(5.);
                                ui.separator();
                                ui.label(ui::bold(l("预览 SQL"), 13.));
                                let job = ui::viewer::syntax_job(
                                    &d.doc.text,
                                    "sql",
                                    ui.visuals().dark_mode,
                                    theme::colors(ui).ink,
                                );
                                ui.add(egui::Label::new(job).wrap().selectable(true));
                            }
                        });
                    });
            } else {
                crate::ui::theme::disclosure(l("配置"))
                    .default_open(true)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(ui.available_height() * 0.57)
                            .show(ui, |ui| {
                                egui::Frame::NONE
                                    .inner_margin(egui::Margin::symmetric(10, 5))
                                    .show(ui, |ui| self.options(ui))
                            });
                    });
            }
            if old
                != (
                    self.object.name.clone(),
                    self.options.algorithm,
                    self.options.security,
                    self.options.check,
                )
            {
                self.sync(d, false);
            }
        }
        self.code(ui, edit, d);
        apply
    }
}
fn select(ui: &mut Ui, name: &str, value: &mut usize, choices: &[&str]) {
    ui.label(ui::bold(l(name), 13.));
    theme::combo(name)
        .width(ui.available_width())
        .selected_text(choices[*value])
        .show_ui(ui, |ui| {
            for (idx, label) in choices.iter().enumerate() {
                crate::ui::theme::choice(ui, value, idx, *label);
            }
        });
}
impl Desktop {
    pub(in crate::ui) fn object_page(&mut self, ui: &mut Ui, key: u64) {
        let session = |p: &Profile| {
            super::super::session_target(
                p,
                self.databases.get(&p.id).map(Box::as_ref),
                self.db_lists.get(&p.id),
            )
        };
        let Some(e) = self.studio.objects.editors.get_mut(&key) else {
            return;
        };
        let Some(d) = self.queries.open.get_mut(&key) else {
            return;
        };
        if !self.book.profiles.iter().any(|profile| {
            if profile.id != e.target.id {
                return false;
            }
            let mut current = profile.clone();
            current.database.clone_from(&e.target.database);
            current.same_target(&e.target)
        }) {
            ui.colored_label(
                ui.visuals().error_fg_color,
                l("连接配置已变化，请重新打开。"),
            );
            if ui::secondary(ui, l("复制 SQL")) {
                ui.ctx().copy_text(d.doc.text.clone());
            }
            return;
        }
        if !e.new && e.read.is_none() && e.body.is_empty() && !e.show_rows {
            if let Some(msg) = e.error {
                ui.colored_label(ui.visuals().error_fg_color, l(msg));
            }
            if ui::secondary(ui, l("重试")) {
                let (p, o) = (session(&e.target), e.object.clone());
                e.error = None;
                e.read = Some(read_task(&self.runtime, ui.ctx(), p, o));
            }
            return;
        }
        if let Some(reply) = e.read.as_mut().and_then(Task::poll) {
            e.read = None;
            match reply {
                Ok(text) => {
                    if e.new {
                        match db::duplicate_view(&text, e.quoted()) {
                            Ok((body, options)) => {
                                e.body = body;
                                if e.target.driver == "dm" && options.check != 0 {
                                    e.body.push_str("\nWITH CHECK OPTION");
                                    e.options = Options::default();
                                } else {
                                    e.options = options;
                                }
                                e.sync(d, false);
                            }
                            Err(msg) => {
                                e.error = Some(msg);
                            }
                        }
                    } else {
                        e.body = text;
                        e.sync(d, true);
                    }
                }
                Err(msg) => {
                    e.error = Some(msg);
                    e.delete = false;
                }
            }
        }
        if e.show_rows {
            ui.push_id(("view", key), |ui| e.view(ui, d, &self.runtime, session));
            return;
        }
        if !ui.push_id(("object", key), |ui| e.draw(ui, d)).inner || e.work.is_some() {
            return;
        }
        let Some(mut p) = self
            .book
            .profiles
            .iter()
            .find(|p| p.id == e.target.id)
            .cloned()
        else {
            return;
        };
        p.database.clone_from(&e.target.database);
        e.confirm = false;
        if !p.same_target(&e.target) || !d.doc.matches(&p) {
            e.error = Some("连接配置已变化，请重新打开。");
            return;
        }
        let change = if e.delete {
            Change::Drop
        } else if e.new {
            Change::Create
        } else {
            Change::Replace(d.original.clone())
        };
        let sql = if e.delete {
            String::new()
        } else {
            match e.sql() {
                Ok(sql) => sql,
                Err(err) => {
                    e.error = Some(err);
                    return;
                }
            }
        };
        let p = session(&p);
        let target = e.object.clone();
        e.error = None;
        e.work = Some(Task::start(
            &self.runtime,
            ui.ctx(),
            manage::UNKNOWN,
            async move {
                tokio::time::timeout(
                    Duration::from_secs(25),
                    db::apply(&p, &target, change, &sql),
                )
                .await
                .map_err(|_| manage::UNKNOWN)?
            },
        ));
    }
}
