//! Typed administrative operations. Each job owns a short-lived connection.
use super::{Link, Result, Table, catalog_error, ident, read_error};
use crate::Profile;
use sqlx::AssertSqlSafe;
use std::path::PathBuf;
pub(crate) mod alter;
pub(crate) mod meter;
pub(crate) mod migrate;
pub(crate) mod objects;
mod properties;
pub mod schema;
mod spaces;
pub(crate) mod transfer;
pub use properties::{Properties, properties};
pub const INVALID: &str = "请核对名称、字段类型和输入值。";
pub const PROTECTED: &str = "已开启只读保护。";
pub const UNKNOWN: &str = "连接中断或超时，请刷新核对结果后再操作。";
pub const TYPES: &[&str] = &[
    "BIGINT",
    "INTEGER",
    "SMALLINT",
    "VARCHAR(255)",
    "VARCHAR(64)",
    "TEXT",
    "BOOLEAN",
    "DECIMAL(18,2)",
    "DATE",
    "TIME",
    "TIMESTAMP",
    "JSON",
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    CreateDb,
    EditDb,
    CreateSchema,
    RenameSchema,
    CreateSpace,
    RenameSpace,
    DropDb,
    Create,
    Alter,
    Drop,
    Empty,
    Insert,
    Import,
    Export,
    SyncSchema,
    SyncData,
    Migrate,
}
impl Action {
    pub fn title(self) -> &'static str {
        match self {
            Self::EditDb => "编辑数据库",
            Self::CreateSchema => "新建模式",
            Self::RenameSchema => "重命名模式",
            Self::CreateSpace => "新建表空间",
            Self::RenameSpace => "重命名表空间",
            Self::CreateDb => "新建数据库",
            Self::DropDb => "删除数据库",
            Self::Create => "新建表",
            Self::Alter => "编辑表结构",
            Self::Drop => "删除表",
            Self::Empty => "清空表数据",
            Self::Insert => "新增行",
            Self::Import => "导入数据",
            Self::Export => "导出数据",
            Self::SyncSchema => "同步表结构",
            Self::Migrate => "跨库迁移",
            Self::SyncData => "同步表数据",
        }
    }
    pub fn sync(self) -> bool {
        matches!(self, Self::SyncData | Self::SyncSchema | Self::Migrate)
    }
    pub fn transfer(self) -> bool {
        self.sync() || matches!(self, Self::Import | Self::Export)
    }
    pub fn server(self) -> bool {
        matches!(self, Self::CreateDb | Self::EditDb | Self::DropDb)
    }
}
pub use schema::Column;
#[derive(Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: String,
    pub nullable: bool,
    pub generated: bool,
}
#[derive(Clone, Default)]
pub struct Value {
    pub mode: usize,
    pub text: String,
}
pub type TransferProgress = std::sync::Arc<std::sync::Mutex<Vec<(String, &'static str)>>>;
#[derive(Clone)]
pub struct Plan {
    pub op: Action,
    pub table: Option<Table>,
    pub name: String,
    pub schema: String,
    pub location: String,
    pub size_mb: String,
    pub columns: Vec<Column>,
    pub properties: Option<Properties>,
    pub change: usize,
    pub extra: schema::Extra,
    pub parts: Vec<schema::Part>,
    pub selected: usize,
    pub values: Vec<Value>,
    pub fields: Vec<Field>,
    pub mode: usize,
    pub json: bool,
    pub path: Option<PathBuf>,
    pub tables: Vec<Table>,
    pub destination: Option<Profile>,
    pub mirror: bool,
    pub baseline: Option<Vec<(String, String, String)>>,
    pub with_ddl: bool,
    pub native_ddl: bool,
    pub clone_ddl: Option<String>,
    pub mapping: Option<migrate::Blueprint>,
    pub progress: TransferProgress,
    pub meter: meter::Meter,
}
impl Plan {
    pub fn new(op: Action, table: Option<Table>) -> Self {
        Self {
            op,
            table,
            name: String::new(),
            schema: "public".into(),
            location: String::new(),
            size_mb: "128".into(),
            columns: vec![Column::default()],
            properties: None,
            change: 0,
            extra: Default::default(),
            parts: Vec::new(),
            selected: 0,
            values: Vec::new(),
            fields: Vec::new(),
            mode: 2,
            json: false,
            path: None,
            tables: vec![],
            destination: None,
            mirror: false,
            baseline: None,
            with_ddl: false,
            native_ddl: false,
            clone_ddl: None,
            mapping: None,
            progress: Default::default(),
            meter: Default::default(),
        }
    }
    pub fn renaming_database(&self, p: &Profile) -> bool {
        self.op == Action::EditDb && !self.name.is_empty() && self.name != p.database
    }
    pub fn destructive(&self) -> bool {
        matches!(self.op, Action::DropDb | Action::Empty | Action::Drop)
            || self.op == Action::Alter && matches!(self.change, 2 | 6 | 9..=11 | 13)
    }
    pub fn target(&self) -> Result<&Table> {
        self.table.as_ref().filter(|t| t.base).ok_or(INVALID)
    }
    pub fn check(&self, p: &Profile) -> Result<()> {
        if !p.valid() || !matches!(p.driver.as_str(), "mysql" | "postgres" | "dm") {
            return Err(INVALID);
        }
        if p.driver == "dm"
            && (p.database.is_empty()
                || self.op.server()
                || matches!(self.op, Action::SyncSchema | Action::SyncData))
        {
            return Err(INVALID);
        }
        if self.op != Action::Export && !self.op.sync() {
            if p.driver == "dm"
                && matches!(
                    p.database.to_ascii_uppercase().as_str(),
                    "SYS" | "SYSAUDITOR" | "SYSDBO" | "SYSSSO" | "CTISYS"
                )
            {
                return Err(PROTECTED);
            }
            if p.protect {
                return Err(PROTECTED);
            }
            if matches!(
                p.database.to_ascii_lowercase().as_str(),
                "information_schema"
                    | "performance_schema"
                    | "mysql"
                    | "sys"
                    | "template0"
                    | "template1"
                    | "postgres"
            ) && (p.driver == "mysql" || self.op == Action::DropDb || self.renaming_database(p))
            {
                return Err("系统数据库受保护。");
            }
        }
        if let Some(t) = &self.table {
            if !t.base || (p.driver != "postgres" && t.schema != p.database) {
                return Err(INVALID);
            }
            if self.op != Action::Export
                && !self.op.sync()
                && (t.schema.starts_with("pg_") || t.schema == "information_schema")
            {
                return Err("系统表受保护。");
            }
        }
        Ok(())
    }
    pub fn statement(&self, p: &Profile) -> Result<String> {
        self.check(p)?;
        if matches!(
            self.op,
            Action::CreateSchema | Action::RenameSchema | Action::CreateSpace | Action::RenameSpace
        ) {
            return self.space_statement(p);
        }
        if p.driver == "dm" {
            return self.dm_statement(p);
        }
        let pg = p.driver == "postgres";
        let col = || self.columns.first().ok_or(INVALID);
        let name = || ident(self.name.trim(), pg);
        let source = || source(self.target()?, pg);
        let field = || ident(&self.fields.get(self.selected).ok_or(INVALID)?.name, pg);
        Ok(match self.op {
            Action::EditDb if self.renaming_database(p) => {
                let props = self.properties.as_ref().ok_or(INVALID)?;
                if !pg
                    || self.name.trim() != self.name
                    || self.name.len() > 63
                    || p.database.len() > 63
                    || props.selection().as_ref() != Some(&props.original)
                    || matches!(
                        self.name.to_ascii_lowercase().as_str(),
                        "postgres" | "template0" | "template1"
                    )
                {
                    return Err(INVALID);
                }
                format!(
                    "ALTER DATABASE {} RENAME TO {}",
                    ident(&p.database, true)?,
                    name()?
                )
            }
            Action::EditDb => self.properties.as_ref().ok_or(INVALID)?.sql(p)?,
            Action::CreateDb => format!("CREATE DATABASE {}", name()?),
            Action::DropDb => format!("DROP DATABASE {}", ident(&p.database, pg)?),
            Action::Create => self.create_steps(p)?.join(";\n\n"),
            Action::Alter => {
                let change = match self.change {
                    0 => format!("ADD COLUMN {}", col()?.add(pg)?),
                    1 if self
                        .fields
                        .get(self.selected)
                        .is_some_and(|f| f.name == self.name.trim()) =>
                    {
                        return Err(INVALID);
                    }
                    1 => format!("RENAME COLUMN {} TO {}", field()?, name()?),
                    2 => format!("DROP COLUMN {}", field()?),
                    3 => format!("RENAME TO {}", name()?),
                    4 => format!("ADD UNIQUE ({})", field()?),
                    5 => format!("ADD PRIMARY KEY ({})", field()?),
                    6 if pg => format!("ALTER COLUMN {} TYPE {}", field()?, col()?.ty(pg)?),
                    13 if pg => format!(
                        "ALTER COLUMN {} {} NOT NULL",
                        field()?,
                        if self.fields.get(self.selected).ok_or(INVALID)?.nullable {
                            "SET"
                        } else {
                            "DROP"
                        }
                    ),
                    6 | 13 => {
                        let f = self.fields.get(self.selected).ok_or(INVALID)?;
                        let ty = col()?.ty(pg)?;
                        let null = if f.nullable != (self.change == 13) {
                            "NULL"
                        } else {
                            "NOT NULL"
                        };
                        format!("MODIFY COLUMN {} {ty} {null}", field()?)
                    }
                    _ => return self.extra_sql(pg),
                };
                format!(
                    "ALTER TABLE {}{} {change}",
                    if pg { "ONLY " } else { "" },
                    source()?
                )
            }
            Action::Empty => format!(
                "TRUNCATE TABLE {}{}",
                if pg { "ONLY " } else { "" },
                source()?
            ),
            Action::Drop => format!("DROP TABLE {}", source()?),
            _ => return Err(INVALID),
        })
    }
}
fn source(t: &Table, pg: bool) -> Result<String> {
    Ok(format!("{}.{}", ident(&t.schema, pg)?, ident(&t.name, pg)?))
}
fn failure(e: sqlx::Error) -> &'static str {
    let state = e.as_database_error().and_then(|d| d.code());
    match (super::mysql_code(&e), state.as_deref()) {
        (Some(1062 | 1050 | 1007 | 1060), _) | (_, Some("23505" | "42P07" | "42P04" | "42701")) => {
            "名称或键值已存在，请检查后重试。"
        }
        (Some(1142 | 1044 | 1227), _) | (_, Some("42501")) => "当前账号没有执行该操作的权限。",
        (Some(1451 | 1452 | 1701), _) | (_, Some("23503" | "2BP01")) => {
            "存在外键或对象依赖，操作未完成。"
        }
        (Some(1048 | 1364), _) | (_, Some("23502")) => "请填写所有必填字段。",
        (_, Some("55006")) => "该库仍有活动连接，请先断开相关会话。",
        _ if read_error(&e) == super::CLOSED => UNKNOWN,
        _ => "操作失败，请核对字段类型、约束与权限。",
    }
}
pub async fn fields(link: &mut Link, t: &Table) -> Result<Vec<Field>> {
    let rows:Vec<(String,String,String,String)>=match link{Link::Dm(c)=>return super::dm::fields(c,t).await,
 Link::My(c)=>sqlx::query_as("SELECT COLUMN_NAME,DATA_TYPE,IS_NULLABLE,EXTRA FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? ORDER BY ORDINAL_POSITION").bind(&t.name).fetch_all(c).await,
 Link::Pg(c)=>sqlx::query_as("SELECT column_name::text,(CASE WHEN udt_schema='pg_catalog' THEN udt_name::text
    WHEN EXISTS(SELECT 1 FROM pg_catalog.pg_type pt JOIN pg_catalog.pg_namespace ns ON ns.oid=pt.typnamespace
    WHERE ns.nspname=col.udt_schema AND pt.typname=col.udt_name AND (pt.typtype IN ('e','c','r','m') OR pt.typcategory='A'))
    THEN udt_schema||'.'||udt_name ELSE 'unsupported' END),is_nullable::text,is_generated::text FROM information_schema.columns col WHERE table_schema=$1 AND table_name=$2  ORDER BY ordinal_position").bind(&t.schema).bind(&t.name).fetch_all(c).await,
 }.map_err(|e|catalog_error(&e))?;
    if rows.is_empty() {
        return Err("没有可用字段，请刷新表结构。");
    }
    Ok(rows
        .into_iter()
        .map(|(name, ty, null, extra)| Field {
            name,
            ty,
            nullable: null == "YES",
            generated: extra == "ALWAYS" || extra.to_ascii_uppercase().contains(" GENERATED"),
        })
        .collect())
}
// A parent-table operation must never silently include descendants. Reject
// inheritance and partition trees for operations whose semantics differ.
async fn standalone(link: &mut Link, t: &Table) -> Result<()> {
    if let Link::Pg(c) = link {
        let safe:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON c.relnamespace=n.oid WHERE n.nspname=$1 AND c.relname=$2 AND c.relkind='r' AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_inherits i WHERE i.inhparent=c.oid OR i.inhrelid=c.oid))")
            .bind(&t.schema).bind(&t.name).fetch_one(c).await.map_err(failure)?;
        if !safe {
            return Err("表不存在或涉及继承、分区，请核对操作范围。");
        }
    }
    Ok(())
}
async fn connect(p: &Profile, server: bool) -> Result<Link> {
    let mut scope = p.clone();
    if server {
        scope.database.clear();
    }
    let pass = scope.password()?;
    crate::adapter::sql_link(&scope, &pass).await
}
#[cfg(test)]
pub async fn describe(p: &Profile, plan: &Plan) -> Result<Vec<Field>> {
    plan.check(p)?;
    fields(&mut connect(p, false).await?, plan.target()?).await
}
pub async fn execute(p: &Profile, plan: &Plan) -> Result<u64> {
    plan.check(p)?;
    if plan.op == Action::Migrate {
        return migrate::run(p, plan).await;
    }
    let mut link = connect(p, plan.op.server()).await?;
    run(&mut link, p, plan).await
}
pub(crate) const PARTIAL_COLUMN: &str = "字段已新增，注释未写入。";

