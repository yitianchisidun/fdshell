//! Connection organization is local. A drag carries only a stable profile ID.
use super::*;
use crate::model::Book;
use egui::{Context, Key, Modifiers, Response};
use localize as l;
mod picker;

#[derive(Default)]
pub(super) struct Organizer {
    scope: Category,
    undo_scope: Category,
    pub(super) creating: Option<String>,
    dialog: Option<Dialog>,
    pending: Option<Change>,
    undo: Option<Change>,
    pub(super) reveal: Option<String>,
    pub(super) reveal_id: Option<u64>,
}
enum Dialog {
    Name {
        parent: String,
        old: Option<String>,
        name: String,
        focus: bool,
    },
    Move(picker::Picker),
}
pub(super) struct Drag {
    pub(super) group: Category,
    id: u64,
}
pub(super) fn token(group: Category, path: &str) -> String {
    format!("{}/{}", navigation::slot(group), path)
}
pub(super) enum Command {
    Refresh(Category, Option<String>),
    Create(&'static str, String),
    Name(Option<String>, String),
    Duplicate(u64),
    Remove(String),
    Move(u64, String),
    Undo,
}
enum Change {
    Duplicate(u64),
    Name(Option<String>, String),
    Remove(String),
    Move { id: u64, from: String, to: String },
    CreateMove { id: u64, from: String, to: String },
}
impl Organizer {
    pub(super) fn pick(&mut self, id: u64, group: Category) {
        self.scope = group;
        self.dialog = Some(Dialog::Move(picker::Picker::new(id, group)));
    }
}
pub(super) fn label(name: &str) -> &str {
    if name.is_empty() {
        l("根目录")
    } else {
        name
    }
}

fn context(hit: &Response, draw: impl FnOnce(&mut Ui)) {
    let id = hit.id.with("keyboard-menu");
    if hit.has_focus()
        && hit
            .ctx
            .input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10))
    {
        egui::Popup::open_id(&hit.ctx, id);
    }
    if egui::Popup::is_id_open(&hit.ctx, id) {
        egui::Popup::menu(hit).id(id).open_memory(None).show(draw);
    } else {
        hit.context_menu(draw);
    }
}

pub(super) fn connection(
    ui: &Ui,
    hit: &Response,
    p: &Profile,
    group: Category,
    next: &mut Option<(u64, tabs::Action)>,
) {
    let drag = hit.interact(egui::Sense::drag());
    drag.dnd_set_drag_payload(Drag { id: p.id, group });
    if drag.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        ui.painter().rect_filled(
            hit.rect,
            theme::RADIUS,
            theme::colors(ui).side.gamma_multiply(0.48),
        );
    }
    context(hit, |ui| tabs::menu(ui, p, group, next));
}

// Paint only. Never create an interactive overlay over the destination.
// Continue following the pointer if scrolling virtualizes the source row.
pub(super) fn draw_drag(ctx: &Context, book: &Book) {
    let Some(payload) = egui::DragAndDrop::payload::<Drag>(ctx) else {
        return;
    };
    if !ctx.input(|i| i.pointer.primary_down()) {
        return;
    }
    let Some(p) = book.profiles.iter().find(|p| p.id == payload.id) else {
        return;
    };
    let Some(pointer) = ctx.pointer_hover_pos() else {
        return;
    };
    let screen = ctx.content_rect().shrink(6.);
    if screen.width() < 72. || screen.height() < 36. {
        return;
    }
    let palette = theme::palette(ctx.style().visuals.dark_mode);
    let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("connection-drag"));
    let painter = ctx.layer_painter(layer);
    let galley =
        painter.layout_no_wrap(p.name.clone(), egui::FontId::proportional(14.), palette.ink);
    let size = vec2(
        (galley.size().x + 48.).clamp(84., 276.).min(screen.width()),
        32.,
    );
    let mut min = pointer + vec2(12., 12.);
    if min.y + size.y > screen.bottom() {
        min.y = pointer.y - 12. - size.y;
    }
    let rect = egui::Rect::from_min_size(min.max(screen.min).min(screen.max - size), size);
    let shadow = egui::Shadow {
        offset: [0, 3],
        blur: 12,
        spread: 0,
        color: egui::Color32::from_black_alpha(44),
    };
    painter.add(shadow.as_shape(rect, theme::RADIUS));
    painter.rect_filled(rect, theme::RADIUS, palette.glass);
    painter.rect_stroke(
        rect,
        theme::RADIUS,
        egui::Stroke::new(1_f32, palette.line),
        egui::StrokeKind::Inside,
    );
    let mut preview = egui::Ui::new(
        ctx.clone(),
        layer.id,
        egui::UiBuilder::new()
            .layer_id(layer)
            .max_rect(rect)
            .sense(egui::Sense::empty()),
    );
    preview.set_clip_rect(rect);
    super::icons::paint_glyph(
        &preview,
        &p.driver,
        egui::Rect::from_center_size(rect.left_center() + vec2(18., 0.), vec2(16., 16.)),
    );
    painter.with_clip_rect(rect.shrink(8.)).galley(
        rect.left_center() + vec2(34., -galley.size().y / 2.),
        galley,
        palette.ink,
    );
}

