//! Local table operations. Only one task may own the connection.
use super::*;
use std::collections::BTreeSet;

pub(crate) struct Definition {
    pub sql: String,
    pub offsets: Vec<usize>,
}
impl From<String> for Definition {
    fn from(sql: String) -> Self {
        // Small previews use one selectable label. Index longer definitions once.
        let mut offsets = Vec::new();
        if sql.len() > 16 * 1024 {
            offsets.push(0);
            offsets.extend(
                sql.match_indices('\n')
                    .map(|(n, _)| n + 1)
                    .filter(|&n| n < sql.len()),
            );
            offsets.push(sql.len());
        }
        Self { sql, offsets }
    }
}
#[derive(Default)]
pub(crate) struct Actions {
    pub rows: BTreeSet<usize>,
    anchor: Option<usize>,
    reading_ddl: bool,
    pub ddl_error: Option<&'static str>,
    pub ddl: Option<Definition>,
    task: Option<crate::task::Task<(Link, Result<String>)>>,
}
impl Actions {
    pub fn busy(&self) -> bool {
        self.task.is_some()
    }
    pub fn dismiss_ddl(&mut self) {
        // A cancelled metadata read may release its lease. Never cancel a mutation here.
        if self.reading_ddl {
            self.task = None;
            self.reading_ddl = false;
        }
        self.ddl = None;
        self.ddl_error = None;
    }
    pub fn select(&mut self, row: usize, m: egui::Modifiers) {
        let add = m.ctrl || m.command;
        if !add {
            self.rows.clear();
        }
        if m.shift
            && let Some(first) = self.anchor
        {
            self.rows.extend(first.min(row)..=first.max(row));
        } else {
            if !self.rows.insert(row) {
                self.rows.remove(&row);
            }
            self.anchor = Some(row);
        }
    }
}
pub(in crate::catalog) async fn definition(link: &mut Link, t: &Table) -> Result<String> {
    let text = match link {
        Link::Dm(c) => crate::catalog::manage::schema::dm_definition(c, t).await?,
        Link::My(c) => {
            let sql = format!(
                "SHOW CREATE TABLE {}.{}",
                ident(&t.schema, false)?,
                ident(&t.name, false)?
            );
            sqlx::query(AssertSqlSafe(sql))
                .fetch_one(c)
                .await
                .map_err(|_| FAIL)?
                .try_get::<String, _>(1)
                .map_err(|_| FAIL)?
        }
        Link::Pg(c) => {
            let mut tx = c
                .begin_with("START TRANSACTION READ ONLY")
                .await
                .map_err(|_| FAIL)?;
            let ddl = pg_definition_in_transaction(&mut tx, t).await?;
            tx.rollback().await.map_err(|_| FAIL)?;
            return Ok(ddl);
        }
    };
    bounded(text)
}
fn bounded(text: String) -> Result<String> {
    if text.len() > 1024 * 1024 {
        return Err("表结构过大。");
    }
    Ok(text)
}

// Schema synchronization already owns a transaction on the destination.
// Starting a second BEGIN and rolling it back would end its outer transaction.
pub(in crate::catalog) async fn pg_definition_in_transaction(
    c: &mut sqlx::PgConnection,
    t: &Table,
) -> Result<String> {
    pg_parts(c, t, false).await.map(|(ddl, _)| ddl)
}

pub(in crate::catalog) async fn pg_dump_definition(
    c: &mut sqlx::PgConnection,
    t: &Table,
) -> Result<(String, String)> {
    let mut tx = c
        .begin_with("START TRANSACTION READ ONLY")
        .await
        .map_err(|_| FAIL)?;
    let parts = pg_parts(&mut tx, t, true).await?;
    tx.rollback().await.map_err(|_| FAIL)?;
    Ok(parts)
}

async fn pg_parts(c: &mut sqlx::PgConnection, t: &Table, defer: bool) -> Result<(String, String)> {
    sqlx::query("SET LOCAL search_path = pg_catalog")
        .execute(&mut *c)
        .await
        .map_err(|_| FAIL)?;
    let (ddl, late): (String, String) = sqlx::query_as(include_str!("postgres_table.sql"))
        .bind(&t.schema)
        .bind(&t.name)
        .bind(defer)
        .fetch_one(c)
        .await
        .map_err(|_| FAIL)?;
    if ddl.len() + late.len() > 1024 * 1024 {
        return Err("表结构过大。");
    }
    Ok((ddl, late))
}

