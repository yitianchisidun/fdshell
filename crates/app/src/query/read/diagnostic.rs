//! Closed single-row expressions. Resolve names against the caller's approved
//! table list before they can enter a plan. Aliases never reach the server.
use super::{BLOCK, Dialect, Input, Plan, Result, Table, quote};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Engine {
    Pg,
    My,
    Dm,
}
#[derive(Clone)]
pub(crate) struct Diagnostic {
    engine: Engine,
    fields: Vec<(Value, Option<String>)>,
}
#[derive(Clone)]
enum Value {
    Integer(i64),
    Text(String),
    Scalar(&'static str, &'static str),
    Exists(Table),
    TablePrivilege(Table, &'static str),
    SchemaPrivilege(Table, &'static str),
    DatabasePrivilege(&'static str),
}

fn reference(input: &mut Input<'_>, tables: &[&Table]) -> Result<Table> {
    let first = input.name()?;
    let (schema, name) = if input.symbol('.') {
        (first, input.name()?)
    } else {
        ("public".into(), first)
    };
    tables
        .iter()
        .copied()
        .find(|t| t.base && t.name == name && schema == t.schema)
        .cloned()
        .ok_or(BLOCK)
}

fn literal<'a>(input: &mut Input<'a>) -> Result<&'a str> {
    let (s, rest) = input
        .rest
        .strip_prefix('\'')
        .and_then(|v| v.split_once('\''))
        .ok_or(BLOCK)?;
    if s.contains('\\') || s.chars().any(char::is_control) {
        return Err(BLOCK);
    }
    input.rest = rest.trim_start();
    Ok(s)
}

fn privilege(input: &mut Input<'_>, choices: &[&'static str]) -> Result<&'static str> {
    if !input.symbol(',') {
        return Err(BLOCK);
    }
    let value = literal(input)?;
    choices
        .iter()
        .copied()
        .find(|s| s.eq_ignore_ascii_case(value))
        .ok_or(BLOCK)
}
fn pg_builtin(input: &mut Input<'_>) {
    let mut prefix = *input;
    if prefix.name().as_deref() == Ok("pg_catalog") && prefix.symbol('.') {
        *input = prefix;
    }
}
fn no_args(input: &mut Input<'_>, key: &str) -> bool {
    let mut test = *input;
    if test.keyword(key) && test.symbol('(') && test.symbol(')') {
        *input = test;
        true
    } else {
        false
    }
}

