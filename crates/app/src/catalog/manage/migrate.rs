//! Cross-engine copy into absent tables. Recheck the entire reviewed plan before any DDL.
use super::*;
use crate::catalog::dm;
use futures_util::TryStreamExt;
use sqlx::Row;
use std::{collections::HashSet, sync::Arc};
mod types;
use Engine::{Dm, Mysql, Pg};
use types::{Column as Spec, Engine, Wire, mapping};
const CONFLICT: &str = "目标存在同名表或选择了重名表，未覆盖。";
const CHANGED: &str = "迁移范围或结构已改变，请重新预检。";
const FAILED: &str = "迁移失败，请核对字段、约束及目标库中已完成的表。";
const MISMATCH: &str = "迁移行数不一致，已停止。";
#[derive(Clone, PartialEq, Eq)]
struct Job {
    table: Table,
    columns: Vec<Spec>,
    types: Vec<(String, Wire)>,
    ddl: String,
    dest: String,
}
#[derive(Clone, PartialEq, Eq)]
pub struct Blueprint {
    pub lines: Vec<String>,
    jobs: Vec<Job>,
    src: Profile,
    dst: Profile,
    mode: usize,
}
fn check<'a>(p: &Profile, plan: &'a Plan) -> Result<(&'a Profile, &'a str)> {
    plan.check(p)?;
    let dst = plan.destination.as_ref().ok_or(INVALID)?;
    let schema = if dst.driver == "postgres" {
        plan.schema.trim()
    } else {
        &dst.database
    };
    if plan.op != Action::Migrate
        || plan.tables.is_empty()
        || !matches!(plan.mode, 0 | 2)
        || plan.mirror
        || !dst.valid()
        || p.database.is_empty()
        || dst.database.is_empty()
        || schema.is_empty()
        || (p.driver == dst.driver && p.driver != "dm")
        || (p.target().eq_ignore_ascii_case(&dst.target())
            && p.database.eq_ignore_ascii_case(&dst.database))
    {
        return Err(INVALID);
    }
    Plan::new(Action::Create, None).check(dst)?;
    let sys = schema.to_ascii_lowercase();
    if dst.protect
        || sys.starts_with("pg_")
        || matches!(
            sys.as_str(),
            "mysql" | "sys" | "information_schema" | "performance_schema" | "syssso" | "sysauditor"
        )
    {
        return Err(PROTECTED);
    }
    Ok((dst, schema))
}
pub async fn review(p: &Profile, plan: &Plan) -> Result<Blueprint> {
    let (dst, _) = check(p, plan)?;
    let mut from = connect(p, false).await?;
    let mut to = connect(dst, false).await?;
    inspect(p, plan, &mut from, &mut to).await
}
async fn inspect(p: &Profile, plan: &Plan, from: &mut Link, to: &mut Link) -> Result<Blueprint> {
    let (dst, schema) = check(p, plan)?;
    let engine = Engine::parse(&dst.driver)?;
    let source = Engine::parse(&p.driver)?;
    let mut seen = HashSet::new();
    let mut jobs = vec![];
    let mut lines = vec![];
    let existing = names(to, schema).await?;
    for (i, t) in plan.tables.iter().enumerate() {
        plan.meter.table("检查表", i, t);
        let name = if engine == Mysql {
            t.name.to_lowercase()
        } else {
            t.name.clone()
        };
        if existing.contains(&name) || !seen.insert(name) {
            progress(plan, t, "检查失败")?;
            return Err(CONFLICT);
        }
        if !t.base
            || p.driver != "postgres" && p.database != t.schema
            || t.schema.starts_with("pg_")
            || t.schema == "information_schema"
        {
            return Err(INVALID);
        }
        let dest = engine.full(schema, &t.name)?;
        let columns = describe_source(from, t).await?;
        let types = columns
            .iter()
            .map(|c| mapping(c, source, engine))
            .collect::<Result<Vec<_>>>()
            .inspect_err(|_| {
                let _ = progress(plan, t, "检查失败");
            })?;
        let mut defs = vec![];
        let mut pk = vec![];
        let mut column_names = HashSet::new();
        for (c, (ty, _)) in columns.iter().zip(&types) {
            // MySQL column names are case-insensitive even for quoted identifiers.
            if engine == Mysql && !column_names.insert(c.name.to_lowercase()) {
                progress(plan, t, "检查失败")?;
                return Err(types::INCOMPATIBLE);
            }
            let id = engine.quote(&c.name)?;
            if c.key > 0 {
                pk.push((c.key, id.clone()));
            }
            let required = if c.nullable && c.key == 0 {
                ""
            } else {
                " NOT NULL"
            };
            defs.push(format!("{id} {ty}{required}"));
            lines.push(format!(
                "{}.{}  ·  {}  →  {ty}{required}{}",
                t.label(false),
                c.name,
                c.raw,
                if c.key > 0 { "  PK" } else { "" }
            ));
        }
        pk.sort_unstable();
        if !pk.is_empty() {
            defs.push(format!(
                "PRIMARY KEY ({})",
                pk.into_iter().map(|v| v.1).collect::<Vec<_>>().join(", ")
            ));
        }
        let ddl = format!(
            "CREATE TABLE {dest} ({}){}",
            defs.join(", "),
            if engine == Mysql {
                " ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin"
            } else {
                ""
            }
        );
        jobs.push(Job {
            table: t.clone(),
            columns,
            types,
            ddl,
            dest,
        });
    }
    Ok(Blueprint {
        jobs,
        lines,
        src: p.clone(),
        dst: dst.clone(),
        mode: plan.mode,
    })
}
async fn names(link: &mut Link, schema: &str) -> Result<HashSet<String>> {
    let list = match link {
        Link::My(c) => sqlx::query_scalar::<_, String>(
            "SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE()",
        )
        .fetch_all(c)
        .await
        .map_err(failure)?
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect(),
        Link::Pg(c) => {
            let allowed:bool=sqlx::query_scalar("SELECT COALESCE(pg_catalog.has_schema_privilege(pg_catalog.to_regnamespace(pg_catalog.quote_ident($1)), 'CREATE'),false)").bind(schema).fetch_one(&mut *c).await.map_err(failure)?;
            if !allowed {
                return Err(PROTECTED);
            }
            sqlx::query_scalar::<_,String>("SELECT c.relname::text FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname=$1").bind(schema).fetch_all(c).await.map_err(failure)?
        }
        Link::Dm(c) => c
            .rows(
                "SELECT OBJECT_NAME FROM ALL_OBJECTS WHERE OWNER=?",
                &[schema],
            )
            .await?
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .collect(),
    };
    Ok(list.into_iter().collect())
}
type Raw = (String, String, String, String, String, String, String);
async fn describe_source(link: &mut Link, t: &Table) -> Result<Vec<Spec>> {
    standalone(link, t).await?;
    let pg = matches!(link, Link::Pg(_));
    let rows:Vec<Raw>=match link{
 Link::My(c)=>sqlx::query_as(r#"SELECT c.COLUMN_NAME,CASE WHEN c.DATA_TYPE='bit' THEN c.COLUMN_TYPE WHEN LOCATE('unsigned',c.COLUMN_TYPE)>0 AND c.DATA_TYPE NOT IN ('decimal','double','float') THEN CONCAT(c.DATA_TYPE,' unsigned') ELSE c.DATA_TYPE END,CAST(COALESCE(c.NUMERIC_PRECISION,c.CHARACTER_MAXIMUM_LENGTH,0) AS CHAR),CAST(COALESCE(c.NUMERIC_SCALE,c.DATETIME_PRECISION,0) AS CHAR),c.IS_NULLABLE,CAST(COALESCE(k.ORDINAL_POSITION,0) AS CHAR),IF(c.GENERATION_EXPRESSION='','N','Y')
 FROM information_schema.COLUMNS c JOIN information_schema.TABLES t ON t.TABLE_SCHEMA=c.TABLE_SCHEMA AND t.TABLE_NAME=c.TABLE_NAME AND t.TABLE_TYPE='BASE TABLE'
 LEFT JOIN information_schema.KEY_COLUMN_USAGE k ON k.TABLE_SCHEMA=c.TABLE_SCHEMA AND k.TABLE_NAME=c.TABLE_NAME AND k.COLUMN_NAME=c.COLUMN_NAME AND k.CONSTRAINT_NAME='PRIMARY'
 WHERE c.TABLE_SCHEMA=DATABASE() AND c.TABLE_NAME=? ORDER BY c.ORDINAL_POSITION"#).bind(&t.name).fetch_all(c).await.map_err(failure)?,
 Link::Pg(c)=>sqlx::query_as(r#"SELECT c.column_name::text,CASE WHEN c.data_type='ARRAY' AND c.udt_schema='pg_catalog' THEN c.udt_name::text ELSE c.data_type::text END,COALESCE(c.numeric_precision,c.character_maximum_length,0)::text,COALESCE(c.numeric_scale,c.datetime_precision,0)::text,c.is_nullable::text,CASE WHEN array_position(i.indkey::smallint[],c.ordinal_position::smallint)<i.indnkeyatts THEN (array_position(i.indkey::smallint[],c.ordinal_position::smallint)+1)::text ELSE '0' END,CASE WHEN c.is_generated='NEVER' THEN 'N' ELSE 'Y' END
 FROM information_schema.columns c JOIN pg_catalog.pg_namespace n ON n.nspname=c.table_schema JOIN pg_catalog.pg_class r ON r.relnamespace=n.oid AND r.relname=c.table_name AND r.relkind='r' AND NOT r.relrowsecurity
 AND NOT EXISTS (
    SELECT 1 FROM pg_catalog.pg_attribute a
    WHERE a.attrelid=r.oid AND a.attnum>0 AND NOT a.attisdropped
      AND NOT pg_catalog.has_column_privilege(r.oid, a.attnum, 'SELECT')
 )
 LEFT JOIN pg_catalog.pg_index i ON i.indrelid=r.oid AND i.indisprimary
 WHERE c.table_schema=$1 AND c.table_name=$2 ORDER BY c.ordinal_position"#).bind(&t.schema).bind(&t.name).fetch_all(c).await.map_err(failure)?,
 Link::Dm(c)=>{
 if c.rows("SELECT 1 FROM ALL_TABLES WHERE OWNER=? AND TABLE_NAME=?",&[&t.schema,&t.name]).await?.is_empty(){return Err(INVALID)}
 dm::columns(c,t).await?.iter().map(|r|{
 let s=|i|dm::at(r,i).to_owned();
 let ty=if dm::at(r,1)=="BIT"{"dm-bit".into()}else{s(1)};
 (s(0),ty,s(2),s(3),s(4),s(5),s(9))}).collect()
 }
 };
    if rows.is_empty() {
        return Err(INVALID);
    }
    Ok(rows
        .into_iter()
        .map(|(name, raw, p, s, n, k, g)| Spec {
            name,
            size: p.parse().unwrap_or(i32::MAX),
            // A DM NUMBER with no declared scale is not an integer.
            scale: if pg && raw == "numeric" {
                transfer::pg_scale(s.parse().unwrap_or(i32::MIN))
            } else {
                s.parse().unwrap_or(i32::MIN)
            },
            raw,
            nullable: matches!(n.as_str(), "YES" | "Y"),
            key: k.parse().unwrap_or(0),
            generated: g == "Y" || g == "YES",
        })
        .collect())
}
fn progress(plan: &Plan, t: &Table, state: &'static str) -> Result<()> {
    plan.progress
        .lock()
        .map_err(|_| UNKNOWN)?
        .push((t.label(false), state));
    Ok(())
}
async fn command(link: &mut Link, sql: &str) -> Result<()> {
    match link {
        Link::Pg(c) => {
            sqlx::query(AssertSqlSafe(sql.to_owned()))
                .execute(c)
                .await
                .map_err(failure)?;
        }
        Link::My(c) => {
            sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
                .execute(c)
                .await
                .map_err(failure)?;
        }
        Link::Dm(c) => match sql {
            "BEGIN" => c.transaction(2).await?,
            "COMMIT" => c.transaction(3).await?,
            "ROLLBACK" => c.transaction(4).await?,
            _ => {
                c.exec(sql, &[]).await?;
            }
        },
    }
    Ok(())
}
pub async fn run(p: &Profile, plan: &Plan) -> Result<u64> {
    let (dst, _) = check(p, plan)?;
    let expected = plan.mapping.as_ref().ok_or(CHANGED)?;
    if !expected.src.same_target(p) || !expected.dst.same_target(dst) || plan.mode != expected.mode
    {
        return Err(CHANGED);
    }
    let mut src = connect(p, false).await?;
    let mut target = connect(dst, false).await?;
    if &inspect(p, plan, &mut src, &mut target).await? != expected {
        return Err(CHANGED);
    }
    let a = Engine::parse(&p.driver)?;
    let b = Engine::parse(&dst.driver)?;
    transfer::configure(&mut src, false).await?;
    transfer::configure(&mut target, true).await?;
    let mut total = 0;
    for (i, job) in expected.jobs.iter().enumerate() {
        plan.meter.table("新建表", i, &job.table);
        let result = async {
            if b == Pg {
                command(&mut target, "BEGIN").await?;
            } else {
                plan.meter.non_atomic();
            }
            command(&mut target, &job.ddl).await?;
            if b != Pg {
                command(&mut target, "BEGIN").await?;
            }
            let n = if plan.mode == 2 {
                plan.meter.phase("迁移表数据");
                copy(job, &mut src, &mut target, a, b, &plan.meter).await?
            } else {
                0
            };
            plan.meter.phase("核对行数");
            let sql = format!("SELECT COUNT(*) FROM {}", job.dest);
            let actual = match &mut target {
                Link::My(c) => sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql))
                    .fetch_one(c)
                    .await
                    .map_err(failure)? as u64,
                Link::Pg(c) => sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql))
                    .fetch_one(c)
                    .await
                    .map_err(failure)? as u64,
                Link::Dm(c) => c
                    .rows(&sql, &[])
                    .await?
                    .first()
                    .and_then(|row| dm::at(row, 0).parse().ok())
                    .ok_or(MISMATCH)?,
            };
            if n != actual {
                return Err(MISMATCH);
            }
            plan.meter.phase("提交中");
            command(&mut target, "COMMIT").await.map_err(|_| UNKNOWN)?;
            Ok(n)
        }
        .await;
        match result {
            Ok(n) => {
                total += n;
                progress(plan, &job.table, "已完成")?
            }
            Err(e) => {
                let _ = command(&mut target, "ROLLBACK").await;
                progress(plan, &job.table, "失败")?;
                return Err(e);
            }
        }
    }
    Ok(total)
}

