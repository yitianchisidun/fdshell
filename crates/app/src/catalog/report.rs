//! Resolve every identifier against live metadata before preparing a read.
use super::*;
use query::read::report::{Field, Report};

type Compiled = (String, Vec<String>, Vec<(String, String)>, Vec<bool>);
fn compile(r: &Report, schemas: &[Preview], pg: bool, dm: bool) -> Result<Compiled> {
    let resolve = |f: &Field| -> Result<String> {
        ident(&f.name, pg)?;
        let mut ty = None;
        for (s, v) in r.sources.iter().zip(schemas) {
            if f.owner.as_ref().is_some_and(|n| n != &s.alias) {
                continue;
            }
            if let Some(i) = v.columns.iter().position(|c| c.0 == f.name) {
                if ty.is_some() {
                    return Err("多个表包含此字段，请加表名或别名。");
                }
                if v.excluded[i] {
                    return Err(UNSUPPORTED);
                }
                ty = Some(v.columns[i].1.clone());
            }
        }
        ty.ok_or("找不到查询字段，请检查名称或刷新表结构。")
    };
    for s in &r.sources {
        ident(&s.alias, pg)?;
        if let Some((_, a, b)) = &s.join {
            resolve(a)?;
            resolve(b)?;
        }
    }
    let mut original = vec![];
    let mut items = vec![];
    let mut columns = vec![];
    let mut excluded = vec![];
    let mut push = |expr: String, name: String, ty: String, skip: bool| {
        let value = if skip { "'…'".into() } else { expr };
        let value = if r.distinct && !dm {
            let key = format!("c{}", original.len());
            original.push(format!("{value} AS {key}"));
            key
        } else {
            value
        };
        items.push(if dm {
            value
        } else if pg {
            format!("pg_catalog.left(({value})::pg_catalog.text,257)")
        } else {
            format!(
                "LEFT({},257)",
                types::mysql_text(&value, if skip { "" } else { &ty })
            )
        });
        columns.push((name, ty));
        excluded.push(skip);
    };
    for item in &r.fields {
        let f = &item.field;
        if f.name == "*" && item.aggregate.is_none() {
            if item.alias.is_some() || r.fields.len() != 1 {
                return Err(query::BLOCK);
            }
            for (s, v) in r.sources.iter().zip(schemas) {
                for (j, (n, t)) in v.columns.iter().enumerate() {
                    let name = if schemas.len() > 1 {
                        format!("{}.{n}", s.alias)
                    } else {
                        n.clone()
                    };
                    push(
                        format!("{}.{}", ident(&s.alias, pg)?, ident(n, pg)?),
                        name,
                        t.clone(),
                        v.excluded[j],
                    );
                }
            }
        } else {
            let mut ty = if f.name == "*" {
                "bigint".into()
            } else {
                resolve(f)?
            };
            let mut raw = f.sql(pg);
            let mut name = f.name.clone();
            if let Some(func) = item.aggregate {
                raw = format!("{func}({raw})");
                name = format!("{func}({name})");
                if func == "COUNT" {
                    ty = "bigint".into()
                } else if matches!(func, "LOWER" | "UPPER") {
                    ty = "text".into()
                } else if matches!(func, "SUM" | "AVG") {
                    ty = "numeric".into()
                }
            }
            // DM keeps ORDER BY aliases, so the projection must define them.
            if dm && let Some(alias) = &item.alias {
                raw.push_str(" AS ");
                raw.push_str(&ident(alias, true)?);
            }
            push(raw, item.alias.clone().unwrap_or(name), ty, false);
        }
    }
    if columns.len() > FIELDS || (!r.explain && columns.len() * r.limit > CELL_BUDGET) {
        return Err("结果过宽，请减少查询字段或降低 LIMIT。");
    }
    for f in &r.group {
        resolve(f)?;
    }
    for (f, _) in &r.order {
        if f.owner.is_some() || !r.fields.iter().any(|i| i.alias.as_ref() == Some(&f.name)) {
            resolve(f)?;
        }
    }
    let mut params = vec![];
    let mut markers = vec![];
    for (_, f, filter) in &r.filters {
        let ty = resolve(f)?;
        let mut bind = |value: &str| -> Result<String> {
            params.push(value.to_owned());
            Ok(if dm {
                " ?".into()
            } else if pg {
                format!(
                    " ({}{}::text)::{}",
                    '$',
                    params.len(),
                    types::filter_cast(&ty)?
                )
            } else if matches!(
                ty.as_str(),
                "bigint" | "int" | "smallint" | "tinyint" | "mediumint"
            ) {
                if value.parse::<i128>().is_err() {
                    return Err(query::BLOCK);
                }
                " CAST(? AS DECIMAL(20,0))".into()
            } else {
                " ?".into()
            })
        };
        let arg = if !filter.list.is_empty() {
            let markers = filter
                .list
                .iter()
                .map(|v| bind(v))
                .collect::<Result<Vec<_>>>()?;
            format!(" ({})", markers.join(", "))
        } else if let Some(value) = &filter.value {
            bind(value)?
        } else {
            String::new()
        };
        markers.push(arg);
    }
    // DISTINCT must compare original values, never the shared omission marker.
    if r.distinct && excluded.contains(&true) {
        return Err(UNSUPPORTED);
    }
    let sql = if dm {
        r.render(true, &items.join(", "), &markers, false, false)
    } else if r.distinct {
        let mut inner = r.clone();
        inner.explain = false;
        let sub = inner.render(pg, &original.join(", "), &markers, true, false);
        let prefix = if !r.explain {
            ""
        } else if pg {
            "EXPLAIN "
        } else {
            "EXPLAIN FORMAT=JSON "
        };
        format!("{prefix}SELECT {} FROM ({sub}) AS report", items.join(", "))
    } else {
        r.render(pg, &items.join(", "), &markers, true, false)
    };
    Ok((sql, params, columns, excluded))
}
// Display names may be aliases and the projection can reorder fields.
// Keep IDENTITY metadata aligned with the original column names used
// by the INSERT generator. Joined and aggregate rows have no target.
fn insert_origin(data: &mut Preview, report: &Report) {
    if report.sources.len() != 1 || report.fields.iter().any(|f| f.aggregate.is_some()) {
        data.insert_names.clear();
        data.info.clear();
    } else if !report.fields.iter().any(|f| f.field.name == "*") {
        if !data.info.is_empty() {
            let mut original = data
                .insert_names
                .iter()
                .zip(std::mem::take(&mut data.info))
                .collect::<std::collections::HashMap<_, _>>();
            data.info = report
                .fields
                .iter()
                .map(|f| original.remove(&f.field.name).flatten())
                .collect();
        }
        data.insert_names = report.fields.iter().map(|f| f.field.name.clone()).collect();
    }
}

