//! Local SQL documents. A database request is made only from a validated, typed plan.
use crate::{
    Profile,
    catalog::{Preview, Table},
    model::Book,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub(crate) const CONFLICT: &str = "查询已更改或目标不匹配，未覆盖原稿。";
pub(crate) const INVALID: &str = "请检查查询名称和内容。";
pub(crate) const FULL: &str = "已达到本机查询容量上限。";
pub(crate) const BLOCK: &str = "当前查询未通过本地校验。请检查支持的 SELECT 语法、模式名和表名。";
pub(crate) const PROTECTED: &str = "请先保存或关闭该连接的查询草稿。";
pub(crate) const BOUND: &str = "该连接有已存查询。更换目标请新建连接。";

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Document {
    pub owner: u64,
    binding: String,
    pub id: u64,
    pub revision: u64,
    pub title: String,
    pub source: Option<(String, String)>,
    pub text: String,
}
fn server_prefix(p: &Profile) -> String {
    format!(
        "{}:{}:{}:{}:{}:",
        p.driver,
        p.host,
        p.port,
        p.user.len(),
        p.user
    )
}
fn binding(p: &Profile) -> String {
    let mut value = server_prefix(p);
    value.push_str(&p.database);
    value
}
impl Document {
    /// Tabs can retain a different database than the current browser. Never
    /// expose the private connection prefix, even if a binding is stale.
    pub fn database_for(&self, p: &Profile) -> Option<&str> {
        if self.owner != p.id || !matches!(p.driver.as_str(), "postgres" | "mysql" | "dm") {
            return None;
        }
        self.binding.strip_prefix(&server_prefix(p))
    }
    // Persist the database on the document. Execution still requires the exact target.
    pub fn belongs(&self, p: &Profile) -> bool {
        let Some(name) = self.database_for(p) else {
            return false;
        };
        let mut server = p.clone();
        server.database = name.to_owned();
        server.valid()
    }
    pub fn matches(&self, p: &Profile) -> bool {
        self.owner == p.id
            && matches!(p.driver.as_str(), "postgres" | "mysql" | "dm")
            && self.binding == binding(p)
    }
    pub fn new(p: &Profile, table: Option<&Table>, name: String) -> Self {
        Self {
            owner: p.id,
            binding: binding(p),
            id: 0,
            revision: 0,
            title: name,
            source: table.map(|t| (t.schema.clone(), t.name.clone())),
            text: table.map_or_else(String::new, |t| sample(t, p.driver != "mysql")),
        }
    }
    fn check(&self) -> bool {
        !self.text.trim().is_empty()
            && !self.text.contains('\0')
            && !self.title.is_empty()
            && self.title.len() <= 600
            && !self.title.chars().any(char::is_control)
            && self.source.as_ref().is_none_or(|(a, b)| {
                !a.is_empty() && !b.is_empty() && a.len() <= 256 && b.len() <= 256
            })
    }
    pub fn commit(&self, book: &mut Book) -> Result<Self, &'static str> {
        if self.text.trim().is_empty() {
            return Err("查询为空，未保存。");
        }
        if !self.check() {
            return Err(INVALID);
        }
        if !book.profiles.iter().any(|p| self.belongs(p)) {
            return Err(CONFLICT);
        }
        let mut v = self.clone();
        v.revision = v.revision.checked_add(1).ok_or(CONFLICT)?;
        if self.id == 0 {
            v.id = book.query_serial.checked_add(1).ok_or(FULL)?;
            book.query_serial = v.id;
            book.queries.push(v.clone());
        } else {
            let row = book
                .queries
                .iter_mut()
                .find(|q| {
                    q.id == v.id
                        && q.revision == self.revision
                        && q.owner == self.owner
                        && q.binding == self.binding
                })
                .ok_or(CONFLICT)?;
            *row = v.clone();
        }
        if !valid(book) {
            return Err(FULL);
        }
        Ok(v)
    }
}
pub(crate) fn valid(book: &Book) -> bool {
    let mut ids = std::collections::HashSet::new();
    if book.profiles.len() > 10000 {
        return false;
    }
    let by_id = (book.queries.len() > 4).then(|| {
        book.profiles
            .iter()
            .map(|p| (p.id, p))
            .collect::<std::collections::HashMap<_, _>>()
    });
    book.queries.iter().all(|q| {
        q.check()
            && q.id > 0
            && q.revision > 0
            && q.id <= book.query_serial
            && ids.insert(q.id)
            && match &by_id {
                Some(index) => index.get(&q.owner).is_some_and(|p| q.belongs(p)),
                None => book.profiles.iter().any(|p| q.belongs(p)),
            }
    })
}
pub(crate) struct Results {
    // Store the complete snapshot together. A parked result must never be
    // interpreted as an empty result by a copy or export action.
    parked: Option<Box<(Preview, crate::catalog::PackedRows)>>,
    pub selection: crate::catalog::edit::Actions,
    pub size: usize,
    pub page: usize,
    pub bytes: u64,
    pub rows: Vec<usize>,
    original: Vec<usize>,
    term: String,
    field: Option<usize>,
    pub version: u64,
    pub matches: crate::search::Rows,
}
impl Results {
    pub fn new(v: &Preview) -> Self {
        Self {
            parked: None,
            selection: Default::default(),
            size: crate::catalog::paging::DEFAULT,
            page: 0,
            bytes: v.rows.iter().flatten().map(|s| s.len() as u64).sum(),
            rows: (0..v.rows.len()).collect(),
            // The initial order is implicit until the first local sort.
            original: Vec::new(),
            term: String::new(),
            field: None,
            version: 0,
            matches: Default::default(),
        }
    }
    pub fn sort(&mut self, v: &mut Preview, (j, direction): (usize, Option<bool>)) {
        // Reject inconsistent metadata before draining anything. A short null
        // mask must never truncate a result through iterator zip.
        if j >= v.columns.len()
            || v.nulls.len() != v.rows.len()
            || v.rows
                .iter()
                .zip(&v.nulls)
                .any(|(r, flags)| j >= r.len() || j >= flags.len())
        {
            return;
        }
        let order = crate::catalog::paging::Order::by(v, j, direction);
        let numeric = matches!(
            v.columns[j].1.as_str(),
            "int2"
                | "int4"
                | "int8"
                | "smallint"
                | "int"
                | "tinyint"
                | "bigint"
                | "mediumint"
                | "numeric"
                | "float4"
                | "float8"
                | "decimal"
                | "float"
                | "double"
        );
        let mut items = v
            .rows
            .drain(..)
            .zip(v.nulls.drain(..))
            .enumerate()
            .map(|(i, values)| (values, self.original.get(i).copied().unwrap_or(i)))
            .collect::<Vec<_>>();
        items.sort_by(|((a, x), i), ((b, y), k)| {
            let Some(o) = &order else {
                return i.cmp(k);
            };
            let cmp = y[j].cmp(&x[j]).then_with(|| {
                if numeric {
                    if let (Ok(l), Ok(r)) = (a[j].parse::<i128>(), b[j].parse::<i128>()) {
                        return l.cmp(&r);
                    }
                    if let (Ok(l), Ok(r)) = (a[j].parse::<f64>(), b[j].parse::<f64>()) {
                        return l.total_cmp(&r);
                    }
                }
                a[j].cmp(&b[j])
            });
            (if o.descending { cmp.reverse() } else { cmp }).then(i.cmp(k))
        });
        self.original.clear();
        if order.is_some() {
            self.original.reserve(items.len());
        } else {
            self.original = Vec::new();
        }
        for ((row, nulls), idx) in items {
            v.rows.push(row);
            v.nulls.push(nulls);
            if order.is_some() {
                self.original.push(idx);
            }
        }
        if !self.term.is_empty() {
            self.rows.clear();
            self.rows.extend(crate::search::matching_rows(
                &v.rows, &self.term, self.field,
            ));
        }
        self.selection = Default::default();
        v.order = order;
        self.version = self.version.wrapping_add(1);
        self.matches = Default::default();
    }
    pub fn filter(&mut self, v: &Preview, term: &str, field: Option<usize>) {
        if self.term == term && self.field == field {
            return;
        }
        self.page = 0;
        self.version = self.version.wrapping_add(1);
        self.term = term.into();
        self.field = field;
        self.rows.clear();
        self.rows
            .extend(crate::search::matching_rows(&v.rows, term, field));
    }
}
pub(crate) mod exchange;
pub(crate) mod recovery;
pub(crate) mod waits;
/// Paging replays the last approved read plan only, never editor text or a write.
pub(crate) struct ReadPages {
    pub original: read::Plan,
    pub request: Option<(usize, usize)>,
    pub loading: Option<(usize, usize)>,
}
pub(crate) struct Draft {
    pub session: recovery::Session,
    pub pages: Option<Box<ReadPages>>,
    pub exchange: Option<exchange::Job>,
    pub switching: Option<crate::task::Task<Box<crate::catalog::Browser>>>,
    pub choose: Option<String>,
    pub db_search: String,
    pub db_lookup: Option<crate::task::Task<Vec<String>>>,
    pub db_matches: Vec<String>,
    pub db_request: bool,
    pub doc: Document,
    pub started: Option<std::time::Instant>,
    pub duration: std::time::Duration,
    pub statement: String,
    pub pane: usize,
    pub notice: Option<&'static str>,
    pub suggestions: Vec<String>,
    pub choice: usize,
    pub token: usize,
    pub original: String,
    pub label: String,
    pub focus: bool,
    pub range: std::ops::Range<usize>,
    pub search: String,
    pub field: Option<usize>,
    pub result: Option<Preview>,
    pub error: Option<&'static str>,
    pub ratio: f32,
    pub busy: bool,
    pub selected: bool,
    pub view: Option<Results>,
    pub insert: Option<crate::task::Task<u64>>,
    pub affected: Option<u64>,
    pub risk: Option<&'static str>,
}
impl Draft {
    pub(crate) fn park_result(&mut self, reuse: &mut crate::catalog::RowBuffers) {
        if let (Some(view), Some(preview)) = (&mut self.view, &mut self.result)
            && let Some(packed) = crate::catalog::PackedRows::pack(preview, reuse)
            && let Some(snapshot) = self.result.take()
        {
            view.parked = Some(Box::new((snapshot, packed)));
        }
    }
    fn restore_result(&mut self, reuse: crate::catalog::RowBuffers) {
        if let Some(saved) = self.view.as_mut().and_then(|v| v.parked.take()) {
            let (mut preview, packed) = *saved;
            packed.restore(&mut preview, reuse);
            self.result = Some(preview);
        }
    }