impl Job {
    fn select(&self, src: Engine) -> Result<String> {
        let names = self
            .columns
            .iter()
            .zip(&self.types)
            .map(|(c, (_, wire))| {
                let id = src.quote(&c.name)?;
                Ok(match (src, wire) {
                    (Pg, Wire::Binary) => format!("pg_catalog.encode({id},'hex')"),
                    (Pg, _) => format!("{id}::pg_catalog.text"),
                    (Mysql, Wire::Binary) => {
                        format!("CAST(HEX({id}) AS CHAR CHARACTER SET utf8mb4)")
                    }
                    (Mysql, Wire::Bits(n)) => {
                        format!("CAST(LPAD(BIN({id}),{n},'0') AS CHAR CHARACTER SET utf8mb4)")
                    }
                    (Mysql, Wire::Instant) => {
                        format!("CONCAT(CAST({id} AS CHAR CHARACTER SET utf8mb4),'+00:00')")
                    }
                    (Mysql, Wire::Boolean) => format!("CAST(CAST({id} AS UNSIGNED) AS CHAR)"),
                    (Mysql, _) => crate::catalog::types::mysql_text(&id, &c.raw),
                    (Dm, _) => id,
                })
            })
            .collect::<Result<Vec<_>>>()?
            .join(", ");
        Ok(format!(
            "SELECT {names} FROM {}{}",
            if src == Pg { "ONLY " } else { "" },
            src.full(&self.table.schema, &self.table.name)?
        ))
    }
    fn insert(&self, b: Engine, count: usize) -> Result<String> {
        let names = self
            .columns
            .iter()
            .map(|c| b.quote(&c.name))
            .collect::<Result<Vec<_>>>()?
            .join(", ");
        let groups = (0..count)
            .map(|offset| {
                let args = self
                    .types
                    .iter()
                    .enumerate()
                    .map(|(i, (ty, w))| match (b, w) {
                        (Pg, Wire::Binary) => format!(
                            "pg_catalog.decode({}{}::text,'hex')",
                            '$',
                            offset * self.types.len() + i + 1
                        ),
                        (Pg, _) => {
                            format!("{}{}::text::{ty}", '$', offset * self.types.len() + i + 1)
                        }
                        (Mysql, Wire::Binary) => "UNHEX(?)".into(),
                        _ => "?".into(),
                    })
                    .collect::<Vec<_>>();
                format!("({})", args.join(", "))
            })
            .collect::<Vec<_>>();
        Ok(format!(
            "INSERT INTO {} ({names}) VALUES {}",
            self.dest,
            groups.join(", ")
        ))
    }
}

