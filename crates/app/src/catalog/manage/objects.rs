//! Catalog objects belong to one database and one schema. No implicit drop/recreate.
use super::{Action, INVALID, Link, Plan, Profile, Result, connect, failure, ident};
use sqlx::{AssertSqlSafe, Row};
mod dm;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    View,
    Function,
    Procedure,
}
impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Self::View => "视图",
            Self::Function => "函数",
            Self::Procedure => "存储过程",
        }
    }
    pub fn keyword(self) -> &'static str {
        match self {
            Self::View => "VIEW",
            Self::Function => "FUNCTION",
            Self::Procedure => "PROCEDURE",
        }
    }
    pub fn template(self, driver: &str) -> &'static str {
        if driver == "dm" {
            return match self {
                Self::View => "SELECT 1 AS sample_value FROM DUAL",
                Self::Function => "(p_value IN INT) RETURN INT\nAS\nBEGIN\n  RETURN p_value;\nEND;",
                Self::Procedure => "(p_value IN INT)\nAS\nBEGIN\n  PRINT p_value;\nEND;",
            };
        }
        match (self, driver == "postgres") {
            (Self::View, _) => "SELECT 1 AS value",
            (Self::Function, true) => {
                "(value integer)\nRETURNS integer\nLANGUAGE sql\nAS $$\n  SELECT value;\n$$"
            }
            (Self::Procedure, true) => {
                "(IN value integer)\nLANGUAGE plpgsql\nAS $$\nBEGIN\n  RAISE NOTICE '%', value;\nEND;\n$$"
            }
            (Self::Function, false) => {
                "(value INT)\nRETURNS INT\nDETERMINISTIC\nNO SQL\nSQL SECURITY INVOKER\nBEGIN\n  RETURN value;\nEND"
            }
            (Self::Procedure, false) => {
                "(IN value INT)\nSQL SECURITY INVOKER\nBEGIN\n  SELECT value;\nEND"
            }
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub kind: Kind,
    pub schema: String,
    pub name: String,
    pub args: String,
    oid: i64,
}
impl Object {
    pub fn new(kind: Kind, schema: &str, name: &str) -> Self {
        Self {
            kind,
            schema: schema.into(),
            name: name.into(),
            args: String::new(),
            oid: 0,
        }
    }
    pub fn qualified(&self, pg: bool) -> Result<String> {
        Ok(format!(
            "{}.{}",
            ident(&self.schema, pg)?,
            ident(&self.name, pg)?
        ))
    }
    pub fn check(&self, p: &Profile) -> Result<()> {
        Plan::new(Action::Create, None).check(p)?;
        if p.driver != "postgres" && self.schema != p.database
            || self.schema.starts_with("pg_")
            || self.schema == "information_schema"
        {
            return Err("该架构受保护。");
        }
        Ok(())
    }
    pub fn prefix(&self, pg: bool, view: &Options) -> Result<String> {
        let target = self.qualified(pg)?;
        if self.kind != Kind::View {
            return Ok(format!("CREATE {} {target}", self.kind.keyword()));
        }
        if pg {
            Ok(format!("CREATE VIEW {target} AS\n"))
        } else {
            Ok(format!(
                "CREATE ALGORITHM={} SQL SECURITY {} VIEW {target} AS\n",
                ALGORITHMS[view.algorithm], SECURITY[view.security]
            ))
        }
    }
    pub fn create_sql(&self, pg: bool, view: &Options, body: &str) -> Result<String> {
        let body = body.trim().trim_end_matches(';').trim_end();
        if body.is_empty() {
            return Err(INVALID);
        }
        let suffix = if self.kind == Kind::View {
            CHECKS[view.check]
        } else {
            ""
        };
        Ok(format!("{}{body}{suffix};", self.prefix(pg, view)?))
    }
}
#[derive(Default, Clone)]
pub struct Options {
    pub algorithm: usize,
    pub security: usize,
    pub check: usize,
}
pub const ALGORITHMS: [&str; 3] = ["UNDEFINED", "MERGE", "TEMPTABLE"];
pub const SECURITY: [&str; 2] = ["INVOKER", "DEFINER"];
pub const CHECKS: [&str; 3] = [
    "",
    "\nWITH LOCAL CHECK OPTION",
    "\nWITH CASCADED CHECK OPTION",
];
const STALE: &str = "定义不可见或对象已变化，请刷新并检查权限。";
pub async fn list(p: &Profile, schema: &str) -> Result<Vec<Object>> {
    match connect(p, false).await? {
        Link::Dm(mut c) => dm::list(&mut c, schema).await,
        Link::My(mut c) => {
            let rows:Vec<(String,String)>=sqlx::query_as("SELECT ROUTINE_NAME,CAST(ROUTINE_TYPE AS CHAR CHARACTER SET utf8mb4) FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA=DATABASE() ORDER BY ROUTINE_TYPE,ROUTINE_NAME")
            .fetch_all(&mut c).await.map_err(failure)?;
            Ok(rows
                .into_iter()
                .map(|(name, k)| {
                    Object::new(
                        if k == "FUNCTION" {
                            Kind::Function
                        } else {
                            Kind::Procedure
                        },
                        &p.database,
                        &name,
                    )
                })
                .collect())
        }
        Link::Pg(mut c) => {
            let rows:Vec<(String,String,bool,String,i64)>=sqlx::query_as("SELECT n.nspname::text,p.proname::text,p.prokind='f',pg_catalog.oidvectortypes(p.proargtypes),p.oid::bigint FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace WHERE p.prokind IN ('p','f') AND n.nspname=$1 AND has_schema_privilege(n.oid,'USAGE') ORDER BY 3 DESC,2,4")
            .bind(schema).fetch_all(&mut c).await.map_err(failure)?;
            Ok(rows
                .into_iter()
                .map(|(schema, name, f, args, oid)| Object {
                    kind: if f { Kind::Function } else { Kind::Procedure },
                    schema,
                    name,
                    args,
                    oid,
                })
                .collect())
        }
    }
}
// Copy the query, never the source owner. The user reviews the generated DDL.
pub fn duplicate_view(sql: &str, pg: bool) -> Result<(String, Options)> {
    let mut options = Options::default();
    let mut rest = sql;
    while !rest.trim_start().is_empty() {
        rest = rest.trim_start();
        let (tok, tail) = rest.split_at(crate::query::layout::span(rest, pg)?);
        if tok.eq_ignore_ascii_case("AS") {
            let head = &sql[..sql.len() - rest.len()];
            if !pg {
                options.algorithm = ALGORITHMS
                    .iter()
                    .position(|k| head.contains(&format!("ALGORITHM={k}")))
                    .unwrap_or_default();
            }
            let mut body = tail.trim().trim_end_matches(';').trim_end();
            for (idx, k) in [
                " WITH LOCAL CHECK OPTION",
                " WITH CASCADED CHECK OPTION",
                " WITH CHECK OPTION",
            ]
            .iter()
            .enumerate()
            {
                if let Some(v) = body.strip_suffix(k) {
                    options.check = (idx + 1).min(2);
                    body = v;
                    break;
                }
            }
            return Ok((body.into(), options));
        }
        rest = tail;
    }
    Err(INVALID)
}
pub async fn view_rows(p: &Profile, o: &Object, index: usize) -> Result<super::super::Preview> {
    if o.kind != Kind::View || p.driver != "postgres" && o.schema != p.database {
        return Err(INVALID);
    }
    let t = super::Table {
        schema: o.schema.clone(),
        name: o.name.clone(),
        base: false,
        comment: String::new(),
    };
    let mut window = super::super::Window::first(300);
    window.index = index;
    connect(p, false).await?.read_page(t, window, None).await
}
pub async fn definition(p: &Profile, o: &Object) -> Result<String> {
    let target = o.qualified(p.driver != "mysql")?;
    let text=match connect(p,false).await?{
        Link::Dm(mut c)=>dm::definition(&mut c, o).await?,
        Link::My(mut c)=>{
            let q=format!("SHOW CREATE {} {target}",o.kind.keyword());
            let row=sqlx::raw_sql(AssertSqlSafe(q)).fetch_one(&mut c).await.map_err(|_|STALE)?;
            row.try_get::<Option<String>,_>(if o.kind==Kind::View{1}else{2}).map_err(|_|STALE)?.ok_or(STALE)?
        }
        Link::Pg(mut c) if o.kind==Kind::View=>{
            let body:String=sqlx::query_scalar("SELECT pg_catalog.pg_get_viewdef(c.oid,true) FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE c.relkind='v' AND n.nspname=$1 AND c.relname=$2")
            .bind(&o.schema).bind(&o.name).fetch_one(&mut c).await.map_err(|_|STALE)?;
            format!("CREATE OR REPLACE VIEW {target} AS\n{body}")
        }
        Link::Pg(mut c)=>sqlx::query_scalar("SELECT pg_catalog.pg_get_functiondef(p.oid) FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace WHERE p.oid::bigint=$1 AND n.nspname=$2 AND p.proname=$3 AND pg_catalog.oidvectortypes(p.proargtypes)=$4")
            .bind(o.oid).bind(&o.schema).bind(&o.name).bind(&o.args).fetch_one(&mut c).await.map_err(|_|STALE)?,
    };
    if text.len() > 1024 * 1024 {
        return Err("定义超过 1 MiB，无法在编辑器中安全打开。");
    }
    Ok(text)
}
#[derive(Clone)]
pub enum Change {
    Create,
    Replace(String),
    Drop,
}
pub async fn apply(p: &Profile, o: &Object, change: Change, sql: &str) -> Result<()> {
    o.check(p)?;
    let pg = p.driver == "postgres";
    let target = o.qualified(p.driver != "mysql")?;
    if p.driver == "dm" {
        let Link::Dm(mut c) = connect(p, false).await? else {
            return Err(INVALID);
        };
        return dm::apply(&mut c, o, change, sql).await;
    }
    let dropping = matches!(change, Change::Drop);
    let ddl = match change {
        Change::Create => sql.to_owned(),
        Change::Drop => {
            let signature = if pg && o.kind != Kind::View {
                if !list(p, &o.schema).await?.contains(o) {
                    return Err(STALE);
                }
                format!("({})", o.args)
            } else {
                String::new()
            };
            format!("DROP {} {target}{signature}", o.kind.keyword())
        }
        Change::Replace(original) => {
            if !pg && o.kind != Kind::View {
                return Err(INVALID);
            }
            if definition(p, o).await? != original {
                return Err(STALE);
            }
            // Keep the object identity and owner fixed, even in a pasted definition.
            let header = if pg {
                original.lines().next().ok_or(INVALID)?
            } else {
                original.split_once(" AS ").map(|(h, _)| h).ok_or(INVALID)?
            };
            if header.is_empty() || !sql.starts_with(header) {
                return Err("请保留原定义的对象名称和参数，仅修改正文。");
            }
            if pg {
                sql.to_owned()
            } else {
                let tail = sql.strip_prefix("CREATE ").ok_or(INVALID)?;
                format!("ALTER {tail}")
            }
        }
    };
    let result = match connect(p, false).await? {
        Link::Dm(_) => return Err(INVALID),
        Link::My(mut c) => {
            // MySQL 1295 is a prepare-time rejection. Never retry a submitted change.
            match sqlx::query(AssertSqlSafe(ddl.as_str()))
                .execute(&mut c)
                .await
            {
                Err(e) if super::super::mysql_code(&e) == Some(1295) => {
                    if !dropping {
                        mysql_definition(&ddl, o.kind)?;
                    }
                    sqlx::raw_sql(AssertSqlSafe(ddl))
                        .execute(&mut c)
                        .await
                        .map(|_| ())
                }
                r => r.map(|_| ()),
            }
        }
        Link::Pg(mut c) => sqlx::query(AssertSqlSafe(ddl))
            .execute(&mut c)
            .await
            .map(|_| ()),
    };
    result.map_err(|e| {
        match (
            super::super::mysql_code(&e),
            e.as_database_error().and_then(|db| db.code()).as_deref(),
        ) {
            (Some(1304), _) | (_, Some("42723")) => "对象已存在，请更换名称或刷新。",
            (Some(1064), _) | (_, Some("42601")) => "定义语法错误，请检查参数和正文。",
            (Some(1418 | 1419 | 1370), _) => "服务器限制了例程创建或修改，请检查权限及函数声明。",
            _ => failure(e),
        }
    })
}
// COM_QUERY allows batches. For unsupported prepared DDL accept only a single
// statement or one BEGIN/END routine body. Reject ambiguous SQL modes and
// executable comments instead of interpreting them locally.
fn mysql_definition(sql: &str, kind: Kind) -> Result<()> {
    const SINGLE: &str = "请仅提交一条对象定义，移除 DELIMITER、额外语句或不明确的转义。";
    let mut rest = sql.trim().strip_suffix(';').unwrap_or(sql.trim());
    let mut compound = false;
    let mut ended = false;
    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        if ended
            || rest.starts_with("/*!")
            || rest.starts_with("/*M!")
            || rest.starts_with("--")
                && !rest.as_bytes().get(2).is_some_and(u8::is_ascii_whitespace)
        {
            return Err(SINGLE);
        }
        let (token, next) = rest.split_at(crate::query::layout::span(rest, false)?);
        rest = next;
        if token.contains('\\') || token.eq_ignore_ascii_case("DELIMITER") {
            return Err(SINGLE);
        }
        if token.eq_ignore_ascii_case("BEGIN") {
            if compound || kind == Kind::View {
                return Err(SINGLE);
            }
            compound = true;
        } else if token.eq_ignore_ascii_case("END") && compound {
            let suffix = rest
                .trim_start()
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or("");
            if !["IF", "LOOP", "WHILE", "CASE", "REPEAT"]
                .iter()
                .any(|k| k.eq_ignore_ascii_case(suffix))
            {
                ended = true;
            }
        } else if token == ";" && !compound {
            return Err(SINGLE);
        }
    }
    if compound && !ended {
        return Err(SINGLE);
    }
    Ok(())
}
#[test]
fn reject_batches() {
    assert!(mysql_definition("CREATE VIEW v AS SELECT ';'; DROP TABLE t;", Kind::View).is_err());
    assert!(
        mysql_definition(
            "CREATE PROCEDURE p() BEGIN SELECT 1; END; SELECT 2",
            Kind::Procedure
        )
        .is_err()
    );
    assert!(
        mysql_definition(
            "CREATE PROCEDURE p() BEGIN SELECT 'a;'; SELECT 2; END;",
            Kind::Procedure
        )
        .is_ok()
    );
}
#[cfg(test)]
pub(super) async fn roundtrip(p: &Profile) -> Result<()> {
    assert_eq!(p.host, "127.0.0.1");
    let pg = p.driver == "postgres";
    let schema = if pg { "sales" } else { &p.database };
    for kind in [Kind::View, Kind::Procedure, Kind::Function] {
        let mut o = Object::new(
            kind,
            schema,
            &format!("demo_{}", kind.keyword().to_lowercase()),
        );
        let quoted = p.driver != "mysql";
        let sql = o.create_sql(quoted, &Options::default(), kind.template(&p.driver))?;
        let mut protected = p.clone();
        protected.protect = true;
        assert_eq!(
            apply(&protected, &o, Change::Create, &sql).await,
            Err(super::PROTECTED)
        );
        apply(p, &o, Change::Create, &sql).await?;
        if kind != Kind::View {
            o = list(p, schema)
                .await?
                .into_iter()
                .find(|i| i.name == o.name)
                .ok_or(INVALID)?;
        }
        let text = definition(p, &o).await?;
        assert!(text.contains(&o.name));
        if kind == Kind::View {
            let data = view_rows(&protected, &o, 0).await?;
            assert_eq!(data.rows[0][0], "1");
            assert!(!data.table.base);
            let (body, opts) = duplicate_view(&text, quoted)?;
            let duplicate = Object::new(kind, schema, "copy_view");
            let create = duplicate.create_sql(quoted, &opts, &body)?;
            apply(p, &duplicate, Change::Create, &create).await?;
            assert_eq!(view_rows(p, &duplicate, 0).await?.rows[0][0], "1");
            apply(p, &duplicate, Change::Drop, "").await?;
            assert_eq!(
                apply(p, &o, Change::Replace("stale".into()), &text).await,
                Err(STALE)
            );
        }
        if kind == Kind::View || quoted {
            apply(p, &o, Change::Replace(text.clone()), &text).await?;
        }
        if pg && kind == Kind::Function {
            let second = sql.replace("integer", "bigint");
            apply(p, &o, Change::Create, &second).await?;
            let other = list(p, schema)
                .await?
                .into_iter()
                .find(|v| v.name == o.name && v.args != o.args)
                .ok_or(INVALID)?;
            apply(p, &other, Change::Drop, "").await?;
            assert_eq!(definition(p, &o).await?, text);
        }
        apply(p, &o, Change::Drop, "").await?;
    }
    Ok(())
}