    // Switching is explicit and never edits SQL or rebinds a saved document in place.
    pub fn retarget(&mut self, p: &Profile) {
        self.session.stale = false;
        self.session.fetched = None;
        self.session.rows = None;
        self.session.waits = None;
        self.session.inspect = false;
        self.session.edited();
        if !self.doc.matches(p) {
            self.doc.binding = binding(p);
            self.doc.id = 0;
            self.doc.revision = 0;
            self.doc.source = None;
            self.original.clear();
        }
        self.suggestions.clear();
        self.notice = None;
        self.statement.clear();
        self.pages = None;
        self.duration = Default::default();
        self.result = None;
        self.view = None;
        self.pane = 1;
        self.error = None;
        self.search.clear();
        self.field = None;
        self.affected = None;
        self.risk = None;
        self.focus = true;
        self.refresh();
    }
    pub fn dirty(&self) -> bool {
        self.doc.text != self.original && (self.doc.id != 0 || !self.doc.text.trim().is_empty())
    }
    pub fn can_save(&self) -> bool {
        !self.doc.text.trim().is_empty() && (self.doc.id == 0 || self.dirty())
    }
    // Output belongs to the executed SQL, never to the live editor buffer.
    pub fn edited(&mut self) {
        self.session.edited();
        self.notice = None;
        self.risk = None;
        self.refresh();
    }
    pub fn refresh(&mut self) {
        self.label = if self.dirty() {
            format!("{} •", self.doc.title)
        } else {
            self.doc.title.clone()
        };
    }
    pub fn scope(&self) -> &str {
        self.doc
            .text
            .get(self.range.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or(&self.doc.text)
    }
}
#[derive(Default)]
pub(crate) struct Workspace {
    pub recovery: recovery::Recovery,
    // Keep the most recent pair ready for back-and-forth comparisons.
    recent: [Option<u64>; 2],
    pub open: BTreeMap<u64, Draft>,
    // Task completions request a repaint. Idle drafts need no per-frame polling.
    pub pending_tasks: std::collections::BTreeSet<u64>,
    pub alternate: BTreeMap<u64, Box<crate::catalog::Browser>>,
    pub active: Option<u64>,
    pub closing: Option<u64>,
    pub removing: Option<u64>,
    pub saving: Option<(u64, Document)>,
    pub deleting: Option<u64>,
    pub reveal: Option<u64>,
    serial: u64,
}
impl Workspace {
    pub(crate) fn visit(&mut self, key: u64) -> Option<&mut Draft> {
        if !self.open.contains_key(&key) {
            return None;
        }
        let mut reuse = crate::catalog::RowBuffers::default();
        if self.recent[0] != Some(key) {
            if let Some(old) = self.recent[1]
                && old != key
                && let Some(draft) = self.open.get_mut(&old)
            {
                draft.park_result(&mut reuse);
            }
            self.recent = [Some(key), self.recent[0]];
        }
        let draft = self.open.get_mut(&key)?;
        draft.restore_result(reuse);
        Some(draft)
    }

