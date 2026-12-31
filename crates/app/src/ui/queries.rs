//! SQL editor and saved-query navigation. Execution is opt-in and bounded.
mod session;
use super::{Desktop, Profile, egui, localize as l, menu_item, primary, secondary, tabs::Tab};
use crate::ui::theme::Caption as _;
use crate::{
    catalog::{
        Request, Table,
        manage::{self, transfer},
    },
    model::Book,
    query::{self, Document, Draft, Workspace},
};
use egui::{Align, Layout, Ui, vec2};

pub(super) enum Command {
    New(u64, Option<Table>, bool),
    Saved(u64),
    Remove(u64),
}
pub(super) fn tree(
    ui: &mut Ui,
    p: &Profile,
    book: &Book,
    w: &Workspace,
    parent: super::TreeLevel,
    filter: super::navigation::Filter<'_>,
) -> Option<Command> {
    let mut action = None;
    let filter = filter.below(l("查询"));
    let entries = book
        .queries
        .iter()
        .filter(|q| filter.accepts(&q.title) && q.matches(p));
    let count = entries.clone().count();
    if filter.active() && count == 0 {
        return None;
    }
    let id = ui.id().with(("closed", filter.0));
    if w.reveal
        .is_some_and(|id| entries.clone().any(|q| q.id == id))
    {
        ui.data_mut(|d| d.insert_temp(id, false));
    }
    let closed = ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    let group = parent.child();
    ui.horizontal(|ui| {
        group.indent(ui);
        let hit = super::branch(ui, "query", l("查询"), &count.to_string(), !closed, false);
        if super::navigation_click(&hit) {
            ui.data_mut(|d| d.insert_temp(id, !closed));
        }
        hit.context_menu(|ui| {
            if menu_item(ui, "new-query", l("新建查询")).clicked() {
                action = Some(Command::New(p.id, None, true));
                ui.close();
            }
        });
    });
    if !closed {
        for q in entries {
            ui.horizontal(|ui| {
                group.child().indent(ui);
                let active = w
                    .active
                    .and_then(|key| w.open.get(&key))
                    .is_some_and(|d| d.doc.id == q.id);
                let hit = super::tree_leaf(ui, "query", &q.title, active);
                if w.reveal == Some(q.id) {
                    hit.scroll_to_me(Some(Align::Center));
                }
                if super::navigation_click(&hit) {
                    action = Some(Command::Saved(q.id));
                }
                hit.context_menu(|ui| {
                    if menu_item(ui, "query", l("打开")).clicked() {
                        action = Some(Command::Saved(q.id));
                        ui.close();
                    }
                    ui.separator();
                    if menu_item(ui, "trash", l("删除")).clicked() {
                        action = Some(Command::Remove(q.id));
                        ui.close();
                    }
                });
            });
        }
    }
    action
}
impl Desktop {
    pub(crate) fn forget_queries(&mut self, owner: u64) {
        let w = &mut self.queries;
        w.open.retain(|&key, d| {
            if d.doc.owner != owner {
                return true;
            }
            if let Some(id) = d.session.recovery_id {
                w.recovery.discard(id);
            }
            self.studio.structures.remove(&key);
            self.studio.objects.editors.remove(&key);
            w.alternate.remove(&key);
            self.shell.tabs.close(Tab::Query(key));
            if w.active == Some(key) {
                w.active = None;
            }
            false
        });
    }
    pub(super) fn query_command(&mut self, c: Command) {
        match c {
            Command::New(id, t, force) => self.new_query(id, t.as_ref(), force),
            Command::Remove(id) => {
                if self
                    .queries
                    .open
                    .values()
                    .any(|d| d.doc.id == id && d.dirty())
                {
                    self.notice = query::PROTECTED.into();
                    return;
                }
                self.queries.removing = Some(id);
            }
            Command::Saved(id) => {
                if let Some((&key, _)) = self.queries.open.iter().find(|(_, d)| d.doc.id == id) {
                    self.focus_query(key);
                } else if let Some(doc) = self.book.queries.iter().find(|q| q.id == id).cloned() {
                    self.insert_query(doc);
                }
            }
        }
    }
    pub(super) fn new_query(&mut self, id: u64, t: Option<&Table>, force: bool) {
        let Some(p) = self
            .book
            .profiles
            .iter()
            .find(|p| p.id == id && matches!(p.driver.as_str(), "mysql" | "postgres" | "dm"))
        else {
            return;
        };
        let p = self.databases.get(&id).map_or(p, |b| b.target());
        if p.database.is_empty() || !self.databases.contains_key(&id) {
            self.select(Some(id));
            self.notice = l("请先选择数据库。").into();
            return;
        }
        let title = t.map_or_else(
            || format!("{} · {}", l("查询"), p.database),
            |t| t.label(self.book.hide_schema || p.driver == "mysql"),
        );
        let mut doc = Document::new(p, t, title.clone());
        if !force {
            if let Some((&key, _)) = self
                .queries
                .open
                .iter()
                .find(|(_, d)| d.doc.matches(p) && d.doc.source == doc.source)
            {
                self.focus_query(key);
                return;
            }
            if let Some(q) = self
                .book
                .queries
                .iter()
                .find(|q| q.matches(p) && q.source == doc.source)
            {
                self.insert_query(q.clone());
                return;
            }
        }
        if let Some(t) = t
            && let Some(sql) = self
                .databases
                .get(&id)
                .and_then(|b| b.template(t, p.driver != "mysql"))
        {
            doc.text = sql;
        }
        let used = |name: &str| {
            self.queries
                .open
                .values()
                .any(|d| d.doc.owner == id && d.doc.title == name)
                || self
                    .book
                    .queries
                    .iter()
                    .any(|q| q.owner == id && q.title == name)
        };
        let mut count = 1;
        while used(&doc.title) {
            count += 1;
            doc.title = format!("{title} ({count})");
        }
        self.insert_query(doc);
    }
    fn insert_query(&mut self, doc: Document) {
        match self.queries.insert(doc) {
            Ok(key) => self.focus_query(key),
            Err(e) => self.notice = e.into(),
        }
    }
    pub(super) fn focus_query(&mut self, key: u64) {
        let Some(d) = self.queries.visit(key) else {
            return;
        };
        let owner = d.doc.owner;
        d.focus = true;
        self.shell.audit = false;
        self.leave_console();
        if self.selected != Some(owner) {
            self.select(Some(owner));
        }
        self.queries.active = Some(key);
        self.shell.tabs.open(Tab::Query(key));
        self.notice.clear();
    }
    fn save_query(&mut self, ctx: &egui::Context, key: u64) {
        if self.saving.is_some() || self.vault.is_none() {
            return;
        }
        let Some(d) = self.queries.open.get_mut(&key) else {
            return;
        };
        let mut book = self.book.clone();
        match d.doc.commit(&mut book) {
            Ok(doc) => {
                self.queries.saving = Some((key, doc));
                self.save_preferences(ctx, book);
            }
            Err(e) => d.notice = Some(e),
        }
    }
    fn switch_query(&mut self, ctx: &egui::Context, key: u64, database: String) {
        let w = &mut self.queries;
        let Some(d) = w.open.get_mut(&key) else {
            return;
        };
        if d.busy || d.switching.is_some() || w.saving.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let Some(base) = self.databases.get(&d.doc.owner) else {
            d.notice = Some(crate::catalog::CLOSED);
            return;
        };
        let mut target = base.target().clone();
        if database == target.database {
            d.retarget(&target);
            self.shell.tabs.invalidate_filter();
            w.alternate.remove(&key);
            return;
        }
        if !d.db_matches.contains(&database)
            && !self
                .db_lists
                .get(&target.id)
                .is_some_and(|page| page.rows.iter().any(|r| r.0 == database))
        {
            d.notice = Some(query::CONFLICT);
            return;
        }
        let login = base.authenticated().clone();
        target.database = database;
        let handoff = w
            .alternate
            .get_mut(&key)
            .and_then(|previous| crate::catalog::directory::Handoff::editor(&target, previous));
        d.db_lookup = None;
        d.db_request = false;
        w.pending_tasks.insert(key);
        d.switching = Some(crate::task::Task::start(
            &self.runtime,
            ctx,
            crate::catalog::CLOSED,
            async move {
                let pass = login.password()?;
                crate::adapter::open_using(&target, &pass, true, handoff).await
            },
        ));
    }
    pub(crate) fn poll_queries(&mut self, ctx: &egui::Context) {
        let w = &mut self.queries;
        if let Some(v) = self.vault.clone()
            && let Err(e) = w.recovery.tick(&mut w.open, v, &self.runtime, ctx)
        {
            self.notice = e.into();
        }
        w.alternate.retain(|key, _| w.open.contains_key(key));
        w.pending_tasks.retain(|&key| {
            let Some(d) = w.open.get_mut(&key) else {
                return false;
            };
            if let Some(result) = d.insert.as_mut().and_then(crate::task::Task::poll) {
                d.insert = None;
                d.busy = false;
                d.duration = d
                    .started
                    .take()
                    .map_or(std::time::Duration::ZERO, |t| t.elapsed());
                d.pane = 0;
                match result {
                    Ok(n) => d.affected = Some(n),
                    Err(msg) => d.error = Some(msg),
                }
                ctx.request_repaint();
            }
            if let Some(result) = d.switching.as_mut().and_then(crate::task::Task::poll) {
                d.switching = None;
                let reconnect = std::mem::take(&mut d.session.reconnecting);
                match result {
                    Ok(b) => {
                        if reconnect {
                            if !d.doc.matches(b.target())
                                || !self
                                    .shell
                                    .profile(&self.book, d.doc.owner)
                                    .is_some_and(|p| d.doc.belongs(p))
                            {
                                d.notice = Some(query::CONFLICT);
                                return false;
                            }
                            d.notice = Some("已重连，未自动执行 SQL。");
                            d.session.stale = d.result.is_some() || d.view.is_some();
                            d.pages = None;
                            d.risk = None;
                        } else {
                            d.retarget(b.target());
                        }

                        self.shell.tabs.invalidate_filter();
                        w.alternate.insert(key, b);
                    }
                    Err(msg) => d.notice = Some(msg),
                }
            }
            d.switching.is_some() || d.insert.is_some()
        });
        for b in w.alternate.values_mut() {
            let _ = b.poll(ctx);
        }
        for b in self.databases.values_mut().chain(w.alternate.values_mut()) {
            if let Some((key, result)) = b.reply.take()
                && let Some(d) = w.open.get_mut(&key)
            {
                d.busy = false;
                d.duration = d
                    .started
                    .take()
                    .map_or(std::time::Duration::ZERO, |t| t.elapsed());
                d.pane = usize::from(result.is_ok());
                d.notice = result
                    .as_ref()
                    .err()
                    .copied()
                    .filter(|e| matches!(*e, crate::catalog::CLOSED | crate::catalog::TIMEOUT));
                d.focus = w.active == Some(key);
                match result {
                    Ok(v) => {
                        d.session.fetched = Some(std::time::Instant::now());
                        d.session.stale = false;
                        let mut view = query::Results::new(&v);
                        view.size = view
                            .size
                            .min(crate::catalog::page_sizes(v.columns.len())[2]);
                        if let Some((page, size)) = d.pages.as_mut().and_then(|p| p.loading.take())
                        {
                            view.page = page;
                            view.size = size;
                        }
                        d.view = Some(view);
                        d.result = Some(v);
                        if w.active != Some(key) {
                            d.park_result(&mut Default::default());
                        }
                        d.error = None;
                    }
                    Err(e)
                        if d.pages.as_mut().and_then(|p| p.loading.take()).is_some()
                            && d.view.is_some() =>
                    {
                        // Keep the previous page, row selection and page number on failure.
                        d.notice = Some(e);
                        d.pane = 1;
                    }
                    Err(e) => {
                        d.pages = None;
                        d.result = None;
                        d.view = None;
                        d.error = Some(e);
                    }
                }
            }
        }
        if self.saving.is_some() {
            return;
        }
        if let Some((key, doc)) = w.saving.take()
            && let Some(d) = w.open.get_mut(&key)
            && self.book.queries.contains(&doc)
        {
            d.original = doc.text;
            if d.session.recovery_id.is_some() {
                d.session.due = Some(std::time::Instant::now());
                ctx.request_repaint();
            }
            d.doc.id = doc.id;
            w.reveal = Some(doc.id);
            d.doc.revision = doc.revision;
            d.error = None;
            d.refresh();
        }
        if let Some(id) = w.deleting.take()
            && !self.book.queries.iter().any(|q| q.id == id)
            && let Some((&key, _)) = w.open.iter().find(|(_, d)| d.doc.id == id)
        {
            self.dismiss_query(key);
        }
    }
    pub(in crate::ui) fn dismiss_query(&mut self, key: u64) {
        self.studio.structures.remove(&key);
        self.studio.objects.editors.remove(&key);
        self.queries.alternate.remove(&key);
        self.queries
            .recovery
            .remove_draft(self.queries.open.remove(&key));
        self.shell.tabs.close(Tab::Query(key));
        if self.queries.active == Some(key) {
            self.queries.active = None;
            if let Some(id) = self.selected {
                self.shell.tabs.open(Tab::Connection(id));
            }
        }
    }
    pub(super) fn query_confirm(&mut self, ctx: &egui::Context) {
        session::recover(self, ctx);
        let closing = self.queries.closing;
        let removing = self.queries.removing;
        let Some(title) = closing
            .and_then(|key| self.queries.open.get(&key).map(|d| d.doc.title.clone()))
            .or_else(|| {
                removing.and_then(|id| {
                    self.book
                        .queries
                        .iter()
                        .find(|q| q.id == id)
                        .map(|q| q.title.clone())
                })
            })
        else {
            return;
        };
        let mut yes = false;
        let mut cancel = false;
        let mut save = false;
        let response = super::modal(ctx, "query-confirm").show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 56.).clamp(222., 390.));
            crate::ui::theme::dialog_heading(
                ui,
                l(if closing.is_some() {
                    "查询尚未保存"
                } else {
                    "删除本机查询？"
                }),
            );
            ui.add_space(10.);
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() * 0.32).clamp(52., 122.))
                .show(ui, |ui| {
                    ui.add(egui::Label::new(title).wrap());
                });
            ui.add_space(16.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if closing.is_some_and(|k| {
                    !self.studio.objects.editors.contains_key(&k)
                        && !self.studio.structures.contains_key(&k)
                }) {
                    save = primary(ui, l("保存"));
                }
                yes = super::danger(
                    ui,
                    l(if closing.is_some() {
                        "放弃更改"
                    } else {
                        "删除"
                    }),
                );
                cancel = secondary(ui, l("取消"));
            });
        });
        if self.saving.is_some() {
            return;
        }
        if yes || save || cancel || response.should_close() {
            self.queries.closing = None;
            self.queries.removing = None;
        }
        if save && let Some(key) = closing {
            self.focus_query(key);
            self.save_query(ctx, key);
        } else if yes {
            if let Some(key) = closing {
                self.dismiss_query(key);
            } else if let Some(id) = removing {
                let mut book = self.book.clone();
                book.queries.retain(|q| q.id != id);
                self.queries.deleting = Some(id);
                self.save_preferences(ctx, book);
            }
        }
    }
    pub(super) fn query_page(&mut self, ui: &mut Ui, key: u64) {
        if let Some(mut sheet) = self.studio.structures.remove(&key) {
            sheet.show(self, ui, key);
            self.studio.structures.insert(key, sheet);
            return;
        }
        if self.studio.objects.editors.contains_key(&key) {
            self.object_page(ui, key);
            return;
        }
        session::session(self, ui, key);
        let Some(d) = self.queries.open.get_mut(&key) else {
            return;
        };
        let Some(p) = self.shell.profile(&self.book, d.doc.owner) else {
            return;
        };
        let protected = p.protect;
        let base = self.databases.get_mut(&p.id);
        let base_name = base.as_ref().map(|b| b.target().database.clone());
        let mut b = self.queries.alternate.get_mut(&key).or(base);
        let scoped = b.as_ref().map_or_else(|| p.clone(), |b| b.target().clone());
        let p = &scoped;
        let ready = b
            .as_ref()
            .is_some_and(|b| b.available() && d.doc.matches(p));
        match query::exchange::poll(d, &self.runtime, ui.ctx()) {
            Ok(Some(msg)) => super::feedback::success(ui.ctx(), msg),
            Err(e) => d.notice = Some(e),
            _ => {}
        }
        if let Some(res) = d.db_lookup.as_mut().and_then(crate::task::Task::poll) {
            d.db_lookup = None;
            match res {
                Ok(names) => d.db_matches = names,
                Err(msg) => d.notice = Some(msg),
            }
        }
        let (save, format, run, cancel, explain, compact) = ui
            .push_id(("query-page", key), |ui| {
                editor(
                    ui,
                    d,
                    p,
                    ready,
                    b.as_deref().map(Box::as_ref),
                    self.db_lists.get(&p.id),
                    base_name.as_deref(),
                )
            })
            .inner;
        if std::mem::take(&mut d.db_request) {
            let scope = b
                .as_ref()
                .map_or_else(|| p.clone(), |b| b.authenticated().clone());
            let term = d.db_search.trim().to_owned();
            d.db_lookup = Some(crate::task::Task::start(
                &self.runtime,
                ui.ctx(),
                crate::catalog::CLOSED,
                async move {
                    tokio::time::sleep(std::time::Duration::from_millis(160)).await;
                    tokio::time::timeout(
                        crate::catalog::metadata_timeout(&scope, 15),
                        crate::catalog::directory::matching_names(scope, term),
                    )
                    .await
                    .map_err(|_| crate::catalog::TIMEOUT)?
                },
            ));
        }
        super::sql_value::notice(ui, &mut d.notice);
        if d.switching.is_some() {
            return;
        }
        if let Some(choice) = d.choose.take() {
            self.switch_query(ui.ctx(), key, choice);
            ui.ctx().request_repaint();
            return;
        }
        if cancel
            && d.insert.is_none()
            && d.busy
            && let Some(b) = b
        {
            b.stop();
            d.notice = None;
            b.reply = Some((key, Err("查询已取消。")));
            return;
        }
        if let Some(pages) = d.pages.as_mut()
            && let Some((index, size)) = pages.request.take()
            && !run
            && !format
            && !d.busy
            && ready
            && d.exchange.is_none()
            && let Some(browser) = b.as_deref_mut()
        {
            match pages.original.page(index, size) {
                Ok(plan) => {
                    browser.begin(
                        p,
                        Request::Query(key, Box::new(plan)),
                        &self.runtime,
                        ui.ctx(),
                    );
                    if browser.loading() {
                        pages.loading = Some((index, size));
                        d.busy = true;
                        d.started = Some(std::time::Instant::now());
                        ui.ctx().request_repaint();
                    } else {
                        d.notice = Some("请重新执行查询以刷新结果。");
                    }
                }
                Err(e) => d.notice = Some(e),
            }
            return;
        }
        if (format || run) && !d.busy {
            let ansi_quotes = p.driver != "mysql";
            d.suggestions.clear();
            if run
                && (d.scope().trim().is_empty()
                    || d.doc.text.get(d.range.clone()).is_none()
                    || !ready
                    || !d.doc.matches(p))
            {
                d.notice = Some(if d.scope().trim().is_empty() {
                    "请先输入 SQL。"
                } else if !d.doc.matches(p) {
                    query::CONFLICT
                } else if !ready {
                    "请先在连接页读取表清单。"
                } else {
                    query::BLOCK
                });
                return;
            }
            if run {
                d.affected = None;
                d.pages = None;
                d.statement = d.scope().to_owned();
                d.pane = usize::from(d.result.is_some());
                d.duration = std::time::Duration::ZERO;
            }
            d.focus = true;
            if !d.range.is_empty() && d.doc.text.get(d.range.clone()).is_none() {
                d.error = Some(query::BLOCK);
            } else if d.scope().trim().is_empty() {
                d.notice = Some("请先输入 SQL。");
            } else if format {
                match query::layout::format_for(d.scope(), &p.driver, compact) {
                    Ok(value) => {
                        if d.range.is_empty() {
                            d.doc.text = value;
                        } else {
                            d.doc.text.replace_range(d.range.clone(), &value);
                        }
                        d.range = 0..0;
                        d.edited();
                    }
                    Err(e) => d.notice = Some(e),
                }
            } else if !d.doc.matches(p) {
                d.error = Some(query::CONFLICT);
            } else if let Some(b) = b.as_deref_mut()
                && ready
                && !d.busy
            {
                let parsed = query::read::prepare(d.scope(), p, b.tables()).and_then(|mut plan| {
                    if explain {
                        match &mut plan {
                            query::read::Plan::Table(v) => v.explain = true,
                            query::read::Plan::Report(r) => r.explain = true,
                            _ => return Err("请先输入表查询。"),
                        }
                        d.statement = plan.formatted(ansi_quotes);
                        if p.driver == "dm" {
                            d.statement = d.statement.replacen("EXPLAIN ", "EXPLAIN FOR ", 1);
                        }
                    }
                    Ok(plan)
                });
                match parsed {
                    Ok(plan) => {
                        let plan = if plan.pageable() {
                            let Ok(slice) = plan.editor_page() else {
                                d.notice = Some(query::BLOCK);
                                return;
                            };
                            d.pages = Some(Box::new(query::ReadPages {
                                original: plan,
                                request: None,
                                loading: None,
                            }));
                            slice
                        } else {
                            plan
                        };
                        d.selected = !d.range.is_empty() && d.range.len() != d.doc.text.len();
                        b.begin(
                            p,
                            Request::Query(key, Box::new(plan)),
                            &self.runtime,
                            ui.ctx(),
                        );
                        d.busy = b.loading();
                        d.started = d.busy.then(std::time::Instant::now);
                        ui.ctx().request_repaint();
                        d.search.clear();
                        d.field = None;
                        d.error = None;
                    }
                    Err(e) => {
                        if run {
                            d.selected = !d.range.is_empty() && d.range.len() != d.doc.text.len();
                            d.risk = query::read::warning(d.scope());
                        }
                        let insert = run && !explain && {
                            let mut words = d.statement.split_ascii_whitespace();
                            let first = words.next().unwrap_or_default();
                            first
                                .get(..6)
                                .is_some_and(|s| s.eq_ignore_ascii_case("insert"))
                                || (p.driver == "dm"
                                    && first.eq_ignore_ascii_case("set")
                                    && words
                                        .next()
                                        .is_some_and(|s| s.eq_ignore_ascii_case("identity_insert")))
                        };
                        let message = if insert {
                            if protected || p.protect {
                                Some(manage::PROTECTED)
                            } else {
                                transfer::insert_target(p, &d.statement).err()
                            }
                        } else if d.risk.is_some() {
                            Some("当前编辑器不支持执行此类语句，未修改数据。")
                        } else {
                            Some(e)
                        };
                        d.risk = message.is_none().then_some("确认插入数据");
                        d.error = message;
                        d.pane = 0;
                        d.result = None;
                        d.view = None;
                    }
                }
            } else {
                d.error = Some("请先在连接页读取表清单。");
            }
        }
        if let Some(warning) = d.risk {
            let mut back = false;
            let mut submit = false;
            let target = transfer::insert_target(p, &d.statement);
            let response = super::modal(ui.ctx(), "query-risk").show(ui.ctx(), |ui| {
                let bounds = ui.ctx().content_rect();
                ui.set_width((bounds.width() - 56.).clamp(218., 492.));
                crate::ui::theme::dialog_heading(ui, l(warning));
                ui.add_space(10.);
                let content = (bounds.height() - 180.).clamp(100., 310.);
                egui::ScrollArea::vertical()
                    .id_salt("insert-target")
                    .max_height(content * 0.45)
                    .show(ui, |ui| {
                        if let Ok(t) = &target {
                            ui.add(
                                egui::Label::new(super::bold(
                                    &format!("{}.{}", t.schema, t.name),
                                    14.,
                                ))
                                .wrap(),
                            );
                        }
                        ui.add(
                            egui::Label::new(format!(
                                "{} · {} · {}:{} · {}",
                                p.name,
                                p.label(),
                                p.host,
                                p.port,
                                p.database
                            ))
                            .wrap(),
                        );
                    });
                ui.separator();
                ui.caption(l(if d.selected {
                    "选中语句"
                } else {
                    "全部语句"
                }));
                egui::ScrollArea::both()
                    .id_salt("insert-sql")
                    .max_height(content * 0.55)
                    .show(ui, |ui| {
                        ui.monospace(&d.statement);
                    });
                ui.add_space(16.);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    submit = ui
                        .add_enabled_ui(
                            ready && !protected && !p.protect && target.is_ok() && !d.busy,
                            |ui| primary(ui, l("确认执行")),
                        )
                        .inner;
                    back = secondary(ui, l("返回修改"));
                });
            });
            if submit {
                let scope = b
                    .as_ref()
                    .map_or_else(|| p.clone(), |b| b.authenticated().clone());
                let sql = d.statement.clone();
                d.risk = None;
                d.busy = true;
                d.started = Some(std::time::Instant::now());
                self.queries.pending_tasks.insert(key);
                d.insert = Some(crate::task::Task::start(
                    &self.runtime,
                    ui.ctx(),
                    manage::UNKNOWN,
                    async move {
                        tokio::time::timeout(
                            std::time::Duration::from_secs(30),
                            transfer::submit_insert(&scope, &sql),
                        )
                        .await
                        .map_err(|_| manage::UNKNOWN)?
                    },
                ));
            } else if back || response.should_close() {
                d.statement.clear();
                d.risk = None;
                d.focus = true;
            }
        }
        if save {
            self.save_query(ui.ctx(), key);
        }
    }
}
fn db_cursor(
    names: &[&str],
    current: &str,
    previous: Option<&str>,
    term: &str,
    direction: i8,
) -> Option<usize> {
    if names.is_empty() {
        return None;
    }
    let at = previous
        .and_then(|v| names.iter().position(|n| *n == v))
        .or_else(|| {
            if term.is_empty() {
                names.iter().position(|n| *n == current)
            } else {
                names.iter().position(|n| n.to_lowercase() == term)
            }
        })
        .unwrap_or(0);
    Some(match direction {
        -1 => (at + names.len() - 1) % names.len(),
        1 => (at + 1) % names.len(),
        _ => at,
    })
}

