//! One authenticated, short-lived metadata session. No SQL editor input here.
use crate::{
    Profile, egui,
    query::{
        self,
        read::{Plan, Select},
    },
};
use sqlx::{Connection, Row};
use std::time::{Duration, Instant};
use tokio::{runtime::Runtime, sync::oneshot, task::JoinHandle};
const TIME: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(300);
const READ: &str = "无法读取目录，请检查数据库名称和权限。";
const FAIL: &str = "读取失败，请检查权限或重新连接。";
pub(crate) const CLOSED: &str = "重连失败，请检查网络和登录信息后刷新重试。";
pub(crate) const TIMEOUT: &str = "请求超时，请检查连接或缩小查询范围后重试。";
pub(crate) async fn alive(link: &mut Link) -> bool {
    let ping = async {
        match link {
            Link::Dm(c) => c.ping().await.map_err(|_| sqlx::Error::RowNotFound),
            Link::Pg(c) => c.ping().await,
            Link::My(c) => c.ping().await,
        }
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(2), ping).await,
        Ok(Ok(()))
    )
}
const UNSUPPORTED: &str = "只预览普通表，视图和特殊字段不会自动求值。";
pub(crate) const LIMIT: usize = 100;

pub(crate) fn temporary_login(p: &Profile, secret: &str) -> Result<Option<Box<Profile>>> {
    if secret.is_empty() || p.password().is_ok_and(|s| s.as_str() == secret) {
        return Ok(None);
    }
    let mut session = p.clone();
    session.set_password(secret)?;
    Ok(Some(Box::new(session)))
}
pub(crate) const FIELDS: usize = 4096;
const CELL_BUDGET: usize = 48_000;
pub(crate) fn page_sizes(columns: usize) -> [usize; 3] {
    let max = (CELL_BUDGET / columns.max(1)).clamp(1, 1000);
    if max >= 1000 {
        paging::SIZES
    } else if max > 500 {
        [300, 500, max]
    } else if max > 300 {
        [150, 300, max]
    } else {
        [max * 3 / 10, max / 2, max]
    }
}
const ROWS: usize = paging::DEFAULT;
mod counts;
pub(crate) mod directory;
pub(crate) mod edit;
pub(crate) mod lookup;
pub(crate) mod paging;
#[cfg(test)]
mod session;
use paging::Window;
type Result<T> = std::result::Result<T, &'static str>;
pub(crate) mod dm;
pub(crate) enum Link {
    Dm(dm::Session),
    Pg(sqlx::PgConnection),
    My(sqlx::MySqlConnection),
}
// Acquire once before dispatch. Never replay an operation after a write.
struct Lease {
    link: Option<Link>,
    profile: Profile,
    probe: bool,
}
impl Lease {
    async fn acquire(self) -> Result<Link> {
        if let Some(mut link) = self.link {
            if !self.probe {
                return Ok(link);
            }
            if alive(&mut link).await {
                return Ok(link);
            }
        }
        let secret = self.profile.password()?;
        crate::adapter::resume_catalog(&self.profile, &secret).await
    }
}
type Meta = (String, String, String, String);
pub(crate) mod types;
type ColumnMeta = (
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
);
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum KeyKind {
    Primary,
    Unique,
    Composite,
    Index,
}
#[derive(Clone)]
pub(crate) struct ColumnInfo {
    pub declaration: String,
    pub time_precision: Option<u8>,
    pub utc: bool,
    pub key: Option<KeyKind>,
    pub nullable: bool,
    pub choices: Vec<String>,
    pub default: Option<String>,
    pub automatic: bool,
    pub literal: bool,
    pub comment: String,
}
// Accept only unambiguous MySQL choice literals. Values are edited as data,
// never interpolated into a statement. Unknown escape syntax stays free-form.
fn choices(raw: &str) -> Option<Vec<String>> {
    let (_, items) = raw.strip_suffix(')')?.split_once('(')?;
    let mut rest = items.chars().peekable();
    let mut out = Vec::new();
    loop {
        if rest.next()? != '\'' || out.len() >= 256 {
            return None;
        }
        let mut item = String::new();
        loop {
            match rest.next()? {
                '\'' if rest.peek() == Some(&'\'') => {
                    rest.next();
                    item.push('\'');
                }
                '\'' => break,
                '\\' => return None,
                c => item.push(c),
            }
        }
        out.push(item);
        match rest.next() {
            Some(',') => {}
            None => return Some(out),
            _ => return None,
        }
    }
}
#[cfg(test)]
#[test]
fn choice_values_are_not_split_at_embedded_commas() {
    assert_eq!(
        choices("enum('a,b','it''s')"),
        Some(vec!["a,b".into(), "it's".into()])
    );
    assert!(choices("set('truncated'").is_none());
}
impl ColumnInfo {
    pub fn initial(&self) -> Option<&str> {
        self.default.as_deref().filter(|_| self.literal)
    }
    pub fn hint(&self) -> &str {
        if self.automatic {
            return "";
        }
        match self.default.as_deref() {
            Some("") => "''",
            Some(value) => value,
            None if self.nullable => "NULL",
            None => "",
        }
    }
}
// Only complete literals can enter the text buffer. SQL expressions stay server-side.
fn initial_value(raw: &str, pg: bool, generated: bool) -> Option<String> {
    if generated {
        return None;
    }
    if !pg {
        return Some(raw.into());
    }
    if let Some(tail) = raw.strip_prefix('\'') {
        let mut out = String::new();
        let mut rest = tail;
        loop {
            let (part, after) = rest.split_once('\'')?;
            out.push_str(part);
            if let Some(next) = after.strip_prefix('\'') {
                out.push('\'');
                rest = next;
            } else {
                return (after.is_empty()
                    || after.strip_prefix("::").is_some_and(|ty| {
                        ty.chars()
                            .all(|c| c.is_ascii_alphanumeric() || "_ .[]".contains(c))
                    }))
                .then_some(out);
            }
        }
    }
    (matches!(raw, "true" | "false") || raw.parse::<f64>().is_ok()).then(|| raw.to_owned())
}
#[test]
fn literal_defaults_preserve_bytes_and_defer_functions() {
    for (input, pg, generated, want) in [
        (
            "'it''s fine'::character varying",
            true,
            false,
            Some("it's fine"),
        ),
        (
            "18446744073709551615",
            true,
            false,
            Some("18446744073709551615"),
        ),
        ("", false, false, Some("")),
        ("0", false, false, Some("0")),
        ("CURRENT_TIMESTAMP", false, true, None),
        ("now()", true, false, None),
        ("'a'::text || 'b'", true, false, None),
        ("nextval('s'::regclass)", true, false, None),
    ] {
        assert_eq!(initial_value(input, pg, generated).as_deref(), want);
    }
}
fn details(rows: &[ColumnMeta], pg: bool) -> std::collections::HashMap<String, ColumnInfo> {
    rows.iter()
        .map(|r| {
            let automatic = if pg {
                r.8.as_deref()
                    .is_some_and(|v| v == "IDENTITY" || v.starts_with("nextval("))
            } else {
                r.3.contains("auto_increment")
            };
            let initial = r.8.as_deref().and_then(|value| {
                initial_value(
                    value,
                    pg,
                    automatic
                        || r.3.contains("DEFAULT_GENERATED")
                        || matches!(r.1.as_str(), "datetime" | "timestamp")
                            && value.to_ascii_uppercase().starts_with("CURRENT_TIMESTAMP"),
                )
            });
            (
                r.0.clone(),
                ColumnInfo {
                    declaration: r.10.clone(),
                    time_precision: r
                        .9
                        .as_deref()
                        .and_then(|v| v.parse().ok())
                        .filter(|&n| n <= 6),
                    utc: if pg {
                        r.1 == "timestamptz"
                    } else {
                        r.1 == "timestamp"
                    },
                    key: match r.5.as_str() {
                        "PRI" => Some(KeyKind::Primary),
                        "UNI" => Some(KeyKind::Unique),
                        "COM" => Some(KeyKind::Composite),
                        "MUL" => Some(KeyKind::Index),
                        _ => None,
                    },
                    nullable: r.6 == "YES",
                    choices: if matches!(r.1.as_str(), "enum" | "set") {
                        choices(&r.2).unwrap_or_default()
                    } else {
                        Vec::new()
                    },
                    comment: r.7.clone(),
                    automatic,
                    literal: initial.is_some(),
                    default: initial.or_else(|| r.8.clone()),
                },
            )
        })
        .collect()
}

// Index ordinals are independent of column order. Reject partial keys.
fn metadata_parts(mut rows: Vec<ColumnMeta>) -> (Vec<Meta>, Vec<String>) {
    let mut keys = rows
        .first_mut()
        .and_then(|row| row.4.take())
        .and_then(|raw| serde_json::from_str::<Vec<(usize, String)>>(&raw).ok())
        .unwrap_or_default();
    keys.sort_unstable();
    if keys.len() > 4
        || keys
            .iter()
            .enumerate()
            .any(|(i, (ordinal, _))| *ordinal != i + 1)
    {
        keys.clear();
    }
    (
        rows.into_iter()
            .map(|(a, b, c, d, ..)| (a, b, c, d))
            .collect(),
        keys.into_iter().map(|(_, key)| key).collect(),
    )
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Table {
    pub schema: String,
    pub name: String,
    pub comment: String,
    pub base: bool,
}
impl Table {
    pub fn label(&self, hide: bool) -> String {
        if hide {
            self.name.clone()
        } else {
            format!("{}.{}", self.schema, self.name)
        }
    }
}
fn ident(name: &str, pg: bool) -> Result<String> {
    if name.is_empty()
        || name.len() > 256
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return Err(UNSUPPORTED);
    }
    let quote = if pg { '"' } else { '\u{60}' };
    Ok(format!(
        "{quote}{}{quote}",
        name.replace(quote, &format!("{quote}{quote}"))
    ))
}
type TableMeta = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

