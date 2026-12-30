//! Local, copy-only command reference. No session handle is exposed to this UI.
use crate::ui::theme::Caption as _;
use crate::{
    locale::{localize, tr},
    ui::{search_box, theme},
};
use eframe::egui::{
    self, Align, Context, Key, Layout, Rect, RichText, ScrollArea, TextEdit, Ui, vec2,
};
use fdshell_catalog::commands::{Command, all, search};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;

const LIMIT: usize = 500;
const PAGE_SIZE: usize = 48;
const ROW_HEIGHT: f32 = 34.;

// Selection uses the absolute search index. Only the visible page is rendered.
fn page_at(selected: usize, total: usize) -> std::ops::Range<usize> {
    let start = selected.min(total.saturating_sub(1)) / PAGE_SIZE * PAGE_SIZE;
    start..(start + PAGE_SIZE).min(total)
}

#[derive(Default)]
struct SearchKeys {
    composing: bool,
}
impl SearchKeys {
    // Read before TextEdit consumes the key. The IME owns its commit frame.
    fn read(&mut self, events: &[egui::Event]) -> Option<Key> {
        let mut blocked = self.composing;
        let mut action = None;
        for event in events {
            match event {
                egui::Event::Ime(ime) => {
                    blocked = true;
                    self.composing = matches!(ime, egui::ImeEvent::Preedit(s) if !s.is_empty());
                }
                egui::Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    repeat,
                    ..
                } if !modifiers.alt
                    && !modifiers.command
                    && !modifiers.ctrl
                    && (matches!(key, Key::ArrowUp | Key::ArrowDown)
                        || (*key == Key::Enter && !repeat)) =>
                {
                    action = Some(*key);
                }
                _ => {}
            }
        }
        if blocked { None } else { action }
    }
}
const DRIVERS: [(&str, &str); 10] = [
    ("ssh", "SSH"),
    ("mysql", "MySQL"),
    ("postgres", "PostgreSQL"),
    ("dm", "达梦 DM8"),
    ("redis", "Redis"),
    ("mqtt", "MQTT"),
    ("kafka", "Kafka"),
    ("rocketmq", "RocketMQ"),
    ("rabbitmq", "RabbitMQ"),
    ("docker", "Docker"),
];

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Note {
    driver: String,
    title: String,
    body: String,
}

