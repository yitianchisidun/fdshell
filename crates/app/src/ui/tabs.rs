//! Workspace navigation. Closing a view never removes the saved connection.
use super::{Category, Desktop, Profile, bold, glyph, localize as l, modal};
use eframe::egui::{self, Align, Layout, RichText, Ui, vec2};

mod local;

// Equal visible insets in both the strip and the list, independent of hit target size.
const TAB_INSET: f32 = 9.;
const CHOICE_HEIGHT: f32 = 32.;
const VISIBLE_CHOICES: usize = 5;
// Bounded by screen width. Do not retain whole connection names or query contents.
#[derive(Default)]
struct Caption {
    key: Option<egui::Id>,
    abbreviated: Option<String>,
}
impl Caption {
    fn shorten(&mut self, ui: &Ui, title: &str, width: f32, strong: bool) -> Option<&str> {
        let key = egui::Id::new((
            title,
            width.to_bits(),
            ui.pixels_per_point().to_bits(),
            strong,
        ));
        if self.key != Some(key) {
            self.key = Some(key);
            self.abbreviated = numbered_title(ui, title, width, strong);
        }
        self.abbreviated.as_deref()
    }
}
// Keep the differentiating serial visible for crowded query, key and connection tabs.
// Leave the full text intact for tooltips, accessibility and the searchable picker.
fn numbered_title(ui: &Ui, name: &str, width: f32, strong: bool) -> Option<String> {
    if !name.as_bytes().last()?.is_ascii_digit() || width < 24. {
        return None;
    }
    let font = if strong {
        egui::FontId::new(13., egui::FontFamily::Name("display".into()))
    } else {
        egui::FontId::proportional(13.)
    };
    ui.fonts_mut(|fonts| {
        let mut remaining = width - 1.;
        let mut split = 0;
        for (i, c) in name.char_indices() {
            remaining -= fonts.glyph_width(&font, c);
            if remaining < 0. {
                split = i;
                break;
            }
        }
        if split == 0 {
            return None;
        }
        let mut budget = width - fonts.glyph_width(&font, '…') - 1.;
        let mut tail = name.len();
        for (i, c) in name.char_indices().rev().take(6) {
            if !c.is_ascii_digit() {
                break;
            }
            budget -= fonts.glyph_width(&font, c);
            if budget < 0. {
                break;
            }
            tail = i;
        }
        if tail == name.len() {
            return None;
        }
        let mut end = 0;
        for (i, c) in name[..tail].char_indices() {
            budget -= fonts.glyph_width(&font, c);
            if budget < 0. {
                break;
            }
            end = i + c.len_utf8();
        }
        Some(format!(
            "{}…{}",
            name[..end].trim_end_matches([' ', '·', '-', '_', ':']),
            &name[tail..]
        ))
    })
}
fn tab_close(ui: &Ui, hit: &egui::Response) {
    let hot = hit.hovered() || hit.has_focus();
    let t = super::theme::feedback(ui, hit, hot);
    let rect = close_box(hit.rect);
    let ink = ui.visuals().text_color();
    ui.painter().rect_filled(
        rect,
        super::theme::choice_radius(rect),
        ink.gamma_multiply(t * 0.12),
    );
    super::action_symbol(
        ui,
        "dismiss",
        egui::Rect::from_center_size(rect.center(), vec2(14., 14.)),
        if hot {
            ink
        } else {
            ui.visuals().weak_text_color()
        },
    );
}
fn tab_icon(area: egui::Rect) -> egui::Rect {
    egui::Rect::from_center_size(
        area.left_center() + vec2(TAB_INSET + 8., 0.),
        vec2(16., 16.),
    )
}
fn close_box(area: egui::Rect) -> egui::Rect {
    egui::Rect::from_center_size(
        area.right_center() - vec2(TAB_INSET + 11., 0.),
        vec2(22., 22.),
    )
}
// The background belongs to the row, while switch and close never overlap.
fn choice_row(
    ui: &mut Ui,
    icon: &str,
    name: &str,
    active: bool,
    env: Option<crate::model::Environment>,
    source: &str,
    cursor: Option<bool>,
) -> (egui::Response, egui::Response) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), CHOICE_HEIGHT),
        egui::Sense::hover(),
    );
    let split = rect.right() - 35.;
    let slide = super::theme::Slide::menu(ui);
    let mut select = ui
        .interact(
            rect.with_max_x(split),
            ui.id().with("switch"),
            egui::Sense::click_and_drag(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let close = ui
        .interact(
            rect.with_min_x(split),
            ui.id().with("close"),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(l("关闭标签"));
    // Match other selection menus. Keep the active item's checkmark,
    // with just one travelling highlight underneath the labels.
    let tracking = cursor != Some(false)
        && super::theme::popup_row(ui, slide, rect, &mut select, cursor.unwrap_or(false));
    // Outside the list or on its accessory the whole current row stays
    // selected. Suppress that stationary fill while a lens crosses rows.
    let resting = active
        && cursor.is_none()
        && !tracking
        && ui
            .input(|i| i.pointer.hover_pos())
            .is_none_or(|p| !ui.clip_rect().contains(p) || close.rect.contains(p));
    if resting {
        super::theme::surface(
            ui,
            rect,
            &select,
            Some(&close),
            true,
            super::theme::choice_radius(rect),
        );
    } else if (select.has_focus() || close.has_focus()) && super::theme::keyboard_focus(ui) {
        super::theme::focus(ui, rect, super::theme::choice_radius(rect));
    }
    let paint = ui.painter_at(rect);
    let fg = ui.visuals().text_color();
    tab_close(ui, &close);
    if active {
        super::theme::popup_check(ui, rect);
    }
    let content = rect.with_min_x(rect.left() + 16.);
    super::paint_glyph(ui, icon, tab_icon(content));
    let text = if active {
        bold(name, 13.5)
    } else {
        RichText::new(name).size(13.5)
    };
    let text = if let Some(e) = env {
        text.color(super::connect::env_color(ui, e))
    } else {
        text
    };
    let width = (split - content.left() - 42.).max(1.);
    let title = |available: f32| {
        egui::WidgetText::from(text.clone()).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            available.max(1.),
            egui::TextStyle::Body,
        )
    };
    let mut g = title(width);
    let mut clipped = false;
    if !source.is_empty() {
        // Short titles leave more room for the last, often distinguishing, schema.
        let detail = egui::WidgetText::from(RichText::new(source).size(12.)).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (width - g.size().x - 12.).max(width * 0.6),
            egui::TextStyle::Body,
        );
        clipped = detail.elided;
        let size = detail.size();
        if g.size().x + size.x + 12. > width {
            g = title(width - size.x - 12.);
        }
        paint.galley(
            select.rect.right_center() - vec2(size.x + 4., size.y / 2.),
            detail,
            ui.visuals().weak_text_color(),
        );
    }
    clipped |= g.elided;
    paint.galley(content.left_center() + vec2(34., -g.size().y / 2.), g, fg);
    let label = if source.is_empty() {
        std::borrow::Cow::Borrowed(name)
    } else {
        std::borrow::Cow::Owned(format!("{name} · {source}"))
    };
    select.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            active,
            label.as_ref(),
        )
    });
    close.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, l("关闭标签")));
    (
        if clipped && cursor == Some(true) {
            select.show_tooltip_text(label.as_ref());
            select
        } else if clipped {
            select.on_hover_text(label.as_ref())
        } else {
            select
        },
        close,
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Tab {
    Connection(u64),
    Local(u64),
    Table(u64, u64),
    Key(u64, u64),
    Query(u64),
    Redis(u64),
    Audit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum CloseTarget {
    Group,
    Window,
    Refresh(u64),
    Tab(Tab),
}

#[derive(Default)]
pub(crate) struct Tabs {
    pub(super) pending: Option<CloseTarget>,
    pub(super) active_local: Option<u64>,
    local: std::collections::HashMap<u64, local::Session>,
    local_serial: u64,
    group: batch::Batch,
    opened: Vec<Tab>,
    strip: Vec<Tab>,
    captions: Vec<Caption>,
    strip_limit: usize,
    active_directory: Option<Tab>,
    filtered: Option<(String, Vec<Tab>)>,
    filter: String,
    cursor: Option<Tab>,
    // Keys identify UI sessions only. Secrets and grants always use the saved profile ID.
    sessions: std::collections::HashMap<u64, (u64, String)>,
    pub(crate) delete: Option<u64>,
}

impl Tabs {
    pub(super) fn owner(&self, session: u64) -> u64 {
        self.sessions.get(&session).map_or(session, |pair| pair.0)
    }
    fn fork(&mut self, p: &Profile, serial: u64) -> Option<u64> {
        if p.driver != "ssh" || self.sessions.len() >= 8 {
            return None;
        }
        let key = (0..=8)
            .map(|i| u64::MAX - i)
            .find(|k| *k > serial.saturating_add(1) && !self.sessions.contains_key(k))?;
        let title = (2..=10)
            .map(|n| format!("{} · {n}", p.name))
            .find(|name| !self.sessions.values().any(|(_, title)| title == name))?;
        self.sessions.insert(key, (p.id, title));
        Some(key)
    }

    pub(super) fn invalidate_filter(&mut self) {
        self.filtered = None;
    }
    fn changed(&mut self) {
        self.group
            .folded
            .retain(|(parent, child)| self.opened.contains(parent) && self.opened.contains(child));
        self.strip_limit = 0;
        self.captions.clear();
        self.invalidate_filter();
    }
    pub(crate) fn forget_keys(&mut self, id: u64) {
        self.opened
            .retain(|t| !matches!(t,Tab::Key(owner,_) if *owner==id));
        self.changed();
    }
    fn forget_tables(&mut self, id: u64) {
        self.opened
            .retain(|t| !matches!(t,Tab::Table(db,_) if *db==id));
        self.changed();
    }
    pub(crate) fn open(&mut self, tab: Tab) {
        if self.opened.last() != Some(&tab) && !self.opened.contains(&tab) {
            self.opened.push(tab);
            self.changed();
        }
    }
    pub(crate) fn close(&mut self, tab: Tab) -> Option<Tab> {
        let i = self.opened.iter().position(|&v| v == tab)?;
        self.opened.remove(i);
        self.changed();
        if let Tab::Connection(key) = tab {
            self.sessions.remove(&key);
        }
        self.opened.get(i).or_else(|| self.opened.last()).copied()
    }
    fn visible(&mut self, limit: usize, active: Option<Tab>) -> Vec<Tab> {
        if active.is_some_and(|t| self.group.folded.iter().any(|(parent, _)| *parent == t)) {
            self.group
                .folded
                .retain(|(parent, _)| Some(*parent) != active);
            self.strip_limit = 0;
        }
        if limit == 0 {
            return Vec::new();
        }
        if self.strip_limit == limit
            && active.is_none_or(|a| self.strip.contains(&a))
            && (self.active_directory.is_none() || self.active_directory == active)
        {
            return self.strip.clone();
        }
        // Redis directories are accessible in the picker, and take a slot only when active.
        let parents: std::collections::HashSet<_> = self
            .opened
            .iter()
            .filter_map(|t| match t {
                Tab::Key(id, _) => Some(*id),
                _ => None,
            })
            .collect();
        self.active_directory =
            active.filter(|t| matches!(t,Tab::Connection(id) if parents.contains(id)));
        let mut visible: Vec<_> = self
            .opened
            .iter()
            .copied()
            .filter(|t| {
                Some(*t) == active
                    || !(matches!(t, Tab::Connection(id) if parents.contains(id))
                        || self.group.folded.iter().any(|(parent, _)| parent == t))
            })
            .collect();
        // Only scroll enough to expose the requested tab. Keep neighbouring hit targets still.
        let mut start = self
            .strip
            .first()
            .and_then(|a| visible.iter().position(|t| t == a))
            .unwrap_or_default()
            .min(visible.len().saturating_sub(limit));
        if let Some(i) = visible.iter().position(|t| Some(*t) == active) {
            start = start.clamp((i + 1).saturating_sub(limit), i);
        }
        visible.drain(..start);
        visible.truncate(limit);
        self.strip.clone_from(&visible);
        self.strip_limit = limit;
        visible
    }
}
#[derive(Clone, Copy)]
pub(super) enum Action {
    Open,
    Refresh,
    Focus,
    Console,
    NewQuery,
    NewTerminal,
    Duplicate,
    Move(Category),
    Edit,
    Delete,
}
pub(super) fn menu(ui: &mut Ui, p: &Profile, group: Category, action: &mut Option<(u64, Action)>) {
    ui.set_width(super::MENU_WIDTH);
    if super::menu_item(ui, &p.driver, l("打开")).clicked() {
        *action = Some((p.id, Action::Open));
        ui.close();
    }
    if super::menu_item(ui, "reload", l("刷新连接")).clicked() {
        *action = Some((p.id, Action::Refresh));
        ui.close();
    }
    if matches!(p.driver.as_str(), "mysql" | "postgres" | "dm") {
        super::studio::create_db(ui, p);
    }
    if p.driver == "ssh" && super::menu_item(ui, "add", l("新建连接")).clicked() {
        *action = Some((p.id, Action::NewTerminal));
        ui.close();
    }
    if matches!(p.driver.as_str(), "mysql" | "postgres" | "dm")
        && super::menu_item(ui, "new-query", l("新建查询")).clicked()
    {
        *action = Some((p.id, Action::NewQuery));
        ui.close();
    }
    if p.driver == "redis" && super::menu_item(ui, "command", l("控制台")).clicked() {
        *action = Some((p.id, Action::Console));
        ui.close();
    }
    ui.separator();
    if super::menu_item(ui, "rename", l("编辑连接")).clicked() {
        *action = Some((p.id, Action::Edit));
        ui.close();
    }
    if super::menu_item(ui, "copy-path", l("复制连接")).clicked() {
        *action = Some((p.id, Action::Duplicate));
        ui.close();
    }
    if super::menu_item(ui, "folder", l("移动到目录")).clicked() {
        *action = Some((p.id, Action::Move(group)));
        ui.close();
    }
    ui.separator();
    if super::menu_item(ui, "host-address", l("复制地址")).clicked() {
        ui.ctx().copy_text(p.target());
        ui.close();
    }
    ui.separator();
    if super::menu_item(ui, "trash", l("删除连接")).clicked() {
        *action = Some((p.id, Action::Delete));
        ui.close();
    }
}
impl Desktop {
    pub(crate) fn close_database(&mut self, id: u64) {
        self.studio.forget(id);
        self.db_lists.remove(&id);
        self.detach_database(id);
    }
    pub(crate) fn detach_database(&mut self, id: u64) {
        self.databases.remove(&id);
        self.queries.alternate.retain(|_, b| b.target().id != id);
        for d in self.queries.open.values_mut().filter(|d| d.doc.owner == id) {
            d.switching = None;
            d.result = None;
            d.view = None;
            d.affected = None;
            d.statement.clear();
            d.started = None;
            d.duration = Default::default();
            d.risk = None;
            d.error = None;
            d.pane = 1;
            d.busy = false;
        }
        self.shell.tabs.forget_tables(id);
    }
    fn tab_profile(&self, tab: Tab) -> Option<&Profile> {
        let owner = match tab {
            Tab::Connection(id) | Tab::Redis(id) | Tab::Table(id, _) | Tab::Key(id, _) => id,
            Tab::Query(key) => self.queries.open.get(&key)?.doc.owner,
            Tab::Audit | Tab::Local(_) => return None,
        };
        self.profile(self.shell.tabs.owner(owner))
    }
    fn tab_environment(&self, tab: Tab) -> Option<crate::model::Environment> {
        self.tab_profile(tab)?.environment
    }
    pub(super) fn ssh_session(&self) -> Option<u64> {
        if self.shell.settings.is_some() {
            return None;
        }
        match self.selected_tab() {
            Some(Tab::Connection(id)) if self.terminals.contains_key(&id) => Some(id),
            _ => None,
        }
    }

    fn selected_tab(&self) -> Option<Tab> {
        if self.shell.audit {
            return Some(Tab::Audit);
        }
        if let Some(id) = self.shell.tabs.active_local {
            return Some(Tab::Local(id));
        }
        if let Some(id) = self.queries.active {
            return Some(Tab::Query(id));
        }
        if let Some(id) = self.active_console {
            return Some(Tab::Redis(id));
        }
        if let Some((id, n)) = self.key_tabs.active {
            return Some(Tab::Key(id, n));
        }
        let id = self.selected?;
        Some(
            self.databases
                .get(&id)
                .and_then(|b| b.slot())
                .map_or(Tab::Connection(id), |n| Tab::Table(id, n)),
        )
    }
    pub(super) fn connection_action(&mut self, ctx: &egui::Context, id: u64, action: Action) {
        if matches!(action, Action::Duplicate) {
            self.organize(ctx, super::folders::Command::Duplicate(id));
            return;
        }
        if let Action::Move(group) = action {
            self.shell.organize.pick(id, group);
            return;
        }
        if matches!(action, Action::Refresh) {
            self.refresh_connection(ctx, id, false);
            return;
        }
        if matches!(action, Action::NewTerminal) {
            let Some(profile) = self
                .book
                .profiles
                .iter()
                .find(|p| p.id == id && p.driver == "ssh")
                .cloned()
            else {
                return;
            };
            if self.terminal_limit() {
                self.notice = "最多同时打开 8 个内嵌终端。".into();
                return;
            }
            let Some(key) = self.shell.tabs.fork(&profile, self.book.serial) else {
                return;
            };
            self.shell.audit = false;
            self.select(Some(key));
            self.connect_terminal(ctx, profile);
            return;
        }
        if matches!(action, Action::Delete)
            && self
                .shell
                .tabs
                .sessions
                .values()
                .any(|(owner, _)| *owner == id)
        {
            self.notice = "请先关闭此连接的其他终端标签。".into();
            return;
        }
        if matches!(action, Action::NewQuery) {
            self.new_query(id, None, true);
            return;
        }
        if matches!(action, Action::Delete) && self.guard_key_draft(id) {
            return;
        }
        if matches!(action, Action::Delete) && self.guard_table_draft(ctx, id) {
            return;
        }
        if matches!(action, Action::Delete) && self.queries.protected(id) {
            self.notice = crate::query::PROTECTED.into();
            super::feedback::post(ctx, super::feedback::Tone::Warning, crate::query::PROTECTED);
            return;
        }
        if matches!(action, Action::Delete) && self.busy_upload(id) {
            return;
        }
        if matches!(action, Action::Delete) {
            self.shell.tabs.delete = Some(id);
            return;
        }
        // Opening a profile editor does not activate or create a session.
        if matches!(action, Action::Edit) {
            self.cancel_profile();
            self.draft = self.book.profiles.iter().find(|p| p.id == id).cloned();
            self.shell.remember = self.draft.as_ref().is_some_and(Profile::has_password);
            return;
        }
        if matches!(action, Action::Console) {
            self.open_console(id);
            return;
        }
        self.leave_console();
        self.shell.audit = false;
        if self.selected != Some(id) {
            self.select(Some(id));
        } else if self.key_tabs.active.is_some() {
            self.park_key();
        }
        if let Some(b) = self.databases.get_mut(&id) {
            b.focus(None);
        }
        // Focusing another tab or dismissing an editor must never launch SSH.
        if matches!(action, Action::Open) {
            if let Some(page) = self.db_lists.get_mut(&id) {
                page.visible = true;
            }
            // A connection click always navigates to its databases. Tab focus
            // alone preserves the key list. Do not rescan or throw away drafts.
            if let Some(page) = &mut self.directory
                && page.target.id == id
                && !self.committing
            {
                if self.probe.take().is_some() {
                    self.check.access.cancelled();
                }
                page.overview = true;
                page.expanded = false;
                self.notice.clear();
            }
            self.open_profile(ctx, id);
        }
        if matches!(action, Action::Open)
            && self.draft.is_none()
            && !self.terminals.contains_key(&id)
            && let Some(p) = self
                .book
                .profiles
                .iter()
                .find(|p| p.id == id && p.driver == "ssh")
                .cloned()
        {
            self.connect_terminal(ctx, p);
        }
    }
    // The menu targets the profile's default tab. Independent SSH sessions,
    // SQL documents and the standalone Redis console have separate owners.
    pub(super) fn save_blocker(&self, id: u64) -> Option<&'static str> {
        if self.engines.get(&id).is_some_and(|e| e.live()) {
            return Some(crate::locale::localize("请先完成容器操作。"));
        }
        if self.queues.get(&id).is_some_and(|queue| queue.live()) {
            return Some("请先完成消息操作或关闭对应标签。");
        }
        if self.key_draft(Some(id)).is_some() {
            return Some(crate::keys::workspace::PROTECTED);
        }
        if self
            .databases
            .get(&id)
            .is_some_and(|b| b.has_changes() || b.saving())
        {
            return Some("请先完成表格操作，保存或撤销修改。");
        }
        if self.queries.protected(id) {
            return Some(crate::query::PROTECTED);
        }
        self.file_blocker(id)
    }
    pub(super) fn guard_table_draft(&self, ctx: &egui::Context, id: u64) -> bool {
        if self
            .databases
            .get(&id)
            .is_some_and(|b| b.has_changes() || b.saving())
        {
            super::feedback::post(
                ctx,
                super::feedback::Tone::Warning,
                "请先完成表格操作，保存或撤销修改。",
            );
            return true;
        }
        false
    }
    fn refresh_connection(&mut self, ctx: &egui::Context, id: u64, confirmed: bool) {
        if self.committing
            || self.saving.is_some()
            || self.draft.is_some()
            || self.shell.tabs.pending.is_some()
            || !self.book.profiles.iter().any(|p| p.id == id)
            || self.guard_key_draft(id)
            || self.busy_upload(id)
        {
            return;
        }
        if self.guard_table_draft(ctx, id) {
            return;
        }
        if self.queries.protected(id) {
            self.notice = crate::query::PROTECTED.into();
            super::feedback::post(ctx, super::feedback::Tone::Warning, crate::query::PROTECTED);
            return;
        }
        if !confirmed && self.session_live(Some(id)) {
            self.shell.tabs.pending = Some(CloseTarget::Refresh(id));
            return;
        }
        self.release_connection(id);
        self.select(Some(id));
        self.connection_action(ctx, id, Action::Open);
    }

    fn release_connection(&mut self, id: u64) {
        self.engines.remove(&id);
        self.queues.remove(&id);
        self.brokers.remove(&id);
        self.terminals.remove(&id);
        self.forget_keys(id);
        self.close_database(id);
    }

    pub(super) fn confirm_delete(&mut self, ctx: &egui::Context) {
        let Some(id) = self.shell.tabs.delete else {
            return;
        };
        let Some(p) = self.book.profiles.iter().find(|p| p.id == id) else {
            self.shell.tabs.delete = None;
            return;
        };
        let mut cancel = false;
        let mut remove = false;
        let response = modal(ctx, "remove").show(ctx, |ui| {
            ui.set_width(390.);
            crate::ui::theme::dialog_heading(ui, l("删除连接"));
            ui.add_space(10.);
            ui.horizontal(|ui| {
                glyph(ui, &p.driver, 18.);
                ui.add(egui::Label::new(bold(&p.name, 14.)).wrap());
            });
            ui.label(p.target());
            if self.book.queries.iter().any(|q| q.owner == id) {
                ui.colored_label(ui.visuals().warn_fg_color, l("此连接的本机查询也会删除。"));
            }
            ui.add_space(6.);
            ui.label(l("删除本机连接及已存密码，远端数据不受影响。"));
            if !self.notice.is_empty() && self.shell.deleting.is_some() {
                ui.colored_label(ui.visuals().error_fg_color, l(&self.notice));
            }
            ui.add_space(14.);
            ui.add_enabled_ui(self.saving.is_none(), |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.;
                    remove = super::danger(ui, l("确认移除"));
                    cancel = super::secondary(ui, l("取消"));
                });
            });
        });
        if self.saving.is_some() {
            return;
        }
        if cancel || response.should_close() {
            self.shell.tabs.delete = None;
            self.shell.deleting = None;
        } else if remove {
            let mut book = self.book.clone();
            book.queries.retain(|q| q.owner != id);
            book.profiles.retain(|p| p.id != id);
            book.placements.remove(&id);
            self.shell.deleting = Some(id);
            self.save(ctx, book, self.selected.filter(|&selected| selected != id));
        }
    }
    fn label_for(&self, t: Tab) -> (&str, &str) {
        match t {
            Tab::Query(id) => (
                if self.studio.structures.contains_key(&id) {
                    "edit-data"
                } else {
                    self.studio.objects.icon(id)
                },
                self.queries.open.get(&id).map_or("", |d| d.label.as_str()),
            ),
            Tab::Audit => ("pulse", l("连接与审计")),
            Tab::Local(id) => (
                "command",
                self.shell
                    .tabs
                    .local
                    .get(&id)
                    .map_or_else(|| l("本地终端"), |s| s.terminal.paste_target.as_str()),
            ),
            Tab::Redis(id) => (
                "command",
                self.consoles
                    .get(&id)
                    .map_or(l("控制台"), |v| v.title.as_str()),
            ),
            Tab::Table(id, n) => (
                "grid",
                self.databases
                    .get(&id)
                    .map_or("", |b| b.title(n, self.book.hide_schema)),
            ),
            Tab::Connection(id) if self.shell.tabs.sessions.contains_key(&id) => {
                ("ssh", &self.shell.tabs.sessions[&id].1)
            }
            Tab::Connection(id)
                if self.databases.contains_key(&id)
                    && !self.db_lists.get(&id).is_some_and(|d| d.visible) =>
            {
                (
                    "sql",
                    self.databases.get(&id).map_or("", |b| &b.target().database),
                )
            }
            Tab::Key(id, n) => self
                .key_snapshot((id, n))
                .map_or(("key", &self.redis_key), |k| {
                    (
                        if k.kind == "hash" { "hash" } else { "key" },
                        k.key.as_str(),
                    )
                }),
            Tab::Connection(id) => self
                .profile(id)
                .map_or(("workspace", ""), |p| (&p.driver, &p.name)),
        }
    }
    pub(super) fn guard_key_draft(&mut self, id: u64) -> bool {
        if let Some((owner, n)) = self.key_draft(Some(id)) {
            self.focus_key(owner, n);
            self.notice = crate::keys::workspace::PROTECTED.into();
            return true;
        }
        false
    }
    pub(super) fn confirm_key_close(&mut self, ctx: &egui::Context) {
        let Some(slot) = self.key_tabs.closing else {
            return;
        };
        let Some(k) = self.key_snapshot(slot).filter(|k| k.edit.is_some()) else {
            self.key_tabs.closing = None;
            return;
        };
        let (mut cancel, mut discard) = (false, false);
        let response = modal(ctx, "discard-key").show(ctx, |ui| {
            ui.set_width(392_f32.min(ctx.content_rect().width() - 60.));
            crate::ui::theme::dialog_heading(ui, l("Redis 键尚未保存"));
            ui.add_space(8.);
            if let Some(p) = self.book.profiles.iter().find(|p| p.id == slot.0) {
                ui.label(format!(
                    "{} · DB {}",
                    p.name,
                    if p.database.is_empty() {
                        "0"
                    } else {
                        &p.database
                    }
                ));
            }
            egui::ScrollArea::vertical().max_height(84.).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(&k.key).monospace()).wrap());
            });
            ui.add_space(8.);
            ui.label(l("关闭将丢弃未保存的数据草稿，确定关闭？"));
            ui.add_space(16.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                discard = super::danger(ui, l("放弃更改"));
                cancel = super::secondary(ui, l("取消"));
            });
        });
        if discard {
            let tab = Tab::Key(slot.0, slot.1);
            let active = self.selected_tab() == Some(tab);
            self.forget_key(slot);
            if let Some(next) = self.shell.tabs.close(tab)
                && active
            {
                self.choose_tab(ctx, next);
            }
        }
        if discard || cancel || response.should_close() {
            self.key_tabs.closing = None;
        }
    }
    pub(super) fn tabs(&mut self, ui: &mut Ui) {
        let active = self.selected_tab();
        let mut another = None;
        let mut command = None;
        let glass = super::theme::glass::enabled(ui.ctx());
        ui.spacing_mut().item_spacing.x = 0.;
        if self.shell.tabs.opened.is_empty() {
            return;
        }
        let (list_rect, list) = ui.allocate_exact_size(vec2(70., 44.), egui::Sense::click());
        let list_id = egui::Popup::default_response_id(&list);
        let open = egui::Popup::is_id_open(ui.ctx(), list_id);
        let list_face = super::theme::track_bounds(ui, list_rect.shrink2(vec2(2., 0.)));
        super::theme::picker_face(ui, list_face, &list, open);
        let label = l("列表");
        ui.painter().text(
            list_rect.center() - vec2(7., 0.),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(super::theme::BODY),
            ui.visuals().text_color(),
        );
        list.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, list.enabled(), label)
        });
        let (mut choose, mut close) = self.tab_picker(ui, &list, active, open);
        if !glass {
            ui.painter().vline(
                list.rect.right() - 0.5,
                list.rect.y_range(),
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
        }
        let available = ui.available_width();
        let max = (available / 116.).floor() as usize;
        let max = if available >= 86. { max.max(1) } else { 0 };
        let visible = self.shell.tabs.visible(max, active);
        // A saturated strip uses equal hit areas independent of title, font and dirty state.
        // Skip the unbounded measurement; a long title only needs its clipped layout.
        let crowded = self.shell.tabs.opened.len() > max && visible.len() == max;
        let mut captions = std::mem::take(&mut self.shell.tabs.captions);
        captions.resize_with(if crowded { visible.len() } else { 0 }, Caption::default);
        let mut free = available;
        let strip = ui.available_rect_before_wrap();
        let marker = ui.id().with("active-tab-marker");
        let highlight = super::theme::Slide::new(ui, marker.with("face"));
        let mut doc_rows = Vec::with_capacity(visible.len());
        let current = visible.iter().position(|tab| Some(*tab) == active);
        for (index, &tab) in visible.iter().enumerate() {
            // A compact title returns its unused room to subsequent tabs.
            let cell = (free / (visible.len() - index) as f32).clamp(0., 216.);
            let (icon, name) = self.label_for(tab);
            let scoped;
            let name = if let Tab::Key(id, n) = tab
                && let Some(k) = self.key_snapshot((id, n))
            {
                scoped = format!("DB {} · {name}", k.target.db_index());
                scoped.as_str()
            } else {
                name
            };
            let env = self.tab_environment(tab);
            let selected = active == Some(tab);
            let dirty = match tab {
                Tab::Key(id, n) => self.key_snapshot((id, n)).is_some_and(|k| k.edit.is_some()),
                Tab::Query(id) => self
                    .queries
                    .open
                    .get(&id)
                    .is_some_and(|d| d.label != d.doc.title),
                _ => false,
            };
            let title = if dirty && matches!(tab, Tab::Query(_)) {
                name.strip_suffix(" •").unwrap_or(name)
            } else {
                name
            };
            let width = if crowded {
                cell
            } else {
                let w = ui
                    .painter()
                    .layout_no_wrap(
                        title.into(),
                        egui::FontId::proportional(13.),
                        ui.visuals().text_color(),
                    )
                    .size()
                    .x;
                (w + if dirty { 92. } else { 81. }).max(100.).min(cell)
            };
            ui.push_id(tab, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(width,44.),egui::Sense::hover());
                free -= r.width();
                let (title_area, close_area) = tab_regions(r);
                let body = ui
                    .interact(title_area, ui.id().with("body"), egui::Sense::click_and_drag())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                let exit = ui
                    .interact(close_area, ui.id().with("close"), egui::Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(l("关闭标签"));
                let face = if glass{
                    super::theme::track_face(ui, super::theme::track_bounds(ui, r))
                }else{r.shrink2(vec2(2., 5.))};
                if selected {
                    if body.has_focus() || exit.has_focus() {
                        super::theme::focus(ui, face, super::theme::choice_radius(face));
                    }
                    if !glass {
                        // A removed tab has no surface under its old marker. Start at
                        // the new selection when the strip changes length, preserving
                        // travel between tabs within an unchanged layout.
                        super::theme::tab_marker(ui, strip, marker.with(visible.len()), r);
                    }
                } else if !ui.input(|i| i.pointer.primary_down()) {
                    super::theme::surface(ui, face, &body, Some(&exit), false, super::theme::choice_radius(face));
                }
                let ink = ui.visuals().text_color();
                tab_close(ui, &exit);
                super::paint_glyph(ui, icon, tab_icon(title_area));
                if dirty {
                    ui.painter()
                        .circle_filled(title_area.right_center() - vec2(8., 0.), 2.7, ink);
                }
                let rect = egui::Rect::from_min_max(
                    title_area.min + vec2(31., 0.),
                    title_area.max - vec2(if dirty { 16. } else { 3. }, 0.),
                );
                let shortened = captions.get_mut(index).and_then(|c| c.shorten(ui, title, rect.width(), selected && !glass));
                let shown = shortened.unwrap_or(title);
                let text = if selected && !glass {
                    bold(shown, 13.)
                } else {
                    RichText::new(shown).size(13.)
                };
                let text = if matches!(tab,Tab::Table(id,n) if self.databases.get(&id).is_some_and(|b|b.dirty_slot(n))) {
                    text.color(ui.visuals().warn_fg_color)
                } else if selected && glass && env.is_none() {
                    text.color(super::theme::colors(ui).focus)
                } else if let Some(e) = env {
                    text.color(super::connect::env_color(ui, e))
                } else if glass {
                    text.color(super::theme::colors(ui).segment_label)
                } else {
                    text
                };
                let label = egui::WidgetText::from(text).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    rect.width(),
                    egui::TextStyle::Body,
                );
                let clipped = label.elided || shortened.is_some();
                ui.painter().galley(
                    rect.left_center() - vec2(0., label.size().y / 2.),
                    label,
                    ink,
                );
                body.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        true,
                        selected,
                        name,
                    )
                });
                exit.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, l("关闭标签"))
                });
                body.clone().union(exit.clone()).context_menu(|ui|self.tab_commands(ui,tab,&mut command,&mut another));
                doc_rows.push((face, body.clone()));
                if body.middle_clicked() || exit.clicked() || exit.middle_clicked() {
                    close = Some(tab);
                }
                if body.hovered() {
                    let source = self.tab_source(tab);
                    if !source.is_empty() {
                        body.on_hover_text(format!("{name} · {source}"));
                    } else if clipped {
                        body.on_hover_text(name);
                    }
                }
            });
        }
        self.shell.tabs.captions = captions;
        if let Some(i) = highlight.documents(ui, &doc_rows, current) {
            choose = Some(visible[i]);
        }
        if let Some((id, table)) = another {
            self.new_query(id, table.as_ref(), true);
            return;
        }
        if let Some((tab, scope)) = command {
            self.request_group(ui.ctx(), tab, scope);
        } else if let Some(t) = close {
            self.request_close(ui.ctx(), t);
        } else if let Some(tab) = choose {
            self.choose_tab(ui.ctx(), tab);
        }
    }

    fn session_live(&self, owner: Option<u64>) -> bool {
        use crate::terminal::Status;
        let matches = |id| owner.is_none_or(|wanted| wanted == id);
        self.terminals.iter().any(|(&id, t)| {
            matches(id) && matches!(t.status(), Status::Interactive | Status::Connecting)
        }) || self
            .databases
            .iter()
            .any(|(&id, b)| matches(id) && (b.active() || b.loading() || b.has_changes()))
            || (self.probe.is_some() && self.selected.is_some_and(matches))
            || self.engines.iter().any(|(&id, b)| matches(id) && b.live())
            || self.queues.iter().any(|(&id, b)| matches(id) && b.live())
            || self.brokers.iter().any(|(&id, b)| matches(id) && b.live())
            || self.redis_live(owner)
    }
    pub(super) fn workspace_session(&self) -> bool {
        self.shell.tabs.local.values().any(local::Session::live)
            || self.session_live(None)
            || self.consoles.values().any(|c| c.connected() || c.busy())
    }
    pub(super) fn any_session(&self) -> bool {
        self.workspace_session() || self.mcp.slots.iter().any(|slot| !slot.client.is_empty())
    }
    pub(super) fn request_close(&mut self, ctx: &egui::Context, t: Tab) {
        if self.shell.tabs.pending.is_some() || !self.shell.tabs.opened.contains(&t) {
            return;
        }
        if let Tab::Table(id, _) | Tab::Connection(id) = t
            && self.databases.get(&id).is_some_and(|b| b.saving())
        {
            super::feedback::post(
                ctx,
                super::feedback::Tone::Warning,
                "正在处理表格，请稍候。",
            );
            return;
        }
        let live = match t {
            Tab::Local(id) => self.local_live(id),
            Tab::Table(id, slot) => self.databases.get(&id).is_some_and(|b| b.dirty_slot(slot)),
            Tab::Connection(id) => {
                if self.busy_upload(id) || self.guard_key_draft(id) {
                    return;
                }
                self.session_live(Some(id))
            }
            Tab::Redis(id) => self
                .consoles
                .get(&id)
                .is_some_and(|c| c.connected() || c.busy()),
            // Table and key views return borrowed links to the parent.
            Tab::Key(id, n) => self.key_snapshot((id, n)).is_some_and(|k| {
                k.edit.is_none() && !k.browsing && (k.connection.is_some() || k.loading())
            }),
            _ => false,
        };
        if live {
            self.shell.tabs.pending = Some(CloseTarget::Tab(t));
        } else {
            self.close_now(ctx, t);
        }
    }
    pub(super) fn confirm_disconnect(&mut self, ctx: &egui::Context) {
        let Some(target) = self.shell.tabs.pending else {
            return;
        };
        let (title, button, tab) = match target {
            CloseTarget::Group => ("关闭多个标签？", "关闭标签", None),
            CloseTarget::Window => ("断开所有连接并退出？", "断开并退出", None),
            CloseTarget::Refresh(id) => ("断开并重新连接？", "刷新连接", Some(Tab::Connection(id))),
            CloseTarget::Tab(t @ Tab::Local(_)) => ("结束本地终端？", "关闭标签", Some(t)),
            CloseTarget::Tab(t @ Tab::Table(..)) => ("放弃表格修改？", "放弃并关闭", Some(t)),
            CloseTarget::Tab(t) => ("断开连接并关闭？", "确认断开", Some(t)),
        };
        let mut confirm = false;
        let mut cancel = false;
        let response = modal(ctx, "disconnect-session").show(ctx, |ui| {
            ui.set_width(392_f32.min((ctx.content_rect().width() - 60.).max(200.)));
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            crate::ui::theme::dialog_label(ui, bold(l(title), super::theme::TITLE));
            if let Some(t) = tab {
                let (kind, name) = if let Tab::Connection(id) = t
                    && let Some(profile) = self.book.profiles.iter().find(|p| p.id == id)
                {
                    (profile.driver.as_str(), profile.name.as_str())
                } else {
                    self.label_for(t)
                };
                ui.horizontal(|ui| {
                    glyph(ui, kind, 16.);
                    ui.add(egui::Label::new(name).truncate());
                });
            }
            ui.label(
                RichText::new(l(
                    if target == CloseTarget::Group && !self.shell.tabs.group.drafts.is_empty() {
                        "将断开对应会话。默认保留未保存的标签，执行中的操作不会中断。"
                    } else if target == CloseTarget::Group {
                        "关闭标签并断开对应会话。未保存或正在处理的标签会保留。"
                    } else if tab.is_none() {
                        "所有会话将结束，未保存的数据可能丢失。"
                    } else if matches!(tab, Some(Tab::Table(..))) {
                        "此表的未保存修改将丢失。"
                    } else {
                        "当前会话将结束，未保存的数据可能丢失。"
                    },
                ))
                .weak(),
            );
            if target == CloseTarget::Group && !self.shell.tabs.group.drafts.is_empty() {
                let count = self.shell.tabs.group.drafts.len();
                let label = format!("{} ({count})", l("同时放弃这些标签的修改"));
                super::theme::checkbox(ui, &mut self.shell.tabs.group.discard, &label);
                egui::ScrollArea::vertical().max_height(96.).show(ui, |ui| {
                    for &t in &self.shell.tabs.opened {
                        if self.shell.tabs.group.drafts.contains(&t) {
                            ui.add(egui::Label::new(self.label_for(t).1).truncate());
                        }
                    }
                });
            }
            ui.add_space(4.);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                confirm = super::danger(ui, l(button));
                cancel = super::secondary(ui, l("取消"));
            });
        });
        if cancel || response.should_close() {
            if target == CloseTarget::Group {
                self.cancel_group();
            }
            self.shell.tabs.pending = None;
        } else if confirm {
            self.approve_disconnect(ctx, target);
        }
    }
    fn approve_disconnect(&mut self, ctx: &egui::Context, target: CloseTarget) {
        if self.shell.tabs.pending != Some(target) {
            return;
        }
        self.shell.tabs.pending = None;
        if self.committing || self.saving.is_some() {
            return;
        }
        match target {
            CloseTarget::Group => self.close_group(ctx),
            CloseTarget::Refresh(id) => self.refresh_connection(ctx, id, true),
            CloseTarget::Tab(t) => self.close_now(ctx, t),
            CloseTarget::Window => {
                // Child editor windows can become dirty while this dialog is open.
                if self.exit_blocked(ctx) {
                    return;
                }
                self.mcp.revoke();
                self.mcp.pause();
                self.poll_mcp(ctx);
                self.engines.clear();
                self.queues.clear();
                self.brokers.clear();
                self.terminals.clear();
                self.databases.clear();
                self.db_lists.clear();
                self.studio = Default::default();
                self.consoles.clear();
                // Selection changes park the active Redis directory (including its
                // live connection). Drain that cache *after* deselecting, or the
                // OS close event sees another session and prompts a second time.
                self.select(None);
                self.key_tabs = Default::default();
                self.shell.tabs = Default::default();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
    fn close_now(&mut self, ctx: &egui::Context, t: Tab) {
        self.remove_tab(ctx, t, true, false)
    }
    fn remove_tab(&mut self, ctx: &egui::Context, t: Tab, focus: bool, discard: bool) {
        if !self.shell.tabs.opened.contains(&t) {
            return;
        }
        let active = self.selected_tab();
        if let Tab::Query(key) = t {
            if self
                .studio
                .structures
                .get(&key)
                .is_some_and(|s| s.writing())
                || self.studio.objects.writing(key)
                || self
                    .queries
                    .open
                    .get(&key)
                    .is_some_and(|d| d.insert.is_some())
            {
                return;
            }
            if !discard && self.queries.open.get(&key).is_some_and(|d| d.dirty()) {
                self.queries.closing = Some(key);
                return;
            }
            self.studio.structures.remove(&key);
            self.studio.objects.editors.remove(&key);
            self.queries.alternate.remove(&key);
            self.queries
                .recovery
                .remove_draft(self.queries.open.remove(&key));
            if self.queries.active == Some(key) {
                self.queries.active = None;
            }
        }
        if let Tab::Key(id, n) = t {
            if !discard && self.key_snapshot((id, n)).is_some_and(|k| k.edit.is_some()) {
                self.key_tabs.closing = Some((id, n));
                return;
            }
            self.forget_key((id, n));
        }
        if let Tab::Connection(id) = t {
            if self.busy_upload(id) || self.guard_key_draft(id) {
                return;
            }
            self.release_connection(id);
        }
        if let Tab::Table(id, n) = t
            && let Some(b) = self.databases.get_mut(&id)
        {
            b.close(n);
        }
        let next = self.shell.tabs.close(t);
        if let Tab::Local(id) = t {
            self.shell.tabs.local.remove(&id);
            if self.shell.tabs.active_local == Some(id) {
                self.shell.tabs.active_local = None;
            }
        }
        if let Tab::Redis(id) = t {
            self.consoles.remove(&id);
            if self.active_console == Some(id) {
                self.active_console = None;
            }
        }
        // A background SQL draft or console can outlive its parent tab. Clear
        // the parent's secret and abort its pending read without stealing focus.
        if let Tab::Connection(id) = t
            && self.selected == Some(id)
        {
            let console = self.active_console.take();
            let query = self.queries.active.take();
            self.select(None);
            self.active_console = console;
            self.queries.active = query;
        }
        if !focus {
            return;
        }
        if active == Some(t)
            || matches!((active,t),(Some(Tab::Table(id,_) | Tab::Key(id,_)),Tab::Connection(db)) if db==id)
        {
            if let Some(tab) = next {
                self.choose_tab(ctx, tab);
            } else {
                self.shell.audit = false;
                self.select(None);
            }
        }
    }
    fn choose_tab(&mut self, ctx: &egui::Context, tab: Tab) {
        match tab {
            Tab::Audit => {
                self.leave_console();
                self.shell.audit = true;
            }
            Tab::Local(id) => self.focus_local(id),
            Tab::Query(key) => self.focus_query(key),
            Tab::Redis(id) => self.open_console(id),
            Tab::Table(id, n) => {
                self.connection_action(ctx, id, Action::Focus);
                if let Some(page) = self.db_lists.get_mut(&id) {
                    page.visible = false;
                }
                if let Some(b) = self.databases.get_mut(&id) {
                    b.focus(Some(n));
                }
            }
            Tab::Key(id, n) => self.focus_key(id, n),
            Tab::Connection(id) => self.connection_action(ctx, id, Action::Focus),
        }
    }
}

fn tab_regions(r: egui::Rect) -> (egui::Rect, egui::Rect) {
    let mut title = r;
    title.max.x -= 35.;
    let mut close = r;
    close.min.x = title.max.x;
    (title, close)
}
mod batch;
mod picker;

#[cfg(test)]
mod picker_tests;
#[cfg(test)]
mod pressure;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn redis_connection_returns_to_databases_without_rescanning_or_reopening() -> std::io::Result<()>
    {
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = egui::Context::default();
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let mut page = crate::keys::directory::Page::fixture();
        page.target.id = 42;
        page.dbs.total = 16;
        app.book.profiles.push(page.target.clone());
        app.select(Some(42));
        app.directory = Some(Box::new(page));
        app.connection_action(&ctx, 42, Action::Focus);
        assert!(
            !app.directory
                .as_ref()
                .ok_or_else(|| std::io::Error::other("missing directory"))?
                .overview
        );
        for _ in 0..2 {
            app.connection_action(&ctx, 42, Action::Open);
            let page = app
                .directory
                .as_ref()
                .ok_or_else(|| std::io::Error::other("missing directory"))?;
            assert!(page.overview && !page.expanded);
            assert_eq!(page.dbs.total, 16);
            assert!(app.probe.is_none());
        }
        Ok(())
    }
    #[test]
    fn list_search_keeps_focus_across_clicks_and_default_ssh_stays_unique() -> std::io::Result<()> {
        // The local runtime is deliberately never driven, so no SSH is attempted.
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = egui::Context::default();
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let mut profile = Profile::new("ssh");
        profile.id = 11;
        profile.host = "host.invalid".into();
        profile.name = "server".into();
        app.book.profiles.push(profile);
        app.connection_action(&ctx, 11, Action::Open);
        app.connection_action(&ctx, 11, Action::NewTerminal);
        assert_ne!(app.selected, Some(11));
        assert_eq!(app.terminals.len(), 2);
        for _ in 0..2 {
            app.connection_action(&ctx, 11, Action::Open);
        }
        assert_eq!(app.selected, Some(11));
        assert_eq!(app.terminals.len(), 2);
        assert_eq!(app.shell.tabs.opened.len(), 2);
        let frame = |app: &mut Desktop, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(880., 500.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| app.tabs(ui));
                    });
                },
            );
        };
        let click = |app: &mut Desktop, pos| {
            frame(app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    app,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                );
            }
            frame(app, vec![]);
        };
        frame(&mut app, vec![]);
        click(&mut app, egui::pos2(30., 25.));
        assert!(egui::Popup::is_any_open(&ctx));
        click(&mut app, egui::pos2(100., 75.));
        assert!(egui::Popup::is_any_open(&ctx));
        for s in ["ser", "ver"] {
            frame(&mut app, vec![egui::Event::Text(s.into())]);
        }
        assert_eq!(app.shell.tabs.filter, "server");
        click(&mut app, egui::pos2(88., 144.));
        assert!(!egui::Popup::is_any_open(&ctx));
        let session = app
            .selected
            .ok_or_else(|| std::io::Error::other("missing terminal"))?;
        assert_ne!(session, 11);
        app.close_now(&ctx, Tab::Connection(session));
        assert_eq!(app.selected, Some(11));
        assert_eq!(app.terminals.len(), 1);
        assert!(app.terminals.contains_key(&11));
        click(&mut app, egui::pos2(30., 25.));
        assert!(app.shell.tabs.filter.is_empty());
        click(&mut app, egui::pos2(550., 380.));
        assert!(!egui::Popup::is_any_open(&ctx));
        Ok(())
    }
    #[test]
    fn refresh_only_replaces_the_default_session_after_confirmation() -> std::io::Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = egui::Context::default();
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let mut profile = Profile::new("ssh");
        profile.id = 11;
        profile.host = "host.invalid".into();
        app.book.profiles.push(profile);
        app.connection_action(&ctx, 11, Action::Open);
        app.connection_action(&ctx, 11, Action::NewTerminal);
        let other = app
            .selected
            .ok_or_else(|| std::io::Error::other("fork not selected"))?;
        let tabs = app.shell.tabs.opened.clone();
        for terminal in app.terminals.values_mut() {
            terminal.follow.paused = true;
        }
        app.connection_action(&ctx, 11, Action::Refresh);
        assert_eq!(app.shell.tabs.pending, Some(CloseTarget::Refresh(11)));
        assert_eq!(app.selected, Some(other));
        assert!(app.terminals[&11].follow.paused);
        app.approve_disconnect(&ctx, CloseTarget::Refresh(11));
        assert_eq!(app.selected, Some(11));
        assert!(!app.terminals[&11].follow.paused);
        assert!(app.terminals[&other].follow.paused);
        assert_eq!(app.shell.tabs.opened, tabs);
        app.connection_action(&ctx, 99, Action::Refresh);
        assert_eq!(app.selected, Some(11));
        Ok(())
    }
    #[test]
    fn inspecting_connection_with_dirty_query_keeps_draft() -> Result<(), Box<dyn std::error::Error>>
    {
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = egui::Context::default();
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let mut profile = Profile::new("mysql");
        profile.id = 12;
        profile.host = "localhost".into();
        let mut doc = crate::query::Document::new(&profile, None, "test".into());
        doc.text = "SELECT 123".into();
        app.book.profiles.push(profile);
        let tab = app.queries.insert(doc)?;
        app.connection_action(&ctx, 12, Action::Edit);
        assert!(app.draft.is_some() && app.notice.is_empty());
        assert_eq!(app.save_blocker(12), Some(crate::query::PROTECTED));
        assert!(app.save_blocker(13).is_none());
        app.cancel_profile();
        assert_eq!(app.queries.open[&tab].doc.text, "SELECT 123");
        Ok(())
    }
    #[test]
    fn editing_a_closed_profile_preserves_active_tab_and_login() -> std::io::Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = egui::Context::default();
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let mut p = Profile::new("mysql");
        p.id = 12;
        app.book.profiles.push(p);
        app.select(Some(11));
        app.secret.push_str("old");
        app.connection_action(&ctx, 12, Action::Edit);
        assert_eq!(app.draft.as_ref().map(|p| p.id), Some(12));
        assert!(app.draft_secret.is_empty());
        app.draft_secret.push_str("changed");
        app.cancel_profile();
        assert_eq!(app.selected, Some(11));
        assert_eq!(app.shell.tabs.opened, [Tab::Connection(11)]);
        assert!(app.draft_secret.is_empty());
        assert_eq!(app.secret.as_str(), "old");
        Ok(())
    }
    #[test]
    fn redis_window_exit_drops_the_active_directory_before_os_close()
    -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let page = rt.block_on(crate::keys::directory::Page::live_fixture())?;
        let ctx = egui::Context::default();
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let id = page.target.id;
        app.book.profiles.push(page.target.clone());
        app.select(Some(id));
        app.directory = Some(page);
        app.shell.tabs.open(Tab::Key(id, 1));
        app.shell.tabs.open(Tab::Key(id, 2));
        assert!(app.any_session());
        let close = || {
            let mut input = egui::RawInput::default();
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
            input
        };
        let _ = ctx.run(close(), |ctx| app.window_close(ctx));
        assert_eq!(app.shell.tabs.pending, Some(CloseTarget::Window));
        let _ = ctx.run(Default::default(), |ctx| {
            app.approve_disconnect(ctx, CloseTarget::Window)
        });
        assert!(!app.any_session());
        assert!(app.shell.tabs.opened.is_empty());
        assert!(app.directory.is_none());
        let out = ctx.run(close(), |ctx| app.window_close(ctx));
        assert!(
            !out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        assert!(app.shell.tabs.pending.is_none());
        Ok(())
    }
    #[test]
    fn close_confirms_only_the_target_and_window_exit_is_cancelable() -> std::io::Result<()> {
        // No executor is driven. These connection tasks never reach the network.
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = egui::Context::default();
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        for id in [11, 12] {
            let mut profile = Profile::new("ssh");
            profile.id = id;
            profile.name = format!("test-{id}");
            profile.host = "host.invalid".into();
            app.book.profiles.push(profile.clone());
            app.select(Some(id));
            let terminal = crate::terminal::Terminal::connect(
                &app.runtime,
                ctx.clone(),
                profile,
                Default::default(),
            );
            app.terminals.insert(id, terminal);
        }
        let target = Tab::Connection(11);
        app.request_close(&ctx, target);
        assert_eq!(app.shell.tabs.pending, Some(CloseTarget::Tab(target)));
        assert_eq!(app.terminals.len(), 2);
        let _ = ctx.run(Default::default(), |ctx| app.confirm_disconnect(ctx));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.confirm_disconnect(ctx),
        );
        assert!(app.shell.tabs.pending.is_none());
        app.approve_disconnect(&ctx, CloseTarget::Tab(target));
        assert_eq!(app.terminals.len(), 2);
        app.request_close(&ctx, target);
        app.approve_disconnect(&ctx, CloseTarget::Tab(target));
        assert!(!app.terminals.contains_key(&11));
        assert_eq!(app.selected, Some(12));
        assert_eq!(app.book.profiles.len(), 2);
        app.shell.tabs.open(Tab::Audit);
        app.request_close(&ctx, Tab::Audit);
        assert!(app.shell.tabs.pending.is_none());
        let close = || {
            let mut input = egui::RawInput::default();
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
            input
        };
        for _ in 0..2 {
            let out = ctx.run(close(), |ctx| app.window_close(ctx));
            assert!(
                out.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .contains(&egui::ViewportCommand::CancelClose)
            );
            assert_eq!(app.shell.tabs.pending, Some(CloseTarget::Window));
            assert!(app.terminals.contains_key(&12));
        }
        let out = ctx.run(Default::default(), |ctx| {
            app.approve_disconnect(ctx, CloseTarget::Window)
        });
        assert!(
            out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::Close)
        );
        assert!(!app.any_session());
        let out = ctx.run(close(), |ctx| app.window_close(ctx));
        assert!(
            !out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        Ok(())
    }
    #[test]
    fn tab_menu_sweep_never_invokes_the_close_accessory() {
        for glass in [false, true] {
            let ctx = egui::Context::default();
            crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
            crate::ui::theme::install(&ctx);
            crate::ui::theme::glass::set_enabled(&ctx, glass);
            let mut centers = [egui::Pos2::ZERO; 3];
            let mut picked = Vec::new();
            for frame in 0..=28 {
                let pos = match frame {
                    0..=5 | 13..=19 => centers[0],
                    6..=12 => centers[1],
                    _ => centers[2],
                };
                let mut events = vec![egui::Event::PointerMoved(pos)];
                if matches!(frame, 4 | 8 | 11 | 15 | 18 | 23) {
                    events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: matches!(frame, 4 | 11 | 18),
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let _ = ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.set_width(300.);
                            for i in 0..2 {
                                let (hit, close) = ui
                                    .push_id(i, |ui| {
                                        choice_row(ui, "ssh", "demo", i == 0, None, "", None)
                                    })
                                    .inner;
                                centers[i] = hit.rect.center();
                                centers[2] = close.rect.center();
                                assert!(!close.clicked(), "swipe over Close at {frame}");
                                if hit.clicked() {
                                    picked.push((frame, i));
                                }
                            }
                        });
                    },
                );
            }
            assert_eq!(picked, vec![(8, 1), (15, 0)]);
        }
    }

    #[test]
    fn selected_choice_includes_close_but_hit_regions_are_separate() {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        let names = fonts.families[&egui::FontFamily::Proportional].clone();
        fonts
            .families
            .insert(egui::FontFamily::Name("display".into()), names);
        ctx.set_fonts(fonts);
        let mut bounds = None;
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let (name, close) = choice_row(ui, "ssh", "demo", true, None, "", None);
                assert_eq!(name.rect.right(), close.rect.left());
                bounds = Some(name.rect.union(close.rect));
            });
        });
        assert!(out.shapes.iter().any(|shape|matches!(&shape.shape, egui::Shape::Rect(r) if Some(r.rect)==bounds && r.fill==ctx.style().visuals.selection.bg_fill)));
    }
    #[test]
    fn ssh_forks_are_independent_of_default_and_credentials() -> Result<(), &'static str> {
        let mut p = Profile::new("ssh");
        p.id = 13;
        p.name = "app".into();
        let mut tabs = Tabs::default();
        let default = Tab::Connection(p.id);
        tabs.open(default);
        let first = tabs.fork(&p, 14).ok_or("first")?;
        let second = tabs.fork(&p, 14).ok_or("second")?;
        assert_ne!(first, second);
        for key in [first, second] {
            tabs.open(Tab::Connection(key));
            assert_eq!(tabs.owner(key), p.id);
        }
        tabs.open(default);
        assert_eq!(tabs.opened.len(), 3);
        tabs.close(Tab::Connection(first));
        assert!(!tabs.sessions.contains_key(&first));
        assert_eq!(tabs.owner(second), p.id);
        assert!(tabs.opened.contains(&default));
        Ok(())
    }
    #[test]
    fn redis_directory_stays_in_list_but_does_not_push_out_keys() {
        let mut tabs = Tabs::default();
        let parent = Tab::Connection(7);
        let key = Tab::Key(7, 1);
        tabs.open(parent);
        tabs.open(key);
        assert_eq!(tabs.visible(2, Some(key)), [key]);
        assert_eq!(tabs.visible(2, Some(parent)), [parent, key]);
        assert_eq!(tabs.visible(0, Some(key)), []);
        assert_eq!(tabs.opened, [parent, key]);
    }
    #[test]
    fn closing_redis_removes_only_its_own_keys() {
        let mut tabs = Tabs::default();
        for t in [
            Tab::Connection(1),
            Tab::Key(1, 1),
            Tab::Redis(1),
            Tab::Key(2, 2),
            Tab::Key(1, 3),
        ] {
            tabs.open(t);
        }
        tabs.forget_keys(1);
        assert_eq!(tabs.close(Tab::Connection(1)), Some(Tab::Redis(1)));
        assert_eq!(tabs.opened, [Tab::Redis(1), Tab::Key(2, 2)]);
    }
    #[test]
    fn click_regions_do_not_overlap_and_closing_last_returns_home() {
        let (a, b) = tab_regions(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(110., 40.)));
        assert_eq!(a.right(), b.left());
        assert_eq!(a.left(), 0.);
        assert_eq!(
            tab_icon(a).left() - a.left(),
            b.right() - close_box(b).right()
        );
        assert_eq!(tab_icon(a).center().y, close_box(b).center().y);
        assert_eq!(b.right(), 110.);
        assert!(b.contains(egui::pos2(100., 20.)));
        assert!(!a.contains(b.center()));
        assert_eq!(a.height(), b.height());
        assert!(!b.contains(a.center()));
        let mut tabs = Tabs::default();
        let t = Tab::Connection(1);
        tabs.open(t);
        tabs.open(t);
        assert_eq!(tabs.close(t), None);
        assert!(tabs.visible(1, None).is_empty());
    }
    #[test]
    fn active_tab_stays_visible_and_close_falls_back() {
        let mut tabs = Tabs::default();
        for id in 1..=12 {
            tabs.open(Tab::Connection(id));
        }
        tabs.open(Tab::Connection(12));
        assert_eq!(tabs.opened.len(), 12);
        assert_eq!(
            tabs.visible(2, Some(Tab::Connection(12))),
            [Tab::Connection(11), Tab::Connection(12)]
        );
        assert_eq!(tabs.close(Tab::Connection(12)), Some(Tab::Connection(11)));
        assert_eq!(tabs.close(Tab::Connection(1)), Some(Tab::Connection(2)));
    }

    #[test]
    fn disconnect_only_releases_its_own_table_tabs() {
        let mut tabs = Tabs::default();
        for t in [
            Tab::Connection(1),
            Tab::Table(1, 1),
            Tab::Connection(2),
            Tab::Table(2, 1),
            Tab::Table(1, 2),
            Tab::Table(2, 1),
        ] {
            tabs.open(t);
        }
        tabs.forget_tables(1);
        assert_eq!(tabs.close(Tab::Connection(1)), Some(Tab::Connection(2)));
        assert_eq!(tabs.opened, [Tab::Connection(2), Tab::Table(2, 1)]);
    }
}