    pub fn protected(&self, id: u64) -> bool {
        self.open
            .values()
            .any(|d| d.doc.owner == id && (d.dirty() || d.insert.is_some()))
    }
    pub fn insert(&mut self, doc: Document) -> Result<u64, &'static str> {
        self.serial = self.serial.checked_add(1).ok_or(FULL)?;
        let id = self.serial;
        let mut d = Draft {
            session: Default::default(),
            pages: None,
            exchange: None,
            switching: None,
            choose: None,
            db_search: String::new(),
            db_lookup: None,
            db_matches: Vec::new(),
            db_request: false,
            // Generated table SELECTs are an initial state, not a user edit.
            original: if doc.id == 0 && doc.source.is_none() {
                String::new()
            } else {
                doc.text.clone()
            },
            label: doc.title.clone(),
            doc,
            focus: true,
            started: None,
            duration: Default::default(),
            statement: String::new(),
            pane: 1,
            notice: None,
            suggestions: Vec::new(),
            choice: 0,
            token: 0,
            range: 0..0,
            search: String::new(),
            field: None,
            result: None,
            error: None,
            ratio: 0.38,
            busy: false,
            selected: false,
            view: None,
            insert: None,
            affected: None,
            risk: None,
        };
        d.refresh();
        self.open.insert(id, d);
        Ok(id)
    }
}