impl Note {
    pub(crate) fn valid(&self) -> bool {
        (self.driver == "personal" || DRIVERS.iter().any(|&(id, _)| id == self.driver))
            && !self.title.trim().is_empty()
            && self.title.len() <= 240
            && !self.title.chars().any(char::is_control)
            && !self.body.trim().is_empty()
            && self.body.len() <= 4096
            && self
                .body
                .chars()
                .all(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r'))
    }
}

#[derive(Default, Copy, Clone, PartialEq, Eq)]
enum Tab {
    #[default]
    All,
    Frequent,
    Builtin,
    Notes,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    Builtin(Command),
    Personal(usize),
}

impl Entry {
    fn summary(self, notes: &[Note]) -> (&str, &str) {
        match self {
            Self::Builtin(c) => (c.driver, c.name),
            Self::Personal(i) => (&notes[i].driver, &notes[i].title),
        }
    }
    fn code(self, notes: &[Note]) -> &str {
        match self {
            Self::Personal(i) => &notes[i].body,
            Self::Builtin(c) => match (c.driver, c.name) {
                ("mysql" | "postgres", "SELECT") => "SELECT order_id, total FROM orders LIMIT 20;",
                ("mysql" | "postgres", "WHERE") => "WHERE total > 100",
                ("mysql" | "postgres", "GROUP BY") => "GROUP BY region",
                ("mysql" | "postgres", "ORDER BY") => "ORDER BY created_at DESC",
                ("mysql" | "postgres", "COUNT") => "COUNT(*)",
                ("mysql" | "postgres", "LIMIT") => "LIMIT 20",
                ("mysql" | "postgres", "JOIN") => {
                    "JOIN customers ON customers.id = orders.customer_id"
                }
                ("mqtt" | "kafka" | "rocketmq" | "rabbitmq" | "dm", _) => c.example,
                ("redis", "HGET") => "HGET shop:region store_id",
                ("redis", "HGETALL") => "HGETALL shop:region",
                ("redis", "GET") => "GET build:version",
                ("redis", "TTL") => "TTL catalog:featured",
                ("redis", "TYPE") => "TYPE shop:region",
                _ => c.name,
            },
        }
    }
    fn priority(self) -> usize {
        let Self::Builtin(c) = self else { return 10 };
        let names: &[&str] = match c.driver {
            "dm" => &[
                "SELECT",
                "TOP",
                "USER_TABLES",
                "USER_TAB_COLUMNS",
                "CREATE TABLE",
                "IDENTITY",
            ],
            "mqtt" => &["SUBSCRIBE", "PUBLISH", "+", "#", "QoS 0"],
            "docker" => &[
                "docker ps",
                "docker container ls",
                "docker run",
                "docker create",
                "docker start",
            ],
            "redis" => &["GET", "HGET", "HGETALL", "TYPE", "TTL"],
            "ssh" => &[
                "ls", "lsblk", "lscpu", "cd", "pwd", "clear", "date", "whoami", "uptime",
            ],
            _ => &[
                "SELECT", "WHERE", "ORDER BY", "GROUP BY", "COUNT", "LIMIT", "JOIN",
            ],
        };
        names.iter().position(|s| *s == c.name).unwrap_or(11)
    }
}

struct Editor {
    focus: bool,
    index: Option<usize>,
    original: Option<Note>,
    note: Note,
    submitted: bool,
    confirm_delete: bool,
}

#[derive(Default)]
pub(crate) struct Library {
    pub open: bool,
    driver: &'static str,
    tab: Tab,
    filter: String,
    last_shift: Option<f64>,
    shift_held: Option<f64>,
    dirty: bool,
    focus: bool,
    results: Vec<Entry>,
    selected: usize,
    keys: SearchKeys,
    visible: std::ops::Range<usize>,
    previous_len: usize,
    reveal: bool,
    // Counts are scoped to this process. Never retain note content for ranking.
    usage: HashMap<(&'static str, &'static str), u32>,
    note_usage: Vec<u32>,
    editor: Option<Editor>,
}

impl Library {
    pub fn close(&mut self) {
        self.open = false;
        self.editor = None;
        self.keys = SearchKeys::default();
        self.focus = false;
    }
    fn new_note(&mut self) {
        self.tab = Tab::Notes;
        self.driver = "";
        self.filter.clear();
        self.dirty = true;
        self.editor = Some(Editor {
            focus: true,
            index: None,
            original: None,
            note: Note {
                driver: "personal".into(),
                title: String::new(),
                body: String::new(),
            },
            submitted: false,
            confirm_delete: false,
        });
    }
    pub fn show(&mut self, driver: &str) {
        self.editor = None;
        self.open = true;
        self.keys = SearchKeys::default();
        self.focus = true;
        self.dirty = true;
        self.filter.clear();
        self.tab = Tab::All;
        self.driver = DRIVERS
            .iter()
            .map(|item| item.0)
            .chain(["sql"])
            .find(|s| *s == driver)
            .unwrap_or_default();
    }
    pub fn shortcut(&mut self, ctx: &Context) -> bool {
        if self.editor.is_some() {
            self.keys = SearchKeys::default();
            return false;
        }
        let action = crate::ui::shortcuts::Action::Library;
        if !action.double_shift(ctx) {
            self.last_shift = None;
            self.shift_held = None;
            return action.take(ctx);
        }
        let (held, now, busy) = ctx.input(|i| {
            (
                i.modifiers.shift,
                i.time,
                !i.focused
                    || i.modifiers.command
                    || i.modifiers.ctrl
                    || i.modifiers.alt
                    || i.events.iter().any(|e| {
                        matches!(
                            e,
                            egui::Event::Key { pressed: true, .. }
                                | egui::Event::Text(_)
                                | egui::Event::PointerButton { pressed: true, .. }
                                | egui::Event::Ime(_)
                        )
                    }),
            )
        });
        self.shift_tap(held, now, busy)
    }
    fn shift_tap(&mut self, held: bool, now: f64, busy: bool) -> bool {
        if busy {
            self.last_shift = None;
            self.shift_held = held.then_some(f64::NEG_INFINITY);
            return false;
        }
        if held {
            self.shift_held.get_or_insert(now);
            return false;
        }
        let Some(start) = self.shift_held.take() else {
            return false;
        };
        if now - start >= 0.3 {
            self.last_shift = None;
            return false;
        }
        if self
            .last_shift
            .replace(now)
            .is_some_and(|last| now - last < 0.41)
        {
            self.last_shift = None;
            return true;
        }
        false
    }
    fn uses(&self, item: Entry) -> u32 {
        match item {
            Entry::Builtin(c) => self.usage.get(&(c.driver, c.name)),
            Entry::Personal(i) => self.note_usage.get(i),
        }
        .copied()
        .unwrap_or(0)
    }

    fn refresh(&mut self, notes: &[Note]) {
        let allowed = |id: &str| {
            self.driver.is_empty()
                || self.driver == id
                || (self.driver == "sql" && matches!(id, "mysql" | "postgres" | "dm"))
                || (self.driver == "queues" && matches!(id, "kafka" | "rocketmq" | "rabbitmq"))
        };
        let q = self.filter.trim();
        let mut hits = Vec::new();
        if self.tab != Tab::Notes {
            let driver = if matches!(self.driver, "sql" | "queues") {
                ""
            } else {
                self.driver
            };
            hits.extend(
                search(driver, q, all().len())
                    .into_iter()
                    .filter(|c| allowed(c.driver))
                    .map(Entry::Builtin),
            );
        }
        if self.tab != Tab::Builtin {
            for (i, note) in notes.iter().enumerate() {
                if allowed(&note.driver) && note_matches(note, q) {
                    hits.push(Entry::Personal(i));
                }
            }
        }
        if self.tab == Tab::Frequent {
            hits.retain(|item| self.uses(*item) > 0);
        }
        // Stable sorting preserves catalog relevance for equal ranks.
        let term = q.to_ascii_lowercase();
        hits.sort_by_cached_key(|&item| {
            let (_, name) = item.summary(notes);
            let rank = if term.is_empty() || name.eq_ignore_ascii_case(&term) {
                0
            } else if name.to_ascii_lowercase().starts_with(&term) {
                1
            } else if name.to_ascii_lowercase().contains(&term) {
                2
            } else {
                3
            };
            (
                rank,
                std::cmp::Reverse(self.uses(item)),
                if term.is_empty() { item.priority() } else { 0 },
            )
        });
        self.results = hits;
        self.selected = 0;
        self.dirty = false;
    }

