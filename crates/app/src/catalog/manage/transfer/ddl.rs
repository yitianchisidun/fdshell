//! Rebuild simple table definitions. Reject expressions we cannot preserve.
use super::{script::Tokens, *};
const COMPLEX: &str = "含暂不支持的字段、索引或约束。请核对 DDL 后用原生工具迁移。";
#[derive(Default)]
pub(super) struct Schema {
    columns: Vec<(String, String)>,
    keys: Vec<String>,
    options: String,
    indexes: Vec<String>,
}
impl Schema {
    pub(super) fn preflight_fields(&self) -> Vec<Field> {
        self.columns
            .iter()
            .map(|(name, ty)| Field {
                name: name.clone(),
                ty: {
                    let mut base = ty
                        .split([' ', '('])
                        .next()
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    if matches!(base.as_str(), "timestamp" | "datetime" | "time") {
                        if ty.contains(" WITH LOCAL TIME ZONE") {
                            base.push_str(" with local time zone");
                        } else if ty.contains(" WITH TIME ZONE") {
                            base.push_str(" with time zone");
                        }
                    }
                    base
                },
                nullable: true,
                generated: false,
            })
            .collect()
    }
}
fn digits(t: &mut Tokens<'_>) -> Result<String> {
    let v = t.next()?;
    if v.bytes().all(|c| c.is_ascii_digit()) {
        Ok(v.into())
    } else {
        Err(COMPLEX)
    }
}
fn quoted(t: &mut Tokens<'_>) -> Result<String> {
    let s = t.next()?;
    if !s.starts_with('\'') || !t.dm && s.contains('\\') || s.contains('\0') {
        return Err(COMPLEX);
    }
    Ok(s.into())
}
fn keys(t: &mut Tokens<'_>) -> Result<String> {
    let mut k = String::new();
    if t.eat("CONSTRAINT") {
        k = format!("CONSTRAINT {} ", ident(&t.name()?, t.quoted())?);
    }
    if t.dm {
        if t.eat("NOT") {
            t.require("CLUSTER")?;
            k += "NOT CLUSTER ";
        } else if t.eat("CLUSTER") {
            k += "CLUSTER ";
        }
    }
    if t.eat("PRIMARY") {
        t.require("KEY")?;
        k += "PRIMARY KEY";
    } else {
        if t.eat("UNIQUE") {
            k += "UNIQUE ";
        }
        if t.eat("KEY") || t.eat("INDEX") {
            k += &format!("KEY {}", ident(&t.name()?, t.quoted())?);
        } else if !k.ends_with("UNIQUE ") {
            return Err(COMPLEX);
        }
    }
    Ok(format!("{k} {}", index_fields(t)?))
}
fn index_fields(t: &mut Tokens<'_>) -> Result<String> {
    t.require("(")?;
    let mut list = vec![];
    loop {
        let mut id = ident(&t.name()?, t.quoted())?;
        if t.eat("(") {
            id += &format!("({})", digits(t)?);
            t.require(")")?;
        }
        if t.eat("DESC") {
            id += " DESC";
        } else {
            t.eat("ASC");
        }
        list.push(id);
        if t.eat(")") {
            break;
        }
        t.require(",")?;
    }
    if t.eat("USING") {
        t.require("BTREE")?;
    }
    Ok(format!("({})", list.join(", ")))
}
// Reconstruct a plain column index, never accept expressions or a different table.
pub(super) fn index(t: &mut Tokens<'_>, expected: Option<&Table>) -> Result<(Table, String)> {
    let unique = if t.eat("UNIQUE") { "UNIQUE " } else { "" };
    t.require("INDEX")?;
    let name = ident(&t.name()?, true)?;
    t.require("ON")?;
    let first = t.name()?;
    let (schema, table) = if t.eat(".") {
        (first, t.name()?)
    } else {
        ("public".into(), first)
    };
    if schema.starts_with("pg_")
        || schema == "information_schema"
        || expected.is_some_and(|v| v.schema != schema || v.name != table)
    {
        return Err(COMPLEX);
    }
    let table = Table {
        schema,
        name: table,
        base: true,
        comment: String::new(),
    };
    if t.eat("USING") {
        t.require("btree")?;
    }
    let fields = index_fields(t)?;
    if !t.rest.trim().is_empty() {
        t.require(";")?;
    }
    let sql = format!(
        "CREATE {unique}INDEX {name} ON {} {fields}",
        source(&table, true)?
    );
    Ok((table, sql))
}
fn column(t: &mut Tokens<'_>) -> Result<String> {
    let mut ty = t.next()?.to_ascii_uppercase();
    if t.dm && ty == "INTERVAL" {
        let (first, last) = if t.eat("YEAR") {
            ("YEAR", "MONTH")
        } else {
            t.require("DAY")?;
            ("DAY", "SECOND")
        };
        ty += &format!(" {first}");
        if t.eat("(") {
            ty += &format!("({})", digits(t)?);
            t.require(")")?;
        }
        t.require("TO")?;
        t.require(last)?;
        ty += &format!(" TO {last}");
    }
    let dm_type = t.dm
        && (matches!(
            ty.as_str(),
            "IMAGE" | "NUMBER" | "VARCHAR2" | "NVARCHAR2" | "NVARCHAR" | "NCHAR" | "CLOB" | "RAW"
        ) || ty.starts_with("INTERVAL "));
    let native = ty.to_ascii_lowercase();
    let builtin = if t.pg {
        pg_builtin(&native)
    } else {
        !t.dm && (mysql_geometry(&native) || native == "vector")
    };
    if !dm_type
        && !builtin
        && !matches!(
            ty.as_str(),
            "INT"
                | "INTEGER"
                | "BIGINT"
                | "SMALLINT"
                | "TINYINT"
                | "MEDIUMINT"
                | "FLOAT"
                | "DOUBLE"
                | "REAL"
                | "DECIMAL"
                | "NUMERIC"
                | "BOOL"
                | "BOOLEAN"
                | "VARCHAR"
                | "CHAR"
                | "CHARACTER"
                | "TEXT"
                | "TINYTEXT"
                | "MEDIUMTEXT"
                | "LONGTEXT"
                | "JSON"
                | "JSONB"
                | "UUID"
                | "DATETIME"
                | "TIMESTAMP"
                | "DATE"
                | "YEAR"
                | "TIME"
                | "BYTEA"
                | "BIT"
                | "BLOB"
                | "MEDIUMBLOB"
                | "LONGBLOB"
                | "TINYBLOB"
                | "BINARY"
                | "VARBINARY"
                | "SERIAL"
                | "BIGSERIAL"
                | "SMALLSERIAL"
                | "ENUM"
                | "SET"
                | "INET"
                | "XML"
        )
    {
        return Err(COMPLEX);
    }
    if t.eat("VARYING") {
        ty += " VARYING";
    }
    if t.eat("PRECISION") {
        ty += " PRECISION";
    }
    if t.eat("(") {
        let mut args = vec![];
        loop {
            args.push(if matches!(ty.as_str(), "ENUM" | "SET") {
                quoted(t)?
            } else if args.len() == 1
                && matches!(ty.as_str(), "NUMERIC" | "DECIMAL" | "NUMBER")
                && (t.pg || t.dm)
                && t.eat("-")
            {
                format!("-{}", digits(t)?)
            } else if t.dm
                && args.is_empty()
                && matches!(ty.as_str(), "CHAR" | "VARCHAR" | "VARCHAR2")
            {
                let n = digits(t)?;
                if t.eat("CHAR") {
                    format!("{n} CHAR")
                } else if t.eat("BYTE") {
                    format!("{n} BYTE")
                } else {
                    n
                }
            } else {
                digits(t)?
            });
            if t.eat(")") {
                break;
            }
            t.require(",")?;
        }
        ty += &format!("({})", args.join(","));
    }
    if t.eat("WITH") {
        let local = t.dm && t.eat("LOCAL");
        t.require("TIME")?;
        t.require("ZONE")?;
        ty += if local {
            " WITH LOCAL TIME ZONE"
        } else {
            " WITH TIME ZONE"
        };
    } else if t.eat("WITHOUT") {
        t.require("TIME")?;
        t.require("ZONE")?;
        ty += " WITHOUT TIME ZONE";
    }
    if t.pg {
        while t.eat("[") {
            t.require("]")?;
            ty += "[]";
        }
    }
    if !t.quoted() && mysql_geometry(&native) && t.eat("SRID") {
        ty += &format!(" SRID {}", digits(t)?);
    }
    while !t.rest.trim_start().starts_with([',', ')']) {
        let w = t.next()?.to_ascii_uppercase();
        match w.as_str() {
            "UNSIGNED" | "NOT" | "NULL" | "AUTO_INCREMENT" | "PRIMARY" | "KEY" | "UNIQUE"
            | "ZEROFILL" => ty += &format!(" {w}"),
            "CHARACTER" | "COLLATE" => {
                let attr = if w == "CHARACTER" {
                    t.require("SET")?;
                    "CHARACTER SET"
                } else {
                    "COLLATE"
                };
                let v = t.next()?;
                if !script::word(v) {
                    return Err(COMPLEX);
                }
                // SHOW CREATE may omit the table's own character set before COLLATE.
                if !t.pg
                    && attr == "COLLATE"
                    && let Some((charset, _)) = v.split_once('_')
                    && !charset.is_empty()
                    && !ty.ends_with(&format!(" CHARACTER SET {charset}"))
                {
                    ty += &format!(" CHARACTER SET {charset}");
                }
                ty += &format!(" {attr} {v}");
            }
            "COMMENT" => ty += &format!(" COMMENT {}", quoted(t)?),
            "IDENTITY" if t.dm => {
                ty += " IDENTITY";
                if t.eat("(") {
                    let start = digits(t)?;
                    t.require(",")?;
                    let step = digits(t)?;
                    t.require(")")?;
                    ty += &format!("({start}, {step})");
                }
            }
            "GENERATED" => {
                let mode = if t.eat("ALWAYS") {
                    "ALWAYS"
                } else {
                    t.require("BY")?;
                    t.require("DEFAULT")?;
                    "BY DEFAULT"
                };
                t.require("AS")?;
                t.require("IDENTITY")?;
                ty += &format!(" GENERATED {mode} AS IDENTITY");
            }
            "DEFAULT" | "ON" => {
                if w == "ON" {
                    t.require("UPDATE")?;
                    ty += " ON UPDATE ";
                } else {
                    ty += " DEFAULT ";
                }
                let wrapped = t.dm && t.eat("(");
                if t.pg && t.eat("now") {
                    t.require("(")?;
                    t.require(")")?;
                    ty += "CURRENT_TIMESTAMP";
                } else if t.dm && t.eat("SYSDATE") {
                    ty += "SYSDATE";
                } else if t.dm
                    && let Some(kind) = ["DATE", "TIME", "TIMESTAMP", "DATETIME"]
                        .into_iter()
                        .find(|w| t.eat(w))
                {
                    ty += kind;
                    ty += " ";
                    ty += &quoted(t)?;
                } else if t.eat("CURRENT_TIMESTAMP") {
                    ty += "CURRENT_TIMESTAMP";
                    if t.eat("(") {
                        ty += &format!("({})", digits(t)?);
                        t.require(")")?;
                    }
                } else if t.eat("NULL") {
                    ty += "NULL";
                } else if t.eat("TRUE") {
                    ty += "TRUE";
                } else if t.eat("FALSE") {
                    ty += "FALSE";
                } else if t.rest.trim_start().starts_with('\'') {
                    ty += &quoted(t)?;
                    if t.pg && t.eat(":") {
                        t.require(":")?;
                        let cast = t.next()?.to_ascii_uppercase();
                        if !matches!(
                            cast.as_str(),
                            "TEXT" | "CHARACTER" | "JSONB" | "JSON" | "UUID" | "VARCHAR"
                        ) {
                            return Err(COMPLEX);
                        }
                        t.eat("VARYING");
                    }
                } else {
                    if t.eat("-") {
                        ty += "-";
                    }
                    ty += &digits(t)?;
                    if t.eat(".") {
                        ty += ".";
                        ty += &digits(t)?;
                    }
                }
                if wrapped {
                    t.require(")")?;
                }
            }
            _ => return Err(COMPLEX),
        }
    }
    Ok(ty)
}
pub(super) fn parse(t: &mut Tokens<'_>) -> Result<Schema> {
    let mut schema = Schema::default();
    t.require("(")?;
    loop {
        let head = t
            .rest
            .trim_start()
            .split(|c: char| !c.is_alphabetic())
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if t.dm && matches!(head.as_str(), "NOT" | "CLUSTER")
            || matches!(
                head.as_str(),
                "CONSTRAINT" | "UNIQUE" | "KEY" | "PRIMARY" | "INDEX"
            )
        {
            schema.keys.push(keys(t)?);
        } else {
            let name = t.name()?;
            schema.columns.push((name, column(t)?));
        }
        if t.eat(")") {
            break;
        }
        t.require(",")?;
    }
    if t.dm {
        // DM8 GET_DDL includes local physical storage. Rebuild logical schema
        // in the selected destination's default tablespace only.
        if t.eat("STORAGE") {
            t.require("(")?;
            t.require("ON")?;
            t.name()?;
            if t.eat(",") {
                t.require("CLUSTERBTR")?;
            }
            t.require(")")?;
        }
        if !t.rest.trim().is_empty() {
            t.require(";")?;
        }
        return Ok(schema);
    }
    while !t.rest.trim().is_empty() && !t.eat(";") {
        t.eat("DEFAULT");
        let w = t.next()?.to_ascii_uppercase();
        t.eat("=");
        match w.as_str() {
            "ENGINE" => {
                t.require("InnoDB")?;
                schema.options += " ENGINE=InnoDB";
            }
            "CHARSET" | "COLLATE" | "ROW_FORMAT" => {
                let v = t.next()?;
                if !script::word(v) {
                    return Err(COMPLEX);
                }
                schema.options += &format!(" {w}={v}");
            }
            "AUTO_INCREMENT" => schema.options += &format!(" AUTO_INCREMENT={}", digits(t)?),
            "COMMENT" => schema.options += &format!(" COMMENT={}", quoted(t)?),
            _ => return Err(COMPLEX),
        }
    }
    Ok(schema)
}
pub(super) async fn create(link: &mut Link, t: &Table, s: &Schema, pg: bool) -> Result<()> {
    let dm = matches!(link, Link::Dm(_));
    for sql in creation(t, s, pg, dm)? {
        exec(link, sql).await?;
    }
    Ok(())
}
pub(super) fn creation(t: &Table, s: &Schema, pg: bool, dm: bool) -> Result<Vec<String>> {
    let mut statements = Vec::new();
    let mut parts = s
        .columns
        .iter()
        .map(|(name, ty)| Ok(format!("{} {ty}", ident(name, pg || dm)?)))
        .collect::<Result<Vec<_>>>()?;
    parts.extend(s.keys.iter().cloned());
    if pg && t.schema != "public" {
        statements.push(format!(
            "CREATE SCHEMA IF NOT EXISTS {}",
            ident(&t.schema, true)?
        ));
    }
    statements.push(format!(
        "CREATE TABLE {} ({}){}",
        source(t, pg || dm)?,
        parts.join(", "),
        s.options
    ));
    statements.extend(s.indexes.iter().cloned());
    Ok(statements)
}
async fn read(link: &mut Link, t: &Table, pg: bool) -> Result<Schema> {
    standalone(link, t).await?;
    let ddl = super::definition_for_import(link, t).await?;
    decode(&ddl, t, pg)
}
pub(super) fn decode_dm(ddl: &str, t: &Table) -> Result<Schema> {
    let mut tok = Tokens::new(ddl, "dm");
    tok.require("CREATE")?;
    tok.require("TABLE")?;
    let first = tok.name()?;
    if tok.eat(".") {
        if first != t.schema || tok.name()? != t.name {
            return Err(COMPLEX);
        }
    } else if first != t.name {
        return Err(COMPLEX);
    }
    let schema = parse(&mut tok)?;
    if !tok.rest.trim().is_empty() {
        return Err(COMPLEX);
    }
    Ok(schema)
}
pub(super) fn decode(ddl: &str, t: &Table, pg: bool) -> Result<Schema> {
    let mut tok = Tokens::new(ddl, if pg { "postgres" } else { "mysql" });
    tok.require("CREATE")?;
    tok.require("TABLE")?;
    tok.name()?;
    if tok.eat(".") {
        tok.name()?;
    }
    let mut s = parse(&mut tok)?;
    while pg && tok.eat("CREATE") {
        s.indexes.push(index(&mut tok, Some(t))?.1);
    }
    if !tok.rest.trim().is_empty() {
        return Err(COMPLEX);
    }
    Ok(s)
}
pub(super) async fn prepare(
    src: &mut Link,
    dst: &mut Link,
    t: &Table,
    d: &Table,
    exists: bool,
    pg: bool,
) -> Result<Vec<String>> {
    let schema = read(src, t, pg).await?;
    if !exists {
        return creation(d, &schema, pg, false);
    }
    let current = read(dst, d, pg).await?;
    let mut changes = vec![];
    for (name, ty) in &schema.columns {
        if let Some((_, old)) = current.columns.iter().find(|(n, _)| n == name) {
            if old != ty {
                return Err("同名字段定义不同，已停止以避免覆盖。请先核对表结构。");
            }
        } else {
            changes.push(format!("ADD COLUMN {} {ty}", ident(name, pg)?));
        }
    }
    for key in schema.keys {
        if !current.keys.contains(&key) {
            changes.push(format!("ADD {key}"));
        }
    }
    let mut statements = vec![];
    if !changes.is_empty() {
        statements.push(format!(
            "ALTER TABLE {}{} {}",
            if pg { "ONLY " } else { "" },
            source(d, pg)?,
            changes.join(", ")
        ));
    }
    statements.extend(
        schema
            .indexes
            .into_iter()
            .filter(|sql| !current.indexes.contains(sql)),
    );
    Ok(statements)
}