fn dm(input: &mut Input<'_>) -> Result<Value> {
    use Value::Scalar;
    if input.keyword("USER") {
        return Ok(Scalar("USER", "USER"));
    }
    if input.keyword("ID_CODE") {
        if input.symbol('(') && !input.symbol(')') {
            return Err(BLOCK);
        }
        return Ok(Scalar("ID_CODE()", "ID_CODE"));
    }
    if input.keyword("SF_GET_SCHEMA_NAME_BY_ID")
        && input.symbol('(')
        && input.keyword("CURRENT_SCHID")
    {
        if input.symbol('(') && !input.symbol(')') {
            return Err(BLOCK);
        }
        if input.symbol(')') {
            return Ok(Scalar(
                "SF_GET_SCHEMA_NAME_BY_ID(CURRENT_SCHID())",
                "CURRENT_SCHEMA",
            ));
        }
    } else if input.keyword("SYS_CONTEXT")
        && input.symbol('(')
        && literal(input)?.eq_ignore_ascii_case("USERENV")
        && input.symbol(',')
        && literal(input)?.eq_ignore_ascii_case("CURRENT_SCHEMA")
        && input.symbol(')')
    {
        return Ok(Scalar(
            "SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA')",
            "CURRENT_SCHEMA",
        ));
    }
    Err(BLOCK)
}
fn mysql(input: &mut Input<'_>) -> Result<Value> {
    for (key, sql) in [
        ("VERSION", "VERSION()"),
        ("DATABASE", "DATABASE()"),
        ("SCHEMA", "SCHEMA()"),
        ("USER", "USER()"),
        ("CURRENT_USER", "CURRENT_USER()"),
    ] {
        if input.keyword(key) {
            if input.symbol('(') {
                if !input.symbol(')') {
                    return Err(BLOCK);
                }
            } else if key != "CURRENT_USER" {
                return Err(BLOCK);
            }
            return Ok(Value::Scalar(sql, sql));
        }
    }
    Err(BLOCK)
}
fn postgres(input: &mut Input<'_>, tables: &[&Table]) -> Result<Value> {
    use Value::Scalar;
    if input.keyword("CURRENT_USER") {
        return Ok(Scalar("CURRENT_USER", "current_user"));
    }
    if input.keyword("SESSION_USER") {
        return Ok(Scalar("SESSION_USER", "session_user"));
    }
    if input.keyword("EXISTS") {
        if !(input.symbol('(')
            && input.keyword("SELECT")
            && input.number(false)? == 1
            && input.keyword("FROM"))
        {
            return Err(BLOCK);
        }
        let table = reference(input, tables)?;
        if input.keyword("LIMIT") && input.number(false)? != 1 {
            return Err(BLOCK);
        }
        return input
            .symbol(')')
            .then_some(Value::Exists(table))
            .ok_or(BLOCK);
    }
    pg_builtin(input);
    if input.keyword("CURRENT_SCHEMA") {
        if input.symbol('(') && !input.symbol(')') {
            return Err(BLOCK);
        }
        return Ok(Scalar("pg_catalog.current_schema()", "current_schema"));
    }
    if no_args(input, "CURRENT_DATABASE") {
        return Ok(Scalar("pg_catalog.current_database()", "current_database"));
    }
    if no_args(input, "VERSION") {
        return Ok(Scalar("pg_catalog.version()", "version"));
    }
    if input.keyword("SPLIT_PART") && input.symbol('(') {
        pg_builtin(input);
        if no_args(input, "VERSION")
            && input.symbol(',')
            && literal(input)? == " "
            && input.symbol(',')
            && input.number(false)? == 2
            && input.symbol(')')
        {
            return Ok(Scalar(
                "pg_catalog.split_part(pg_catalog.version(), ' ', 2)",
                "split_part",
            ));
        }
        return Err(BLOCK);
    }
    let expr = if input.keyword("HAS_TABLE_PRIVILEGE") && input.symbol('(') {
        let mut name = Input {
            rest: literal(input)?,
            dialect: Dialect::Postgres,
        };
        let t = reference(&mut name, tables)?;
        if !name.rest.is_empty() {
            return Err(BLOCK);
        }
        Value::TablePrivilege(
            t,
            privilege(
                input,
                &[
                    "SELECT",
                    "INSERT",
                    "UPDATE",
                    "DELETE",
                    "TRUNCATE",
                    "REFERENCES",
                    "TRIGGER",
                ],
            )?,
        )
    } else if input.keyword("HAS_SCHEMA_PRIVILEGE") && input.symbol('(') {
        let schema = literal(input)?;
        let t = tables
            .iter()
            .copied()
            .find(|t| t.base && t.schema == schema)
            .ok_or(BLOCK)?;
        Value::SchemaPrivilege(t.clone(), privilege(input, &["USAGE", "CREATE"])?)
    } else if input.keyword("HAS_DATABASE_PRIVILEGE") && input.symbol('(') {
        pg_builtin(input);
        if !no_args(input, "CURRENT_DATABASE") {
            return Err(BLOCK);
        }
        Value::DatabasePrivilege(privilege(
            input,
            &["CONNECT", "CREATE", "TEMP", "TEMPORARY"],
        )?)
    } else {
        return Err(BLOCK);
    };
    input.symbol(')').then_some(expr).ok_or(BLOCK)
}

pub(super) fn parse(mut input: Input<'_>, tables: &[&Table]) -> Result<Plan> {
    if !input.keyword("SELECT") {
        return Err(BLOCK);
    }
    let engine = match input.dialect {
        Dialect::Postgres => Engine::Pg,
        Dialect::Mysql => Engine::My,
        Dialect::Dameng(_) => Engine::Dm,
    };
    let mut fields = Vec::new();
    loop {
        if fields.len() >= 16 {
            return Err(BLOCK);
        }
        let expr = if input.rest.starts_with('\'') {
            Value::Text(input.scalar_value()?)
        } else if input.rest.starts_with(['-', '+'])
            || input.rest.starts_with(|c: char| c.is_ascii_digit())
        {
            Value::Integer(input.number(true)?)
        } else {
            match engine {
                Engine::Pg => postgres(&mut input, tables)?,
                Engine::My => mysql(&mut input)?,
                Engine::Dm => dm(&mut input)?,
            }
        };
        let alias = input.keyword("AS").then(|| input.name()).transpose()?;
        fields.push((expr, alias));
        if !input.symbol(',') {
            break;
        }
    }
    if engine == Engine::Dm && input.keyword("FROM") && !input.keyword("DUAL") {
        return Err(BLOCK);
    }
    input.symbol(';');
    if !input.rest.is_empty() {
        return Err(BLOCK);
    }
    Ok(Plan::Diagnostic(Diagnostic { engine, fields }))
}