    fn move_selection(&mut self, key: Key) {
        let len = self.results.len();
        if len == 0 {
            return;
        }
        let page = page_at(self.selected, len);
        self.selected = match key {
            Key::ArrowDown if self.selected + 1 == len => page.start,
            Key::ArrowDown => self.selected + 1,
            Key::ArrowUp if self.selected == 0 => page.end - 1,
            Key::ArrowUp => self.selected - 1,
            _ => return,
        };
        self.reveal = true;
    }

    fn pager(&mut self, ui: &mut Ui) {
        let count = self.results.len();
        if count <= PAGE_SIZE {
            return;
        }
        let page = page_at(self.selected, count);
        let next = ui
            .add_enabled_ui(page.end < count, |ui| {
                crate::ui::page_arrow(ui, false, localize("下一页"))
            })
            .inner;
        if let Some(to) = crate::ui::pager::jump(
            ui,
            page.start / PAGE_SIZE,
            crate::ui::pager::Total::known(count.div_ceil(PAGE_SIZE)),
            false,
        )
        .page
        {
            self.selected = to * PAGE_SIZE;
            self.focus = true;
            self.reveal = true;
            ui.ctx().request_repaint();
        }
        let prev = ui
            .add_enabled_ui(page.start > 0, |ui| {
                crate::ui::page_arrow(ui, true, localize("上一页"))
            })
            .inner;
        if next || prev {
            self.selected = if next {
                page.end
            } else {
                page.start.saturating_sub(PAGE_SIZE)
            };
            self.focus = true;
            self.reveal = true;
            ui.ctx().request_repaint();
        }
    }

