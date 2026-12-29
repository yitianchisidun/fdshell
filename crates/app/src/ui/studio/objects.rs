//! One tree action path for the live browser and cached database trees.
use super::{
    Browser, Context, Desktop, Duration, Event, HashMap, Intent, Key, Profile, Table, Task, Ui,
    egui, feedback, l, manage, menu_item, send, theme, vec2,
};
use crate::{
    catalog::manage::objects::{self as db, Change, Kind, Object, Options},
    query::Document,
    ui,
};
mod editor;
use editor::Editor;
#[derive(Clone)]
pub(in crate::ui) enum Command {
    List(String),
    New(Object),
    Duplicate(Object),
    Open(Object),
    Data(Object),
    Copy(Object),
    Drop(Object),
}
fn action(ui: &Ui, p: &Profile, cmd: Command) {
    send(ui, p.id, &p.database, None, Intent::Object(cmd))
}
fn scope(p: &Profile, s: &str) -> String {
    if p.driver != "postgres" {
        p.database.clone()
    } else if s.is_empty() {
        "public".into()
    } else {
        s.into()
    }
}
pub(in crate::ui) fn view_menu(ui: &mut Ui, p: &Profile, s: &str, t: Option<&Table>) {
    menu(
        ui,
        p,
        &scope(p, s),
        true,
        t.map(|t| Object::new(Kind::View, &t.schema, &t.name))
            .as_ref(),
    );
}
pub(in crate::ui) fn view_open(ui: &Ui, p: &Profile, t: &Table) {
    action(
        ui,
        p,
        Command::Data(Object::new(Kind::View, &t.schema, &t.name)),
    )
}
fn button(ui: &mut Ui, p: &Profile, label: &str, icon: &str, cmd: Command) {
    if menu_item(ui, icon, l(label)).clicked() {
        action(ui, p, cmd);
        ui.close();
    }
}
fn menu(ui: &mut Ui, p: &Profile, s: &str, view: bool, target: Option<&Object>) {
    ui.set_width(ui::MENU_WIDTH);
    // Keep only the reference, never the credentials or definition.
    let clipboard = egui::Id::new(("view-copy", p.id, &p.host, p.port, &p.user, &p.database, s));
    if let Some(t) = target {
        if view {
            button(ui, p, "打开视图", "grid", Command::Data(t.clone()));
        }
        button(
            ui,
            p,
            if view {
                if p.protect {
                    "打开视图定义"
                } else {
                    "编辑视图结构"
                }
            } else {
                "打开定义"
            },
            if view { "view" } else { "routine" },
            Command::Open(t.clone()),
        );
        ui.separator();
        button(ui, p, "复制 SQL", "copy-ddl", Command::Copy(t.clone()));
        if view && menu_item(ui, "copy", l("复制视图")).clicked() {
            ui.data_mut(|d| d.insert_temp(clipboard, t.clone()));
            feedback::success(ui.ctx(), "已复制视图");
            ui.close();
        }
        super::copy_name(ui, &t.name);
        ui.separator();
    }
    let writable = Object::new(Kind::View, s, "").check(p).is_ok();
    if writable {
        if view {
            button(
                ui,
                p,
                "新建视图",
                "view",
                Command::New(Object::new(Kind::View, s, "")),
            );
            if let Some(t) = ui.data(|d| d.get_temp::<Object>(clipboard)) {
                button(ui, p, "粘贴为新视图", "paste", Command::Duplicate(t));
            }
        } else {
            button(
                ui,
                p,
                "新建函数",
                "function",
                Command::New(Object::new(Kind::Function, s, "")),
            );
            button(
                ui,
                p,
                "新建存储过程",
                "routine",
                Command::New(Object::new(Kind::Procedure, s, "")),
            );
        }
    }
    if view {
        if menu_item(ui, "reload", l("刷新")).clicked() {
            send(ui, p.id, &p.database, None, Intent::Refresh);
            ui.close();
        }
    } else {
        button(ui, p, "刷新", "reload", Command::List(s.into()));
    }
    if writable && let Some(t) = target {
        ui.separator();
        button(ui, p, "删除", "trash", Command::Drop(t.clone()));
    }
}
pub(in crate::ui) fn routines(
    ui: &mut Ui,
    b: &mut Browser,
    group: ui::TreeLevel,
    filter: ui::navigation::Filter<'_>,
) {
    if !filter.routines(b) {
        return;
    }
    let child = filter.below(l("存储过程 / 函数"));
    let id = ui.id().with(("search-routines", &b.target().database));
    let mut open = if filter.active() && b.tree.routines.is_some() {
        filter.open(ui, id, false)
    } else {
        b.tree.routines_open
    };
    let s = scope(b.target(), &b.tree.schema);
    let count = match &b.tree.routines {
        Some(Ok(r)) => r
            .iter()
            .filter(|r| child.routine(&r.name, &r.args))
            .count()
            .to_string(),
        _ => String::new(),
    };
    ui.horizontal(|ui| {
        group.indent(ui);
        let hit = ui::branch(ui, "routine", l("存储过程 / 函数"), &count, open, false);
        hit.context_menu(|ui| menu(ui, b.target(), &s, false, None));
        if ui::navigation_click(&hit) {
            open = !open;
            if filter.active() && b.tree.routines.is_some() {
                filter.set(ui, id, open);
            } else {
                b.tree.routines_open = open;
            }
        }
    });
    if !open {
        return;
    }
    let Some(data) = &b.tree.routines else {
        if !b.tree.routines_loading {
            action(ui, b.target(), Command::List(s));
        }
        ui.horizontal(|ui| {
            group.child().indent(ui);
            ui::inline_loading(ui);
        });
        return;
    };
    let rows = match data {
        Err(msg) => {
            ui.horizontal(|ui| {
                group.child().indent(ui);
                if crate::ui::theme::option(ui, false, l("重试"))
                    .on_hover_text(l(msg))
                    .clicked()
                {
                    action(ui, b.target(), Command::List(s.clone()));
                }
            });
            return;
        }
        Ok(items) => items,
    };
    for t in rows.iter() {
        if !child.routine(&t.name, &t.args) || ui::navigation::skip_leaf(ui) {
            continue;
        }
        ui.horizontal(|ui| {
            group.child().indent(ui);
            let label = if b.target().driver == "postgres" {
                format!("{}({})", t.name, t.args)
            } else {
                t.name.clone()
            };
            let hit = ui::tree_leaf(
                ui,
                if t.kind == Kind::Function {
                    "function"
                } else {
                    "routine"
                },
                &label,
                false,
            );
            hit.context_menu(|ui| menu(ui, b.target(), &s, false, Some(t)));
            if ui::navigation_click(&hit) {
                action(ui, b.target(), Command::Open(t.clone()));
            }
        });
    }
}
#[derive(Default)]
pub(in crate::ui) struct State {
    pub(in crate::ui) editors: HashMap<u64, Editor>,
    lists: HashMap<Key, (Profile, String, Task<Vec<Object>>)>,
    copy: Option<Task<String>>,
}
impl State {
    pub(in crate::ui) fn icon(&self, k: u64) -> &'static str {
        match self.editors.get(&k).map(|e| e.object.kind) {
            Some(Kind::View) => "view",
            Some(Kind::Procedure) => "routine",
            Some(Kind::Function) => "function",
            None => "query",
        }
    }
    pub(in crate::ui) fn writing(&self, k: u64) -> bool {
        self.editors.get(&k).is_some_and(|e| e.work.is_some())
    }
    pub(super) fn forget(&mut self, id: u64) {
        self.copy = None;
        self.lists.retain(|(i, _), _| *i != id);
    }
}
impl Desktop {
    fn object_browser(&mut self, p: &Profile) -> Option<&mut Browser> {
        self.databases
            .get_mut(&p.id)
            .map(|b| &mut **b)
            .filter(|b| b.target().same_target(p))
            .or_else(|| {
                self.studio
                    .trees
                    .get_mut(&(p.id, p.database.clone()))
                    .map(|b| &mut **b)
                    .filter(|b| b.target().same_target(p))
            })
    }
    pub(super) fn object_event(&mut self, ctx: &Context, p: Profile, cmd: Command) {
        let key = (p.id, p.database.clone());
        let data = matches!(cmd, Command::Data(_));
        let duplicate = matches!(cmd, Command::Duplicate(_));
        let (o, new, delete) = match cmd {
            Command::List(s) => {
                if let Some(b) = self.object_browser(&p) {
                    b.tree.routines_loading = true;
                    b.tree.routines_open = true;
                    b.tree.routines = None;
                } else {
                    return;
                }
                let (target, schema) = (self.sql_session(&p), s.clone());
                self.studio.objects.lists.insert(
                    key,
                    (
                        p,
                        s,
                        Task::start(&self.runtime, ctx, crate::catalog::CLOSED, async move {
                            tokio::time::timeout(
                                crate::catalog::metadata_timeout(&target, 15),
                                db::list(&target, &schema),
                            )
                            .await
                            .map_err(|_| crate::catalog::CLOSED)?
                        }),
                    ),
                );
                return;
            }
            Command::Copy(o) => {
                self.studio.objects.copy =
                    Some(read_task(&self.runtime, ctx, self.sql_session(&p), o));
                return;
            }
            Command::New(t) | Command::Duplicate(t) => (t, true, false),
            Command::Drop(t) => (t, false, true),
            Command::Open(t) | Command::Data(t) => (t, false, false),
        };
        if !new
            && let Some((&k, e)) = self
                .studio
                .objects
                .editors
                .iter_mut()
                .find(|(_, e)| e.object == o && e.target.same_target(&p) && !e.new)
        {
            if delete && self.queries.open.get(&k).is_some_and(|d| d.dirty()) {
                feedback::post(ctx, feedback::Tone::Warning, "请先保存或放弃定义修改。");
                self.focus_query(k);
                return;
            }
            if e.work.is_none() {
                e.delete = delete;
                e.show_rows = data;
                if data || delete {
                    e.confirm = false;
                    e.preview = false;
                }
            }
            self.focus_query(k);
            return;
        }
        let title = if new {
            format!("{}{}", l("新建"), l(o.kind.title()))
        } else if p.driver == "postgres" && o.kind != Kind::View {
            format!("{}({})", o.name, o.args)
        } else {
            o.name.clone()
        };
        let doc = Document::new(&p, None, title);
        let Ok(k) = self.queries.insert(doc) else {
            return;
        };
        let read = (!new || duplicate)
            .then(|| read_task(&self.runtime, ctx, self.sql_session(&p), o.clone()));
        let mut editor = Editor::new(p, o, read, delete);
        editor.show_rows = data;
        if duplicate {
            editor.new = true;
            editor.object.name.push_str("_copy");
        }
        if let Some(d) = self.queries.open.get_mut(&k) {
            editor.sync(d, true);
        }
        self.studio.objects.editors.insert(k, editor);
        self.focus_query(k);
    }
    pub(super) fn poll_objects(&mut self, ctx: &Context) {
        if let Some(reply) = self.studio.objects.copy.as_mut().and_then(Task::poll) {
            self.studio.objects.copy = None;
            match reply {
                Ok(text) => ctx.copy_text(text),
                Err(e) => feedback::post(ctx, feedback::Tone::Failure, e),
            }
        }
        let mut lists = Vec::new();
        self.studio.objects.lists.retain(|_, (p, s, t)| {
            if let Some(result) = t.poll() {
                lists.push((p.clone(), s.clone(), result));
                false
            } else {
                true
            }
        });
        for (p, s, r) in lists {
            if let Some(b) = self.object_browser(&p) {
                b.tree.routines_loading = false;
                if scope(&p, &b.tree.schema) == s {
                    b.tree.routines = Some(r.map(std::sync::Arc::new));
                }
            }
        }
        let mut done = Vec::new();
        for (&key, e) in &mut self.studio.objects.editors {
            if let Some(result) = e.work.as_mut().and_then(Task::poll) {
                e.work = None;
                match result {
                    Err(msg) => {
                        e.error = Some(msg);
                        e.preview = false;
                        e.delete = false;
                        feedback::post(ctx, feedback::Tone::Failure, msg);
                    }
                    Ok(()) => done.push((key, e.target.clone(), e.object.clone(), e.delete)),
                }
            }
        }
        for (key, p, o, deleted) in done {
            feedback::success(ctx, if deleted { "已删除" } else { "已保存" });
            self.dismiss_query(key);
            if o.kind == Kind::View {
                self.studio_event(
                    ctx,
                    Event {
                        key: (p.id, p.database),
                        table: None,
                        intent: Intent::Refresh,
                    },
                );
            } else {
                self.object_event(ctx, p, Command::List(o.schema));
            }
        }
    }
}
fn read_task(
    runtime: &tokio::runtime::Runtime,
    ctx: &Context,
    p: Profile,
    o: Object,
) -> Task<String> {
    Task::start(runtime, ctx, crate::catalog::CLOSED, async move {
        tokio::time::timeout(
            crate::catalog::metadata_timeout(&p, 15),
            db::definition(&p, &o),
        )
        .await
        .map_err(|_| crate::catalog::TIMEOUT)?
    })
}