pub(super) fn delete_error(e: sqlx::Error) -> &'static str {
    let code = e.as_database_error().and_then(|d| d.code());
    match (mysql_code(&e), code.as_deref()) {
        (Some(1451 | 1217), _) | (_, Some("23503")) => "该行仍被其他表引用，请先核对外键关系。",
        (Some(1044 | 1142 | 1143 | 1227), _) | (_, Some("42501")) => {
            "当前账号没有删除此表数据的权限。"
        }
        (Some(1205 | 1213), _) | (_, Some("40P01" | "55P03")) => "数据被其他事务锁定，请稍后重试。",
        (Some(1175), _) => "服务器的安全更新策略拒绝了删除，请核对主键。",
        (Some(1290 | 1792), _) | (_, Some("25006")) => "当前数据库或事务为只读，无法删除。",
        _ if read_error(&e) == CLOSED => "删除期间连接中断，请先刷新并核对数据。",
        _ => "数据库拒绝删除，请核对约束和权限。",
    }
}
pub(super) struct Delete {
    pub(super) key: Patch,
    pub(super) fields: Vec<(String, String)>,
    pub(super) rows: Vec<Vec<Option<String>>>,
}
impl Delete {
    pub(super) fn new(v: &Preview, rows: &BTreeSet<usize>) -> Result<Self> {
        let pk = *v.pk.first().ok_or(INVALID)?;
        let key = Patch::new(v, *rows.first().ok_or(INVALID)?, pk)?;
        let indices = (0..v.columns.len())
            .filter(|&j| !v.excluded[j])
            .collect::<Vec<_>>();
        let mut values = Vec::with_capacity(rows.len());
        for &i in rows {
            let row = v.rows.get(i).ok_or(CONFLICT)?;
            values.push(
                indices
                    .iter()
                    .map(|&j| (!v.nulls[i][j]).then(|| row[j].clone()))
                    .collect(),
            );
        }
        Ok(Self {
            key,
            fields: indices.iter().map(|&j| v.columns[j].clone()).collect(),
            rows: values,
        })
    }
    fn statement(
        &self,
        source: &str,
        rows: &[Vec<Option<String>>],
        pg: bool,
    ) -> Result<(String, Vec<String>)> {
        let mut params = Vec::new();
        let mut clauses = Vec::new();
        for row in rows {
            let mut tests = Vec::new();
            for ((name, ty), value) in self.fields.iter().zip(row) {
                let id = ident(name, pg)?;
                let Some(val) = value else {
                    tests.push(format!("{id} IS NULL"));
                    continue;
                };
                let pk = self.key.keys.iter().any(|k| k.0 == *name);
                let partial = val.chars().count() > 256;
                params.push(if partial {
                    val.chars().take(256).collect()
                } else {
                    val.clone()
                });
                let n = params.len();
                let test = match (pg, pk) {
                    (true, true) => format!("{id}=(${n}::text)::{ty}"),
                    (false, true) => format!("{id}=CAST(? AS DECIMAL(20,0))"),
                    (true, false) => format!(
                        "LEFT({id}::text,{}) COLLATE \"C\"=${n}::text",
                        if partial { 256 } else { 257 }
                    ),
                    (false, false) => format!(
                        "BINARY LEFT({},{})=BINARY ?",
                        crate::catalog::types::mysql_text(&id, ty),
                        if partial { 256 } else { 257 }
                    ),
                };
                tests.push(test);
            }
            clauses.push(format!("({})", tests.join(" AND ")));
        }
        let only = if pg { "ONLY " } else { "" };
        Ok((
            format!("DELETE FROM {only}{source} WHERE {}", clauses.join(" OR ")),
            params,
        ))
    }

