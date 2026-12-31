//! Source labels are derived from open views. No lookups on the server.
use super::{CHOICE_HEIGHT, Desktop, Tab, Ui, VISIBLE_CHOICES, choice_row, egui, l};
use crate::ui::{picker_keys, search_input, theme};

impl Desktop {
    pub(super) fn tab_source(&self, tab: Tab) -> String {
        let Some(p) = self.tab_profile(tab) else {
            return String::new();
        };
        let title = self.label_for(tab).1;
        let mut result = String::new();
        let mut append = |value: &str| {
            if !value.is_empty() {
                if !result.is_empty() {
                    result.push_str(" · ");
                }
                result.push_str(value);
            }
        };
        if let Some(env) = p.environment {
            append(env.label());
        }
        if !matches!(tab, Tab::Connection(_)) || p.name != title {
            append(&p.name);
        }
        match tab {
            Tab::Table(id, slot) => {
                if let Some(browser) = self.databases.get(&id) {
                    let db = &browser.target().database;
                    append(db);
                    if let Some(t) = browser.table(slot)
                        && t.name == title
                        && &t.schema != db
                    {
                        append(&t.schema);
                    }
                }
            }
            Tab::Query(id) => {
                if let Some(d) = self.queries.open.get(&id) {
                    let db = d.doc.database_for(p);
                    if let Some(db) = db {
                        append(db);
                    }
                    if let Some((schema, _)) = &d.doc.source
                        && Some(schema.as_str()) != db
                    {
                        append(schema);
                    }
                }
            }
            Tab::Key(id, slot) => {
                if let Some(k) = self.key_snapshot((id, slot)) {
                    append(&format!("DB {}", k.target.db_index()));
                }
            }
            Tab::Redis(id) => {
                if let Some(c) = self.consoles.get(&id) {
                    append(&format!("DB {}", c.db));
                }
            }
            Tab::Connection(_) | Tab::Audit | Tab::Local(_) => {}
        }
        result
    }
    pub(super) fn matches_tab(&self, tab: Tab, term: &str) -> bool {
        let title = self.label_for(tab).1;
        let mut source = None;
        term.split_whitespace().all(|word| {
            crate::search::contains(title, word)
                || crate::search::contains(source.get_or_insert_with(|| self.tab_source(tab)), word)
        })
    }