pub(super) fn scroll_drag(ui: &Ui) {
    if !egui::DragAndDrop::has_payload_of_type::<Drag>(ui.ctx()) {
        return;
    }
    let clip = ui.clip_rect();
    if let Some(pos) = ui
        .ctx()
        .pointer_hover_pos()
        .filter(|pos| clip.contains(*pos))
    {
        let delta = (24. - (pos.y - clip.top())).max(0.) - (24. - (clip.bottom() - pos.y)).max(0.);
        if delta != 0. {
            ui.scroll_with_delta_animation(
                vec2(0., delta * ui.input(|i| i.stable_dt.min(0.05)) * 32.),
                egui::style::ScrollAnimation::none(),
            );
            ui.ctx().request_repaint();
        }
    }
}
pub(super) fn parent(
    ui: &Ui,
    hit: &Response,
    group: Category,
    folder: Option<&str>,
    state: &Organizer,
    next: &mut Option<(Category, Command)>,
) {
    if let Some(source) = hit.dnd_hover_payload::<Drag>() {
        if source.group == group {
            theme::focus(ui, hit.rect, theme::RADIUS);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
            if hit.dnd_release_payload::<Drag>().is_some() {
                *next = Some((
                    group,
                    Command::Move(source.id, folder.unwrap_or_default().into()),
                ));
            }
        } else {
            ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
        }
    }
    context(hit, |ui| {
        let mut command = None;
        ui.set_width(MENU_WIDTH);
        if menu_item(ui, "reload", l("刷新")).clicked() {
            command = Some(Command::Refresh(group, folder.map(str::to_owned)));
        }
        if folder.is_none_or(|f| f.split('/').count() < 3)
            && menu_item(ui, "folder-plus", l("新建目录")).clicked()
        {
            command = Some(Command::Name(None, folder.unwrap_or_default().into()));
        }
        if state.undo_scope == group
            && state.undo.is_some()
            && menu_item(ui, "cell-undo", l("撤销移动")).clicked()
        {
            command = Some(Command::Undo);
        }
        let mut choices = group.choices();
        if let Some(first) = choices.next() {
            let multi = choices.next().is_some();
            let button = menu_item(ui, "add", l("新建连接"));
            let driver = if multi {
                let p = button.rect.right_center() - vec2(14., 0.);
                ui.painter().add(egui::Shape::line(
                    vec![p - vec2(2., 3.), p + vec2(1., 0.), p + vec2(-2., 3.)],
                    egui::Stroke::new(1.2_f32, ui.visuals().text_color()),
                ));
                egui::containers::menu::SubMenu::new()
                    .show(ui, &button, |ui| navigation::creation_choices(ui, group))
                    .and_then(|r| r.inner)
            } else {
                button.clicked().then_some(first.id)
            };
            if let Some(driver) = driver {
                command = Some(Command::Create(driver, folder.unwrap_or_default().into()));
            }
        }
        if let Some(name) = folder.filter(|s| !s.is_empty()) {
            ui.separator();
            if menu_item(ui, "rename", l("重命名")).clicked() {
                command = Some(Command::Name(Some(name.into()), path_parent(name).into()));
            }
            if menu_item(ui, "trash", l("删除目录")).clicked() {
                command = Some(Command::Remove(name.into()));
            }
        }
        if let Some(op) = command {
            *next = Some((group, op));
            ui.close();
        }
    });
}

