//! MCP uses the desktop's dialect builders, metadata checks and bound INSERT parser.
use super::*;
use catalog::{
    Link, Table,
    manage::{self, Action, Plan, schema, transfer},
};

type R<T> = Result<T, &'static str>;
const LARGE: &str = "RESULT_TOO_LARGE: narrow the search or request fewer properties.";
fn scoped(p: &Profile, schema: &str) -> bool {
    !p.database.trim().is_empty()
        && p.mcp_endpoint()
        && !schema.trim().is_empty()
        && (p.driver == "postgres" || schema == p.database)
}
fn get<'a>(a: &'a Value, k: &str) -> R<&'a str> {
    a[k].as_str().ok_or(INVALID)
}
fn check(p: &Profile, schema: &str, name: &str) -> R<()> {
    if !scoped(p, schema)
        || [name, schema].iter().any(|s| {
            s.trim() != *s
                || s.is_empty()
                || s.chars().any(char::is_control)
                || s.len()
                    > match p.driver.as_str() {
                        "postgres" => 63,
                        "dm" => 128,
                        _ => 256,
                    }
        })
    {
        return Err(INVALID);
    }
    Ok(())
}
pub(super) async fn exact(link: &mut Link, p: &Profile, schema: &str, name: &str) -> R<Table> {
    check(p, schema, name)?;
    link.base_table(schema, name).await.map_err(|_| CONFLICT)
}

