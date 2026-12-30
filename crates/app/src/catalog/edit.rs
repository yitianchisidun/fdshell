//! Transactional cell updates with key and old-value guards.
use super::*;
use sqlx::AssertSqlSafe;
pub(crate) const INVALID: &str = "只能修改有主键的普通表中的完整字段。";
pub(crate) const CONFLICT: &str = "数据或表结构已变化，请刷新后再试。";
pub(crate) const REJECTED: &str = "保存失败，请检查字段类型、约束和写入权限。";
pub(crate) const UNKNOWN: &str = "连接中断，保存结果未知。请重新连接并核对数据。";

mod dameng;
mod insert;
use insert::Inserts;
type SavedRows = Vec<(usize, Vec<Option<String>>)>;
type Changes = std::collections::BTreeMap<(usize, usize), Option<String>>;
pub(crate) struct Editor {
    pub added: usize,
    pub reveal: bool,
    pub tab: Option<bool>,
    pub explicit_null: bool,
    pub removed: std::collections::BTreeSet<usize>,
    other: Changes,
    originals: Changes,
    patch: Patch,
    pub value: String,
    pub null: bool,
    pub focus: bool,
    pub inline: bool,
    pub error: Option<&'static str>,
    pending: Option<crate::task::Task<(Link, Result<SavedRows>)>>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Patch {
    table: Table,
    row: usize,
    col: usize,
    field: (String, String),
    keys: Vec<(String, String, String)>,
    old: Option<String>,
}

fn write_error(err: sqlx::Error) -> &'static str {
    if matches!(mysql_code(&err), Some(1142 | 1143 | 1044))
        || err
            .as_database_error()
            .is_some_and(|d| d.code().as_deref() == Some("42501"))
    {
        return "当前账号没有修改该表或字段的权限。";
    }
    if err
        .as_database_error()
        .is_some_and(|e| e.is_unique_violation())
    {
        "主键或唯一值已存在。"
    } else {
        REJECTED
    }
}
impl Patch {
    fn primary(&self) -> bool {
        self.keys.iter().any(|(n, _, _)| n == &self.field.0)
    }
    pub(super) fn new(v: &Preview, row: usize, col: usize) -> Result<Self> {
        Self::from_value(v, row, col, None)
    }
    fn grid(
        v: &Preview,
        row: usize,
        col: usize,
        original: Option<&Option<String>>,
        added: usize,
    ) -> Result<Self> {
        if row < v.rows.len() {
            return Self::from_value(v, row, col, original);
        }
        if !v.table.base || row - v.rows.len() >= added || v.excluded.get(col) != Some(&false) {
            return Err(INVALID);
        }
        Ok(Self {
            table: v.table.clone(),
            row,
            col,
            field: v.columns[col].clone(),
            keys: vec![],
            // As an insert baseline this never enters WHERE. Unchanged values
            // remain omitted, preserving database defaults and sequences.
            old: v
                .info
                .get(col)
                .and_then(Option::as_ref)
                .and_then(|i| i.initial())
                .map(str::to_owned),
        })
    }
    fn from_value(
        v: &Preview,
        row: usize,
        col: usize,
        original: Option<&Option<String>>,
    ) -> Result<Self> {
        let values = v.rows.get(row).ok_or(INVALID)?;
        let value = values.get(col).ok_or(INVALID)?;
        if !v.has_row_key(row)
            || v.excluded[col]
            || (original.is_none() && value.chars().count() > 256)
        {
            return Err(INVALID);
        }
        let keys =
            v.pk.iter()
                .map(|&i| {
                    let (name, ty) = &v.columns[i];
                    (name.clone(), ty.clone(), values[i].clone())
                })
                .collect();
        Ok(Self {
            table: v.table.clone(),
            row,
            col,
            field: v.columns[col].clone(),
            keys,
            old: original
                .cloned()
                .unwrap_or_else(|| (!v.nulls[row][col]).then(|| value.clone())),
        })
    }

    // Recheck the primary key under the table lock. Only scalar types
    // allowlisted by plan() can reach the statement builder.
    fn check(&self, rows: Vec<ColumnMeta>, pg: bool) -> Result<()> {
        let (cols, pk) = metadata_parts(rows);
        let (_, current) = prepare(&self.table, cols, pg, &pk, &Window::first(1), None)?;
        self.check_current(&current)
    }

    fn check_current(&self, current: &Preview) -> Result<()> {
        if current.columns.get(self.col) != Some(&self.field)
            || current.excluded[self.col]
            || !current
                .pk
                .iter()
                .map(|&i| &current.columns[i])
                .map(|(n, t)| (n, t))
                .eq(self.keys.iter().map(|(n, t, _)| (n, t)))
        {
            return Err(CONFLICT);
        }
        Ok(())
    }

    pub(super) async fn write(&self, link: &mut Link, value: Option<&str>) -> Result<()> {
        write_changes(
            link,
            &[(self.clone(), value.map(str::to_owned))],
            None,
            None,
            None,
        )
        .await
        .map(|_| ())
    }
}
type Change = (Patch, Option<String>);