pub(super) fn path_parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(base, _)| base)
}
pub(super) fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}
fn inside(path: &str, root: &str) -> bool {
    path == root
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}
fn valid_name(dirs: &[String], old: Option<&str>, name: &str) -> bool {
    let parent = path_parent(name);
    !name.is_empty()
        && name.split('/').count() <= 3
        && name
            .split('/')
            .all(|s| !matches!(s, "" | "." | "..") && s.trim() == s && !s.contains('\\'))
        && (parent.is_empty() || dirs.iter().any(|s| s == parent))
        && old.is_none_or(|s| path_parent(s) == parent)
        && name.len() <= 256
        && !name.chars().any(char::is_control)
        && old != Some(name)
        && (old.is_some() || dirs.len() < 500)
        && !dirs
            .iter()
            .any(|f| Some(f.as_str()) != old && f.eq_ignore_ascii_case(name))
}

fn rewrite(book: &mut Book, group: Category, update: impl Fn(&str) -> String) {
    for p in &mut book.profiles {
        if group == Category::All {
            p.folder = update(&p.folder);
        } else if p.category() == group
            && let Some(path) = book.placements.get_mut(&p.id)
        {
            *path = update(path);
        }
    }
    book.placements.retain(|_, path| !path.is_empty());
}

impl Change {
    #[cfg(test)]
    fn apply(&self, book: &mut Book) -> bool {
        self.apply_in(book, Category::All)
    }
    fn apply_in(&self, book: &mut Book, group: Category) -> bool {
        let dirs = book.directories(group);
        match self {
            Self::Duplicate(id) => return book.duplicate(*id, l(" · 副本")).is_some(),
            Self::Name(old, name) => {
                if !valid_name(dirs, old.as_deref(), name) {
                    return false;
                }
                if let Some(old) = old {
                    if !dirs.contains(old) {
                        return false;
                    }
                    let rename = |path: &str| {
                        if inside(path, old) {
                            format!("{name}{}", &path[old.len()..])
                        } else {
                            path.to_owned()
                        }
                    };
                    let folders: Vec<_> = dirs.iter().map(|path| rename(path)).collect();
                    let mut names = std::collections::HashSet::new();
                    if folders
                        .iter()
                        .any(|path| path.len() > 256 || !names.insert(path.to_ascii_lowercase()))
                    {
                        return false;
                    }
                    *book.directories_mut(group) = folders;
                    rewrite(book, group, rename);
                } else {
                    book.directories_mut(group).push(name.clone());
                }
            }
            Self::Remove(name) => {
                if name.is_empty() || !dirs.contains(name) {
                    return false;
                }
                // Lift child trees intact. Never merge independent folders with the same name.
                let mut roots: std::collections::HashSet<_> = dirs
                    .iter()
                    .filter(|s| s != &name && !s.contains('/'))
                    .map(|s| s.to_ascii_lowercase())
                    .collect();
                let mut lifted = std::collections::HashMap::new();
                for child in dirs.iter().filter(|s| path_parent(s) == name) {
                    let base = leaf(child);
                    let mut dest = base.to_owned();
                    let mut i = 2;
                    while !roots.insert(dest.to_ascii_lowercase()) {
                        dest = format!("{base} {i}");
                        i += 1;
                    }
                    lifted.insert(base.to_owned(), dest);
                }
                let prefix = format!("{name}/");
                let lift = |path: &str| {
                    if path == name {
                        return String::new();
                    }
                    let Some(rest) = path.strip_prefix(&prefix) else {
                        return path.to_owned();
                    };
                    let (child, suffix) = rest
                        .split_once('/')
                        .map_or((rest, String::new()), |(c, s)| (c, format!("/{s}")));
                    format!(
                        "{}{suffix}",
                        lifted.get(child).map_or(child, String::as_str)
                    )
                };
                let folders: Vec<_> = dirs
                    .iter()
                    .filter(|s| s != &name)
                    .map(|s| lift(s))
                    .collect();
                if folders.iter().any(|s| s.len() > 256) {
                    return false;
                }
                *book.directories_mut(group) = folders;
                rewrite(book, group, lift);
            }
            Self::Move { id, from, to } | Self::CreateMove { id, from, to } => {
                let create = matches!(self, Self::CreateMove { .. });
                if from == to
                    || if create {
                        !valid_name(dirs, None, to)
                    } else {
                        !to.is_empty() && !dirs.contains(to)
                    }
                {
                    return false;
                }
                let Some(index) = book.profiles.iter().position(|p| {
                    p.id == *id
                        && (group == Category::All || p.category() == group)
                        && book.placement(group, p) == from
                }) else {
                    return false;
                };
                if create {
                    book.directories_mut(group).push(to.clone());
                }
                if group == Category::All {
                    book.profiles[index].folder.clone_from(to);
                } else if to.is_empty() {
                    book.placements.remove(id);
                } else {
                    book.placements.insert(*id, to.clone());
                }
            }
        }
        true
    }
}

