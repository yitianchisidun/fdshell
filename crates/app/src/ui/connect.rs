//! User-initiated connections. Tab focus and cancellation never initiate network I/O.
use super::{
    Desktop, Profile, bold, check, egui, localize as l, modal, paint_glyph, primary, secondary,
    tabs,
};
use crate::ui::theme::Caption as _;
use egui::{Rect, RichText, Ui, vec2};

use crate::model::Environment;

// Only profiles with a browsable catalog open on the first click.
pub(super) fn activate_profile(hit: &egui::Response, p: &Profile) -> bool {
    if catalog_intent(p).is_some() {
        super::navigation_click(hit)
    } else {
        super::activate_item(hit, p.id)
    }
}

pub(super) fn env_color(ui: &Ui, env: Environment) -> egui::Color32 {
    let p = super::theme::colors(ui);
    match env {
        Environment::Dev => p.dev,
        Environment::Test => p.test,
        Environment::Prod => p.prod,
    }
}

pub(super) fn environment(ui: &mut Ui, value: &mut Option<Environment>) {
    ui.horizontal(|ui| ui.label(l("环境")));
    ui.spacing_mut().interact_size.y = 32.;
    let text = match *value {
        Some(env) => RichText::new(env.label()).color(env_color(ui, env)),
        None => RichText::new(l("未标记")).weak(),
    };
    crate::ui::theme::combo("connection-environment")
        .width(ui.available_width())
        .selected_text(text)
        .show_ui(ui, |ui| {
            crate::ui::theme::choice(ui, value, None, l("未标记"));
            for env in [Environment::Dev, Environment::Test, Environment::Prod] {
                crate::ui::theme::choice(
                    ui,
                    value,
                    Some(env),
                    RichText::new(env.label()).color(env_color(ui, env)),
                );
            }
        });
}

pub(super) const ROW_HEIGHT: f32 = 44.;

pub(super) fn latency_label(ms: Option<u128>) -> String {
    match ms {
        None => "—".to_owned(),
        Some(0) => "<1 ms".to_owned(),
        Some(ms) => format!("{ms} ms"),
    }
}

fn label(ui: &Ui, bounds: Rect, text: RichText) {
    if bounds.width() <= 0. {
        return;
    }
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        bounds.width(),
        egui::TextStyle::Body,
    );
    ui.painter_at(bounds).galley(
        bounds.left_center() - vec2(0., galley.size().y / 2.),
        galley,
        ui.visuals().text_color(),
    );
}

