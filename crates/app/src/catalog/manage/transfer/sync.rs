//! One-way, same-engine transfer. The destination is the only writable link.
use super::*;
async fn keys(link: &mut Link, t: &Table) -> Result<Vec<String>> {
    let names=match link{Link::Dm(_)=>return Err(INVALID),
        Link::Pg(c)=>sqlx::query_scalar::<_,String>("SELECT a.attname::text FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class c ON c.oid=i.indrelid JOIN pg_catalog.pg_namespace n ON c.relnamespace=n.oid CROSS JOIN LATERAL unnest(i.indkey) WITH ORDINALITY k(num,ord) JOIN pg_catalog.pg_attribute a ON a.attrelid=c.oid AND a.attnum=k.num WHERE i.indisprimary AND k.ord<=i.indnkeyatts AND n.nspname=$1 AND c.relname=$2 ORDER BY k.ord").bind(&t.schema).bind(&t.name).fetch_all(c).await,
        Link::My(c)=>sqlx::query_scalar("SELECT COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? AND CONSTRAINT_NAME='PRIMARY' ORDER BY ORDINAL_POSITION").bind(&t.name).fetch_all(c).await
    }.map_err(failure)?;
    if names.is_empty() {
        return Err("数据同步需要两端有相同主键。");
    }
    Ok(names)
}
async fn stage(
    src: &mut Link,
    dst: &mut Link,
    t: &Table,
    temp: &Table,
    cols: &[Field],
    pg: bool,
    meter: &meter::Meter,
) -> Result<()> {
    let sql = select(t, cols, pg)?;
    // Signatures already include both endpoints' precision. Temporary tables
    // need not be present in the driver's information_schema.
    let mut batch = Batch {
        staging: true,
        ..Default::default()
    };
    macro_rules! read {
        ($c:expr) => {{
            let mut stream = sqlx::query(AssertSqlSafe(sql)).fetch($c);
            while let Some(row) = stream.try_next().await.map_err(failure)? {
                let record = cols
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        Ok((
                            f.name.clone(),
                            row.try_get::<Option<String>, _>(i).map_err(failure)?,
                        ))
                    })
                    .collect::<Result<Record>>()?;
                meter.rows(batch.push(dst, temp, cols, record).await?);
            }
        }};
    }
    match src {
        Link::Dm(_) => return Err(INVALID),
        Link::My(c) => read!(c),
        Link::Pg(c) => read!(c),
    }
    meter.rows(batch.flush(dst, temp, cols).await?);
    Ok(())
}
// SQLx decodes a column's base type without typmods. Compare the full
// storage declaration before any target DML, including the staging table.
async fn signatures(link: &mut Link, t: &Table) -> Result<Vec<(String, String)>> {
    match link {Link::Dm(_)=>return Err(INVALID),
        Link::Pg(c)=>sqlx::query_as("SELECT a.attname::text, pg_catalog.concat_ws('|',pg_catalog.format_type(a.atttypid,a.atttypmod),a.attndims,a.attidentity,a.attgenerated,coll.collname) FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class r ON r.oid=a.attrelid JOIN pg_catalog.pg_namespace n ON n.oid=r.relnamespace LEFT JOIN pg_catalog.pg_collation coll ON coll.oid=a.attcollation WHERE n.nspname=$1 AND r.relname=$2 AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum")
            .bind(&t.schema).bind(&t.name).fetch_all(c).await,
        Link::My(c)=>sqlx::query_as("SELECT COLUMN_NAME, CONCAT_WS('|',COLUMN_TYPE,CHARACTER_SET_NAME,COLLATION_NAME,EXTRA) FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? ORDER BY ORDINAL_POSITION")
            .bind(&t.name).fetch_all(c).await,
    }.map_err(failure)
}
async fn compatible(src: &mut Link, dst: &mut Link, t: &Table, d: &Table, pg: bool) -> Result<()> {
    check_table(src, t).await?;
    check_table(dst, d).await?;
    if signatures(src, t).await? != signatures(dst, d).await?
        || columns(src, t, pg, false).await? != columns(dst, d, pg, false).await?
        || keys(src, t).await? != keys(dst, d).await?
    {
        return Err("字段类型、精度或主键不匹配，请先核对两端结构。");
    }
    Ok(())
}
async fn data(
    src: &mut Link,
    dst: &mut Link,
    t: &Table,
    d: &Table,
    pg: bool,
    plan: &Plan,
) -> Result<u64> {
    check_table(src, t).await?;
    check_table(dst, d).await?;
    let pk = keys(src, t).await?;
    let cols = columns(src, t, pg, false).await?;
    if signatures(src, t).await? != signatures(dst, d).await?
        || cols != columns(dst, d, pg, false).await?
        || pk != keys(dst, d).await?
        || pk.iter().any(|k| !cols.iter().any(|f| &f.name == k))
    {
        return Err("字段或主键不一致，请先核对表结构。");
    }
    let name = format!("fd_stage_{:016x}", getrandom::u64().map_err(|_| INVALID)?);
    let tmp = Table {
        schema: if pg {
            "pg_temp".into()
        } else {
            d.schema.clone()
        },
        name: name.clone(),
        ..d.clone()
    };
    let dest = source(d, pg)?;
    let temp = source(&tmp, pg)?;
    let ids = cols
        .iter()
        .map(|f| ident(&f.name, pg))
        .collect::<Result<Vec<_>>>()?;
    let names = ids.join(",");
    let pk = pk
        .iter()
        .map(|k| ident(k, pg))
        .collect::<Result<Vec<_>>>()?;
    let cols_key = pk.join(",");
    let bare = ident(&name, pg)?;
    if pg {
        exec(dst,format!("CREATE TEMPORARY TABLE {bare} ON COMMIT DROP AS SELECT {names} FROM {dest} WITH NO DATA")).await?;
        exec(
            dst,
            format!("ALTER TABLE {temp} ADD PRIMARY KEY ({cols_key})"),
        )
        .await?;
    } else {
        exec(dst,format!("CREATE TEMPORARY TABLE {temp} (PRIMARY KEY ({cols_key})) ENGINE=InnoDB AS SELECT {names} FROM {dest} WHERE 1=0")).await?;
    }
    stage(src, dst, t, &tmp, &cols, pg, &plan.meter).await?;
    let join = pk
        .iter()
        .map(|n| format!("d.{n}=s.{n}"))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut n = 0;
    let writable = ids.iter().filter(|id| !pk.contains(id)).collect::<Vec<_>>();
    if !writable.is_empty() {
        let sets = writable
            .iter()
            .map(|id| format!("{}{id}=s.{id}", if pg { "" } else { "d." }))
            .collect::<Vec<_>>()
            .join(",");
        let diff = writable
            .iter()
            .map(|id| {
                if pg {
                    format!("d.{id}::text IS DISTINCT FROM s.{id}::text")
                } else {
                    format!("NOT (BINARY d.{id} <=> BINARY s.{id})")
                }
            })
            .collect::<Vec<_>>()
            .join(" OR ");
        let sql = if pg {
            format!("UPDATE ONLY {dest} d SET {sets} FROM {temp} s WHERE {join} AND ({diff})")
        } else {
            format!("UPDATE {dest} d JOIN {temp} s ON {join} SET {sets} WHERE {diff}")
        };
        n += exec(dst, sql).await?;
    }
    let extra = if pg { "OVERRIDING SYSTEM VALUE" } else { "" };
    let only = if pg { "ONLY " } else { "" };
    n+=exec(dst,format!("INSERT INTO {dest} ({names}) {extra} SELECT {names} FROM {temp} s WHERE NOT EXISTS (SELECT 1 FROM {only}{dest} d WHERE {join})")).await?;
    if pg {
        advance_sequences(dst, d).await?;
    }
    if plan.mirror {
        let head = if pg {
            "DELETE FROM ONLY"
        } else {
            "DELETE d FROM"
        };
        n += exec(
            dst,
            format!("{head} {dest} d WHERE NOT EXISTS (SELECT 1 FROM {temp} s WHERE {join})"),
        )
        .await?;
    }
    if !pg {
        exec(dst, format!("DROP TEMPORARY TABLE {temp}")).await?;
    }
    Ok(n)
}
pub(super) async fn run(src: &mut Link, p: &Profile, plan: &Plan, tables: &[Table]) -> Result<u64> {
    let q = plan.destination.as_ref().ok_or(INVALID)?;
    if !q.valid() || q.database.is_empty() || q.driver != p.driver || q.protect {
        return Err(PROTECTED);
    }
    if q.host.eq_ignore_ascii_case(&p.host)
        && q.port == p.port
        && q.database.eq_ignore_ascii_case(&p.database)
    {
        return Err("源库和目标库相同。");
    }
    let pg = p.driver == "postgres";
    let mut dst = connect(q, false).await?;
    configure(&mut dst, true).await?;
    let structure = plan.op == Action::SyncSchema;
    let catalog = if structure { list(q).await? } else { vec![] };
    let transactional = pg || !structure;
    if transactional {
        exec(&mut dst, "BEGIN".into()).await?;
    }
    if !structure {
        exec(
            src,
            if pg {
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY".into()
            } else {
                "START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY".into()
            },
        )
        .await?;
    }
    let mut n = 0;
    let mut pending = Vec::with_capacity(tables.len());
    if !transactional {
        *plan.progress.lock().map_err(|_| UNKNOWN)? =
            tables.iter().map(|t| (t.label(!pg), "未执行")).collect();
    }
    for (i, t) in tables.iter().enumerate() {
        plan.meter.table("检查表", i, t);
        let d = Table {
            schema: if pg {
                t.schema.clone()
            } else {
                q.database.clone()
            },
            ..t.clone()
        };
        Plan::new(Action::Import, Some(d.clone())).check(q)?;
        let steps = if structure {
            let exists = catalog
                .iter()
                .any(|v| v.schema == d.schema && v.name == d.name);
            match ddl::prepare(src, &mut dst, t, &d, exists, pg).await {
                Ok(sql) => sql,
                Err(e) => {
                    if !transactional {
                        plan.progress.lock().map_err(|_| UNKNOWN)?[i].1 = "检查失败";
                    }
                    return Err(e);
                }
            }
        } else {
            compatible(src, &mut dst, t, &d, pg).await?;
            vec![]
        };
        pending.push((t, d, steps));
    }
    for (i, (t, d, steps)) in pending.into_iter().enumerate() {
        plan.meter.table(plan.op.title(), i, t);
        if !structure {
            n += data(src, &mut dst, t, &d, pg, plan).await?;
            continue;
        }
        let changed = !steps.is_empty();
        for sql in steps {
            if !transactional {
                plan.meter.non_atomic();
                plan.progress.lock().map_err(|_| UNKNOWN)?[i].1 = "待核对";
            }
            if let Err(e) = exec(&mut dst, sql).await {
                if !transactional && e != UNKNOWN {
                    plan.progress.lock().map_err(|_| UNKNOWN)?[i].1 = "执行失败";
                }
                return Err(e);
            }
        }
        if !transactional {
            plan.progress.lock().map_err(|_| UNKNOWN)?[i].1 =
                if changed { "已完成" } else { "无差异" };
        }
        n += u64::from(changed);
    }
    plan.meter.finalize("提交中");
    if transactional {
        exec(&mut dst, "COMMIT".into()).await.map_err(|_| UNKNOWN)?;
    }
    Ok(n)
}
