//! MCP uses the desktop's dialect builders, metadata checks and bound INSERT parser.
use super::*;
use catalog::{
    Link, Table,
    manage::{self, Action, Plan, alter, schema, transfer},
};
mod ddl;
pub(in crate::mcp) use ddl::ddl_parameters;
pub(super) use ddl::{manage_schema, valid_manage};

type R<T> = Result<T, &'static str>;
const LARGE: &str = "RESULT_TOO_LARGE: narrow the search or request fewer properties.";
pub(super) fn sql_open_error(err: &'static str) -> &'static str {
    match err {
        catalog::MYSQL_DATABASE_DENIED | crate::adapter::PG_DATABASE_DENIED => {
            "DATABASE_ACCESS_DENIED: check the account's access to the selected database (CONNECT on PostgreSQL)."
        }
        catalog::DATABASE_NOT_FOUND => {
            "DATABASE_NOT_FOUND: use fdshell_sql_inspect with command databases. Pass the exact database as a top-level argument alongside connectionId and command."
        }
        e if catalog::dm::driver_error(e) => {
            "DRIVER_UNAVAILABLE: repair the DM8 runtime or check the application cache permissions."
        }
        catalog::dm::ACCESS => {
            "DATABASE_ACCESS_DENIED: check the selected DM8 schema and account permissions."
        }
        _ => connection_error(err),
    }
}

const DATABASE_MISMATCH: &str = "INVALID_ARGUMENTS: DATABASE_MISMATCH: use fdshell_sql_inspect with command databases. Choose the exact database alongside connectionId and command. For MySQL and DM8 schema must match that database.";
pub(super) fn query_error(error: &'static str) -> &'static str {
    match error {
        "字段不明确，请添加表名或别名。" | "多个表包含此字段，请加表名或别名。" => {
            "AMBIGUOUS_COLUMN: qualify the column with its table or alias."
        }
        "条件值与字段类型不匹配。" | "当前字段类型不支持此运算。" => {
            "TYPE_MISMATCH: check field types and filter values."
        }
        "请检查聚合函数与分组字段。" => {
            "GROUPING_ERROR: check aggregate and GROUP BY fields."
        }
        "结果过宽，请减少查询字段或降低 LIMIT。" => {
            "RESULT_TOO_WIDE: reduce pageSize or select fewer columns."
        }
        "当前账号没有此表的查询权限，或数据库不支持该语句。" => {
            "QUERY_REJECTED: check table permissions and dialect."
        }
        catalog::dm::ACCESS => {
            "TABLE_ACCESS_DENIED: check the account's SELECT and metadata permissions."
        }
        catalog::dm::COLUMN => {
            "COLUMN_NOT_FOUND: check exact field names, including case, with fdshell_sql_catalog and action fields."
        }
        catalog::dm::CHANGED => {
            "OBJECT_CHANGED: reload table and field names with fdshell_sql_catalog."
        }
        catalog::dm::SYNTAX => {
            "SQL_SYNTAX_ERROR: the server rejected the statement. Check database version and supported syntax."
        }
        catalog::CLOSED | catalog::dm::IO => {
            "CONNECTION_LOST: establish a new connection before retrying."
        }
        catalog::TIMEOUT => "QUERY_TIMEOUT: reduce the range or use an indexed key.",
        query::BLOCK => "INVALID_QUERY: check field names, types and supported operators.",
        _ => {
            "QUERY_FAILED: check privileges, fields and the selected database. Use fdshell_sql_catalog for metadata."
        }
    }
}
fn metadata_error(e: &'static str) -> &'static str {
    match e {
        catalog::dm::ACCESS
        | catalog::dm::COLUMN
        | catalog::dm::CHANGED
        | catalog::dm::SYNTAX
        | catalog::CLOSED
        | catalog::dm::IO
        | catalog::TIMEOUT => query_error(e),
        _ => {
            "METADATA_READ_FAILED: verify fields, database version and account permissions. Check the object with fdshell_sql_catalog and action tables."
        }
    }
}
fn lookup_error(error: catalog::lookup::LookupError) -> &'static str {
    use catalog::lookup::LookupError::*;
    match error {
        Invalid => INVALID,
        WrongDatabase => DATABASE_MISMATCH,
        MissingSchema => {
            "SCHEMA_NOT_FOUND: check the selected database and exact PostgreSQL schema name. Use fdshell_sql_catalog with action tables."
        }
        SchemaDenied => {
            "SCHEMA_ACCESS_DENIED: the account needs USAGE on the selected PostgreSQL schema."
        }
        MissingTable => {
            "TABLE_NOT_FOUND: refresh the list with fdshell_sql_catalog and action tables."
        }
        HiddenOrMissing => {
            "TABLE_NOT_FOUND_OR_NOT_VISIBLE: check the selected database, exact schema and table name, and account permissions. Use fdshell_sql_inspect with command databases and fdshell_sql_catalog with action tables."
        }
        NotBase => "NOT_A_BASE_TABLE: select a regular table, not a view or external relation.",
        Denied => "TABLE_ACCESS_DENIED: check the account's permissions on the selected table.",
        Read(e) => metadata_error(e),
    }
}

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
    if p.driver != "postgres"
        && !p.database.is_empty()
        && !schema.is_empty()
        && schema != p.database
    {
        return Err(DATABASE_MISMATCH);
    }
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
    link.resolve_base(Some(&p.database), schema, name)
        .await
        .map_err(lookup_error)
}

fn chunk(rows: Vec<Value>, page: usize, more: bool) -> R<String> {
    let res = json!({"rows":rows,"next":more.then_some(page+1)}).to_string();
    if res.len() > 5800 {
        return Err(LARGE);
    }
    Ok(res)
}
// Keep the ten-column page boundary even for long defaults and comments.
// Mark a shortened property explicitly and point to the complete DDL.
fn field_chunk(mut rows: Vec<Value>, page: usize, more: bool) -> R<String> {
    let mut size = rows.iter().map(|r| r.to_string().len() + 1).sum::<usize>();
    while size > 5700 {
        let (i, key) = rows
            .iter()
            .enumerate()
            .flat_map(|(i, row)| {
                ["comment", "default", "declaration"]
                    .into_iter()
                    .filter_map(move |k| {
                        let s = row[k].as_str()?;
                        (s.len() > 48).then_some((i, k, s.len()))
                    })
            })
            .max_by_key(|(_, _, len)| *len)
            .map(|(i, k, _)| (i, k))
            .ok_or(LARGE)?;
        let row = &mut rows[i];
        let before = row.to_string().len();
        let text = row[key].as_str().ok_or(INVALID)?;
        let mut cut = text.len() / 2;
        while !text.is_char_boundary(cut) {
            cut -= 1
        }
        row[key] = json!(format!("{}…", &text[..cut]));
        row["truncated"][key] = json!(true);
        row["full"] = json!("ddl");
        size = size - before + row.to_string().len();
    }
    chunk(rows, page, more)
}
fn wait_summary(count: usize) -> R<String> {
    chunk(
        vec![json!({"observedWaits":count.min(100),"capped":count>100})],
        1,
        false,
    )
}

pub(super) async fn catalogue(p: &mut Profile, secret: &str, line: &str) -> R<String> {
    let a = Kind::SqlCatalog.parse(line).ok_or(INVALID)?;
    let (action, s, t) = (get(&a, "action")?, get(&a, "schema")?, get(&a, "table")?);
    let page = get(&a, "page")?.parse::<usize>().map_err(|_| INVALID)?;
    if action == "waits"
        && (!p.mcp_endpoint()
            || !p.has_mcp_sql_scope()
            || (p.database.is_empty() && p.driver != "dm"))
    {
        return Err(INVALID);
    }
    let mut link = ReadLease::table_sql(p, secret)
        .await
        .map_err(sql_open_error)?;
    if !scoped(p, if s.is_empty() { &p.database } else { s }) {
        return Err(
            if !p.database.is_empty() && !s.is_empty() && p.driver != "postgres" && s != p.database
            {
                DATABASE_MISMATCH
            } else {
                INVALID
            },
        );
    }
    let result = if action == "waits" {
        let rows = query::waits::read(&mut link, &p.database)
            .await
            .map_err(|err| match err {
                query::waits::QUERY => "MONITOR_TIMEOUT: the lock sample timed out.",
                _ => "MONITOR_UNAVAILABLE: check monitor access and system views.",
            })?;
        wait_summary(rows.len())?
    } else if action == "tables" {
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
            .map_err(metadata_error)?;
        let start = offset % catalog::LIMIT;
        let rows=data.tables.iter().skip(start).take(n).map(|x|json!({"schema":x.schema,"table":x.name,"kind":if x.base {"table"}else{"view"}})).collect();
        chunk(rows, page, data.more || start + n < data.tables.len())?
    } else {
        let target = exact(&mut link, p, s, t).await?;
        if action == "fields" {
            let fields = catalog::lookup::fields::page(&mut link, &target, (page - 1) * 10)
                .await
                .map_err(lookup_error)?;
            let more = fields.len() > 10;
            let rows = fields.into_iter().take(10).map(|f| json!(f)).collect();
            ReadLease::release_sql(p, link);
            return field_chunk(rows, page, more);
        }
        let rows: Vec<Value> = match action {
            "ddl" => {
                let sql = schema::definition(&mut link, &target)
                    .await
                    .map_err(metadata_error)?;
                let part: String = sql.chars().skip((page - 1) * 1000).take(1000).collect();
                let more = sql.chars().nth(page * 1000).is_some();
                ReadLease::release_sql(p, link);
                return chunk(vec![json!({"sql":part})], page, more);
            }
            "objects" => {
                let mut rows = schema::metadata(&mut link, &target)
                    .await
                    .map_err(metadata_error)?;
                let checks = alter::checks(&mut link, &target)
                    .await
                    .map_err(metadata_error)?;
                rows.extend(
                    checks
                        .into_iter()
                        .map(|(name, detail)| ("4".into(), name, detail)),
                );
                rows.sort();
                rows.into_iter()
                    .map(|(kind, name, detail)| json!([kind, name, detail]))
                    .collect()
            }
            _ => return Err(INVALID),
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
        || (namespace && p.driver != "postgres")
    {
        return Err(INVALID);
    }
    let mut link = ReadLease::table_sql(p, secret)
        .await
        .map_err(sql_open_error)?;
    check(p, s, target)?;
    if !new.is_empty() {
        check(p, s, new)?
    }
    if let Some(change) = ddl::change(&a)? {
        let table = exact(&mut link, p, s, t).await?;
        let statement = alter::prepare(&mut link, p, &table, change)
            .await
            .map_err(ddl::diagnostic)?;
        verify_ddl(statement.sql())?;
        if confirm.is_empty() {
            return Ok(statement.sql().into());
        }
        statement.run(&mut link).await.map_err(ddl::diagnostic)?;
        return Ok("APPLIED 1".into());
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
                    .ok_or("FIELD_NOT_FOUND_OR_NOT_VISIBLE: refresh the column list with fdshell_sql_catalog and check permissions.")?;
            }
            plan
        }
    };
    let sql = plan.statement(p).map_err(|_| INVALID)?;
    verify_ddl(&sql)?;
    if confirm.is_empty() {
        return Ok(sql);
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

fn verify_ddl(sql: &str) -> R<()> {
    if sql.len() >= 5800 {
        return Err(LARGE);
    }
    // A hidden character in a returned identifier or literal must not
    // disappear in the visible preview while remaining in the statement.
    if crate::mcp::providers::filtered(sql, "", "") != sql {
        return Err(INVALID);
    }
    crate::mcp::operation::verify_ddl(sql)
}

pub(super) async fn insert(p: &mut Profile, secret: &str, line: &str) -> R<String> {
    let a = Kind::SqlInsert.parse(line).ok_or(INVALID)?;
    let (sql, confirm) = (get(&a, "sql")?, get(&a, "confirmTable")?);
    let link = ReadLease::table_sql(p, secret)
        .await
        .map_err(sql_open_error)?;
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

#[test]
fn lookup_diagnostics_are_actionable_without_raw_driver_errors() {
    use catalog::lookup::LookupError::*;
    assert!(sql_open_error(catalog::DATABASE_NOT_FOUND).starts_with("DATABASE_NOT_FOUND:"));
    assert!(
        sql_open_error(crate::adapter::PG_DATABASE_DENIED).starts_with("DATABASE_ACCESS_DENIED:")
    );
    assert_eq!(sql_open_error("untrusted"), FAILED);
    for reason in [
        Read("untrusted"),
        Denied,
        MissingTable,
        MissingSchema,
        WrongDatabase,
        NotBase,
        HiddenOrMissing,
        SchemaDenied,
    ] {
        let message = lookup_error(reason);
        assert_ne!(message, CONFLICT);
        assert!(!message.contains("untrusted"));
    }
}

#[test]
fn long_metadata_keeps_page_boundaries_and_marks_shortened_fields() -> R<()> {
    let rows=(0..10).map(|i| json!({"field":format!("label{i}"),"comment":"字段".repeat(1000),"declaration":"varchar(64)","length":64})).collect();
    let s = field_chunk(rows, 2, true)?;
    assert!(s.len() <= 5800);
    let parsed: Value = serde_json::from_str(&s).map_err(|_| INVALID)?;
    assert_eq!(parsed["next"], 3);
    let fields = parsed["rows"].as_array().ok_or(INVALID)?;
    assert_eq!(fields.len(), 10);
    for (i, f) in fields.iter().enumerate() {
        assert_eq!(f["field"], format!("label{i}"));
        assert_eq!(f["truncated"]["comment"], true);
        assert_eq!(f["length"], 64);
    }
    assert!(query_error(catalog::dm::COLUMN).starts_with("COLUMN_NOT_FOUND:"));
    assert!(query_error(catalog::dm::ACCESS).starts_with("TABLE_ACCESS_DENIED:"));
    assert!(query_error(catalog::dm::SYNTAX).starts_with("SQL_SYNTAX_ERROR:"));
    assert!(metadata_error(catalog::CLOSED).starts_with("CONNECTION_LOST:"));
    Ok(())
}

#[test]
fn waits_validate_before_approval_and_only_report_counts() -> R<()> {
    let tool = Kind::SqlCatalog.tool();
    let request = json!({"action":"waits","schema":"","table":"","page":"1"});
    for driver in ["postgres", "mysql", "dm"] {
        let mut p = Profile::new(driver);
        p.database = "sales".into();
        p.protect = true;
        p.mcp_access = true;
        assert!(tool.permitted(&p, &request.to_string()));
        for (field, value) in [
            ("schema", "other"),
            ("table", "secret"),
            ("page", "2"),
            ("sql", "SELECT 1"),
        ] {
            let mut bad = request.clone();
            bad[field] = json!(value);
            assert!(!tool.permitted(&p, &bad.to_string()));
        }
        p.mcp_access = false;
        assert!(!tool.permitted(&p, &request.to_string()));
    }
    for (count, shown, capped) in [(0, 0, false), (100, 100, false), (101, 100, true)] {
        assert_eq!(
            serde_json::from_str::<Value>(&wait_summary(count)?).map_err(|_| INVALID)?,
            json!({"rows":[{"observedWaits":shown,"capped":capped}],"next":null})
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "isolated MySQL or PostgreSQL visits fixture, demo role with lock monitoring"]
async fn waits_scoped_loopback() -> Result<(), Box<dyn std::error::Error>> {
    use crate::mcp::{consent::Scope, providers::sql_lab::Client};
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    let mut p = Profile::new(&driver);
    p.database = match driver.as_str() {
        "postgres" => "postgres",
        "mysql" => "analytics",
        _ => return Err("fixture".into()),
    }
    .into();
    p.host = "127.0.0.1".into();
    p.port = std::env::var("LOOP_PORT")?.parse()?;
    p.user = "demo".into();
    p.id = 1;
    p.name = "lab".into();
    p.tls = false;
    p.mcp_access = true;
    p.protect = true;
    let pass = zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?);
    p.set_password(&pass)?;
    let mut client = Client::open()?;
    client.access.refresh(std::slice::from_ref(&p), |_| None);
    let id = &client.discover().await?[0]["connectionId"];
    client
        .call(
            SQL,
            json!({"connectionId":id, "command":"time"}),
            Some(vec![Scope::Inspect, Scope::SqlCatalog]),
            true,
        )
        .await?;
    let tool = "fdshell_sql_catalog";
    let args =
        json!({"connectionId":id, "command":{"action":"waits","schema":"","table":"","page":"1"}});
    let mut other = args.clone();
    other["database"] = json!("other");
    assert!(
        client
            .call(tool, other, None, false)
            .await?
            .starts_with("DATABASE_OUT_OF_SCOPE:")
    );
    assert_eq!(
        client.call(tool, args.clone(), None, true).await?,
        wait_summary(0)?
    );

    async fn execute(link: &mut Link, sql: &'static str) -> Result<(), sqlx::Error> {
        match link {
            Link::Pg(c) => {
                sqlx::raw_sql(sql).execute(c).await?;
            }
            Link::My(c) => {
                sqlx::raw_sql(sql).execute(c).await?;
            }
            Link::Dm(_) => return Err(sqlx::Error::RowNotFound),
        }
        Ok(())
    }
    let mut holder = crate::adapter::sql_link(&p, &pass).await?;
    let mut waiter = crate::adapter::sql_link(&p, &pass).await?;
    let lock = "SELECT record_id FROM visits WHERE record_id=1 FOR UPDATE";
    execute(&mut holder, "BEGIN").await?;
    let hold = if driver == "postgres" {
        "LOCK TABLE visits IN ACCESS EXCLUSIVE MODE"
    } else {
        lock
    };
    execute(&mut holder, hold).await?;
    execute(&mut waiter, "BEGIN").await?;
    let waiting = execute(&mut waiter, lock);
    let sample = async {
        let timer = driver == "mysql" && std::env::var_os("FDSHELL_WAIT_TIMER").is_some();
        for _ in 0..15 {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let rows = query::waits::fetch(&p, &pass).await?;
            if let [edge] = rows.as_slice() {
                if driver == "postgres" {
                    assert_eq!(edge.object.as_deref(), Some("public.visits"));
                    assert!(edge.wait_ms.is_some_and(|ms| ms > 0));
                } else {
                    assert_eq!(edge.object.as_deref(), Some("visits"));
                    // INNODB_TRX and Performance Schema can publish the
                    // same wait at different times. Poll the test fixture only.
                    if timer && edge.wait_ms.is_none() {
                        continue;
                    }
                    assert_eq!(edge.wait_ms.is_some(), timer);
                }
                assert_eq!(
                    client.call(tool, args.clone(), None, true).await?,
                    wait_summary(1)?
                );
                execute(&mut holder, "ROLLBACK").await?;
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
        }
        Err("expected lock edge or its timer missing".into())
    };
    tokio::try_join!(sample, async {
        waiting.await?;
        Ok(())
    })?;
    execute(&mut waiter, "ROLLBACK").await?;
    assert_eq!(client.call(tool, args, None, true).await?, wait_summary(0)?);
    Ok(())
}
