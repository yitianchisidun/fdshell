//! fdshell Windows desktop client.
#![windows_subsystem = "windows"]
mod adapter;
mod askpass;
mod catalog;
mod child_io;
mod docker;
mod files;
mod graphics;
mod hints;
mod instance;
mod keys;
mod locale;
mod mcp;
mod model;
mod mqtt;
mod output;
mod query;
mod queue;
mod raster;
mod reference;
mod search;
mod storage;
mod task;
mod terminal;
mod ui;
mod upload;

use adapter::{Answer, Report};
use eframe::egui;
use fdshell_catalog::{Category, SERVICES};
use fdshell_contracts::Action;
use fdshell_session::Session;
use locale::Language;
use model::{Book, Profile};
use std::sync::Arc;
use storage::Vault;
use tokio::{runtime::Runtime, sync::oneshot, task::JoinHandle};
use zeroize::Zeroizing;

type Saved = Result<(Book, Option<u64>), &'static str>;
struct Probe {
    handle: JoinHandle<()>,
    // Only fresh opens and explicit tests carry an owner and elapsed time.
    reply: oneshot::Receiver<(Answer, Option<(u64, u128)>)>,
}
impl Drop for Probe {
    fn drop(&mut self) {
        self.handle.abort();
    }
}
type External = oneshot::Receiver<Result<(), &'static str>>;
struct Desktop {
    mcp: mcp::Hub,
    journal: Option<mcp::journal::Journal>,
    external: Option<External>,
    terminals: std::collections::HashMap<u64, terminal::Terminal>,
    shell: ui::ShellState,
    presentation: Option<ui::presentation::Startup>,
    layout: ui::layout::Layout,
    library: reference::Library,
    upload_slots: Arc<tokio::sync::Semaphore>,
    runtime: Runtime,
    vault: Option<Arc<Vault>>,
    lock_screen: Option<ui::lock::Prompt>,
    book: Book,
    saving: Option<oneshot::Receiver<Saved>>,
    probe: Option<Probe>,
    key_tabs: keys::workspace::Workspace,
    directory: Option<Box<keys::directory::Page>>,
    studio: ui::studio::Studio,
    db_lists: std::collections::HashMap<u64, catalog::directory::Page>,
    databases: std::collections::HashMap<u64, Box<catalog::Browser>>,
    consoles: std::collections::HashMap<u64, keys::console::Console>,
    queries: query::Workspace,
    active_console: Option<u64>,
    engines: std::collections::HashMap<u64, ui::engine::Workspace>,
    queues: std::collections::HashMap<u64, ui::broker::queues::Workspace>,
    topics: storage::topics::Store,
    brokers: std::collections::HashMap<u64, ui::broker::Workspace>,
    redis_key: String,
    expiry_dialog: Option<ui::ExpiryDialog>,
    committing: bool,
    group: Category,
    filter: String,
    selected: Option<u64>,
    draft: Option<Profile>,
    draft_secret: Zeroizing<String>,
    check: ui::check::Check,
    secret: Zeroizing<String>,
    notice: String,
    report: Option<Report>,
    language: Language,
    zh: bool,
}
/// Only built-in system font names are read. Borrow their bytes for the
/// lifetime of this process so ab_glyph can parse FontRef instead of
/// cloning an entire TTC for each egui font collection and DPI change.
type Face = (&'static str, &'static [u8]);
fn system_faces() -> &'static [Face] {
    static SYSTEM: std::sync::LazyLock<Vec<Face>> = std::sync::LazyLock::new(|| {
        #[cfg(windows)]
        let dir = winsafe::GetSystemDirectory()
            .ok()
            .and_then(|dir| std::path::Path::new(&dir).parent().map(|p| p.join("Fonts")))
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows\Fonts"));
        #[cfg(not(windows))]
        let dir = std::path::PathBuf::from(r"C:\Windows\Fonts");
        // FontRef requires a static slice. These read-only mappings are the
        // process-wide font store, initialized exactly once for a fixed list.
        // No per-window, per-DPI or user-selected paths enter this cache.
        let load = |name: &str| -> Option<&'static [u8]> {
            let path = dir.join(name);
            #[cfg(windows)]
            if let Some(text) = path.to_str()
                && let Ok(file) =
                    winsafe::FileMapped::open(text, winsafe::FileAccess::ExistingReadOnly)
                && !file.as_slice().is_empty()
            {
                return Some(Box::leak(Box::new(file)).as_slice());
            }
            std::fs::read(path).ok().map(|v| &*v.leak())
        };
        let mut files = Vec::new();
        for name in ["msyh.ttc", "msjh.ttc", "YuGothM.ttc", "meiryo.ttc"] {
            if let Some(bytes) = load(name) {
                files.push(("cjk", bytes));
                break;
            }
        }
        for (key, name) in [
            ("interface", "segoeui.ttf"),
            ("display", "msyhbd.ttc"),
            ("interface-semibold", "seguisb.ttf"),
        ]
        .into_iter()
        .chain(
            model::MonoFont::ALL
                .into_iter()
                .filter_map(|font| font.file().map(|file| (font.name(), file))),
        ) {
            if let Some(bytes) = load(name) {
                files.push((key, bytes));
            }
        }
        files
    });
    SYSTEM.as_slice()
}
fn mono_available(font: model::MonoFont) -> bool {
    font.file().is_none() || system_faces().iter().any(|(key, _)| *key == font.name())
}