impl Desktop {
    pub(super) fn organize(&mut self, ctx: &Context, op: Command) {
        self.organize_in(ctx, Category::All, op);
    }
    pub(super) fn organize_in(&mut self, ctx: &Context, group: Category, op: Command) {
        if self.saving.is_some() || self.draft.is_some() || self.vault.is_none() {
            return;
        }
        self.shell.organize.scope = group;
        let change = match op {
            Command::Refresh(group, folder) => {
                self.shell.invalidate_navigation();
                self.shell
                    .branches
                    .normal
                    .reveal(group, folder.as_deref().unwrap_or_default());
                feedback::success(ctx, "列表已刷新");
                ctx.request_repaint();
                return;
            }
            Command::Create(driver, folder) => {
                self.begin_connection(driver);
                if let Some(p) = &mut self.draft {
                    if group == Category::All {
                        p.folder = folder;
                    } else if !folder.is_empty() {
                        self.shell.organize.creating = Some(folder);
                    }
                }
                return;
            }
            Command::Duplicate(id) => Change::Duplicate(id),
            Command::Name(old, parent) => {
                self.shell.organize.dialog = Some(Dialog::Name {
                    name: old.as_deref().map(leaf).unwrap_or_default().into(),
                    parent,
                    old,
                    focus: true,
                });
                return;
            }
            Command::Move(id, to) => {
                let Some(p) = self.profile(id) else { return };
                if self.book.placement(group, p) == to {
                    return;
                }
                Change::Move {
                    id,
                    from: self.book.placement(group, p).into(),
                    to,
                }
            }
            Command::Remove(name) => Change::Remove(name),
            Command::Undo => {
                if group != self.shell.organize.undo_scope {
                    return;
                }
                let Some(Change::Move { id, from, to }) = &self.shell.organize.undo else {
                    return;
                };
                Change::Move {
                    id: *id,
                    from: from.clone(),
                    to: to.clone(),
                }
            }
        };
        self.save_change(ctx, change);
    }

    fn save_change(&mut self, ctx: &Context, change: Change) {
        if self.saving.is_some() || self.vault.is_none() {
            return;
        }
        let mut book = self.book.clone();
        if !change.apply_in(&mut book, self.shell.organize.scope) {
            feedback::post(
                ctx,
                feedback::Tone::Warning,
                if matches!(change, Change::Duplicate(_)) {
                    "复制连接失败"
                } else {
                    "目录未更新，请重试"
                },
            );
            return;
        }
        self.shell.organize.pending = Some(change);
        self.save(ctx, book, None);
    }

