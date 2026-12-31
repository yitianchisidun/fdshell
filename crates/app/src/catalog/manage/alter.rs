//! Single, typed changes to existing base tables. Never accept SQL in a plan.
use super::*;
use sqlx::Connection;

mod mysql;
mod objects;
pub(crate) use objects::checks;

pub(crate) const MISSING: &str = "字段不存在或不可见。";
pub(crate) const CHANGED: &str = "目标表、约束或索引与操作不符。";
pub(crate) const MISMATCH: &str = "字面量与列类型不匹配。";
pub(crate) const UNSUPPORTED: &str = "无法安全保留原有属性或约束。";
pub(crate) const CHECK_VERSION: &str = "检查约束要求 MySQL 8.0.16 或更新版本。";
pub(crate) const OPERATORS: &[&str] = &["=", "<>", "<", "<=", ">", ">=", "IN", "BETWEEN"];

#[derive(Clone, Copy)]
pub(crate) enum Literal<'a> {
    Text(&'a str),
    Integer(i128),
    Bool(bool),
    CurrentTimestamp,
}

#[derive(Clone, Copy)]
pub(crate) enum Removal<'a> {
    Check(&'a str),
    Index(&'a str),
}

pub(crate) enum Change<'a> {
    Nullability {
        field: &'a str,
        nullable: bool,
    },
    Default {
        field: &'a str,
        value: Option<Literal<'a>>,
    },
    Check {
        field: &'a str,
        name: &'a str,
        operator: &'a str,
        values: Vec<Literal<'a>>,
    },
    Index {
        name: &'a str,
        columns: Vec<String>,
        unique: bool,
    },
    Remove(Removal<'a>),
}

fn integer_bits(ty: &str) -> Option<u32> {
    Some(match ty {
        "tinyint" => 8,
        "smallint" | "int2" => 16,
        "mediumint" => 24,
        "int" | "integer" | "int4" => 32,
        "bigint" | "int8" => 64,
        _ => return None,
    })
}

impl Literal<'_> {
    fn sql(self, driver: &str, ty: &str, unsigned: bool) -> Result<String> {
        if let Some(bits) = integer_bits(ty) {
            let n = match self {
                Self::Integer(n) => n,
                Self::Bool(b) if driver == "mysql" && ty == "tinyint" => i128::from(b),
                _ => return Err(MISMATCH),
            };
            let min = if unsigned { 0 } else { -(1_i128 << (bits - 1)) };
            if !(min..min + (1_i128 << bits)).contains(&n) {
                return Err(MISMATCH);
            }
            return Ok(n.to_string());
        }
        match self {
            Self::CurrentTimestamp
                if matches!(
                    ty,
                    "timestamp" | "timestamptz" | "datetime" | "timestamp with time zone"
                ) =>
            {
                Ok("CURRENT_TIMESTAMP".into())
            }
            Self::Bool(b) if ty == "bool" => Ok(if b { "TRUE" } else { "FALSE" }.into()),
            Self::Bool(b) if ty == "bit" => Ok(u8::from(b).to_string()),
            Self::Integer(n)
                if matches!(
                    ty,
                    "decimal"
                        | "numeric"
                        | "number"
                        | "dec"
                        | "float"
                        | "double"
                        | "real"
                        | "float4"
                        | "float8"
                ) =>
            {
                Ok(n.to_string())
            }
            Self::Text(text) if !matches!(ty, "bool" | "bit" | "unsupported") => {
                if text.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                }) {
                    return Err(INVALID);
                }
                schema::literal(text, driver == "postgres").map_err(|_| UNSUPPORTED)
            }
            _ => Err(MISMATCH),
        }
    }
}

fn predicate(field: &str, op: &str, values: &[String]) -> Result<String> {
    if !OPERATORS.contains(&op) {
        return Err(INVALID);
    }
    match (op, values) {
        ("BETWEEN", [from, to]) => Ok(format!("{field} BETWEEN {from} AND {to}")),
        ("IN", list) if (1..=32).contains(&list.len()) => {
            Ok(format!("{field} IN ({})", list.join(", ")))
        }
        ("BETWEEN" | "IN", _) => Err(INVALID),
        (_, [value]) => Ok(format!("{field} {op} {value}")),
        _ => Err(INVALID),
    }
}

fn clear_default(driver: &str, nullable: bool) -> Result<&'static str> {
    match (driver, nullable) {
        // MySQL bug #97212. DROP DEFAULT can make an omitted nullable
        // column fail strict INSERT with 1364, even though metadata says NULL.
        ("mysql", true) => Ok("SET DEFAULT NULL"),
        // DM8 DROP DEFAULT can also drop an implicit NOT NULL.
        ("dm", false) => Err(UNSUPPORTED),
        _ => Ok("DROP DEFAULT"),
    }
}