#[test]
fn typed_ddl_preserves_array_dimensions_and_signed_scale() -> Result<()> {
    let mut t = Tokens::new(
        "(a integer[][], b numeric(5,-2), c timestamp(6) with time zone[], d int4range, e bit varying(25))",
        "postgres",
    );
    let s = parse(&mut t)?;
    assert_eq!(
        s.columns.iter().map(|v| v.1.as_str()).collect::<Vec<_>>(),
        [
            "INTEGER[][]",
            "NUMERIC(5,-2)",
            "TIMESTAMP(6) WITH TIME ZONE[]",
            "INT4RANGE",
            "BIT VARYING(25)"
        ]
    );
    for bad in ["(v integer[)", "(v numeric(4,-abs(2)))", "(v not_a_type[])"] {
        assert!(parse(&mut Tokens::new(bad, "postgres")).is_err());
    }
    let mut t = Tokens::new("(a point SRID 4326, b vector(3), c bit(64))", "mysql");
    assert_eq!(parse(&mut t)?.columns[0].1, "POINT SRID 4326");
    Ok(())
}
#[test]
fn dm_ddl_rebuilds_columns_and_does_not_inherit_tablespaces() -> Result<()> {
    let t = Table {
        schema: "DEMO".into(),
        name: "sales".into(),
        base: true,
        comment: String::new(),
    };
    let ddl = r#"CREATE TABLE "DEMO"."sales"
        ("id" BIGINT IDENTITY(1, 1) NOT NULL,
         "price" NUMBER(20,5) DEFAULT (-1.7),
         "today" DATE DEFAULT SYSDATE, "expires" DATE DEFAULT DATE'2026-12-20',
         "dt" DATETIME(3) WITH TIME ZONE, "duration" INTERVAL DAY(2) TO SECOND(6),
         "payload" BLOB, "title" VARCHAR2(72) DEFAULT 'O''Brien',
         NOT CLUSTER PRIMARY KEY("id"), UNIQUE("title")) STORAGE(ON "MAIN", CLUSTERBTR) ;"#;
    let parsed = decode_dm(ddl, &t)?;
    let sql = creation(&t, &parsed, false, true)?;
    assert_eq!(sql.len(), 1);
    assert!(!sql[0].contains("MAIN") && sql[0].contains("NOT CLUSTER PRIMARY KEY"));
    assert!(sql[0].contains("IDENTITY(1, 1)") && sql[0].contains("DEFAULT -1.7"));
    for bad in [
        ddl.replace("sales", "other"),
        ddl.replace("CLUSTERBTR", "UNKNOWN"),
        ddl.replace("-1.7", "ABS(3)"),
        format!("{ddl} DROP TABLE demo;"),
    ] {
        assert!(decode_dm(&bad, &t).is_err());
    }
    Ok(())
}
