//! Connection tree and home list. Tree depth follows actual ancestry.
use super::*;

mod filter;
pub(super) use filter::{Filter, view_label};
const TREE_ICON: f32 = theme::ICON;
const LEAF_HEIGHT: f32 = 28.;
const BRANCH_HEIGHT: f32 = 32.;

pub(super) use crate::model::category_slot as slot;

// Session-only. The active home list is independent of which branches are open.
#[derive(Default)]
pub(super) struct Branches {
    pub(super) normal: Expansion,
    search: Option<Expansion>,
}

#[derive(Default)]
pub(super) struct Expansion {
    pub(super) groups: [bool; 7],
    pub(super) folders: std::collections::HashSet<String>,
    // Search starts with matching paths visible. Toggling them never changes the main tree.
    folders_open_by_default: bool,
}

impl Branches {
    fn visible(&mut self, term: &str) -> &mut Expansion {
        if term.is_empty() {
            self.search = None;
            return &mut self.normal;
        }
        self.search.get_or_insert_with(|| {
            let mut groups = self.normal.groups;
            groups[slot(Category::All)] = true;
            Expansion {
                groups,
                folders_open_by_default: true,
                ..Default::default()
            }
        })
    }
}

impl Expansion {
    fn folder_open(&self, group: Category, path: &str) -> bool {
        self.folders_open_by_default != self.folders.contains(&folders::token(group, path))
    }

    fn toggle_folder(&mut self, group: Category, path: &str) {
        let key = folders::token(group, path);
        if !self.folders.remove(&key) {
            self.folders.insert(key);
        }
    }

    pub(super) fn reveal(&mut self, group: Category, mut path: &str) {
        self.groups[slot(group)] = true;
        while !path.is_empty() {
            self.folders.insert(folders::token(group, path));
            path = folders::path_parent(path);
        }
    }
}
#[derive(Default)]
struct GroupRows {
    count: usize,
    entries: Vec<usize>,
    sections: Vec<(usize, std::ops::Range<usize>)>,
    expandable: std::collections::HashMap<u64, usize>,
    parents: Vec<Option<usize>>,
}

// Indexes are relative to the current book. They contain no credentials.
#[derive(Default)]
pub(super) struct Index {
    hits: std::collections::HashSet<u64>,
    profiles: std::sync::OnceLock<std::collections::HashMap<u64, usize>>,
    tree: Option<(String, [bool; 7], [GroupRows; 7])>,
    home: Option<(String, String, Category, Vec<usize>)>,
}
impl Desktop {
    pub(super) fn profile(&self, id: u64) -> Option<&Profile> {
        self.shell.profile(&self.book, id)
    }
}
impl ShellState {
    pub(crate) fn profile<'a>(&self, book: &'a crate::model::Book, id: u64) -> Option<&'a Profile> {
        let rows = &book.profiles;
        let positions = self
            .navigation
            .profiles
            .get_or_init(|| rows.iter().enumerate().map(|(i, p)| (p.id, i)).collect());
        rows.get(*positions.get(&id)?).filter(|p| p.id == id)
    }
    pub(crate) fn invalidate_navigation(&mut self) {
        self.navigation = Index::default();
        self.tabs.invalidate_filter();
    }
}
impl Index {
    fn tree(
        &mut self,
        book: &crate::model::Book,
        expanded: [bool; 7],
        term: &str,
    ) -> &[GroupRows; 7] {
        if self
            .tree
            .as_ref()
            .is_some_and(|(q, e, _)| q != term || *e != expanded)
        {
            self.tree = None;
        }
        &self
            .tree
            .get_or_insert_with(|| {
                (
                    term.into(),
                    expanded,
                    grouped_with(book, expanded, term, &self.hits),
                )
            })
            .2
    }
    fn home(
        &mut self,
        book: &crate::model::Book,
        group: Category,
        term: &str,
        side: &str,
    ) -> &[usize] {
        if self
            .home
            .as_ref()
            .is_some_and(|(q, s, g, _)| q != term || s != side || *g != group)
        {
            self.home = None;
        }
        &self
            .home
            .get_or_insert_with(|| {
                let rows = book
                    .profiles
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| {
                        ((group == Category::All || p.category() == group)
                            && matches_connection(book, p, term)
                            && (side.is_empty()
                                || self.hits.contains(&p.id)
                                || matches_connection(book, p, side)))
                        .then_some(i)
                    })
                    .collect();
                (term.into(), side.into(), group, rows)
            })
            .3
    }
}
fn matches_connection(book: &crate::model::Book, p: &Profile, term: &str) -> bool {
    p.matches(Category::All, term)
        || book
            .placements
            .get(&p.id)
            .is_some_and(|path| crate::search::contains(path, term))
}
// Group once per filter or expansion change. Keep display order within each folder, without
// sorting 10,000 items or allocating rows for collapsed categories.
#[cfg(test)]
fn grouped(book: &crate::model::Book, expanded: [bool; 7], term: &str) -> [GroupRows; 7] {
    grouped_with(book, expanded, term, &Default::default())
}
fn grouped_with(
    book: &crate::model::Book,
    expanded: [bool; 7],
    term: &str,
    hits: &std::collections::HashSet<u64>,
) -> [GroupRows; 7] {
    let mut groups: [GroupRows; 7] = Default::default();
    for (i, p) in book
        .profiles
        .iter()
        .enumerate()
        .filter(|(_, p)| hits.contains(&p.id) || matches_connection(book, p, term))
    {
        for n in [0, slot(p.category())] {
            groups[n].count += 1;
            if expanded[n] {
                groups[n].entries.push(i);
            }
        }
    }
    for group in [
        Category::All,
        Category::Ssh,
        Category::Database,
        Category::Redis,
        Category::Messaging,
        Category::Queue,
        Category::Docker,
    ] {
        let n = slot(group);
        if !expanded[n] {
            continue;
        }
        let rows = &mut groups[n];
        let dirs = book.directories(group);
        if !dirs.is_empty() {
            let order: std::collections::HashMap<_, _> = dirs
                .iter()
                .enumerate()
                .map(|(i, s)| (s.as_str(), i))
                .collect();
            let mut buckets = vec![Vec::new(); dirs.len() + 1];
            for i in rows.entries.drain(..) {
                let path = book.placement(group, &book.profiles[i]);
                buckets[order.get(path).copied().unwrap_or(dirs.len())].push(i);
            }
            rows.parents = dirs
                .iter()
                .map(|s| order.get(folders::path_parent(s)).copied())
                .collect();
            let mut visible = vec![term.is_empty(); dirs.len()];
            let mut paths = Vec::with_capacity(dirs.len());
            for (i, bucket) in buckets.iter().take(dirs.len()).enumerate() {
                let mut path = vec![i];
                let mut at = i;
                while let Some(parent) = rows.parents[at] {
                    path.push(parent);
                    at = parent;
                }
                if !bucket.is_empty()
                    || (!term.is_empty() && crate::search::contains(&dirs[i], term))
                {
                    for &ancestor in &path {
                        visible[ancestor] = true;
                    }
                }
                path.reverse();
                paths.push(path);
            }
            paths.sort_unstable();
            for path in paths {
                if let Some(&i) = path.last().filter(|&&i| visible[i]) {
                    let start = rows.entries.len();
                    rows.entries.append(&mut buckets[i]);
                    rows.sections.push((i, start..rows.entries.len()));
                }
            }
            let start = rows.entries.len();
            rows.entries.append(&mut buckets[dirs.len()]);
            if rows.entries.len() > start {
                rows.sections.push((dirs.len(), start..rows.entries.len()));
            }
        } else if !rows.entries.is_empty() {
            rows.sections.push((0, 0..rows.entries.len()));
        }
        for (pos, &i) in rows.entries.iter().enumerate() {
            let p = &book.profiles[i];
            if p.driver != "ssh" {
                rows.expandable.insert(p.id, pos);
            }
        }
    }
    groups
}
fn visible_leaf_span(ui: &Ui, len: usize) -> std::ops::Range<usize> {
    let h = LEAF_HEIGHT.max(ui.spacing().interact_size.y) + ui.spacing().item_spacing.y;
    let origin = ui.cursor().top();
    let clip = ui.clip_rect();
    if origin > clip.bottom() + h {
        return 0..0;
    }
    let start = (((clip.top() - origin) / h).floor() as usize)
        .saturating_sub(1)
        .min(len);
    let end = (((clip.bottom() - origin) / h).ceil() as usize)
        .saturating_add(1)
        .min(len);
    start..end.max(start)
}
// Never skip an expanded row. Its children can intersect the viewport even
// when the parent is outside it. Only flat runs have a predictable height.
fn next_leaf(ui: &mut Ui, rows: &mut std::ops::Range<usize>, anchors: &[usize]) -> Option<usize> {
    while rows.start < rows.end {
        let at = rows.start;
        let boundary = anchors
            .get(anchors.partition_point(|&pos| pos < at))
            .copied()
            .unwrap_or(rows.end)
            .min(rows.end);
        if boundary == at {
            return rows.next();
        }
        let span = visible_leaf_span(ui, boundary - at);
        if !span.is_empty() {
            skip_leaves(ui, span.start);
            rows.start += span.start;
            return rows.next();
        }
        skip_leaves(ui, boundary - at);
        rows.start = boundary;
    }
    None
}
fn skip_leaves(ui: &mut Ui, n: usize) {
    if n > 0 {
        ui.add_space(
            n as f32
                * (LEAF_HEIGHT.max(ui.spacing().interact_size.y) + ui.spacing().item_spacing.y),
        );
        ui.skip_ahead_auto_ids(n);
    }
}

