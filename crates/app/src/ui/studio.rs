//! All catalog surfaces dispatch the same typed operation and capture its target once.
use super::{Desktop, Profile, Ui, egui, feedback, icon_button, localize as l, menu_item, theme};
use crate::{
    catalog::{
        Browser, Request, Table,
        manage::{self, Action, Plan},
    },
    files::picker::{Pick, Selection},
    task::Task,
};
use egui::{Context, vec2};
use std::{collections::HashMap, time::Duration};
mod form;
mod inspector;
mod objects;
mod structure;
mod transfer;
pub(super) use inspector::{inspect, inspect_result};
pub(super) use objects::{routines, view_menu, view_open};
use transfer::initial_selection;
fn transfer_failure(plan: &Plan, reason: &'static str) -> &'static str {
    if plan
        .progress
        .lock()
        .is_ok_and(|rows| rows.iter().any(|(_, state)| *state == "已完成"))
    {
        return "部分表已完成，请核对目标库";
    }
    if plan.meter.snapshot().is_some_and(|state| state.non_atomic) {
        return "可能已写入部分变更，请核对目标库";
    }
    if reason == manage::UNKNOWN {
        return reason;
    }
    match plan.op {
        Action::Export => "导出失败",
        Action::Import => "导入失败",
        Action::Migrate => "迁移失败",
        _ => "同步失败",
    }
}

#[test]
fn transfer_progress_failure_feedback() {
    for (op, title) in [
        (Action::Export, "导出失败"),
        (Action::Import, "导入失败"),
        (Action::Migrate, "迁移失败"),
        (Action::SyncData, "同步失败"),
        (Action::SyncSchema, "同步失败"),
    ] {
        let plan = Plan::new(op, None);
        assert_eq!(transfer_failure(&plan, "error"), title);
        assert_eq!(transfer_failure(&plan, manage::UNKNOWN), manage::UNKNOWN);
    }
    let plan = Plan::new(Action::Migrate, None);
    plan.progress
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(("test".into(), "已完成"));
    assert_eq!(
        transfer_failure(&plan, "error"),
        "部分表已完成，请核对目标库"
    );
}

type Key = (u64, String);
#[derive(Clone)]
pub(super) enum Intent {
    Object(objects::Command),
    CopyTableSql,
    Expand,
    Schema(String),
    CreateIn(String),
    RenameSchema(String),
    Activate(bool),
    Refresh,
    Menu(Action),
}
#[derive(Clone)]
struct Event {
    key: Key,
    table: Option<Table>,
    intent: Intent,
}
fn send(ui: &Ui, id: u64, db: &str, t: Option<&Table>, intent: Intent) {
    ui.data_mut(|d| {
        d.insert_temp(
            egui::Id::new("db-operation"),
            Event {
                key: (id, db.into()),
                table: t.cloned(),
                intent,
            },
        )
    });
    ui.ctx().request_repaint();
}
pub(super) fn expand(ui: &Ui, p: &Profile, name: &str) {
    send(ui, p.id, name, None, Intent::Expand)
}
pub(super) fn activate(ui: &Ui, p: &Profile, name: &str, t: Option<Table>, query: bool) {
    send(ui, p.id, name, t.as_ref(), Intent::Activate(query))
}
fn item(ui: &mut Ui, p: &Profile, name: &str, t: Option<&Table>, op: Action, icon: &str) {
    if menu_item(ui, icon, l(op.title())).clicked() {
        send(ui, p.id, name, t, Intent::Menu(op));
        ui.close();
    }
}
pub(super) fn create_db(ui: &mut Ui, p: &Profile) {
    if !p.protect && p.driver != "dm" {
        item(ui, p, "", None, Action::CreateDb, "new-db");
    }
}
pub(super) fn choose_schema(ui: &Ui, p: &Profile, schema: &str) {
    send(ui, p.id, &p.database, None, Intent::Schema(schema.into()));
}
fn copy_name(ui: &mut Ui, name: &str) {
    if menu_item(ui, "copy-path", l("复制名称")).clicked() {
        ui.ctx().copy_text(name.to_owned());
        ui.close();
    }
}
pub(super) fn schema_menu(ui: &mut Ui, p: &Profile, schema: &str) {
    ui.set_width(super::MENU_WIDTH);
    if !p.protect
        && !schema.starts_with("pg_")
        && schema != "information_schema"
        && menu_item(ui, "new-table", l("新建表")).clicked()
    {
        send(ui, p.id, &p.database, None, Intent::CreateIn(schema.into()));
        ui.close();
    }
    if !p.protect
        && p.driver == "postgres"
        && !schema.starts_with("pg_")
        && schema != "information_schema"
        && menu_item(ui, "rename", l("重命名模式")).clicked()
    {
        send(
            ui,
            p.id,
            &p.database,
            None,
            Intent::RenameSchema(schema.into()),
        );
        ui.close();
    }
    copy_name(ui, schema);
    if menu_item(ui, "reload", l("刷新模式")).clicked() {
        choose_schema(ui, p, schema);
        ui.close();
    }
    if menu_item(ui, "grid", l("全部模式")).clicked() {
        choose_schema(ui, p, "");
        ui.close();
    }
}
pub(super) fn db_menu(ui: &mut Ui, p: &Profile, name: &str, group: bool) {
    ui.set_width(super::MENU_WIDTH);
    let mut scoped = p.clone();
    scoped.database = name.into();
    let writable = Plan::new(Action::Create, None).check(&scoped).is_ok();
    if writable && !group && matches!(p.driver.as_str(), "postgres" | "dm") {
        if menu_item(ui, "new-schema", l("新建模式")).clicked() {
            send(ui, p.id, name, None, Intent::Menu(Action::CreateSchema));
            ui.close();
        }
        item(ui, p, name, None, Action::CreateSpace, "new-db");
        item(ui, p, name, None, Action::RenameSpace, "rename");
        ui.separator();
    }
    if p.driver == "postgres" && !group && menu_item(ui, "grid", l("全部模式")).clicked() {
        send(ui, p.id, name, None, Intent::Schema(String::new()));
        ui.close();
    }
    if writable {
        item(ui, p, name, None, Action::Create, "new-table");
    }
    if menu_item(ui, "new-query", l("新建查询")).clicked() {
        activate(ui, p, name, None, true);
        ui.close();
    }
    if menu_item(
        ui,
        "reload",
        l(if group {
            "刷新表"
        } else {
            "刷新数据库"
        }),
    )
    .clicked()
    {
        send(ui, p.id, name, None, Intent::Refresh);
        ui.close();
    }
    if !group {
        copy_name(ui, name);
    }
    transfer_menu(ui, p, name, None, writable);
    if writable && !group && p.driver != "dm" {
        ui.separator();
        item(ui, p, name, None, Action::EditDb, "rename");
        if Plan::new(Action::DropDb, None).check(&scoped).is_ok() {
            item(ui, p, name, None, Action::DropDb, "trash");
        }
    }
}
fn transfer_menu(ui: &mut Ui, p: &Profile, name: &str, table: Option<&Table>, writable: bool) {
    ui.separator();
    if p.driver != "dm" {
        item(ui, p, name, table, Action::SyncSchema, "sync-schema");
        item(ui, p, name, table, Action::SyncData, "sync-data");
    }
    item(ui, p, name, table, Action::Migrate, "transfer");
    ui.separator();
    if writable {
        item(ui, p, name, table, Action::Import, "upload");
    }
    item(ui, p, name, table, Action::Export, "download");
}
pub(super) fn table_menu(ui: &mut Ui, p: &Profile, t: &Table) {
    ui.set_width(super::MENU_WIDTH);
    if menu_item(ui, "grid", l("打开")).clicked() {
        activate(ui, p, &p.database, Some(t.clone()), false);
        ui.close();
    }
    if menu_item(ui, "reload", l("刷新表")).clicked() {
        send(ui, p.id, &p.database, Some(t), Intent::Refresh);
        ui.close();
    }
    let writable = Plan::new(Action::Alter, Some(t.clone())).check(p).is_ok();
    if writable {
        item(ui, p, &p.database, None, Action::Create, "new-table");
        for (op, icon) in [(Action::Alter, "edit-data"), (Action::Insert, "row-add")] {
            item(ui, p, &p.database, Some(t), op, icon);
        }
    } else if menu_item(ui, "grid", l("查看表结构")).clicked() {
        send(ui, p.id, &p.database, Some(t), Intent::Menu(Action::Alter));
        ui.close();
    }
    ui.separator();
    copy_name(ui, &t.name);
    for (label, icon, intent) in [
        ("复制表结构 SQL", "copy-ddl", Intent::CopyTableSql),
        ("复制表结构", "clone-table", Intent::Menu(Action::Create)),
    ] {
        if !writable && matches!(intent, Intent::Menu(Action::Create)) {
            continue;
        }
        if menu_item(ui, icon, l(label)).clicked() {
            send(ui, p.id, &p.database, Some(t), intent);
            ui.close();
        }
    }
    transfer_menu(ui, p, &p.database, Some(t), writable);
    if !writable {
        return;
    }
    ui.separator();
    item(ui, p, &p.database, Some(t), Action::Empty, "empty-table");
    item(ui, p, &p.database, Some(t), Action::Drop, "trash");
}
pub(super) fn table_group(ui: &mut Ui, p: &Profile) {
    if !p.protect && icon_button(ui, "new-table", l("新建表"), crate::ui::TOOL_BUTTON).clicked()
    {
        send(ui, p.id, &p.database, None, Intent::Menu(Action::Create));
    }
    let hit = icon_button(ui, "more-actions", l("表操作"), crate::ui::TOOL_BUTTON);
    egui::Popup::menu(&hit).show(|ui| db_menu(ui, p, &p.database, true));
}
pub(super) fn table_buttons(ui: &mut Ui, b: &Browser) {
    let Some(v) = &b.preview else { return };
    let p = b.target();
    let hit = icon_button(ui, "more-actions", l("表操作"), crate::ui::TOOL_BUTTON);
    egui::Popup::menu(&hit).show(|ui| table_menu(ui, p, &v.table));
}
struct Dialog {
    p: Profile,
    plan: Plan,
    confirm: String,
    error: Option<&'static str>,
    picker: Option<Selection>,

    work: Option<Task<u64>>,
    tables: Vec<Table>,
    settings: Option<Task<manage::Properties>>,
    choices: Option<Task<Vec<Table>>>,
    transfer: transfer::Options,
}
#[derive(Default)]
pub(crate) struct Studio {
    pub(super) trees: HashMap<Key, Box<Browser>>,
    pub(super) loading: HashMap<Key, (Task<Box<Browser>>, Intent)>,
    pub(super) objects: objects::State,
    pub(super) structures: HashMap<u64, structure::Sheet>,
    copy_table: Option<(u64, Task<crate::catalog::DdlCopy>)>,
    dialog: Option<Dialog>,
    detail: Option<inspector::Detail>,
}
impl Studio {
    pub fn open(&self) -> bool {
        self.dialog.is_some() || self.detail.is_some()
    }
    pub fn forget(&mut self, id: u64) {
        if self
            .copy_table
            .as_ref()
            .is_some_and(|(conn, _)| *conn == id)
        {
            self.copy_table = None;
        }
        self.objects.forget(id);
        self.trees.retain(|k, _| k.0 != id);
        self.loading.retain(|k, _| k.0 != id);
    }
    fn remember(&mut self, b: &Browser) {
        let p = b.target();
        let mut cached = Browser::from_page(b.page.clone(), None, p, 0);
        cached.tree = b.tree.clone();
        self.trees
            .insert((p.id, p.database.clone()), Box::new(cached));
    }
}
// Resolve credentials only at dispatch. Keep document identities, confirmations,
// profile storage and background MCP lookups separate from the desktop session.
fn session_target(
    p: &Profile,
    browser: Option<&Browser>,
    page: Option<&crate::catalog::directory::Page>,
) -> Profile {
    let mut scoped = p.clone();
    if matches!(p.driver.as_str(), "mysql" | "postgres" | "dm")
        && let Some(login) = browser
            .and_then(Browser::temporary)
            .or_else(|| page?.login.as_deref())
            .filter(|login| login.credential_target() == p.credential_target())
    {
        scoped.restore_credential(login);
    }
    scoped
}

fn load(app: &mut Desktop, ctx: &Context, p: Profile) -> Task<Box<Browser>> {
    let login = app.sql_session(&p);
    let handoff = app
        .db_lists
        .get_mut(&p.id)
        .and_then(|page| page.handoff.take());
    Task::start(&app.runtime, ctx, crate::catalog::CLOSED, async move {
        let secret = login.password()?;
        let mut b = crate::adapter::open_using(&p, &secret, false, handoff).await?;
        b.stop();
        Ok(b)
    })
}
impl Desktop {
    pub(crate) fn sql_session(&self, p: &Profile) -> Profile {
        session_target(
            p,
            self.databases.get(&p.id).map(Box::as_ref),
            self.db_lists.get(&p.id),
        )
    }

    pub(crate) fn remember_tree(&mut self, id: u64) {
        if let Some(old) = self.databases.get(&id) {
            self.studio.remember(old);
        }
    }
    fn studio_event(&mut self, ctx: &Context, event: Event) {
        let Event { key, table, intent } = event;
        let id = key.0;
        let Some(mut p) = self.profile(id).cloned() else {
            return;
        };
        p.database.clone_from(&key.1);
        if !p.valid() || !matches!(p.driver.as_str(), "mysql" | "postgres" | "dm") {
            return;
        }
        let active = self
            .databases
            .get(&id)
            .is_some_and(|b| b.target().same_target(&p));
        let (intent, source_schema) = match intent {
            Intent::RenameSchema(s) => (Intent::Menu(Action::RenameSchema), Some(s)),
            other => (other, None),
        };
        let append = matches!(intent, Intent::Menu(Action::Insert));
        let intent = if append && (active || self.studio.trees.contains_key(&key)) {
            Intent::Activate(false)
        } else {
            intent
        };
        match intent {
            Intent::Object(op) => self.object_event(ctx, p, op),
            Intent::Schema(scope) => {
                if !active && !self.studio.trees.contains_key(&key) {
                    return;
                }
                self.studio_event(
                    ctx,
                    Event {
                        key,
                        table: None,
                        intent: Intent::Activate(false),
                    },
                );
                if let Some(b) = self
                    .databases
                    .get_mut(&id)
                    .filter(|b| b.target().same_target(&p) && b.available())
                {
                    b.browse(&p, Request::Schema(scope), &self.runtime, ctx);
                }
            }
            Intent::CopyTableSql => {
                if let Some(t) = table
                    && self.studio.copy_table.is_none()
                {
                    let p = if active { p } else { self.sql_session(&p) };
                    self.studio.copy_table = Some((
                        id,
                        Browser::copy_ddl(
                            self.databases.get_mut(&id).map(Box::as_mut),
                            p,
                            t,
                            &self.runtime,
                            ctx,
                        ),
                    ));
                }
            }
            Intent::CreateIn(schema) => {
                let mut plan = Plan::new(Action::Create, None);
                plan.schema = schema;
                self.open_structure(ctx, p, plan);
            }
            Intent::Menu(op) if !append => {
                let mut plan = Plan::new(op, table);
                // Prefer the engine's DDL. The restricted importer is an explicit choice.
                plan.native_ddl = op == Action::Export;
                if op == Action::RenameSpace || op == Action::RenameSchema {
                    plan.schema = source_schema.unwrap_or_default();
                }
                if op == Action::EditDb {
                    plan.name.clone_from(&p.database);
                }
                if op == Action::Create && p.driver == "postgres" {
                    let browser = if active {
                        self.databases.get(&id)
                    } else {
                        self.studio.trees.get(&key)
                    };
                    if let Some(b) = browser.filter(|b| !b.tree.schema.is_empty()) {
                        plan.schema.clone_from(&b.tree.schema);
                    }
                }
                if matches!(op, Action::Create | Action::Alter) {
                    self.open_structure(ctx, p, plan);
                    return;
                }
                if op != Action::EditDb
                    && let Err(msg) = plan.check(&p)
                {
                    feedback::post(ctx, feedback::Tone::Warning, msg);
                    return;
                }
                if op != Action::Export && self.guard_table_draft(ctx, id) {
                    return;
                }
                let mut dialog = Dialog {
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
                if op == Action::EditDb {
                    let target = self.sql_session(&dialog.p);
                    dialog.settings = Some(Task::start(
                        &self.runtime,
                        ctx,
                        crate::catalog::CLOSED,
                        async move {
                            tokio::time::timeout(
                                crate::catalog::metadata_timeout(&target, 12),
                                manage::properties(&target),
                            )
                            .await
                            .map_err(|_| crate::catalog::TIMEOUT)?
                        },
                    ));
                } else if op.sync() || op == Action::Export {
                    dialog.load_tables(self, ctx);
                }
                self.studio.dialog = Some(dialog);
            }
            Intent::Refresh if active => {
                if let Some(b) = self.databases.get_mut(&id).filter(|b| b.available()) {
                    let req = if let Some(t) = table {
                        if b.preview.as_ref().is_some_and(|v| v.table == t) {
                            Request::Reload
                        } else if let Some(slot) = b.slot_for(&t) {
                            b.focus(Some(slot));
                            Request::Reload
                        } else {
                            Request::Refresh
                        }
                    } else {
                        Request::Refresh
                    };
                    b.browse(&p, req, &self.runtime, ctx);
                }
            }
            Intent::Activate(query) if active || self.studio.trees.contains_key(&key) => {
                if !active
                    && (self.guard_table_draft(ctx, id)
                        || self.databases.get(&id).is_some_and(|b| b.loading()))
                {
                    return;
                }
                self.connection_action(ctx, id, super::tabs::Action::Focus);
                if self.selected != Some(id) {
                    return;
                }
                if !active && let Some(mut b) = self.studio.trees.remove(&key) {
                    b.resume_login(&self.sql_session(&p));
                    self.remember_tree(id);
                    self.detach_database(id);
                    self.databases.insert(id, b);
                }
                if let Some(page) = self.db_lists.get_mut(&id) {
                    page.visible = false;
                }
                if query {
                    self.new_query(id, table.as_ref(), true);
                } else if let Some(b) = self.databases.get_mut(&id) {
                    if append && let Some(t) = table.as_ref() {
                        if let Err(msg) = b.open_for_append(&p, t, &self.runtime, ctx) {
                            b.note = Some(msg);
                        }
                    } else if let Some(i) =
                        b.page.tables.iter().position(|t| Some(t) == table.as_ref())
                    {
                        b.browse(&p, Request::Open(i), &self.runtime, ctx);
                    } else {
                        b.focus(None);
                    }
                }
            }
            _ => {
                if self.studio.loading.contains_key(&key) {
                    self.studio.loading.remove(&key);
                    return;
                }
                let task = load(self, ctx, p);
                self.studio.loading.insert(key, (task, intent));
            }
        }
        ctx.request_repaint();
    }
    pub(super) fn studio_ui(&mut self, ctx: &Context) {
        self.poll_objects(ctx);
        self.poll_structures(ctx);
        let mut finished = Vec::new();
        self.studio.loading.retain(|key, (task, action)| {
            if let Some(reply) = task.poll() {
                finished.push((key.clone(), action.clone(), reply));
                false
            } else {
                true
            }
        });
        for (key, intent, reply) in finished {
            match reply {
                Ok(b) => {
                    if !self.profile(key.0).is_some_and(|p| {
                        let mut t = p.clone();
                        t.database.clone_from(&key.1);
                        b.target().same_target(&t)
                    }) {
                        continue;
                    }
                    self.studio.trees.insert(key.clone(), b);
                    if matches!(intent, Intent::Activate(_)) {
                        self.studio_event(
                            ctx,
                            Event {
                                key,
                                table: None,
                                intent,
                            },
                        );
                    }
                    ctx.request_repaint();
                }
                Err(e) => feedback::post(ctx, feedback::Tone::Failure, e),
            }
        }
        if let Some(event) = ctx.data_mut(|d| {
            let id = egui::Id::new("db-operation");
            let event = d.get_temp::<Event>(id);
            d.remove::<Event>(id);
            event
        }) && !self.studio.open()
        {
            self.studio_event(ctx, event);
        }
        self.inspect_ui(ctx);
        let Some(mut dialog) = self.studio.dialog.take() else {
            return;
        };
        if let Some(result) = dialog.work.as_mut().and_then(Task::poll) {
            dialog.work = None;
            let dst = dialog.plan.destination.as_ref().unwrap_or(&dialog.p);
            if (dialog.plan.op.sync() || dialog.plan.op == Action::Import)
                && let Some(b) = self
                    .databases
                    .get_mut(&dst.id)
                    .filter(|b| b.target().same_target(dst))
            {
                b.invalidate_tables(&dialog.plan.tables);
                if result.is_err() && !b.dirty() && b.slot().is_none() {
                    b.browse(dst, Request::Refresh, &self.runtime, ctx);
                }
            }
            match result {
                Err(msg) => {
                    if dialog.plan.op.transfer() {
                        feedback::post(
                            ctx,
                            feedback::Tone::Failure,
                            transfer_failure(&dialog.plan, msg),
                        );
                    }
                    dialog.error = Some(msg);
                    dialog.plan.mapping = None;
                    dialog.confirm.clear();
                    dialog.transfer.confirm.clear();
                }
                Ok(count) => {
                    self.after_studio(ctx, &dialog, count);
                    return;
                }
            }
        }
        if dialog.show(self, ctx) {
            self.studio.dialog = Some(dialog);
        }
    }
    fn after_studio(&mut self, ctx: &Context, d: &Dialog, count: u64) {
        let p = d.plan.destination.as_ref().unwrap_or(&d.p);
        let op = d.plan.op;
        feedback::success(
            ctx,
            match op {
                Action::Export => "导出完成",
                Action::SyncData | Action::SyncSchema if count == 0 => "未发现需要同步的变更",
                Action::SyncData | Action::SyncSchema => "同步完成",
                Action::Import => "导入完成",
                Action::Migrate => "迁移完成",
                Action::Insert => "已新增行",
                Action::Empty => "已清空表数据",
                _ => "操作成功",
            },
        );
        let _ = count;
        if op == Action::Export {
            return;
        }
        let key = (p.id, p.database.clone());
        self.studio.trees.remove(&key);
        self.studio.loading.remove(&key);
        if op == Action::CreateSchema && p.driver == "dm" {
            self.refresh_databases(ctx, p.id);
        } else if op.server() {
            if (op == Action::DropDb || d.plan.renaming_database(p))
                && self
                    .databases
                    .get(&p.id)
                    .is_some_and(|b| b.target().same_target(p))
            {
                self.detach_database(p.id);
            }
            self.refresh_databases(ctx, p.id);
        } else if let Some(b) = self
            .databases
            .get_mut(&p.id)
            .filter(|b| b.target().same_target(p))
        {
            if !op.sync()
                && op != Action::Create
                && !b.dirty()
                && let Some(t) = &d.plan.table
                && let Some(slot) = b.slot_for(t)
            {
                if matches!(op, Action::Drop | Action::Alter) {
                    b.close(slot);
                    self.shell.tabs.close(super::tabs::Tab::Table(p.id, slot));
                } else {
                    b.focus(Some(slot));
                    b.browse(p, Request::Reload, &self.runtime, ctx);
                    return;
                }
            }
            let request = if op == Action::RenameSchema && b.tree.schema == d.plan.schema {
                Request::Schema(d.plan.name.clone())
            } else if op == Action::CreateSchema {
                Request::Schema(String::new())
            } else {
                Request::Refresh
            };
            b.browse(p, request, &self.runtime, ctx);
        } else {
            self.studio_event(
                ctx,
                Event {
                    key,
                    table: None,
                    intent: Intent::Refresh,
                },
            );
        }
    }
}

#[cfg(test)]
mod database_lab;

#[cfg(test)]
mod session;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protected_table_menu_retains_inspection_and_transfer_sources() {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        for driver in ["mysql", "postgres", "dm"] {
            let mut p = Profile::new(driver);
            p.name = "demo".into();
            p.host = "127.0.0.1".into();
            p.user = "demo".into();
            p.database = "demo".into();
            p.protect = true;
            let table = Table {
                schema: "demo".into(),
                name: "orders".into(),
                base: true,
                comment: String::new(),
            };
            let frame = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| table_menu(ui, &p, &table));
            });
            let has = |s: &str| {
                frame.shapes.iter().any(
                    |shape| matches!(&shape.shape,egui::Shape::Text(t) if t.galley.text()==l(s)),
                )
            };
            for label in [
                "打开",
                "查看表结构",
                "复制名称",
                "复制表结构 SQL",
                "导出数据",
                "跨库迁移",
            ] {
                assert!(has(label), "{driver} missing {label}");
            }
            for label in [
                "清空表数据",
                "删除表",
                "导入数据",
                "编辑表结构",
                "复制表结构",
                "新增行",
            ] {
                assert!(!has(label), "{driver} unexpectedly offered {label}");
            }
        }
    }

    #[test]
    fn catalog_context_targets_own_database() -> Result<(), &'static str> {
        use egui::PointerButton::{Primary, Secondary};
        let mut p = Profile::new("mysql");
        p.name = "demo".into();
        p.host = "127.0.0.1".into();
        p.user = "demo".into();
        p.protect = false;
        p.database = "first".into();
        let mut target = p.clone();
        target.database = "second".into();
        let page = crate::catalog::List {
            tables: vec![Table {
                schema: "second".into(),
                name: "details".into(),
                base: true,
                comment: String::new(),
            }],
            index: 0,
            more: false,
            stats: vec![],
        };
        let mut tree = Browser::from_page(page, None, &target, 0);
        for (label, action) in [
            ("second", Action::DropDb),
            (l("表"), Action::Create),
            ("details", Action::Alter),
        ] {
            let mut captured = None;
            super::super::queries::tests::click_labels(
                |ui| {
                    super::super::database::tree(
                        ui,
                        &p,
                        &mut tree,
                        super::super::TreeLevel::ROOT,
                        (false, true),
                        Default::default(),
                        &mut None,
                    );
                    if let Some(e) = ui.data(|d| d.get_temp::<Event>(egui::Id::new("db-operation")))
                    {
                        captured = Some(e);
                    }
                },
                &[(label, Secondary), (l(action.title()), Primary)],
            );
            let event = captured.ok_or("context action")?;
            assert_eq!(event.key, (p.id, "second".into()));
            assert!(matches!(event.intent,Intent::Menu(a) if a==action));
            assert_eq!(event.table.is_some(), action == Action::Alter);
        }
        Ok(())
    }
}