pub(crate) fn quote(s: &str, pg: bool) -> String {
    let c = if pg { '"' } else { '\x60' };
    format!("{c}{}{c}", s.replace(c, &format!("{c}{c}")))
}
pub(crate) fn sample(t: &Table, pg: bool) -> String {
    format!(
        "SELECT *\nFROM {}.{};",
        quote(&t.schema, pg),
        quote(&t.name, pg)
    )
}
pub(crate) mod layout;
pub(crate) mod read;
#[cfg(test)]
pub(crate) use read::parse;

#[cfg(test)]
mod tests {
    use super::*;
    fn table() -> Table {
        Table {
            schema: "public".into(),
            name: "orders".into(),
            comment: String::new(),
            base: true,
        }
    }
    #[test]
    fn generated_table_query_is_saveable_without_a_false_dirty_marker() -> Result<(), &'static str>
    {
        let mut w = Workspace::default();
        let mut p = Profile::new("mysql");
        p.id = 1;
        let key = w.insert(Document::new(&p, Some(&table()), "test".into()))?;
        assert!(w.open[&key].can_save() && !w.protected(1));
        w.open
            .get_mut(&key)
            .ok_or(INVALID)?
            .doc
            .text
            .push_str(" -- edit");
        assert!(w.protected(1));
        w.open.get_mut(&key).ok_or(INVALID)?.doc.text.clear();
        assert!(!w.protected(1) && !w.open[&key].can_save());
        Ok(())
    }
    #[test]
    fn switching_database_preserves_sql_and_other_queries() -> Result<(), &'static str> {
        let mut w = Workspace::default();
        let mut p = Profile::new("mysql");
        p.database = "one".into();
        let mut doc = Document::new(&p, Some(&table()), "orders".into());
        doc.id = 42;
        doc.revision = 2;
        for _ in 0..32 {
            w.insert(doc.clone())?;
        }
        let d = w.open.get_mut(&1).ok_or(INVALID)?;
        d.error = Some(BLOCK);
        d.statement = "previous".into();
        d.session.recovery_id = Some(8);
        d.session.stale = true;
        d.session.fetched = Some(std::time::Instant::now());
        p.database = "two".into();
        d.retarget(&p);
        assert!(d.doc.matches(&p) && d.dirty() && d.doc.id == 0 && d.doc.text == doc.text);
        assert!(d.error.is_none() && d.statement.is_empty());
        assert!(!d.session.stale && d.session.fetched.is_none());
        assert!(d.session.due.is_some());
        assert!(w.open[&2].doc == doc && !w.open[&2].dirty());
        Ok(())
    }
    #[test]
    fn selection_or_whole_document_never_partially_runs_a_batch() -> Result<(), &'static str> {
        let mut q = Workspace::default();
        let t = table();
        let mut doc = Document::new(&Profile::new("postgres"), Some(&t), "orders".into());
        let prefix = "-- 中文\n";
        doc.text = format!("{}{}\nDELETE FROM orders;", prefix, doc.text);
        let key = q.insert(doc)?;
        let d = q.open.get_mut(&key).ok_or(INVALID)?;
        assert!(parse(d.scope(), true, [&t].into_iter()).is_err());
        d.range = prefix.len()..prefix.len() + sample(&t, true).len();
        assert!(
            matches!(parse(d.scope(), true, [&t].into_iter())?, read::Plan::Table(v) if v.range.total.is_none())
        );
        d.range = 0..d.doc.text.len();
        assert!(parse(d.scope(), true, [&t].into_iter()).is_err());
        Ok(())
    }
    #[test]
    fn only_complete_bounded_statements_reach_preview() {
        let mut t = table();
        assert!(
            parse(
                " select * FROM public.orders limit 25; ",
                true,
                [&t].into_iter()
            )
            .is_ok()
        );
        for s in [
            "DELETE FROM public.orders",
            "SELECT * FROM public.orders LIMIT 4294967296",
            "SELECT * FROM public.orders LIMIT 50; DROP TABLE x",
            "SELECT * FROM public.orders LIMIT 50 --",
            "SELECT * FROM public.orders LIMIT 50;;",
            "SELECT * FROM other.orders LIMIT 50",
            "SELECT * FROM public.orders LIMIT 50 FOR UPDATE",
        ] {
            assert!(parse(s, true, [&t].into_iter()).is_err());
        }
        t.name = "Odd\" \x60 Name".into();
        for pg in [true, false] {
            assert!(parse(&sample(&t, pg), pg, [&t].into_iter()).is_ok());
        }
        t.base = false;
        assert!(parse(&sample(&t, true), true, [&t].into_iter()).is_err());
    }
    #[test]
    fn stale_revision_and_target_change_rejected() -> Result<(), &'static str> {
        let mut book = Book::default();
        let mut p = Profile::new("postgres");
        p.host = "localhost".into();
        p.user = "demo".into();
        p.database = "app".into();
        p.id = book.put(p.clone()).ok_or(INVALID)?;
        let d = Document::new(&p, Some(&table()), "orders".into());
        let mut d = d;
        d.text = "SELECT 1; -- 备注\n".repeat(40000);
        let v = d.commit(&mut book)?;
        assert_eq!(v.text, d.text);
        assert!(book.valid());
        book.profiles[0].database = "another".into();
        assert!(valid(&book) && !v.matches(&book.profiles[0]));
        let w = v.commit(&mut book)?;
        assert!(v.commit(&mut book).is_err());
        book.profiles[0].host = "other".into();
        assert!(!valid(&book) && w.commit(&mut book).is_err());
        Ok(())
    }
}
