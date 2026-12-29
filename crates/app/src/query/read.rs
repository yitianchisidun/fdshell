//! Exact grammar for the editor. No SQL fragments cross the worker boundary.
pub(crate) mod diagnostic;
pub(crate) mod report;
use super::{BLOCK, Table, quote};
type Result<T> = std::result::Result<T, &'static str>;
#[derive(Clone)]
pub(crate) enum Plan {
    Numbers(Vec<i64>),
    Diagnostic(diagnostic::Diagnostic),
    Report(Box<report::Report>),
    Table(Box<Select>),
}
#[derive(Clone)]
pub(crate) struct Filter {
    pub field: String,
    pub op: &'static str,
    pub value: Option<String>,
    pub lower: bool,
    pub list: Vec<String>,
}
#[derive(Clone)]
pub(crate) struct Select {
    /// Unresolved identifiers must pass a live, database-bound visibility check.
    pub lookup: Option<String>,
    pub explain: bool,
    pub count: bool,
    pub filter: Option<Filter>,
    pub table: Table,
    pub columns: Vec<String>,
    pub order: Option<(String, bool)>,
    pub limit: usize,
    pub range: Range,
}

/// SQL LIMIT caps the complete logical result. Each transport asks for just
/// one slice of that result plus at most one discarded lookahead row.
#[derive(Clone, Copy, Default)]
pub(crate) struct Range {
    pub total: Option<usize>,
    offset: usize,
    probe: bool,
    auto_size: bool,
}
impl Range {
    pub fn fixed(n: usize) -> Self {
        Self {
            total: Some(n),
            ..Self::default()
        }
    }
    /// Only the initial desktop page adapts after live metadata is known.
    /// Client-specified page sizes must never silently change the next offset.
    pub fn fit(self, limit: usize, columns: usize) -> (Self, usize) {
        if self.auto_size {
            let max = crate::catalog::page_sizes(columns)[2];
            if limit > max {
                return (
                    Self {
                        probe: true,
                        ..self
                    },
                    max,
                );
            }
        }
        (self, limit)
    }
    fn initial(self) -> usize {
        self.total.unwrap_or(500).min(1000)
    }
    pub fn clause(self, size: usize) -> String {
        let mut sql = format!(" LIMIT {}", size + usize::from(self.probe));
        if self.offset != 0 {
            sql.push_str(&format!(" OFFSET {}", self.offset));
        }
        sql
    }
    fn display(self) -> String {
        let mut sql = self
            .total
            .map(|n| format!("\nLIMIT {n}"))
            .unwrap_or_default();
        if self.offset != 0 {
            sql.push_str(&format!(" OFFSET {}", self.offset));
        }
        sql
    }
}
impl Plan {
    pub fn editor_page(&self) -> Result<Self> {
        let mut first = self.page(0, crate::catalog::paging::DEFAULT)?;
        match &mut first {
            Self::Table(t) => t.range.auto_size = true,
            Self::Report(r) => r.range.auto_size = true,
            _ => {}
        }
        Ok(first)
    }
    pub fn pageable(&self) -> bool {
        match self {
            Self::Table(t) => !t.explain && !t.count,
            Self::Report(r) => !r.explain,
            _ => false,
        }
    }
    pub fn page(&self, index: usize, size: usize) -> Result<Self> {
        if !(1..=1000).contains(&size) || index > crate::catalog::paging::MAX_INDEX {
            return Err(BLOCK);
        }
        let mut page = self.clone();
        let (range, limit) = match &mut page {
            Self::Table(t) if !t.count && !t.explain => (&mut t.range, &mut t.limit),
            Self::Report(r) if !r.explain => (&mut r.range, &mut r.limit),
            _ if index == 0 => return Ok(page),
            _ => return Err("该结果只有一页。"),
        };
        let skip = index.checked_mul(size).ok_or(BLOCK)?;
        let left = range.total.unwrap_or(usize::MAX).saturating_sub(skip);
        if left == 0 {
            return Err("页码超出 SQL 指定的行数范围。");
        }
        range.offset = range.offset.checked_add(skip).ok_or(BLOCK)?;
        *limit = size.min(left);
        range.probe = left > size;
        Ok(page)
    }
}
impl Plan {
    pub fn formatted(&self, pg: bool) -> String {
        match self {
            Self::Diagnostic(d) => d.formatted(),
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
                    "{}SELECT {fields}\nFROM {}.{}{condition}{sort}{};",
                    if v.explain { "EXPLAIN " } else { "" },
                    quote(&v.table.schema, pg),
                    quote(&v.table.name, pg),
                    v.range.display()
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
    fn limit(&mut self) -> Result<Range> {
        let mut range = Range::default();
        if self.keyword("LIMIT") {
            range.total = Some(self.bound()?);
        } else if !matches!(self.dialect, Dialect::Mysql) && self.keyword("FETCH") {
            if !(self.keyword("FIRST") || self.keyword("NEXT")) {
                return Err(BLOCK);
            }
            range.total = Some(self.bound()?);
            if !(self.keyword("ROW") || self.keyword("ROWS")) || !self.keyword("ONLY") {
                return Err(BLOCK);
            }
        }
        if self.keyword("OFFSET") {
            range.offset = self.bound()?;
        }
        if range.total == Some(0) {
            return Err(BLOCK);
        }
        Ok(range)
    }
    fn bound(&mut self) -> Result<usize> {
        u32::try_from(self.number(false)?)
            .map(|v| v as usize)
            .map_err(|_| BLOCK)
    }
    fn number(&mut self, signed: bool) -> Result<i64> {
        let start = usize::from(signed && self.rest.starts_with(['-', '+']));
        let len = self.rest[start..]
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        if len == 0 || len > if signed { 19 } else { 10 } {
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
                lower: false,
                list: Vec::new(),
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
        Ok(Filter {
            field,
            op,
            value: Some(self.scalar_value()?),
            lower: false,
            list: Vec::new(),
        })
    }
    fn scalar_value(&mut self) -> Result<String> {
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
        Ok(value)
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
    simple(input, |schema, name| {
        tables
            .iter()
            .copied()
            .find(|t| t.base && t.name == name && schema.as_ref().is_none_or(|v| v == &t.schema))
            .cloned()
    })
    .or_else(|_| diagnostic::parse(input, &tables))
    .or_else(|_| report::parse(input, &tables))
}
/// Keep parse_for strict for local-only operations, including permission checks.
/// Only a complete, supported single-table SELECT can be resolved off-page.
pub(crate) fn prepare<'a>(
    text: &str,
    p: &crate::Profile,
    tables: impl Iterator<Item = &'a Table>,
) -> Result<Plan> {
    parse_for(text, p, tables).or_else(|_| pending_table(text, p))
}
pub(crate) fn pending_table(text: &str, p: &crate::Profile) -> Result<Plan> {
    if p.database.is_empty() {
        return Err(BLOCK);
    }
    let dialect = match p.driver.as_str() {
        "postgres" => Dialect::Postgres,
        "mysql" => Dialect::Mysql,
        "dm" => Dialect::Dameng(&p.database),
        _ => return Err(BLOCK),
    };
    let Plan::Table(mut v) = simple(
        Input {
            rest: text.trim(),
            dialect,
        },
        |schema, name| {
            let schema = schema.unwrap_or_else(|| p.database.clone());
            if schema.is_empty() || (p.driver != "postgres" && schema != p.database) {
                return None;
            }
            Some(Table {
                schema,
                name,
                base: false,
                comment: String::new(),
            })
        },
    )?
    else {
        return Err(BLOCK);
    };
    v.lookup = Some(p.database.clone());
    Ok(Plan::Table(v))
}
fn simple(
    mut input: Input<'_>,
    resolve: impl FnOnce(Option<String>, String) -> Option<Table>,
) -> Result<Plan> {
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
    let table = resolve(schema, name).ok_or(BLOCK)?;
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
    let range = input.limit()?;
    input.symbol(';');
    if !input.rest.is_empty() {
        return Err(BLOCK);
    }
    Ok(Plan::Table(Box::new(Select {
        lookup: None,
        explain,
        count,
        filter,
        table,
        columns,
        order,
        limit: range.initial(),
        range,
    })))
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
    #[test]
    fn off_page_reads_keep_identifiers_untrusted_and_scope_bound() -> Result<()> {
        for (driver, schema) in [("mysql", "sales"), ("postgres", "public"), ("dm", "sales")] {
            let mut p = crate::Profile::new(driver);
            p.database = "sales".into();
            let text = "SELECT id FROM demo ORDER BY id";
            assert!(parse_for(text, &p, std::iter::empty()).is_err());
            let plan = prepare(text, &p, std::iter::empty())?;
            let Plan::Table(t) = plan.page(2, 50)? else {
                return Err(BLOCK);
            };
            assert!(!t.table.base);
            assert_eq!(t.table.schema, schema);
            assert_eq!(t.lookup.as_deref(), Some("sales"));
            if driver != "postgres" {
                assert!(pending_table("SELECT * FROM other.demo", &p).is_err());
            }
            for sql in [
                "SELECT * FROM demo; DELETE FROM demo",
                "SELECT * FROM demo FOR UPDATE",
                "SELECT 1",
                "SELECT * FROM demo JOIN t ON 1=1",
            ] {
                assert!(pending_table(sql, &p).is_err(), "{sql}");
            }
            p.database.clear();
            assert!(pending_table(text, &p).is_err());
        }
        Ok(())
    }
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
        assert!(run("SELECT * FROM orders FETCH NEXT 1001 ROWS ONLY").is_ok());
        assert!(run("SELECT * FROM orders FETCH NEXT 1 ROW WITH TIES").is_err());
        assert!(run("SELECT * FROM `orders`").is_err());
        assert!(run("SELECT * FROM orders; DELETE FROM orders").is_err());
        Ok(())
    }
    #[test]
    fn wide_result_fits_once_and_keeps_user_offsets() -> Result<()> {
        let table = Table {
            schema: "public".into(),
            name: "orders".into(),
            base: true,
            comment: String::new(),
        };
        let q = parse(
            "SELECT * FROM orders LIMIT 211 OFFSET 7",
            true,
            [&table].into_iter(),
        )?;
        let Plan::Table(t) = q.editor_page()? else {
            return Err(BLOCK);
        };
        let (range, size) = t.range.fit(t.limit, 300);
        assert_eq!(size, 160);
        assert_eq!(range.clause(size), " LIMIT 161 OFFSET 7");
        let Plan::Table(next) = q.page(1, size)? else {
            return Err(BLOCK);
        };
        assert_eq!(next.range.clause(next.limit), " LIMIT 51 OFFSET 167");
        let Plan::Table(mcp) = q.page(1, 50)? else {
            return Err(BLOCK);
        };
        assert_eq!(mcp.range.fit(50, 2000).1, 50);
        Ok(())
    }
    #[test]
    fn server_pages_are_bounded_and_obey_the_original_sql_range() -> Result<()> {
        let table = Table {
            schema: "public".into(),
            name: "orders".into(),
            base: true,
            comment: String::new(),
        };
        for pg in [true, false] {
            let plan = parse(
                "SELECT id FROM orders LIMIT 1205 OFFSET 7",
                pg,
                [&table].into_iter(),
            )?;
            for (index, expected) in [
                (0, " LIMIT 501 OFFSET 7"),
                (1, " LIMIT 501 OFFSET 507"),
                (2, " LIMIT 205 OFFSET 1007"),
            ] {
                let Plan::Table(t) = plan.page(index, 500)? else {
                    return Err(BLOCK);
                };
                assert_eq!(t.range.clause(t.limit), expected);
            }
            assert!(plan.page(3, 500).is_err());
            assert!(plan.page(0, 1001).is_err());
            assert!(plan.page(usize::MAX, 1).is_err());
            assert!(plan.formatted(pg).ends_with("LIMIT 1205 OFFSET 7;"));
            for q in [
                "SELECT * FROM orders OFFSET -1",
                "SELECT * FROM orders LIMIT 5 OFFSET 0;DELETE FROM orders",
                "SELECT * FROM orders OFFSET 4294967296",
            ] {
                assert!(parse(q, pg, [&table].into_iter()).is_err());
            }
        }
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
        assert!(run("SELECT * FROM orders FETCH NEXT 1001 ROWS ONLY", true).is_ok());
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
                "SELECT a.id FROM orders a JOIN orders b ON a.id=b.id LIMIT 4294967296",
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
