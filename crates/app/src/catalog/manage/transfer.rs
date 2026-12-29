//! Streaming SQL transfer. File contents are parsed before use, never dispatched as scripts.
#[cfg(test)]
mod bulk;
#[cfg(test)]
mod data_roundtrip;
mod ddl;
mod dm_export_ddl;
mod native;
pub(in crate::catalog) mod precision;
pub(super) use precision::pg_scale;
mod pg_export;
mod rows;
mod script;
pub(in crate::catalog) mod wire;
pub(super) use crate::catalog::types::valid_hex;
use crate::catalog::types::{mysql_bytes, mysql_geometry, mysql_text, pg_builtin};
use rows::{Dialect, Encoder};
pub(crate) use script::{checked_insert, submit as submit_insert, target as insert_target};
pub(super) use wire::{configure, has_offset, valid_bits};
mod sync;
use super::*;
use futures_util::TryStreamExt;
use sqlx::Row;
use std::collections::BTreeMap;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, BufWriter};
const FILE: &str = "文件无法读写，请选择新文件并检查目录权限。";
const FORMAT: &str = "文件格式与目标表不匹配，请检查字段和 SQL 方言。";
const SIZE: u64 = 16 * 1024 * 1024;
const LARGE: &str = "单行超过 16 MiB，已中止传输。";
type Record = BTreeMap<String, Option<String>>;
fn binary(f: &Field) -> bool {
    mysql_bytes(&f.ty)
}
fn decode(line: &str) -> Result<Record> {
    fn inexact(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::Number(n) => n.is_f64(),
            serde_json::Value::Array(a) => a.iter().any(inexact),
            serde_json::Value::Object(o) => o.values().any(inexact),
            _ => false,
        }
    }
    let raw =
        serde_json::from_str::<BTreeMap<String, serde_json::Value>>(line).map_err(|_| FORMAT)?;
    raw.into_iter()
        .map(|(k, v)| {
            Ok((
                k,
                match v {
                    serde_json::Value::Null => None,
                    serde_json::Value::String(s) => Some(s),
                    v if inexact(&v) => {
                        return Err("请用字符串表示精确小数。");
                    }
                    v => Some(v.to_string()),
                },
            ))
        })
        .collect()
}
async fn exec(link: &mut Link, sql: String) -> Result<u64> {
    if let Link::My(c) = link {
        let control = match sql.as_str() {
            "BEGIN" | "START TRANSACTION" => Some("START TRANSACTION"),
            "START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY" => {
                Some("START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY")
            }
            "COMMIT" => Some("COMMIT"),
            "ROLLBACK" => Some("ROLLBACK"),
            _ => None,
        };
        if let Some(statement) = control {
            return sqlx::raw_sql(statement)
                .execute(c)
                .await
                .map(|v| v.rows_affected())
                .map_err(failure);
        }
    }
    match link {
        Link::Dm(c) => {
            let op = match sql.as_str() {
                "BEGIN" | "START TRANSACTION" => 2,
                "COMMIT" => 3,
                "ROLLBACK" => 4,
                _ => return c.exec(&sql, &[]).await,
            };
            c.transaction(op).await?;
            return Ok(0);
        }
        Link::Pg(c) => sqlx::query(AssertSqlSafe(sql))
            .execute(c)
            .await
            .map(|v| v.rows_affected()),
        Link::My(c) => sqlx::query(AssertSqlSafe(sql))
            .execute(c)
            .await
            .map(|v| v.rows_affected()),
    }
    .map_err(failure)
}
async fn owned_sequences(
    c: &mut sqlx::PgConnection,
    t: &Table,
) -> Result<Vec<(String, String, String, i64)>> {
    sqlx::query_as(r#"
        SELECT a.attname::text, ns.nspname::text, s.relname::text, seq.seqincrement
        FROM pg_catalog.pg_class tab
        JOIN pg_catalog.pg_namespace n ON n.oid=tab.relnamespace
        JOIN pg_catalog.pg_depend d ON d.refclassid='pg_catalog.pg_class'::regclass AND d.refobjid=tab.oid
           AND d.classid='pg_catalog.pg_class'::regclass AND d.deptype IN ('a','i')
        JOIN pg_catalog.pg_attribute a ON a.attrelid=tab.oid AND a.attnum=d.refobjsubid
        JOIN pg_catalog.pg_class s ON d.objid=s.oid AND s.relkind='S'
        JOIN pg_catalog.pg_namespace ns ON ns.oid=s.relnamespace
        JOIN pg_catalog.pg_sequence seq ON seq.seqrelid=s.oid
WHERE n.nspname=$1 AND tab.relname=$2 ORDER BY a.attnum"#).bind(&t.schema).bind(&t.name).fetch_all(c).await.map_err(failure)
}

// Explicit identity values do not advance a PostgreSQL sequence. Only touch
// sequences owned by columns of the target, and never move one backwards.
async fn advance_sequences(link: &mut Link, t: &Table) -> Result<()> {
    let Link::Pg(c) = link else { return Ok(()) };
    let owned = owned_sequences(c, t).await?;
    if !owned.is_empty() {
        let table = source(t, true)?;
        sqlx::query(AssertSqlSafe(format!(
            "LOCK TABLE {table} IN SHARE ROW EXCLUSIVE MODE"
        )))
        .execute(&mut *c)
        .await
        .map_err(failure)?;
    }
    for (field, schema, sequence, step) in owned {
        let table = source(t, true)?;
        let col = ident(&field, true)?;
        let seq = format!("{}.{}", ident(&schema, true)?, ident(&sequence, true)?);
        let agg = if step > 0 { "max" } else { "min" };
        let sql = format!(
            "SELECT (SELECT {agg}({col})::bigint FROM {table}),last_value,is_called FROM {seq}"
        );
        let (value, last, called): (Option<i64>, i64, bool) = sqlx::query_as(AssertSqlSafe(sql))
            .fetch_one(&mut *c)
            .await
            .map_err(failure)?;
        if let Some(value) = value
            && (if step > 0 { value > last } else { value < last } || value == last && !called)
        {
            let next = value.checked_add(step).ok_or(FORMAT)?;
            sqlx::query(AssertSqlSafe(format!(
                "ALTER SEQUENCE {seq} RESTART WITH {next}"
            )))
            .execute(&mut *c)
            .await
            .map_err(failure)?;
        }
    }
    Ok(())
}
async fn check_table(link: &mut Link, t: &Table) -> Result<()> {
    standalone(link, t).await?;
    let ok=match link{ Link::Dm(c)=>Ok(i64::from(c.rows("SELECT 1 FROM ALL_TABLES WHERE OWNER=? AND TABLE_NAME=?",&[&t.schema,&t.name]).await?.len()==1)),
        Link::Pg(c)=>sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON c.relnamespace=n.oid WHERE n.nspname=$1 AND c.relname=$2 AND c.relkind='r' AND NOT c.relrowsecurity").bind(&t.schema).bind(&t.name).fetch_one(c).await,
        Link::My(c)=>sqlx::query_scalar::<_,i64>("SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? AND TABLE_TYPE='BASE TABLE' AND ENGINE='InnoDB'").bind(&t.name).fetch_one(c).await,
    }.map_err(failure)?;
    if ok != 1 {
        return Err("请核对普通表、行级安全策略和事务引擎。");
    }
    Ok(())
}
#[derive(Default)]
struct Batch {
    respect_identity: bool,
    staging: bool,
    limits: precision::Limits,
    rows: Vec<Record>,
    bytes: usize,
}
impl Batch {
    async fn push(
        &mut self,
        link: &mut Link,
        t: &Table,
        cols: &[Field],
        row: Record,
    ) -> Result<u64> {
        let mut n = 0;
        if self.rows.first().is_some_and(|first| {
            first.is_empty()
                || !first.keys().eq(row.keys())
                || self.rows.len() >= 200
                || self.bytes >= 1024 * 1024
                || first.len() * (self.rows.len() + 1) > 16000
        }) {
            n = self.flush(link, t, cols).await?;
        }
        self.bytes += row.values().flatten().map(String::len).sum::<usize>();
        self.rows.push(row);
        Ok(n)
    }
    async fn flush(&mut self, link: &mut Link, t: &Table, cols: &[Field]) -> Result<u64> {
        let n = self.rows.len() as u64;
        if n == 0 {
            return Ok(0);
        }
        if let Link::Dm(c) = link {
            self.bytes = 0;
            return dm_insert(c, t, cols, std::mem::take(&mut self.rows)).await;
        }
        if !self.staging {
            self.limits.check(link, t, cols, &self.rows).await?;
        }
        let (sql, args) = insert_mode(
            t,
            cols,
            std::mem::take(&mut self.rows),
            matches!(link, Link::Pg(_)),
            !self.respect_identity,
        )?;
        self.bytes = 0;
        macro_rules! write {
            ($c:expr) => {{
                let mut q = sqlx::query(AssertSqlSafe(sql));
                for v in args {
                    q = q.bind(v);
                }
                q.execute($c).await.map_err(failure)?.rows_affected()
            }};
        }
        let done = match link {
            Link::Dm(_) => return Err(INVALID),
            Link::My(c) => write!(c),
            Link::Pg(c) => write!(c),
        };
        if done != n {
            return Err(UNKNOWN);
        }
        Ok(done)
    }
}
async fn export(link: &mut Link, plan: &Plan, tables: &[Table]) -> Result<u64> {
    let path = plan.path.as_ref().ok_or(FILE)?;
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(if plan.json { "jsonl" } else { "sql" }))
    {
        return Err(FILE);
    }
    for (i, t) in tables.iter().enumerate() {
        plan.meter.table("检查表", i, t);
        standalone(link, t).await?;
    }
    let (out, file) = crate::output::Output::create(path).map_err(|_| FILE)?;
    let file = tokio::fs::File::from_std(file);
    let mut writer = BufWriter::with_capacity(128 * 1024, file);
    let pg = matches!(link, Link::Pg(_));
    let mut count = 0;
    let mut deferred = String::new();
    if !plan.json && plan.mode != 1 {
        if plan.native_ddl {
            native::start(link, tables, &mut writer).await?;
        }
        let mut incompatible = false;
        for (i, t) in tables.iter().enumerate() {
            plan.meter.table("导出表结构", i, t);
            let (ddl, late) = match native::definition(link, t, plan.native_ddl).await {
                Ok(parts) => parts,
                Err(e) => {
                    plan.progress
                        .lock()
                        .map_err(|_| UNKNOWN)?
                        .push((t.label(!pg), "检查失败"));
                    return Err(e);
                }
            };
            if !plan.native_ddl
                && if matches!(link, Link::Dm(_)) {
                    ddl::decode_dm(&ddl, t).is_err()
                } else {
                    ddl::decode(&ddl, t, pg).is_err()
                }
            {
                plan.progress
                    .lock()
                    .map_err(|_| UNKNOWN)?
                    .push((t.label(!pg), "检查失败"));
                incompatible = true;
                continue;
            }
            if !late.is_empty() {
                if deferred.len() + late.len() > SIZE as usize {
                    return Err("表结构过大。");
                }
                deferred.push_str(late.trim_end_matches(';'));
                deferred.push_str(";\n");
            }
            writer
                .write_all(format!("{};\n", ddl.trim_end_matches(';')).as_bytes())
                .await
                .map_err(|_| FILE)?;
        }
        if incompatible {
            return Err("含无法回导的约束或类型。可改用仅数据或原生 SQL。");
        }
    }
    for (i, t) in tables.iter().enumerate() {
        if plan.mode == 0 {
            break;
        }
        plan.meter.table("导出表数据", i, t);
        let cols = columns(link, t, pg, plan.mode == 0).await?;
        if let Link::Dm(c) = link {
            let rows = dm_export(&mut writer, c, t, plan, &cols).await?;
            plan.meter.rows(rows % 128);
            count += rows;
            continue;
        }
        let names = cols
            .iter()
            .map(|f| ident(&f.name, pg))
            .collect::<Result<Vec<_>>>()?;
        let dest = if pg {
            source(t, true)?
        } else {
            ident(&t.name, false)?
        };
        let extra = if pg { " OVERRIDING SYSTEM VALUE" } else { "" };
        let start = format!("INSERT INTO {dest} ({}){extra} VALUES (", names.join(", "));
        let rows = write_table(&mut writer, t, link, plan, &cols, pg, &start).await?;
        plan.meter.rows(rows % 128);
        count += rows;
        if plan.native_ddl
            && plan.mode == 2
            && !plan.json
            && let Link::Pg(c) = link
        {
            pg_export::sequences(c, t, &mut writer).await?;
        }
    }
    if !plan.meter.finalize("保存文件") {
        return Err("已取消");
    }
    writer
        .write_all(deferred.as_bytes())
        .await
        .map_err(|_| FILE)?;
    writer.flush().await.map_err(|_| FILE)?;
    writer.get_ref().sync_all().await.map_err(|_| FILE)?;
    drop(writer);
    out.publish(path).map_err(|_| FILE)?;
    Ok(count)
}
async fn write_table(
    writer: &mut BufWriter<tokio::fs::File>,
    t: &Table,
    link: &mut Link,
    plan: &Plan,
    cols: &[Field],
    pg: bool,
    start: &str,
) -> Result<u64> {
    let mut count = 0;
    if plan.json || plan.mode != 0 {
        let sql = select(t, cols, pg)?;
        let dialect = if pg {
            Dialect::Postgres
        } else {
            Dialect::Mysql
        };
        let mut encoder = Encoder::new(cols, plan.json, dialect, start)?;
        // This is the text-only SELECT built by select() from quoted names.
        // The transfer owns this connection, including on cancellation.
        let c = match link {
            Link::Pg(c) => {
                return pg_export::export(c, &sql, cols.len(), &mut encoder, writer, &plan.meter)
                    .await;
            }
            Link::My(c) => c,
            Link::Dm(_) => return Err(INVALID),
        };
        let mut rows = sqlx::query(AssertSqlSafe(sql)).fetch(c);
        while let Some(row) = rows.try_next().await.map_err(failure)? {
            let line = encoder.row(|i| row.try_get::<Option<&str>, _>(i).map_err(|_| FORMAT))?;
            writer.write_all(line).await.map_err(|_| FILE)?;
            if count % 512 == 511 {
                tokio::task::yield_now().await;
            }
            count += 1;
            plan.meter.streamed(count);
        }
    }
    Ok(count)
}
pub(in crate::catalog) fn insert(
    t: &Table,
    cols: &[Field],
    records: Vec<Record>,
    pg: bool,
) -> Result<(String, Vec<Option<String>>)> {
    insert_mode(t, cols, records, pg, true)
}
fn insert_mode(
    t: &Table,
    cols: &[Field],
    records: Vec<Record>,
    pg: bool,
    override_identity: bool,
) -> Result<(String, Vec<Option<String>>)> {
    let mut names = vec![];
    let mut args = vec![];
    let mut groups = vec![];
    for mut record in records {
        let mut values = vec![];
        for f in cols {
            let Some(v) = record.remove(&f.name) else {
                continue;
            };
            if v.is_none() && !f.nullable {
                return Err("该字段不允许 NULL。");
            }
            if groups.is_empty() {
                names.push(ident(&f.name, pg)?);
            }
            values.push(wire::parameter(&f.ty, pg, v, &mut args)?);
        }
        if !record.is_empty() {
            return Err(FORMAT);
        }
        groups.push(format!("({})", values.join(",")));
    }
    let dest = source(t, pg)?;
    let sql = if names.is_empty() && pg {
        format!("INSERT INTO {dest} DEFAULT VALUES")
    } else {
        format!(
            "INSERT INTO {dest} ({}){} VALUES {}",
            names.join(","),
            if pg && override_identity {
                " OVERRIDING SYSTEM VALUE"
            } else {
                ""
            },
            groups.join(",")
        )
    };
    Ok((sql, args))
}
fn select(t: &Table, cols: &[Field], pg: bool) -> Result<String> {
    let names = cols
        .iter()
        .map(|f| {
            let id = ident(&f.name, pg)?;
            Ok(if pg {
                format!("{id}::pg_catalog.text")
            } else {
                mysql_text(&id, &f.ty)
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(format!(
        "SELECT {} FROM {}{}",
        names.join(","),
        if pg { "ONLY " } else { "" },
        source(t, pg)?
    ))
}
async fn columns(link: &mut Link, t: &Table, pg: bool, ddl_only: bool) -> Result<Vec<Field>> {
    writable(fields(link, t).await?, pg, ddl_only)
}
fn writable(raw: Vec<Field>, pg: bool, ddl_only: bool) -> Result<Vec<Field>> {
    let cols: Vec<_> = raw.into_iter().filter(|f| !f.generated).collect();
    if !ddl_only
        && (cols.is_empty()
            || pg
                && cols
                    .iter()
                    .any(|f| !pg_builtin(&f.ty) && crate::catalog::types::named(&f.ty).is_none()))
    {
        return Err("表含不支持无损传输的字段类型。");
    }
    Ok(cols)
}
pub async fn list(p: &Profile) -> Result<Vec<Table>> {
    let rows:Vec<(String,String)>=match connect(p,false).await?{
        Link::Pg(mut c)=>sqlx::query_as("SELECT table_schema::text, table_name::text FROM information_schema.tables WHERE table_type='BASE TABLE' AND table_schema !~ '^pg_' AND table_schema <> 'information_schema' ORDER BY 1,2").fetch_all(&mut c).await,
        Link::Dm(mut c)=>Ok(c.rows("SELECT OWNER,TABLE_NAME FROM ALL_TABLES WHERE OWNER=? ORDER BY TABLE_NAME",&[&p.database]).await?.into_iter().map(|r|(r[0].clone().unwrap_or_default(),r[1].clone().unwrap_or_default())).collect()),Link::My(mut c)=>sqlx::query_as("SELECT TABLE_SCHEMA,TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_TYPE='BASE TABLE' ORDER BY TABLE_NAME").fetch_all(&mut c).await,
    }.map_err(failure)?;
    Ok(rows
        .into_iter()
        .map(|(schema, name)| Table {
            schema,
            name,
            base: true,
            comment: String::new(),
        })
        .collect())
}
pub(super) async fn dispatch(link: &mut Link, p: &Profile, plan: &Plan) -> Result<u64> {
    if p.database.is_empty() {
        return Err(INVALID);
    }
    let tables = if plan.tables.is_empty() {
        plan.table.as_slice()
    } else {
        &plan.tables
    };
    for t in tables {
        Plan::new(plan.op, Some(t.clone())).check(p)?;
    }
    configure(link, plan.op == Action::Import).await?;
    if plan.op == Action::Import {
        let path = plan.path.as_ref().ok_or(FILE)?;
        if path
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case("sql"))
        {
            return script::import(link, p, plan, path).await;
        }
        if !path
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case("jsonl"))
        {
            return Err(FORMAT);
        }
        let mut single = plan.clone();
        if single.table.is_none() {
            let name = path.file_stem().and_then(|s| s.to_str()).ok_or(FILE)?;
            let mut all = list(p)
                .await?
                .into_iter()
                .filter(|t| t.name == name || t.label(false) == name);
            single.table = all.next();
            if single.table.is_none() || all.next().is_some() {
                return Err("请用表名或模式.表名命名 JSONL，或从目标表导入。");
            }
            single.check(p)?;
        }
        return run(link, &single).await;
    }
    if tables.is_empty() || (plan.json && (tables.len() != 1 || plan.mode != 1)) {
        return Err(INVALID);
    }
    if plan.op.sync() {
        return sync::run(link, p, plan, tables).await;
    }
    export(link, plan, tables).await
}
pub(super) async fn run(link: &mut Link, plan: &Plan) -> Result<u64> {
    let pg = matches!(link, Link::Pg(_));
    if plan.op == Action::Insert {
        configure(link, true).await?;
    }
    let t = plan.target()?;
    let raw = fields(link, t).await?;
    if plan.op == Action::Insert && plan.fields != raw {
        return Err("表结构已变化，请重新打开。");
    }
    let cols = writable(raw, pg, false)?;
    let mut reader = None;
    let mut single = None;
    if plan.op == Action::Insert {
        let mut record = Record::new();
        for (f, v) in plan.fields.iter().zip(&plan.values) {
            if v.mode == 0 {
                continue;
            }
            record.insert(
                f.name.clone(),
                match v.mode {
                    1 => Some(v.text.clone()),
                    2 => None,
                    _ => return Err(INVALID),
                },
            );
        }
        single = Some(record);
    } else {
        let path = plan.path.as_ref().ok_or(FILE)?;
        let file = tokio::fs::File::open(path).await.map_err(|_| FILE)?;
        let meta = file.metadata().await.map_err(|_| FILE)?;
        if !meta.is_file() {
            return Err(FILE);
        }
        plan.meter.focus(t);
        reader = Some((
            BufReader::with_capacity(128 * 1024, file),
            meter::Reader::new(&plan.meter, meta.len(), false),
        ));
    }
    check_table(link, t).await?;
    exec(link, "BEGIN".into()).await?;
    let mut count = 0;
    let mut batch = Batch::default();
    if let Some(row) = single {
        count += batch.push(link, t, &cols, row).await?;
    }
    if let Some((mut input, mut progress)) = reader {
        let mut line = Vec::new();
        loop {
            line.clear();
            let len = (&mut input)
                .take(SIZE + 1)
                .read_until(b'\n', &mut line)
                .await
                .map_err(|_| FORMAT)?;
            if len == 0 {
                break;
            }
            progress.advance(len);
            if len as u64 > SIZE {
                return Err(LARGE);
            }
            let s = std::str::from_utf8(&line).map_err(|_| FORMAT)?.trim();
            if !s.is_empty() {
                let mut row = decode(s)?;
                if matches!(link, Link::My(_)) {
                    for f in &cols {
                        if f.ty == "bit"
                            && let Some(Some(v)) = row.get_mut(&f.name)
                        {
                            *v = wire::json_bits(v)?;
                        }
                    }
                }
                let n = batch.push(link, t, &cols, row).await?;
                plan.meter.rows(n);
                count += n;
            }
        }
    }
    let n = batch.flush(link, t, &cols).await?;
    plan.meter.rows(n);
    count += n;
    if count == 0 {
        return Err("文件没有可导入的数据。");
    }
    if plan.op == Action::Import {
        plan.meter.phase("提交中");
        advance_sequences(link, t).await?;
    }
    exec(link, "COMMIT".into()).await.map_err(|_| UNKNOWN)?;
    Ok(count)
}

#[cfg(test)]
pub(super) async fn roundtrip(p: &Profile, t: &Table) -> Result<()> {
    let mut db = Plan::new(Action::CreateDb, None);
    db.name = "fd_dest".into();
    execute(p, &db).await?;
    let mut q = p.clone();
    q.database.clone_from(&db.name);
    let mut other = Plan::new(Action::Create, None);
    other.name = "other".into();
    other.columns[0].name = "pk".into();
    other.columns[0].primary = true;
    execute(p, &other).await?;
    let second = Table {
        name: other.name,
        ..t.clone()
    };
    if p.driver == "postgres" {
        let mut test = connect(p, false).await?;
        let name = source(&second, true)?;
        exec(
            &mut test,
            format!("ALTER TABLE {name} ADD COLUMN stamp bigint GENERATED ALWAYS AS IDENTITY, ADD COLUMN auto_id bigserial"),
        )
        .await?;
        exec(
            &mut test,
            format!("CREATE INDEX idx_stamp ON {name} (stamp DESC)"),
        )
        .await?;
        exec(
            &mut test,
            format!(
                "INSERT INTO {name} (pk,stamp,auto_id) OVERRIDING SYSTEM VALUE VALUES (1,200,700)"
            ),
        )
        .await?;
    }
    let mut export = Plan::new(Action::Export, None);
    export.tables = vec![t.clone(), second.clone()];
    let path = std::env::temp_dir().join(format!("fdshell-bundle-{}.sql", std::process::id()));
    export.path = Some(path.clone());
    let expected = if p.driver == "postgres" { 2 } else { 1 };
    assert_eq!(execute(p, &export).await?, expected);
    let mut load = Plan::new(Action::Import, None);
    load.path = Some(path.clone());
    assert!(execute(&q, &load).await.is_err());
    load.with_ddl = true;
    let result = execute(&q, &load).await;
    std::fs::remove_file(path).map_err(|_| FILE)?;
    assert_eq!(result?, expected);
    if p.driver == "postgres" {
        let mut target = connect(&q, false).await?;
        let name = source(&second, true)?;
        let Link::Pg(c) = &mut target else {
            return Err(INVALID);
        };
        let next: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            "INSERT INTO {name} (pk) VALUES (2) RETURNING stamp"
        )))
        .fetch_one(c)
        .await
        .map_err(failure)?;
        assert_eq!(next, 201);
        let Link::Pg(c) = &mut target else {
            return Err(INVALID);
        };
        let serial: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT auto_id FROM {name} WHERE pk=2"
        )))
        .fetch_one(c)
        .await
        .map_err(failure)?;
        assert_eq!(serial, 701);
    }
    assert_eq!(list(&q).await?.len(), 2);
    let pg = p.driver == "postgres";
    let mut target = t.clone();
    if !pg {
        target.schema.clone_from(&q.database);
    }
    let mut dest = connect(&q, false).await?;
    let label = source(&target, pg)?;
    exec(&mut dest, format!("UPDATE {label} SET payload=NULL")).await?;
    exec(&mut dest, format!("INSERT INTO {label}(id) VALUES (1)")).await?;
    let mut sync = Plan::new(Action::SyncData, Some(t.clone()));
    sync.destination = Some(q.clone());
    assert_eq!(execute(p, &sync).await?, 1);
    assert_eq!(execute(p, &sync).await?, 0);
    sync.mirror = true;
    assert_eq!(execute(p, &sync).await?, 1);
    exec(&mut dest, format!("DROP TABLE {label}")).await?;
    drop(dest);
    sync.op = Action::SyncSchema;
    assert_eq!(execute(p, &sync).await?, 1);
    assert_eq!(execute(p, &sync).await?, 0);
    sync.op = Action::SyncData;
    assert_eq!(execute(p, &sync).await?, 1);
    sync.destination = Some(p.clone());
    assert!(execute(p, &sync).await.is_err());
    let precision = Table {
        name: "fd_types".into(),
        ..t.clone()
    };
    let mut src = connect(p, false).await?;
    let mut dst = connect(&q, false).await?;
    exec(
        &mut src,
        "CREATE TABLE fd_types (id BIGINT PRIMARY KEY, n DECIMAL(12,4))".into(),
    )
    .await?;
    exec(
        &mut dst,
        "CREATE TABLE fd_types (id BIGINT PRIMARY KEY, n DECIMAL(12,2))".into(),
    )
    .await?;
    exec(&mut src, "INSERT INTO fd_types VALUES (1, 1.2345)".into()).await?;
    let mut incompatible = Plan::new(Action::SyncData, Some(precision.clone()));
    incompatible.destination = Some(q.clone());
    assert_eq!(
        execute(p, &incompatible).await,
        Err("字段类型、精度或主键不匹配，请先核对两端结构。")
    );
    let extra = Table {
        name: "fd_first".into(),
        ..t.clone()
    };
    exec(
        &mut src,
        "CREATE TABLE fd_first (id BIGINT PRIMARY KEY)".into(),
    )
    .await?;
    let mut changes = Plan::new(Action::SyncSchema, None);
    changes.destination = Some(q.clone());
    changes.tables = vec![extra, precision.clone()];
    assert!(execute(p, &changes).await.is_err());
    assert!(!list(&q).await?.iter().any(|v| v.name == "fd_first"));
    if !pg {
        let receipt = changes.progress.lock().map_err(|_| UNKNOWN)?.clone();
        assert_eq!(
            receipt.iter().map(|item| item.1).collect::<Vec<_>>(),
            ["未执行", "检查失败"]
        );
        let bad = load.path.as_ref().ok_or(FILE)?;
        let mut file = std::fs::File::create_new(bad).map_err(|_| FILE)?;
        std::io::Write::write_all(
            &mut file,
            b"CREATE TABLE fd_first (id BIGINT);\nCREATE TABLE fd_bad (id BIGINT, CHECK (id>1));\n",
        )
        .map_err(|_| FILE)?;
        drop(file);
        let rejected = execute(&q, &load).await;
        std::fs::remove_file(bad).map_err(|_| FILE)?;
        assert!(rejected.is_err());
        assert!(!list(&q).await?.iter().any(|v| v.name == "fd_first"));
    }
    exec(&mut src, "DROP TABLE fd_first".into()).await?;
    if pg {
        exec(
            &mut src,
            "CREATE TABLE fd_child () INHERITS (fd_types)".into(),
        )
        .await?;
        assert!(
            execute(p, &Plan::new(Action::Empty, Some(precision)))
                .await
                .is_err()
        );
        exec(&mut src, "DROP TABLE fd_child".into()).await?;
    }
    exec(&mut src, "DROP TABLE fd_types".into()).await?;
    drop(dst);
    q.protect = true;
    sync.destination = Some(q.clone());
    assert!(execute(p, &sync).await.is_err());
    q.protect = false;
    execute(&q, &Plan::new(Action::DropDb, None)).await?;
    eprintln!("database SQL roundtrip, sync structure, merge, mirror and guards verified");
    Ok(())
}