// Estimates stay with the directory page. Never use volatile counters as
// table identity, query authorization, pagination bounds or a proof of emptiness.
#[derive(Clone, Default, Debug, PartialEq)]
pub(crate) struct Estimate {
    pub rows: Option<u64>,
    pub bytes: Option<u64>,
    pub fields: Option<usize>,
    pub primary: Option<String>,
}
fn metadata(rows: Vec<TableMeta>, pg: bool, reverse: bool, index: usize) -> Result<List> {
    let mut list = Vec::with_capacity(rows.len().min(LIMIT));
    let mut stats = Vec::with_capacity(list.capacity());
    let more = rows.len() > LIMIT || reverse && !rows.is_empty();
    for (schema, name, comment, kind, rows, bytes, fields, primary) in rows.into_iter().take(LIMIT)
    {
        ident(&schema, pg)?;
        ident(&name, pg)?;
        let base = kind == "BASE TABLE";
        let primary = primary.and_then(|raw| {
            let mut parts = serde_json::from_str::<Vec<(usize, String)>>(&raw).ok()?;
            parts.sort_unstable_by_key(|(i, _)| *i);
            (!parts.is_empty()).then(|| {
                parts
                    .into_iter()
                    .map(|(_, name)| name)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
        });
        stats.push(Estimate {
            rows: rows.filter(|_| base).and_then(|v| v.parse().ok()),
            bytes: bytes.filter(|_| base).and_then(|v| v.parse().ok()),
            fields: fields.and_then(|v| v.parse().ok()),
            primary,
        });
        list.push(Table {
            schema,
            name,
            comment: comment
                .chars()
                .take(256)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect(),
            base: kind == "BASE TABLE",
        });
    }
    if reverse {
        list.reverse();
        stats.reverse();
    }
    Ok(List {
        tables: list,
        stats,
        index,
        more,
    })
}
#[derive(Clone)]
pub(crate) struct List {
    pub tables: Vec<Table>,
    pub stats: Vec<Estimate>,
    pub index: usize,
    pub more: bool,
}
mod clipboard;
pub(crate) mod explain;
pub(crate) struct Preview {
    // Original target names, independent of display aliases. No source for aggregates or joins.
    pub steps: Vec<explain::Step>,
    insert_names: Vec<String>,
    full_name: String,
    pub table: Table,
    pub columns: Vec<(String, String)>,
    pub info: Vec<Option<ColumnInfo>>,
    pub rows: Vec<Vec<String>>,
    pub more: bool,
    pub wide: bool,
    pub size: usize,
    pub index: usize,
    pub order: Option<paging::Order>,
    pub pk: Vec<usize>,
    pub excluded: Vec<bool>,
    pub nulls: Vec<Vec<bool>>,
}
pub(crate) fn definition_lines(sql: &str) -> Vec<usize> {
    let mut offsets = vec![0];
    offsets.extend(
        sql.match_indices('\n')
            .map(|(n, _)| n + 1)
            .filter(|&n| n < sql.len()),
    );
    offsets.push(sql.len());
    offsets
}

impl Preview {
    pub(crate) fn has_row_key(&self, row: usize) -> bool {
        self.table.base
            && !self.pk.is_empty()
            && self.pk.iter().all(|&i| {
                self.excluded.get(i) == Some(&false)
                    && self.nulls.get(row).and_then(|n| n.get(i)) == Some(&false)
                    && self
                        .rows
                        .get(row)
                        .and_then(|r| r.get(i))
                        .is_some_and(|s| s.chars().nth(256).is_none())
            })
    }
}
#[cfg(test)]
impl Preview {
    pub(crate) fn fixture() -> Self {
        let count = 100;
        Self {
            steps: vec![],
            insert_names: (0..24).map(|i| format!("field_{i}")).collect(),
            full_name: "public.items".into(),
            table: Table {
                schema: "public".into(),
                name: "items".into(),
                comment: String::new(),
                base: true,
            },
            info: Vec::new(),
            columns: (0..24)
                .map(|i| (format!("field_{i}"), "int4".into()))
                .collect(),
            rows: (0..count)
                .map(|i| (0..24).map(|j| (i * 24 + j).to_string()).collect())
                .collect(),
            more: false,
            wide: false,
            size: count,
            index: 0,
            order: None,
            pk: vec![0],
            excluded: vec![false; 24],
            nulls: vec![vec![false; 24]; count],
        }
    }
}
pub(crate) enum Request {
    Schema(String),
    Refresh,
    Reload,
    ConfirmReload(u64),
    Query(u64, Box<Plan>),
    Prev,
    Next,
    Open(usize),
    Turn(bool),
    Jump(usize),
    JumpList(usize),
    Count,
    Resize(usize),
    Sort((usize, Option<bool>)),
}
#[derive(Clone)]
enum Task {
    List {
        index: usize,
        anchor: Option<(String, String)>,
        reverse: bool,
        term: String,
        schema: String,
    },
    Count(Table),
    Preview(Table, Window),
    Query(Box<Plan>),
}
impl Task {
    async fn read(self, link: &mut Link) -> Result<Data> {
        match self {
            Self::List {
                index,
                anchor,
                reverse,
                term,
                schema,
            } => {
                let names = if index == 0 && schema.is_empty() {
                    Some(link.schema_names().await?)
                } else {
                    None
                };
                let list = link.list_in(index, anchor, reverse, &term, &schema).await?;
                Ok(Data::Tables(list, schema, names))
            }
            Self::Count(table) => {
                let data = link
                    .execute(Plan::Table(Box::new(Select {
                        lookup: None,
                        explain: false,
                        count: true,
                        filter: None,
                        table,
                        columns: Vec::new(),
                        order: None,
                        limit: 1,
                        range: query::read::Range::fixed(1),
                    })))
                    .await?;
                let n = data
                    .rows
                    .first()
                    .and_then(|r| r.first())
                    .and_then(|n| n.parse().ok())
                    .ok_or(FAIL)?;
                Ok(Data::Count(n))
            }
            Self::Preview(table, w) => link
                .preview(table, w, None)
                .await
                .map(Box::new)
                .map(Data::Values),
            Self::Query(plan) => link.execute(*plan).await.map(Box::new).map(Data::Values),
        }
    }
}
enum Data {
    Count(u64),
    Tables(List, String, Option<Vec<String>>),
    Values(Box<Preview>),
}
type Output = (Link, Result<Data>);
struct Pending {
    append: bool,
    query: Option<u64>,
    // Navigation stays responsive while the session's only socket is busy.
    refreshing: Option<u64>,
    switched: bool,
    task: JoinHandle<()>,
    rx: oneshot::Receiver<Result<Output>>,
    term: String,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}
type Boundaries = Option<[Option<Window>; 2]>;
mod packed;
pub(crate) use packed::{PackedRows, RowBuffers};
struct Snapshot {
    scratch: edit::Scratch,
    packed: Option<PackedRows>,
    editor: Option<edit::Editor>,
    bounds: Boundaries,
    preview: Preview,
    ms: u128,
    field: Option<usize>,
    search: String,
}
#[derive(Default, Clone)]
pub(crate) struct Tree {
    pub schemas: Vec<String>,
    pub schema: String,
    pub schema_closed: bool,
    pub collapsed: bool,
    pub tables_closed: bool,
    pub views_open: bool,
    pub routines_open: bool,
    pub routines: Option<Result<std::sync::Arc<Vec<manage::objects::Object>>>>,
    pub routines_loading: bool,
}
/// Copying a definition is a catalog read. Keep the lease with the task
/// until completion and return it only to the very same idle browser.
pub(crate) struct DdlCopy {
    pub sql: String,
    returned: Option<(Instant, Instant, Link)>,
}
impl DdlCopy {
    pub fn finish(self, browser: Option<&mut Browser>) -> String {
        if let Some(b) = browser
            && let Some((created, stamp, link)) = self.returned
            && b.created == created
            && b.stamp == stamp
            && b.available()
            && b.link.is_none()
        {
            b.link = Some(link);
            b.stamp = Instant::now();
        }
        self.sql
    }
}
pub(crate) fn metadata_timeout(p: &Profile, seconds: u64) -> Duration {
    if p.driver == "dm" {
        dm::SESSION_TIMEOUT
    } else {
        Duration::from_secs(seconds)
    }
}

pub(crate) struct Browser {
    pub(crate) scratch: edit::Scratch,
    pub tree: Tree,
    pub editor: Option<edit::Editor>,
    bounds: Boundaries,
    pub actions: edit::Actions,
    pub reply: Option<(u64, Result<Preview>)>,
    pub operation: &'static str,
    current_slot: Option<u64>,
    totals: counts::Counts,
    pub(crate) reload_prompt: Option<u64>,
    created: Instant,
    invalidated: std::collections::BTreeSet<u64>,
    parked: std::collections::BTreeMap<u64, Snapshot>,
    serial: u64,
    pub page: List,
    pub field: Option<usize>,
    pub filter: String,
    pub current: String,
    pub preview: Option<Preview>,
    pub matches: crate::search::Rows,
    pub search: String,
    pub note: Option<&'static str>,
    pub ms: u128,
    list_ms: u128,
    target: Profile,
    // A one-time login belongs to this browser, never to the saved book or MCP.
    login: Option<Box<Profile>>,
    link: Option<Link>,
    pending: Option<Pending>,
    stamp: Instant,
}
impl Browser {
    pub async fn new(mut link: Link, p: &Profile, start: Instant) -> Result<Box<Self>> {
        let names = link.schema_names().await?;
        let page = link.list(0, None, false, "").await?;
        let mut b = Self::from_page(page, Some(link), p, start.elapsed().as_millis());
        b.tree.schemas = names;
        Ok(Box::new(b))
    }
    pub(crate) fn from_page(page: List, link: Option<Link>, p: &Profile, ms: u128) -> Self {
        Self {
            page,
            tree: Default::default(),
            scratch: Default::default(),
            editor: None,
            bounds: None,
            actions: Default::default(),
            reply: None,
            operation: "读取表清单",
            current_slot: None,
            totals: Default::default(),
            reload_prompt: None,
            created: Instant::now(),
            invalidated: Default::default(),
            parked: Default::default(),
            serial: 0,
            field: None,
            filter: String::new(),
            current: String::new(),
            preview: None,
            matches: Default::default(),
            search: String::new(),
            note: None,
            ms,
            list_ms: ms,
            target: p.clone(),
            login: None,
            link,
            pending: None,
            stamp: Instant::now(),
        }
    }
    pub(crate) fn temporary(&self) -> Option<&Profile> {
        self.login.as_deref()
    }

    pub(crate) fn authenticated(&self) -> &Profile {
        self.temporary().unwrap_or(&self.target)
    }

    /// Carry only a connection-scoped, sealed login across database switches.
    /// The saved target must stay unchanged for tab identity and write guards.
    pub(crate) fn resume_login(&mut self, login: &Profile) {
        if login.has_password() && login.credential_target() == self.target.credential_target() {
            let mut scoped = self.target.clone();
            scoped.restore_credential(login);
            self.login = (!self.target.same_target(&scoped)).then(|| Box::new(scoped));
        }
    }

    pub(crate) fn retain_login(&mut self, secret: &str) -> Result<()> {
        self.login = temporary_login(&self.target, secret)?;
        Ok(())
    }

    pub fn target(&self) -> &Profile {
        &self.target
    }
    pub fn scope(&self) -> (std::time::Instant, Option<u64>) {
        (self.created, self.current_slot)
    }
    pub fn slot(&self) -> Option<u64> {
        self.current_slot
    }
    fn snapshot(&self, slot: u64) -> Option<&Preview> {
        if self.current_slot == Some(slot) {
            self.preview.as_ref()
        } else {
            self.parked.get(&slot).map(|v| &v.preview)
        }
    }
    pub fn known_columns(&self) -> impl Iterator<Item = &str> {
        self.preview
            .iter()
            .chain(self.parked.values().map(|s| &s.preview))
            .flat_map(|v| v.columns.iter().map(|(name, _)| name.as_str()))
    }
    pub fn template(&self, t: &Table, pg: bool) -> Option<String> {
        let v = self.snapshot(self.slot_for(t)?)?;
        if v.wide || v.columns.is_empty() || v.columns.len() > 48 {
            return None;
        }
        let text = Plan::Table(Box::new(Select {
            lookup: None,
            explain: false,
            count: false,
            filter: None,
            table: t.clone(),
            columns: v.columns.iter().map(|c| c.0.clone()).collect(),
            order: None,
            limit: 500,
            range: query::read::Range::default(),
        }))
        .formatted(pg);
        Some(text)
    }
    pub fn table(&self, slot: u64) -> Option<&Table> {
        self.snapshot(slot).map(|v| &v.table)
    }
    pub fn title(&self, slot: u64, hide: bool) -> &str {
        let Some(v) = self.snapshot(slot) else {
            return "";
        };
        if hide || self.target.driver != "postgres" {
            &v.table.name
        } else {
            &v.full_name
        }
    }
    pub(crate) fn slot_for(&self, t: &Table) -> Option<u64> {
        self.current_slot
            .into_iter()
            .chain(self.parked.keys().copied())
            .find(|&id| {
                self.table(id)
                    .is_some_and(|x| x.schema == t.schema && x.name == t.name)
            })
    }
    pub fn saving(&self) -> bool {
        self.editor.as_ref().is_some_and(edit::Editor::saving)
    }
    pub fn dirty(&self) -> bool {
        self.editor.as_ref().is_some_and(edit::Editor::dirty)
    }
    pub fn dirty_slot(&self, id: u64) -> bool {
        if self.current_slot == Some(id) {
            self.dirty()
        } else {
            self.parked
                .get(&id)
                .and_then(|s| s.editor.as_ref())
                .is_some_and(edit::Editor::dirty)
        }
    }
    pub fn has_changes(&self) -> bool {
        self.dirty()
            || self
                .parked
                .values()
                .any(|s| s.editor.as_ref().is_some_and(edit::Editor::dirty))
    }
    pub fn focus(&mut self, slot: Option<u64>) {
        if self.saving() {
            return;
        }
        if slot == self.current_slot || slot.is_some_and(|n| !self.parked.contains_key(&n)) {
            return;
        }
        self.reload_prompt = None;
        if let Some(p) = &mut self.pending {
            p.switched = true;
        }
        self.actions = Default::default();
        self.matches = Default::default();
        let mut reuse = RowBuffers::default();
        if let (Some(id), Some(mut preview)) = (self.current_slot.take(), self.preview.take()) {
            self.parked.insert(
                id,
                Snapshot {
                    scratch: std::mem::take(&mut self.scratch),
                    packed: PackedRows::pack(&mut preview, &mut reuse),
                    editor: self.editor.take().filter(edit::Editor::dirty),
                    bounds: self.bounds.take(),
                    preview,
                    ms: self.ms,
                    field: self.field.take(),
                    search: std::mem::take(&mut self.search),
                },
            );
        }
        self.ms = self.list_ms;
        if let Some(id) = slot
            && let Some(mut view) = self.parked.remove(&id)
        {
            if let Some(packed) = view.packed {
                packed.restore(&mut view.preview, reuse);
            }
            self.scratch = view.scratch;
            self.editor = view.editor;
            self.bounds = view.bounds;
            self.preview = Some(view.preview);
            self.ms = view.ms;
            self.field = view.field;
            self.search = view.search;
            self.current_slot = Some(id);
        }
        if self.active() {
            self.note = None;
        }
    }
    // Reload only on activation. A background sync must not discard an edit,
    // change the selected tab or open a connection for every cached preview.
    pub fn invalidate_tables(&mut self, tables: &[Table]) {
        let ids: Vec<_> = self
            .current_slot
            .into_iter()
            .chain(self.parked.keys().copied())
            .filter(|&id| {
                tables.is_empty()
                    || self.table(id).is_some_and(|t| {
                        tables.iter().any(|src| {
                            src.name == t.name
                                && (self.target.driver == "mysql" || src.schema == t.schema)
                        })
                    })
            })
            .collect();
        for id in &ids {
            self.totals.remove(id);
        }
        self.invalidated.extend(ids);
    }
    pub fn refresh_invalidated(&mut self, rt: &Runtime, ctx: &egui::Context) {
        if let Some(id) = self.current_slot
            && self.available()
            && !self.dirty()
            && self.invalidated.remove(&id)
        {
            self.browse(&self.target.clone(), Request::Reload, rt, ctx);
        }
    }
    pub fn total(&self) -> Option<u64> {
        self.totals.get(self.current_slot?).map(|p| p.rows)
    }
    pub fn estimate(&self, table: &Table) -> Option<u64> {
        let n = self
            .page
            .tables
            .iter()
            .position(|t| t.name == table.name && t.schema == table.schema)?;
        self.page.stats.get(n)?.rows
    }
    pub fn close(&mut self, id: u64) {
        self.totals.remove(&id);
        self.invalidated.remove(&id);
        if self.current_slot == Some(id) {
            self.focus(None);
        }
        self.parked.remove(&id);
    }
    #[cfg(test)]
    pub(crate) fn display_fixture(&mut self, data: Preview) {
        self.display(data);
    }
    fn display(&mut self, data: Preview) {
        if let Some(id) = self.slot_for(&data.table) {
            self.invalidated.remove(&id);
            self.focus(Some(id));
        } else {
            self.focus(None);
            self.serial += 1;
            self.current_slot = Some(self.serial);
        }
        if self
            .preview
            .as_ref()
            .is_none_or(|v| v.columns != data.columns)
        {
            self.field = None;
            self.search.clear();
        }
        self.actions = Default::default();
        self.matches = Default::default();
        self.editor = None;
        self.bounds = None;
        self.scratch = Default::default();
        self.preview = Some(data);
    }
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
    pub fn copy_ddl(
        browser: Option<&mut Self>,
        p: Profile,
        t: Table,
        rt: &Runtime,
        ctx: &egui::Context,
    ) -> crate::task::Task<DdlCopy> {
        let deadline = metadata_timeout(&p, 15);
        let browser = browser.filter(|b| b.target.same_target(&p));
        let p = browser
            .as_deref()
            .map(|b| b.authenticated().clone())
            .unwrap_or(p);
        let loan = browser
            .filter(|b| b.available() && b.active())
            .map(|b| (b.created, b.stamp, b.lease(false)));
        crate::task::Task::start(rt, ctx, CLOSED, async move {
            tokio::time::timeout(deadline, async move {
                if let Some((created, stamp, lease)) = loan {
                    let mut link = lease.acquire().await?;
                    let sql = manage::schema::definition(&mut link, &t).await?;
                    Ok(DdlCopy {
                        sql,
                        returned: Some((created, stamp, link)),
                    })
                } else {
                    Ok(DdlCopy {
                        sql: manage::schema::ddl(&p, &t).await?,
                        returned: None,
                    })
                }
            })
            .await
            .map_err(|_| TIMEOUT)?
        })
    }
    fn lease(&mut self, write: bool) -> Lease {
        Lease {
            link: self.link.take(),
            profile: self.authenticated().clone(),
            probe: write || self.stamp.elapsed() > Duration::from_secs(3),
        }
    }
    pub fn available(&self) -> bool {
        !self.loading() && !self.actions.busy() && !self.saving()
    }
    pub fn active(&self) -> bool {
        self.link.is_some() && self.stamp.elapsed() < IDLE
    }
    pub fn tables(&self) -> impl Iterator<Item = &Table> {
        self.page
            .tables
            .iter()
            .chain(self.preview.iter().map(|v| &v.table))
            .chain(self.parked.values().map(|v| &v.preview.table))
    }
    pub fn stop(&mut self) {
        self.stamp = Instant::now();
        self.totals.cancel();
        if let Some(id) = self.pending.as_ref().and_then(|v| v.query) {
            self.reply = Some((id, Err(CLOSED)));
        }
        self.pending = None;
        self.link = None;
        self.note = None;
    }
    pub fn browse(&mut self, profile: &Profile, req: Request, rt: &Runtime, ctx: &egui::Context) {
        if matches!(req, Request::Query(..)) {
            return;
        }
        let mut scoped = profile.clone();
        scoped.database.clone_from(&self.target.database);

        self.begin(&scoped, req, rt, ctx);
    }
    pub fn begin(&mut self, p: &Profile, req: Request, rt: &Runtime, ctx: &egui::Context) {
        if !self.target.same_target(p) || !self.available() {
            return;
        }
        if matches!(req, Request::Schema(_)) {
            self.filter.clear();
        }
        let term = self.filter.trim().to_owned();
        if term.len() > 512 && matches!(req, Request::Prev | Request::Next | Request::Refresh) {
            return;
        }
        let refreshing = if matches!(
            req,
            Request::Reload
                | Request::ConfirmReload(_)
                | Request::Resize(_)
                | Request::Turn(_)
                | Request::Jump(_)
                | Request::Count
                | Request::Sort(_)
        ) {
            self.slot()
        } else {
            None
        };
        // Never discard edits before receiving a replacement snapshot.
        if let Request::ConfirmReload(slot) = req {
            if self.reload_prompt.take() != Some(slot) || refreshing != Some(slot) {
                return;
            }
        } else if refreshing.is_some() && self.dirty() {
            if matches!(req, Request::Reload) {
                self.reload_prompt = refreshing;
                ctx.request_repaint();
            } else {
                self.note = Some("请先保存或撤销表格修改。");
            }
            return;
        }
        let recount = matches!(req, Request::Reload | Request::ConfirmReload(_));
        let mut query = None;
        let task = match req {
            Request::Query(id, plan) => {
                if let Plan::Table(v) = plan.as_ref()
                    && match &v.lookup {
                        Some(db) => {
                            db != &p.database || (p.driver != "postgres" && v.table.schema != *db)
                        }
                        None => !v.table.base || !self.tables().any(|t| t == &v.table),
                    }
                {
                    return;
                }
                if let Plan::Diagnostic(d) = plan.as_ref()
                    && !d.tables().all(|t| t.base && self.tables().any(|v| v == t))
                {
                    return;
                }
                if let Plan::Report(r) = plan.as_ref()
                    && !r
                        .sources
                        .iter()
                        .all(|s| s.table.base && self.tables().any(|t| t == &s.table))
                {
                    return;
                }
                query = Some(id);
                Task::Query(plan)
            }
            Request::Open(i) => {
                let Some(t) = self.page.tables.get(i) else {
                    return;
                };
                if !t.base {
                    self.note = Some(UNSUPPORTED);
                    return;
                }
                if let Some(id) = self.slot_for(t) {
                    self.focus(Some(id));
                    return;
                }
                Task::Preview(t.clone(), Window::first(ROWS))
            }
            Request::Reload | Request::ConfirmReload(_) => {
                let Some(v) = &self.preview else { return };
                Task::Preview(v.table.clone(), Window::ordered(v.size, v.order.clone()))
            }
            Request::Sort((col, direction)) => {
                let Some(v) = &self.preview else {
                    return;
                };
                if v.excluded.get(col) != Some(&false) {
                    return;
                }
                let order = paging::Order::by(v, col, direction);
                Task::Preview(v.table.clone(), Window::ordered(v.size, order))
            }
            Request::Count => {
                self.count_rows(rt, ctx, true);
                return;
            }
            Request::Jump(index) => {
                let Some(v) = &self.preview else { return };
                if v.index == index
                    || index.checked_mul(v.size).is_none()
                    || index > paging::MAX_INDEX
                {
                    return;
                }
                let positions = self.slot().and_then(|slot| self.totals.get(slot));
                let window = Window::jump(v, index, self.bounds.as_ref(), positions);
                Task::Preview(v.table.clone(), window)
            }
            Request::Turn(reverse) => {
                let Some(v) = self.preview.as_ref() else {
                    return;
                };
                let next = match &self.bounds {
                    Some(edges) => edges[usize::from(reverse)].clone(),
                    None => Window::from_page(v, reverse),
                };
                let Some(w) = next else {
                    self.note = Some("当前排序字段超出预览范围，请换用较短的字段或恢复默认排序。");
                    return;
                };
                Task::Preview(v.table.clone(), w)
            }
            Request::Resize(n) => {
                let Some(v) = self.preview.as_ref() else {
                    return;
                };
                if !page_sizes(v.columns.len()).contains(&n) || n == v.size {
                    return;
                }
                Task::Preview(v.table.clone(), Window::ordered(n, v.order.clone()))
            }
            _ => {
                let (index, anchor, reverse) = match req {
                    Request::Prev if self.page.index > 0 && self.current == term => (
                        self.page.index - 1,
                        self.page.tables.first(),
                        !self.page.tables.is_empty(),
                    ),
                    Request::Next if self.page.more && self.current == term => {
                        (self.page.index + 1, self.page.tables.last(), false)
                    }
                    Request::JumpList(n)
                        if n != self.page.index
                            && self.current == term
                            && n <= paging::MAX_INDEX =>
                    {
                        (n, None, false)
                    }
                    Request::Refresh | Request::Schema(_) => (0, None, false),
                    _ => return,
                };
                Task::List {
                    schema: if let Request::Schema(schema) = req {
                        schema
                    } else {
                        self.tree.schema.clone()
                    },
                    index,
                    anchor: anchor.map(|t| (t.schema.clone(), t.name.clone())),
                    reverse,
                    term: term.clone(),
                }
            }
        };
        if recount && let Some(id) = refreshing {
            self.totals.remove(&id);
        }
        let lease = self.lease(false);
        self.operation = if query.is_some() {
            "执行只读查询"
        } else if matches!(task, Task::List { .. }) {
            "读取表清单"
        } else {
            "预览表数据"
        };
        self.note = None;
        self.stamp = Instant::now();
        let (tx, rx) = oneshot::channel();
        let ctx = ctx.clone();
        // DM catalog and preview reads may establish a JDBC session. Do not
        // expire them before the driver's own connection budget. Keep editor
        // queries and the other engines on their existing shorter deadline.
        let deadline = if p.driver == "dm" && query.is_none() {
            dm::SESSION_TIMEOUT
        } else {
            TIME
        };
        let task = rt.spawn(async move {
            let result = tokio::time::timeout(deadline, async {
                let again = lease.link.is_some().then(|| lease.profile.clone());
                let mut link = lease.acquire().await?;
                let mut out = task.clone().read(&mut link).await;
                // Retry generated catalog reads only on a lost transport.
                // Never replay an editor request or a server-side rejection.
                if matches!(out, Err(CLOSED | dm::IO))
                    && !matches!(task, Task::Query(_))
                    && let Some(profile) = again
                    && !alive(&mut link).await
                {
                    drop(link);
                    link = Lease {
                        link: None,
                        profile,
                        probe: false,
                    }
                    .acquire()
                    .await?;
                    out = task.read(&mut link).await;
                }
                Ok((link, out))
            })
            .await
            .unwrap_or(Err(TIMEOUT));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.pending = Some(Pending {
            append: false,
            task,
            rx,
            term,
            refreshing,
            query,
            switched: false,
        });
    }
    pub fn open_for_append(
        &mut self,
        p: &Profile,
        t: &Table,
        rt: &Runtime,
        ctx: &egui::Context,
    ) -> Result<()> {
        if p.protect || self.target.protect {
            return Err(manage::PROTECTED);
        }
        if !self.available() {
            return Err(CLOSED);
        }
        if let Some(slot) = self.slot_for(t) {
            self.focus(Some(slot));
            return self.append_row(p);
        }
        let i = self.page.tables.iter().position(|v| v == t).ok_or(FAIL)?;
        self.browse(p, Request::Open(i), rt, ctx);
        self.pending.as_mut().ok_or(FAIL)?.append = true;
        Ok(())
    }
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<(bool, Option<u64>)> {
        if self.link.is_some() {
            if let Some(left) = IDLE.checked_sub(self.stamp.elapsed()) {
                ctx.request_repaint_after(left);
            } else {
                self.stop();
            }
        }
        self.poll_count();
        let pending = self.pending.as_mut()?;
        let result = match pending.rx.try_recv() {
            Ok(value) => value,
            Err(oneshot::error::TryRecvError::Empty) => return None,
            Err(_) => Err("读取任务意外结束，请刷新后重试。"),
        };
        let term = std::mem::take(&mut pending.term);
        let append = pending.append;
        let refreshing = pending.refreshing;
        let query = pending.query;
        let restore = pending.switched.then_some(self.current_slot);
        self.pending = None;
        let elapsed = self.stamp.elapsed().as_millis();
        self.stamp = Instant::now();
        if let Some(id) = query {
            let data = match result {
                Ok((link, out)) => {
                    self.link = Some(link);
                    match out {
                        Ok(Data::Values(v)) => Ok(*v),
                        Ok(Data::Tables(..) | Data::Count(_)) => Err(FAIL),
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e),
            };
            let ok = data.is_ok();
            self.reply = Some((id, data));
            return Some((ok, None));
        }
        match result {
            Ok((link, out)) => {
                self.link = Some(link);
                let mut opened = None;
                match out {
                    Ok(Data::Count(_)) => return Some((false, None)),
                    Ok(Data::Tables(list, schema, names)) => {
                        if let Some(names) = names {
                            self.tree.schemas = names;
                        }
                        self.tree.routines = None;
                        self.tree.routines_loading = false;
                        self.tree.schema = schema;
                        self.tree.schema_closed = false;
                        self.current = term;
                        self.list_ms = elapsed;
                        self.page = list;
                        self.focus(None);
                    }
                    Ok(Data::Values(data)) => {
                        // A tab closed during a refresh must never be resurrected.
                        if refreshing.is_none_or(|id| self.table(id).is_some()) {
                            let end = (data.index * data.size + data.rows.len()) as u64;
                            let beyond = data.index > 0 && data.rows.is_empty();
                            let last = !data.more && !beyond;
                            self.display(*data);
                            if let Some(slot) = self.slot() {
                                if last {
                                    self.totals.end(slot, end);
                                } else if self
                                    .total()
                                    .is_some_and(|n| if beyond { n > end } else { n <= end })
                                {
                                    self.totals.remove(&slot);
                                }
                            }
                            if append && let Err(msg) = self.append_row(&self.target.clone()) {
                                self.note = Some(msg);
                            }
                            opened = self.slot();
                        } else {
                            return Some((true, None));
                        }
                    }
                    Err(e) => {
                        self.note = Some(e);
                        return Some((false, None));
                    }
                }
                self.ms = elapsed;
                if let Some(previous) = restore {
                    self.focus(previous);
                }
                Some((true, opened))
            }
            Err(e) => {
                self.note = Some(e);
                Some((false, None))
            }
        }
    }
}

// Only consult planner metadata. Avoid opening relations (and waiting for
// their DDL locks) or traversing partitions just to render the object list.
macro_rules! pg_list {($direction:literal,$op:literal)=>{concat!(
    "SELECT p.ns,p.name,p.note,p.kind,
        CASE WHEN p.ordinary AND p.reltuples>=0 THEN p.reltuples::bigint::text END,
        CASE WHEN p.ordinary AND (p.relpages>0 OR p.reltuples=0) THEN
            ((p.relpages::bigint+coalesce(toast.relpages,0)+coalesce((
                SELECT sum(idx.relpages) FROM pg_catalog.pg_index i
                JOIN pg_catalog.pg_class idx ON idx.oid=i.indexrelid
                WHERE i.indrelid IN (p.oid,toast.oid)),0)) *
                pg_catalog.current_setting('block_size')::bigint)::text END,
        (SELECT count(*)::text FROM pg_catalog.pg_attribute a WHERE a.attrelid=p.oid AND a.attnum>0 AND NOT a.attisdropped),
        (SELECT pg_catalog.json_agg(pg_catalog.json_build_array(k.ord,a.attname))::text
         FROM pg_catalog.pg_index i
         CROSS JOIN LATERAL pg_catalog.unnest(i.indkey) WITH ORDINALITY k(num,ord)
         JOIN pg_catalog.pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=k.num
         WHERE i.indrelid=p.oid AND i.indisprimary AND i.indisvalid AND k.ord<=i.indnkeyatts)
     FROM (
        SELECT t.table_schema::text COLLATE \"C\" AS ns,t.table_name::text COLLATE \"C\" AS name,
            coalesce(left(d.description,256),'') AS note,t.table_type::text AS kind,
            c.relkind='r' AS ordinary,c.oid,c.reltuples,c.relpages,c.reltoastrelid
        FROM information_schema.tables t
        JOIN pg_catalog.pg_namespace n ON n.nspname=t.table_schema
        JOIN pg_catalog.pg_class c ON c.relnamespace=n.oid AND c.relname=t.table_name
        LEFT JOIN pg_catalog.pg_description d ON d.objoid=c.oid AND d.objsubid=0 AND d.classoid='pg_catalog.pg_class'::regclass
        WHERE t.table_schema NOT IN ('pg_catalog','information_schema')
        AND (t.table_schema::text COLLATE \"C\",t.table_name::text COLLATE \"C\") ",$op," ($1::text,$2::text)
        AND ($4::text='' OR t.table_schema=$4::name)
        AND ($3::text='' OR strpos(lower(t.table_schema||'.'||t.table_name||' '||coalesce(left(d.description,256),'')),lower($3))>0)
        ORDER BY ns ",$direction,", name ",$direction," LIMIT 101 OFFSET $5
     ) p LEFT JOIN pg_catalog.pg_class toast ON toast.oid=p.reltoastrelid
     ORDER BY p.ns ",$direction,",p.name ",$direction
)}}
// Retain MySQL's statistics cache policy. Request at most one keyset page.
macro_rules! my_list {($direction:literal,$op:literal)=>{concat!(
    "SELECT p.db,p.name,p.note,p.kind,
        CAST(s.TABLE_ROWS AS CHAR), CAST(CAST(s.DATA_LENGTH AS DECIMAL(21))+s.INDEX_LENGTH AS CHAR),
        (SELECT CAST(COUNT(*) AS CHAR) FROM information_schema.COLUMNS c
         WHERE c.TABLE_SCHEMA=DATABASE() AND c.TABLE_NAME=p.name AND BINARY c.TABLE_NAME=BINARY p.name),
        (SELECT CAST(JSON_ARRAYAGG(JSON_ARRAY(k.ORDINAL_POSITION,k.COLUMN_NAME)) AS CHAR CHARACTER SET utf8mb4)
         FROM information_schema.KEY_COLUMN_USAGE k
         WHERE k.TABLE_SCHEMA=DATABASE() AND k.TABLE_NAME=p.name AND BINARY k.TABLE_NAME=BINARY p.name AND k.CONSTRAINT_NAME='PRIMARY')
     FROM (
        SELECT TABLE_SCHEMA AS db,TABLE_NAME AS name,COALESCE(LEFT(TABLE_COMMENT,256),'') AS note,TABLE_TYPE AS kind
        FROM information_schema.tables WHERE TABLE_SCHEMA=DATABASE() AND CAST(TABLE_NAME AS BINARY) ",$op," CAST(? AS BINARY)
        AND (?='' OR LOCATE(LOWER(?),LOWER(CONCAT(TABLE_SCHEMA,'.',TABLE_NAME,' ',COALESCE(LEFT(TABLE_COMMENT,256),''))))>0)
        ORDER BY CAST(TABLE_NAME AS BINARY) ",$direction," LIMIT 101 OFFSET ?
     ) p STRAIGHT_JOIN information_schema.tables s
     ON s.TABLE_SCHEMA=p.db AND s.TABLE_NAME=p.name AND CAST(s.TABLE_NAME AS BINARY)=CAST(p.name AS BINARY)
     ORDER BY CAST(p.name AS BINARY) ",$direction
)}}
async fn pg_columns(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    table: &Table,
) -> Result<Vec<ColumnMeta>> {
    let rows=sqlx::query_as::<_,ColumnMeta>(
                    "SELECT col.column_name::text,
                       CASE WHEN col.udt_schema='pg_catalog' THEN col.udt_name::text
                       WHEN pt.typtype IN ('e','c','r','m') OR pt.typcategory='A' THEN col.udt_schema||'.'||col.udt_name
                       ELSE col.udt_name::text END, col.udt_schema::text, col.is_generated::text,
                       (SELECT pg_catalog.json_agg(pg_catalog.json_build_array(k.ord,a.attname))::text FROM pg_catalog.pg_index i
                        JOIN pg_catalog.pg_class c ON i.indrelid=c.oid
                        JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
                        CROSS JOIN LATERAL pg_catalog.unnest(i.indkey) WITH ORDINALITY k(num,ord)
                        JOIN pg_catalog.pg_attribute a ON a.attrelid=c.oid AND a.attnum=k.num
                        WHERE n.nspname=$1 AND c.relname=$2 AND i.indisprimary AND i.indisvalid AND k.ord<=i.indnkeyatts AND i.indnkeyatts<=4 HAVING COUNT(*)=MAX(i.indnkeyatts)),
                       COALESCE((SELECT CASE WHEN ix.indisprimary THEN 'PRI'
                           WHEN ix.indisunique AND ix.indnkeyatts=1 THEN 'UNI'
                           WHEN ix.indisunique THEN 'COM' ELSE 'MUL' END
                         FROM pg_catalog.pg_index ix WHERE ix.indrelid=cls.oid AND ix.indisvalid AND ix.indpred IS NULL
                         AND col.ordinal_position=ANY((ix.indkey::smallint[])[0:ix.indnkeyatts-1])
                         ORDER BY ix.indisprimary DESC,ix.indisunique DESC,ix.indnkeyatts LIMIT 1),'')::text,
                       col.is_nullable::text,coalesce(left(pg_catalog.col_description(cls.oid,col.ordinal_position),192),'')::text,
                       CASE WHEN col.is_identity='YES' THEN 'IDENTITY' WHEN length(col.column_default)<=512
                       THEN col.column_default::text END, COALESCE(col.datetime_precision,col.numeric_scale)::text,
                       pg_catalog.format_type(attr.atttypid,attr.atttypmod)
                     FROM information_schema.columns col JOIN information_schema.tables t USING(table_schema,table_name)
                     JOIN pg_catalog.pg_namespace ns ON ns.nspname=col.table_schema
                     JOIN pg_catalog.pg_class cls ON cls.relnamespace=ns.oid AND cls.relname=col.table_name
                     JOIN pg_catalog.pg_attribute attr ON attr.attrelid=cls.oid AND attr.attnum=col.ordinal_position
                     JOIN pg_catalog.pg_type pt ON pt.oid=attr.atttypid
                     WHERE col.table_schema=$1 AND col.table_name=$2 AND (($3 AND t.table_type='BASE TABLE') OR (NOT $3 AND t.table_type='VIEW'))
                     ORDER BY col.ordinal_position LIMIT 4097")
                    .bind(&table.schema).bind(&table.name).bind(table.base).fetch_all(&mut **tx).await.map_err(|e|read_error(&e))?;
    Ok(rows)
}
async fn my_columns(
    tx: &mut sqlx::Transaction<'_, sqlx::MySql>,
    table: &Table,
) -> Result<Vec<ColumnMeta>> {
    let rows=sqlx::query_as::<_,ColumnMeta>(
                    "SELECT col.COLUMN_NAME, col.DATA_TYPE,
                       CASE WHEN col.DATA_TYPE IN ('enum','set') AND LENGTH(col.COLUMN_TYPE)<=4096 THEN col.COLUMN_TYPE ELSE '' END, col.EXTRA,
                       (SELECT CAST(JSON_ARRAYAGG(JSON_ARRAY(ORDINAL_POSITION,COLUMN_NAME)) AS CHAR CHARACTER SET utf8mb4) FROM information_schema.KEY_COLUMN_USAGE
                        WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? AND CONSTRAINT_NAME='PRIMARY'
                        HAVING COUNT(*)<=4),
                       CAST(CASE WHEN col.COLUMN_KEY='PRI' THEN 'PRI' WHEN col.COLUMN_KEY='UNI' THEN 'UNI'
                       WHEN EXISTS (SELECT 1 FROM information_schema.STATISTICS s WHERE s.TABLE_SCHEMA=col.TABLE_SCHEMA
                            AND s.TABLE_NAME=col.TABLE_NAME AND s.COLUMN_NAME=col.COLUMN_NAME AND s.NON_UNIQUE=0)
                       THEN 'COM' ELSE col.COLUMN_KEY END AS CHAR CHARACTER SET utf8mb4),
                       col.IS_NULLABLE,COALESCE(LEFT(col.COLUMN_COMMENT,192),''),
                       CASE WHEN col.EXTRA LIKE '%auto_increment%' THEN 'AUTO_INCREMENT'
                       WHEN CHAR_LENGTH(col.COLUMN_DEFAULT)<=512 THEN col.COLUMN_DEFAULT END, CAST(COALESCE(col.DATETIME_PRECISION,col.NUMERIC_SCALE) AS CHAR CHARACTER SET utf8mb4),
                       CASE WHEN CHAR_LENGTH(col.COLUMN_TYPE)<=256 THEN col.COLUMN_TYPE ELSE col.DATA_TYPE END
                     FROM information_schema.columns col JOIN information_schema.tables t USING(TABLE_SCHEMA,TABLE_NAME)
                     WHERE col.TABLE_SCHEMA=DATABASE() AND col.TABLE_SCHEMA=? AND col.TABLE_NAME=? AND (t.TABLE_TYPE='BASE TABLE')=?
                     ORDER BY col.ORDINAL_POSITION LIMIT 4097")
                    .bind(&table.name).bind(&table.schema).bind(&table.name).bind(table.base).fetch_all(&mut **tx).await.map_err(|e|read_error(&e))?;
    Ok(rows)
}
impl Link {
    pub(crate) async fn list(
        &mut self,
        index: usize,
        anchor: Option<(String, String)>,
        reverse: bool,
        term: &str,
    ) -> Result<List> {
        self.list_in(index, anchor, reverse, term, "").await
    }
    pub(crate) async fn base_table(&mut self, schema: &str, name: &str) -> Result<Table> {
        self.resolve_base(None, schema, name)
            .await
            .map_err(lookup::LookupError::desktop)
    }
    // Same first page as list(0, None, false, ""), including views in
    // the page boundary. A tool needs identity and kind, not row estimates,
    // comments, index sizes, key aggregation or per-table column counts.
    pub(crate) async fn query_tables(&mut self) -> Result<Vec<Table>> {
        type Identity = (String, String, String);
        let pg = matches!(self, Self::Pg(_));
        let rows = match self {
            Self::Pg(c) => sqlx::query_as::<_,Identity>(
                "SELECT t.table_schema::text COLLATE \"C\" AS ns,t.table_name::text COLLATE \"C\" AS name,t.table_type::text
                 FROM information_schema.tables t
                 JOIN pg_catalog.pg_namespace n ON n.nspname=t.table_schema
                 JOIN pg_catalog.pg_class c ON c.relnamespace=n.oid AND c.relname=t.table_name
                 WHERE t.table_schema NOT IN ('pg_catalog','information_schema')
                 ORDER BY ns,name LIMIT $1"
            ).bind(LIMIT as i64).fetch_all(c).await,
            Self::My(c) => sqlx::query_as::<_,Identity>(
                "SELECT TABLE_SCHEMA,TABLE_NAME,TABLE_TYPE FROM information_schema.tables
                 WHERE TABLE_SCHEMA=DATABASE() ORDER BY CAST(TABLE_NAME AS BINARY) LIMIT ?"
            ).bind(LIMIT as i64).fetch_all(c).await,
            Self::Dm(_) => return Ok(self.list(0, None, false, "").await?.tables),
        }.map_err(|e| catalog_error(&e))?;
        rows.into_iter()
            .map(|(schema, name, kind)| {
                ident(&schema, pg)?;
                ident(&name, pg)?;
                Ok(Table {
                    schema,
                    name,
                    comment: String::new(),
                    base: kind == "BASE TABLE",
                })
            })
            .collect()
    }
    async fn schema_names(&mut self) -> Result<Vec<String>> {
        let Self::Pg(c) = self else {
            return Ok(Vec::new());
        };
        sqlx::query_scalar("SELECT nspname::text FROM pg_catalog.pg_namespace WHERE nspname NOT IN ('information_schema','pg_catalog') AND nspname !~ '^pg_(temp|toast)' AND pg_catalog.has_schema_privilege(oid,'USAGE') ORDER BY nspname").fetch_all(c).await.map_err(|e|catalog_error(&e))
    }
    pub(crate) async fn list_in(
        &mut self,
        index: usize,
        anchor: Option<(String, String)>,
        reverse: bool,
        term: &str,
        scope: &str,
    ) -> Result<List> {
        let skip = if anchor.is_none() && !reverse {
            i64::try_from(index.checked_mul(LIMIT).ok_or(FAIL)?).map_err(|_| FAIL)?
        } else {
            0
        };
        let (schema, name) = anchor.unwrap_or_default();
        let pg = matches!(self, Self::Pg(_));
        let rows = match self {
            Self::Dm(c) => c.tables(name, term, reverse, skip).await?,
            Self::Pg(c) => sqlx::query_as::<_, TableMeta>(if reverse {
                pg_list!("DESC", "<")
            } else {
                pg_list!("ASC", ">")
            })
            .bind(schema)
            .bind(name)
            .bind(term)
            .bind(scope)
            .bind(skip)
            .fetch_all(c)
            .await
            .map_err(|e| catalog_error(&e))?,
            Self::My(c) => sqlx::query_as::<_, TableMeta>(if reverse {
                my_list!("DESC", "<")
            } else {
                my_list!("ASC", ">")
            })
            .bind(name)
            .bind(term)
            .bind(term)
            .bind(skip)
            .fetch_all(c)
            .await
            .map_err(|e| catalog_error(&e))?,
        };
        metadata(rows, pg, reverse, index)
    }
}

fn projected_cell(id: &str, ty: &str, pg: bool, scalar: bool) -> String {
    if !scalar {
        if pg {
            "'…'::text".into()
        } else {
            "CAST('…' AS CHAR CHARACTER SET utf8mb4)".into()
        }
    } else if pg {
        format!("pg_catalog.left({id}::pg_catalog.text,257)")
    } else {
        format!("LEFT({},257)", types::mysql_text(id, ty))
    }
}
fn plan(table: &Table, columns: Vec<Meta>, pg: bool) -> Result<(String, Preview)> {
    if columns.is_empty() {
        return Err(UNSUPPORTED);
    }
    let mut data = Preview {
        steps: vec![],
        insert_names: Vec::new(),
        full_name: table.label(false),
        table: table.clone(),
        columns: Vec::new(),
        info: Vec::new(),
        rows: Vec::new(),
        wide: columns.len() > FIELDS,
        size: ROWS,
        index: 0,
        order: None,
        pk: Vec::new(),
        excluded: Vec::new(),
        nulls: Vec::new(),
        more: false,
    };
    let mut parts = Vec::new();
    for (name, ty, namespace, generated) in columns.into_iter().take(FIELDS) {
        let id = ident(&name, pg)?;
        let scalar = if pg {
            generated == "NEVER"
                && (if namespace == "pg_catalog" {
                    types::pg_builtin(&ty)
                } else {
                    ty.split_once('.')
                        .is_some_and(|(schema, _)| schema == namespace)
                        && types::named(&ty).is_some()
                })
        } else {
            let extra = generated.to_ascii_lowercase();
            !extra.contains("virtual generated")
                && !extra.contains("stored generated")
                && types::mysql_builtin(&ty)
        };
        data.excluded.push(!scalar);
        let part = projected_cell(&id, &ty, pg, scalar);
        data.insert_names.push(name.clone());
        data.columns.push((name, ty));
        parts.push(part);
    }
    let source = format!("{}.{}", ident(&table.schema, pg)?, ident(&table.name, pg)?);
    // Only internal projections, individually quoted identifiers and fixed limits.
    let sql = format!(
        "SELECT {} FROM {}{source}",
        parts.join(","),
        if pg && table.base { "ONLY " } else { "" }
    );
    Ok((sql, data))
}
fn cell(value: Option<String>) -> String {
    match value {
        Some(mut s) if s.len() > 256 => {
            if let Some((end, _)) = s.char_indices().nth(256) {
                s.truncate(end);
                s.push('…');
                if s.capacity() > 2048 {
                    s.shrink_to_fit();
                }
            }
            s
        }
        Some(s) => s,
        None => "NULL".into(),
    }
}
fn mysql_code(error: &sqlx::Error) -> Option<u16> {
    error
        .as_database_error()?
        .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
        .map(|e| e.number())
}
pub(crate) const MYSQL_DATABASE_DENIED: &str =
    "当前账号无权访问此数据库（MySQL 1044）。请选择已授权的库。";
pub(crate) const DATABASE_NOT_FOUND: &str = "数据库不存在，请刷新库列表。";

pub(crate) fn catalog_error(error: &sqlx::Error) -> &'static str {
    match mysql_code(error) {
        Some(1044) => MYSQL_DATABASE_DENIED,
        Some(1049) => DATABASE_NOT_FOUND,
        Some(1142 | 1143 | 1227) => "当前账号无权读取表目录，请检查元数据权限。",
        _ => match read_error(error) {
            FAIL => READ,
            other => other,
        },
    }
}
fn read_error(error: &sqlx::Error) -> &'static str {
    match error {
        sqlx::Error::Io(_) | sqlx::Error::Protocol(_) | sqlx::Error::Tls(_) => CLOSED,
        sqlx::Error::Database(db) => match db.code().as_deref() {
            Some("08003" | "08006" | "57P01" | "57P02" | "57P05" | "08S01") => CLOSED,
            Some("42702") => "字段不明确，请添加表名或别名。",
            Some("42803") => "请检查聚合函数与分组字段。",
            Some("42883") => "当前字段类型不支持此运算。",
            Some("42501" | "42000") => "当前账号没有此表的查询权限，或数据库不支持该语句。",
            Some("42P01" | "42S02" | "42S22" | "42703") => "表或字段已变化，请刷新表清单。",
            Some("57014" | "HYT00") => TIMEOUT,
            Some(code) if code.starts_with("22") => "条件值与字段类型不匹配。",
            _ => FAIL,
        },
        _ => FAIL,
    }
}
macro_rules! rows {
    ($tx:expr,$data:expr,$sql:expr,$w:expr,$pg:expr,$persist:expr,$args:expr,$explain:expr) => {{
        // MySQL proxies can drop connections if COM_STMT_CLOSE follows EXECUTE
        // before results are drained. Use the bounded connection cache for MySQL.
        let mut q = sqlx::query(sqlx::AssertSqlSafe($sql)).persistent($persist);
        for arg in $args {
            q = q.bind(arg);
        }
        if let Some(edge) = &$w.edge {
            for value in edge.params($pg) {
                q = q.bind(value);
            }
        }
        // Decode while the driver row is live. A wide page must not retain
        // both a complete set of wire rows and a second editable copy.
        use futures_util::TryStreamExt as _;
        let mut records = q.fetch(&mut **$tx);
        let explain = $explain;
        if explain {
            $data.insert_names.clear();
            $data.columns = vec![("EXPLAIN".into(), "plan".into())];
            $data.excluded = vec![false];
            $data.size = 512;
        }
        let width = $data.columns.len();
        $data.more = false;
        while let Some(record) = records.try_next().await.map_err(|e| read_error(&e))? {
            if $data.rows.len() >= $data.size {
                // Drain the bounded lookahead, including any terminal error,
                // before reusing the connection or committing the preview.
                $data.more = true;
                continue;
            }
            let mut row = Vec::with_capacity(width);
            let mut nulls = Vec::with_capacity(width);
            for i in 0..$data.columns.len() {
                let value = record
                    .try_get::<Option<String>, _>(i)
                    .map_err(|_| "数据库返回了无法解码的字段。")?;
                nulls.push(value.is_none());
                if explain {
                    let plan = value.ok_or(FAIL)?;
                    if plan.len() > 512 * 1024 {
                        return Err("执行计划过大。");
                    }
                    row.push(plan);
                } else {
                    row.push(cell(value));
                }
            }
            $data.rows.push(row);
            $data.nulls.push(nulls);
        }
        if explain {
            $data.steps = explain::parse(&$data.rows);
        }
        $w.finish(&mut $data)?;
    }};
}

mod diagnostic;
mod report;
// Resolve tied sort values deterministically even when the projection
// omits the key. Do not invent an ordering for aggregates or joins.
fn append_tie_breakers(sql: &mut String, v: &Select, keys: &[String], pg: bool) -> Result<()> {
    let mut ordered = v.order.is_some();
    for key in keys {
        if v.order.as_ref().is_some_and(|(name, _)| name == key) {
            continue;
        }
        sql.push_str(if ordered { ", " } else { " ORDER BY " });
        sql.push_str(&ident(key, pg)?);
        ordered = true;
    }
    Ok(())
}
fn prepare(
    table: &Table,
    columns: Vec<Meta>,
    pg: bool,
    pk: &[String],
    window: &Window,
    select: Option<&Select>,
) -> Result<(String, Preview)> {
    let Some(v) = select else {
        let (mut sql, mut data) = plan(table, columns, pg)?;
        if data.wide {
            return Err("表列数过多，请在查询中指定所需字段。");
        }
        window.sql(&mut sql, &mut data, pk, pg)?;
        return Ok((sql, data));
    };
    if table != &v.table || !(1..=1000).contains(&v.limit) || v.columns.len() > FIELDS {
        return Err(query::BLOCK);
    }
    let find = |name: &str| {
        columns
            .iter()
            .take(FIELDS)
            .find(|c| c.0 == name)
            .cloned()
            .ok_or(dm::COLUMN)
    };
    let order = if let Some((key, desc)) = &v.order {
        let col = find(key)?;
        let (_, check) = plan(table, vec![col], pg)?;
        if check.excluded[0] {
            return Err(UNSUPPORTED);
        }
        Some(format!(
            " ORDER BY {} {}",
            ident(key, pg)?,
            if *desc { "DESC" } else { "ASC" }
        ))
    } else {
        None
    };
    let projected = if v.columns.is_empty() {
        columns.clone()
    } else {
        v.columns
            .iter()
            .map(|s| find(s))
            .collect::<Result<Vec<_>>>()?
    };
    let (mut sql, mut data) = plan(table, projected, pg)?;
    if v.count {
        let from = format!(
            "{}{}.{}",
            if pg && table.base { "ONLY " } else { "" },
            ident(&table.schema, pg)?,
            ident(&table.name, pg)?
        );
        sql = if pg {
            format!("SELECT COUNT(*)::text FROM {from}")
        } else {
            format!("SELECT CAST(COUNT(*) AS CHAR CHARACTER SET utf8mb4) FROM {from}")
        };
        data.insert_names.clear();
        data.columns = vec![("COUNT(*)".into(), "bigint".into())];
        data.excluded = vec![false];
    }
    if let Some(filter) = &v.filter {
        let col = find(&filter.field)?;
        let ty = col.1.clone();
        let (_, check) = plan(table, vec![col], pg)?;
        if check.excluded[0] {
            return Err(UNSUPPORTED);
        }
        let arg = if pg {
            format!("($1::text)::{}", types::filter_cast(&ty)?)
        } else if matches!(
            ty.as_str(),
            "bigint" | "int" | "tinyint" | "smallint" | "mediumint"
        ) {
            if let Some(value) = &filter.value
                && value.parse::<i128>().is_err()
            {
                return Err(query::BLOCK);
            }
            "CAST(? AS DECIMAL(20,0))".into()
        } else {
            "?".to_owned()
        };
        sql.push_str(&format!(
            " WHERE {} {}",
            ident(&filter.field, pg)?,
            filter.op
        ));
        if filter.value.is_some() {
            sql.push(' ');
            sql.push_str(&arg);
        }
    }
    if let Some(order) = order {
        sql.push_str(&order);
    }
    let (range, limit) = v.range.fit(v.limit, data.columns.len());
    if !v.explain && (data.wide || data.columns.len() * limit > CELL_BUDGET) {
        return Err("结果过宽，请减少查询字段或降低 LIMIT。");
    }
    if !v.count && !v.explain {
        append_tie_breakers(&mut sql, v, pk, pg)?;
    }
    sql.push_str(&range.clause(limit));
    if v.explain {
        sql.insert_str(
            0,
            if pg {
                "EXPLAIN "
            } else {
                "EXPLAIN FORMAT=JSON "
            },
        );
    }
    data.size = limit;
    Ok((sql, data))
}

impl Link {
    pub(crate) async fn execute(&mut self, plan: Plan) -> Result<Preview> {
        match plan {
            Plan::Table(mut v) => {
                if let Some(db) = v.lookup.take() {
                    v.table = self
                        .resolve_base(Some(&db), &v.table.schema, &v.table.name)
                        .await
                        .map_err(lookup::LookupError::desktop)?;
                }
                self.preview(v.table.clone(), Window::first(v.limit), Some(&v))
                    .await
            }
            Plan::Diagnostic(d) => self.diagnostic(d).await,
            Plan::Report(r) => self.report(*r).await,
            Plan::Numbers(values) => {
                if !(1..=100).contains(&values.len()) {
                    return Err(query::BLOCK);
                }
                // Combine scalar reads in one round trip. SQL contains only generated
                // ordinals and placeholders. Preserve duplicates and statement order.
                let pg = matches!(self, Self::Pg(_));
                let mut sql = (1..=values.len())
                    .map(|i| {
                        let arg = match self {
                            Self::Pg(_) => format!("${i}::bigint"),
                            Self::My(_) => "CAST(? AS SIGNED)".into(),
                            Self::Dm(_) => "CAST(? AS BIGINT)".into(),
                        };
                        format!("SELECT {i} AS seq, {arg} AS val")
                    })
                    .collect::<Vec<_>>()
                    .join(" UNION ALL ");
                sql.push_str(" ORDER BY seq");
                macro_rules! fetch {
                    ($c:expr) => {{
                        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).persistent(!pg);
                        for &n in &values {
                            q = q.bind(n);
                        }
                        q.fetch_all($c)
                            .await
                            .map_err(|_| FAIL)?
                            .into_iter()
                            .map(|r| r.try_get::<i64, _>(1).map_err(|_| FAIL))
                            .collect::<Result<Vec<_>>>()?
                    }};
                }
                let numbers = match self {
                    Self::Dm(c) => {
                        let args = values.iter().map(i64::to_string).collect::<Vec<_>>();
                        let params = args.iter().map(String::as_str).collect::<Vec<_>>();
                        c.rows(&sql, &params)
                            .await?
                            .iter()
                            .map(|row| dm::at(row, 1).parse::<i64>().map_err(|_| FAIL))
                            .collect::<Result<Vec<_>>>()?
                    }
                    Self::Pg(c) => fetch!(c),
                    Self::My(c) => fetch!(c),
                };
                if values != numbers {
                    return Err(FAIL);
                }
                Ok(Preview {
                    table: Table {
                        schema: String::new(),
                        name: String::new(),
                        comment: String::new(),
                        base: false,
                    },
                    steps: vec![],
                    insert_names: Vec::new(),
                    full_name: String::new(),
                    size: numbers.len(),
                    index: 0,
                    more: false,
                    wide: false,
                    order: None,
                    pk: Vec::new(),
                    info: Vec::new(),
                    columns: vec![("result".into(), "BIGINT".into())],
                    excluded: vec![false],
                    nulls: vec![vec![false]; numbers.len()],
                    rows: numbers.into_iter().map(|n| vec![n.to_string()]).collect(),
                })
            }
        }
    }

    async fn preview(
        &mut self,
        table: Table,
        window: Window,
        select: Option<&Select>,
    ) -> Result<Preview> {
        if !table.base {
            return Err(UNSUPPORTED);
        }
        self.read_page(table, window, select).await
    }
    async fn read_page(
        &mut self,
        table: Table,
        window: Window,
        select: Option<&Select>,
    ) -> Result<Preview> {
        if !table.base && select.is_some() {
            return Err(UNSUPPORTED);
        }
        match self {
            Self::Dm(c) => dm::page(c, &table, &window, select).await,
            Self::Pg(c) => {
                let mut tx = c
                    .begin_with("START TRANSACTION READ ONLY")
                    .await
                    .map_err(|e| read_error(&e))?;
                sqlx::query("SET LOCAL search_path = pg_catalog")
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| read_error(&e))?;
                let rows = pg_columns(&mut tx, &table).await?;
                let mut info = details(&rows, true);
                let (cols, pk) = metadata_parts(rows);
                let (sql, mut data) = prepare(&table, cols, true, &pk, &window, select)?;
                if !select.is_some_and(|s| s.explain || s.count) {
                    data.info = data.columns.iter().map(|(n, _)| info.remove(n)).collect();
                }
                rows!(
                    &mut tx,
                    data,
                    sql,
                    window,
                    true,
                    select.is_none(),
                    select
                        .and_then(|v| v.filter.as_ref())
                        .and_then(|f| f.value.as_deref())
                        .into_iter(),
                    select.is_some_and(|v| v.explain)
                );
                tx.rollback().await.map_err(|e| read_error(&e))?;
                Ok(data)
            }
            Self::My(c) => {
                let mut tx = c
                    .begin_with("START TRANSACTION READ ONLY")
                    .await
                    .map_err(|e| read_error(&e))?;
                let rows = my_columns(&mut tx, &table).await?;
                let mut info = details(&rows, false);
                let (cols, pk) = metadata_parts(rows);
                let (sql, mut data) = prepare(&table, cols, false, &pk, &window, select)?;
                if !select.is_some_and(|s| s.explain || s.count) {
                    data.info = data.columns.iter().map(|(n, _)| info.remove(n)).collect();
                }
                rows!(
                    &mut tx,
                    data,
                    sql,
                    window,
                    false,
                    true,
                    select
                        .and_then(|v| v.filter.as_ref())
                        .and_then(|f| f.value.as_deref())
                        .into_iter(),
                    select.is_some_and(|v| v.explain)
                );
                tx.rollback().await.map_err(|e| read_error(&e))?;
                Ok(data)
            }
        }
    }
}

#[cfg(test)]
pub(crate) async fn verify_paging(p: &Profile) -> Result<()> {
    let mut link = crate::adapter::sql_link(p, &p.password()?).await?;
    let page = link.list_in(0, None, false, "visits", "").await?;
    let table = page
        .tables
        .iter()
        .find(|t| t.name == "visits")
        .ok_or(FAIL)?
        .clone();
    let Data::Count(n) = Task::Count(table.clone()).read(&mut link).await? else {
        return Err(FAIL);
    };
    assert_eq!(n, 2);
    let mut w = Window::first(1);
    w.index = 1;
    let last = link.preview(table.clone(), w.clone(), None).await?;
    assert_eq!(last.rows[0][0], "2");
    assert!(!last.more);
    let previous = Window::from_page(&last, true).ok_or(FAIL)?;
    let first = link.preview(table.clone(), previous, None).await?;
    assert_eq!(first.rows[0][0], "1");
    assert!(first.more);
    w = Window::ordered(1, paging::Order::by(&first, 0, Some(true)));
    w.index = 1;
    let desc = link.preview(table.clone(), w.clone(), None).await?;
    assert_eq!(desc.rows[0][0], "1");
    w.index = 2;
    let empty = link.preview(table.clone(), w, None).await?;
    assert!(empty.rows.is_empty() && !empty.more && empty.index == 2);
    assert_eq!(empty.columns, desc.columns);
    let prev = Window::from_page(&empty, true).ok_or(FAIL)?;
    assert_eq!(link.preview(table, prev, None).await?.rows, desc.rows);
    Ok(())
}

#[cfg(test)]
pub(crate) fn loopback_profile(driver: &str) -> Result<Profile> {
    let (port, user, db) = match driver {
        "mysql" => (23306, "fd35", "fd35"),
        "postgres" => (25432, "fd35", "fd35"),
        "dm" => (25236, "SYSDBA", "SYSDBA"),
        _ => return Err(FAIL),
    };
    let mut p = Profile::new(driver);
    p.host = "127.0.0.1".into();
    p.name = driver.into();
    p.user = user.into();
    p.port = port;
    // Disposable test servers can avoid ports reserved by Windows. Resolve
    // the endpoint before binding the test password to it.
    let override_name = match driver {
        "mysql" => Some("FDSHELL_MCP_MYSQL_TEST_PORT"),
        "postgres" => Some("FDSHELL_MCP_PG_TEST_PORT"),
        _ => None,
    };
    if let Some(value) = override_name.and_then(std::env::var_os) {
        p.port = value
            .to_str()
            .and_then(|s| s.parse().ok())
            .filter(|v| *v != 0)
            .ok_or(FAIL)?;
    }
    p.id = p.port.into();
    p.database = db.into();
    p.protect = false;
    p.tls = false;
    let path = std::env::var_os("FDSHELL_DM35").ok_or(FAIL)?;
    let pass = zeroize::Zeroizing::new(std::fs::read_to_string(path).map_err(|_| FAIL)?);
    p.set_password(pass.trim())?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    // Opt in only with a disposable loopback database containing the synthetic
    // visits fixture. Never resolve stored profiles or print server responses.
    #[test]
    #[ignore = "requires isolated local SQL fixture"]
    fn sql_loopback_pages() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let engine = std::env::var("FDSHELL_SQL_FIXTURE")?;
        let db = match engine.as_str() {
            "mysql" => "analytics",
            "postgres" => "postgres",
            _ => return Err("unknown SQL fixture".into()),
        };
        let mut p = Profile::new(&engine);
        p.host = "127.0.0.1".into();
        p.name = "fixture".into();
        p.database = db.into();
        p.user = "demo".into();
        p.port = std::env::var("LOOP_PORT")?.parse()?;
        p.tls = false;
        let password = zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(35), async {
                let start = Instant::now();
                let crate::adapter::Report::Catalog(mut browser) =
                    crate::adapter::run(&p, &password, false, String::new()).await?
                else {
                    return Err(FAIL);
                };
                let open = start.elapsed().as_micros();
                let link = browser.link.as_mut().ok_or(FAIL)?;
                let mut list = Vec::new();
                let mut pages = Vec::new();
                for _ in 0..21 {
                    let t = Instant::now();
                    let tables = link.list(0, None, false, "visits").await?;
                    list.push(t.elapsed().as_micros());
                    let table = tables
                        .tables
                        .iter()
                        .find(|t| t.name == "visits")
                        .ok_or(FAIL)?;
                    let mut window = Window::first(100);
                    for (first, reverse) in [("1", false), ("101", true), ("1", false)] {
                        let t = Instant::now();
                        let page = link.preview(table.clone(), window, None).await?;
                        pages.push(t.elapsed().as_micros());
                        assert_eq!(page.rows.len(), 100);
                        assert_eq!(page.rows[0][0], first);
                        assert_eq!(page.pk, [0]);
                        assert!(page.excluded[6]);
                        window = Window::from_page(&page, reverse).ok_or(FAIL)?;
                    }
                }
                let mut list = list.split_off(1);
                let mut pages = pages.split_off(3);
                list.sort_unstable();
                pages.sort_unstable();
                eprintln!(
                    "PERF {engine} open={open} list p50={} p95={} preview p50={} p95={} us",
                    list[9], list[18], pages[29], pages[56]
                );
                Ok(())
            })
            .await
        })??;
        Ok(())
    }

    #[test]
    #[ignore = "requires isolated loopback fixture with big_table and warehouse tables"]
    fn catalog_scale() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let engine = std::env::var("FDSHELL_SQL_FIXTURE")?;
        let mut p = Profile::new(&engine);
        p.database = match engine.as_str() {
            "mysql" => "analytics",
            "postgres" => "postgres",
            _ => return Err("unexpected fixture".into()),
        }
        .into();
        p.name = "fixture".into();
        p.host = "127.0.0.1".into();
        p.port = std::env::var("LOOP_PORT")?.parse()?;
        p.user = "demo".into();
        p.tls = false;
        let secret = zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(35), async {
                let start = Instant::now();
                let crate::adapter::Report::Catalog(mut b) =
                    crate::adapter::run(&p, &secret, false, String::new()).await?
                else {
                    return Err(FAIL);
                };
                let open = start.elapsed().as_micros();
                let mut discover=p.clone();
                discover.database.clear();
                let crate::adapter::Report::Databases(dir)=crate::adapter::run(&discover,&secret,false,String::new()).await? else{return Err(FAIL);};
                assert!(dir.rows.iter().any(|(name,charset,_)|name==&p.database && !charset.is_empty()));
                let first = &b.page;
                let idx = first
                    .tables
                    .iter()
                    .position(|t| t.name == "big_table")
                    .ok_or(FAIL)?;
                eprintln!(
                    "STATS {engine} open={open} us rows={:?} bytes={:?}",
                    first.stats[idx].rows, first.stats[idx].bytes
                );
                assert!(
                    first.stats[idx].rows.is_some_and(|n| n > 100_000)
                        && first.stats[idx].bytes.is_some_and(|n| n > 1000000)
                );
                for (t, v) in first.tables.iter().zip(&first.stats) {
                    if !t.base || t.name == "partition_parent" {
                        assert_eq!((v.rows,v.bytes),(None,None));
                        assert!(v.fields.is_some_and(|n| n>0));
                    }
                }
                let link = b.link.as_mut().ok_or(FAIL)?;
                let big=first.tables[idx].clone();
                let first_rows=link.preview(big.clone(),Window::first(100),None).await?;
                let huge=std::env::var_os("FDSHELL_100M").is_some();
                let end=if huge {99_999_900} else {999_900};
                for &id in if huge { &[100,9_999_900,99_999_900][..] } else { &[100,999_900][..] } {
                    let mut times=Vec::new();
                    let mut anchor=link.preview(big.clone(),Window::first(100),None).await?;
                    anchor.rows[99][0]=id.to_string();
                    anchor.index=id/100-1;
                    for _ in 0..21 {
                        let now=Instant::now();
                        let page=link.preview(big.clone(),Window::from_page(&anchor,false).ok_or(FAIL)?,None).await?;
                        times.push(now.elapsed().as_micros());
                        assert_eq!(page.rows[0][0],(id+1).to_string());
                        assert_eq!(page.rows[99][0],(id+100).to_string());
                        let back=link.preview(big.clone(),Window::from_page(&page,true).ok_or(FAIL)?,None).await?;
                        assert_eq!(back.rows[99][0],id.to_string());
                    }
                    times.remove(0);
                    times.sort_unstable();
                    eprintln!("STATS {engine} seek after={id} p50={} p95={} us",times[9],times[18]);
                }
                assert_eq!(first_rows.pk,[0]);
                let test=link.list(0,None,false,"compound_seek").await?;
                let table=test.tables.first().ok_or(FAIL)?.clone();
                let a=link.preview(table.clone(),Window::first(100),None).await?;
                assert_eq!(a.pk,[1,0]);
                let b=link.preview(table.clone(),Window::from_page(&a,false).ok_or(FAIL)?,None).await?;
                assert_eq!(b.rows[0],["101","0"]);
                assert_eq!(b.rows[9],["0","1"]);
                let c=link.preview(table,Window::from_page(&b,true).ok_or(FAIL)?,None).await?;
                assert_eq!(a.rows,c.rows);
                match link {
                    Link::Dm(_)=>return Err(FAIL),Link::Pg(conn)=>{
                        let explain=sqlx::query_scalar::<_,String>("EXPLAIN SELECT pg_catalog.left(id::text,257) FROM public.big_table WHERE (id) > (($1::text)::int8) ORDER BY id ASC LIMIT 101").bind(end.to_string()).fetch_all(&mut *conn).await.map_err(|_|FAIL)?.join(" ");
                        eprintln!("STATS pg plan {explain}");
                        assert!(explain.contains("Index Cond"));
                    }
                    Link::My(conn)=>{
                        let explain=sqlx::query_scalar::<_,String>("EXPLAIN FORMAT=JSON SELECT LEFT(CAST(id AS CHAR CHARACTER SET utf8mb4),257) FROM analytics.big_table WHERE (id > CAST(? AS DECIMAL(20,0))) ORDER BY id ASC LIMIT 101").bind(end.to_string()).fetch_one(&mut *conn).await.map_err(|_|FAIL)?;
                        eprintln!("STATS mysql plan {}",explain.replace('\n',""));
                        assert!(explain.contains("range"));
                    }
                }
                let mut samples = Vec::new();
                let anchor = |t: &Table| Some((t.schema.clone(), t.name.clone()));
                for _ in 0..21 {
                    let now = Instant::now();
                    let a = link.list(0, None, false, "").await?;
                    samples.push(now.elapsed().as_micros());
                    assert!(a.more && a.tables.len() == 100);
                    let next = link
                        .list(1, anchor(a.tables.last().ok_or(FAIL)?), false, "")
                        .await?;
                    let back = link.list(0, anchor(&next.tables[0]), true, "").await?;
                    assert!(a.tables == back.tables && a.stats == back.stats);
                }
                samples.remove(0);
                samples.sort_unstable();
                assert_eq!(first.stats[idx].fields,Some(1));
                assert_eq!(first.stats[idx].primary.as_deref(),Some("id"));
                let one = link.list(0, None, false, "big_table").await?;
                assert_eq!(one.tables.len(), 1);
                assert_eq!(one.stats[0], first.stats[idx]);
                eprintln!(
                    "STATS {engine} 100 names+stats p50={} p95={} us",
                    samples[9], samples[18]
                );
                Ok(())
            })
            .await
        })??;
        Ok(())
    }

    fn browser() -> Browser {
        Browser::from_page(
            List {
                tables: vec![t()],
                stats: vec![Estimate::default()],
                index: 0,
                more: false,
            },
            None,
            &Profile::new("postgres"),
            0,
        )
    }
    #[test]
    fn reload_guards_each_kind_of_edit_and_keeps_drafts_on_cancel() -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| FAIL)?;
        let ctx = egui::Context::default();
        for mode in 0..3 {
            let mut b = browser();
            b.target.protect = false;
            let p = b.target.clone();
            b.display(Preview::fixture());
            let slot = b.slot().ok_or(FAIL)?;
            match mode {
                0 => b.append_row(&p)?,
                1 => {
                    b.edit_cell(&p, 0, 0)?;
                    b.editor.as_mut().ok_or(FAIL)?.value = "100".into();
                }
                _ => {
                    b.actions.rows.insert(0);
                    b.stage_delete(&p)?;
                }
            }
            b.browse(&p, Request::Reload, &rt, &ctx);
            assert_eq!(b.reload_prompt, Some(slot));
            assert!(b.dirty() && !b.loading());
            b.reload_prompt = None;
            b.browse(&p, Request::ConfirmReload(slot), &rt, &ctx);
            assert!(b.dirty() && !b.loading());
            b.browse(&p, Request::Reload, &rt, &ctx);
            b.browse(&p, Request::ConfirmReload(slot), &rt, &ctx);
            assert!(b.loading() && b.dirty());
            b.stop();
            assert!(b.dirty());
            b.browse(&p, Request::Reload, &rt, &ctx);
            b.focus(None);
            assert!(b.reload_prompt.is_none() && b.dirty_slot(slot));
        }
        Ok(())
    }
    #[test]
    fn staged_deletions_follow_their_table() -> Result<()> {
        let mut b = browser();
        b.target.protect = false;
        let p = b.target.clone();
        b.display(Preview::fixture());
        let slot = b.slot().ok_or(FAIL)?;
        b.actions.rows.extend([2, 8]);
        b.stage_delete(&p)?;
        assert!(b.dirty() && !b.saving());
        b.display(values("other")?);
        assert!(b.has_changes() && b.dirty_slot(slot) && !b.dirty());
        b.focus(Some(slot));
        assert_eq!(b.editor.as_ref().ok_or(FAIL)?.removed.len(), 2);
        b.actions.rows.extend([2, 8]);
        b.stage_delete(&p)?;
        assert!(!b.has_changes());
        Ok(())
    }
    #[test]
    fn edits_belong_to_one_table_and_do_not_block_navigation() -> Result<()> {
        let mut b = browser();
        b.target.protect = false;
        let p = b.target.clone();
        b.display(Preview::fixture());
        let slot = b.slot().ok_or(FAIL)?;
        b.edit_cell(&p, 0, 0)?;
        assert!(b.available() && !b.has_changes());
        b.editor.as_mut().ok_or(FAIL)?.value = "100".into();
        b.edit_cell(&p, 1, 1)?;
        assert!(b.available() && b.dirty());
        b.focus(None);
        assert!(b.has_changes() && b.dirty_slot(slot) && !b.dirty());
        b.display(values("other")?);
        assert!(!b.dirty() && b.editor.is_none());
        b.focus(Some(slot));
        b.edit_cell(&p, 0, 0)?;
        let e = b.editor.as_mut().ok_or(FAIL)?;
        assert_eq!(e.value, "100");
        e.value = "0".into();
        assert!(!b.has_changes());
        b.focus(None);
        b.focus(Some(slot));
        assert!(b.editor.is_none());
        Ok(())
    }

    #[test]
    fn query_filter_scans_loaded_rows_before_pagination() -> Result<()> {
        let mut data = values("public")?;
        data.rows = (0..200)
            .map(|i| {
                vec![
                    i.to_string(),
                    if i % 2 == 0 {
                        "Web".into()
                    } else {
                        "移动".into()
                    },
                ]
            })
            .collect();
        let mut view = query::Results::new(&data);
        view.page = 3;
        view.filter(&data, "web", Some(1));
        assert_eq!((view.page, view.rows.len(), view.rows[99]), (0, 100, 198));
        view.page = 1;
        view.filter(&data, "web", Some(1));
        assert_eq!(view.page, 1);
        view.filter(&data, "web", Some(0));
        assert!(view.rows.is_empty() && view.page == 0);
        view.filter(&data, "移动", None);
        assert_eq!(view.rows[99], 199);
        Ok(())
    }
    #[test]
    fn projected_query_uses_metadata_and_quotes_sort_keys() -> Result<()> {
        let t = Table {
            schema: "public".into(),
            name: "metrics".into(),
            comment: String::new(),
            base: true,
        };
        let cols = vec![
            (
                "id".into(),
                "int4".into(),
                "pg_catalog".into(),
                "NEVER".into(),
            ),
            (
                "x\";--".into(),
                "text".into(),
                "pg_catalog".into(),
                "NEVER".into(),
            ),
            (
                "body".into(),
                "bytea".into(),
                "pg_catalog".into(),
                "NEVER".into(),
            ),
        ];
        let mut v = Select {
            lookup: None,
            explain: false,
            count: false,
            filter: None,
            table: t.clone(),
            columns: vec!["id".into()],
            order: Some(("x\";--".into(), true)),
            limit: 4,
            range: query::read::Range::fixed(4),
        };
        let build = |q: &Select| prepare(&t, cols.clone(), true, &[], &Window::first(4), Some(q));
        let (sql, data) = build(&v)?;
        assert_eq!(data.columns.len(), 1);
        assert!(sql.ends_with(" ORDER BY \"x\"\";--\" DESC LIMIT 4"));
        v.order = Some(("body".into(), true));
        assert!(build(&v).is_ok());
        v.order = None;
        v.columns.push("missing".into());
        assert!(build(&v).is_err());
        Ok(())
    }
    fn values(schema: &str) -> Result<Preview> {
        let mut table = t();
        table.schema = schema.into();
        let (_, mut v) = plan(
            &table,
            vec![(
                "id".into(),
                "int4".into(),
                "pg_catalog".into(),
                "NEVER".into(),
            )],
            true,
        )?;
        v.rows.push(vec!["42".into()]);
        Ok(v)
    }
    #[test]
    fn page_replacement_invalidates_even_same_length_results() -> Result<()> {
        let mut b = browser();
        b.display(values("a")?);
        b.matches.update("42", Some(0), |v| v.push(0));
        let mut next = values("a")?;
        next.rows[0][0] = "43".into();
        b.display(next);
        assert!(b.matches.update("42", Some(0), |_| {}));
        assert!(b.matches.indices().is_empty());
        Ok(())
    }
    #[test]
    fn table_navigation_preserves_page_and_filters_per_schema() -> Result<()> {
        let mut b = browser();
        let mut first = values("a")?;
        first.index = 4;
        b.display(first);
        b.search = "42".into();
        b.field = Some(0);
        b.ms = 18;
        b.focus(None);
        assert!(b.preview.is_none() && b.search.is_empty() && b.field.is_none());
        b.display(values("b")?);
        assert_eq!(b.slot(), Some(2));
        assert_eq!(b.title(1, false), "a.name");
        assert_eq!(b.title(2, true), "name");
        b.focus(Some(1));
        assert_eq!(b.preview.as_ref().map(|v| v.index), Some(4));
        assert_eq!((b.field, b.search.as_str(), b.ms), (Some(0), "42", 18));
        b.focus(Some(93));
        assert_eq!(b.slot(), Some(1));
        b.close(2);
        assert!(b.table(2).is_none());
        b.close(1);
        assert!(b.preview.is_none() && b.parked.is_empty());
        Ok(())
    }
    #[test]
    fn transfer_invalidates_parked_results_without_changing_focus() -> Result<()> {
        let mut b = browser();
        b.display(values("test")?);
        b.display(values("alt")?);
        b.invalidate_tables(&[]);
        assert_eq!(b.slot(), Some(2));
        assert_eq!(b.invalidated.len(), 2);
        b.close(2);
        assert_eq!(b.invalidated.len(), 1);
        b.display(values("test")?);
        assert!(b.invalidated.is_empty());
        Ok(())
    }
    #[test]
    fn refresh_does_not_duplicate_or_overwrite_another_schema() -> Result<()> {
        let mut b = browser();
        b.display(values("test")?);
        b.search = "a".into();
        b.display(values("alt")?);
        b.search = "b".into();
        let mut data = values("test")?;
        data.table.comment = "updated".into();
        b.display(data);
        assert_eq!(b.slot(), Some(1));
        assert_eq!(b.parked.len(), 1);
        assert_eq!(b.search, "a");
        b.focus(Some(2));
        assert_eq!(b.search, "b");
        let mut second = values("alt")?;
        second.columns[0].0 = "another".into();
        b.display(second);
        assert!(b.search.is_empty());
        Ok(())
    }
    #[test]
    fn many_tables_keep_independent_slots_and_values() -> Result<()> {
        let mut b = browser();
        for i in 0..128 {
            let mut v = values(&format!("db{i}"))?;
            v.rows = vec![vec![i.to_string(), "中文".into()]; 600];
            b.display(v);
        }
        assert_eq!(b.parked.len(), 127);
        b.focus(Some(1));
        let v = b.preview.as_ref().ok_or(FAIL)?;
        assert_eq!(v.rows[599], ["0", "中文"]);
        b.close(1);
        b.display(values("db0")?);
        assert_eq!(b.slot(), Some(129));
        assert!(b.table(1).is_none());
        Ok(())
    }
    fn t() -> Table {
        Table {
            schema: "test".into(),
            name: "name".into(),
            comment: String::new(),
            base: true,
        }
    }
    #[test]
    fn stable_window_requires_unchanged_integer_primary_key() -> Result<()> {
        for pg in [true, false] {
            let ty = if pg { "int8" } else { "bigint" };
            let make = || {
                plan(
                    &t(),
                    vec![("id".into(), ty.into(), "pg_catalog".into(), "NEVER".into())],
                    pg,
                )
            };
            let (mut sql, mut data) = make()?;
            Window::first(10).sql(&mut sql, &mut data, &["id".into()], pg)?;
            assert!(sql.ends_with("ASC LIMIT 11"));
            data.rows.push(vec!["9223372036854775806".into()]);
            data.more = true;
            assert!(Window::from_page(&data, true).is_none());
            let next = Window::from_page(&data, false).ok_or(FAIL)?;
            let (mut sql, mut page) = make()?;
            assert!(next.sql(&mut sql, &mut page, &[], pg).is_err());
            next.sql(&mut sql, &mut page, &["id".into()], pg)?;
            assert!(!sql.contains("922337") && sql.contains(if pg { "$1" } else { "?" }));
            next.finish(&mut page)?;
            assert!(page.rows.is_empty() && !page.more);
            page.rows.push(vec!["9223372036854775807".into()]);
            let prev = Window::from_page(&page, true).ok_or(FAIL)?;
            let (mut sql, mut before) = make()?;
            prev.sql(&mut sql, &mut before, &["id".into()], pg)?;
            assert!(sql.ends_with("DESC LIMIT 11"));
            assert!(
                Window::first(9999)
                    .sql(&mut sql, &mut before, &[], pg)
                    .is_err()
            );
            data.rows[0][0] = "1 OR 2".into();
            assert!(Window::from_page(&data, false).is_none());
        }
        Ok(())
    }
    #[test]
    fn uuid_and_incomplete_composite_keys() -> Result<()> {
        let make = || {
            plan(
                &t(),
                vec![(
                    "key".into(),
                    "uuid".into(),
                    "pg_catalog".into(),
                    "NEVER".into(),
                )],
                true,
            )
        };
        let (mut sql, mut page) = make()?;
        Window::first(10).sql(&mut sql, &mut page, &["key".into(), "hidden".into()], true)?;
        assert!(page.pk.is_empty());
        let (mut sql, mut page) = make()?;
        Window::first(10).sql(&mut sql, &mut page, &["key".into()], true)?;
        page.rows
            .push(vec!["ffffffff-ffff-ffff-ffff-ffffffffffff".into()]);
        page.more = true;
        let next = Window::from_page(&page, false).ok_or(FAIL)?;
        let (mut sql, mut result) = make()?;
        next.sql(&mut sql, &mut result, &["key".into()], true)?;
        assert!(sql.contains("::uuid") && !sql.contains("ffffffff") && !sql.contains("OFFSET"));
        page.rows[0][0] = "bad".into();
        assert!(Window::from_page(&page, false).is_none());
        Ok(())
    }
    #[test]
    fn bounds_and_order() -> Result<()> {
        let list = metadata(
            (0..101)
                .rev()
                .map(|i| {
                    (
                        "schema".into(),
                        i.to_string(),
                        "x".repeat(900),
                        "VIEW".into(),
                        None,
                        None,
                        Some("4".into()),
                        None,
                    )
                })
                .collect(),
            true,
            true,
            1,
        )?;
        assert_eq!(list.tables.len(), 100);
        assert_eq!(list.tables[0].name, "1");
        assert_eq!(list.stats[0].fields, Some(4));
        assert!(list.more && list.tables[0].comment.len() == 256 && !list.tables[0].base);
        assert_eq!(cell(Some("文".repeat(300))).chars().count(), 257);
        assert_eq!(cell(Some("🙂".repeat(256))), "🙂".repeat(256));
        assert_eq!(cell(Some("🙂".repeat(257))), "🙂".repeat(256) + "…");
        assert_eq!(cell(Some("a".repeat(257))), "a".repeat(256) + "…");
        Ok(())
    }
    #[test]
    fn only_quoted_identifiers_and_allowlisted_types() -> Result<()> {
        let mut t = t();
        t.name = "O\"dd.table".into();
        let mut cols = vec![
            (
                "a\"b".into(),
                "text".into(),
                "pg_catalog".into(),
                "NEVER".into()
            );
            25
        ];
        cols[0].2 = "custom".into();
        cols[1].1 = "bytea".into();
        let (sql, data) = plan(&t, cols, true)?;
        assert!(!data.wide && data.columns.len() == 25);
        assert_eq!(page_sizes(48), [300, 500, 1000]);
        assert_eq!(page_sizes(96), [150, 300, 500]);
        assert!(sql.starts_with("SELECT '…'::text,pg_catalog.left(\"a\"\"b\""));
        assert!(sql.ends_with("FROM ONLY \"test\".\"O\"\"dd.table\""));
        t.name = "my\u{60}table".into();
        let (sql, _) = plan(
            &t,
            vec![("x".into(), "int".into(), "test".into(), "".into())],
            false,
        )?;
        assert!(sql.contains("\u{60}my\u{60}\u{60}table\u{60}"));
        assert!(ident("bad\n", false).is_err());
        t.base = false;
        assert!(plan(&t, Vec::new(), true).is_err());
        Ok(())
    }
}

pub(crate) mod manage;