    // Only remember IDs for the current term, never duplicate connection metadata.
    pub(super) fn filter_tabs(&mut self, term: &str) {
        if term.is_empty() {
            self.shell.tabs.invalidate_filter();
        } else if self
            .shell
            .tabs
            .filtered
            .as_ref()
            .is_none_or(|(q, _)| q != term)
        {
            let hits = self
                .shell
                .tabs
                .opened
                .iter()
                .copied()
                .filter(|&t| self.matches_tab(t, term))
                .collect();
            self.shell.tabs.filtered = Some((term.to_owned(), hits));
        }
    }
    pub(super) fn tab_picker(
        &mut self,
        ui: &mut Ui,
        list: &egui::Response,
        active: Option<Tab>,
        open: bool,
    ) -> (Option<Tab>, Option<Tab>) {
        let list_id = egui::Popup::default_response_id(list);
        let mut choose = None;
        let mut close = None;
        if list.clicked() || (!open && list.is_pointer_button_down_on()) {
            self.shell.tabs.filter.clear();
            self.shell.tabs.invalidate_filter();
            self.shell.tabs.cursor = None;
        }
        egui::Popup::menu(list)
            .frame(theme::popup(ui))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let width: f32 = if self
                    .shell
                    .tabs
                    .opened
                    .iter()
                    .any(|t| !matches!(t, Tab::Connection(_) | Tab::Audit))
                {
                    420.
                } else {
                    300.
                };
                let width = width.min((ui.ctx().content_rect().width() - 32.).max(1.));
                ui.set_width(width);
                let search_id = list_id.with("filter");
                let (direction, enter) = picker_keys(ui, search_id);
                let search = search_input(
                    ui,
                    search_id,
                    &mut self.shell.tabs.filter,
                    l("搜索标签、连接或数据库"),
                    if width >= 360. { "↑↓  Enter" } else { "" },
                    32.,
                    128,
                );
                if !open || ui.is_sizing_pass() {
                    search.request_focus();
                }
                if search.changed()
                    || ui.input(|i| {
                        i.pointer.any_pressed()
                            || i.pointer.delta() != egui::Vec2::ZERO
                            || i.raw_scroll_delta != egui::Vec2::ZERO
                    })
                {
                    self.shell.tabs.cursor = None;
                }
                let term = self.shell.tabs.filter.trim().to_lowercase();
                self.filter_tabs(&term);
                let tabs = self
                    .shell
                    .tabs
                    .filtered
                    .as_ref()
                    .map_or(self.shell.tabs.opened.as_slice(), |(_, hits)| {
                        hits.as_slice()
                    });
                if tabs.is_empty() {
                    ui.add_sized(
                        [ui.available_width(), CHOICE_HEIGHT],
                        egui::Label::new(l("没有匹配项")),
                    );
                    return;
                }
                let previous = self.shell.tabs.cursor;
                let index = previous.and_then(|t| tabs.iter().position(|tab| *tab == t));
                let next = match direction {
                    -1 => Some(index.map_or(tabs.len() - 1, |i| (i + tabs.len() - 1) % tabs.len())),
                    1 => Some(index.map_or(0, |i| (i + 1) % tabs.len())),
                    _ => index,
                };
                self.shell.tabs.cursor = next.map(|i| tabs[i]);
                if enter && !search.changed() {
                    choose = self
                        .shell
                        .tabs
                        .cursor
                        .or_else(|| (tabs.len() == 1 && !term.is_empty()).then_some(tabs[0]));
                    if choose.is_some() {
                        ui.close();
                    }
                }
                // A popup can inherit its previous measured height. Constrain both
                // ends to the same complete-row viewport, independent of search.
                let gap = 4.;
                ui.spacing_mut().item_spacing.y = gap;
                let height = tabs.len().min(VISIBLE_CHOICES) as f32 * (CHOICE_HEIGHT + gap) - gap;
                use egui::scroll_area::ScrollBarVisibility;
                let overflow = tabs.len() > VISIBLE_CHOICES;
                let mut area = egui::ScrollArea::vertical()
                    .scroll_bar_visibility(if overflow {
                        ScrollBarVisibility::AlwaysVisible
                    } else {
                        ScrollBarVisibility::AlwaysHidden
                    })
                    .min_scrolled_height(height)
                    .max_height(height)
                    .auto_shrink([false, false]);
                let reveal = if direction != 0 {
                    next
                } else if !open || list.clicked() {
                    tabs.iter().position(|t| Some(*t) == active)
                } else {
                    None
                };
                if overflow && let Some(i) = reveal {
                    let first = i
                        .saturating_sub(VISIBLE_CHOICES / 2)
                        .min(tabs.len() - VISIBLE_CHOICES);
                    area = area.vertical_scroll_offset(first as f32 * (CHOICE_HEIGHT + gap));
                } else if search.changed() || list.clicked() || !overflow {
                    area = area.vertical_scroll_offset(0.);
                }
                area.show_rows(ui, CHOICE_HEIGHT, tabs.len(), |ui, range| {
                    for &tab in &tabs[range] {
                        let (icon, name) = self.label_for(tab);
                        let (hit, dismiss) = ui
                            .push_id(tab, |ui| {
                                choice_row(
                                    ui,
                                    icon,
                                    name,
                                    active == Some(tab),
                                    self.tab_environment(tab),
                                    &self.tab_source(tab),
                                    self.shell.tabs.cursor.map(|t| t == tab),
                                )
                            })
                            .inner;
                        if dismiss.clicked() {
                            close = Some(tab);
                            ui.close();
                        } else if hit.clicked() {
                            choose = Some(tab);
                            ui.close();
                        }
                    }
                });
            });
        theme::drag_open(ui, list, list_id);
        if self.shell.tabs.filtered.is_some() && !egui::Popup::is_id_open(ui.ctx(), list_id) {
            self.shell.tabs.invalidate_filter();
        }
        (choose, close)
    }
}