pub(crate) struct Statement<'a> {
    sql: String,
    target: &'a Table,
    removal: Option<Removal<'a>>,
}

impl Statement<'_> {
    pub(crate) fn sql(&self) -> &str {
        &self.sql
    }

    /// Consume the same statement shown in the preview. PostgreSQL DROP INDEX
    /// only names the index, so lock and re-check its owning table first.
    pub(crate) async fn run(self, link: &mut Link) -> Result<()> {
        match link {
            Link::Pg(c) => {
                let mut tx = c.begin().await.map_err(failure)?;
                sqlx::query("SET LOCAL search_path TO pg_catalog")
                    .execute(&mut *tx)
                    .await
                    .map_err(failure)?;
                if let Some(remove) = self.removal {
                    let lock = format!(
                        "LOCK TABLE ONLY {} IN ACCESS EXCLUSIVE MODE NOWAIT",
                        source(self.target, true)?
                    );
                    sqlx::query(AssertSqlSafe(lock))
                        .execute(&mut *tx)
                        .await
                        .map_err(failure)?;
                    objects::pg_removal(&mut tx, self.target, remove).await?;
                }
                sqlx::query(AssertSqlSafe(self.sql))
                    .execute(&mut *tx)
                    .await
                    .map_err(failure)?;
                tx.commit().await.map_err(|_| UNKNOWN)?;
            }
            Link::My(c) => {
                sqlx::query(AssertSqlSafe(self.sql))
                    .execute(c)
                    .await
                    .map_err(failure)?;
            }
            Link::Dm(c) => {
                c.exec(&self.sql, &[]).await?;
            }
        }
        Ok(())
    }
}

