//! Exact grammar for the editor. No SQL fragments cross the worker boundary.
pub(crate) mod report;
use super::{BLOCK, Table, quote};
type Result<T> = std::result::Result<T, &'static str>;
#[derive(Clone)]
pub(crate) enum Plan {
    Numbers(Vec<i64>),
    Report(Box<report::Report>),
    Table(Select),
}
#[derive(Clone)]
pub(crate) struct Filter {
    pub field: String,
    pub op: &'static str,
    pub value: Option<String>,
}
#[derive(Clone)]
pub(crate) struct Select {
    pub explain: bool,
    pub count: bool,
    pub filter: Option<Filter>,
    pub table: Table,
    pub columns: Vec<String>,
    pub order: Option<(String, bool)>,
    pub limit: usize,
}
impl Plan {
    pub fn formatted(&self, pg: bool) -> String {
        match self {
            Self::Report(r) => r.formatted(pg),
            Self::Numbers(v) => v
                .iter()
                .map(|n| format!("SELECT {n};"))
                .collect::<Vec<_>>()
                .join("\n"),
            Self::Table(v) => {
                let fields = if v.count {
                    "COUNT(*)".to_owned()
                } else if v.columns.is_empty() {
                    "*".into()
                } else {
                    v.columns
                        .iter()
                        .map(|s| quote(s, pg))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let condition = v.filter.as_ref().map_or_else(String::new, |f| {
                    let value = f.value.as_ref().map_or_else(String::new, |v| {
                        format!(" '{}'", v.replace(char::from(39), "''"))
                    });
                    format!("\nWHERE {} {}{value}", quote(&f.field, pg), f.op)
                });
                let sort = v.order.as_ref().map_or_else(String::new, |(key, desc)| {
                    format!(
                        "\nORDER BY {} {}",
                        quote(key, pg),
                        if *desc { "DESC" } else { "ASC" }
                    )
                });
                format!(
                    "{}SELECT {fields}\nFROM {}.{}{condition}{sort}\nLIMIT {};",
                    if v.explain { "EXPLAIN " } else { "" },
                    quote(&v.table.schema, pg),
                    quote(&v.table.name, pg),
                    v.limit
                )
            }
        }
    }
}
#[derive(Clone, Copy)]
enum Dialect<'a> {
    Mysql,
    Postgres,
    Dameng(&'a str),
}
impl Dialect<'_> {
    fn schema(self) -> Option<String> {
        match self {
            Self::Mysql => None,
            Self::Postgres => Some("public".into()),
            Self::Dameng(schema) => Some(schema.into()),
        }
    }
}
#[derive(Clone, Copy)]
struct Input<'a> {
    rest: &'a str,
    dialect: Dialect<'a>,
}
impl Input<'_> {
    fn symbol(&mut self, c: char) -> bool {
        if let Some(tail) = self.rest.strip_prefix(c) {
            self.rest = tail.trim_start();
            true
        } else {
            false
        }
    }
    fn keyword(&mut self, key: &str) -> bool {
        let Some((head, tail)) = self.rest.split_at_checked(key.len()) else {
            return false;
        };
        if !head.eq_ignore_ascii_case(key)
            || !(tail.is_empty()
                || tail.starts_with(char::is_whitespace)
                || tail.starts_with(['(', ')', ';', ',', '*']))
        {
            return false;
        }
        self.rest = tail.trim_start();
        true
    }
    fn explain(&mut self) -> bool {
        let explain = self.keyword("EXPLAIN");
        if explain && matches!(self.dialect, Dialect::Dameng(_)) {
            self.keyword("FOR");
        }
        explain
    }
    fn limit(&mut self) -> Result<usize> {
        if self.keyword("LIMIT") {
            return usize::try_from(self.number(false)?).map_err(|_| BLOCK);
        }
        if !matches!(self.dialect, Dialect::Mysql) && self.keyword("FETCH") {
            if !(self.keyword("FIRST") || self.keyword("NEXT")) {
                return Err(BLOCK);
            }
            let size = usize::try_from(self.number(false)?).map_err(|_| BLOCK)?;
            if !(self.keyword("ROW") || self.keyword("ROWS")) || !self.keyword("ONLY") {
                return Err(BLOCK);
            }
            return Ok(size);
        }
        Ok(500)
    }
    fn number(&mut self, signed: bool) -> Result<i64> {
        let start = usize::from(signed && self.rest.starts_with(['-', '+']));
        let len = self.rest[start..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if len == 0 || len > if signed { 19 } else { 4 } {
            return Err(BLOCK);
        }
        let (val, tail) = self.rest.split_at(start + len);
        self.rest = tail.trim_start();
        val.parse().map_err(|_| BLOCK)
    }
    fn condition(&mut self) -> Result<Filter> {
        let field = self.name()?;
        self.comparison(field)
    }
    fn comparison(&mut self, field: String) -> Result<Filter> {
        if self.keyword("IS") {
            let neg = self.keyword("NOT");
            if !self.keyword("NULL") {
                return Err(BLOCK);
            }
            return Ok(Filter {
                field,
                op: if neg { "IS NOT NULL" } else { "IS NULL" },
                value: None,
            });
        }
        let op = if self.keyword("LIKE") {
            "LIKE"
        } else {
            let op = ["<>", "!=", ">=", "<=", "=", ">", "<"]
                .into_iter()
                .find(|o| self.rest.starts_with(o))
                .ok_or(BLOCK)?;
            self.rest = self.rest[op.len()..].trim_start();
            op
        };
        let value = if let Some(mut rest) = self.rest.strip_prefix('\'') {
            let mut value = String::new();
            loop {
                let (head, tail) = rest.split_once('\'').ok_or(BLOCK)?;
                if head.contains('\0')
                    || (head.contains('\\') && !matches!(self.dialect, Dialect::Dameng(_)))
                {
                    return Err(BLOCK);
                }
                value.push_str(head);
                if let Some(s) = tail.strip_prefix('\'') {
                    value.push('\'');
                    rest = s;
                } else {
                    self.rest = tail.trim_start();
                    break;
                }
            }
            value
        } else {
            let n = self
                .rest
                .bytes()
                .take_while(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.'))
                .count();
            let (val, tail) = self.rest.split_at(n);
            if val.len() > 64 || val.parse::<f64>().is_err() {
                return Err(BLOCK);
            }
            self.rest = tail.trim_start();
            val.to_owned()
        };
        Ok(Filter {
            field,
            op,
            value: Some(value),
        })
    }
    fn name(&mut self) -> Result<String> {
        let q = if matches!(self.dialect, Dialect::Mysql) {
            '\x60'
        } else {
            '"'
        };
        if let Some(mut rest) = self.rest.strip_prefix(q) {
            let mut name = String::new();
            loop {
                let (head, tail) = rest.split_once(q).ok_or(BLOCK)?;
                name.push_str(head);
                if name.len() > 256 || head.chars().any(char::is_control) {
                    return Err(BLOCK);
                }
                if let Some(r) = tail.strip_prefix(q) {
                    name.push(q);
                    rest = r;
                } else {
                    if name.is_empty() {
                        return Err(BLOCK);
                    }
                    self.rest = tail.trim_start();
                    return Ok(name);
                }
            }
        }
        let dm = matches!(self.dialect, Dialect::Dameng(_));
        let len = self
            .rest
            .chars()
            .take_while(|c| {
                c.is_ascii_alphanumeric()
                    || *c == '_'
                    || (dm && (c.is_alphanumeric() || matches!(c, '$' | '#')))
            })
            .map(char::len_utf8)
            .sum::<usize>();
        if !(1..=256).contains(&len) || self.rest.as_bytes()[0].is_ascii_digit() {
            return Err(BLOCK);
        }
        let (name, tail) = self.rest.split_at(len);
        self.rest = tail.trim_start();
        Ok(match self.dialect {
            Dialect::Postgres => name.to_ascii_lowercase(),
            Dialect::Dameng(_) => name.to_ascii_uppercase(),
            Dialect::Mysql => name.to_owned(),
        })
    }
}

pub(crate) fn parse_for<'a>(
    text: &str,
    p: &crate::Profile,
    tables: impl Iterator<Item = &'a Table>,
) -> Result<Plan> {
    if p.driver != "dm" {
        return parse(text, p.driver == "postgres", tables);
    }
    parse_input(
        Input {
            rest: text.trim(),
            dialect: Dialect::Dameng(&p.database),
        },
        tables,
    )
}
pub(crate) fn parse<'a>(
    text: &str,
    pg: bool,
    tables: impl Iterator<Item = &'a Table>,
) -> Result<Plan> {
    parse_input(
        Input {
            rest: text.trim(),
            dialect: if pg {
                Dialect::Postgres
            } else {
                Dialect::Mysql
            },
        },
        tables,
    )
}
fn parse_input<'a>(input: Input<'_>, tables: impl Iterator<Item = &'a Table>) -> Result<Plan> {
    let tables = tables.collect::<Vec<_>>();
    simple(input, tables.iter().copied()).or_else(|_| report::parse(input, &tables))
}
fn simple<'a>(mut input: Input<'_>, mut tables: impl Iterator<Item = &'a Table>) -> Result<Plan> {
    let explain = input.explain();
    if !input.keyword("SELECT") {
        return Err(BLOCK);
    }
    if input.rest.starts_with(['+', '-']) || input.rest.starts_with(|c: char| c.is_ascii_digit()) {
        if explain {
            return Err(BLOCK);
        }
        let mut values = Vec::new();
        loop {
            values.push(input.number(true)?);
            let semi = input.symbol(';');
            if input.rest.is_empty() {
                return Ok(Plan::Numbers(values));
            }
            if !semi || values.len() >= 100 || !input.keyword("SELECT") {
                return Err(BLOCK);
            }
        }
    }
    let mut columns = Vec::new();
    let count = input.keyword("COUNT");
    if count {
        if !(input.symbol('(') && input.symbol('*') && input.symbol(')')) {
            return Err(BLOCK);
        }
    } else if !input.symbol('*') {
        loop {
            let name = input.name()?;
            if columns.len() >= crate::catalog::FIELDS || columns.contains(&name) {
                return Err(BLOCK);
            }
            columns.push(name);
            if !input.symbol(',') {
                break;
            }
        }
    }
    if !input.keyword("FROM") {
        return Err(BLOCK);
    }
    let first = input.name()?;
    let (schema, name) = if input.symbol('.') {
        (Some(first), input.name()?)
    } else {
        (input.dialect.schema(), first)
    };
    let table = tables
        .find(|t| t.base && t.name == name && schema.as_ref().is_none_or(|v| v == &t.schema))
        .ok_or(BLOCK)?
        .clone();
    let filter = if input.keyword("WHERE") {
        Some(input.condition()?)
    } else {
        None
    };
    let order = if !count && input.keyword("ORDER") {
        if !input.keyword("BY") {
            return Err(BLOCK);
        }
        let key = input.name()?;
        let desc = input.keyword("DESC");
        if !desc {
            input.keyword("ASC");
        }
        Some((key, desc))
    } else {
        None
    };
    let limit = input.limit()?;
    input.symbol(';');
    if !(1..=1000).contains(&limit) || !input.rest.is_empty() {
        return Err(BLOCK);
    }
    Ok(Plan::Table(Select {
        explain,
        count,
        filter,
        table,
        columns,
        order,
        limit,
    }))
}