fn database_picker(
    ui: &mut Ui,
    d: &mut Draft,
    p: &Profile,
    width: f32,
    page: Option<&crate::catalog::directory::Page>,
    base: Option<&str>,
) {
    let id = ui.id().with("query-db");
    let cursor_id = id.with("cursor");
    let open = egui::Popup::is_id_open(ui.ctx(), id);
    let (rect, hit) = ui.allocate_exact_size(vec2(width, 28.), egui::Sense::click());
    super::theme::picker_face(ui, rect, &hit, open);
    let label = rect.with_max_x(rect.right() - 22.);
    let clipped = super::cells::cell(
        ui,
        label,
        &p.database,
        false,
        ui.visuals().text_color(),
        false,
    );
    hit.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::ComboBox,
            ui.is_enabled(),
            format!("{} · {}", l("选择数据库"), p.database),
        )
    });
    if !open {
        super::cells::overflow(&hit, clipped, &p.database);
    }
    let frame = super::theme::popup(ui).inner_margin(6);
    let inner = rect.width().max(178.) - frame.total_margin().sum().x;
    if hit.clicked() || (!open && hit.is_pointer_button_down_on()) {
        ui.data_mut(|data| data.remove::<String>(cursor_id));
        d.db_search.clear();
        d.db_matches.clear();
        d.db_lookup = None;
    }
    let presented = egui::Popup::from_toggle_button_response(&hit)
        .id(id)
        .align(egui::RectAlign::BOTTOM_END)
        .align_alternatives(&[])
        .width(inner)
        .gap(4.)
        .frame(frame)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(inner);
            ui.spacing_mut().item_spacing.y = 3.;
            let search_id = id.with("search");
            let (direction, enter) = super::picker_keys(ui, search_id);
            let search = super::search_input(
                ui,
                search_id,
                &mut d.db_search,
                l("搜索数据库"),
                "",
                28.,
                256,
            );
            if !open || ui.is_sizing_pass() {
                search.request_focus();
            }
            if search.changed() {
                ui.data_mut(|data| data.remove::<String>(cursor_id));
                d.db_matches.clear();
                d.db_lookup = None;
                d.db_request =
                    page.is_some_and(|x| x.more || x.index != 0) && !d.db_search.trim().is_empty();
            }
            let term = d.db_search.trim().to_lowercase();
            let mut seen = std::collections::HashSet::new();
            let entries = page
                .into_iter()
                .flat_map(|page| page.rows.iter().map(|r| r.0.as_str()));
            let names = base
                .into_iter()
                .chain([p.database.as_str()])
                .chain(entries)
                .chain(d.db_matches.iter().map(String::as_str))
                .filter(|s| {
                    seen.insert(*s) && (term.is_empty() || s.to_lowercase().contains(&term))
                })
                .collect::<Vec<_>>();
            let previous = ui.data(|data| data.get_temp::<String>(cursor_id));
            let cursor = db_cursor(&names, &p.database, previous.as_deref(), &term, direction);
            let highlighted = cursor.map(|i| names[i]);
            // The checkmark tracks the saved selection. Only an explicit
            // keyboard move should compete with the pointer for the highlight.
            let navigating = direction != 0
                || (previous.is_some() && ui.input(|i| i.pointer.delta() == egui::Vec2::ZERO));
            if !navigating && previous.is_some() {
                ui.data_mut(|data| data.remove::<String>(cursor_id));
            }
            let row_height = super::theme::CONTROL;
            let stride = row_height + ui.spacing().item_spacing.y;
            if direction != 0
                && let Some(value) = highlighted
            {
                ui.data_mut(|data| data.insert_temp(cursor_id, value.to_owned()));
            }
            if names.is_empty() && d.db_lookup.is_none() && !d.db_request {
                ui.caption(l("无匹配项"));
            }
            if d.db_lookup.is_some() {
                super::inline_loading(ui);
            }
            let mut chosen = highlighted
                .filter(|_| enter && !search.changed())
                .map(str::to_owned);
            let row = |ui: &mut Ui, name: &str| {
                let current = name == p.database;
                let slide = super::theme::Slide::menu(ui);
                let (rect, mut hit) = ui.allocate_exact_size(
                    vec2(ui.available_width(), row_height),
                    egui::Sense::click_and_drag(),
                );
                super::theme::popup_option(
                    ui,
                    slide,
                    &mut hit,
                    current,
                    navigating && highlighted == Some(name),
                );
                hit.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        ui.is_enabled(),
                        current,
                        name,
                    )
                });
                let color = ui.visuals().text_color();
                let clipped = super::cells::cell(
                    ui,
                    rect.with_min_x(rect.left() + 23.),
                    name,
                    false,
                    color,
                    false,
                );
                super::cells::overflow(&hit, clipped, name);
                hit.clicked()
            };
            let height = (ui.ctx().content_rect().bottom() - rect.bottom() - 74.)
                .clamp(row_height * 2., stride * 5. - ui.spacing().item_spacing.y);
            if names.len() as f32 * stride - ui.spacing().item_spacing.y <= height {
                for name in &names {
                    if row(ui, name) {
                        chosen = Some((*name).to_owned());
                    }
                }
            } else {
                let mut scroll = egui::ScrollArea::vertical().id_salt(id).max_height(height);
                if (direction != 0 || search.changed() || !open)
                    && let Some(index) = cursor
                {
                    scroll = scroll.vertical_scroll_offset(
                        (index as f32 * stride - (height - row_height) * 0.5).max(0.),
                    );
                }
                scroll.auto_shrink([false, true]).show_rows(
                    ui,
                    row_height,
                    names.len(),
                    |ui, range| {
                        for i in range {
                            if row(ui, names[i]) {
                                chosen = Some(names[i].to_owned());
                            }
                        }
                    },
                );
            }
            if let Some(name) = chosen {
                if name != p.database || !d.doc.matches(p) {
                    d.choose = Some(name);
                }
                ui.close();
            }
        });
    super::theme::drag_open(ui, &hit, id);
    #[cfg(test)]
    if open
        && presented.is_some()
        && let Some(area) = ui.ctx().memory(|m| m.area_rect(id))
        && !ui.is_sizing_pass()
    {
        assert!(
            (rect.right() - area.right()).abs() < 2.
                && (rect.width().max(178.) - area.width()).abs() < 2.,
            "{rect:?} {area:?}"
        );
    }
    if presented.is_none() {
        d.db_lookup = None;
    }
}