impl Value {
    fn table(&self) -> Option<&Table> {
        match self {
            Self::Exists(t) | Self::TablePrivilege(t, _) | Self::SchemaPrivilege(t, _) => Some(t),
            _ => None,
        }
    }
    fn expression(
        &self,
        mut param: impl FnMut(String) -> String,
    ) -> (String, &'static str, &'static str) {
        let name = |t: &Table| format!("{}.{}", quote(&t.schema, true), quote(&t.name, true));
        match self {
            Self::Integer(n) => (n.to_string(), "result", "bigint"),
            Self::Text(s) => (param(s.clone()), "result", "text"),
            Self::Scalar(sql, label) => (sql.to_string(), label, "text"),
            Self::Exists(t) => (
                format!("EXISTS (SELECT 1 FROM {} LIMIT 1)", name(t)),
                "exists",
                "bool",
            ),
            Self::TablePrivilege(t, p) => (
                format!("pg_catalog.has_table_privilege({}, '{p}')", param(name(t))),
                "has_table_privilege",
                "bool",
            ),
            Self::SchemaPrivilege(t, p) => (
                format!(
                    "pg_catalog.has_schema_privilege({}, '{p}')",
                    param(t.schema.clone())
                ),
                "has_schema_privilege",
                "bool",
            ),
            Self::DatabasePrivilege(p) => (
                format!("pg_catalog.has_database_privilege(pg_catalog.current_database(), '{p}')"),
                "has_database_privilege",
                "bool",
            ),
        }
    }
}

impl Diagnostic {
    pub(crate) fn tables(&self) -> impl Iterator<Item = &Table> {
        self.fields.iter().filter_map(|(e, _)| e.table())
    }
    pub(crate) fn probes(&self) -> impl Iterator<Item = &Table> {
        self.fields.iter().filter_map(|(e, _)| {
            if let Value::Exists(t) = e {
                Some(t)
            } else {
                None
            }
        })
    }
    pub(super) fn formatted(&self) -> String {
        let fields = self
            .fields
            .iter()
            .map(|(e, a)| {
                let (mut sql, _, _) = e.expression(|s| format!("'{}'", s.replace('\'', "''")));
                if let Some(a) = a {
                    sql.push_str(" AS ");
                    sql.push_str(&quote(a, self.engine != Engine::My));
                }
                sql
            })
            .collect::<Vec<_>>()
            .join(",\n       ");
        format!("SELECT {fields};")
    }
    pub(crate) fn compile(&self, engine: Engine) -> Result<Compiled> {
        if self.engine != engine {
            return Err(BLOCK);
        }
        let mut args = vec![];
        let mut columns = vec![];
        let mut values = vec![];
        for (e, a) in &self.fields {
            let (sql, label, ty) = e.expression(|s| {
                args.push(s);
                if engine != Engine::Pg {
                    return "?".into();
                }
                format!("{}{}::pg_catalog.text", '$', args.len())
            });
            columns.push((a.clone().unwrap_or_else(|| label.into()), ty.into()));
            values.push(match engine {
                Engine::Pg => format!("({sql})::pg_catalog.text"),
                Engine::My => format!("CAST({sql} AS CHAR CHARACTER SET utf8mb4)"),
                Engine::Dm => sql,
            });
        }
        Ok(Compiled {
            sql: format!("SELECT {}", values.join(", ")),
            args,
            columns,
        })
    }
}
pub(crate) struct Compiled {
    pub sql: String,
    pub args: Vec<String>,
    pub columns: Vec<(String, String)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::read::{parse, parse_for};
    fn tasks() -> Table {
        Table {
            schema: "business".into(),
            name: "tasks".into(),
            base: true,
            comment: String::new(),
        }
    }