/// Check the live target, privileges and object type on every call, including previews.
pub(crate) async fn prepare<'a>(
    link: &mut Link,
    p: &Profile,
    t: &'a Table,
    change: Change<'a>,
) -> Result<Statement<'a>> {
    let mut plan = Plan::new(Action::Alter, Some(t.clone()));
    plan.check(p)?;
    let driver = p.driver.as_str();
    if !matches!(
        (&*link, driver),
        (Link::Pg(_), "postgres") | (Link::My(_), "mysql") | (Link::Dm(_), "dm")
    ) {
        return Err(INVALID);
    }
    standalone(link, t).await.map_err(|_| CHANGED)?;
    let pg = driver == "postgres";
    let table = source(t, driver != "mysql")?;
    let alter = format!("ALTER TABLE {}{table}", if pg { "ONLY " } else { "" });
    let quote = |name: &str| {
        if name.trim() != name
            || match driver {
                "postgres" => name.len() > 63,
                "mysql" => name.chars().count() > 64,
                _ => name.len() > 128,
            }
        {
            return Err(INVALID);
        }
        ident(name, driver != "mysql").map_err(|_| INVALID)
    };
    let mut removal = None;
    if !matches!(change, Change::Remove(_)) {
        plan.fields = fields(link, t).await?;
    }
    let index = |name: &str| {
        plan.fields
            .iter()
            .position(|f| f.name == name)
            .ok_or(MISSING)
    };
    let sql = match change {
        Change::Index {
            name,
            columns,
            unique,
        } => {
            quote(name)?;
            if !(1..=16).contains(&columns.len()) {
                return Err(INVALID);
            }
            for (i, col) in columns.iter().enumerate() {
                quote(col)?;
                index(col)?;
                if col.contains(',') || columns[..i].contains(col) {
                    return Err(INVALID);
                }
            }
            plan.name = name.into();
            plan.change = 7;
            plan.extra.unique = unique;
            plan.extra.columns = columns.join(",");
            plan.statement(p)?
        }
        Change::Remove(remove) => {
            objects::validate(link, t, remove).await?;
            removal = Some(remove);
            match remove {
                Removal::Check(name) => format!(
                    "{alter} DROP {} {}",
                    if driver == "mysql" {
                        "CHECK"
                    } else {
                        "CONSTRAINT"
                    },
                    quote(name)?
                ),
                Removal::Index(name) => {
                    quote(name)?;
                    plan.name = name.into();
                    plan.change = 9;
                    plan.statement(p)?
                }
            }
        }
        Change::Nullability { field, nullable } => {
            plan.selected = index(field)?;
            let column = &plan.fields[plan.selected];
            let name = quote(field)?;
            if column.nullable == nullable || column.generated {
                return Err(CHANGED);
            }
            if let Link::My(c) = link {
                let definition = mysql::definition(c, t, column, nullable).await?;
                format!("{alter} MODIFY COLUMN {name} {definition}")
            } else {
                // Designer operation 13 toggles nullability. The state check
                // above makes an explicit SET/DROP impossible to reverse.
                plan.change = 13;
                plan.statement(p)?
            }
        }
        Change::Default { field, .. } | Change::Check { field, .. } => {
            let column = &plan.fields[index(field)?];
            let name = quote(field)?;
            if column.generated {
                return Err(UNSUPPORTED);
            }
            let unsigned = if let Link::My(c) = link
                && integer_bits(&column.ty).is_some()
            {
                mysql::unsigned(c, t, field).await?
            } else {
                false
            };
            let render = |value: Literal<'_>| value.sql(driver, &column.ty, unsigned);
            match change {
                Change::Default {
                    value: Some(value), ..
                } => format!("{alter} ALTER COLUMN {name} SET DEFAULT {}", render(value)?),
                Change::Default { value: None, .. } => {
                    let clause = clear_default(driver, column.nullable)?;
                    format!("{alter} ALTER COLUMN {name} {clause}")
                }
                Change::Check {
                    name: constraint,
                    operator,
                    values,
                    ..
                } => {
                    if let Link::My(c) = link
                        && !mysql::checks_supported(c).await?
                    {
                        return Err(CHECK_VERSION);
                    }
                    let values = values.into_iter().map(render).collect::<Result<Vec<_>>>()?;
                    format!(
                        "{alter} ADD CONSTRAINT {} CHECK ({})",
                        quote(constraint)?,
                        predicate(&name, operator, &values)?
                    )
                }
                _ => return Err(INVALID),
            }
        }
    };
    Ok(Statement {
        sql,
        target: t,
        removal,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clearing_a_default_preserves_nullable_column_semantics() {
        assert_eq!(clear_default("mysql", true), Ok("SET DEFAULT NULL"));
        assert_eq!(clear_default("mysql", false), Ok("DROP DEFAULT"));
        assert_eq!(clear_default("postgres", true), Ok("DROP DEFAULT"));
        assert_eq!(clear_default("postgres", false), Ok("DROP DEFAULT"));
        assert_eq!(clear_default("dm", true), Ok("DROP DEFAULT"));
        assert_eq!(clear_default("dm", false), Err(UNSUPPORTED));
    }

    #[test]
    fn checks_only_render_known_operators_and_quoted_literals() -> Result<()> {
        let raw = "a'); DROP TABLE x; --";
        for driver in ["postgres", "mysql", "dm"] {
            let values = [
                Literal::Text(raw).sql(driver, "varchar", false)?,
                Literal::Text("中文").sql(driver, "varchar", false)?,
            ];
            let prefix = if driver == "postgres" { "E" } else { "" };
            assert_eq!(
                predicate("status", "IN", &values)?,
                format!("status IN ({prefix}'a''); DROP TABLE x; --', {prefix}'中文')")
            );
            assert_eq!(
                predicate("status", ">= 0 OR TRUE --", &values[..1]),
                Err(INVALID)
            );
            assert_eq!(predicate("status", "BETWEEN", &values[..1]), Err(INVALID));
            assert_eq!(predicate("status", "IN", &[]), Err(INVALID));
            assert_eq!(
                Literal::CurrentTimestamp.sql(driver, "timestamp", false)?,
                "CURRENT_TIMESTAMP"
            );
            assert_eq!(
                Literal::CurrentTimestamp.sql(driver, "varchar", false),
                Err(MISMATCH)
            );
        }
        assert_eq!(
            Literal::Text("a\\'b").sql("mysql", "varchar", false),
            Err(UNSUPPORTED)
        );
        assert_eq!(
            predicate("points", "BETWEEN", &["0".into(), "100".into()])?,
            "points BETWEEN 0 AND 100"
        );
        Ok(())
    }
    #[test]
    fn integer_defaults_are_exact_and_range_checked_before_preview() -> Result<()> {
        for (driver, ty, unsigned, min, max) in [
            (
                "postgres",
                "int4",
                false,
                i128::from(i32::MIN),
                i128::from(i32::MAX),
            ),
            (
                "postgres",
                "int8",
                false,
                i128::from(i64::MIN),
                i128::from(i64::MAX),
            ),
            (
                "dm",
                "integer",
                false,
                i128::from(i32::MIN),
                i128::from(i32::MAX),
            ),
            ("mysql", "bigint", true, 0, i128::from(u64::MAX)),
            ("mysql", "mediumint", false, -8_388_608, 8_388_607),
        ] {
            for n in [min, max] {
                assert_eq!(
                    Literal::Integer(n).sql(driver, ty, unsigned)?,
                    n.to_string()
                );
            }
            for n in [min - 1, max + 1] {
                assert_eq!(Literal::Integer(n).sql(driver, ty, unsigned), Err(MISMATCH));
            }
            assert_eq!(
                Literal::Text("1 OR 1").sql(driver, ty, unsigned),
                Err(MISMATCH)
            );
        }
        Ok(())
    }
}