fn result_pager(
    ui: &mut Ui,
    page: usize,
    size: usize,
    count: usize,
    more: bool,
    width: usize,
) -> Option<(usize, usize)> {
    let mut chosen = page;
    let mut rows = size;
    ui.horizontal(|ui| {
        ui.set_height(32.);
        if ui.available_width() >= 450. {
            let start = page * size;
            let label = if count == 0 {
                format!("0 {}", l("行"))
            } else {
                format!("{}–{} {}", start + 1, start + count, l("行"))
            };
            ui.caption(label);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if super::database::turn(ui, false, more && page < crate::catalog::paging::MAX_INDEX) {
                chosen += 1;
            }
            let total = super::pager::Total::remote_page(page, more, count == 0);
            if let Some(to) = super::pager::jump(ui, page, total, false).page {
                chosen = to;
            }
            if super::database::turn(ui, true, page > 0) {
                chosen = page - 1;
            }
            crate::ui::theme::combo("result-size")
                .width(105.)
                .selected_text(format!("{} {}", size, l("行 / 页")))
                .show_ui(ui, |ui| {
                    for n in crate::catalog::page_sizes(width) {
                        crate::ui::theme::choice(
                            ui,
                            &mut rows,
                            n,
                            format!("{} {}", n, l("行 / 页")),
                        );
                    }
                });
        });
    });
    if size != rows {
        Some((0, rows))
    } else {
        (page != chosen).then_some((chosen, size))
    }
}