pub(crate) async fn add_column(
    link: &mut Link,
    p: &Profile,
    plan: Plan,
    preview: bool,
) -> Result<String> {
    let table = plan.target()?;
    if plan.op != Action::Alter
        || plan.change != 0
        || plan.columns.len() != 1
        || !p.mcp_endpoint()
        || p.mcp_protected()
        || p.database.trim().is_empty()
    {
        return Err(INVALID);
    }
    let col = &plan.columns[0];
    let sql = plan.statement(p)?;
    link.base_table(&table.schema, &table.name).await?;
    standalone(link, table).await?;
    if fields(link, table)
        .await?
        .iter()
        .any(|f| f.name == col.name)
    {
        return Err(INVALID);
    }
    let mut steps = vec![sql];
    if p.driver != "mysql" && !col.comment.is_empty() {
        steps.push(format!(
            "COMMENT ON COLUMN {}.{} IS {}",
            source(table, true)?,
            ident(&col.name, true)?,
            schema::literal(&col.comment, p.driver == "postgres")?
        ));
    }
    if preview {
        return Ok(steps.join(";\n"));
    }
    if let Link::Dm(c) = link {
        for (index, sql) in steps.into_iter().enumerate() {
            if let Err(e) = c.exec(&sql, &[]).await {
                return Err(if index == 0 { e } else { PARTIAL_COLUMN });
            }
        }
    } else {
        schema::create_bundle(link, steps).await?;
    }
    Ok("ADDED 1".into())
}