    pub fn draw(&mut self, ctx: &Context, zh: bool, notes: &[Note]) -> Option<Vec<Note>> {
        if !self.open {
            return None;
        }
        self.reconcile(notes);
        self.previous_len = notes.len();
        if let Some(editor) = &mut self.editor {
            let mut cancel = false;
            let mut close = false;
            let response = crate::ui::modal(ctx, "reference-note").show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 72.).clamp(260., 604.));
                ui.set_max_height((ctx.content_rect().height() - 76.).clamp(212., 430.));
                ui.spacing_mut().item_spacing = vec2(10., 8.);
                ui.horizontal(|ui| {
                    crate::ui::theme::dialog_label(
                        ui,
                        crate::ui::bold(
                            &format!(
                                "{} · {}",
                                localize("我的笔记"),
                                localize(if editor.index.is_some() {
                                    "编辑"
                                } else {
                                    "新增"
                                })
                            ),
                            17.,
                        ),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close =
                            crate::ui::icon_button(ui, "dismiss", localize("关闭"), vec2(30., 30.))
                                .clicked();
                    });
                });
                editor.draw(ui, zh, notes, &mut cancel)
            });
            if close || cancel || crate::ui::theme::cancel_edit(&response) {
                self.editor = None;
                self.focus = true;
            }
            return response.inner;
        }
        let enter_pressed = ctx.input(|i| i.key_pressed(Key::Enter));
        let key = ctx.input(|i| {
            if !i.focused || self.editor.is_some() {
                self.keys = SearchKeys::default();
                return None;
            }
            self.keys.read(&i.events)
        });
        let response = crate::ui::theme::panel_dialog(ctx, "reference").show(ctx, |ui| {
            let size = (ctx.content_rect().size() - vec2(32., 32.))
                .min(vec2(888., 560.))
                .max(vec2(320., 280.));
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let compact = size.x < 720.;
            let header = if compact { 148. } else { 108. };
            let content = Rect::from_min_max(rect.min + vec2(0., header), rect.max - vec2(0., 42.));
            let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
            for y in [content.top(), content.bottom()] {
                ui.painter().hline(rect.x_range(), y, stroke);
            }
            let mut copy = false;
            pane(
                ui,
                Rect::from_min_max(
                    rect.min + vec2(14., 16.),
                    content.right_top() - vec2(14., 7.),
                ),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 5.;
                    let title = tr(zh, "速查库", "Reference");
                    ui.horizontal(|ui| {
                        ui.set_height(30.);
                        crate::ui::theme::dialog_label(ui, crate::ui::bold(title, 16.));
                        if !compact {
                            self.tabs(ui, zh);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if crate::ui::icon_button(
                                ui,
                                "dismiss",
                                tr(zh, "关闭", "Close"),
                                vec2(30., 30.),
                            )
                            .clicked()
                            {
                                self.close();
                            }
                            if ui
                                .add_enabled_ui(notes.len() < LIMIT, crate::ui::add_note)
                                .inner
                                .on_disabled_hover_text(tr(
                                    zh,
                                    "最多 500 条笔记",
                                    "Up to 500 notes",
                                ))
                                .clicked()
                            {
                                self.new_note();
                            }
                        });
                    });
                    if compact {
                        ui.horizontal(|ui| self.tabs(ui, zh));
                    }
                    // Place the field from the lower edge of the toolbar so
                    // taller segmented controls cannot clip the focus ring.
                    let remaining = (ui.available_height() - 39.).max(0.);
                    ui.add_space(remaining);
                    ui.add_enabled_ui(self.editor.is_none(), |ui| {
                        let field = search_box(
                            ui,
                            &mut self.filter,
                            localize("搜索命令、说明或笔记"),
                            "",
                            36.,
                        );
                        if (std::mem::take(&mut self.focus)
                            || (field.lost_focus() && enter_pressed))
                            && !field.has_focus()
                        {
                            field.request_focus();
                        }
                        self.dirty |= field.changed();
                        if !field.has_focus() && !field.lost_focus() {
                            self.keys = SearchKeys::default();
                        } else if let Some(key) = key {
                            // Asking for focus again resets TextEdit's arrow-key lock.
                            ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
                            if !field.has_focus() {
                                field.request_focus();
                            }
                            if !self.dirty {
                                self.move_selection(key);
                                copy = key == Key::Enter;
                            }
                        }
                    });
                },
            );
            if self.editor.is_none() {
                self.browse(ui, content, notes, zh, copy);
            }
            pane(
                ui,
                Rect::from_min_max(
                    content.left_bottom() + vec2(16., 0.),
                    rect.max - vec2(16., 0.),
                ),
                |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.caption(localize("按 ↑ ↓ 选择 · Enter 复制"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            self.pager(ui);
                        });
                    });
                },
            );
        });
        if response.should_close() {
            self.close();
        }
        None
    }
    fn tabs(&mut self, ui: &mut Ui, zh: bool) {
        ui.add_enabled_ui(self.editor.is_none(), |ui| {
            let tabs = [Tab::All, Tab::Frequent, Tab::Builtin, Tab::Notes];
            let mut active = self.tab as usize;
            let labels = [
                tr(zh, "全部", "All"),
                localize("常用"),
                localize("内置命令"),
                localize("我的笔记"),
            ];
            let width = (ui.available_width() - 168.).clamp(116., 352.);
            ui.allocate_ui(vec2(width, 33.), |ui| {
                theme::segments(ui, &mut active, &labels)
            });
            if self.tab != tabs[active] {
                self.tab = tabs[active];
                if self.tab == Tab::Notes {
                    self.driver = "";
                }
                self.dirty = true;
                self.focus = true;
            }
        });
    }

    fn reconcile(&mut self, notes: &[Note]) {
        if self.note_usage.len() != notes.len() {
            self.note_usage.resize(notes.len(), 0);
            self.dirty = true;
        }
        let Some(e) = &mut self.editor else { return };
        // An asynchronous write can finish after the editor was closed and
        // reopened. Never apply a stale index to an unrelated personal note.
        if let Some(i) = e.index
            && notes.get(i) != e.original.as_ref()
            && !(e.submitted && (e.confirm_delete || notes.get(i) == Some(&e.note)))
        {
            e.index = None;
            e.original = None;
            e.submitted = false;
            e.confirm_delete = false;
        }
        if !e.submitted {
            return;
        }
        let idx = e.index.unwrap_or(notes.len().saturating_sub(1));
        if e.confirm_delete {
            if notes.len() >= self.previous_len {
                return;
            }
            self.note_usage.clear();
            self.note_usage.resize(notes.len(), 0);
        } else if notes.get(idx) != Some(&e.note) {
            return;
        }
        self.editor = None;
        self.tab = Tab::Notes;
        self.driver = "";
        self.filter.clear();
        self.focus = true;
        self.refresh(notes);
        self.selected = self
            .results
            .iter()
            .position(|entry| *entry == Entry::Personal(idx))
            .unwrap_or(0);
        self.visible = 0..0;
        self.reveal = true;
    }

    fn browse(&mut self, ui: &mut Ui, rect: Rect, notes: &[Note], zh: bool, mut copy: bool) {
        let rail = Rect::from_min_size(rect.min, vec2(152., rect.height()));
        let list = Rect::from_min_size(rail.right_top(), vec2(rect.width() * 0.35, rect.height()));
        let detail = Rect::from_min_max(list.right_top(), rect.max);
        ui.painter()
            .rect_filled(rail.shrink2(vec2(0., 1.)), 0., theme::glass::inset(ui));
        for x in [rail.right(), list.right()] {
            ui.painter().vline(
                x,
                rect.y_range(),
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
        }
        pane(ui, rail.shrink(1.), |ui| {
            theme::panel_scroll(ui, "modules", 8, |ui| {
                ui.spacing_mut().item_spacing.y = 1.;
                let slide = theme::Slide::new(ui, ui.id().with("reference-drivers"));
                let modules = [
                    ("", localize("全部模块")),
                    ("ssh", "SSH"),
                    ("sql", localize("数据库")),
                    ("mysql", "MySQL"),
                    ("postgres", "PostgreSQL"),
                    ("dm", "达梦 DM8"),
                    ("redis", "Redis"),
                    ("mqtt", "MQTT"),
                    ("queues", localize("消息队列")),
                    ("kafka", "Kafka"),
                    ("rocketmq", "RocketMQ"),
                    ("rabbitmq", "RabbitMQ"),
                    ("docker", "Docker"),
                ];
                let rows = modules.map(|(id, label)| {
                    let icon = if id.is_empty() { "book" } else { id };
                    let nested = matches!(
                        id,
                        "mysql" | "postgres" | "dm" | "kafka" | "rocketmq" | "rabbitmq"
                    );
                    ui.horizontal(|ui| {
                        if nested {
                            let c = ui.cursor().min;
                            ui.painter().vline(
                                c.x + 9.,
                                c.y - 1. ..=c.y + 33.,
                                ui.visuals().widgets.noninteractive.bg_stroke,
                            );
                            ui.add_space(14.);
                        }
                        crate::ui::styled_row(
                            ui,
                            icon,
                            label,
                            id == self.driver,
                            32.,
                            crate::ui::RowStyle::Section,
                            "",
                        )
                    })
                    .inner
                });
                let selected = modules.iter().position(|(id, _)| *id == self.driver);
                if let Some(i) = slide.sections(ui, &rows, selected) {
                    self.driver = modules[i].0;
                    self.dirty = true;
                    self.focus = true;
                }
            });
        });
        let reset = self.dirty;
        if reset {
            self.refresh(notes);
        }
        if self.results.is_empty() {
            pane(ui, Rect::from_min_max(list.min, rect.max), |ui| {
                ui.centered_and_justified(|ui| {
                    ui.caption(localize(if self.tab == Tab::Notes && notes.is_empty() {
                        "暂无笔记"
                    } else if self.tab == Tab::Frequent && self.filter.is_empty() {
                        "复制后，常用条目会显示在这里。"
                    } else {
                        "无匹配项"
                    }));
                });
            });
            return;
        }
        let page = page_at(self.selected, self.results.len());
        pane(ui, list.shrink(1.), |ui| {
            // Keep the virtual row stride independent of the floating thumb.
            let mut body = ui.new_child(egui::UiBuilder::new().max_rect(list.shrink(8.)));
            theme::edge_scroll(&mut body, 8., |ui, width| {
                ui.spacing_mut().item_spacing.y = 0.;
                let mut scroll = ScrollArea::vertical()
                    .id_salt("matches")
                    .scroll_bar_rect(list.shrink(1.))
                    .auto_shrink([false, false]);
                if reset || (self.reveal && !self.visible.contains(&self.selected)) {
                    let top = ((self.selected - page.start) as f32 * ROW_HEIGHT
                        - ui.available_height() * 0.5)
                        .max(0.);
                    scroll = scroll.vertical_scroll_offset(top);
                }
                self.reveal = false;
                let output = scroll.show_rows(ui, ROW_HEIGHT, page.len(), |ui, range| {
                    ui.set_width(width);
                    for offset in range {
                        let i = page.start + offset;
                        let entry = self.results[i];
                        let (id, name) = entry.summary(notes);
                        let icon = if matches!(entry, Entry::Personal(_)) {
                            "book"
                        } else {
                            id
                        };
                        let scope =
                            if self.driver.is_empty() || matches!(self.driver, "sql" | "queues") {
                                driver_name(id)
                            } else {
                                ""
                            };
                        let suffix = match (self.uses(entry), scope) {
                            (0, _) => Cow::Borrowed(scope),
                            (_, "") => Cow::Borrowed("★"),
                            _ => Cow::Owned(format!("★ {scope}")),
                        };
                        if crate::ui::styled_row(
                            ui,
                            icon,
                            name,
                            self.selected == i,
                            ROW_HEIGHT,
                            if matches!(entry, Entry::Builtin(_)) {
                                crate::ui::RowStyle::Code
                            } else {
                                crate::ui::RowStyle::Label
                            },
                            &suffix,
                        )
                        .on_hover_ui(|ui| {
                            ui.label(format!("{} · {}", name, driver_name(id)));
                            if let Entry::Builtin(c) = entry {
                                ui.caption(c.description);
                            }
                        })
                        .clicked()
                        {
                            self.selected = i;
                            self.focus = true;
                        }
                    }
                });
                let first = (output.state.offset.y / ROW_HEIGHT).ceil() as usize;
                let end = ((output.state.offset.y + output.inner_rect.height()) / ROW_HEIGHT)
                    .floor() as usize;
                self.visible = (page.start + first)..(page.start + end.min(page.len()));
                output
            });
        });
        let entry = self.results[self.selected];
        let (driver, name) = entry.summary(notes);
        let code = entry.code(notes);
        let mut copied_text = code;
        pane(ui, detail.shrink(1.), |ui| {
            let id = ("detail", self.selected);
            if reset {
                egui::scroll_area::State::default()
                    .store(ui.ctx(), ui.make_persistent_id(egui::Id::new(id)));
            }
            theme::panel_scroll(ui, id, 18, |ui| {
                ui.label(crate::ui::bold(name, 15.));
                if let Entry::Builtin(c) = entry {
                    let hint = if zh {
                        c.description
                    } else {
                        localize(c.category)
                    };
                    ui.add_space(8.);
                    ui.add(egui::Label::new(egui::RichText::new(hint).size(13.).weak()).wrap())
                        .on_hover_text(format!("{} {}", driver_name(driver), c.version));
                } else {
                    ui.caption(driver_name(driver));
                }
                if let Entry::Builtin(c) = entry
                    && !c.source.is_empty()
                {
                    ui.add_space(8.);
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(localize("示例"));
                        let source = if c.source.starts_with(|c: char| c.is_ascii_digit()) {
                            format!(
                                "OASIS MQTT {} · §{}",
                                if c.version == "Broker" {
                                    "5.0"
                                } else {
                                    c.version
                                },
                                c.source
                            )
                        } else {
                            c.source.into()
                        };
                        ui.caption(source);
                    });
                }
                ui.add_space(8.);
                copy |= code_block(
                    ui,
                    code,
                    matches!(entry, Entry::Builtin(_)),
                    matches!(driver, "ssh" | "docker"),
                );
                if let Entry::Builtin(c) = entry {
                    if !c.syntax.is_empty() && c.syntax != code {
                        ui.add_space(20.);
                        ui.label(crate::ui::bold(
                            localize(if driver == "mqtt" && c.version != "CLI" {
                                "字段与格式"
                            } else {
                                "用法"
                            }),
                            13.,
                        ));
                        ui.add_space(8.);
                        if ui
                            .push_id("syntax", |ui| code_block(ui, c.syntax, true, false))
                            .inner
                        {
                            copied_text = c.syntax;
                            copy = true;
                        }
                    }
                    if !c.options.is_empty() {
                        ui.add_space(20.);
                        ui.label(crate::ui::bold(
                            localize(if driver == "mqtt" {
                                "说明"
                            } else {
                                "常用参数"
                            }),
                            13.,
                        ));
                        ui.add_space(7.);
                        option_rows(ui, c.options);
                    }
                }
                if let Entry::Personal(index) = entry {
                    ui.add_space(8.);
                    if crate::ui::secondary(ui, tr(zh, "编辑", "Edit")) {
                        self.editor = Some(Editor {
                            focus: true,
                            index: Some(index),
                            original: Some(notes[index].clone()),
                            note: notes[index].clone(),
                            submitted: false,
                            confirm_delete: false,
                        });
                    }
                }
            });
        });
        if copy {
            ui.ctx().copy_text(copied_text.to_owned());
            let count = match entry {
                Entry::Builtin(c) => self.usage.entry((c.driver, c.name)).or_default(),
                Entry::Personal(i) => &mut self.note_usage[i],
            };
            *count = count.saturating_add(1);
        }
    }
}