    // Called only for the matching asynchronous vault write. Never reselect or reconnect.
    pub(crate) fn finish_organization(&mut self, ctx: &Context, ok: bool) -> bool {
        let Some(change) = self.shell.organize.pending.take() else {
            return false;
        };
        if !ok {
            feedback::post(
                ctx,
                feedback::Tone::Failure,
                if matches!(change, Change::Duplicate(_)) {
                    "复制连接失败"
                } else {
                    "目录未更新，请重试"
                },
            );
            return true;
        }
        let group = self.shell.organize.scope;
        self.shell.organize.undo_scope = group;
        self.shell.branches.normal.groups[navigation::slot(group)] = true;
        self.shell.organize.undo = None;
        let mut message = "目录已更新";
        match change {
            Change::Duplicate(id) => {
                if let Some(source) = self.profile(id) {
                    let folder = self.book.placement(group, source).to_owned();
                    self.shell.branches.normal.reveal(group, &folder);
                }
                self.shell.organize.reveal_id = self.book.serial.checked_add(1);
                self.filter.clear();
                message = "已创建副本";
            }
            Change::Move { id, from, to } | Change::CreateMove { id, from, to } => {
                self.filter.clear();
                self.shell.organize.reveal_id = Some(id);
                self.shell.branches.normal.reveal(group, &to);
                self.shell.organize.undo = Some(Change::Move {
                    id,
                    from: to,
                    to: from,
                });
                message = "连接已移动";
            }
            Change::Name(old, name) => {
                if let Some(old) = old {
                    let old = token(group, &old);
                    self.shell
                        .branches
                        .normal
                        .folders
                        .retain(|f| !inside(f, &old));
                }
                self.shell.branches.normal.reveal(group, &name);
                self.shell.organize.reveal = Some(token(group, &name));
                self.filter.clear();
            }
            Change::Remove(name) => {
                let name = token(group, &name);
                self.shell
                    .branches
                    .normal
                    .folders
                    .retain(|f| !inside(f, &name));
            }
        }
        feedback::success(ctx, message);
        true
    }

    pub(super) fn folder_dialog(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.shell.organize.dialog.take() else {
            return;
        };
        let group = self.shell.organize.scope;
        let mut save = None;
        let mut cancel = false;
        let shown = modal(ctx, "organize").show(ctx, |ui| {
            ui.set_width(320.);
            ui.spacing_mut().item_spacing.y = 10.;
            match &mut dialog {
                Dialog::Name {
                    parent,
                    old,
                    name,
                    focus,
                } => {
                    crate::ui::theme::dialog_heading(
                        ui,
                        l(if old.is_some() {
                            "重命名"
                        } else {
                            "新建目录"
                        }),
                    );
                    if !parent.is_empty() {
                        ui.weak(parent.replace('/', "  ›  "));
                    }
                    let enter = check::folder_name(ui, name, std::mem::take(focus));
                    let leaf = name.trim();
                    let path = if parent.is_empty() {
                        leaf.to_owned()
                    } else {
                        format!("{parent}/{leaf}")
                    };
                    let value = path.as_str();
                    let valid = !leaf.contains('/')
                        && valid_name(self.book.directories(group), old.as_deref(), value);
                    if !valid && !leaf.is_empty() && old.as_deref() != Some(value) {
                        ui.colored_label(ui.visuals().error_fg_color, l("请换一个目录名称"));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled_ui(valid, |ui| primary(ui, l("保存"))).inner
                            || (enter && valid)
                        {
                            save = Some(Change::Name(old.clone(), value.to_owned()));
                        }
                        cancel |= secondary(ui, l("取消"));
                    });
                }
                Dialog::Move(picker) => {
                    ui.set_width((ctx.content_rect().width() - 56.).clamp(268., 414.));
                    let Some(p) = self.profile(picker.id) else {
                        cancel = true;
                        return;
                    };
                    if let Some((scope, change)) = picker.show(ui, &self.book, p, &mut cancel) {
                        self.shell.organize.scope = scope;
                        save = Some(change);
                    }
                }
            }
        });
        if let Some(change) = save {
            self.save_change(ctx, change);
        } else if !cancel && !theme::cancel_edit(&shown) {
            self.shell.organize.dialog = Some(dialog);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn move_rename_and_copy_preserve_settings_and_rebind_secrets()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut book = Book::default();
        let mut p = Profile::new("mysql");
        p.name = "研发".repeat(42);
        p.user = "dev".into();
        p.database = "sales".into();
        p.host = "server.example".into();
        p.mcp_access = true;
        p.set_password("test-only")?;
        assert_eq!(book.put(p), Some(1));
        assert!(Change::Name(None, "Ops".into()).apply(&mut book));
        for bad in ["ops", "..", "a\nb", ""] {
            assert!(!Change::Name(None, bad.into()).apply(&mut book));
        }
        let mv = Change::Move {
            id: 1,
            from: String::new(),
            to: "Ops".into(),
        };
        assert!(mv.apply(&mut book));
        assert!(!mv.apply(&mut book));
        assert!(Change::Remove("Ops".into()).apply(&mut book.clone()));
        assert!(Change::Name(Some("Ops".into()), "开发".into()).apply(&mut book));
        assert_eq!(book.duplicate(1, " · 副本"), Some(2));
        assert_eq!(book.duplicate(1, " · 副本"), Some(3));
        assert_eq!(book.duplicate(2, " · 副本"), Some(4));
        let copy = &book.profiles[1];
        assert_eq!(copy.folder, "开发");
        assert!(!copy.mcp_access && copy.has_password() && copy.protect);
        assert_eq!(&*copy.password()?, "test-only");
        assert!(book.profiles[2].name.ends_with("副本 2"));
        assert!(book.profiles[3].name.ends_with("副本 3"));
        assert!(Change::Name(None, "开发/服务".into()).apply(&mut book));
        assert!(Change::Name(None, "开发/服务/网关".into()).apply(&mut book));
        assert!(!Change::Name(None, "开发/服务/网关/v2".into()).apply(&mut book));
        assert!(
            Change::Move {
                id: 3,
                from: "开发".into(),
                to: "开发/服务/网关".into()
            }
            .apply(&mut book)
        );
        assert!(Change::Remove("开发/服务".into()).apply(&mut book.clone()));
        assert!(Change::Name(Some("开发/服务".into()), "开发/API".into()).apply(&mut book));
        assert_eq!(book.profiles[2].folder, "开发/API/网关");
        assert_eq!(leaf(&book.profiles[2].folder), "网关");
        assert_eq!(path_parent(&book.profiles[2].folder), "开发/API");
        assert!(
            Change::Move {
                id: 1,
                from: "开发".into(),
                to: String::new()
            }
            .apply(&mut book)
        );
        assert_eq!(&*book.profiles[0].password()?, "test-only");
        assert!(book.profiles[0].mcp_access && book.valid());
        assert!(book.profiles[0].folder.is_empty());
        assert_eq!(book.profiles[1].folder, "开发");
        Ok(())
    }