// Reserve the menu's hit rectangle explicitly. Text and icons are painted inside
// the primary button so a selectable label cannot steal clicks or show an I-beam.
pub(super) fn row(
    ui: &mut Ui,
    p: &Profile,
    show_latency: bool,
    latency: Option<u128>,
    location: (super::Category, &str),
    next: &mut Option<(u64, tabs::Action)>,
) {
    let width = ui.available_width();
    let (group, path) = location;
    let menu_width = 36.;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.;
        let (rect, hit) = ui.allocate_exact_size(
            vec2((width - menu_width).max(1.), ROW_HEIGHT),
            egui::Sense::click(),
        );
        hit.widget_info(|| {
            let label = p.environment.map_or_else(
                || p.name.clone(),
                |env| format!("{} · {}", p.name, env.label()),
            );
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
        });
        let hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
        let (_, menu) = ui.allocate_exact_size(vec2(menu_width, ROW_HEIGHT), egui::Sense::click());
        let area = Rect::from_min_size(rect.min, vec2(width, ROW_HEIGHT));
        let pick = ui.id().with(("profile", p.id));
        super::pick(ui, &hit, pick);
        super::theme::surface(
            ui,
            area,
            &hit,
            Some(&menu),
            super::picked(ui, pick)
                || hit.context_menu_opened()
                || egui::Popup::menu(&menu).is_open(),
            super::theme::RADIUS,
        );
        let palette = super::theme::colors(ui);
        let icon = Rect::from_center_size(rect.left_center() + vec2(19., 0.), vec2(20., 20.));
        paint_glyph(ui, &p.driver, icon);
        let mut name = rect;
        name.min.x = icon.right() + 12.;
        if width > 110. {
            ui.painter().hline(
                name.left()..=rect.right(),
                area.bottom(),
                egui::Stroke::new(1_f32, palette.line.gamma_multiply(0.65)),
            );
        }
        name.max.x -= 8.;
        if show_latency && width >= 190. {
            let info = latency_label(latency);
            let mut end = name;
            end.min.x = end.max.x - 68.;
            label(ui, end, RichText::new(info).size(12.).weak());
            name.max.x = end.left() - 8.;
        }
        if width >= 600.
            && matches!(
                group,
                super::Category::All | super::Category::Database | super::Category::Queue
            )
        {
            let mut end = name;
            end.min.x = end.max.x - 96.;
            label(ui, end, RichText::new(p.label()).size(12.).weak());
            name.max.x = end.left() - 12.;
        }
        if !path.is_empty() && width >= 410. {
            let mut end = name;
            end.min.x = end.max.x - (width * 0.2).min(150.);
            label(ui, end, RichText::new(path).size(12.).weak());
            name.max.x = end.left() - 8.;
        }
        let title = bold(&p.name, 14.);
        let title = if let Some(env) = p.environment {
            title.color(env_color(ui, env))
        } else {
            title
        };
        label(ui, name, title);
        super::folders::connection(ui, &hit, p, group, next);
        if activate_profile(&hit, p) {
            *next = Some((p.id, tabs::Action::Open));
        }
        let menu = super::paint_icon_button(ui, menu, "more-actions", l("操作"));
        egui::Popup::menu(&menu).show(|ui| tabs::menu(ui, p, group, next));
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Intent {
    Browse,
    ListDatabases,
    RedisCommand,
}

#[derive(Default)]
pub(crate) struct Access {
    prompt: Option<(Intent, &'static str)>,
    pending: Option<Intent>,
    // Only transitions into a database replace the body. Paging the same picker keeps its rows.
    opening: Option<std::time::Instant>,
    from_picker: bool,
    workspace: Option<String>,
    pub(crate) cursor: crate::catalog::directory::Cursor,
}

impl Access {
    pub(crate) fn complete(&mut self, error: Option<&'static str>) {
        self.opening = None;
        if let Some(action) = self.pending.take()
            && let Some(reason) = error
        {
            self.prompt = Some((action, reason));
        }
    }
    pub(super) fn popup(&self) -> bool {
        self.prompt.is_some()
    }
    pub(super) fn cancelled(&mut self) {
        self.opening = None;
        self.pending = None;
    }
}

fn automatic(p: &Profile) -> Option<Intent> {
    catalog_intent(p).filter(|_| p.valid())
}

pub(super) fn catalog_intent(p: &Profile) -> Option<Intent> {
    match p.driver.as_str() {
        "mysql" | "postgres" | "dm" => Some(Intent::ListDatabases),
        "redis" => Some(Intent::Browse),
        _ => None,
    }
}

fn list_name(p: &Profile) -> &'static str {
    match p.driver.as_str() {
        "postgres" => l("通过 postgres 获取库列表"),
        "dm" => l("获取模式列表"),
        _ => l("获取库列表"),
    }
}

impl Desktop {
    pub(crate) fn open_profile(&mut self, ctx: &egui::Context, id: u64) {
        if self.selected == Some(id)
            && self.draft.is_none()
            && let Some(p) = self
                .book
                .profiles
                .iter()
                .find(|p| p.id == id && (p.driver == "mqtt" || p.queue()))
                .cloned()
        {
            self.open_messages(ctx, &p);
            return;
        }
        // Reuse the existing browser, directory or picker. Never start another
        // login merely because a document/tab regained keyboard focus.
        if self.selected != Some(id)
            || self.databases.contains_key(&id)
            || self.db_lists.contains_key(&id)
            || self.directory.is_some()
            || self.draft.is_some()
            || self.probe.is_some()
            || self.report.is_some()
            || self.check.access.popup()
        {
            return;
        }
        if let Some(p) = self.book.profiles.iter().find(|p| p.id == id)
            && let Some(intent) = automatic(p)
        {
            self.request_access(ctx, p.clone(), intent);
        }
    }

    fn request_access(&mut self, ctx: &egui::Context, mut p: Profile, intent: Intent) {
        if self.selected != Some(p.id)
            || self.saving.is_some()
            || self.committing
            || self.probe.is_some()
            || self.draft.is_some()
            || !self.book.profiles.contains(&p)
        {
            return;
        }
        self.notice.clear();
        self.check.access.pending = Some(intent);
        self.check.access.opening = None;
        if p.driver == "redis" && intent == Intent::Browse {
            self.browse_keys(ctx, p, crate::keys::directory::Request::Start);
        } else {
            if intent == Intent::ListDatabases {
                p.database.clear();
            } else if matches!(p.driver.as_str(), "mysql" | "postgres" | "dm") {
                let Some(name) = self.check.access.workspace.clone() else {
                    self.check.access.cancelled();
                    return;
                };
                p.database = name;
                self.check.access.opening = Some(std::time::Instant::now());
            }
            self.start(ctx, p, false);
        }
        if self.probe.is_none() {
            self.check.access.cancelled();
            // The notice can contain contextual UI text, so never copy it into
            // an authentication prompt. Show it in the existing status area.
        }
    }

    pub(super) fn connect_dialog(&mut self, ctx: &egui::Context) {
        let Some((intent, message)) = self.check.access.prompt else {
            return;
        };
        let Some(p) = self
            .book
            .profiles
            .iter()
            .find(|p| Some(p.id) == self.selected)
            .cloned()
        else {
            self.check.access.prompt = None;
            return;
        };
        let (mut edit, mut closed, mut retry) = (false, false, false);
        let response = modal(ctx, "connection-result").show(ctx, |ui| {
            ui.set_width(420.);
            crate::ui::theme::dialog_heading(ui, l("连接失败"));
            ui.add_space(6.);
            ui.label(format!("{} · {}", p.name, p.target()));
            if intent == Intent::ListDatabases {
                ui.caption(list_name(&p));
            } else if let Some(db) = &self.check.access.workspace {
                ui.caption(format!("{} · {}", p.label(), db));
            }
            ui.add_space(8.);
            ui.colored_label(ui.visuals().error_fg_color, l(message));
            if !p.has_password() {
                retry = check::login(ui, &mut self.secret, false);
            }
            ui.add_space(16.);
            ui.horizontal(|ui| {
                edit = secondary(ui, l("编辑连接"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    retry |= primary(ui, l("重试"));
                    closed = secondary(ui, l("取消"));
                });
            });
        });
        if edit || closed || retry || response.should_close() {
            self.check.access.prompt = None;
            if edit {
                self.connection_action(ctx, p.id, tabs::Action::Edit);
            } else if retry {
                self.request_access(ctx, p, intent);
            } else {
                self.secret = Default::default();
            }
        }
    }

    pub(super) fn refresh_databases(&mut self, ctx: &egui::Context, id: u64) {
        if self.probe.is_some() {
            return;
        }
        if let Some(p) = self.profile(id).cloned() {
            self.connection_action(ctx, id, tabs::Action::Focus);
            if self.selected == Some(id) {
                self.check.access.cursor = Default::default();
                self.check.access.workspace = None;
                self.request_access(ctx, p, Intent::ListDatabases);
            }
        }
    }
    pub(super) fn browse_database(&mut self, ctx: &egui::Context, p: &Profile, name: String) {
        if self.probe.is_some() || name.is_empty() {
            return;
        }
        if let Some(b) = self.databases.get_mut(&p.id) {
            if b.loading() {
                return;
            }
            if (b.active() || b.has_changes()) && b.target().database == name {
                b.focus(None);
                if let Some(page) = self.db_lists.get_mut(&p.id) {
                    page.visible = false;
                }
                return;
            }
        }
        if self.guard_table_draft(ctx, p.id) {
            return;
        }
        let mut next = p.clone();
        next.database.clone_from(&name);
        if let Some(err) = next.validation_error() {
            self.notice = err.into();
            return;
        }
        // Reuse the metadata the tree has already fetched, with the same target and
        // saved credentials. Do not replace a one-shot login or a dirty table.
        let key = (p.id, name.clone());
        if self.selected == Some(p.id)
            && self.secret.is_empty()
            && p.has_password()
            && self.studio.trees.get(&key).is_some_and(|b| {
                b.available()
                    && b.target().same_target(&next)
                    && b.page.index == 0
                    && b.current.is_empty()
                    && !b.has_changes()
            })
            && let Some(mut b) = self.studio.trees.remove(&key)
        {
            b.resume_login(&self.sql_session(&next));
            self.remember_tree(p.id);
            self.detach_database(p.id);
            b.tree.collapsed = false;
            self.databases.insert(p.id, b);
            if let Some(page) = self.db_lists.get_mut(&p.id) {
                page.visible = false;
            }
            ctx.request_repaint();
            return;
        }
        self.check.access.from_picker = false;
        self.check.access.workspace = Some(name);
        self.request_access(ctx, p.clone(), Intent::Browse);
    }
    pub(super) fn database_index(&mut self, ui: &mut Ui, p: &Profile) {
        let busy = self.probe.is_some();
        let page = self.db_lists.get(&p.id).map(|p| p.visible);
        let opening = self.check.access.opening;
        if busy
            && self.check.access.from_picker
            && let Some(since) = opening
            && page == Some(true)
            && let Some(wait) = std::time::Duration::from_millis(110).checked_sub(since.elapsed())
            && let Some(list) = self.db_lists.get_mut(&p.id)
        {
            // During the grace interval paint the existing picker without changing toolbar,
            // focus or scroll position. A completed fast request skips the skeleton entirely.
            ui.ctx().request_repaint_after(wait);
            super::hold_content(ui);
            super::database::directory(ui, p, list, false);
            return;
        }
        if busy && (opening.is_some() || page.is_none()) {
            if super::loading_content(ui, true) {
                self.probe = None;
                self.check.access.cancelled();
            }
            return;
        }
        if let Some(page) = self.db_lists.get_mut(&p.id) {
            if let Some(action) = super::database::directory(ui, p, page, busy) {
                match action {
                    super::database::Browse::Cancel => {
                        self.probe = None;
                        self.check.access.cancelled();
                    }
                    _ if busy => {}
                    super::database::Browse::Edit => {
                        self.connection_action(ui.ctx(), p.id, tabs::Action::Edit)
                    }
                    super::database::Browse::Open(name) => {
                        self.browse_database(ui.ctx(), p, name);
                        self.check.access.from_picker = self.check.access.opening.is_some();
                    }
                    super::database::Browse::Page(cursor) => {
                        self.check.access.cursor = cursor;
                        self.check.access.workspace = None;
                        self.request_access(ui.ctx(), p.clone(), Intent::ListDatabases);
                    }
                }
            }
            return;
        }
        self.retry_directory(ui, p);
    }

    // Only reached after cancellation, failure, or a suspended connection.
    pub(super) fn retry_directory(&mut self, ui: &mut Ui, p: &Profile) {
        if self.check.access.popup() {
            return;
        }
        ui.add_space((ui.available_height() - super::theme::CONTROL).max(0.) * 0.5);
        ui.vertical_centered(|ui| {
            if secondary(ui, l("重试")) {
                self.check.access.workspace = None;
                self.open_profile(ui.ctx(), p.id);
            }
        });
    }

    pub(super) fn login_controls(&mut self, ui: &mut Ui, p: &Profile) {
        let redis = p.driver == "redis";

        ui.label(l("密码"));
        ui.scope(|ui| {
            ui.set_width(328_f32.min(ui.available_width()));
            check::password(
                ui,
                &mut self.secret,
                if p.has_password() {
                    l("留空使用已保存的密码")
                } else {
                    l("仅本次使用")
                },
            );
        });
        if redis {
            ui.label(super::tr(self.zh, "完整键名", "Exact key"));
            if ui
                .add(crate::ui::theme::entry(
                    crate::ui::theme::line_edit(&mut self.redis_key)
                        .desired_width(310.)
                        .char_limit(1024)
                        .hint_text(super::placeholder(ui, l("搜索键名"))),
                ))
                .changed()
            {
                self.report = None;
                self.expiry_dialog = None;
            }
        }
        ui.horizontal_wrapped(|ui| {
            let (text, intent) = if redis && !self.redis_key.is_empty() {
                (
                    super::tr(self.zh, "读取键", "Read key"),
                    Intent::RedisCommand,
                )
            } else {
                (l("读取键目录"), Intent::Browse)
            };
            if primary(ui, text) {
                self.request_access(ui.ctx(), p.clone(), intent);
            }
            if redis && self.redis_key.is_empty() && secondary(ui, "PING") {
                self.request_access(ui.ctx(), p.clone(), Intent::RedisCommand);
            }
            if secondary(ui, super::tr(self.zh, "测试端口", "Test port")) {
                self.start(ui.ctx(), p.clone(), true);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dm_form_defaults_to_tls_and_server_schema() -> Result<(), Box<dyn std::error::Error>> {
        for (width, scale, theme) in [
            (490., 1.5, egui::Theme::Dark),
            (528., 1., egui::Theme::Light),
        ] {
            let rt = tokio::runtime::Builder::new_current_thread().build()?;
            let ctx = egui::Context::default();
            ctx.set_fonts(crate::desktop_fonts());
            crate::ui::theme::install(&ctx);
            ctx.set_theme(theme);
            ctx.set_pixels_per_point(scale);
            let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
            let mut p = Profile::new("dm");
            assert_eq!(p.port, 5236);
            assert!(p.tls && p.protect && !p.mcp_access);
            assert_eq!(list_name(&p), l("获取模式列表"));
            p.mcp_access = true;
            app.draft = Some(p);
            let frame = |app: &mut Desktop, events| {
                ctx.run(
                    egui::RawInput {
                        events,
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 870.))),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| app.form(ui));
                    },
                )
            };
            let locate = |out: &egui::FullOutput, text: &str| {
                out.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        Some(t.pos + t.galley.size() / 2.)
                    }
                    _ => None,
                })
            };
            let root = std::env::var_os("FDSHELL_DM_FORM_SHOTS").map(std::path::PathBuf::from);
            let renderer = root
                .as_ref()
                .map(|_| tokio::runtime::Runtime::new())
                .transpose()?;
            let mut capture = renderer
                .as_ref()
                .map(|rt| crate::ui::test_frame::Capture::new(rt, &ctx))
                .transpose()?;
            let mut render = |app: &mut Desktop,
                              events,
                              name: &str|
             -> Result<egui::FullOutput, Box<dyn std::error::Error>> {
                let output = frame(app, events);
                if let (Some(cap), Some(root)) = (&mut capture, &root) {
                    let path = root.join(format!("dm-{width}-{name}.png"));
                    cap.push(&ctx, &output, (!name.is_empty()).then_some(path.as_path()))?;
                }
                Ok(output)
            };
            render(&mut app, vec![], "")?;
            let first = render(&mut app, vec![], "tls")?;
            assert!(locate(&first, l("达梦密钥库")).is_some());
            assert!(locate(&first, l("密钥库密码")).is_some());
            assert!(locate(&first, l("全部可访问的模式")).is_some());
            assert!(locate(&first, l("MCP 模式（可选）")).is_some());
            let mut stored = app.draft.as_ref().ok_or("draft")?.clone();
            stored.id = 18;
            app.book.profiles.push(stored.clone());
            stored.database = "SALES".into();
            app.draft = Some(stored);
            render(&mut app, vec![], "")?;
            let first = render(&mut app, vec![], "")?;
            assert!(locate(&first, l("全部可访问的模式")).is_none());
            assert_eq!(app.draft.as_ref().ok_or("scope")?.database, "SALES");
            assert!(app.draft.as_ref().is_some_and(|p| p.tls));
            let pos = locate(
                &first,
                crate::locale::tr(app.zh, "使用 TLS 加密", "Use TLS"),
            )
            .ok_or("TLS control")?;
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            render(
                &mut app,
                vec![egui::Event::PointerMoved(pos), press(true)],
                "",
            )?;
            render(&mut app, vec![press(false)], "")?;
            for _ in 0..18 {
                render(&mut app, vec![], "")?;
            }
            let updated = render(&mut app, vec![], "plain")?;
            assert!(locate(&updated, l("MCP 模式（可选）")).is_some());
            assert!(
                app.draft
                    .as_ref()
                    .is_some_and(|p| !p.tls && p.protect && p.mcp_access)
            );
            assert!(locate(&updated, l("未启用 TLS，请仅在可信网络使用。")).is_none());
            assert!(locate(&updated, l("达梦密钥库")).is_none());
            assert!(locate(&updated, l("MCP 将沿用非 TLS 连接，仅限可信网络。")).is_some());
            assert!(!app.check.running());
        }
        Ok(())
    }
    #[test]
    fn auto_open_separates_credentials_picker_and_protocol() {
        let mut p = Profile::new("mysql");
        p.id = 3;
        p.host = "localhost".into();
        p.user = "demo".into();
        p.name = "example".into();
        assert!(automatic(&p) == Some(Intent::ListDatabases));
        p.tls = false;
        assert!(automatic(&p) == Some(Intent::ListDatabases));
        p.database = "catalog".into();
        assert!(automatic(&p) == Some(Intent::ListDatabases));
        p.driver = "ssh".into();
        p.database.clear();
        assert!(automatic(&p).is_none());
        p.driver = "redis".into();
        assert!(automatic(&p) == Some(Intent::Browse));
    }

    #[test]
    fn open_and_database_double_click_launch_only_one_request() -> std::io::Result<()> {
        // No I/O: this runtime is deliberately not driven.
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = egui::Context::default();
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        for driver in ["mysql", "postgres", "dm", "redis"] {
            for tls in [false, true] {
                let mut p = Profile::new(driver);
                p.id = 1;
                p.host = "localhost".into();
                p.user = "test".into();
                p.name = driver.into();
                p.tls = tls;
                app.book.profiles = vec![p.clone()];
                app.select(Some(1));
                app.open_profile(&ctx, 1);
                assert!(!app.check.access.popup());
                let first = app.probe.as_ref().map(|q| q.handle.id());
                assert!(first.is_some());
                app.open_profile(&ctx, 1);
                assert_eq!(first, app.probe.as_ref().map(|q| q.handle.id()));
                if driver != "redis" {
                    app.probe = None;
                    app.check.access.complete(None);
                    app.browse_database(&ctx, &p, "orders".into());
                    let table = app.probe.as_ref().map(|q| q.handle.id());
                    assert!(table.is_some() && table != first);
                    app.browse_database(&ctx, &p, "orders".into());
                    assert_eq!(table, app.probe.as_ref().map(|q| q.handle.id()));
                    assert!(!app.check.access.popup());
                }
                app.check.access.complete(Some("连接失败"));
                assert!(app.check.access.popup());
            }
        }
        Ok(())
    }

    #[test]
    fn sidebar_and_index_open_database_on_first_click() -> Result<(), Box<dyn std::error::Error>> {
        use super::super::{database, ops_lab};
        for driver in ["mysql", "postgres", "dm"] {
            let ctx = ops_lab::scene();
            let rt = tokio::runtime::Builder::new_current_thread().build()?;
            let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
            let mut p = Profile::new(driver);
            p.id = 7;
            p.host = "localhost".into();
            p.user = "test".into();
            p.name = driver.into();
            app.book.profiles.push(p.clone());
            let mut page = crate::catalog::directory::Page {
                handoff: None,
                login: None,
                rows: vec![("analytics".into(), "".into(), "".into())],
                index: 0,
                more: false,
                visible: true,
                filter: String::new(),
            };
            let mut opened = Vec::new();
            ops_lab::click(&ctx, "analytics", |ui| {
                if let Some(database::Browse::Open(name)) =
                    database::directory(ui, &p, &mut page, false)
                {
                    opened.push(name);
                }
            })?;
            assert_eq!(opened, ["analytics"]);
            app.db_lists.insert(p.id, page);
            app.filter = "analytics".into();
            ops_lab::click(&ctx, "analytics", |ui| {
                ui.set_width(310.);
                app.sidebar(ui);
            })?;
            assert_eq!(app.selected, Some(p.id));
            assert_eq!(app.check.access.workspace.as_deref(), Some("analytics"));
            assert!(app.probe.is_some());
            assert!(app.studio.loading.is_empty());
        }
        Ok(())
    }

    #[test]
    fn catalogs_navigate_on_first_click_and_ssh_requires_two_on_the_same_target() {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        let names = fonts.families[&egui::FontFamily::Proportional].clone();
        fonts
            .families
            .insert(egui::FontFamily::Name("display".into()), names);
        ctx.set_fonts(fonts);
        let mut p = Profile::new("ssh");
        p.name = "example".into();
        p.id = 11;
        let mut next = None;
        let drivers = [
            "ssh", "mysql", "postgres", "dm", "redis", "mqtt", "kafka", "rocketmq", "rabbitmq",
        ];
        for (j, driver) in drivers.into_iter().flat_map(|d| [d; 3]).enumerate() {
            let x = [24., 68., 240.][j % 3];
            p.driver = driver.into();
            let pos = egui::pos2(x, 27.);
            for (i, pressed) in [None, Some(true), Some(false), Some(true), Some(false)]
                .into_iter()
                .enumerate()
            {
                if i == 3 {
                    assert_eq!(
                        next.take().is_some(),
                        catalog_intent(&p).is_some(),
                        "{driver}"
                    );
                }
                let mut events = vec![egui::Event::PointerMoved(pos)];
                if let Some(pressed) = pressed {
                    events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let output = ctx.run(
                    egui::RawInput {
                        time: Some(j as f64 + i as f64 * 0.04),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.set_width(480.);
                            row(
                                ui,
                                &p,
                                false,
                                None,
                                (super::super::Category::All, ""),
                                &mut next,
                            );
                        });
                    },
                );
                if pressed.is_some() {
                    assert_eq!(
                        output.platform_output.cursor_icon,
                        egui::CursorIcon::PointingHand
                    );
                }
            }
            assert_eq!(
                matches!(next.take(), Some((11, tabs::Action::Open))),
                catalog_intent(&p).is_none(),
                "{driver}"
            );
        }
    }
}