fn driver_name(driver: &str) -> &str {
    if driver == "personal" {
        return localize("我的笔记");
    }
    DRIVERS
        .iter()
        .find(|pair| pair.0 == driver)
        .map_or(driver, |pair| pair.1)
}
fn note_matches(note: &Note, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let title = note.title.to_ascii_lowercase();
    let term = q.to_ascii_lowercase();
    let mut letters = title.chars();
    term.chars().all(|c| letters.any(|l| l == c)) || note.body.to_ascii_lowercase().contains(&term)
}
fn pane(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui)) {
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.shrink_clip_rect(rect);
            add(ui);
        },
    );
}

fn option_parts(note: &str) -> Option<(&str, &str)> {
    let end = note.find(|c: char| !c.is_ascii())?;
    let flag = note[..end].strip_suffix(' ')?;
    (!flag.is_empty()).then_some((flag, &note[end..]))
}
fn option_rows(ui: &mut Ui, options: &str) {
    let color = crate::ui::theme::colors(ui).blue;
    let width = ui.available_width();
    let first = (width * 0.31 - 4.).max(56.);
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(14., 0.);
        for part in options.split(" · ") {
            ui.add_space(8.);
            if let Some((flag, desc)) = option_parts(part) {
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        vec2(first, 20.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(first);
                            ui.set_min_height(26.);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(flag).monospace().size(13.).color(color),
                                )
                                .wrap(),
                            );
                        },
                    );
                    ui.add(egui::Label::new(RichText::new(desc).size(13.)).wrap());
                });
            } else {
                ui.add(egui::Label::new(RichText::new(part).size(13.).weak()).wrap());
            }
            ui.add_space(8.);
            let pos = ui.cursor().min;
            ui.painter().hline(pos.x..=pos.x + width, pos.y, line);
        }
    });
}