fn desktop_fonts() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    for (key, bytes) in system_faces() {
        fonts
            .font_data
            .insert((*key).into(), egui::FontData::from_static(bytes).into());
    }
    if fonts.font_data.contains_key("cjk") {
        for family in fonts.families.values_mut() {
            family.push("cjk".into());
        }
    }
    let menu = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    if fonts.font_data.contains_key("interface") {
        menu.insert(0, "interface".into());
    }
    let mut display = menu.clone();
    for name in ["display", "interface-semibold"] {
        if fonts.font_data.contains_key(name) {
            display.insert(0, name.into());
        }
    }
    fonts
        .families
        .insert(egui::FontFamily::Name("display".into()), display);
    fonts
}
fn apply_mono(ctx: &egui::Context, mut fonts: egui::FontDefinitions, font: model::MonoFont) {
    select_mono(&mut fonts, font);
    // Do not parse unused fonts or compare the contents of every CJK file
    // when switching monospace. A different active font changes the font
    // map itself, before egui reaches the large shared fallback entries.
    for other in model::MonoFont::ALL {
        if other != font && other.file().is_some() {
            fonts.font_data.remove(other.name());
        }
    }
    ctx.set_fonts(fonts);
}
fn select_mono(fonts: &mut egui::FontDefinitions, font: model::MonoFont) {
    let name = font.name();
    let Some(mono) = fonts.families.get_mut(&egui::FontFamily::Monospace) else {
        return;
    };
    mono.retain(|s| {
        !model::MonoFont::ALL
            .iter()
            .any(|item| item.file().is_some() && s == item.name())
    });
    if font.file().is_some() && fonts.font_data.contains_key(name) {
        mono.insert(0, name.to_owned());
    }
}
impl Desktop {
    fn set_language(&mut self, language: Language) {
        self.language = language;
        self.zh = language.activate();
    }