// A byte-limited batch or the final batch can have fewer placeholders.
// Keep one statement for this table and target, never the bound values.
struct Inserts<'a> {
    job: &'a Job,
    target: Engine,
    cached: Option<(usize, Arc<str>)>,
}
impl<'a> Inserts<'a> {
    fn new(job: &'a Job, target: Engine) -> Self {
        Self {
            job,
            target,
            cached: None,
        }
    }
    fn statement(&mut self, count: usize) -> Result<Arc<str>> {
        if let Some((n, sql)) = &self.cached
            && *n == count
        {
            return Ok(Arc::clone(sql));
        }
        let sql: Arc<str> = self.job.insert(self.target, count)?.into();
        self.cached = Some((count, Arc::clone(&sql)));
        Ok(sql)
    }
    async fn flush(&mut self, link: &mut Link, rows: &mut Vec<dm::Values>) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let sql = self.statement(rows.len())?;
        for row in &mut *rows {
            if row.len() != self.job.columns.len() {
                return Err(MISMATCH);
            }
            for (v, (_, wire)) in row.iter_mut().zip(&self.job.types) {
                let Some(s) = v else { continue };
                if matches!(wire, Wire::Binary) && !transfer::valid_hex(s) {
                    return Err(FAILED);
                }
                if let Wire::Bits(n) = wire
                    && (s.len() != usize::from(*n) || !transfer::valid_bits(s))
                {
                    return Err(FAILED);
                }
                if *wire == Wire::Zoned && !transfer::has_offset(s) {
                    return Err(FAILED);
                }
                if *wire == Wire::Boolean {
                    *s = match s.as_str() {
                        "true" | "t" | "1" => "1",
                        "false" | "f" | "0" => "0",
                        _ => return Err(FAILED),
                    }
                    .into();
                }
                if s.contains('\0') || s.len() > 16 << 20 {
                    return Err(FAILED);
                }
            }
        }
        macro_rules! write {
            ($c:expr) => {{
                let mut q = sqlx::query(AssertSqlSafe(sql));
                for v in rows.iter().flatten() {
                    q = q.bind(v.as_deref());
                }
                q.execute($c).await.map_err(|_| FAILED)?.rows_affected()
            }};
        }
        let n = match link {
            Link::My(c) => write!(c),
            Link::Pg(c) => write!(c),
            Link::Dm(c) => {
                let args = rows
                    .iter()
                    .flatten()
                    .zip(self.job.types.iter().cycle())
                    .map(|(v, (_, w))| (v.as_deref(), *w == Wire::Binary))
                    .collect::<Vec<_>>();
                c.exec(&sql, &args).await?
            }
        };
        if n != rows.len() as u64 {
            return Err(MISMATCH);
        }
        rows.clear();
        Ok(())
    }
}
async fn copy(
    job: &Job,
    src: &mut Link,
    dst: &mut Link,
    a: Engine,
    b: Engine,
    meter: &meter::Meter,
) -> Result<u64> {
    let sql = job.select(a)?;
    let mut pending = vec![];
    let mut bytes = 0;
    let batch = (4096 / job.columns.len()).clamp(1, 128);
    let mut inserts = Inserts::new(job, b);
    macro_rules! push {
        ($row:expr) => {{
            let next: dm::Values = $row;
            bytes += next.iter().flatten().map(String::len).sum::<usize>();
            pending.push(next);
            if pending.len() >= batch || bytes >= 1024 * 1024 {
                let written = pending.len();
                inserts.flush(dst, &mut pending).await?;
                meter.rows(written as u64);
                bytes = 0;
            }
        }};
    }
    let mut n = 0;
    macro_rules! stream {
        ($c:expr) => {{
            let mut rows = sqlx::query(AssertSqlSafe(sql)).fetch($c);
            while let Some(row) = rows.try_next().await.map_err(failure)? {
                let values = (0..job.columns.len())
                    .map(|i| row.try_get::<Option<String>, _>(i).map_err(failure))
                    .collect::<Result<Vec<_>>>()?;
                push!(values);
                n += 1;
            }
        }};
    }
    match src {
        Link::Pg(c) => stream!(c),
        Link::My(c) => stream!(c),
        Link::Dm(c) => {
            let len = c.begin_rows(&sql, &[]).await?.len();
            if len != job.columns.len() {
                return Err(CHANGED);
            }
            while let Some(row) = c.next(len).await? {
                push!(row);
                n += 1;
            }
        }
    }
    let written = pending.len();
    inserts.flush(dst, &mut pending).await?;
    meter.rows(written as u64);
    Ok(n)
}
#[cfg(test)]
mod tests;