fn code_block(ui: &mut Ui, code: &str, builtin: bool, shell: bool) -> bool {
    let mut clicked = false;
    let width = ui.available_width();
    egui::Frame::new()
        .inner_margin(10.)
        .fill(theme::glass::inset(ui))
        .show(ui, |ui| {
            ui.set_min_width(width - 20.);
            let start = ui.cursor().min;
            let target = Rect::from_min_size(start + vec2(width - 44., -2.), vec2(24., 24.));
            let button = crate::ui::copy_button(ui, target);
            clicked = button.clicked();
            ui.scope(|ui| {
                ui.set_max_width((width - 54.).max(1.));
                ui.set_min_height(24.);
                if builtin && shell {
                    let accent = crate::ui::theme::colors(ui).gold;
                    ui.add(
                        egui::Label::new(RichText::new(code).monospace().size(13.).color(accent))
                            .wrap(),
                    );
                } else if builtin {
                    ui.add(egui::Label::new(example(ui, code)).wrap());
                } else {
                    ui.add(egui::Label::new(RichText::new(code).monospace()).wrap());
                }
            });
        });
    clicked
}

// Only style the small built-in examples. Personal notes are always literal.
fn example(ui: &Ui, code: &str) -> egui::text::LayoutJob {
    let p = crate::ui::theme::colors(ui);
    let (keyword, number) = (p.blue, p.rose);
    let mut job = egui::text::LayoutJob::default();
    for (index, word) in code.split_inclusive(char::is_whitespace).enumerate() {
        let token = word.trim_end();
        let color = if token.starts_with(|c: char| c.is_ascii_digit()) {
            number
        } else if index == 0 || token.chars().all(|c| c.is_ascii_uppercase()) {
            keyword
        } else {
            ui.visuals().text_color()
        };
        job.append(
            word,
            0.,
            egui::TextFormat::simple(egui::FontId::monospace(13.), color),
        );
    }
    job
}