    #[test]
    fn diagnostic_round_trip_and_arguments() -> Result<()> {
        let t = tasks();
        let query = "SELECT current_database() AS db, split_part(version(), ' ', 2) AS pg_version, EXISTS (SELECT 1 FROM business.tasks LIMIT 1) AS task_exists, has_table_privilege('business.tasks', 'SELECT') AS can_select";
        assert!(parse(query, true, std::iter::empty()).is_err());
        let plan = parse(query, true, [&t].into_iter())?;
        let text = plan.formatted(true);
        assert_eq!(parse(&text, true, [&t].into_iter())?.formatted(true), text);
        let Plan::Diagnostic(d) = plan else {
            return Err(BLOCK);
        };
        let compiled = d.compile(Engine::Pg)?;
        assert_eq!(compiled.args, [r#""business"."tasks""#]);
        assert!(!compiled.sql.contains("can_select"));
        assert!(
            compiled
                .sql
                .contains("pg_catalog.split_part(pg_catalog.version()")
        );
        assert!(
            compiled
                .sql
                .contains("pg_catalog.has_table_privilege($1::pg_catalog.text")
        );
        assert!(d.compile(Engine::My).is_err());
        Ok(())
    }
    #[test]
    fn diagnostic_only_approved_base_tables_and_closed_functions() {
        let t = tasks();
        for query in [
            "SELECT version(); SELECT 1",
            "SELECT current_database version()",
            "SELECT version() FROM business.tasks",
            "SELECT business.version()",
            "SELECT pg_catalog.pg_sleep(1)",
            "SELECT split_part(current_user, ' ', 2)",
            "SELECT exists(select 1 from other.tasks limit 1)",
            "SELECT exists(select 1 from business.tasks limit 2)",
            "SELECT exists(select 1 from business.tasks where 1=1)",
            "SELECT exists(select 1 from business.tasks for update)",
            "SELECT exists(select 1 from x.business.tasks)",
            "SELECT has_table_privilege('demo','business.tasks','select')",
            "SELECT has_table_privilege('business.tasks','select,delete')",
            "SELECT has_table_privilege('business.tasks; DELETE FROM t','select')",
            "SELECT has_table_privilege('other.tasks','select')",
            "SELECT has_schema_privilege('hidden','USAGE')",
            "SELECT has_database_privilege('other','CONNECT')",
            "SELECT current_user AS a; --",
            "SELECT pg_catalog.version()::text",
            "SELECT /*hint*/ VERSION()",
        ] {
            assert!(parse(query, true, [&t].into_iter()).is_err(), "{query}");
        }
        let view = Table { base: false, ..t };
        assert!(
            parse(
                "SELECT EXISTS(SELECT 1 FROM business.tasks)",
                true,
                [&view].into_iter()
            )
            .is_err()
        );
        let long = format!("SELECT {}", ["version()"; 17].join(","));
        assert!(parse(&long, true, std::iter::empty()).is_err());
    }
    #[test]
    fn aliases_are_not_interpolated_and_quotes_are_preserved() -> Result<()> {
        let t = Table {
            schema: "Team X".into(),
            name: "Task\"check".into(),
            ..tasks()
        };
        let plan = parse(
            r#"SELECT EXISTS(SELECT 1 FROM "Team X"."Task""check" LIMIT 1) AS "label; example", has_table_privilege('"Team X"."Task""check"', 'SELECT')"#,
            true,
            [&t].into_iter(),
        )?;
        let Plan::Diagnostic(d) = plan else {
            return Err(BLOCK);
        };
        let q = d.compile(Engine::Pg)?;
        assert_eq!(q.columns[0].0, "label; example");
        assert!(!q.sql.contains("example"));
        assert_eq!(q.args, [r#""Team X"."Task""check""#]);
        assert!(q.sql.contains(r#""Team X"."Task""check""#));
        Ok(())
    }
    #[test]
    fn dialect_and_diagnostic_scope() -> Result<()> {
        for (driver, valid, invalid) in [
            (
                "postgres",
                "SELECT current_schema(), current_user, session_user, has_database_privilege(current_database(),'CONNECT')",
                "SELECT DATABASE()",
            ),
            (
                "mysql",
                "SELECT VERSION(), DATABASE() AS db, SCHEMA(), USER(), CURRENT_USER",
                "SELECT current_database()",
            ),
            (
                "dm",
                "SELECT USER, ID_CODE, SF_GET_SCHEMA_NAME_BY_ID(CURRENT_SCHID()), SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA') FROM DUAL",
                "SELECT SYS_CONTEXT('USERENV','IP_ADDRESS') FROM DUAL",
            ),
        ] {
            let p = crate::Profile::new(driver);
            let run = |s: &str| parse_for(s, &p, std::iter::empty());
            let plan = run(valid)?;
            assert!(matches!(plan, Plan::Diagnostic(_)));
            assert!(run(&plan.formatted(driver != "mysql")).is_ok());
            assert!(run(invalid).is_err());
        }
        Ok(())
    }
}