// Variable-height expanded database/Redis subtrees still do their own layout.
pub(super) fn skip_leaf(ui: &mut Ui) -> bool {
    skip_row(ui, LEAF_HEIGHT)
}
fn skip_row(ui: &mut Ui, height: f32) -> bool {
    let y = ui.cursor().top();
    let height = height.max(ui.spacing().interact_size.y);
    let clip = ui.clip_rect();
    if y + height < clip.top() - height || y > clip.bottom() + height {
        ui.add_space(height + ui.spacing().item_spacing.y);
        ui.skip_ahead_auto_ids(1);
        true
    } else {
        false
    }
}

#[derive(Clone, Copy)]
pub(super) struct TreeLevel(u8);
impl TreeLevel {
    pub(super) const ROOT: Self = Self(0);
    pub(super) fn child(self) -> Self {
        Self(self.0 + 1)
    }
    pub(super) fn indent(self, ui: &mut Ui) {
        let step = if ui.available_width() < 175. { 9. } else { 11. };
        ui.add_space(step * f32::from(self.0));
    }
}
pub(super) fn tree_leaf(ui: &mut Ui, icon: &str, title: &str, active: bool) -> egui::Response {
    styled_row(
        ui,
        icon,
        title,
        active,
        LEAF_HEIGHT,
        RowStyle::TreeLabel,
        "",
    )
}
pub(super) fn arrow_clicked(hit: &egui::Response) -> bool {
    hit.interact_pointer_pos()
        .is_some_and(|p| p.x < hit.rect.left() + TREE_ARROW)
}

pub(super) fn branch(
    ui: &mut Ui,
    icon: &str,
    title: &str,
    count: &str,
    expanded: bool,
    active: bool,
) -> egui::Response {
    branch_row(ui, icon, (title, None), count, expanded, active, None)
}

pub(super) fn branch_row(
    ui: &mut Ui,
    icon: &str,
    (title, color): (&str, Option<egui::Color32>),
    count: &str,
    expanded: bool,
    active: bool,
    slide: Option<theme::Slide>,
) -> egui::Response {
    let (rect, hit) = ui.allocate_exact_size(
        vec2(ui.available_width(), BRANCH_HEIGHT),
        egui::Sense::click(),
    );
    let painter = ui.painter();
    let radius = theme::choice_radius(rect);
    if let Some(slide) = slide
        && active
    {
        slide.category(ui, rect, hit.is_pointer_button_down_on());
        if hit.has_focus() {
            theme::focus(ui, rect, radius);
        }
    } else {
        theme::surface(
            ui,
            rect,
            &hit,
            None,
            active || hit.context_menu_opened(),
            radius,
        );
    }
    let center = rect.left_center();
    let arrow = center + vec2(TREE_ARROW / 2., 0.);
    let angle = motion(ui, hit.id.with("arrow"), expanded) * std::f32::consts::FRAC_PI_2;
    let rot = egui::emath::Rot2::from_angle(angle);
    painter.add(egui::Shape::line(
        [vec2(-1.5, -3.), vec2(1.5, 0.), vec2(-1.5, 3.)]
            .map(|delta| arrow + rot * delta)
            .to_vec(),
        egui::Stroke::new(1.2_f32, ui.visuals().text_color()),
    ));
    paint_glyph(
        ui,
        icon,
        egui::Rect::from_center_size(
            center + vec2(TREE_ARROW + TREE_ICON / 2., 0.),
            egui::Vec2::splat(TREE_ICON),
        ),
    );
    let suffix = painter.text(
        rect.right_center() - vec2(10., 0.),
        egui::Align2::RIGHT_CENTER,
        count,
        egui::FontId::proportional(12.),
        ui.visuals().weak_text_color(),
    );
    let label = if let Some(color) = color {
        RichText::new(title).monospace().size(13.).color(color)
    } else if icon == "sql" && slide.is_none() && (expanded || active) {
        bold(title, 14.).color(theme::colors(ui).blue)
    } else if active {
        bold(title, 14.)
    } else if expanded && matches!(icon, "grid" | "view" | "query" | "routine") {
        bold(title, 13.5)
    } else {
        RichText::new(title).size(14.)
    };
    let pos = center + vec2(TREE_ARROW + TREE_ICON + TREE_GAP, 0.);
    let galley = egui::WidgetText::from(label).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (suffix.left() - pos.x - 8.).max(1.),
        egui::TextStyle::Body,
    );
    painter.galley(
        pos - vec2(0., galley.size().y / 2.),
        galley,
        ui.visuals().text_color(),
    );
    hit.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::CollapsingHeader, true, expanded, title)
    });
    hit.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[derive(Clone, Copy)]