fn chunk(rows: Vec<Value>, page: usize, more: bool) -> R<String> {
    let res = json!({"rows":rows,"next":more.then_some(page+1)}).to_string();
    if res.len() > 5800 {
        return Err(LARGE);
    }
    Ok(res)
}
pub(super) async fn catalogue(p: &mut Profile, secret: &str, line: &str) -> R<String> {
    let a = Kind::SqlCatalog.parse(line).ok_or(INVALID)?;
    let (action, s, t) = (get(&a, "action")?, get(&a, "schema")?, get(&a, "table")?);
    let page = get(&a, "page")?.parse::<usize>().map_err(|_| INVALID)?;
    let mut link = ReadLease::table_sql(p, secret).await.map_err(|_| FAILED)?;
    if !scoped(p, if s.is_empty() { &p.database } else { s }) {
        return Err(INVALID);
    }
    let result = if action == "tables" {
        // Stable subpages inside each catalog page. No metadata call per table.
        let n = 10;
        let offset = (page - 1) * n;
        let data = link
            .list_in(
                offset / catalog::LIMIT,
                None,
                false,
                t,
                if p.driver == "postgres" { s } else { "" },
            )
            .await
            .map_err(|_| FAILED)?;
        let start = offset % catalog::LIMIT;
        let rows=data.tables.iter().skip(start).take(n).map(|x|json!({"schema":x.schema,"table":x.name,"kind":if x.base {"table"}else{"view"}})).collect();
        chunk(rows, page, data.more || start + n < data.tables.len())?
    } else {
        let target = exact(&mut link, p, s, t).await?;
        let rows:Vec<Value>=match action{
            "ddl"=>{
                let sql=schema::definition(&mut link,&target).await.map_err(|_|FAILED)?;
                let part:String=sql.chars().skip((page-1)*1000).take(1000).collect();
                let more=sql.chars().nth(page*1000).is_some();
                ReadLease::release_sql(p,link);
                return chunk(vec![json!({"sql":part})],page,more)
            }
            "objects"=>schema::metadata(&mut link,&target).await.map_err(|_|FAILED)?.into_iter().map(|(kind,name,detail)|json!([kind,name,detail])).collect(),
            "fields"=>manage::fields(&mut link,&target).await.map_err(|_|FAILED)?.into_iter().map(|f|json!({"field":f.name,"type":f.ty,"nullable":f.nullable,"generated":f.generated})).collect(),
            _=>return Err(INVALID),
        };
        let more = rows.len() > page * 10;
        chunk(
            rows.into_iter().skip((page - 1) * 10).take(10).collect(),
            page,
            more,
        )?
    };
    ReadLease::release_sql(p, link);
    Ok(result)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Column {
    field: String,
    data_type: String,
    #[serde(default)]
    comment: String,
    #[serde(default)]
    primary: bool,
    nullable: Option<bool>,
}
fn columns(p: &Profile, s: &str, t: &str, raw: &str) -> R<Vec<schema::Column>> {
    let fields: Vec<Column> = serde_json::from_str(raw).map_err(|_| INVALID)?;
    if fields.is_empty() || fields.len() > 32 {
        return Err(INVALID);
    }
    fields.into_iter().map(|c|{
        let args=json!({"schema":s,"table":t,"field":c.field,"dataType":c.data_type,"comment":c.comment,"confirmTable":""});
        let mut col=add_column::plan(p,&args)?.columns.pop().ok_or(INVALID)?;
        col.primary=c.primary;
        col.nullable=c.nullable.unwrap_or(!c.primary);
        if col.primary && col.nullable {return Err(INVALID)}
        Ok(col)
    }).collect()
}

pub(super) async fn manage(p: &mut Profile, secret: &str, line: &str) -> R<String> {
    let a = Kind::SqlManage.parse(line).ok_or(INVALID)?;
    let arg = |k| get(&a, k);
    let (action, s, t, field, new, raw, confirm) = (
        arg("action")?,
        arg("schema")?,
        arg("table")?,
        arg("field")?,
        arg("newName")?,
        arg("columns")?,
        arg("confirmTarget")?,
    );
    let namespace = matches!(action, "createSchema" | "renameSchema");
    let target = if namespace { s } else { t };
    if p.mcp_protected()
        || (!confirm.is_empty() && confirm != target)
        || (namespace && (p.driver != "postgres" || !t.is_empty()))
        || matches!(
            action,
            "renameColumn" | "renameTable" | "renameSchema" | "copyTable"
        ) == new.is_empty()
        || matches!(
            action,
            "renameColumn" | "dropColumn" | "addUnique" | "addPrimary"
        ) == field.is_empty()
        || (action == "createTable") == raw.is_empty()
    {
        return Err(INVALID);
    }
    let mut link = ReadLease::table_sql(p, secret).await.map_err(|_| FAILED)?;
    check(p, s, target)?;
    if !new.is_empty() {
        check(p, s, new)?
    }
    let plan = match action {
        "createSchema" | "renameSchema" => {
            let mut plan = Plan::new(
                if new.is_empty() {
                    Action::CreateSchema
                } else {
                    Action::RenameSchema
                },
                None,
            );
            plan.schema = s.into();
            plan.name = if new.is_empty() { s } else { new }.into();
            plan
        }
        "createTable" => {
            if s.starts_with("pg_") || s == "information_schema" {
                return Err(INVALID);
            }
            let mut plan = Plan::new(Action::Create, None);
            plan.schema = s.into();
            plan.name = t.into();
            plan.columns = columns(p, s, t, raw)?;
            plan
        }
        _ => {
            let table = exact(&mut link, p, s, t).await?;
            let (op, change) = match action {
                "copyTable" => (Action::Create, 0),
                "renameTable" => (Action::Alter, 3),
                "renameColumn" => (Action::Alter, 1),
                "dropColumn" => (Action::Alter, 2),
                "addUnique" => (Action::Alter, 4),
                "addPrimary" => (Action::Alter, 5),
                "dropTable" => (Action::Drop, 0),
                "truncate" => (Action::Empty, 0),
                _ => return Err(INVALID),
            };
            let mut plan = Plan::new(op, Some(table));
            plan.change = change;
            plan.name = new.into();
            if op == Action::Create {
                plan.schema = s.into();
                if p.driver == "dm" {
                    plan.clone_ddl = Some(
                        schema::definition(&mut link, plan.target()?)
                            .await
                            .map_err(|_| FAILED)?,
                    );
                }
            }
            if op == Action::Alter {
                plan.fields = manage::fields(&mut link, plan.target()?)
                    .await
                    .map_err(|_| FAILED)?;
            }
            if !field.is_empty() {
                plan.selected = plan
                    .fields
                    .iter()
                    .position(|f| f.name == field)
                    .ok_or(CONFLICT)?;
            }
            plan
        }
    };
    let sql = plan.statement(p).map_err(|_| INVALID)?;
    if confirm.is_empty() {
        return if sql.len() > 5800 {
            Err(LARGE)
        } else {
            Ok(sql)
        };
    }
    manage::run(&mut link, p, &plan).await.map_err(|e| {
        if e == manage::UNKNOWN {
            UNKNOWN
        } else {
            CONFLICT
        }
    })?;
    Ok("APPLIED 1".into())
}

pub(super) async fn insert(p: &mut Profile, secret: &str, line: &str) -> R<String> {
    let a = Kind::SqlInsert.parse(line).ok_or(INVALID)?;
    let (sql, confirm) = (get(&a, "sql")?, get(&a, "confirmTable")?);
    let link = ReadLease::table_sql(p, secret).await.map_err(|_| FAILED)?;
    let t = transfer::insert_target(p, sql).map_err(|_| INVALID)?;
    check(p, &t.schema, &t.name)?;
    if p.mcp_protected() || (!confirm.is_empty() && confirm != t.name) {
        return Err(INVALID);
    }
    let preview = confirm.is_empty();
    let n = transfer::checked_insert(p, link, sql, preview)
        .await
        .map_err(|e| {
            if e == manage::UNKNOWN {
                UNKNOWN
            } else {
                CONFLICT
            }
        })?;
    Ok(if preview {
        format!("PREVIEW {} rows into {}.{}", n, t.schema, t.name)
    } else {
        format!("INSERTED {n}")
    })
}