// Advisory copy only. The parser rejects the full batch independently.
pub(crate) fn warning(text: &str) -> Option<&'static str> {
    let clean = text.to_ascii_uppercase();
    let mut generic = None;
    for st in clean.split(';').filter(|s| !s.trim().is_empty()) {
        let mut w = st.split_whitespace();
        match (w.next()?, w.next()) {
            ("DROP", Some("DATABASE" | "SCHEMA")) => return Some("此命令可能删除整个数据库或模式"),
            ("DROP", Some("TABLE")) => return Some("此命令可能删除表结构和全部数据"),
            ("TRUNCATE", _) => return Some("此命令可能清空整张表"),
            ("DELETE", _) if !st.split_whitespace().any(|v| v == "WHERE") => {
                return Some("此命令可能清空整张表");
            }
            (
                "DELETE" | "ALTER" | "DROP" | "INSERT" | "MERGE" | "UPDATE" | "REPLACE" | "GRANT"
                | "REVOKE",
                _,
            ) => generic = Some("此命令可能修改数据或权限"),
            _ => {}
        }
    }
    generic
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn risk_notice_is_separate_from_approval() {
        assert_eq!(
            warning("select 1; DELETE FROM demo;"),
            Some("此命令可能清空整张表")
        );
        assert_eq!(
            warning("drop database app"),
            Some("此命令可能删除整个数据库或模式")
        );
        assert_eq!(warning("SELECT 1;"), None);
        assert_eq!(
            warning("delete from t where id=1;"),
            Some("此命令可能修改数据或权限")
        );
    }
    #[test]
    fn batch_is_all_or_nothing() -> Result<()> {
        let run = |s: &str| parse(s, true, std::iter::empty());
        assert_eq!(
            run("select 7; SELECT +19;select -1")?.formatted(true),
            "SELECT 7;\nSELECT 19;\nSELECT -1;"
        );
        assert!(run(&"SELECT 1;".repeat(100)).is_ok());
        let bounds = format!("SELECT {};\nSELECT {};", i64::MIN, i64::MAX);
        assert_eq!(run(&bounds)?.formatted(true), bounds);
        assert!(run("SELECT -9223372036854775809").is_err());
        assert!(run("SELECT 9223372036854775808").is_err());
        for bad in [
            "SELECT 1;DROP DATABASE test",
            "SELECT 1;SELECT version()",
            "SELECT 1; SELECT '2'",
            "SELECT 1;;",
            "SELECT 1 --",
            "SELECT - 3",
            "SELECT 1; DELETE FROM t",
        ] {
            assert!(run(bad).is_err())
        }
        assert!(run(&"SELECT 1;".repeat(101)).is_err());
        Ok(())
    }
    #[test]
    fn dm_folds_unquoted_names_and_resolves_the_selected_schema() -> Result<()> {
        let mut p = crate::Profile::new("dm");
        p.database = "SALES".into();
        let mut t = crate::catalog::Preview::fixture().table;
        t.schema = "SALES".into();
        t.name = "ORDERS".into();
        let run = |text: &str| parse_for(text, &p, [&t].into_iter());
        for sql in [
            r#"SELECT id, "MixedCase", 产品 FROM orders WHERE path='a\b'"#,
            r#"SELECT o.id, SUM(o.price) AS subtotal FROM sales.orders o GROUP BY o.id LIMIT 20"#,
        ] {
            let statement = run(sql)?.formatted(true);
            assert!(statement.contains(r#""SALES"."ORDERS""#));
            assert!(statement.contains(r#""ID""#));
            assert_eq!(run(&statement)?.formatted(true), statement);
        }
        assert!(run("SELECT * FROM public.orders").is_err());
        assert!(matches!(run("EXPLAIN FOR SELECT * FROM orders")?,Plan::Table(t) if t.explain));
        assert!(
            matches!(run("EXPLAIN FOR SELECT MAX(o.id) FROM orders o")?,Plan::Report(r) if r.explain)
        );
        assert!(run("EXPLAIN FOR DELETE FROM orders").is_err());
        assert!(
            matches!(run("SELECT * FROM orders FETCH FIRST 19 ROWS ONLY")?, Plan::Table(t) if t.limit == 19)
        );
        assert!(run("SELECT * FROM orders FETCH NEXT 1001 ROWS ONLY").is_err());
        assert!(run("SELECT * FROM orders FETCH NEXT 1 ROW WITH TIES").is_err());
        assert!(run("SELECT * FROM `orders`").is_err());
        assert!(run("SELECT * FROM orders; DELETE FROM orders").is_err());
        Ok(())
    }
    #[test]
    fn projection_and_sort_round_trip() -> Result<()> {
        let t = Table {
            schema: "public".into(),
            name: "orders".into(),
            base: true,
            comment: String::new(),
        };
        let run = |s: &str, pg| parse(s, pg, [&t].into_iter());
        let fetch = "SELECT * FROM orders FETCH FIRST 12 ROWS ONLY";
        assert!(matches!(run(fetch,true)?,Plan::Table(t) if t.limit == 12));
        assert!(run(fetch, false).is_err());
        assert!(run("SELECT * FROM orders FETCH NEXT 1001 ROWS ONLY", true).is_err());
        for pg in [true, false] {
            for sql in [
                "SELECT a.id AS pk, MAX(b.id) AS top_id FROM orders a LEFT JOIN orders b ON a.id=b.id WHERE a.id >= 2 OR b.id IS NULL GROUP BY a.id ORDER BY top_id DESC, pk ASC LIMIT 12",
                "SELECT*FROM orders ORDER BY id ASC, source DESC;",
                "SELECT * FROM orders",
                "SELECT count(*) FROM orders WHERE id >= 10",
                "SELECT * FROM orders WHERE source LIKE 'O''Neil%' LIMIT 1000",
                "SELECT id FROM orders WHERE source IS NOT NULL;",
            ] {
                let fmt = run(sql, pg)?.formatted(pg);
                assert_eq!(run(&fmt, pg)?.formatted(pg), fmt);
            }
            assert!(run("SELECT * FROM orders WHERE id=2 OR 1=1", pg).is_err());
            let raw = "select source, id from public.orders order by id desc limit 200;";
            let pretty = run(raw, pg)?.formatted(pg);
            assert_eq!(run(&pretty, pg)?.formatted(pg), pretty);
            assert!(run(&pretty, !pg).is_err());
            for bad in [
                "SELECT SUM(id) FROM orders GROUP BY id; DELETE FROM orders",
                "SELECT a.id FROM orders a JOIN orders b ON a.id=b.id LIMIT 1001",
                "SELECT a.id FROM orders a LEFT JOIN orders b ON a.id=b.id FOR UPDATE",
                "select id,id from orders limit 2",
                "select id from orders order by sleep(4) limit 2",
                "select * from orders limit 0",
                "select * from orders limit 9 union select 1",
                "select * from orders limit 2; select 1",
                "select id from orders limit 12;/*! */",
            ] {
                assert!(run(bad, pg).is_err())
            }
        }
        Ok(())
    }
}