enum Creation {
    Connection(&'static str),
    Local(crate::terminal::LocalShell),
}

// Folder menus can create saved connections only.
pub(super) fn creation_choices(ui: &mut Ui, scope: Category) -> Option<&'static str> {
    match creation_menu(ui, scope, false)? {
        Creation::Connection(driver) => Some(driver),
        Creation::Local(_) => None,
    }
}

fn creation_menu(ui: &mut Ui, scope: Category, local: bool) -> Option<Creation> {
    ui.set_width(MENU_WIDTH);
    ui.spacing_mut().item_spacing.y = 0.;
    let mut rows = Vec::with_capacity(15);
    if local {
        use crate::terminal::LocalShell;
        for shell in [LocalShell::PowerShell, LocalShell::Cmd] {
            rows.push((
                menu_item(ui, "command", shell.label()).on_hover_text(LocalShell::privilege_hint()),
                Creation::Local(shell),
            ));
        }
        ui.add_space(3.);
        ui.separator();
        ui.add_space(3.);
    }
    for group in [
        Category::Ssh,
        Category::Database,
        Category::Redis,
        Category::Messaging,
        Category::Queue,
        Category::Docker,
    ] {
        if scope != Category::All && scope != group {
            continue;
        }
        if scope == Category::All && group != Category::Ssh {
            ui.add_space(3.);
            ui.separator();
            ui.add_space(3.);
        }
        for svc in group.choices() {
            rows.push((
                menu_item(ui, svc.id, svc.label),
                Creation::Connection(svc.id),
            ));
        }
    }
    let bounds = rows.first()?.0.rect.union(rows.last()?.0.rect);
    let pointer = theme::track_pointer(ui, rows.iter().map(|v| &v.0), bounds);
    let chosen = rows.iter().find(|(hit, _)| {
        hit.clicked()
            || pointer
                .is_some_and(|t| t.released && hit.interact_rect.contains(t.pos) && hit.enabled())
    })?;
    ui.close();
    Some(chosen.1)
}
impl Desktop {
    pub(super) fn begin_connection(&mut self, driver: &str) {
        self.shell.audit = false;
        self.select(None);
        self.shell.remember = false;
        self.shell.password_cleared = false;
        self.shell.organize.creating = None;
        self.draft = Some(Profile::new(driver));
    }
    pub(super) fn create_menu(&mut self, ui: &mut Ui, plus: bool) {
        let z = self.zh;
        let scope = if self.active_console.is_some()
            || self.shell.tabs.active_local.is_some()
            || self.selected.is_some()
            || self.shell.audit
        {
            Category::All
        } else {
            self.group
        };
        let mut choices = scope.choices();
        let Some(first) = choices.next() else { return };
        let local = cfg!(windows) && (plus || scope == Category::All);
        let label = if local {
            localize("新建连接或本地终端")
        } else {
            tr(z, "新建连接", "New connection")
        };
        let response = if plus {
            icon_button(ui, "add", label, vec2(30., 30.))
        } else {
            action(ui, label, Role::Create)
        };
        if !local && choices.next().is_none() {
            if response.clicked() {
                self.begin_connection(first.id);
            }
            return;
        }
        let frame = theme::popup(ui);
        egui::Popup::menu(&response)
            .gap(5.)
            .frame(frame)
            .show(|ui| {
                ui.set_width(MENU_WIDTH);
                let max = (ui.ctx().content_rect().height() - 78.).max(96.);
                let selection = egui::ScrollArea::vertical()
                    .max_height(max)
                    .auto_shrink([false, true])
                    .show(ui, |ui| creation_menu(ui, scope, local))
                    .inner;
                match selection {
                    Some(Creation::Connection(driver)) => self.begin_connection(driver),
                    Some(Creation::Local(shell)) => self.open_local(ui.ctx(), shell),
                    None => {}
                }
            });
    }
    pub(super) fn sidebar(&mut self, ui: &mut Ui) {
        let z = self.zh;
        ui.horizontal(|ui| {
            ui.set_height(36.);
            ui.add_space(TREE_ARROW + 8. - 15.);
            let show_word = ui.available_width() >= 196.;
            let (area, response) = ui.allocate_exact_size(
                vec2(if show_word { 111. } else { 30. }, 30.),
                egui::Sense::hover(),
            );
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "fdshell")
            });
            // Keep a stable drag surface even with a full tab strip. The
            // reference and create buttons own the trailing edge.
            super::chrome::caption(
                ui,
                area.expand2(vec2(0., 3.))
                    .with_max_x((ui.max_rect().right() - 74.).max(area.right())),
            );
            brand::identity(ui, area.left_center(), 30., show_word);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                self.create_menu(ui, true);
                if icon_button(
                    ui,
                    "book",
                    &super::shortcuts::Action::Library.hint(ui.ctx(), tr(z, "速查库", "Reference")),
                    vec2(30., 30.),
                )
                .clicked()
                {
                    self.open_reference();
                }
            });
        });
        // Match the tab strip (44) and the workbench toolbar centre (65).
        let border = ui.cursor().min.y;
        ui.painter().hline(
            ui.max_rect().x_range().expand(12.),
            border - 0.5,
            egui::Stroke::new(1_f32, theme::colors(ui).line),
        );
        ui.add_space(f32::from(super::cells::TOOL_INSET));
        let search =
            super::controls::connection_search(ui, &mut self.filter, localize("搜索连接和对象"));
        if self.draft.is_none()
            && self.shell.settings.is_none()
            && !self.library.open
            && self.shell.tabs.delete.is_none()
            && super::database::shortcuts(ui)
            && super::shortcuts::Action::Connections.take(ui.ctx())
        {
            search.request_focus();
        }
        ui.add_space((f32::from(super::cells::TOOL_INSET) - ui.spacing().item_spacing.y).max(0.));
        let term = self.filter.trim().to_lowercase();
        self.search_children(&term);
        let mut chosen = None;
        let mut read_key = None;
        let mut redis_request = None;
        let held = self.selected.is_some_and(|id| self.held_key(id).is_some());
        let mut open_table = None;
        let mut open_db = None;
        let mut query_action = None;
        let mut action = None;
        let mut organize = None;
        let reveal_folder = self.shell.organize.reveal.take();
        let reveal_copy = self.shell.organize.reveal_id.take();
        theme::edge_scroll(ui, 12., |ui, content_width| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(
                    (ui.available_height()
                        - 27.
                        - 114. * motion(ui, ui.id().with("tools"), !self.shell.fold_tools))
                    .max(80.),
                )
                .show(ui, |ui| {
                    ui.set_width(content_width);
                    folders::scroll_drag(ui);
                    ui.spacing_mut().item_spacing.y = 1.;
                    let branches = self.shell.branches.visible(&term);
                    let groups = self
                        .shell
                        .navigation
                        .tree(&self.book, branches.groups, &term);
                    let reveal = self.queries.reveal.and_then(|key| {
                        self.book
                            .queries
                            .iter()
                            .find(|q| q.id == key)
                            .map(|q| q.owner)
                    });
                    let slide = theme::Slide::new(ui, ui.id().with("main-category"));
                    for (group, name, icon) in [
                        (Category::All, tr(z, "全部", "All"), "workspace"),
                        (Category::Ssh, "SSH", "ssh"),
                        (Category::Database, tr(z, "数据库", "Databases"), "sql"),
                        (Category::Redis, "Redis", "redis"),
                        (Category::Messaging, "MQTT", "mqtt"),
                        (Category::Queue, localize("消息队列"), "queues"),
                        (Category::Docker, "Docker", "docker"),
                    ] {
                        let slot = slot(group);
                        let open = branches.groups[slot];
                        let visible = &groups[slot];
                        let active = self.group == group
                            && self.active_console.is_none()
                            && self.shell.tabs.active_local.is_none()
                            && self.selected.is_none()
                            && !self.shell.audit;
                        let count = visible.count.to_string();
                        let response = ui
                            .push_id(("category", slot), |ui| {
                                branch_row(ui, icon, (name,None), &count, open, active, Some(slide))
                            })
                            .inner;
                        folders::parent(
                            ui,
                            &response,
                            group,
                            None,
                            &self.shell.organize,
                            &mut organize,
                        );
                        if !open
                            && response
                                .dnd_hover_payload::<folders::Drag>()
                                .is_some_and(|d| d.group == group)
                        {
                            branches.groups[slot] = true;
                        }
                        if response.clicked() {
                            let arrow = arrow_clicked(&response);
                            branches.groups[slot] = if arrow || active { !open } else { true };
                            if !arrow {
                                self.shell.audit = false;
                                self.group = group;
                                self.shell.home_filter.clear();
                                chosen = Some(None);
                            }
                        }
                        let reveal_children=motion(ui,response.id.with("children"),open);
                        if open {
                            let opacity=ui.opacity();
                            ui.multiply_opacity(0.48+0.52*reveal_children);
                            let folder_level = TreeLevel::ROOT.child();
                            // Expanded nodes must lay out their own variable-height children.
                            // Jump over contiguous runs of ordinary off-screen rows between them.
                            let mut anchors: Vec<_> = self
                                .databases
                                .keys()
                                .chain(self.db_lists.keys())
                                .chain(self.selected.iter())
                                .filter_map(|id| visible.expandable.get(id).copied())
                                .collect();
                            anchors.sort_unstable();
                            anchors.dedup();
                            'sections: for (index, section) in &visible.sections {
                                let mut depth = folder_level;
                                let dirs = self.book.directories(group);
                                if let Some(folder) = dirs.get(*index).map(String::as_str) {
                                    let mut current = *index;
                                    while let Some(parent) = visible.parents[current] {
                                        if !branches.folder_open(group, &dirs[parent]) {
                                            continue 'sections;
                                        }
                                        depth = depth.child();
                                        current = parent;
                                    }
                                    let folder_level = depth;
                                    depth = depth.child();
                                    let title = if current == *index {
                                        folders::label(folder)
                                    } else {
                                        folders::leaf(folder)
                                    };
                                    let closed = !branches.folder_open(group, folder);
                                    let reveal = reveal_folder.as_ref()
                                        == Some(&folders::token(group, folder));
                                    if reveal || !skip_row(ui, BRANCH_HEIGHT) {
                                        let hit = ui
                                            .push_id(("folder", slot, folder), |ui| {
                                                ui.horizontal(|ui| {
                                                    folder_level.indent(ui);
                                                    branch(ui, "folder", title, "", !closed, false)
                                                })
                                                .inner
                                            })
                                            .inner;
                                        if reveal {
                                            hit.scroll_to_me(None);
                                        }
                                        folders::parent(
                                            ui,
                                            &hit,
                                            group,
                                            Some(folder),
                                            &self.shell.organize,
                                            &mut organize,
                                        );
                                        if hit.clicked() {
                                            branches.toggle_folder(group, folder);
                                        }
                                    }
                                    if closed {
                                        continue;
                                    }
                                }

                                if group == Category::All
                                    && let Some(id) = reveal_copy
                                    && let Some(at) = section.clone().find(|&at| {
                                        self.book.profiles[visible.entries[at]].id == id
                                    })
                                {
                                    anchors.push(at);
                                    anchors.sort_unstable();
                                }
                                let mut rows = section.clone();
                                while let Some(at) = next_leaf(ui, &mut rows, &anchors) {
                                    let p = &self.book.profiles[visible.entries[at]];
                                    let has_db = self.databases.contains_key(&p.id);
                                    let filter = if term.is_empty() || matches_connection(&self.book,p,&term) {Filter::default()} else { Filter(&term) };
                                    let show_queries =
                                        matches!(p.driver.as_str(), "mysql" | "postgres" | "dm")
                                            && (has_db || self.selected == Some(p.id));
                                    let show_keys = p.driver == "redis"
                                        && self.selected == Some(p.id)
                                        && self.active_console.or(self.selected) == Some(p.id)
                                        && !self.shell.audit
                                        && self.directory.is_some();
                                    let expandable = connect::catalog_intent(p).is_some();
                                    let has_children = show_queries
                                        || show_keys
                                        || self.db_lists.contains_key(&p.id);
                                    let show_copy =
                                        group == Category::All && reveal_copy == Some(p.id);
                                    if !show_copy
                                        && !has_children
                                        && !has_db
                                        && skip_row(ui, LEAF_HEIGHT)
                                    {
                                        continue;
                                    }
                                    let folded = ui
                                        .push_id((slot, p.id), |ui| {
                                            let id = if term.is_empty() {ui.id().with("folded-objects")} else {ui.id().with(("search-folded",&term))};
                                            if reveal == Some(p.id) {
                                                ui.data_mut(|d| d.remove::<bool>(id));
                                            }
                                            let mut folded = has_children
                                                && ui.data(|d| {
                                                    d.get_temp::<bool>(id).unwrap_or(false)
                                                });
                                            ui.horizontal(|ui| {
                                                depth.indent(ui);
                                                let pick = ui.id().with(("profile", p.id));
                                                let active = if p.driver == "redis" {
                                                    self.active_console.or(self.selected)
                                                        == Some(p.id)
                                                        && !self.shell.audit
                                                        && (folded
                                                            || self
                                                                .directory
                                                                .as_ref()
                                                                .is_none_or(|page| page.overview))
                                                } else {
                                                    super::picked(ui, pick)
                                                        || self.active_console.or(self
                                                            .selected
                                                            .map(|key| self.shell.tabs.owner(key)))
                                                            == Some(p.id)
                                                            && !self.shell.audit
                                                            && (!has_db
                                                                || folded
                                                                || self
                                                                    .db_lists
                                                                    .get(&p.id)
                                                                    .is_some_and(|d| d.visible))
                                                };
                                                let elapsed = if self.book.hide_latency {
                                                    String::new()
                                                } else {
                                                    connect::latency_label(self.shell.latency.get(&p.id).copied())
                                                };
                                                let render = |ui: &mut Ui| {
                                                    let suffix = if ui.available_width() >= 120. { &elapsed[..] } else { "" };
                                                    if has_children || expandable {
                                                        branch(
                                                            ui,
                                                            &p.driver,
                                                            &p.name,
                                                            suffix,
                                                            has_children && !folded,
                                                            active,
                                                        )
                                                    } else {
                                                        styled_row(ui, &p.driver, &p.name, active, LEAF_HEIGHT, RowStyle::TreeLabel, suffix)
                                                    }
                                                };
                                                let hit = if let Some(env) = p.environment {
                                                    ui.scope(|ui| {
                                                        let color = connect::env_color(ui, env);
                                                        ui.visuals_mut().override_text_color =
                                                            Some(color);
                                                        ui.visuals_mut()
                                                            .widgets
                                                            .active
                                                            .fg_stroke
                                                            .color = color;
                                                        render(ui)
                                                    })
                                                    .inner
                                                } else {
                                                    render(ui)
                                                };
                                                if show_copy {
                                                    hit.scroll_to_me(None);
                                                }
                                                folders::connection(
                                                    ui,
                                                    &hit,
                                                    p,
                                                    group,
                                                    &mut action,
                                                );
                                                if hit.clicked() {
                                                    super::pick(ui, &hit, pick);
                                                    if connect::activate_profile(&hit, p) {
                                                        if has_children && arrow_clicked(&hit) {
                                                            folded = !folded;
                                                        } else {
                                                            folded = false;
                                                            action = Some((p.id, tabs::Action::Open));
                                                        }
                                                        ui.data_mut(|d| d.insert_temp(id, folded));
                                                    }
                                                }
                                            });
                                            folded
                                        })
                                        .inner;
                                    if folded {
                                        continue;
                                    }
                                    // The active database expands in place. Keep its siblings at
                                    // their original positions relative to the expanded subtree.
                                    let names = self
                                        .db_lists
                                        .get(&p.id)
                                        .map_or(&[][..], |page| page.rows.as_slice());
                                    let at = self.databases.get(&p.id).and_then(|b| {
                                        names.iter().position(|row| row.0 == b.target().database)
                                    });
                                    let mut siblings =
                                        |ui: &mut Ui, rows: &[(String, String, String)]| {
                                            for (name, _, _) in rows {
                                            if !filter.accepts(name) && !self.studio.trees.get(&(p.id,name.clone())).is_some_and(|b|filter.browser(b)) {
                                                continue;
                                            }
                                                if !self
                                                    .studio
                                                    .trees
                                                    .contains_key(&(p.id, name.clone()))
                                                    && skip_leaf(ui)
                                                {
                                                    continue;
                                                }
                                                ui.push_id((slot, p.id, name), |ui| {
                                                    if let Some(b) = self
                                                        .studio
                                                        .trees
                                                        .get_mut(&(p.id, name.clone()))
                                                    {
                                                        let mut draft = None;
                                                        if let Some(index) = database::tree(
                                                            ui,
                                                            p,
                                                            b,
                                                            depth,
                                                            (false,self.book.hide_schema),filter,
                                                            &mut draft,
                                                        ) {
                                                            super::studio::activate(
                                                                ui,
                                                                p,
                                                                name,
                                                                index
                                                                    .and_then(|i| {
                                                                        b.page.tables.get(i)
                                                                    })
                                                                    .cloned(),
                                                                false,
                                                            );
                                                        }
                                                        if let Some(queries::Command::New(
                                                            _,
                                                            table,
                                                            _,
                                                        )) = draft
                                                        {
                                                            super::studio::activate(
                                                                ui, p, name, table, true,
                                                            );
                                                        }
                                                    } else {
                                                        ui.horizontal(|ui| {
                                                            depth.child().indent(ui);
                                                            let pick = ui.id().with((p.id, name));
                                                            let loading =
                                                                self.studio.loading.contains_key(
                                                                    &(p.id, name.clone()),
                                                                );
                                                            let db = branch(
                                                                ui,
                                                                "sql",
                                                                name,
                                                                if loading { "…" } else { "" },
                                                                loading,
                                                                super::picked(ui, pick),
                                                            );
                                                            db.context_menu(|ui| {
                                                                super::studio::db_menu(
                                                                    ui, p, name, false,
                                                                )
                                                            });
                                                            if super::navigation_click(&db) {
                                                                if arrow_clicked(&db) {
                                                                    super::studio::expand(ui, p, name);
                                                                } else {
                                                                    super::pick(ui, &db, pick);
                                                                    open_db = Some((p.clone(), name.clone()));
                                                                }
                                                            }
                                                        });
                                                    }
                                                });
                                            }
                                        };
                                    siblings(ui, &names[..at.unwrap_or(names.len())]);
                                    if let Some(b) = self.databases.get_mut(&p.id)
                                        && (filter.browser(b) || filter.queries(&self.book,b.target())) {
                                        let selected = self.selected == Some(p.id)
                                            && !self.db_lists.get(&p.id).is_some_and(|d| d.visible)
                                            && self.queries.active.is_none()
                                            && !self.shell.audit
                                            && self.active_console.is_none();
                                        if let Some(choice) = ui
                                            .push_id(("database-tree", slot, p.id), |ui| {
                                                database::tree(
                                                    ui,
                                                    p,
                                                    b,
                                                    depth,
                                                    (selected,self.book.hide_schema),filter,
                                                    &mut query_action,
                                                )
                                            })
                                            .inner
                                        {
                                            open_table = Some((p.clone(), choice));
                                        }
                                    }
                                    if show_queries && let Some(browser) = self.databases.get(&p.id)
                                    {
                                        let query_parent = depth.child();
                                        let search_id = ui.id().with(("database-tree",slot,p.id)).with(("search-db",&browser.target().database));
                                        if filter.open(ui, search_id, !browser.tree.collapsed)
                                            && let Some(command) = ui
                                                .push_id(("saved-queries", slot, p.id), |ui| {
                                                    queries::tree(
                                                        ui,
                                                        browser.target(),
                                                        &self.book,
                                                        &self.queries,
                                                        query_parent,
                                                        filter.below(&browser.target().database),
                                                    )
                                                })
                                                .inner
                                        {
                                            query_action = Some(command);
                                        }
                                    }
                                    if let Some(at) = at {
                                        siblings(ui, &names[at + 1..]);
                                    }
                                    if show_keys && let Some(page) = &mut self.directory {
                                        let current = match &self.report {
                                            Some(Report::Key(k)) => Some(k.as_ref()),
                                            _ => None,
                                        };
                                        let enabled =
                                            self.probe.is_none() && self.expiry_dialog.is_none();
                                        ui.push_id(("redis-tree", slot, p.id), |ui| {
                                            let range = filter.redis_range(page);
                                            let (start,end) = (range.start,range.end);
                                            let matching_key = filter.active() && page.names.iter().any(|name| filter.accepts(name));
                                            let current_db = page.target.db_index();
                                            if !filter.active() && page.dbs.total > 32 {
                                                ui.horizontal(|ui| {
                                                    depth.child().indent(ui);
                                                    let page_index = (start/32) as usize;
                                                    let pages = page.dbs.total.div_ceil(32) as usize;
                                                    if super::database::turn(ui,true,start>0) {
                                                        page.db_start=start.saturating_sub(32);
                                                    }
                                                    if let Some(to)=super::pager::jump(ui,page_index,super::pager::Total::known(pages),false).page {
                                                        page.db_start=to as u32 * 32;
                                                    }
                                                    if super::database::turn(ui,false,end<page.dbs.total) {
                                                        page.db_start=end;
                                                    }
                                                });
                                            }
                                            for db in range.chain((matching_key && !(start..end).contains(&current_db)).then_some(current_db)) {
                                                if !filter.db(db) && !(matching_key && db == current_db) {continue;}

                                                let selected =
                                                    !page.overview && page.target.db_index() == db;
                                                let db_id=ui.id().with(("search-redis-db",db));
                                                let opened = (selected || (matching_key && db == current_db)) && filter.open(ui,db_id,page.expanded);
                                                ui.push_id(db, |ui| ui.horizontal(|ui| {
                                                    depth.child().indent(ui);
                                                    let hit = branch(
                                                        ui,
                                                        "redis-db",
                                                        &format!("DB {db}"),
                                                        &page.dbs.count(db),
                                                        opened,
                                                        selected,
                                                    );
                                                    if enabled && super::navigation_click(&hit) {
                                                        if filter.active() && db == current_db && (selected || matching_key) && arrow_clicked(&hit) {
                                                            filter.set(ui,db_id,!opened);
                                                        } else if selected && arrow_clicked(&hit) {
                                                            page.expanded = !opened;
                                                        } else if selected && current.is_none() {
                                                            page.expanded = true;
                                                        } else {
                                                            redis_request = Some((p.clone(), crate::keys::directory::Request::Db(db)))
                                                        }
                                                    }
                                                    let ready = enabled && !held && !self.committing &&
                                                        !current.is_some_and(|k| k.loading() || k.edit.is_some());
                                                    if let Some(req) = directory::db_menu(&hit, db, directory::DbSite::Catalog, ready) {
                                                        redis_request = Some((p.clone(), req));
                                                    }
                                                }));
                                                if opened
                                                    && let Some(name) = directory::tree(
                                                        ui,
                                                        page,
                                                        current
                                                            .filter(|k| k.target.db_index() == db)
                                                            .map(|k| k.key.as_str()),
                                                        depth.child(),
                                                        enabled, filter.below(&format!("DB {db}")),
                                                    )
                                                {
                                                    read_key = Some((page.target.clone(), name));
                                                }
                                            }

                                        });
                                    }
                                }
                            }
                            ui.set_opacity(opacity);
                        }
                    }
                })
        });
        if let Some((scope, op)) = organize {
            self.organize_in(ui.ctx(), scope, op);
        }
        self.queries.reveal = None;
        if let Some(command) = query_action {
            self.query_command(command);
        }
        if let Some((p, name)) = open_db {
            self.connection_action(ui.ctx(), p.id, tabs::Action::Focus);
            if self.selected == Some(p.id) {
                self.browse_database(ui.ctx(), &p, name);
            }
        }
        if let Some((p, choice)) = open_table {
            if let Some(page) = self.db_lists.get_mut(&p.id) {
                page.visible = false;
            }
            self.connection_action(ui.ctx(), p.id, tabs::Action::Focus);
            if let Some(index) = choice
                && let Some(b) = self.databases.get_mut(&p.id)
            {
                b.browse(
                    &p,
                    crate::catalog::Request::Open(index),
                    &self.runtime,
                    ui.ctx(),
                );
            }
        }
        if let Some((p, request)) = redis_request {
            self.leave_console();
            self.browse_keys(ui.ctx(), p, request);
        }
        if let Some((p, key)) = read_key {
            self.leave_console();
            if !matches!(&self.report,Some(Report::Key(k)) if k.key==key && k.target.db_index()==p.db_index())
            {
                self.browse_keys(ui.ctx(), p, crate::keys::directory::Request::Open(key));
            }
        }
        if let Some(id) = chosen {
            self.select(id);
        }
        if let Some((id, op)) = action {
            self.connection_action(ui.ctx(), id, op);
        }
        self.bottom_tools(ui);
    }
    pub(super) fn home(&mut self, ui: &mut Ui, right_pad: f32) {
        let z = self.zh;
        ui.horizontal(|ui| {
            ui.set_height(37.);
            ui.label(bold(
                match self.group {
                    Category::Ssh => localize("SSH 连接"),
                    Category::Database => localize("数据库连接"),
                    Category::Redis => localize("Redis 连接"),
                    Category::Messaging => "MQTT",
                    Category::Queue => localize("消息队列"),
                    Category::Docker => "Docker",
                    _ => tr(z, "全部连接", "All connections"),
                },
                24.,
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.create_menu(ui, false)
            });
        });
        ui.add_space(12.);
        let term = self.shell.home_filter.trim().to_lowercase();
        let sidebar = self.filter.trim().to_lowercase();
        let rows = self
            .shell
            .navigation
            .home(&self.book, self.group, &term, &sidebar);
        let mut next = None;
        search_box(
            ui,
            &mut self.shell.home_filter,
            localize(if self.group == Category::All {
                "搜索名称、目录、地址或类型"
            } else {
                "搜索名称、地址或类型"
            }),
            &format!("{} {}", rows.len(), tr(z, "项", "connections")),
            40.,
        );
        ui.add_space(9.);
        if rows.is_empty() {
            empty_notice(
                ui,
                if term.is_empty() && sidebar.is_empty() {
                    tr(
                        z,
                        "还没有连接。点击「新建连接」开始。",
                        "Choose New connection to get started.",
                    )
                } else {
                    tr(z, "没有匹配的连接", "No matching connections")
                },
            );
            return;
        }
        ui.spacing_mut().item_spacing.y = 0.;
        theme::edge_scroll(ui, right_pad, |ui, content_width| {
            egui::ScrollArea::vertical().show_rows(
                ui,
                connect::ROW_HEIGHT,
                rows.len(),
                |ui, range| {
                    ui.set_width(content_width);
                    for i in range {
                        let p = &self.book.profiles[rows[i]];
                        ui.push_id(p.id, |ui| {
                            let latency = self.shell.latency.get(&p.id).copied();
                            let folder = (self.group, self.book.placement(self.group, p));
                            connect::row(
                                ui,
                                p,
                                !self.book.hide_latency,
                                latency,
                                folder,
                                &mut next,
                            );
                        });
                    }
                },
            )
        });
        if let Some((id, op)) = next {
            self.connection_action(ui.ctx(), id, op);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sidebar_filters_loaded_names_preserves_ancestors_and_does_no_io()
    -> Result<(), Box<dyn std::error::Error>> {
        let ctx = super::super::ops_lab::scene();
        let mut app = Desktop::from_book(
            tokio::runtime::Runtime::new()?,
            &ctx,
            None,
            Default::default(),
            String::new(),
        );
        let mut p = Profile::new("postgres");
        p.id = 17;
        p.name = "Demo".into();
        p.database = "analytics".into();
        app.book.profiles.push(p.clone());
        app.db_lists.insert(
            17,
            crate::catalog::directory::Page {
                handoff: None,
                login: None,
                rows: vec![
                    ("analytics".into(), "".into(), "".into()),
                    ("Extra_DB".into(), "".into(), "".into()),
                ],
                visible: true,
                index: 0,
                more: false,
                filter: String::new(),
            },
        );
        let mut b = crate::catalog::Browser::from_page(
            crate::catalog::List {
                tables: vec![
                    crate::catalog::Table {
                        schema: "public".into(),
                        name: "Orders_today".into(),
                        base: true,
                        comment: String::new(),
                    },
                    crate::catalog::Table {
                        schema: "public".into(),
                        name: "quarterly_报表".into(),
                        base: false,
                        comment: String::new(),
                    },
                ],
                stats: vec![],
                index: 0,
                more: false,
            },
            None,
            &p,
            0,
        );
        b.tree.collapsed = true;
        b.tree.schemas = vec!["public".into(), "warehouse".into()];
        b.tree.schema = "public".into();
        b.tree.schema_closed = true;
        app.databases.insert(17, Box::new(b));
        theme::reduce_motion(&ctx, true);
        for (term, expected, absent) in [
            ("eXtra", "Extra_DB", "analytics"),
            ("ORDERS", "Orders_today", "quarterly_报表"),
            ("报表", "quarterly_报表", "Orders_today"),
            ("WARE", "warehouse", "Orders_today"),
            ("unknown", "", "Demo"),
        ] {
            app.filter = term.into();
            let mut draw = |ui: &mut Ui| {
                ui.set_width(310.);
                app.sidebar(ui);
            };
            super::super::ops_lab::frame(&ctx, vec![], &mut draw);
            let out = super::super::ops_lab::frame(&ctx, vec![], draw);
            let labels = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert!(
                expected.is_empty() || labels.contains(&expected),
                "{term}: {labels:?}"
            );
            assert!(!labels.contains(&absent), "{term}: {labels:?}");
            assert!(app.probe.is_none() && app.studio.loading.is_empty());
            assert!(app.databases[&17].tree.collapsed && app.databases[&17].tree.schema_closed);
        }
        Ok(())
    }
    #[test]
    fn connection_tree_starts_closed_and_search_does_not_change_it() {
        let mut shell = ShellState::default();
        let all = Category::All;
        let redis = Category::Redis;
        let main = shell.branches.visible("");
        assert_eq!(main.groups, [false; 7]);
        main.groups[slot(all)] = true;
        assert!(!main.folder_open(all, "Ops"));
        main.toggle_folder(all, "Ops");
        assert!(!main.folder_open(all, "Ops/A"));
        assert!(!main.folder_open(redis, "Ops"));

        let search = shell.branches.visible("server");
        assert!(search.groups[slot(all)]);
        assert!(search.folder_open(all, "Ops/A"));
        search.toggle_folder(all, "Ops");
        search.groups[slot(redis)] = true;
        shell.invalidate_navigation();
        let main = shell.branches.visible("");
        assert!(main.folder_open(all, "Ops"));
        assert!(!main.folder_open(all, "Ops/A"));
        assert!(!main.groups[slot(redis)]);
        main.reveal(redis, "Ops/A/B");
        for path in ["Ops", "Ops/A", "Ops/A/B"] {
            assert!(main.folder_open(redis, path));
        }
        assert!(!main.folder_open(redis, "Ops/Other"));
        assert_eq!(ShellState::default().branches.normal.groups, [false; 7]);
        let mut fresh = Branches::default();
        assert!(fresh.visible("server").groups[slot(all)]);
        assert_eq!(fresh.visible("").groups, [false; 7]);
    }

    fn test_groups(
        profiles: &[Profile],
        folders: &[String],
        expanded: [bool; 7],
        term: &str,
    ) -> [GroupRows; 7] {
        let mut book = crate::model::Book::default();
        book.profiles.extend_from_slice(profiles);
        book.folders.extend_from_slice(folders);
        grouped(&book, expanded, term)
    }
    #[test]
    fn category_and_all_share_one_searchable_connection_at_independent_locations() {
        let mut book = crate::model::Book::default();
        let mut p = Profile::new("redis");
        p.host = "localhost".into();
        assert_eq!(book.put(p), Some(1));
        let redis = slot(Category::Redis);
        let rows = grouped(&book, [true; 7], "");
        for n in [0, redis] {
            assert_eq!(rows[n].entries, [0]);
            assert_eq!(rows[n].sections, [(0, 0..1)]);
        }
        book.directories_mut(Category::Redis).push("East".into());
        book.placements.insert(1, "East".into());
        let filtered = grouped(&book, [true; 7], "east");
        assert_eq!(filtered[redis].entries, [0]);
        assert_eq!(filtered[0].entries, [0]);
        assert!(book.folders.is_empty());
        assert_eq!(
            Index::default().home(&book, Category::Redis, "east", ""),
            [0]
        );
        book.profiles[0].name = "renamed".into();
        let edited = grouped(&book, [true; 7], "renamed");
        assert_eq!(edited[0].entries, edited[redis].entries);
        assert_eq!(edited[0].count, 1);
        book.profiles.clear();
        book.placements.clear();
        assert!(
            grouped(&book, [true; 7], "")
                .iter()
                .all(|g| g.entries.is_empty() && g.count == 0)
        );
    }
    #[test]
    fn nested_search_keeps_ancestors_and_sibling_order() {
        let folders = vec!["A".into(), "B".into(), "A/X".into(), "A/X/Y".into()];
        let mut p = Profile::new("ssh");
        p.folder = "A/X/Y".into();
        p.name = "alpha".into();
        let all = test_groups(std::slice::from_ref(&p), &folders, [true; 7], "");
        assert_eq!(
            all[0].sections.iter().map(|s| s.0).collect::<Vec<_>>(),
            [0, 2, 3, 1]
        );
        let search = test_groups(&[p], &folders, [true; 7], "alpha");
        assert_eq!(search[0].sections, [(0, 0..0), (2, 0..0), (3, 0..1)]);
    }
    #[test]
    fn empty_folders_are_visible_without_a_synthetic_root_directory() {
        let folders = vec!["A".into(), "B".into()];
        let all = test_groups(&[], &folders, [true; 7], "");
        assert_eq!(all[0].sections, vec![(0, 0..0), (1, 0..0)]);
        assert!(
            test_groups(&[], &folders, [true; 7], "missing")[0]
                .sections
                .is_empty()
        );
        assert!(
            test_groups(&[], &folders, [false; 7], "")[0]
                .sections
                .is_empty()
        );
    }
    #[test]
    fn replacing_one_profile_clears_both_indexes() -> std::io::Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut app = Desktop::from_book(
            rt,
            &egui::Context::default(),
            None,
            Default::default(),
            String::new(),
        );
        let mut p = Profile::new("ssh");
        p.id = 1;
        p.name = "previous".into();
        app.book.profiles.push(p);
        for expected in [1, 0] {
            assert_eq!(
                app.profile(1).is_some_and(|p| p.name == "previous"),
                expected == 1
            );
            let nav = &mut app.shell.navigation;
            assert_eq!(
                nav.tree(&app.book, [true; 7], "previous")[0].count,
                expected
            );
            assert_eq!(
                nav.home(&app.book, Category::All, "previous", "").len(),
                expected
            );
            let mut next = app.book.clone();
            next.profiles[0].name = "renamed".into();
            app.replace_book(next);
        }
        Ok(())
    }
    #[test]
    fn hidden_runs_advance_exact_height_and_preserve_expanded_nodes() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let y = ui.cursor().top();
                let h = LEAF_HEIGHT.max(ui.spacing().interact_size.y) + ui.spacing().item_spacing.y;
                let mut clip = ui.clip_rect();
                clip.min.y = y + 7000. * h;
                clip.max.y = clip.top() + 6. * h;
                ui.set_clip_rect(clip);
                let mut rows = 0..10000;
                let mut painted = Vec::new();
                while let Some(i) = next_leaf(ui, &mut rows, &[25, 7002, 9000]) {
                    painted.push(i);
                    skip_leaves(ui, 1);
                    if i == 25 {
                        skip_leaves(ui, 3);
                    }
                }
                assert!(painted.len() <= 14);
                for i in [25, 6997, 7002, 9000] {
                    assert!(painted.contains(&i));
                }
                assert!((ui.cursor().top() - y - 10003. * h).abs() < 1.);
            });
        });
    }
    #[test]
    fn tree_keeps_all_matches_in_folder_order_without_building_closed_rows() {
        let folders = vec!["A".to_owned(), "B".to_owned()];
        let profiles: Vec<_> = (1..=10000)
            .map(|id| {
                let mut p = Profile::new(if id % 2 == 0 { "ssh" } else { "redis" });
                p.id = id;
                p.name = format!("item-{id}");
                p.folder = match id % 3 {
                    1 => "B",
                    2 => "A",
                    _ => "",
                }
                .into();
                p
            })
            .collect();
        let start = std::time::Instant::now();
        let groups = test_groups(
            &profiles,
            &folders,
            [true, true, false, false, false, false, false],
            "",
        );
        eprintln!("Tree group 10000 rows {} us", start.elapsed().as_micros());
        assert_eq!(groups[0].entries.len(), 10000);
        assert_eq!(profiles[groups[0].entries[0]].id, 2);
        assert_eq!(profiles[groups[0].entries[1]].id, 5);
        assert_eq!(profiles[groups[0].entries[9999]].id, 9999);
        assert_eq!(profiles[groups[1].entries[4999]].id, 10000);
        assert_eq!(groups[3].count, 5000);
        assert!(groups[3].entries.is_empty());
        let filtered = test_groups(&profiles, &folders, [true; 7], "item-10000");
        assert_eq!(profiles[filtered[0].entries[0]].id, 10000);
        assert_eq!(filtered[0].count, 1);
        assert_eq!(filtered[3].count, 0);
    }
}
