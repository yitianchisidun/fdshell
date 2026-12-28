//! Search only names the sidebar can display. Never issue requests, search payloads,
//! or change an ordinary tree's expansion when revealing a matching descendant.
use super::*;
use crate::{catalog::Browser, search::contains};
use std::collections::HashSet;

#[derive(Clone, Copy, Default)]
pub(in crate::ui) struct Filter<'a>(pub &'a str);

impl<'a> Filter<'a> {
    pub(in crate::ui) fn active(self) -> bool {
        !self.0.is_empty()
    }
    pub(in crate::ui) fn accepts(self, text: &str) -> bool {
        contains(text, self.0)
    }
    pub(in crate::ui) fn below(self, name: &str) -> Self {
        if self.accepts(name) { Self("") } else { self }
    }
    pub(in crate::ui) fn table(self, t: &crate::catalog::Table) -> bool {
        self.accepts(&t.name)
            || self.accepts(&t.schema)
            || (self.0.contains('.') && self.accepts(&t.label(false)))
    }
    pub(in crate::ui) fn routines(self, b: &Browser) -> bool {
        self.accepts(localize("存储过程 / 函数"))
            || b.tree
                .routines
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .is_some_and(|rows| rows.iter().any(|r| self.routine(&r.name, &r.args)))
    }
    pub(in crate::ui) fn routine(self, name: &str, args: &str) -> bool {
        self.accepts(name) || (self.0.contains('(') && self.accepts(&format!("{name}({args})")))
    }
    pub(in crate::ui) fn browser(self, b: &Browser) -> bool {
        self.accepts(&b.target().database)
            || b.tree.schemas.iter().any(|s| self.accepts(s))
            || self.contents(b)
    }
    pub(in crate::ui) fn contents(self, b: &Browser) -> bool {
        self.accepts(localize("表"))
            || self.accepts(localize(view_label(b)))
            || self.routines(b)
            || b.page.tables.iter().any(|t| self.table(t))
    }
    pub(in crate::ui) fn queries(self, book: &crate::model::Book, p: &Profile) -> bool {
        self.accepts(localize("查询"))
            || book
                .queries
                .iter()
                .any(|q| self.accepts(&q.title) && q.matches(p))
    }
    // The normal and filtered trees can be folded independently.
    pub(in crate::ui) fn open(self, ui: &Ui, id: egui::Id, normal: bool) -> bool {
        if !self.active() {
            return normal;
        }
        ui.data(|d| d.get_temp::<(egui::Id, bool)>(id))
            .filter(|(term, _)| *term == egui::Id::new(self.0))
            .is_none_or(|(_, visible)| visible)
    }
    pub(in crate::ui) fn set(self, ui: &Ui, id: egui::Id, open: bool) {
        ui.data_mut(|d| d.insert_temp(id, (egui::Id::new(self.0), open)));
    }
    pub(in crate::ui) fn db(self, i: u32) -> bool {
        !self.active() || self.accepts(&format!("DB {i}"))
    }
    pub(in crate::ui) fn redis_range(
        self,
        page: &crate::keys::directory::Page,
    ) -> std::ops::Range<u32> {
        let start = page.db_start;
        let end = start.saturating_add(32).min(page.dbs.total);
        if self.active() {
            // A broker may report billions of indexes. Address a specific DB without scanning them.
            if let Some(db) = self
                .0
                .strip_prefix("db ")
                .and_then(|n| n.parse::<u32>().ok())
                && db < page.dbs.total
                && !(start..end).contains(&db)
            {
                return db..db + 1;
            }
        }
        start..end
    }
}
pub(in crate::ui) fn view_label(b: &Browser) -> &'static str {
    if b.target().driver == "mysql"
        && b.target()
            .database
            .eq_ignore_ascii_case("information_schema")
    {
        "系统视图"
    } else {
        "视图"
    }
}
impl Desktop {
    pub(super) fn search_children(&mut self, term: &str) {
        let f = Filter(term);
        let mut hits = HashSet::new();
        if f.active() {
            for (&owner, list) in &self.db_lists {
                if list.rows.iter().any(|(name, _, _)| f.accepts(name)) {
                    hits.insert(owner);
                }
            }
            for (&owner, b) in &self.databases {
                if f.browser(b) || f.queries(&self.book, b.target()) {
                    hits.insert(owner);
                }
            }
            for ((owner, name), b) in &self.studio.trees {
                if !hits.contains(owner)
                    && self
                        .db_lists
                        .get(owner)
                        .is_some_and(|l| l.rows.iter().any(|r| &r.0 == name))
                    && f.browser(b)
                {
                    hits.insert(*owner);
                }
            }
            if let Some(page) = &self.directory
                && self.selected == Some(page.target.id)
                && self.active_console.or(self.selected) == self.selected
                && !self.shell.audit
                && (f.redis_range(page).any(|db| f.db(db))
                    || page.names.iter().any(|s| f.accepts(s)))
            {
                hits.insert(page.target.id);
            }
        }
        let index = &mut self.shell.navigation;
        if hits != index.hits {
            index.hits = hits;
            index.tree = None;
            index.home = None;
        }
    }
}