impl Editor {
    fn draw(
        &mut self,
        ui: &mut Ui,
        zh: bool,
        notes: &[Note],
        cancel: &mut bool,
    ) -> Option<Vec<Note>> {
        let mut updated = None;
        ui.horizontal(|ui| {
            let w = ui.available_width();
            let module = (w * 0.27).clamp(108., 148.);
            let r = ui.add(crate::ui::theme::entry(
                crate::ui::theme::line_edit(&mut self.note.title)
                    .hint_text(crate::ui::placeholder(ui, localize("标题")))
                    .margin(egui::Margin::symmetric(10, 7))
                    .char_limit(80)
                    .desired_width((w - module - 32.).max(82.)),
            ));
            if std::mem::take(&mut self.focus) {
                r.request_focus();
            }
            ui.spacing_mut().interact_size.y = 32.;
            crate::ui::theme::combo("note-module")
                .selected_text(driver_name(&self.note.driver))
                .width(module)
                .show_ui(ui, |ui| {
                    for (id, name) in
                        std::iter::once(("personal", localize("我的笔记"))).chain(DRIVERS)
                    {
                        if crate::ui::theme::option(ui, self.note.driver == id, name).clicked() {
                            self.note.driver = id.into();
                        }
                    }
                });
        });
        let height = (ui.available_height() - 58.).max(50.);
        ScrollArea::vertical()
            .id_salt("note-body")
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(crate::ui::theme::entry(
                    TextEdit::multiline(&mut self.note.body)
                        .margin(egui::Margin::same(10))
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .desired_rows(1)
                        .min_size(vec2(0., height - 10.))
                        .char_limit(4096)
                        .hint_text(crate::ui::placeholder(ui, localize("内容"))),
                ));
            });
        ui.separator();
        ui.horizontal(|ui| {
            if let Some(index) = self.index {
                if self.confirm_delete {
                    if crate::ui::danger(ui, tr(zh, "确认删除", "Confirm delete")) {
                        let mut next = notes.to_vec();
                        next.remove(index);
                        updated = Some(next);
                    }
                } else if crate::ui::secondary(ui, localize("删除")) {
                    self.confirm_delete = true;
                }
            }
            let used = self.note.body.len();
            if used > 4096 {
                ui.colored_label(ui.visuals().error_fg_color, format!("{used} / 4096 B"));
            } else if ui.available_width() > 325. {
                ui.caption(format!("{used} / 4096 B"));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let valid = self.note.valid()
                    && !self.confirm_delete
                    && match self.index {
                        Some(i) => notes.get(i) != Some(&self.note),
                        None => notes.len() < LIMIT,
                    };
                if ui
                    .add_enabled_ui(valid, |ui| crate::ui::primary(ui, localize("保存")))
                    .inner
                {
                    let mut next = notes.to_vec();
                    if let Some(i) = self.index {
                        next[i] = self.note.clone();
                    } else {
                        next.push(self.note.clone());
                    }
                    updated = Some(next);
                }
                if crate::ui::secondary(ui, tr(zh, "取消", "Cancel")) {
                    if self.confirm_delete {
                        self.confirm_delete = false;
                    } else {
                        *cancel = true;
                    }
                }
            });
        });
        if updated.is_some() {
            self.submitted = true;
        }
        updated
    }
}