fn validate_changes(
    changes: &[Change],
    rows: Vec<ColumnMeta>,
    pg: bool,
    expected: Option<&[(String, String)]>,
) -> Result<Option<String>> {
    let (cols, pk) = metadata_parts(rows);
    let (_, v) = prepare(&changes[0].0.table, cols, pg, &pk, &Window::first(1), None)?;
    for (patch, _) in changes {
        patch.check_current(&v)?;
    }
    // Return exactly the visible, bounded columns, including server-managed timestamps.
    let Some(expected) = expected else {
        return Ok(None);
    };
    if expected != v.columns {
        return Err(CONFLICT);
    }
    let parts = v
        .columns
        .iter()
        .zip(v.excluded)
        .map(|((name, ty), excluded)| {
            let id = ident(name, pg)?;
            if changes.iter().any(|(patch, new)| {
                patch.field.0 == *name
                    && (matches!(patch.field.1.as_str(), "json" | "jsonb")
                        || new.as_ref().is_some_and(|s| s.len() > 256))
            }) {
                Ok(if pg {
                    format!("pg_catalog.left({id}::pg_catalog.text,1048577)")
                } else {
                    format!("LEFT({},1048577)", types::mysql_text(&id, ty))
                })
            } else {
                Ok(projected_cell(&id, ty, pg, !excluded))
            }
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some(parts.join(",")))
}

// Bind new values, original keys, then original values. One UPDATE per row
// lets composite keys change without invalid intermediate keys.
struct RowUpdate {
    args: Vec<Option<String>>,
    set: String,
    keys: String,
    guard: String,
    read: String,
}
fn row_sql(row: &[Change], pg: bool) -> Result<RowUpdate> {
    let keys = &row[0].0.keys;
    let mut args = Vec::with_capacity(row.len());
    let mut set = Vec::new();
    let mut guard = Vec::new();
    let mut read = Vec::new();
    for (i, (patch, value)) in row.iter().enumerate() {
        let col = ident(&patch.field.0, pg)?;
        let ty = patch.field.1.as_str();
        let bind = manage::transfer::wire::parameter(ty, pg, value.clone(), &mut args)?;
        set.push(format!("{col}={bind}"));
        if pg {
            guard.push(format!(
                "{col}::text COLLATE \"C\" IS NOT DISTINCT FROM ${}::text",
                row.len() + keys.len() + i + 1
            ));
            read.push(format!("{col}::text"));
        } else {
            let text = types::mysql_text(&col, ty);
            guard.push(format!("BINARY {text} <=> BINARY ?"));
            read.push(format!("LEFT({text},257)"));
        }
    }
    let keys = keys
        .iter()
        .enumerate()
        .map(|(i, (name, ty, _))| {
            let col = ident(name, pg)?;
            Ok(if pg {
                format!("{col}=(${}::text)::{ty}", row.len() + i + 1)
            } else {
                format!("{col}={}", crate::catalog::paging::key_param(ty))
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(RowUpdate {
        args,
        set: set.join(", "),
        keys: keys.join(" AND "),
        guard: guard.join(" AND "),
        read: read.join(", "),
    })
}

async fn write_changes(
    link: &mut Link,
    changes: &[Change],
    expected: Option<&[(String, String)]>,
    delete: Option<&actions::Delete>,
    inserts: Option<&Inserts>,
) -> Result<SavedRows> {
    let mut saved = Vec::new();
    let table = changes
        .first()
        .map(|c| &c.0.table)
        .or_else(|| delete.map(|d| &d.key.table))
        .or_else(|| inserts.map(|i| &i.table))
        .ok_or(INVALID)?;
    if changes
        .iter()
        .any(|(p, v)| &p.table != table || (p.primary() && v.is_none()))
    {
        return Err(INVALID);
    }
    let pg = matches!(link, Link::Pg(_));
    let source = format!("{}.{}", ident(&table.schema, pg)?, ident(&table.name, pg)?);
    macro_rules! bind_row {
        ($q:expr,$row:ident,$set:ident) => {{
            let mut q = $q;
            for new in &$set.args {
                q = q.bind(new.as_deref());
            }
            for (_, _, key) in &$row[0].0.keys {
                q = q.bind(key);
            }
            for (patch, _) in $row {
                q = q.bind(patch.old.as_deref());
            }
            q
        }};
    }
    macro_rules! verify {
        ($record:ident,$row:ident,$tx:ident) => {
            for (i, (patch, value)) in $row.iter().enumerate() {
                let i = if expected.is_some() { patch.col } else { i };
                let actual = $record.try_get::<Option<String>, _>(i).map_err(|_|REJECTED)?;
                if types::same_value(&patch.field.1,actual.as_deref(),value.as_deref()){continue;}
                // Compare the server's own JSON representation, without rounding numbers in the client.
                let ty=patch.field.1.as_str();
                let normalize=types::canonical(ty,pg).ok_or(REJECTED)?;
                if matches!(ty,"timetz"|"timestamptz"|"interval") && value.as_deref().is_some_and(|v|v.split_once('.').is_some_and(|(_,s)|s.bytes().take_while(u8::is_ascii_digit).skip(6).any(|b|b!=b'0'))){
                    return Err(REJECTED);
                }
                let canonical: Option<String> = sqlx::query_scalar(AssertSqlSafe(normalize))
                    .bind(value.as_deref()).fetch_one(&mut *$tx).await.map_err(write_error)?;
                if actual != canonical {return Err(REJECTED);}
            }
            if let Some(cols) = expected {
                let data = (0..cols.len())
                    .map(|i| {
                        $record
                            .try_get::<Option<String>, _>(i)
                            .map_err(|_| REJECTED)
                    })
                    .collect::<Result<Vec<_>>>()?;
                saved.push(($row[0].0.row, data));
            }
        };
    }
    // Deletes and edits share the same locks, metadata snapshot and commit.
    macro_rules! prepare_batch {
        ($tx:ident,$cols:ident) => {{
            let columns = $cols(&mut $tx, table).await?;
            let fields = if let Some(i) = inserts {
                i.checked(table, columns.clone(), pg, expected.ok_or(CONFLICT)?)?
            } else {
                Vec::new()
            };
            let full = if changes.is_empty() {
                None
            } else {
                validate_changes(changes, columns.clone(), pg, expected)?
            };
            if let Some(del) = delete {
                if &del.key.table != table {
                    return Err(CONFLICT);
                }
                del.checked(columns, pg)?;
                for batch in del.batches(&source, pg) {
                    let (sql, args, count) = batch?;
                    let mut q = sqlx::query(AssertSqlSafe(sql));
                    for arg in args {
                        q = q.bind(arg);
                    }
                    if q.execute(&mut *$tx)
                        .await
                        .map_err(actions::delete_error)?
                        .rows_affected()
                        != count
                    {
                        return Err(CONFLICT);
                    }
                }
            }
            (full, fields)
        }};
    }
    macro_rules! append {
        ($tx:ident,$fields:ident) => {
            if let Some(i) = inserts {
                for batch in i.statements(&$fields, pg) {
                    let (sql, args, n) = batch?;
                    let mut q = sqlx::query(AssertSqlSafe(sql));
                    for value in args {
                        q = q.bind(value);
                    }
                    if q.execute(&mut *$tx)
                        .await
                        .map_err(write_error)?
                        .rows_affected()
                        != n
                    {
                        return Err(CONFLICT);
                    }
                }
            }
        };
    }
    let rows = changes.chunk_by(|a, b| a.0.row == b.0.row);
    match link {
        Link::Dm(c) => dameng::write(c, table, changes, expected, delete, inserts).await,
        Link::Pg(c) => {
            let mut tx = c.begin().await.map_err(|_| REJECTED)?;
            sqlx::query("SET LOCAL search_path = pg_catalog")
                .execute(&mut *tx)
                .await
                .map_err(|_| REJECTED)?;
            sqlx::query(AssertSqlSafe(format!(
                "LOCK TABLE ONLY {source} IN ROW EXCLUSIVE MODE"
            )))
            .execute(&mut *tx)
            .await
            .map_err(|_| REJECTED)?;
            let (full, fields) = prepare_batch!(tx, pg_columns);
            for row in rows {
                let s = row_sql(row, true)?;
                let sql = format!(
                    "UPDATE ONLY {source} SET {} WHERE {} AND {} RETURNING {}",
                    s.set,
                    s.keys,
                    s.guard,
                    full.as_ref().unwrap_or(&s.read)
                );
                let record = bind_row!(sqlx::query(AssertSqlSafe(sql)), row, s)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(write_error)?
                    .ok_or(CONFLICT)?;
                verify!(record, row, tx);
            }
            append!(tx, fields);
            tx.commit().await.map_err(|_| UNKNOWN)?;
            Ok(saved)
        }
        Link::My(c) => {
            let mut tx = c.begin().await.map_err(|_| REJECTED)?;
            sqlx::query(AssertSqlSafe(format!("SELECT 1 FROM {source} LIMIT 0")))
                .execute(&mut *tx)
                .await
                .map_err(|_| REJECTED)?;
            let transactional=sqlx::query_scalar::<_,i64>("SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? AND ENGINE='InnoDB'")
                .bind(&table.name).fetch_one(&mut *tx).await.map_err(|_|REJECTED)?;
            if transactional != 1 {
                return Err("仅支持编辑 InnoDB 表。");
            }
            let (full, fields) = prepare_batch!(tx, my_columns);
            for row in rows {
                let s = row_sql(row, false)?;
                let sql = format!(
                    "UPDATE {source} SET {} WHERE {} AND {}",
                    s.set, s.keys, s.guard
                );
                let changed = bind_row!(sqlx::query(AssertSqlSafe(sql)), row, s)
                    .execute(&mut *tx)
                    .await
                    .map_err(write_error)?;
                if changed.rows_affected() != 1 {
                    return Err(CONFLICT);
                }
                let mut q = sqlx::query(AssertSqlSafe(format!(
                    "SELECT {} FROM {source} WHERE {}",
                    full.as_ref().unwrap_or(&s.read),
                    s.keys
                )));
                for (name, _, key) in &row[0].0.keys {
                    let new = row
                        .iter()
                        .find(|(patch, _)| patch.field.0 == *name)
                        .and_then(|(_, value)| value.as_deref());
                    q = q.bind(new.unwrap_or(key));
                }
                let record = q.fetch_one(&mut *tx).await.map_err(write_error)?;
                verify!(record, row, tx);
            }
            append!(tx, fields);
            tx.commit().await.map_err(|_| UNKNOWN)?;
            Ok(saved)
        }
    }
}

// Restrict MCP to the declared key types. A numeric-looking value does not
// establish that its column is an integer (it could be a string or a float).
fn mcp_key_type(ty: &str) -> bool {
    matches!(
        ty,
        "int2"
            | "int4"
            | "int8"
            | "tinyint"
            | "smallint"
            | "mediumint"
            | "int"
            | "integer"
            | "bigint"
            | "uuid"
    )
}

#[test]
fn mcp_keys_are_checked_by_declared_type() {
    for ty in [
        "int2",
        "int4",
        "int8",
        "uuid",
        "integer",
        "bigint",
        "tinyint",
        "mediumint",
        "smallint",
        "int",
    ] {
        assert!(mcp_key_type(ty));
    }
    for ty in ["varchar", "float", "numeric", "date", "clob", "bit", ""] {
        assert!(!mcp_key_type(ty));
    }
}

/// Resolve the entire primary key and the writable field on the target connection.
pub(crate) async fn update_one(
    link: &mut Link,
    table: Table,
    key: (&str, &str),
    field: &str,
    expected: &str,
    value: &str,
) -> Result<()> {
    let v = link.preview(table, Window::first(1), None).await?;
    let [id] = v.pk.as_slice() else {
        return Err(INVALID);
    };
    let (name, ty) = &v.columns[*id];
    if !mcp_key_type(ty)
        || name != key.0
        || name == field
        || key.1.is_empty()
        || key.1.len() > 36
        || expected.chars().count() > 256
        || value.chars().count() > 256
        || expected == value
    {
        return Err(INVALID);
    }
    if ty == "uuid" {
        if key.1.len() != 36
            || !key.1.bytes().enumerate().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c == b'-'
                } else {
                    c.is_ascii_hexdigit()
                }
            })
        {
            return Err(INVALID);
        }
    } else if key.1.parse::<i64>().is_err() && key.1.parse::<u64>().is_err() {
        return Err(INVALID);
    }
    let col = v
        .columns
        .iter()
        .position(|c| c.0 == field)
        .ok_or(dm::COLUMN)?;
    if v.excluded[col] {
        return Err(INVALID);
    }
    let patch = Patch {
        table: v.table,
        row: 0,
        col,
        field: v.columns[col].clone(),
        keys: vec![(name.clone(), ty.clone(), key.1.into())],
        old: Some(expected.into()),
    };
    patch.write(link, Some(value)).await
}
mod expanded;
pub(crate) use expanded::{Expanded, FieldNote, Scratch, TOO_BIG, VALUE_LIMIT};
impl Editor {
    pub fn revert_current(&mut self) -> bool {
        self.inline = false;
        self.explicit_null = false;
        self.value = self.patch.old.clone().unwrap_or_default();
        self.null = self.patch.old.is_none();
        self.added == 0 && self.other.is_empty() && self.removed.is_empty()
    }
    pub fn dirty(&self) -> bool {
        self.added > 0 || self.changed() || !self.other.is_empty() || !self.removed.is_empty()
    }
    pub(crate) fn pending_cell(&self, row: usize, col: usize) -> Option<Option<&str>> {
        if (row, col) == self.position() && self.changed() {
            return Some((!self.null).then_some(self.value.as_str()));
        }
        self.other.get(&(row, col)).map(|v| v.as_deref())
    }
    pub fn staged(&self, row: usize, col: usize) -> Option<&str> {
        self.pending_cell(row, col).map(|v| v.unwrap_or("NULL"))
    }
    fn collect(&self) -> Changes {
        let mut changes = self.other.clone();
        if self.changed() {
            changes.insert(self.position(), (!self.null).then(|| self.value.clone()));
        }
        changes
    }
    pub fn position(&self) -> (usize, usize) {
        (self.patch.row, self.patch.col)
    }
    pub fn field(&self) -> (&str, &str) {
        (&self.patch.field.0, &self.patch.field.1)
    }
    pub fn primary(&self) -> bool {
        self.patch.primary()
    }

    pub fn saving(&self) -> bool {
        self.pending.is_some()
    }
    pub fn inserting(&self) -> bool {
        self.patch.keys.is_empty()
    }
    pub fn changed(&self) -> bool {
        (self.inserting() && self.null && self.explicit_null)
            || (!self.null).then_some(&self.value) != self.patch.old.as_ref()
    }
}
impl Browser {
    fn writable(&self, p: &Profile) -> Result<()> {
        if p.protect || self.target.protect {
            return Err("已开启只读保护。");
        }
        let mut scoped = p.clone();
        scoped.database.clone_from(&self.target.database);

        if !self.target.same_target(&scoped) || self.loading() || self.actions.busy() {
            return Err(CLOSED);
        }
        Ok(())
    }
    pub fn edit_cell(&mut self, p: &Profile, row: usize, col: usize) -> Result<()> {
        self.writable(p)?;
        self.stage(row, col, None, false)
    }
    pub fn apply_value(
        &mut self,
        p: &Profile,
        row: usize,
        col: usize,
        original: Option<String>,
        new: Option<String>,
    ) -> Result<()> {
        self.writable(p)?;
        if new.as_ref().is_some_and(|v| v.len() > VALUE_LIMIT) {
            return Err(TOO_BIG);
        }
        self.stage(row, col, Some(original), false)?;
        let e = self.editor.as_mut().ok_or(INVALID)?;
        e.null = new.is_none();
        e.explicit_null = e.null;
        e.value = new.unwrap_or_default();
        e.inline = false;
        e.focus = false;
        Ok(())
    }
    fn stage(
        &mut self,
        row: usize,
        col: usize,
        full: Option<Option<String>>,
        append: bool,
    ) -> Result<()> {
        let added = self.editor.as_ref().map_or(0, |e| e.added) + usize::from(append);
        let patch = Patch::grid(
            self.preview.as_ref().ok_or(INVALID)?,
            row,
            col,
            full.as_ref()
                .or_else(|| self.editor.as_ref()?.originals.get(&(row, col))),
            added,
        )?;
        if let Some(e) = &self.editor {
            if e.saving() {
                return Err(CLOSED);
            }
            if e.value.len() > VALUE_LIMIT {
                return Err(TOO_BIG);
            }
        }
        let mut removed = Default::default();
        let mut originals = Changes::new();
        let mut other = Changes::new();
        if let Some(e) = self.editor.take() {
            let changed = e.changed();
            removed = e.removed;
            other = e.other;
            originals = e.originals;
            if changed {
                other.insert((e.patch.row, e.patch.col), (!e.null).then_some(e.value));
            }
        }
        let explicit_null = matches!(other.get(&(row, col)), Some(None));
        let value = other
            .remove(&(row, col))
            .unwrap_or_else(|| patch.old.clone());
        if let Some(old) = full {
            originals.insert((row, col), old);
        }
        self.editor = Some(Editor {
            added,
            reveal: append,
            tab: None,
            explicit_null,
            removed,
            originals,
            other,
            null: value.is_none(),
            value: value.unwrap_or_default(),
            patch,
            focus: true,
            inline: true,
            error: None,
            pending: None,
        });
        Ok(())
    }
    pub fn save_cell(&mut self, p: &Profile, rt: &Runtime, ctx: &egui::Context) -> Result<()> {
        self.writable(p)?;
        let edit = self.editor.as_mut().ok_or(INVALID)?;
        let preview = self.preview.as_ref().ok_or(CONFLICT)?;
        if !edit.dirty()
            || edit.saving()
            || edit.value.len() > VALUE_LIMIT
            || Patch::grid(
                preview,
                edit.patch.row,
                edit.patch.col,
                edit.originals.get(&edit.position()),
                edit.added,
            )? != edit.patch
        {
            return Err(CONFLICT);
        }
        let removed = edit
            .removed
            .iter()
            .copied()
            .take_while(|&i| i < preview.rows.len())
            .collect::<std::collections::BTreeSet<_>>();
        let delete = if removed.is_empty() {
            None
        } else {
            Some(actions::Delete::new(preview, &removed)?)
        };
        let mut staged = edit.collect();
        let inserts = Inserts::take(preview, edit, &mut staged)?;
        let changes = staged
            .into_iter()
            .filter(|((r, _), _)| !edit.removed.contains(r))
            .map(|((r, c), value)| {
                Ok((
                    Patch::from_value(preview, r, c, edit.originals.get(&(r, c)))?,
                    value,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let columns = preview.columns.clone();
        let lease = Lease {
            link: self.link.take(),
            profile: self.login.as_deref().unwrap_or(&self.target).clone(),
            probe: true,
        };
        edit.error = None;
        edit.pending = Some(crate::task::Task::start(rt, ctx, UNKNOWN, async move {
            let mut link = tokio::time::timeout(TIME, lease.acquire())
                .await
                .map_err(|_| CLOSED)??;
            let result = tokio::time::timeout(
                TIME,
                write_changes(
                    &mut link,
                    &changes,
                    Some(&columns),
                    delete.as_ref(),
                    inserts.as_ref(),
                ),
            )
            .await
            .map_err(|_| UNKNOWN)?;
            if result == Err(UNKNOWN) {
                return Err(UNKNOWN);
            }
            Ok((link, result))
        }));
        Ok(())
    }
    pub fn poll_cell(&mut self) -> bool {
        let Some(reply) = self
            .editor
            .as_mut()
            .and_then(|e| e.pending.as_mut())
            .and_then(crate::task::Task::poll)
        else {
            return false;
        };
        let result = reply.and_then(|(link, result)| {
            self.link = Some(link);
            self.stamp = Instant::now();
            result
        });
        let Some(edit) = self.editor.as_mut() else {
            return false;
        };
        edit.pending = None;
        let saved = match result {
            Ok(rows) => rows,
            Err(msg) => {
                edit.error = Some(msg);
                return false;
            }
        };
        if let Some(v) = &mut self.preview {
            if self.bounds.is_none() && (v.more || v.index > 0) {
                self.bounds = Some([Window::from_page(v, false), Window::from_page(v, true)]);
            }
            for (row, values) in saved {
                for (col, value) in values.into_iter().enumerate() {
                    v.nulls[row][col] = value.is_none();
                    v.rows[row][col] = cell(value);
                }
            }
            if !edit.removed.is_empty() || edit.added > 0 {
                let mut i = 0;
                v.rows.retain(|_| {
                    i += 1;
                    !edit.removed.contains(&(i - 1))
                });
                i = 0;
                v.nulls.retain(|_| {
                    i += 1;
                    !edit.removed.contains(&(i - 1))
                });
                self.actions = Default::default();
            }
            self.matches = Default::default();
        }
        self.scratch = Default::default();
        self.editor = None;
        if let Some(slot) = self.slot() {
            self.totals.remove(&slot);
        }
        true
    }
}

#[cfg(test)]
mod live_types;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cell_contract() -> Result<()> {
        let mut v = Preview::fixture();
        assert!(Patch::new(&v, 0, 0)?.primary());
        v.rows[0][1] = "文".repeat(257);
        assert!(Patch::new(&v, 0, 1).is_err());
        v.rows[0][1] = "NULL".into();
        assert_eq!(Patch::new(&v, 0, 1)?.old.as_deref(), Some("NULL"));
        v.nulls[0][1] = true;
        assert_eq!(Patch::new(&v, 0, 1)?.old, None);
        v.pk.clear();
        assert!(Patch::new(&v, 0, 1).is_err());
        Ok(())
    }
    #[test]
    #[ignore = "isolated disposable loopback database with page_keys and page_heap"]
    fn loopback_text_key_pages() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let engine = std::env::var("FDSHELL_SQL_FIXTURE")?;
        let mut p = Profile::new(&engine);
        p.host = "127.0.0.1".into();
        p.port = std::env::var("LOOP_PORT")?.parse()?;
        p.tls = false;
        p.database = match engine.as_str() {
            "mysql" => "analytics",
            "postgres" => "postgres",
            _ => return Err("fixture".into()),
        }
        .into();
        p.user = "demo".into();
        p.protect = false;
        let pass = zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let mut link = crate::adapter::resume_catalog(&p, &pass).await?;
            let schema = if engine == "postgres" {
                "public"
            } else {
                "analytics"
            };
            let t = link.base_table(schema, "page_keys").await?;
            let first = link.preview(t.clone(), Window::first(300), None).await?;
            assert_eq!(first.pk, [0]);
            assert!(first.more && first.has_row_key(0));
            let second = link
                .preview(
                    t.clone(),
                    Window::from_page(&first, false).ok_or(FAIL)?,
                    None,
                )
                .await?;
            let back = link
                .preview(
                    t.clone(),
                    Window::from_page(&second, true).ok_or(FAIL)?,
                    None,
                )
                .await?;
            assert_eq!(back.rows, first.rows);
            assert_ne!(first.rows[299][0], second.rows[0][0]);
            let row = first.rows.iter().position(|r| r[0] == "001").ok_or(FAIL)?;
            let patch = Patch::new(&first, row, 1)?;
            patch.write(&mut link, Some("edited")).await?;
            assert_eq!(patch.write(&mut link, Some("stale")).await, Err(CONFLICT));
            let after = link.preview(t.clone(), Window::first(300), None).await?;
            assert_eq!(after.rows[row][1], "edited");
            assert!(after.rows.iter().any(|r| r[0] == "1" && r[1] == "original"));
            let last = link
                .preview(t, Window::jump(&first, 447, None, None), None)
                .await?;
            assert_eq!(last.rows.len(), 17);
            assert!(!last.more);
            let heap = link.base_table(schema, "page_heap").await?;
            let start = link.preview(heap.clone(), Window::first(300), None).await?;
            assert!(start.more && start.pk.is_empty());
            assert!(Patch::new(&start, 0, 1).is_err());
            let next = link
                .preview(
                    heap.clone(),
                    Window::from_page(&start, false).ok_or(FAIL)?,
                    None,
                )
                .await?;
            assert_eq!(next.index, 1);
            assert_eq!(next.rows.len(), 300);
            let end = link
                .preview(heap, Window::jump(&next, 447, None, None), None)
                .await?;
            assert_eq!(end.rows.len(), 17);
            Ok::<(), &'static str>(())
        })?;
        Ok(())
    }
    #[test]
    #[ignore = "isolated disposable loopback database only"]
    fn loopback_cell_write() -> std::result::Result<(), Box<dyn std::error::Error>> {
        let engine = std::env::var("FDSHELL_SQL_FIXTURE")?;
        let mut p = Profile::new(&engine);
        p.host = "127.0.0.1".into();
        p.port = std::env::var("LOOP_PORT")?.parse()?;
        p.tls = false;
        p.database = match engine.as_str() {
            "mysql" => "analytics",
            "postgres" => "postgres",
            _ => return Err("fixture".into()),
        }
        .into();
        p.user = "demo".into();
        p.name = "fixture".into();
        p.protect = false;
        let pass = zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?);
        p.set_password(&pass)?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let crate::adapter::Report::Catalog(mut b) =
                crate::adapter::run(&p, &pass, false, String::new()).await?
            else {
                return Err(FAIL);
            };
            if std::env::var_os("FDSHELL_TEST_STUDIO").is_some(){
                super::super::manage::roundtrip(&p,&rt).await?;
            }
            if engine=="mysql" && b.tables().any(|t|t.name=="relations"){
                let mut system=p.clone();
                system.database="performance_schema".into();
                let report=crate::adapter::run(&system,&pass,false,String::new()).await;
                let sql="SELECT `sys_authority_authority_id`, `sys_base_menu_id` FROM `analytics`.`relations` LIMIT 50;";
                let plan=crate::query::parse(sql,false,b.tables())?;
                let ctx=egui::Context::default();
                b.begin(&p,Request::Query(77,Box::new(plan)),&rt,&ctx);
                while b.loading(){ b.poll(&ctx);tokio::time::sleep(Duration::from_millis(1)).await; }
                assert_eq!(b.reply.take().ok_or(FAIL)?.1?.rows.len(),2);
                let jobs=b.tables().find(|t|t.name=="jobs").ok_or(FAIL)?.clone();
                b.preview=Some(b.link.as_mut().ok_or(FAIL)?.preview(jobs, Window::first(500),None).await?);
                let v=b.preview.as_ref().ok_or(FAIL)?;
                use crate::catalog::KeyKind::*;
                assert_eq!(v.info.iter().map(|i|i.as_ref().and_then(|i|i.key)).collect::<Vec<_>>(),[Some(Primary),Some(Unique),Some(Composite),None,Some(Composite),None,None]);
                b.actions.rows.insert(0);
                b.stage_delete(&p)?; b.save_cell(&p,&rt,&ctx)?;
                loop{
                    if b.poll_cell(){break;}
                    if let Some(e)=b.editor.as_ref().and_then(|e|e.error){return Err(e);}
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                assert!(report.is_ok());
            }
            let table = b
                .page
                .tables
                .iter()
                .find(|t| t.name == "visits")
                .ok_or(FAIL)?
                .clone();
            let read = async |b: &mut Browser| {
                b.link
                    .as_mut()
                    .ok_or(FAIL)?
                    .preview(table.clone(), Window::first(500), None)
                    .await
            };
            let pos=b.page.tables.iter().position(|t|t==&table).ok_or(FAIL)?;
            let meta=&b.page.stats[pos];
            assert_eq!(meta.fields,Some(7));
            assert_eq!(meta.primary.as_deref(),Some("record_id"));
            b.preview = Some(read(&mut b).await?);
            assert!(!b.preview.as_ref().ok_or(FAIL)?.excluded[5]);
            let plan = crate::query::parse(
                "SELECT record_id, source FROM visits LIMIT 50;",
                engine == "postgres",
                b.tables(),
            )?;
            let result = b.link.as_mut().ok_or(FAIL)?.execute(plan).await?;
            assert_eq!(result.rows.len(), 50);
            let pg=engine=="postgres";
            let mut sample=result;
            sample.rows[0][0]="70001".into();
            sample.rows[0][1]="O'Neil\\test".into();
            let copy=sample.insert_sql(pg,0..1,None)?;
            macro_rules! roundtrip_sql {
                ($link:expr) => {{
                    let mut tx=$link.begin().await.map_err(|_|FAIL)?;
                    sqlx::query(sqlx::AssertSqlSafe(copy)).execute(&mut *tx).await.map_err(|_|FAIL)?;
                    let text:String=sqlx::query_scalar("SELECT source FROM visits WHERE record_id=70001").fetch_one(&mut *tx).await.map_err(|_|FAIL)?;
                    assert_eq!(text,sample.rows[0][1]);
                    tx.rollback().await.map_err(|_|FAIL)?;
                }};
            }
            match b.link.as_mut().ok_or(FAIL)?{
                Link::Dm(_)=>return Err(UNSUPPORTED),
                Link::My(c)=>roundtrip_sql!(c),
                Link::Pg(c)=>roundtrip_sql!(c),
            }
            if !pg{assert!(b.preview.as_ref().ok_or(FAIL)?.info[5].as_ref().and_then(|i|i.default.as_deref()).is_some_and(|s|s.to_uppercase().contains("CURRENT_TIMESTAMP")));}
            let aliased=crate::query::parse("SELECT v.source AS channel FROM visits v LIMIT 2",pg,b.tables())?;
            let aliased=b.link.as_mut().ok_or(FAIL)?.execute(aliased).await?;
            let copy=aliased.insert_sql(pg,0..1,None)?;
            assert!(copy.contains("source") && !copy.contains("channel"));
            let sql="SELECT v.source AS channel, COUNT(*) AS total, MIN(v.record_id) AS first_id FROM visits v INNER JOIN visits b ON v.record_id=b.record_id WHERE v.record_id >= 2 AND b.record_id <= 10 GROUP BY v.source ORDER BY total DESC";
            let plan=crate::query::parse(sql,pg,b.tables())?;
            let plan=crate::query::parse(&plan.formatted(pg),pg,b.tables())?;
            let grouped=b.link.as_mut().ok_or(FAIL)?.execute(plan).await?;
            assert_eq!(grouped.rows.len(),if pg{2}else{1});
            assert!(!grouped.can_insert_sql());
            assert_eq!(grouped.rows[0][1],if pg{"5"}else{"9"});
            let distinct=crate::query::parse("SELECT DISTINCT source FROM visits ORDER BY source LIMIT 30",pg,b.tables())?;
            let distinct=b.link.as_mut().ok_or(FAIL)?.execute(distinct).await?;
            assert_eq!(distinct.rows.len(),if pg{2}else{1});
            let fixture = b.tables().find(|t| t.name == "wide_fixture").cloned();
            if let Some(t) = fixture {
                let link = b.link.as_mut().ok_or(FAIL)?;
                let first = link.preview(t.clone(), Window::first(500), None).await?;
                assert_eq!((first.columns.len(), first.rows.len(), first.size), (121,396,396));
                let second = link.preview(t.clone(), Window::from_page(&first, false).ok_or(FAIL)?, None).await?;
                assert_eq!(second.rows.len(),105);
                assert_eq!(second.rows[0][0],"397");
                let back = link.preview(t, Window::from_page(&second, true).ok_or(FAIL)?, None).await?;
                assert_eq!(back.rows, first.rows);
                eprintln!("121 columns, 501 rows, forward and back verified");
            }
            let projection=(0..96).map(|i|format!("record_id AS c{i}")).collect::<Vec<_>>().join(",");
            let plan=crate::query::parse(&format!("SELECT {projection} FROM visits LIMIT 50"),pg,b.tables())?;
            let wide=b.link.as_mut().ok_or(FAIL)?.execute(plan).await?;
            assert_eq!(wide.columns[95].0,"c95");
            assert_eq!(wide.rows[49][95],wide.rows[49][0]);
            for (sql, n) in [
                ("SELECT COUNT(*) FROM visits WHERE record_id > 10", "199"),
                (
                    "SELECT COUNT(*) FROM visits WHERE source='Web'",
                    if engine == "postgres" { "105" } else { "209" },
                ),
            ] {
                let plan = crate::query::parse(sql, engine == "postgres", b.tables())?;
                let result = b.link.as_mut().ok_or(FAIL)?.execute(plan).await?;
                assert_eq!(result.rows[0][0], n);
            }
            let ctx = egui::Context::default();
            b.stop();
            assert!(b.note.is_none() && b.preview.is_some() && b.available());
            let explain = crate::query::parse(
                "EXPLAIN SELECT * FROM visits WHERE record_id=10",
                engine == "postgres",
                b.tables(),
            )?;
            b.begin(&p, Request::Query(91, Box::new(explain)), &rt, &ctx);
            while b.loading() {
                b.poll(&ctx);
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let (key, plan) = b.reply.take().ok_or(FAIL)?;
            assert_eq!(key, 91);
            let explained=plan?;
            assert!(!explained.rows[0][0].is_empty() && !explained.steps.is_empty());
            assert!(!explained.can_insert_sql());
            eprintln!("verified INSERT roundtrip, alias mapping and EXPLAIN");
            let mut guarded = p.clone();
            guarded.protect = true;
            assert!(b.edit_cell(&guarded, 0, 1).is_err());
            b.edit_cell(&p, 0, 1)?;
            let edit = b.editor.as_mut().ok_or(FAIL)?;
            let patch = edit.patch.clone();
            let value = "O'Neil 中文";
            edit.value = value.into();
            b.edit_cell(&p,1,1)?;
            let e=b.editor.as_mut().ok_or(FAIL)?;
            assert!(e.dirty() && !e.changed());
            assert_eq!(e.staged(0,1),Some(value));
            e.value="Updated".into();
            b.edit_cell(&p,1,3)?;
            b.editor.as_mut().ok_or(FAIL)?.value="East".into();
            let ctx = egui::Context::default();
            assert!(b.save_cell(&guarded, &rt, &ctx).is_err());
            b.stop();
            b.save_cell(&p, &rt, &ctx)?;
            while !b.poll_cell() {
                if let Some(err) = b.editor.as_ref().and_then(|e| e.error) {
                    return Err(err);
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let updated=read(&mut b).await?;
            assert_eq!(updated.rows[0][1], value);
            assert_eq!(b.preview.as_ref().ok_or(FAIL)?.rows[..2],updated.rows[..2]);
            assert_eq!(updated.rows[1][1], "Updated");
            assert_eq!(updated.rows[1][3], "East");
            let batch=[(Patch::new(&updated,1,1)?,Some("rolled back".to_owned())),(Patch::new(&updated,2,0)?,Some("1".to_owned()))];
            assert!(write_changes(b.link.as_mut().ok_or(FAIL)?,&batch, None,None,None).await.is_err());
            assert_eq!(read(&mut b).await?.rows[1][1],"Updated");
            assert_eq!(
                patch
                    .write(b.link.as_mut().ok_or(FAIL)?, Some("stale"))
                    .await,
                Err(CONFLICT)
            );
            let current = read(&mut b).await?;
            assert_eq!(current.rows[0][1], value);
            Patch::new(&current, 0, 1)?
                .write(b.link.as_mut().ok_or(FAIL)?, None)
                .await?;
            assert!(read(&mut b).await?.nulls[0][1]);
            let old = Patch::new(&current, 0, 0)?;
            assert!(
                old.write(b.link.as_mut().ok_or(FAIL)?, Some("2"))
                    .await
                    .is_err()
            );
            old.write(b.link.as_mut().ok_or(FAIL)?, Some("9999"))
                .await?;
            let changed = read(&mut b).await?;
            assert_eq!(changed.rows.last().ok_or(FAIL)?[0], "9999");
            for col in [0, 1] {
                let mut order = None;
                for step in 0..3 {
                    let link = b.link.as_mut().ok_or(FAIL)?;
                    let mut v = link
                        .preview(table.clone(), Window::ordered(50, order.clone()), None)
                        .await?;
                    v.order = order;
                    order = super::super::paging::Order::cycle(&v, col);
                    assert_eq!(order.as_ref().map(|o|o.descending),[Some(false),Some(true),None][step]);
                    let first = link
                        .preview(table.clone(), Window::ordered(50, order.clone()), None)
                        .await?;
                    let next = link
                        .preview(
                            table.clone(),
                            Window::from_page(&first, false).ok_or(FAIL)?,
                            None,
                        )
                        .await?;
                    assert!(!next.rows.iter().any(|r| first.rows.contains(r)));
                    let back = link
                        .preview(
                            table.clone(),
                            Window::from_page(&next, true).ok_or(FAIL)?,
                            None,
                        )
                        .await?;
                    assert_eq!(back.rows, first.rows);
                    assert_eq!(back.nulls, first.nulls);
                }
            }
            b.preview = Some(read(&mut b).await?);
            b.stop();
            b.read_ddl(&rt,&ctx)?;
            loop {
                if let Some(res)=b.poll_action(){res?;break;}
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            assert!(b.actions.ddl.take().ok_or(FAIL)?.sql.contains("CREATE TABLE"));
            b.actions.rows.extend([0,2]);
            assert!(b.stage_delete(&guarded).is_err());
            b.stage_delete(&p)?;
            assert!(b.dirty()&&!b.saving());
            assert_eq!(read(&mut b).await?.rows.len(),209);
            b.stage_delete(&p)?;
            assert!(!b.dirty());
            b.edit_cell(&p,1,0)?;
            b.editor.as_mut().ok_or(FAIL)?.value=b.preview.as_ref().ok_or(FAIL)?.rows[3][0].clone();
            b.stage_delete(&p)?;
            b.save_cell(&p,&rt,&ctx)?;
            while b.editor.as_ref().is_some_and(|e| e.saving()) {
                assert!(!b.poll_cell());
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            assert!(b.dirty() && b.editor.as_ref().is_some_and(|e|e.error.is_some() && e.removed.len()==2));
            assert_eq!(read(&mut b).await?.rows.len(),209);
            b.editor=None;
            b.edit_cell(&p,1,1)?;
            b.editor.as_mut().ok_or(FAIL)?.value="mixed".into();
            b.stage_delete(&p)?;
            assert!(b.save_cell(&guarded,&rt,&ctx).is_err());
            b.save_cell(&p,&rt,&ctx)?;
            while !b.poll_cell(){
                if let Some(e)=b.editor.as_ref().and_then(|e|e.error){return Err(e);}
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            assert_eq!(read(&mut b).await?.rows[0][1],"mixed");
            assert_eq!(read(&mut b).await?.rows.len(), 207);
            assert!(b.append_row(&guarded).is_err());
            b.append_row(&p)?;
            b.stage_delete(&p)?;
            assert!(!b.dirty());
            for (id,value) in [("2001","New ' text"),("2002","")]{
                b.append_row(&p)?;
                let row=b.editor.as_ref().ok_or(FAIL)?.position().0;
                b.apply_value(&p,row,0,None,Some(id.into()))?;
                b.apply_value(&p,row,1,None,Some(value.into()))?;
                b.apply_value(&p,row,2,None,None)?;
            }
            assert_eq!(read(&mut b).await?.rows.len(),207);
            b.save_cell(&p,&rt,&ctx)?;
            while !b.poll_cell(){
                if let Some(e)=b.editor.as_ref().and_then(|e|e.error){return Err(e);}
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let now=read(&mut b).await?;
            assert_eq!(now.rows.len(),209);
            let first=now.rows.iter().position(|row|row[0]=="2001").ok_or(FAIL)?;
            let second=now.rows.iter().position(|row|row[0]=="2002").ok_or(FAIL)?;
            assert_eq!(now.rows[first][1],"New ' text");
            assert!(now.nulls[second][2] && !now.nulls[second][1] && now.rows[second][1].is_empty());
            if !pg{assert!(!now.nulls[first][5]);}
            b.preview=Some(now);
            b.edit_cell(&p,0,1)?;
            b.editor.as_mut().ok_or(FAIL)?.value="rollback".into();
            b.actions.select(1,egui::Modifiers::NONE);
            b.stage_delete(&p)?;
            b.append_row(&p)?;
            b.apply_value(&p,209,0,None,Some("2002".into()))?;
            b.save_cell(&p,&rt,&ctx)?;
            while b.saving(){
                assert!(!b.poll_cell());
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            assert!(b.dirty() && b.editor.as_ref().is_some_and(|e|e.error.is_some()));
            let after=read(&mut b).await?;
            assert_eq!(after.rows.len(),209);
            assert_eq!(after.rows[0][1],"mixed");
            eprintln!("draft insertion and transaction rollback verified");
            Ok(())
        })?;
        Ok(())
    }
}

pub(super) mod actions;
pub(crate) use actions::Actions;