    pub(super) fn checked(&self, columns: Vec<ColumnMeta>, pg: bool) -> Result<()> {
        self.key.check(columns.clone(), pg)?;
        let (_, fresh) = plan(&self.key.table, metadata_parts(columns).0, pg)?;
        if !fresh
            .columns
            .iter()
            .enumerate()
            .filter(|(i, _)| !fresh.excluded[*i])
            .map(|(_, c)| c)
            .eq(&self.fields)
        {
            return Err(CONFLICT);
        }
        Ok(())
    }
    pub(super) fn batches<'a>(
        &'a self,
        source: &'a str,
        pg: bool,
    ) -> impl Iterator<Item = Result<(String, Vec<String>, u64)>> + 'a {
        self.rows
            .chunks((4096 / self.fields.len().max(1)).clamp(1, 32))
            .map(move |rows| {
                let (sql, args) = self.statement(source, rows, pg)?;
                Ok((sql, args, rows.len() as u64))
            })
    }
}
impl Browser {
    pub fn stage_delete(&mut self, p: &Profile) -> Result<()> {
        self.writable(p)?;
        if self.saving() {
            return Err(CLOSED);
        }
        let v = self.preview.as_ref().ok_or(INVALID)?;
        let row = *self.actions.rows.first().ok_or(INVALID)?;
        if row < v.rows.len() && v.pk.is_empty() {
            return Err(INVALID);
        }
        let first = v.rows.len();
        let end = first + self.editor.as_ref().map_or(0, |e| e.added);
        if !v.table.base || self.actions.rows.last().is_some_and(|&i| i >= end) {
            return Err(INVALID);
        }
        if self.editor.is_none() {
            self.stage(row, *v.pk.first().ok_or(INVALID)?, None, false)?;
        }
        let e = self.editor.as_mut().ok_or(INVALID)?;
        e.focus = false;
        e.inline = false;
        if self.actions.rows.is_subset(&e.removed) {
            e.removed.retain(|r| !self.actions.rows.contains(r));
        } else {
            e.removed.extend(&self.actions.rows);
        }
        if e.added > 0
            && (first..end).all(|r| e.removed.contains(&r))
            && e.removed.first().is_some_and(|&r| r >= first)
            && e.collect().keys().all(|&(r, _)| r >= first)
        {
            self.actions = Default::default();
            self.editor = None;
            return Ok(());
        }
        if !e.dirty() {
            self.editor = None;
        }
        Ok(())
    }
    pub fn read_ddl(&mut self, rt: &Runtime, ctx: &egui::Context) -> Result<()> {
        if !self.available() {
            return Err(CLOSED);
        }
        let table = self.preview.as_ref().ok_or(INVALID)?.table.clone();
        self.actions.dismiss_ddl();
        self.actions.reading_ddl = true;
        let deadline = crate::catalog::metadata_timeout(&self.target, 10);
        let lease = self.lease(false);
        self.actions.task = Some(crate::task::Task::start(rt, ctx, CLOSED, async move {
            let mut link = tokio::time::timeout(deadline, lease.acquire())
                .await
                .map_err(|_| crate::catalog::TIMEOUT)??;
            let result = tokio::time::timeout(TIME, definition(&mut link, &table))
                .await
                .map_err(|_| crate::catalog::TIMEOUT)?;
            Ok((link, result))
        }));
        Ok(())
    }
    pub fn poll_action(&mut self) -> Option<Result<()>> {
        let result = self.actions.task.as_mut()?.poll()?;
        self.actions.task = None;
        self.actions.reading_ddl = false;
        Some(result.and_then(|(link, r)| {
            self.link = Some(link);
            self.stamp = Instant::now();
            self.actions.ddl = Some(r?.into());
            Ok(())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multi_selection_and_deletion_bindings() -> Result<()> {
        let mut a = Actions::default();
        a.select(4, egui::Modifiers::NONE);
        a.select(1, egui::Modifiers::SHIFT);
        a.select(3, egui::Modifiers::CTRL);
        assert_eq!(a.rows, BTreeSet::from([1, 2, 4]));
        let mut v = Preview::fixture();
        v.rows[2][2] = "abc' OR true".into();
        let del = Delete::new(&v, &a.rows)?;
        let (sql, args) = del.statement("t", &del.rows, true)?;
        assert!(!sql.contains("abc") && args.contains(&v.rows[2][2]));
        a.select(7, egui::Modifiers::NONE);
        assert_eq!(a.rows, BTreeSet::from([7]));
        Ok(())
    }
}