    fn new(runtime: Runtime, ctx: &egui::Context, startup: Startup) -> Self {
        let (vault, book, notice) = match startup.library {
            Ok((vault, book)) => (Some(Arc::new(vault)), book, String::new()),
            Err(e) => (None, Book::default(), e.to_owned()),
        };
        let locked = notice == storage::LOCKED;
        let mut app = Self::with_fonts(runtime, ctx, vault, book, notice, startup.fonts);
        if locked {
            app.lock_screen = Some(ui::lock::Prompt::default());
        }
        app
    }
    #[cfg(test)]
    fn from_book(
        runtime: Runtime,
        ctx: &egui::Context,
        vault: Option<Arc<Vault>>,
        book: Book,
        notice: String,
    ) -> Self {
        Self::with_fonts(runtime, ctx, vault, book, notice, desktop_fonts())
    }
    fn with_fonts(
        runtime: Runtime,
        ctx: &egui::Context,
        vault: Option<Arc<Vault>>,
        mut book: Book,
        notice: String,
        fonts: egui::FontDefinitions,
    ) -> Self {
        book.order_connections();
        apply_mono(ctx, fonts, book.mono_font);
        if let Some(dark) = book.dark {
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
        }
        ui::theme::install(ctx);
        let language = book.language;
        let zh = language.activate();
        Self {
            terminals: Default::default(),
            external: None,
            shell: ui::ShellState::default(),
            presentation: None,
            layout: Default::default(),
            mcp: Default::default(),
            journal: vault
                .as_ref()
                .and_then(|v| mcp::journal::Journal::open(v.audit_path(), ctx.clone())),
            language,
            runtime,
            lock_screen: None,
            vault,
            book,
            saving: None,
            probe: None,
            library: reference::Library::default(),
            upload_slots: Arc::new(tokio::sync::Semaphore::new(2)),
            studio: Default::default(),
            db_lists: Default::default(),
            databases: Default::default(),
            consoles: Default::default(),
            queries: Default::default(),
            active_console: None,
            key_tabs: Default::default(),
            directory: None,
            engines: Default::default(),
            queues: Default::default(),
            topics: Default::default(),
            brokers: Default::default(),
            redis_key: String::new(),
            expiry_dialog: None,
            committing: false,
            group: Category::All,
            filter: String::new(),
            selected: None,
            draft: None,
            draft_secret: Default::default(),
            check: Default::default(),
            secret: Zeroizing::default(),
            notice,
            report: None,
            zh,
        }
    }
    fn replace_book(&mut self, mut book: Book) {
        book.order_connections();
        if !self.shell.latency.is_empty() {
            let mut kept = std::collections::HashMap::new();
            for p in &book.profiles {
                if let Some(&ms) = self.shell.latency.get(&p.id)
                    && self
                        .shell
                        .profile(&self.book, p.id)
                        .is_some_and(|old| old.same_target(p))
                {
                    kept.insert(p.id, ms);
                }
            }
            self.shell.latency = kept;
        }
        for old in &self.book.profiles {
            if (old.driver == "mqtt" || old.queue())
                && !book
                    .profiles
                    .iter()
                    .any(|p| p.id == old.id && p.topic_binding() == old.topic_binding())
            {
                self.topics.erase(self.vault.as_ref(), old);
            }
        }
        self.engines.retain(|id, _| {
            self.book
                .profiles
                .iter()
                .find(|p| p.id == *id)
                .is_some_and(|old| book.profiles.iter().any(|p| p.same_target(old)))
        });
        self.queues.retain(|id, _| {
            self.book
                .profiles
                .iter()
                .find(|p| p.id == *id)
                .is_some_and(|old| book.profiles.iter().any(|p| p.same_target(old)))
        });
        self.brokers.retain(|id, _| {
            self.book
                .profiles
                .iter()
                .find(|p| p.id == *id)
                .is_some_and(|old| book.profiles.iter().any(|p| p.same_target(old)))
        });
        self.book = book;
        self.shell.invalidate_navigation();
    }
    fn select(&mut self, id: Option<u64>) {
        self.suspend_keys(id);
        self.leave_console();
        self.check = Default::default();
        self.probe = None;
        self.selected = id;
        self.shell.manual_login = self.book.manual_ssh;
        self.shell.show_value = false;
        self.redis_key.clear();
        self.expiry_dialog = None;
        self.draft = None;
        self.draft_secret = Default::default();
        self.secret = Zeroizing::default();
        self.notice.clear();
        self.report = None;
        if let Some(id) = id {
            self.shell.tabs.open(ui::tabs::Tab::Connection(id));
        }
    }
    fn save(&mut self, ctx: &egui::Context, mut book: Book, id: Option<u64>) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        if self.saving.is_some() {
            return;
        }
        let (tx, rx) = oneshot::channel();
        self.saving = Some(rx);
        let ctx = ctx.clone();
        self.runtime.spawn_blocking(move || {
            let result = vault.save(&mut book).map(|()| (book, id));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    fn start(&mut self, ctx: &egui::Context, p: Profile, tcp: bool) {
        if self.probe.is_some() || !p.valid() {
            return;
        }
        let Some(service) = SERVICES.iter().find(|s| s.id == p.driver) else {
            return;
        };
        let mut session = Session::new(service.surface);
        let ticket = session.activate();
        if session.check(&ticket, Action::Browse).is_err() {
            return;
        }
        if !tcp
            && p.driver == "redis"
            && !self.redis_key.is_empty()
            && let Some(n) = self.key_tabs.find(p.id, p.db_index(), &self.redis_key)
            && self
                .key_snapshot((p.id, n))
                .is_some_and(|k| k.edit.is_some() || k.loading())
        {
            self.focus_key(p.id, n);
            self.notice = "请先完成当前键的编辑或读取。".into();
            return;
        }
        self.notice.clear();
        self.report = None;
        self.shell.operation = if tcp {
            "测试端口"
        } else {
            match p.driver.as_str() {
                "mysql" | "postgres" | "dm" => "读取表清单",
                "redis" if self.redis_key.is_empty() => "PING",
                "redis" => "读取键",
                _ => "读取",
            }
        };
        let secret = if tcp {
            Zeroizing::default()
        } else if self.secret.is_empty() {
            // Explicit input always wins. Never pass the temporary login to
            // another profile, another endpoint or a background MCP request.
            let password = if matches!(p.driver.as_str(), "mysql" | "postgres" | "dm") {
                self.sql_session(&p).password()
            } else {
                p.password()
            };
            match password {
                Ok(secret) => secret,
                Err(e) => {
                    self.notice = e.into();
                    return;
                }
            }
        } else {
            std::mem::take(&mut self.secret)
        };
        let (tx, reply) = oneshot::channel();
        let ctx = ctx.clone();
        let key = self.redis_key.clone();
        let cursor = self.check.access.cursor.clone();
        let handoff = if !tcp && p.driver == "dm" && !p.database.is_empty() {
            self.db_lists
                .get_mut(&p.id)
                .and_then(|page| page.handoff.take())
        } else {
            None
        };
        self.expiry_dialog = None;
        let handle = self.runtime.spawn(async move {
            let started = std::time::Instant::now();
            let reused = handoff.is_some();
            let output = if !tcp
                && matches!(p.driver.as_str(), "mysql" | "postgres" | "dm")
                && p.database.is_empty()
            {
                adapter::list_databases(&p, &secret, cursor).await
            } else if handoff.is_some() {
                adapter::open_using(&p, &secret, false, handoff)
                    .await
                    .map(Report::Catalog)
            } else {
                adapter::run(&p, &secret, tcp, key).await
            };
            let timing = match &output {
                Ok(Report::Tcp(ms) | Report::Pong(ms)) => Some((p.id, *ms)),
                Ok(Report::Catalog(b)) if !reused => Some((p.id, b.ms)),
                Ok(Report::Databases(_)) | Err(_) => Some((p.id, started.elapsed().as_millis())),
                _ => None,
            };
            session.close();
            let _ = tx.send((output, timing));
            ctx.request_repaint();
        });
        self.probe = Some(Probe { handle, reply });
    }
    fn commit_key(&mut self, ctx: &egui::Context, p: Profile, change: keys::Change) {
        if self.committing
            || self.probe.is_some()
            || self.selected != Some(p.id)
            || p.protect
            || !self.book.profiles.iter().any(|base| p.redis_scope(base))
            || matches!(change,keys::Change::Expiry(v) if self.expiry_dialog.as_ref().and_then(ui::ExpiryDialog::confirmed)!=Some(v))
            || !matches!(&self.report,Some(Report::Key(k)) if k.key==self.redis_key)
        {
            return;
        }
        let Some(Report::Key(snapshot)) = self.report.take() else {
            return;
        };
        self.expiry_dialog = None;
        self.committing = true;
        self.shell.operation = match change {
            keys::Change::Replace => "编辑键值",
            keys::Change::Field => "修改 Hash 字段",
            keys::Change::Expiry(_) => "修改有效期",
        };
        let (tx, reply) = oneshot::channel();
        let ctx = ctx.clone();
        let handle = self.runtime.spawn(async move {
            let output = keys::commit(p, snapshot, change).await;
            let _ = tx.send((output, None));
            ctx.request_repaint();
        });
        self.probe = Some(Probe { handle, reply });
    }
    fn poll(&mut self, ctx: &egui::Context) {
        for (id, workspace) in &mut self.engines {
            self.shell.poll_latency(*id, &mut workspace.connection_time);
        }
        for (id, workspace) in &mut self.queues {
            if let Some(p) = self.shell.profile(&self.book, *id) {
                workspace.poll_monitors(ctx, p, &self.runtime);
                self.shell.poll_latency(*id, &mut workspace.connection_time);
            }
        }
        for (id, workspace) in &mut self.brokers {
            if let Some(p) = self.shell.profile(&self.book, *id) {
                workspace.poll(ctx, p, &self.runtime);
                self.shell.poll_latency(*id, &mut workspace.connection_time);
            }
        }
        self.poll_consoles(ctx);
        self.poll_inactive_keys(ctx);

        for (&id, b) in &mut self.databases {
            let appended = b.editor.as_ref().is_some_and(|e| e.added > 0);
            if b.poll_cell() {
                if appended {
                    b.browse(
                        &b.target().clone(),
                        catalog::Request::Reload,
                        &self.runtime,
                        ctx,
                    );
                }
                ui::feedback::success(ctx, "已保存");
            }
            if let Some((_, Some(slot))) = b.poll(ctx) {
                self.shell.tabs.open(ui::tabs::Tab::Table(id, slot));
            }
        }
        self.poll_queries(ctx);
        if let Some(Report::Key(k)) = &mut self.report {
            let _ = k.poll_read();
            k.expire(ctx);
        }
        if let Some(tree) = &mut self.directory {
            tree.expire(ctx);
        }
        if self.check.poll().is_some()
            && let Some(draft) = &self.draft
            && self
                .shell
                .profile(&self.book, draft.id)
                .is_some_and(|p| p.same_target(draft))
        {
            self.shell.record_latency(draft.id, self.check.elapsed_ms());
        }
        self.poll_mcp(ctx);
        use oneshot::error::TryRecvError;
        if let Some(rx) = &mut self.saving {
            match rx.try_recv() {
                Ok(Ok((book, id))) => {
                    if self.finish_organization(ctx, true) {
                        self.replace_book(book);
                        self.saving = None;
                        ctx.request_repaint();
                        return;
                    }
                    if std::mem::take(&mut self.shell.prefs_save) {
                        if book.manual_ssh != self.book.manual_ssh {
                            self.shell.manual_login = book.manual_ssh;
                        }
                        if book.hide_preview {
                            self.shell.show_value = false;
                        }
                        self.replace_book(book);
                        ctx.request_repaint();
                        self.set_language(self.book.language);
                        self.saving = None;
                        self.notice.clear();
                        ui::feedback::success(ctx, "已保存到本机");
                        return;
                    }
                    self.mcp.revoke();
                    if let Some(removed) = self.shell.deleting.take() {
                        self.replace_book(book);
                        self.shell.tabs.close(ui::tabs::Tab::Connection(removed));
                        self.shell.tabs.delete = None;
                        self.forget_keys(removed);
                        self.close_console(removed);
                        self.close_database(removed);
                        self.forget_queries(removed);
                        self.terminals.remove(&removed);
                        self.shell.latency.remove(&removed);
                        if self.selected == Some(removed) {
                            self.select(None);
                        }
                        self.saving = None;
                        self.notice.clear();
                        ui::feedback::success(ctx, "已保存到本机");
                        return;
                    }
                    if let Some(id) = id
                        && self.book.profiles.iter().find(|p| p.id == id)
                            != book.profiles.iter().find(|p| p.id == id)
                    {
                        self.forget_keys(id);
                        self.close_console(id);
                        self.close_database(id);
                    }
                    if let Some(id) = id {
                        self.terminals.remove(&id);
                    }
                    self.replace_book(book);
                    if let Some(id) = id
                        && self.draft.as_ref().is_some_and(|p| p.id == 0 || p.id == id)
                        && let Some(ms) = self.check.elapsed_ms()
                    {
                        self.shell.record_latency(id, Some(ms));
                    }
                    self.set_language(self.book.language);
                    if self.draft.is_some() {
                        ui::feedback::success(ctx, "已保存到本机");
                    }
                    let open_profile = self
                        .draft
                        .as_ref()
                        .is_some_and(|p| p.driver != "ssh" && (p.id == 0 || Some(p.id) == id));
                    let open_ssh = self
                        .draft
                        .as_ref()
                        .is_some_and(|p| p.driver == "ssh" && (p.id == 0 || Some(p.id) == id));
                    let secret = if self.draft.is_some() {
                        self.shell.audit = false;
                        std::mem::take(&mut self.draft_secret)
                    } else {
                        std::mem::take(&mut self.secret)
                    };
                    self.select(id);
                    if id.is_some() {
                        self.secret = secret;
                    }
                    self.saving = None;
                    self.group = Category::All;
                    self.filter.clear();
                    self.notice.clear();
                    if open_profile && let Some(id) = id {
                        self.open_profile(ctx, id);
                    }
                    if open_ssh
                        && let Some(p) = self
                            .book
                            .profiles
                            .iter()
                            .find(|p| Some(p.id) == id)
                            .cloned()
                    {
                        self.connect_terminal(ctx, p);
                    }
                }
                Ok(Err(e)) => {
                    self.glass_save_failed(ctx, e);
                    self.notice = e.into();
                    self.saving = None;
                    self.shell.prefs_save = false;
                    self.finish_organization(ctx, false);
                }
                Err(TryRecvError::Closed) => {
                    self.glass_save_failed(ctx, "保存任务中断，请重试。");
                    self.notice = "保存任务中断，请重试。".into();
                    self.saving = None;
                    self.shell.prefs_save = false;
                    self.finish_organization(ctx, false);
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(probe) = &mut self.probe {
            match probe.reply.try_recv() {
                Ok((result, timing)) => {
                    self.check.access.complete(match &result {
                        Ok(Report::Key(k)) => k.error,
                        _ => result.as_ref().err().copied(),
                    });
                    self.probe = None;
                    if self.committing && result.is_err() {
                        self.drop_failed_key();
                    }
                    if !self.committing
                        && matches!(result, Ok(Report::Key(_) | Report::Directory(_)))
                        && self.key_tabs.active.is_some()
                    {
                        self.park_key();
                    }
                    self.committing = false;
                    if let Some((id, ms)) = timing
                        && self.selected == Some(id)
                    {
                        self.shell.record_latency(id, result.is_ok().then_some(ms));
                    }
                    if result.is_ok() {
                        self.shell.show_value = false;
                    }
                    match result {
                        Ok(Report::Directory(mut page)) => {
                            if let Some(old) = self.directory.take()
                                && old.target.same_target(&page.target)
                                && old.prefix == page.prefix
                            {
                                page.filter = old.filter;
                                page.open = old.open;
                            }
                            self.directory = Some(page);
                        }
                        Ok(Report::Key(k)) => {
                            if let Some(tree) = &mut self.directory
                                && tree.target.same_target(&k.target)
                            {
                                if k.kind == "hash" {
                                    tree.hashes.insert(k.key.clone());
                                } else {
                                    tree.hashes.remove(&k.key);
                                }
                            }
                            self.present_key(k);
                        }
                        Ok(Report::Databases(page)) => {
                            if let Some(id) = self.selected {
                                self.db_lists.insert(id, page);
                            }
                        }
                        Ok(Report::Catalog(b)) => {
                            if let Some(id) = self.selected {
                                self.remember_tree(id);
                                self.detach_database(id);
                                if let Some(page) = self.db_lists.get_mut(&id) {
                                    page.visible = false;
                                }
                                self.databases.insert(id, b);
                            }
                        }
                        Ok(r) => self.report = Some(r),
                        Err(e) => {
                            if self.directory.is_some() {
                                ui::feedback::post(ctx, ui::feedback::Tone::Failure, e);
                            }
                            self.notice = e.into();
                        }
                    }
                }
                Err(TryRecvError::Closed) => {
                    if self.committing {
                        self.drop_failed_key();
                    }
                    self.committing = false;
                    self.check
                        .access
                        .complete(Some("任务中断，请先核对远端状态。"));
                    self.notice = "任务中断，请先核对远端状态。".into();
                    self.probe = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
    }
}
struct Startup {
    library: Result<(Vault, Book), &'static str>,
    fonts: egui::FontDefinitions,
}
impl Startup {
    fn load() -> Self {
        Self {
            fonts: desktop_fonts(),
            library: Vault::local(None),
        }
    }
}

fn main() -> eframe::Result {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--mcp") {
        mcp::bridge();
        return Ok(());
    }
    if askpass::run_if_requested() {
        return Ok(());
    }
    let Some(_instance) = instance::acquire() else {
        return Ok(());
    };
    // Overlap file reads with device creation. Only the instance owner starts I/O.
    let preload = std::thread::Builder::new()
        .name("desktop-init".into())
        .spawn(Startup::load);
    let layout = ui::layout::Layout::load();
    let normal = Arc::new(std::sync::OnceLock::new());
    let restore = normal.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .map_err(|e| eframe::Error::AppCreation(e.into()))?;
    let wgpu_options = runtime.block_on(graphics::configuration());
    let options = eframe::NativeOptions {
        wgpu_options,
        renderer: eframe::Renderer::Wgpu,
        centered: true,
        window_builder: Some(Box::new(move |v| {
            ui::chrome::startup_window(v, layout.maximized, &normal)
        })),
        viewport: egui::ViewportBuilder::default()
            .with_drag_and_drop(true)
            .with_decorations(false)
            .with_icon(ui::chrome::icon())
            .with_inner_size(layout.size)
            // winit calls ShowWindow(SW_MAXIMIZE) even for a hidden window on
            // Windows. Wait for eframe to submit the first complete frame.
            .with_visible(false)
            .with_min_inner_size([670.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "fdshell",
        options,
        Box::new(move |cc| {
            let startup = match preload {
                Ok(worker) => worker.join().map_err(|_| "desktop initialization failed")?,
                Err(_) => Startup::load(),
            };
            cc.egui_ctx.add_plugin(graphics::FontSheet::default());
            if let Some(state) = &cc.wgpu_render_state {
                graphics::install_reuse(&cc.egui_ctx, state);
                ui::theme::glass::install(
                    &cc.egui_ctx,
                    &state.device,
                    &state.queue,
                    state.target_format,
                    &state.renderer,
                    true,
                );
            }
            let mut desktop = Desktop::new(runtime, &cc.egui_ctx, startup);
            desktop.presentation = cc.wgpu_render_state.as_ref().and_then(|state| {
                ui::presentation::Startup::for_adapter(&state.adapter.get_info())
            });
            desktop.shell.startup = Some(ui::theme::Reveal::new(layout.maximized));
            desktop.shell.restore_bounds = restore.get().copied();
            desktop.layout = layout;
            desktop.shell.updates.enable();
            Ok(Box::new(desktop))
        }),
    )
}

#[cfg(test)]
mod font_tests {
    use super::*;
    use model::MonoFont;
    #[test]
    fn desktop_fonts_share_system_bytes_without_retaining_mutable_preferences() {
        let mut first = desktop_fonts();
        let second = desktop_fonts();
        for (name, data) in &first.font_data {
            assert!(matches!(data.font, std::borrow::Cow::Borrowed(_)));
            assert_eq!(data.font.as_ptr(), second.font_data[name].font.as_ptr());
        }
        first.families.clear();
        assert!(!second.families.is_empty());
    }

    #[test]
    fn switching_mono_only_loads_the_requested_face() {
        let ctx = egui::Context::default();
        for face in model::MonoFont::ALL.into_iter().chain([MonoFont::Hack]) {
            let fonts = desktop_fonts();
            let available = fonts.font_data.contains_key(face.name());
            apply_mono(&ctx, fonts, face);
            let _ = ctx.run(Default::default(), |ctx| {
                ctx.fonts(|f| {
                    let fonts = f.definitions();
                    for other in model::MonoFont::ALL {
                        let loaded = fonts.font_data.contains_key(other.name());
                        assert_eq!(
                            loaded,
                            other.file().is_none() || (available && face == other)
                        );
                    }
                    if available {
                        assert_eq!(fonts.families[&egui::FontFamily::Monospace][0], face.name());
                    }
                });
            });
        }
    }

    #[test]
    fn swapping_mono_preserves_fallbacks_and_skips_missing_fonts() {
        let mut fonts = egui::FontDefinitions::default();
        let family = egui::FontFamily::Monospace;
        let baseline = fonts.families[&family].clone();
        fonts
            .font_data
            .insert("Consolas".into(), fonts.font_data["Hack"].clone());
        for _ in 0..2 {
            select_mono(&mut fonts, MonoFont::Consolas);
        }
        assert_eq!(fonts.families[&family][0], "Consolas");
        assert_eq!(fonts.families[&family][1..], baseline);
        select_mono(&mut fonts, MonoFont::JetBrainsMono);
        assert_eq!(fonts.families[&family], baseline);
        select_mono(&mut fonts, MonoFont::Hack);
        assert_eq!(fonts.families[&family], baseline);
        fonts.families.remove(&family);
        select_mono(&mut fonts, MonoFont::Consolas);
        assert!(!fonts.families.contains_key(&family));
    }
}