pub(crate) async fn run(link: &mut Link, p: &Profile, plan: &Plan) -> Result<u64> {
    plan.check(p)?;
    if matches!(link, Link::Pg(_)) != (p.driver == "postgres") {
        return Err(INVALID);
    }
    if plan.op.transfer() {
        return transfer::dispatch(link, p, plan).await;
    }
    if plan.op == Action::Insert {
        return transfer::run(link, plan).await;
    }
    if matches!(
        plan.op,
        Action::Alter | Action::Empty | Action::Drop | Action::Create
    ) && let Some(t) = &plan.table
    {
        standalone(link, t).await?;
        if let Some(before) = &plan.baseline {
            let mut now = schema::metadata(link, t).await?;
            now.sort();
            if &now != before {
                return Err("对象定义已变化，请刷新后核对修改。");
            }
        }
    }
    if plan.op == Action::Create
        && p.driver == "dm"
        && let Some(t) = &plan.table
        && plan.clone_ddl.as_deref()
            != Some(super::edit::actions::definition(link, t).await?.as_str())
    {
        return Err("对象定义已变化，请刷新后核对修改。");
    }
    if plan.op == Action::Alter && fields(link, plan.target()?).await? != plan.fields {
        return Err("表结构已改变，请重新打开。");
    }
    if plan.op == Action::Alter
        && matches!(plan.change, 6 | 13)
        && let Link::My(c) = link
    {
        // MODIFY rewrites the entire definition. Refuse to discard unrepresented attributes.
        let field = plan.fields.get(plan.selected).ok_or(INVALID)?;
        let safe = sqlx::query_scalar::<_, i64>(
            r#"
            SELECT COUNT(*) FROM information_schema.COLUMNS c
            JOIN information_schema.TABLES t USING(TABLE_SCHEMA,TABLE_NAME)
            WHERE c.TABLE_SCHEMA=DATABASE() AND c.TABLE_NAME=? AND c.COLUMN_NAME=?
            AND c.COLUMN_DEFAULT IS NULL AND c.EXTRA='' AND c.COLUMN_COMMENT=''
            AND c.COLUMN_TYPE NOT LIKE '%unsigned%' AND c.COLUMN_TYPE NOT LIKE '%zerofill%'
            AND (c.COLLATION_NAME IS NULL OR c.COLLATION_NAME=t.TABLE_COLLATION)
            AND c.DATA_TYPE NOT IN ('enum','set','geometry','timestamp')"#,
        )
        .bind(&plan.target()?.name)
        .bind(&field.name)
        .fetch_one(&mut *c)
        .await
        .map_err(failure)?;
        if plan.change == 13 {
            let original:String=sqlx::query_scalar("SELECT COLUMN_TYPE FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? AND COLUMN_NAME=?").bind(&plan.target()?.name).bind(&field.name).fetch_one(&mut *c).await.map_err(failure)?;
            if !original.eq_ignore_ascii_case(&plan.columns.first().ok_or(INVALID)?.ty(false)?) {
                return Err("请核对原字段类型与长度。");
            }
        }
        if safe != 1 {
            return Err("字段含特殊属性，已停止修改以保留原定义。");
        }
    }
    if plan.op == Action::EditDb {
        let props = plan.properties.as_ref().ok_or(INVALID)?;
        let fresh = properties::fetch(link, &p.database).await?;
        if (!props.changed() && !plan.renaming_database(p))
            || fresh.original != props.original
            || fresh.options != props.options
        {
            return Err("数据库属性已变化，请重新打开后核对。");
        }
    }
    if plan.op == Action::Create
        && let Some(t) = &plan.table
        && let Link::Pg(c) = link
    {
        let shared: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM information_schema.columns WHERE table_schema=$1 AND table_name=$2 AND column_default LIKE '%nextval(%')").bind(&t.schema).bind(&t.name).fetch_one(c).await.map_err(failure)?;
        if shared {
            return Err("源表默认值引用序列，请复制建表 SQL 并核对独立序列。");
        }
    }
    if plan.op == Action::Alter && matches!(plan.change, 9..=11) {
        if plan.name.trim() != plan.name {
            return Err(INVALID);
        }
        let group = (plan.change - 8).to_string();
        if !schema::metadata(link, plan.target()?)
            .await?
            .iter()
            .any(|(k, name, _)| *k == group && name == &plan.name)
        {
            return Err("对象已变化，请刷新后重试。");
        }
    }
    if plan.op == Action::Create {
        return schema::create_bundle(link, plan.create_steps(p)?).await;
    }
    let sql = plan.statement(p)?;
    match link {
        Link::Dm(c) => {
            c.exec(&sql, &[]).await?;
        }
        // MySQL rejects ALTER DATABASE and trigger DDL via COM_STMT_PREPARE (1295).
        // One statement built from a quoted identifier and verified server options.
        Link::My(c)
            if plan.op == Action::EditDb
                || plan.op == Action::Alter && matches!(plan.change, 11 | 12) =>
        {
            sqlx::raw_sql(AssertSqlSafe(sql))
                .execute(c)
                .await
                .map_err(failure)?;
        }
        Link::My(c) => {
            sqlx::query(AssertSqlSafe(sql))
                .execute(c)
                .await
                .map_err(failure)?;
        }
        Link::Pg(c) => {
            sqlx::query(AssertSqlSafe(sql))
                .execute(c)
                .await
                .map_err(failure)?;
        }
    }
    Ok(0)
}