fn fit_report(r: &mut Report, schemas: &[Preview]) {
    let n = if r.fields.len() == 1
        && r.fields[0].field.name == "*"
        && r.fields[0].aggregate.is_none()
    {
        schemas.iter().map(|s| s.columns.len()).sum()
    } else {
        r.fields.len()
    };
    (r.range, r.limit) = r.range.fit(r.limit, n);
}
impl Link {
    pub(super) async fn report(&mut self, mut r: Report) -> Result<Preview> {
        macro_rules! run {
            ($conn:ident,$read:ident,$pg:literal,$setup:literal) => {{
                let mut tx = $conn
                    .begin_with("START TRANSACTION READ ONLY")
                    .await
                    .map_err(|e| read_error(&e))?;
                if $pg {
                    sqlx::query($setup)
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| read_error(&e))?;
                }
                let mut schemas = vec![];
                for s in &r.sources {
                    let cols = $read(&mut tx, &s.table).await?;
                    let info = ($pg
                        && r.sources.len() == 1
                        && cols.iter().any(|col| col.8.as_deref() == Some("IDENTITY")))
                    .then(|| details(&cols, $pg));
                    let (_, mut data) = plan(&s.table, metadata_parts(cols).0, $pg)?;
                    if let Some(mut info) = info {
                        data.info = data
                            .insert_names
                            .iter()
                            .map(|name| info.remove(name))
                            .collect();
                    }
                    schemas.push(data);
                }
                fit_report(&mut r, &schemas);
                let (sql, args, columns, excluded) = compile(&r, &schemas, $pg, false)?;
                let mut data = schemas.into_iter().next().ok_or(FAIL)?;
                insert_origin(&mut data, &r);
                data.columns = columns;
                data.excluded = excluded;
                data.size = r.limit;
                let w = Window::first(r.limit);
                rows!(&mut tx, data, sql, w, $pg, !$pg, args, r.explain);
                tx.rollback().await.map_err(|e| read_error(&e))?;
                Ok(data)
            }};
        }
        match self {
            Self::Dm(c) => {
                let mut schemas = vec![];
                for s in &r.sources {
                    schemas.push(dm::metadata(c, &s.table).await?);
                }
                fit_report(&mut r, &schemas);
                let (sql, args, columns, excluded) = compile(&r, &schemas, true, true)?;
                let mut v = schemas.into_iter().next().ok_or(FAIL)?;
                v.columns = columns;
                v.excluded = excluded;
                insert_origin(&mut v, &r);
                v.pk.clear();
                v.size = r.limit;
                dm::fill(
                    c,
                    v,
                    &sql,
                    &args.iter().map(String::as_str).collect::<Vec<_>>(),
                    r.explain,
                )
                .await
            }
            Self::Pg(c) => run!(c, pg_columns, true, "SET LOCAL search_path = pg_catalog"),
            Self::My(c) => run!(c, my_columns, false, ""),
        }
    }
}

#[test]
fn dm_report_preserves_aliases_and_rejects_lossy_distinct() -> Result<()> {
    let mut v = Preview::fixture();
    let mut p = Profile::new("dm");
    p.database = "SALES".into();
    v.table.schema = p.database.clone();
    v.table.name = "ORDERS".into();
    let parse = |sql: &str| query::read::parse_for(sql, &p, [&v.table].into_iter());
    let Plan::Report(report) =
        parse(r#"SELECT COUNT(*) AS "Total" FROM orders ORDER BY "Total" DESC LIMIT 10"#)?
    else {
        return Err(FAIL);
    };
    let (sql, _, columns, _) = compile(&report, std::slice::from_ref(&v), true, true)?;
    assert!(sql.contains(r#"COUNT(*) AS "Total""#));
    assert!(sql.contains(r#"ORDER BY "Total" DESC"#));
    assert_eq!(columns[0].0, "Total");

    let Plan::Report(distinct) = parse("SELECT DISTINCT * FROM orders LIMIT 10")? else {
        return Err(FAIL);
    };
    let (sql, _, _, _) = compile(&distinct, std::slice::from_ref(&v), true, true)?;
    assert!(sql.starts_with("SELECT DISTINCT "));
    v.excluded[0] = true;
    assert_eq!(compile(&distinct, &[v], true, true), Err(UNSUPPORTED));
    Ok(())
}