use crate::catalog::dm;
fn dm_binary(f: &Field) -> bool {
    dm::binary(&f.ty)
}
async fn dm_insert(
    c: &mut dm::Session,
    t: &Table,
    cols: &[Field],
    rows: Vec<Record>,
) -> Result<u64> {
    let first = rows.first().ok_or(FORMAT)?;
    let fields = first
        .keys()
        .map(|key| {
            cols.iter()
                .find(|f| &f.name == key && !f.generated)
                .ok_or(FORMAT)
        })
        .collect::<Result<Vec<_>>>()?;
    if fields.is_empty() || rows.iter().any(|r| !r.keys().eq(first.keys())) {
        return Err(FORMAT);
    }
    let table = source(t, true)?;
    let metadata = dm::columns(c, t).await?;
    let scales = metadata
        .iter()
        .map(|r| (dm::at(r, 0), dm::at(r, 3)))
        .collect::<BTreeMap<_, _>>();
    for record in &rows {
        for (value, field) in record.values().zip(&fields) {
            if let Some(value) = value {
                wire::validate_dm(&field.ty, value)?;
                precision::check_dm(
                    &field.ty,
                    scales.get(field.name.as_str()).ok_or(FORMAT)?,
                    value,
                )?;
            }
        }
    }
    let identity = metadata
        .iter()
        .any(|r| dm::at(r, 8) == "1" && first.contains_key(dm::at(r, 0)));
    let names = fields
        .iter()
        .map(|f| ident(&f.name, true))
        .collect::<Result<Vec<_>>>()?
        .join(", ");
    let sql = format!(
        "INSERT INTO {table} ({names}) VALUES ({})",
        vec!["?"; fields.len()].join(", ")
    );
    if identity {
        c.exec(&format!("SET IDENTITY_INSERT {table} ON"), &[])
            .await?;
    }
    let mut count = 0;
    for mut record in rows {
        let mut expressions = None;
        for (i, (v, f)) in record.values_mut().zip(&fields).enumerate() {
            if let Some(value) = v
                && let Some((zoned, digits)) = wire::dm_nanos(&f.ty, value)?
            {
                value.insert_str(20 + digits, &"00"[..9 - digits]);
                let args = expressions.get_or_insert_with(|| vec!["?"; fields.len()]);
                args[i] = if zoned {
                    "TO_TIMESTAMP_TZ(?, 'YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM')"
                } else {
                    "TO_TIMESTAMP(?, 'YYYY-MM-DD HH24:MI:SS.FF9')"
                };
            }
        }
        let custom = expressions
            .map(|args| format!("INSERT INTO {table} ({names}) VALUES ({})", args.join(", ")));
        let args = record
            .values()
            .zip(&fields)
            .map(|(v, f)| (v.as_deref(), dm_binary(f)))
            .collect::<Vec<_>>();
        if c.exec(custom.as_deref().unwrap_or(&sql), &args).await? != 1 {
            return Err(UNKNOWN);
        }
        count += 1;
    }
    if identity {
        c.exec(&format!("SET IDENTITY_INSERT {table} OFF"), &[])
            .await?;
    }
    Ok(count)
}
async fn dm_export(
    w: &mut BufWriter<tokio::fs::File>,
    c: &mut dm::Session,
    t: &Table,
    plan: &Plan,
    cols: &[Field],
) -> Result<u64> {
    let table = source(t, true)?;
    let names = cols
        .iter()
        .map(|f| ident(&f.name, true))
        .collect::<Result<Vec<_>>>()?
        .join(", ");
    let identity = !plan.json && dm::columns(c, t).await?.iter().any(|r| dm::at(r, 8) == "1");
    if identity {
        w.write_all(format!("SET IDENTITY_INSERT {table} ON;\n").as_bytes())
            .await
            .map_err(|_| FILE)?;
    }
    let n = c
        .begin_rows(&format!("SELECT {names} FROM {table}"), &[])
        .await?
        .len();
    if n != cols.len() {
        return Err(FORMAT);
    }
    let mut count = 0;
    let start = format!("INSERT INTO {table} ({names}) VALUES (");
    let mut encoder = Encoder::new(cols, plan.json, Dialect::Dm, &start)?;
    while let Some(row) = c.next(n).await? {
        let line = encoder.row(|i| row.get(i).map(|v| v.as_deref()).ok_or(FORMAT))?;
        w.write_all(line).await.map_err(|_| FILE)?;
        count += 1;
        plan.meter.streamed(count);
    }
    if identity {
        w.write_all(format!("SET IDENTITY_INSERT {table} OFF;\n").as_bytes())
            .await
            .map_err(|_| FILE)?;
    }
    Ok(count)
}

pub(super) fn dm_clone(t: &Table, raw: &str, dest: &str) -> Result<Vec<String>> {
    let s = ddl::decode_dm(raw, t)?;
    let mut target = t.clone();
    target.name = dest.into();
    ddl::creation(&target, &s, false, true)
}