fn editor(
    ui: &mut Ui,
    d: &mut Draft,
    p: &Profile,
    ready: bool,
    b: Option<&crate::catalog::Browser>,
    page: Option<&crate::catalog::directory::Page>,
    base: Option<&str>,
) -> (bool, bool, bool, bool, bool, bool) {
    if d.busy || d.switching.is_some() || d.session.stale || d.db_lookup.is_some() {
        ui.horizontal_wrapped(|ui| {
            if d.session.stale {
                ui.caption(format!(
                    "{} · {} s",
                    l("旧结果，执行查询可刷新"),
                    d.session.fetched.map_or(0, |t| t.elapsed().as_secs())
                ));
            }
            if d.busy {
                ui.caption(l("正在执行查询"));
                if secondary(ui, l("检查锁等待")) {
                    d.session.inspect = true;
                }
            } else if d.switching.is_some() {
                ui.caption(l("正在连接目标库"));
            } else if d.db_lookup.is_some() {
                ui.caption(l("正在读取库列表"));
            }
        });
    }
    let mut cancel = false;
    let mut save = false;
    let mut format = false;
    let mut explain = false;
    let mut compact = false;
    let mut run = false;
    ui.spacing_mut().item_spacing.y = 0.;
    super::database::tools(ui, |ui| {
        let selected = !d.range.is_empty();
        let title = if d.busy {
            "取消查询"
        } else if selected {
            "执行选中"
        } else {
            "执行全部"
        };
        let pressed = ui
            .add_enabled_ui((ready || d.busy) && d.insert.is_none(), |ui| {
                let color = if d.busy {
                    super::theme::colors(ui).warn
                } else {
                    super::success(ui)
                };
                ui.add(
                    super::plain(
                        egui::RichText::new(format!(
                            "{}  {}",
                            if d.busy { "■" } else { "▶" },
                            l(title)
                        ))
                        .strong()
                        .color(color),
                    )
                    .tint(color.gamma_multiply(0.09))
                    .min_size(vec2(84., 28.)),
                )
                .on_hover_text(if d.busy {
                    l("取消查询").to_owned()
                } else {
                    crate::ui::shortcuts::Action::Execute.hint(ui.ctx(), l("执行查询"))
                })
                .clicked()
            })
            .inner;
        cancel |= pressed && d.busy;
        run |= pressed && !d.busy;
        ui.add_enabled_ui(!d.busy && d.switching.is_none(), |ui| {
            let show_plan = ui.available_width() > 426.;
            if show_plan {
                explain = ui
                    .add_enabled_ui(ready, |ui| secondary(ui, l("执行计划")))
                    .inner;
                run |= explain;
            }
            ui.separator();
            let show_format = d.exchange.is_some() || ui.available_width() > 245.;
            if show_format {
                format = secondary(ui, l("格式化"));
            }
            let show_compact = show_format && ui.available_width() > 274.;
            if show_compact {
                compact = secondary(ui, l("压缩"));
                format |= compact;
            }
            if d.exchange.is_some() {
                super::inline_loading(ui);
            } else {
                use query::exchange::Format;
                let compact_menu = !show_plan || !show_format || !show_compact;
                let hit =
                    super::icon_button(ui, "more-actions", l("更多操作"), crate::ui::TOOL_BUTTON);
                egui::Popup::menu(&hit).show(|ui| {
                    ui.set_width(super::MENU_WIDTH);
                    session::menu(ui, d);
                    if compact_menu {
                        if !show_plan
                            && ui
                                .add_enabled_ui(ready, |ui| {
                                    menu_item(ui, "plan", l("执行计划")).clicked()
                                })
                                .inner
                        {
                            explain = true;
                            run = true;
                            ui.close();
                        }
                        if !show_format && menu_item(ui, "format", l("格式化")).clicked() {
                            format = true;
                            ui.close();
                        }
                        if !show_compact && menu_item(ui, "compress", l("压缩")).clicked() {
                            compact = true;
                            format = true;
                            ui.close();
                        }
                        ui.separator();
                    }
                    for (fmt, icon, title, enabled) in [
                        (Format::Open, "folder", "打开 SQL 文件", true),
                        (
                            Format::Sql,
                            "download",
                            "导出 SQL",
                            !d.doc.text.trim().is_empty(),
                        ),
                        (Format::Csv, "download", "导出结果 CSV", d.result.is_some()),
                        (
                            Format::Json,
                            "download",
                            "导出结果 JSON",
                            d.result.is_some(),
                        ),
                    ] {
                        if matches!(fmt, Format::Csv) {
                            ui.separator();
                        }
                        if ui
                            .add_enabled_ui(enabled, |ui| menu_item(ui, icon, l(title)).clicked())
                            .inner
                        {
                            if matches!(fmt, Format::Open) && !d.doc.text.trim().is_empty() {
                                d.notice = Some("请在空白查询中打开 SQL 文件。");
                            } else {
                                match fmt.choose(d, ui.ctx()) {
                                    Ok(job) => d.exchange = Some(job),
                                    Err(e) => d.notice = Some(e),
                                }
                            }
                            ui.close();
                        }
                    }
                });
            }
            save = ui
                .add_enabled_ui(d.can_save(), |ui| {
                    super::icon_button(
                        ui,
                        "cell-save",
                        &crate::ui::shortcuts::Action::Save.hint(ui.ctx(), l("保存")),
                        crate::ui::TOOL_BUTTON,
                    )
                    .clicked()
                })
                .inner;
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let width = ui.available_width().clamp(68., 194.);
            ui.add_enabled_ui(
                !d.busy && d.switching.is_none() && d.exchange.is_none() && page.is_some(),
                |ui| {
                    database_picker(ui, d, p, width, page, base);
                },
            );
        });
    });
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    if super::database::shortcuts(ui) {
        save |= crate::ui::shortcuts::Action::Save.take(ui.ctx()) && d.can_save();
        run |= crate::ui::shortcuts::Action::Execute.take(ui.ctx());
    }
    let height = (ui.available_height() - 7.).max(150.);
    let h = (height * d.ratio).clamp(70., height - 75.);
    ui.allocate_ui(vec2(ui.available_width(), h), |ui| {
        ui.set_height(h);
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(17, 14))
            .show(ui, |ui| {
                let size = ui.available_size();
                egui::ScrollArea::both()
                    .id_salt("code")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut layout = |u: &Ui, b: &dyn egui::TextBuffer, _: f32| {
                            super::viewer::code_layout(
                                u,
                                b,
                                if p.driver == "dm" { "dm" } else { "sql" },
                            )
                        };
                        let editor_id = ui.id().with("sql-text");
                        if ui.memory(|m| m.has_focus(editor_id)) {
                            ui.input_mut(|i| {
                                i.events.retain(|event| {
                                    if let egui::Event::Paste(text) = event
                                        && text.contains('\0')
                                    {
                                        d.error = Some(query::INVALID);
                                        run = false;
                                        save = false;
                                        return false;
                                    }
                                    true
                                })
                            });
                        }
                        let keys = super::sql_completion::keys(ui, d, editor_id);
                        let edit = egui::TextEdit::multiline(&mut d.doc.text)
                            .id(editor_id)
                            .interactive(!d.busy)
                            .code_editor()
                            .font(egui::FontId::monospace(14.))
                            .frame(false)
                            .margin(egui::Margin::ZERO)
                            .min_size(size - vec2(5., 3.))
                            .desired_width((size.x - 5.).max(16.))
                            .hint_text(super::placeholder(ui, l("输入 SQL")))
                            .layouter(&mut layout);
                        let out = super::caret::code_edit(ui, edit);
                        if d.focus && !d.busy && ui.is_enabled() {
                            out.response.request_focus();
                            d.focus = false;
                        }
                        if out.response.changed() {
                            d.edited();
                        }
                        if out.response.has_focus()
                            && let Some(sel) = out.cursor_range
                        {
                            let r = sel.as_sorted_char_range();
                            let byte = |n: usize| {
                                d.doc
                                    .text
                                    .char_indices()
                                    .nth(n)
                                    .map_or(d.doc.text.len(), |(i, _)| i)
                            };
                            d.range = byte(r.start)..byte(r.end);
                        }
                        if let Some(b) = b {
                            super::sql_completion::show(ui, d, b, out, keys);
                        }
                    });
            });
    });
    let (r, drag) = ui.allocate_exact_size(vec2(ui.available_width(), 7.), egui::Sense::drag());
    ui.painter().rect_filled(r, 0., super::rail_color(ui));
    ui.painter().hline(
        r.center().x - 28. ..=r.center().x + 28.,
        r.center().y,
        stroke,
    );
    if drag
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .dragged()
    {
        d.ratio = (d.ratio + ui.input(|i| i.pointer.delta().y) / height).clamp(0.15, 0.85);
    }
    if d.busy || d.switching.is_some() || d.exchange.is_some() {
        let rect = ui.available_rect_before_wrap();
        if d.busy && d.result.is_none() {
            super::loading_panel(ui, rect, false);
            return (save, format, run, cancel, explain, compact);
        }
        super::progress_line(ui, rect.translate(vec2(0., -3.)));
        if d.busy {
            super::hold_content(ui);
        }
    }
    if d.result.is_some() || d.error.is_some() || !d.statement.is_empty() {
        super::sql_results::bar(ui, d, &p.driver);
    }
    if d.pane == 0 || d.error.is_some() {
        super::sql_results::summary(ui, d);
    } else if let Some(v) = &mut d.result
        && let Some(view) = &mut d.view
    {
        if v.columns.first().is_some_and(|c| c.1 == "plan") {
            super::sql_results::plan(ui, v, d.pane == 2);
            return (save, format, run, cancel, explain, compact);
        }
        view.filter(v, "", None);
        let count = view.rows.len();
        let size = view.size;
        let start = view.page * size;
        let id = ui.id().with(("query-grid", d.doc.owner, d.doc.id));
        let mut find =
            super::sql_grid::find(ui, id, v, &mut d.search, &mut d.field, &mut view.matches);
        find.ansi_quotes = p.driver != "mysql";
        find.actions = Some(&mut view.selection);
        let height = (ui.available_height() - if d.pages.is_some() { 42. } else { 0. }).max(24.);
        find.viewport_height = Some(height);
        let scroll = egui::ScrollArea::both()
            .id_salt(("results", view.page, size, view.version))
            .max_height(height)
            .auto_shrink([false, false]);
        let rect = super::sql_grid::draw(ui, scroll, v, &view.rows, start, &mut find);
        if let Some((r, c)) = find.detail.or(find.edit) {
            super::studio::inspect_result(ui, v, r, c, find.anchor);
        }
        if let Some(j) = find.sort {
            view.sort(v, j);
            ui.ctx().request_repaint();
        }
        if let Some(pages) = &mut d.pages {
            super::cells::line(ui, rect);
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(13, 4))
                .show(ui, |ui| {
                    ui.add_enabled_ui(
                        ready && !d.busy && d.exchange.is_none() && d.switching.is_none(),
                        |ui| {
                            pages.request =
                                result_pager(ui, view.page, size, count, v.more, v.columns.len());
                        },
                    );
                });
        }
    }
    (save, format, run, cancel, explain, compact)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    // Locate controls by their painted label so the checks also cover hit boxes and popup layering.
    pub(in crate::ui) fn click_labels(
        mut draw: impl FnMut(&mut Ui),
        steps: &[(&str, egui::PointerButton)],
    ) -> Vec<String> {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        super::super::theme::install(&ctx);
        let mut copied = Vec::new();
        let mut clock = 0.;
        for &(label, button) in steps {
            let mut hit: Option<egui::Pos2> = None;
            for tick in 0..6 {
                let mut events = Vec::new();
                if let Some(input) = label.strip_prefix("type:") {
                    if tick == 4 {
                        events.push(egui::Event::Text(input.to_owned()));
                    }
                } else if tick >= 3 {
                    assert!(hit.is_some(), "missing {label}");
                    let pos = hit.unwrap_or_default();
                    events.push(egui::Event::PointerMoved(pos));
                    if tick >= 4 {
                        events.push(egui::Event::PointerButton {
                            pos,
                            button,
                            pressed: tick == 4,
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                }
                clock += 0.08;
                let out = ctx.run(
                    egui::RawInput {
                        time: Some(clock),
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(830., 560.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| draw(ui));
                    },
                );
                for cmd in out.platform_output.commands {
                    if let egui::OutputCommand::CopyText(s) = cmd {
                        copied.push(s);
                    }
                }
                if tick < 3 {
                    hit = out.shapes.iter().find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            Some(t.pos + t.galley.size() * 0.5)
                        }
                        _ => None,
                    });
                }
            }
        }
        copied
    }
    #[test]
    fn sql_toolbar_and_header_clicks() -> Result<(), &'static str> {
        use egui::PointerButton::{Primary, Secondary};
        let mut p = Profile::new("mysql");
        p.database = "alpha".into();
        let page = crate::catalog::directory::Page {
            handoff: None,
            login: None,
            rows: vec![("beta".into(), String::new(), String::new())],
            index: 0,
            more: false,
            filter: String::new(),
            visible: false,
        };
        let mut ws = Workspace::default();
        let id = ws.insert(Document::new(&p, None, "query".into()))?;
        let d = ws.open.get_mut(&id).ok_or("missing")?;
        click_labels(
            |ui| {
                editor(ui, d, &p, true, None, Some(&page), Some("alpha"));
            },
            &[("alpha", Primary), ("type:et", Primary), ("beta", Primary)],
        );
        assert_eq!(d.db_search, "et");
        assert_eq!(d.choose.as_deref(), Some("beta"));
        let v = crate::catalog::Preview::fixture();
        let rows: Vec<_> = (0..v.rows.len()).collect();
        let copied = click_labels(
            |ui| {
                let mut grid = super::super::sql_grid::Grid::default();
                super::super::sql_grid::draw(ui, egui::ScrollArea::both(), &v, &rows, 0, &mut grid);
                assert!(grid.sort.is_none());
            },
            &[("field_0", Secondary), (l("复制字段名"), Primary)],
        );
        assert_eq!(copied, ["field_0"]);
        let mut v = v;
        v.columns.truncate(3);
        v.columns[1].0 = "select".into();
        v.columns[2].0 = "a\"b\x60c".into();
        for (label, ansi, expected) in [
            (
                "复制全部列名 · SQL",
                false,
                "\x60field_0\x60, \x60select\x60, \x60a\"b\x60\x60c\x60",
            ),
            (
                "复制全部列名 · SQL",
                true,
                "\"field_0\", \"select\", \"a\"\"b\x60c\"",
            ),
            (
                "复制全部列名 · JSON",
                false,
                "[\"field_0\",\"select\",\"a\\\"b\x60c\"]",
            ),
        ] {
            let copied = click_labels(
                |ui| {
                    let mut grid = super::super::sql_grid::Grid::default();
                    grid.ansi_quotes = ansi;
                    super::super::sql_grid::draw(
                        ui,
                        egui::ScrollArea::both(),
                        &v,
                        &[],
                        0,
                        &mut grid,
                    );
                },
                &[("field_0", Secondary), (l(label), Primary)],
            );
            assert_eq!(copied, [expected]);
        }
        Ok(())
    }
    #[test]
    fn named_view_headers_copy_real_fields_without_enabling_sort() {
        use egui::PointerButton::{Primary, Secondary};
        let mut view = crate::catalog::Preview::fixture();
        view.table.base = false;
        view.pk.clear();
        let copied = click_labels(
            |ui| {
                let mut grid = super::super::sql_grid::Grid::default();
                super::super::sql_grid::draw(
                    ui,
                    egui::ScrollArea::both(),
                    &view,
                    &[0],
                    0,
                    &mut grid,
                );
                assert!(grid.sort.is_none() && grid.edit.is_none());
            },
            &[
                ("field_0", Primary),
                ("field_1", Secondary),
                (l("复制字段名"), Primary),
            ],
        );
        assert_eq!(copied, ["field_1"]);
    }
    #[test]
    fn keyboard_database_selection_preserves_identity() {
        let names = ["dev_aux", "dev", "prod"];
        assert_eq!(db_cursor(&names, "prod", None, "", 0), Some(2));
        assert_eq!(db_cursor(&names, "prod", None, "dev", 0), Some(1));
        assert_eq!(db_cursor(&names, "prod", None, "", 1), Some(0));
        assert_eq!(db_cursor(&names, "prod", Some("dev_aux"), "", -1), Some(2));
        assert_eq!(
            db_cursor(&["prod", "dev"], "prod", Some("dev"), "", 0),
            Some(1)
        );
        assert_eq!(db_cursor(&[], "prod", None, "", 1), None);
    }
    #[test]
    fn results_restore_original_order_and_nulls() {
        let mut v = crate::catalog::Preview::fixture();
        let before = (v.rows.clone(), v.nulls.clone());
        let mut view = query::Results::new(&v);
        for direction in [Some(false), Some(true), None] {
            let next = crate::catalog::paging::Order::cycle(&v, 0).map(|o| o.descending);
            assert_eq!(next, direction);
            view.sort(&mut v, (0, next));
        }
        assert_eq!((v.rows, v.nulls), before);
    }
    #[test]
    fn query_pager_frame() -> crate::ui::ops_lab::TestResult {
        use crate::ui::{ops_lab::scene, test_frame::Capture, theme};
        let mut ws = Workspace::default();
        let mut p = Profile::new("postgres");
        p.database = "analytics".into();
        let mut v = crate::catalog::Preview::fixture();
        v.rows = v.rows.into_iter().cycle().take(300).collect();
        v.nulls = v.nulls.into_iter().cycle().take(300).collect();
        v.more = true;
        let id = ws.insert(Document::new(&p, Some(&v.table), "orders".into()))?;
        let d = ws.open.get_mut(&id).ok_or("document")?;
        d.pages = Some(Box::new(query::ReadPages {
            original: query::read::parse_for(&d.doc.text, &p, [&v.table].into_iter())?,
            loading: None,
            request: None,
        }));
        d.view = Some(query::Results::new(&v));
        d.result = Some(v);
        d.statement = d.doc.text.clone();
        d.pane = 1;
        let dir = std::env::var_os("FDSHELL_DM_FORM_SHOTS").map(std::path::PathBuf::from);
        let rt = tokio::runtime::Runtime::new()?;
        for width in [500., 960.] {
            let ctx = scene();
            theme::reduce_motion(&ctx, true);
            let mut capture = dir.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
            let mut found = false;
            for frame in 0..5 {
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, 518.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            editor(ui, d, &p, true, None, None, None);
                        });
                    },
                );
                for shape in &out.shapes {
                    if let egui::Shape::Text(t) = &shape.shape
                        && t.galley.text().contains("300")
                    {
                        found |= t.pos.y < 518. && t.pos.x > 0.;
                    }
                }
                if let (Some(dir), Some(c)) = (&dir, &mut capture) {
                    let path = dir.join(format!("query-{width}.png"));
                    c.push(&ctx, &out, (frame == 4).then_some(path.as_path()))?;
                }
            }
            assert!(found, "missing page control at {width}");
        }
        Ok(())
    }
    #[test]
    fn query_frames() -> Result<(), &'static str> {
        let mut ws = Workspace::default();
        let p = Profile::new("mysql");
        let v = crate::catalog::Preview::fixture();
        let id = ws.insert(Document::new(&p, Some(&v.table), "test".into()))?;
        let d = ws.open.get_mut(&id).ok_or("missing")?;
        d.view = Some(query::Results::new(&v));
        d.result = Some(v);
        d.statement = d.doc.text.clone();
        let original = d.statement.clone();
        d.doc.text = "SELECT 42".into();
        d.pane = 1;
        d.edited();
        assert!(d.view.is_some() && d.result.is_some() && d.pane == 1);
        assert_eq!(d.statement, original);
        super::super::frame_tests::measure("sql-editor", |ui, i| {
            d.busy = i % 4 == 1;
            d.pane = usize::from(i % 4 != 2);
            editor(ui, d, &p, true, None, None, None);
        });
        Ok(())
    }
}