    #[test]
    fn scoped_folders_survive_roundtrip_without_copying_connections()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut book = Book::default();
        let redis = Category::Redis;
        for name in ["Ops", "Ops/Nested", "Ops/Nested/Deep", "Nested"] {
            assert!(Change::Name(None, name.into()).apply_in(&mut book, redis));
        }
        assert!(Change::Name(None, "Ops".into()).apply(&mut book));
        for path in ["Ops", "Ops/Nested/Deep", ""] {
            let mut p = Profile::new("redis");
            p.host = "localhost".into();
            let id = book.put(p).ok_or("put")?;
            if !path.is_empty() {
                let mv = Change::Move {
                    id,
                    from: String::new(),
                    to: path.into(),
                };
                assert!(!mv.apply_in(&mut book, Category::Database));
                assert!(mv.apply_in(&mut book, redis));
            }
        }
        assert!(
            Change::Move {
                id: 1,
                from: String::new(),
                to: "Ops".into()
            }
            .apply(&mut book)
        );
        let mut book: Book = serde_json::from_slice(&serde_json::to_vec(&book)?)?;
        assert!(book.valid());
        assert!(Change::Remove("Ops".into()).apply_in(&mut book, redis));
        assert_eq!(book.profiles.len(), 3);
        assert_eq!(book.profiles[0].folder, "Ops");
        assert_eq!(book.placement(redis, &book.profiles[0]), "");
        assert_eq!(book.placement(redis, &book.profiles[1]), "Nested 2/Deep");
        assert!(Change::Remove("Ops".into()).apply(&mut book));
        assert!(book.folders.is_empty() && book.profiles.iter().all(|p| p.folder.is_empty()));
        assert!(
            Change::Move {
                id: 2,
                from: "Nested 2/Deep".into(),
                to: String::new()
            }
            .apply_in(&mut book, redis)
        );
        assert!(book.placements.is_empty() && book.valid());
        Ok(())
    }
    #[test]
    fn saved_move_can_be_undone_without_switching_tabs() -> Result<(), Box<dyn std::error::Error>> {
        use crate::storage::Vault;
        use std::time::{Duration, Instant};
        let root = std::env::temp_dir().join(format!("fdshell-folders-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        let (vault, mut book) = Vault::test_store(root.clone())?;
        let mut p = Profile::new("redis");
        p.host = "localhost".into();
        p.set_password("fixture-copy")?;
        assert_eq!(book.put(p), Some(1));
        book.folders.push("Ops".into());
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let ctx = Context::default();
        let mut app = Desktop::from_book(rt, &ctx, None, book, String::new());
        app.vault = Some(std::sync::Arc::new(vault));
        app.select(Some(1));
        for (op, expected) in [
            (Command::Move(1, "Ops".into()), "Ops"),
            (Command::Undo, ""),
            (Command::Duplicate(1), ""),
        ] {
            app.organize(&ctx, op);
            assert!(app.saving.is_some());
            let start = Instant::now();
            while app.saving.is_some() && start.elapsed() < Duration::from_secs(5) {
                app.poll(&ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(app.saving.is_none());
            assert_eq!(app.selected, Some(1));
            assert_eq!(app.book.profiles[0].folder, expected);
            app.vault = None;
            let (vault, loaded) = Vault::test_store(root.clone())?;
            assert_eq!(loaded.profiles[0].folder, expected);
            if loaded.serial == 2 {
                assert!(app.draft.is_none());
                assert_eq!(&*loaded.profiles[1].password()?, "fixture-copy");
            }
            app.vault = Some(std::sync::Arc::new(vault));
        }
        assert_eq!(app.book.serial, 2);
        drop(app);
        std::fs::remove_file(root.join("connections.fds"))?;
        std::fs::remove_file(root.join("writer.lock"))?;
        std::fs::remove_dir(root)?;
        Ok(())
    }

    #[test]
    fn pointer_drag_moves_once_without_opening_and_parent_menu_opens() {
        for (source_group, target_group, dest, expected) in [
            (Category::All, Category::All, Some("ops"), 1),
            (Category::All, Category::All, None, 1),
            (Category::Ssh, Category::Ssh, None, 1),
            (Category::Ssh, Category::All, Some("ops"), 0),
            (Category::All, Category::Ssh, None, 0),
        ] {
            drag_case(source_group, target_group, dest, expected);
        }
    }
    fn drag_case(
        source_group: Category,
        target_group: Category,
        dest: Option<&str>,
        expected: usize,
    ) {
        use egui::{Event, PointerButton};
        let ctx = Context::default();
        theme::install(&ctx);
        let mut p = Profile::new("ssh");
        p.id = 12;
        p.name = "dev".into();
        let mut book = Book::default();
        book.profiles.push(p.clone());
        let mut previews = Vec::new();
        let mut moves = 0;
        let mut opened = false;
        let mut action = None;
        let mut frame = |events: Vec<Event>| {
            let output = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(240.);
                        let folder = branch(ui, "folder", "ops", "", false, false);
                        let mut op = None;
                        parent(
                            ui,
                            &folder,
                            target_group,dest,
                            &Organizer::default(),
                            &mut op,
                        );
                        if let Some((group, command)) = op {assert_eq!(group,target_group);
                            assert!(matches!(command,Command::Move(12,ref name) if name==dest.unwrap_or_default()));
                            moves += 1;
                        }
                        opened |= folder.context_menu_opened();
                        let hit = tree_leaf(ui, &p.driver, &p.name, false);
                        connection(ui, &hit, &p, source_group, &mut action);
                        assert!(!hit.clicked());
                    });
                    draw_drag(ctx,&book);
                },
            );
            previews.push(
                output
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == "dev" => Some(t.pos),
                        _ => None,
                    })
                    .next_back(),
            );
        };
        let source = egui::pos2(64., 56.);
        let target = egui::pos2(64., 22.);
        let button = |pos, button, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![]);
        frame(vec![
            Event::PointerMoved(source),
            button(source, PointerButton::Primary, true),
        ]);
        frame(vec![Event::PointerMoved(source + vec2(12., 0.))]);
        frame(vec![Event::PointerMoved(target)]);
        frame(vec![button(target, PointerButton::Primary, false)]);
        frame(vec![button(target, PointerButton::Secondary, true)]);
        frame(vec![button(target, PointerButton::Secondary, false)]);
        frame(vec![]);
        assert!(
            previews[2]
                .zip(previews[3])
                .is_some_and(|(a, b)| a.y - b.y > 25.),
            "{previews:?}"
        );
        assert_eq!(previews[0], previews[4]);
        assert_eq!(moves, expected);
        assert!(opened && action.is_none());
    }
}