#[cfg(test)]
pub(super) async fn roundtrip(p: &Profile, rt: &tokio::runtime::Runtime) -> Result<()> {
    assert_eq!(p.host, "127.0.0.1");
    let mut db = Plan::new(Action::CreateDb, None);
    db.name = "studio_scratch".into();
    let mut locked = p.clone();
    locked.protect = true;
    assert_eq!(execute(&locked, &db).await, Err(PROTECTED));
    execute(p, &db).await?;
    let mut scope = p.clone();
    scope.database.clone_from(&db.name);
    let mut props = properties(&scope).await?;
    assert!(!props.changed());
    if scope.driver == "postgres" {
        props.limit = "25".into();
        let mut schema = Plan::new(Action::CreateSchema, None);
        schema.name = "sales".into();
        execute(&scope, &schema).await?;
        let mut other = Plan::new(Action::Create, None);
        other.name = "editor_test".into();
        other.schema = schema.name;
        other.columns[0].name = "other_id".into();
        execute(&scope, &other).await?;
    } else {
        props.selected = props
            .options
            .iter()
            .position(|(charset, collation)| charset == "utf8mb4" && *collation != props.original.1)
            .ok_or(INVALID)?;
    }
    objects::roundtrip(&scope).await?;
    let mut db_edit = Plan::new(Action::EditDb, None);
    let wanted = props.selection().ok_or(INVALID)?;
    db_edit.properties = Some(props);
    execute(&scope, &db_edit).await?;
    assert_eq!(properties(&scope).await?.original, wanted);
    assert!(execute(&scope, &db_edit).await.is_err());
    let table = Table {
        name: "editor_test".into(),
        schema: if p.driver == "postgres" {
            "public".into()
        } else {
            db.name.clone()
        },
        base: true,
        comment: String::new(),
    };
    let mut create = Plan::new(Action::Create, None);
    create.name = table.name.clone();
    create.columns[0].name = "id".into();
    create.columns[0].primary = true;
    execute(&scope, &create).await?;
    let mut bundle = Plan::new(Action::Create, None);
    bundle.name = "items".into();
    bundle.columns[0].name = "id".into();
    bundle.columns[0].primary = true;
    bundle.columns[0].auto = true;
    bundle.columns.push(Column {
        name: "parent_id".into(),
        nullable: true,
        ..Default::default()
    });
    let pg = scope.driver == "postgres";
    if pg {
        let Link::Pg(mut c) = connect(&scope, false).await? else {
            return Err(INVALID);
        };
        sqlx::query("CREATE FUNCTION public.demo_check() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END; $$").execute(&mut c).await.map_err(failure)?;
    }
    for (change, name) in [(7, "idx_items"), (8, "fk_items"), (12, "trg_items")] {
        bundle.parts.push(schema::Part {
            name: name.into(),
            change,
            extra: schema::Extra {
                columns: "parent_id".into(),
                reference: "editor_test".into(),
                remote: "id".into(),
                function: "public.demo_check".into(),
                ..Default::default()
            },
        });
    }
    execute(&scope, &bundle).await?;
    let items = Table {
        name: "items".into(),
        ..table.clone()
    };
    let objects = schema::snapshot(&scope, &items).await?;
    for part in &bundle.parts {
        assert!(
            objects.rows.iter().any(|r| r.1 == part.name),
            "{}",
            part.name
        );
    }
    for (i, change) in [(2, 11), (1, 10), (0, 9)] {
        let mut drop = Plan::new(Action::Alter, Some(items.clone()));
        drop.fields = objects.fields.clone();
        drop.name = bundle.parts[i].name.clone();
        drop.change = change;
        execute(&scope, &drop).await?;
    }
    execute(&scope, &Plan::new(Action::Drop, Some(items))).await?;
    let snap = schema::snapshot(&scope, &table).await?;
    assert!(snap.rows.iter().any(|r| r.0 == "1") && !snap.ddl.is_empty());
    let mut copy = Plan::new(Action::Create, Some(table.clone()));
    copy.name = "cloned".into();
    execute(&scope, &copy).await?;
    let cloned = Table {
        name: copy.name,
        ..table.clone()
    };
    let pg = scope.driver == "postgres";
    let insert = format!(
        "INSERT INTO {} ({}) VALUES ('31'), ('32');",
        source(&cloned, pg)?,
        ident("id", pg)?
    );
    assert_eq!(transfer::submit_insert(&scope, &insert).await?, 2);
    assert!(transfer::submit_insert(&scope, &insert).await.is_err());
    let mut index = Plan::new(Action::Alter, Some(cloned.clone()));
    let mut before = schema::snapshot(&scope, &cloned).await?;
    before.rows.sort();
    index.fields = before.fields;
    index.baseline = Some(before.rows);
    index.change = 7;
    index.name = "idx_cloned".into();
    index.extra.columns = "id".into();
    execute(&scope, &index).await?;
    index.change = 9;
    assert_eq!(
        execute(&scope, &index).await,
        Err("对象定义已变化，请刷新后核对修改。")
    );
    let mut current = schema::snapshot(&scope, &cloned).await?;
    current.rows.sort();
    index.baseline = Some(current.rows);
    index.fields = current.fields;
    execute(&scope, &index).await?;
    execute(&scope, &Plan::new(Action::Drop, Some(cloned))).await?;
    if scope.driver == "postgres" {
        let mut link = connect(&scope, false).await?;
        assert!(link.schema_names().await?.iter().any(|s| s == "sales"));
        for schema in ["public", "sales"] {
            let list = link.list_in(0, None, false, "editor_test", schema).await?;
            assert_eq!(list.tables.len(), 1);
            assert_eq!(list.tables[0].schema, schema);
        }
    } else {
        let mut link = connect(&scope, false).await?;
        let Link::My(c) = &mut link else {
            return Err(INVALID);
        };
        sqlx::query("CREATE TABLE typed_values(id BIGINT PRIMARY KEY, priority ENUM('a,b','normal'), flags SET('new','blue'), dt DATETIME(3))").execute(&mut *c).await.map_err(failure)?;
        sqlx::query("INSERT INTO typed_values VALUES(1,'normal','new','2026-12-02 14:38:25.568')")
            .execute(c)
            .await
            .map_err(failure)?;
        let typed = Table {
            name: "typed_values".into(),
            ..table.clone()
        };
        let v = link.preview(typed, super::Window::first(10), None).await?;
        assert_eq!(
            v.info[1].as_ref().ok_or(INVALID)?.choices,
            ["a,b", "normal"]
        );
        assert_eq!(v.info[2].as_ref().ok_or(INVALID)?.choices, ["new", "blue"]);
        assert_eq!(v.rows[0][3], "2026-12-02 14:38:25.568");
    }
    let form = |op| Plan::new(op, Some(table.clone()));
    let mut alter = form(Action::Alter);
    alter.fields = describe(&scope, &alter).await?;
    alter.columns[0] = Column {
        name: "payload".into(),
        kind: 5,
        nullable: true,
        primary: false,
        ..Default::default()
    };
    execute(&scope, &alter).await?;
    let mut resize = form(Action::Alter);
    resize.fields = describe(&scope, &resize).await?;
    resize.change = 6;
    resize.selected = 1;
    resize.columns[0].kind = 3;
    assert!(resize.destructive());
    execute(&scope, &resize).await?;
    resize.fields = describe(&scope, &resize).await?;
    assert!(resize.fields[1].nullable);
    assert_eq!(resize.fields[1].ty, "varchar");
    resize.change = 13;
    for expected in [false, true] {
        assert!(resize.destructive());
        execute(&scope, &resize).await?;
        resize.fields = describe(&scope, &resize).await?;
        assert_eq!(resize.fields[1].nullable, expected);
    }
    resize.change = 6;
    resize.columns[0].kind = 5;
    execute(&scope, &resize).await?;
    let mut row = form(Action::Insert);
    row.fields = describe(&scope, &row).await?;
    assert_eq!(row.fields.len(), 2);
    row.values = vec![
        Value {
            mode: 1,
            text: "9007199254740993".into(),
        },
        Value {
            mode: 1,
            text: "a'\\b\n中文".repeat(300),
        },
    ];
    execute(&scope, &row).await?;
    assert!(execute(&scope, &row).await.is_err());
    for (ext, mode) in [("jsonl", 1), ("sql", 1), ("sql", 0), ("sql", 2)] {
        let mut export = form(Action::Export);
        let path =
            std::env::temp_dir().join(format!("fdshell-{}-{mode}.{ext}", std::process::id()));
        export.path = Some(path.clone());
        export.json = ext == "jsonl";
        export.mode = mode;
        let count = execute(&scope, &export).await?;
        assert_eq!(count, u64::from(mode != 0));
        let bytes = std::fs::read(&path).map_err(|_| INVALID)?;
        assert_eq!(bytes.starts_with(b"CREATE TABLE"), mode != 1);
        assert!(execute(&scope, &export).await.is_err());
        if mode == 1 {
            execute(&scope, &form(Action::Empty)).await?;
            let mut import = form(Action::Import);
            import.path = Some(path.clone());
            let mut bad = if ext == "jsonl" {
                (1..=201)
                    .map(|id| format!("{{\"id\":{id},\"payload\":null}}\n"))
                    .collect::<String>()
                    .into_bytes()
            } else {
                bytes.clone()
            };
            bad.extend_from_slice(b"DROP TABLE editor_test;\n");
            std::fs::write(&path, bad).map_err(|_| INVALID)?;
            assert!(execute(&scope, &import).await.is_err());
            std::fs::write(&path, &bytes).map_err(|_| INVALID)?;
            assert_eq!(execute(&scope, &import).await?, 1);
            if ext == "jsonl" {
                let data = (1..=412)
                    .map(|id| format!("{{\"id\":{id},\"payload\":null}}\n"))
                    .collect::<String>();
                std::fs::write(&path, data).map_err(|_| INVALID)?;
                assert_eq!(execute(&scope, &import).await?, 412);
                execute(&scope, &form(Action::Empty)).await?;
                execute(&scope, &row).await?;
            }
        }
        std::fs::remove_file(&path).map_err(|_| INVALID)?;
    }
    {
        let mut b = super::Browser::new(
            connect(&scope, false).await?,
            &scope,
            std::time::Instant::now(),
        )
        .await?;
        let ctx = crate::egui::Context::default();
        b.preview = Some(
            b.link
                .as_mut()
                .ok_or(INVALID)?
                .preview(table.clone(), super::Window::first(500), None)
                .await?,
        );
        let mut reader = b.expanded(0, 1, rt, &ctx)?;
        let field = loop {
            if let Some(reply) = reader.poll() {
                break reply?;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        };
        assert_eq!(field.current.as_ref(), Some(&row.values[1].text));
        let replacement = "新值😀".repeat(900);
        b.apply_value(&scope, 0, 1, field.old, Some(replacement.clone()))?;
        b.save_cell(&scope, rt, &ctx)?;
        loop {
            if b.poll_cell() {
                break;
            }
            if let Some(msg) = b.editor.as_ref().and_then(|e| e.error) {
                return Err(msg);
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        let mut reader = b.expanded(0, 1, rt, &ctx)?;
        loop {
            if let Some(reply) = reader.poll() {
                assert_eq!(reply?.current.as_ref(), Some(&replacement));
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    }
    transfer::roundtrip(&scope, &table).await?;
    let mut json = form(Action::Alter);
    json.fields = describe(&scope, &json).await?;
    json.columns[0] = Column {
        name: "config".into(),
        kind: 11,
        nullable: true,
        primary: false,
        ..Default::default()
    };
    execute(&scope, &json).await?;
    let mut link = connect(&scope, false).await?;
    let v = link
        .preview(table.clone(), super::Window::first(1), None)
        .await?;
    let input = "{\n \"z\": 9007199254740993, \"x\":true\n}";
    let patch = super::edit::Patch::new(&v, 0, 2)?;
    patch.write(&mut link, Some(input)).await?;
    let after = link
        .preview(table.clone(), super::Window::first(1), None)
        .await?;
    assert!(after.rows[0][2].contains("9007199254740993"));
    drop(link);
    execute(&scope, &form(Action::Drop)).await?;
    execute(&scope, &Plan::new(Action::DropDb, None)).await?;
    Ok(())
}