#[cfg(test)]
mod layout;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dm_uses_its_own_examples_in_the_sql_and_driver_views() -> Result<(), &'static str> {
        let mut lib = Library::default();
        for scope in ["sql", "dm"] {
            lib.show(scope);
            lib.filter = "TOP".into();
            lib.refresh(&[]);
            let entry = lib
                .results
                .iter()
                .find(|entry| entry.summary(&[]) == ("dm", "TOP"))
                .ok_or("DM TOP missing")?;
            assert!(entry.code(&[]).starts_with("SELECT TOP 20"));
        }
        Ok(())
    }
    #[test]
    fn personal_notes_do_not_leak_into_module_results() {
        let mut lib = Library::default();
        let notes = ["personal", "mqtt"].map(|driver| Note {
            driver: driver.into(),
            title: "test".into(),
            body: "hello".into(),
        });
        for driver in [
            "ssh", "sql", "mysql", "postgres", "dm", "redis", "mqtt", "docker", "",
        ] {
            lib.show(driver);
            lib.refresh(&notes);
            assert_eq!(
                lib.results.contains(&Entry::Personal(0)),
                driver.is_empty(),
                "{driver}"
            );
            assert_eq!(
                lib.results.contains(&Entry::Personal(1)),
                matches!(driver, "" | "mqtt"),
                "{driver}"
            );
        }
    }
    #[test]
    fn new_note_is_personal_and_reopening_always_browses() {
        let mut lib = Library::default();
        lib.show("mysql");
        lib.new_note();
        assert!(
            lib.tab == Tab::Notes
                && lib
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.note.driver == "personal")
        );
        lib.close();
        assert!(lib.editor.is_none());
        lib.show("ssh");
        assert!(lib.editor.is_none() && lib.tab == Tab::All);
        lib.new_note();
        lib.show("redis");
        assert!(lib.editor.is_none());
    }
    #[test]
    fn paging_reconciles_keyboard_selection_and_search() {
        assert_eq!(page_at(0, 0), 0..0);
        assert_eq!(page_at(48, 48), 0..48);
        let mut lib = Library::default();
        lib.show("docker");
        lib.refresh(&[]);
        assert_eq!(lib.results.len(), 50);
        lib.move_selection(Key::ArrowUp);
        assert_eq!(lib.selected, 47);
        lib.move_selection(Key::ArrowDown);
        assert_eq!(page_at(lib.selected, 50), 48..50);
        lib.move_selection(Key::ArrowUp);
        assert_eq!(lib.selected, 47);
        lib.selected = 49;
        lib.move_selection(Key::ArrowDown);
        assert_eq!(lib.selected, 48);
        lib.filter = "容器 已停止".into();
        lib.refresh(&[]);
        assert_eq!(lib.selected, 0);
        assert_eq!(lib.results[0].summary(&[]).1, "docker ps");
        lib.tab = Tab::Frequent;
        lib.refresh(&[]);
        assert!(lib.results.is_empty());
        lib.move_selection(Key::ArrowUp);
        lib.usage.insert(("docker", "docker ps"), 1);
        lib.refresh(&[]);
        assert_eq!(lib.results.len(), 1);
    }
    #[test]
    fn native_search_keeps_focus_through_page_changes_and_copies_only_once() {
        let ctx = Context::default();
        let mut fonts = egui::FontDefinitions::default();
        fonts.families.insert(
            egui::FontFamily::Name("display".into()),
            fonts.families[&egui::FontFamily::Proportional].clone(),
        );
        ctx.set_fonts(fonts);
        let mut lib = Library::default();
        lib.show("docker");
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let frame = |lib: &mut Library, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1240., 780.))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                lib.draw(ctx, true, &[]);
            })
            .platform_output
            .commands
            .into_iter()
            .filter_map(|c| match c {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
        };
        frame(&mut lib, vec![]);
        frame(&mut lib, vec![]);
        frame(&mut lib, vec![key(Key::ArrowUp)]);
        assert_eq!(lib.selected, 47);
        frame(&mut lib, vec![key(Key::ArrowDown)]);
        assert_eq!(lib.selected, 48);
        assert!(lib.visible.contains(&lib.selected));
        frame(&mut lib, vec![egui::Event::Text("容器 已停止".into())]);
        assert_eq!(lib.selected, 0);
        assert_eq!(lib.filter, "容器 已停止");
        assert_eq!(frame(&mut lib, vec![key(Key::Enter)]), ["docker ps"]);
        assert!(frame(&mut lib, vec![]).is_empty());
        assert_eq!(lib.uses(lib.results[0]), 1);
        let mut held = key(Key::Enter);
        if let egui::Event::Key { repeat, .. } = &mut held {
            *repeat = true;
        }
        assert!(frame(&mut lib, vec![held]).is_empty());
        frame(&mut lib, vec![egui::Event::Text("x".into())]);
        assert_eq!(lib.filter, "容器 已停止x");
    }

    #[test]
    fn composition_commit_and_repeated_enter_do_not_copy() {
        use egui::{Event, ImeEvent};
        let mut keys = SearchKeys::default();
        let enter = |repeat| Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(
            keys.read(&[Event::Ime(ImeEvent::Preedit("rong".into()))]),
            None
        );
        assert_eq!(keys.read(&[enter(false)]), None);
        assert_eq!(
            keys.read(&[enter(false), Event::Ime(ImeEvent::Commit("容".into()))]),
            None
        );
        assert_eq!(keys.read(&[enter(true)]), None);
        assert_eq!(keys.read(&[enter(false)]), Some(Key::Enter));
    }
    #[test]
    fn double_shift_toggles_twice_and_ignores_chords() {
        let mut lib = Library::default();
        for start in [0., 1.] {
            assert!(!lib.shift_tap(true, start, false));
            assert!(!lib.shift_tap(false, start + 0.05, false));
            assert!(!lib.shift_tap(true, start + 0.1, false));
            assert!(lib.shift_tap(false, start + 0.15, false));
        }
        assert!(!lib.shift_tap(true, 2., true));
        assert!(!lib.shift_tap(false, 2.05, false));
        assert!(!lib.shift_tap(true, 2.1, false));
        assert!(!lib.shift_tap(false, 2.15, false));
    }
    #[test]
    fn options_keep_multi_word_flags_and_unlabelled_notes() {
        assert_eq!(
            option_parts("IF EXISTS 忽略不存在的表"),
            Some(("IF EXISTS", "忽略不存在的表"))
        );
        assert_eq!(
            option_parts("-a 包括隐藏文件"),
            Some(("-a", "包括隐藏文件"))
        );
        assert_eq!(option_parts("不终止进程"), None);
    }
    #[test]
    fn notes_are_bounded_and_searchable() {
        let mut note = Note {
            driver: "redis".into(),
            title: "Read key".into(),
            body: "GET example".into(),
        };
        assert!(note.valid() && note_matches(&note, "rky") && note_matches(&note, "get"));
        note.body = "测".repeat(1400);
        assert!(!note.valid());
        note.body = "GET example".into();
        note.driver = "unknown".into();
        assert!(!note.valid());
    }
}
