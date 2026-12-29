//! Import literal INSERTs as bound values. Never run file contents as a script.
use super::*;
use std::path::Path;
const SQL: &str = "仅支持带字段名的 INSERT VALUES 和常规建表语句，请检查文件及数据库类型。";
pub(super) struct Tokens<'a> {
    pub rest: &'a str,
    pub pg: bool,
    pub dm: bool,
}
impl<'a> Tokens<'a> {
    pub fn new(rest: &'a str, driver: &str) -> Self {
        Self {
            rest,
            pg: driver == "postgres",
            dm: driver == "dm",
        }
    }
    pub fn quoted(&self) -> bool {
        self.pg || self.dm
    }
    pub fn next(&mut self) -> Result<&'a str> {
        let s = self.rest.trim_start();
        if s.is_empty() {
            return Err(SQL);
        }
        let n = if self.dm {
            crate::query::layout::scan_span(s, "dm")?
        } else {
            crate::query::layout::span(s, self.pg)?
        };
        self.rest = &s[n..];
        Ok(&s[..n])
    }
    pub fn eat(&mut self, w: &str) -> bool {
        let save = self.rest;
        if self.next().is_ok_and(|t| t.eq_ignore_ascii_case(w)) {
            true
        } else {
            self.rest = save;
            false
        }
    }
    pub fn require(&mut self, w: &str) -> Result<()> {
        if self.eat(w) { Ok(()) } else { Err(SQL) }
    }
    pub fn name(&mut self) -> Result<String> {
        let raw = self.next()?;
        let q = if self.quoted() { '"' } else { char::from(96) };
        let name = if let Some(v) = raw.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            v.replace(&format!("{q}{q}"), &q.to_string())
        } else if word(raw) {
            if self.dm {
                raw.to_ascii_uppercase()
            } else if self.pg {
                raw.to_ascii_lowercase()
            } else {
                raw.to_owned()
            }
        } else {
            return Err(SQL);
        };
        ident(&name, self.quoted())?;
        Ok(name)
    }
    pub fn table(&mut self, p: &Profile, plan: &Plan) -> Result<Table> {
        let a = self.name()?;
        let (schema, name) = if self.eat(".") {
            (if self.pg { a } else { p.database.clone() }, self.name()?)
        } else {
            (
                if self.pg {
                    "public".into()
                } else {
                    p.database.clone()
                },
                a,
            )
        };
        let t = Table {
            schema,
            name,
            comment: String::new(),
            base: true,
        };
        if plan
            .table
            .as_ref()
            .is_some_and(|v| v.name != t.name || v.schema != t.schema)
        {
            return Err("文件包含其他表，请从目标数据库导入。");
        }
        Plan::new(Action::Import, Some(t.clone())).check(p)?;
        Ok(t)
    }
    fn value(&mut self, f: &Field) -> Result<Option<String>> {
        use crate::catalog::clipboard::{UTC_PREFIX, UTC_SUFFIX, mysql_utc};
        if self.eat("NULL") {
            return Ok(None);
        }
        // This connection is already UTC. Read the original value from
        // our exact template and bind it. Never execute a supplied function.
        if !self.quoted()
            && f.ty == "timestamp"
            && let Some(rest) = self.rest.trim_start().strip_prefix(UTC_PREFIX)
        {
            let (stamp, tail) = rest.split_once(UTC_SUFFIX).ok_or(SQL)?;
            if !mysql_utc(stamp) {
                return Err(FORMAT);
            }
            self.rest = tail;
            return Ok(Some(stamp.to_owned()));
        }
        if !self.quoted() && f.ty == "bit" {
            // Older SQL exports used byte-oriented hexadecimal literals.
            let hex = self.eat("X");
            if !hex {
                self.require("B")?;
            }
            let s = self
                .next()?
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .ok_or(SQL)?;
            return match hex {
                true if s.len() <= 16 && valid_hex(s) => {
                    let n = u64::from_str_radix(s, 16).map_err(|_| FORMAT)?;
                    Ok(Some(format!("{n:b}")))
                }
                false if (1..=64).contains(&s.len()) && valid_bits(s) => Ok(Some(s.into())),
                _ => Err(FORMAT),
            };
        }
        if !self.quoted() && mysql_geometry(&f.ty) {
            for w in ["ST_GeomFromWKB", "(", "X"] {
                self.require(w)?;
            }
            let hex = self
                .next()?
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
                .ok_or(SQL)?;
            self.require(",")?;
            let srid = self.next()?;
            self.require(")")?;
            let value = format!("{srid}:{hex}");
            wire::geometry(&value)?;
            return Ok(Some(value));
        }
        if self.dm {
            let zoned = self.eat("TO_TIMESTAMP_TZ");
            if zoned || self.eat("TO_TIMESTAMP") {
                self.require("(")?;
                let value = self
                    .next()?
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
                    .ok_or(SQL)?;
                if wire::dm_nanos(&f.ty, value)?.is_none_or(|(tz, _)| tz != zoned) {
                    return Err(FORMAT);
                }
                self.require(",")?;
                self.require(if zoned {
                    "'YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM'"
                } else {
                    "'YYYY-MM-DD HH24:MI:SS.FF9'"
                })?;
                self.require(")")?;
                return Ok(Some(value.into()));
            }
            if self.eat("HEXTORAW") {
                if !dm_binary(f) {
                    return Err(FORMAT);
                }
                self.require("(")?;
                let literal = self.next()?;
                let hex = literal
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
                    .ok_or(SQL)?;
                if !valid_hex(hex) {
                    return Err(FORMAT);
                }
                self.require(")")?;
                return Ok(Some(hex.to_owned()));
            }
            if dm_binary(f) {
                return Err(FORMAT);
            }
            let temporal = self.eat("DATE") || self.eat("TIMESTAMP") || self.eat("TIME");
            if temporal && !self.rest.trim_start().starts_with('\'') {
                return Err(SQL);
            }
        }
        let vector = !self.quoted() && f.ty == "vector" && self.eat("STRING_TO_VECTOR");
        if vector {
            self.require("(")?;
            if self.rest.trim_start().starts_with('\'') {
                let s = self
                    .next()?
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
                    .ok_or(SQL)?;
                if !s
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b"[]+-.eE, \t".contains(&b))
                {
                    return Err(FORMAT);
                }
                self.require(")")?;
                return Ok(Some(s.into()));
            }
        }
        if !self.dm && self.eat(if self.pg { "convert_from" } else { "CONVERT" }) {
            self.require("(")?;
            if self.pg {
                self.require("decode")?;
                self.require("(")?
            } else {
                self.require("X")?;
            }
            let raw = self
                .next()?
                .strip_prefix('\'')
                .and_then(|v| v.strip_suffix('\''))
                .ok_or(SQL)?;
            if !valid_hex(raw) {
                return Err(SQL);
            }
            let bytes = (0..raw.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&raw[i..i + 2], 16).map_err(|_| SQL))
                .collect::<Result<Vec<_>>>()?;
            if self.pg {
                for w in [
                    ",",
                    "'hex'",
                    ")",
                    ",",
                    "'UTF8'",
                    ")",
                    ":",
                    ":",
                    "pg_catalog",
                    ".",
                ] {
                    self.require(w)?
                }
                if f.ty != "bit" || !self.eat("varbit") {
                    self.require(&f.ty)?;
                }
            } else {
                for w in ["USING", "utf8mb4", ")"] {
                    self.require(w)?
                }
                if vector {
                    self.require(")")?;
                }
            }
            return Ok(Some(String::from_utf8(bytes).map_err(|_| FORMAT)?));
        }
        if vector {
            return Err(SQL);
        }
        if !self.quoted() && binary(f) {
            self.require("X")?;
        }
        let escape = !self.quoted() || self.pg && self.eat("E");
        let word = self.rest.trim_start();
        if word.starts_with('\'') {
            let n = crate::query::layout::span(word, !escape)?;
            self.rest = &word[n..];
            let mut chars = word[1..n - 1].chars();
            let mut out = String::new();
            while let Some(c) = chars.next() {
                if escape && c == '\\' {
                    out.push(match chars.next().ok_or(SQL)? {
                        '0' => '\0',
                        'r' => '\r',
                        'n' => '\n',
                        't' => '\t',
                        'b' => '\u{8}',
                        'Z' => '\x1a',
                        c @ ('\\' | '\'' | '"') => c,
                        _ => return Err(SQL),
                    });
                } else {
                    if c == '\'' && chars.next() != Some('\'') {
                        return Err(SQL);
                    }
                    out.push(c);
                }
            }
            return Ok(Some(out));
        }
        let end = word.find([',', ')']).ok_or(SQL)?;
        let lit = word[..end].trim();
        self.rest = &word[end..];
        if matches!(lit.to_ascii_lowercase().as_str(), "true" | "false") {
            return Ok(Some(if self.pg {
                lit.to_owned()
            } else {
                u8::from(lit.eq_ignore_ascii_case("true")).to_string()
            }));
        }
        if !lit
            .bytes()
            .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b))
            || lit.parse::<f64>().is_err()
        {
            return Err(SQL);
        }
        Ok(Some(lit.into()))
    }
}
// The editor and scoped MCP use this parser. Never forward free-form input to a driver.
pub(crate) fn target(p: &Profile, sql: &str) -> Result<Table> {
    interactive(p, sql).map(|(target, _)| target)
}
fn interactive_name(tok: &mut Tokens<'_>, p: &Profile) -> Result<(String, String)> {
    let first = tok.name()?;
    let schema = if tok.pg { "public" } else { &p.database };
    if tok.eat(".") {
        // An interactive SQL/MCP request names its actual target. Never
        // silently redirect a qualified paste into a same-named local table.
        if !tok.pg && first != p.database {
            return Err(INVALID);
        }
        Ok((first, tok.name()?))
    } else {
        Ok((schema.into(), first))
    }
}

// Strip only the paired DM markers generated by the grid. Validate all three
// names before showing the confirmation. The original SET is never forwarded.
fn interactive<'a>(p: &Profile, sql: &'a str) -> Result<(Table, &'a str)> {
    let mut tok = Tokens::new(sql, &p.driver);
    let marker = if tok.dm && tok.eat("SET") {
        tok.require("IDENTITY_INSERT")?;
        let name = interactive_name(&mut tok, p)?;
        tok.require("ON")?;
        tok.require(";")?;
        Some(name)
    } else {
        None
    };
    let mut insert = tok.rest;
    tok.require("INSERT")?;
    tok.require("INTO")?;
    let name = interactive_name(&mut tok, p)?;
    tok.require("(")?;
    if let Some(expected) = marker {
        if name != expected {
            return Err(SQL);
        }
        while tok.next()? != ";" {}
        insert = &insert[..insert.len() - tok.rest.len()];
        tok.require("SET")?;
        tok.require("IDENTITY_INSERT")?;
        if interactive_name(&mut tok, p)? != expected {
            return Err(SQL);
        }
        tok.require("OFF")?;
        tok.eat(";");
        if !tok.rest.trim().is_empty() {
            return Err(SQL);
        }
    }
    let (schema, name) = name;
    let t = Table {
        schema,
        name,
        base: true,
        comment: String::new(),
    };
    Plan::new(Action::Insert, Some(t.clone())).check(p)?;
    Ok((t, insert))
}

#[cfg(test)]
fn parse_rows(sql: &str, driver: &str, cols: &[Field]) -> Result<Vec<Record>> {
    parse_insert(sql, driver, cols).map(|(rows, _)| rows)
}

fn parse_insert(sql: &str, driver: &str, cols: &[Field]) -> Result<(Vec<Record>, bool)> {
    let mut tok = Tokens::new(sql, driver);
    tok.require("INSERT")?;
    tok.require("INTO")?;
    tok.name()?;
    if tok.eat(".") {
        tok.name()?;
    }
    if !tok.rest.trim_start().starts_with('(') {
        return Err(SQL);
    }
    let (names, override_identity) = insert_fields(&mut tok, cols)?;
    let mut rows = Vec::new();
    loop {
        rows.push(next_row(&mut tok, &names)?);
        if !tok.eat(",") {
            break;
        }
    }
    tok.eat(";");
    if !tok.rest.trim().is_empty() {
        return Err(SQL);
    }
    Ok((rows, override_identity))
}

pub(crate) async fn submit(p: &Profile, sql: &str) -> Result<u64> {
    let link = connect(p, false).await?;
    checked_insert(p, link, sql, false).await
}
pub(crate) async fn checked_insert(
    p: &Profile,
    mut link: Link,
    sql: &str,
    preview: bool,
) -> Result<u64> {
    let (t, sql) = interactive(p, sql)?;
    let pg = p.driver == "postgres";
    configure(&mut link, true).await?;
    check_table(&mut link, &t).await?;
    let cols = columns(&mut link, &t, pg, false).await?;
    let (rows, override_identity) = parse_insert(sql, &p.driver, &cols)
        .map_err(|_| "仅支持一条带字段名的 INSERT VALUES，请检查列名、值和语句范围。")?;
    if preview {
        return Ok(rows.len() as u64);
    }
    exec(&mut link, "START TRANSACTION".into()).await?;
    let mut batch = Batch {
        respect_identity: !override_identity,
        ..Default::default()
    };
    let mut total = 0;
    for row in rows {
        total += batch.push(&mut link, &t, &cols, row).await?;
    }
    total += batch.flush(&mut link, &t, &cols).await?;
    exec(&mut link, "COMMIT".into())
        .await
        .map_err(|_| UNKNOWN)?;
    Ok(total)
}

#[test]
fn qualified_mysql_paste_cannot_be_redirected_to_another_database() -> Result<()> {
    let mut p = Profile::new("mysql");
    p.host = "127.0.0.1".into();
    p.user = "demo".into();
    p.name = "fixture".into();
    p.protect = false;
    p.database = "sandbox".into();
    let sql = "INSERT INTO `sandbox`.`items` (`id`) VALUES (1)";
    assert_eq!(target(&p, sql)?.schema, "sandbox");
    assert!(target(&p, &sql.replace("sandbox", "other")).is_err());
    Ok(())
}

#[test]
fn postgres_identity_requires_the_explicit_clause_and_named_columns() -> Result<()> {
    let cols = [Field {
        name: "id".into(),
        ty: "int8".into(),
        nullable: false,
        generated: false,
    }];
    let sql = "INSERT INTO t (id) OVERRIDING SYSTEM VALUE VALUES (42)";
    let (rows, explicit) = parse_insert(sql, "postgres", &cols)?;
    assert!(explicit);
    assert_eq!(rows[0]["id"].as_deref(), Some("42"));
    let plain = sql.replace("OVERRIDING SYSTEM VALUE ", "");
    assert!(!parse_insert(&plain, "postgres", &cols)?.1);
    for driver in ["mysql", "dm"] {
        assert!(parse_insert(sql, driver, &cols).is_err());
    }
    for bad in [
        sql.replace("SYSTEM", "USER"),
        sql.replace("(id)", ""),
        sql.replace("VALUE ", ""),
        format!("{sql}; DELETE FROM t"),
    ] {
        assert!(parse_insert(&bad, "postgres", &cols).is_err());
    }
    Ok(())
}

#[test]
fn copied_insert_accepts_literals_and_rejects_trailing_commands() -> Result<()> {
    let cols = vec![
        Field {
            name: "id".into(),
            ty: "int8".into(),
            nullable: false,
            generated: false,
        },
        Field {
            name: "txt".into(),
            ty: "text".into(),
            nullable: true,
            generated: false,
        },
    ];
    for pg in [true, false] {
        let mut v = crate::catalog::Preview::fixture();
        v.insert_names = vec!["id".into(), "txt".into()];
        v.columns.truncate(2);
        v.rows[0][1] = "a'b;\\x\n二".into();
        let sql = v.insert_sql(pg, 0..2, None)?;
        let driver = if pg { "postgres" } else { "mysql" };
        let rows = parse_rows(&sql, driver, &cols)?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["txt"].as_deref(), Some("a'b;\\x\n二"));
        assert!(parse_rows(&(sql + " DELETE FROM items"), driver, &cols).is_err());
        assert!(parse_rows("INSERT INTO t (id) VALUES (now())", driver, &cols).is_err());
    }
    Ok(())
}
pub(super) fn word(t: &str) -> bool {
    !t.is_empty() && t.chars().all(|c| c == '_' || c.is_alphanumeric())
}

// Large multi-row INSERTs can run for an entire buffer without I/O.
async fn cooperate(budget: &mut usize) {
    *budget += 1;
    if *budget == 512 {
        *budget = 0;
        tokio::task::yield_now().await;
    }
}

async fn statement(
    input: &mut BufReader<tokio::fs::File>,
    driver: &str,
    s: &mut Vec<u8>,
    progress: &mut meter::Reader<'_>,
) -> Result<bool> {
    s.clear();
    let mut quote = None;
    loop {
        let start = s.len();
        let n = (&mut *input)
            .take(SIZE + 1 - start as u64)
            .read_until(b'\n', s)
            .await
            .map_err(|_| FORMAT)?;
        if n == 0 {
            return Ok(start != 0);
        }
        progress.advance(n);
        if s.len() > SIZE as usize {
            return Err(LARGE);
        }
        // A BOM may prefix the file, not a quoted continuation line.
        if start == 0 && s.starts_with(b"\xef\xbb\xbf") {
            s.drain(..3);
        }
        let part = std::str::from_utf8(&s[start..]).map_err(|_| FORMAT)?;
        if start == 0
            && (part.trim().is_empty()
                || part.trim_start().starts_with("--")
                || (driver == "mysql" && part.trim_start().starts_with('#')))
        {
            s.clear();
            continue;
        }
        if driver == "dm"
            || driver == "postgres" && (s.starts_with(b"COMMENT ") || s.starts_with(b"CREATE "))
        {
            // Doubled delimiters toggle twice. A semicolon inside a multiline value is data.
            for b in part.bytes().filter(|b| matches!(b, b'\'' | b'"')) {
                if quote == Some(b) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(b);
                }
            }
        }
        if quote.is_none() && part.trim_end().ends_with(';') {
            return Ok(true);
        }
    }
}
fn insert_fields<'a>(tok: &mut Tokens<'_>, cols: &'a [Field]) -> Result<(Vec<&'a Field>, bool)> {
    let mut names = vec![];
    if tok.eat("(") {
        loop {
            let name = tok.name()?;
            let f = cols
                .iter()
                .find(|f| f.name == name && !f.generated)
                .ok_or(FORMAT)?;
            if names.contains(&f) {
                return Err(FORMAT);
            }
            names.push(f);
            if tok.eat(")") {
                break;
            }
            tok.require(",")?;
        }
    } else {
        names.extend(cols.iter());
    }
    let override_identity = tok.pg && tok.eat("OVERRIDING");
    if override_identity {
        tok.require("SYSTEM")?;
        tok.require("VALUE")?;
    }
    tok.require("VALUES")?;
    Ok((names, override_identity))
}
fn next_row(tok: &mut Tokens<'_>, names: &[&Field]) -> Result<Record> {
    tok.require("(")?;
    let mut row = Record::new();
    for (i, f) in names.iter().enumerate() {
        if i > 0 {
            tok.require(",")?
        }
        if !tok.eat("DEFAULT") {
            row.insert(f.name.clone(), tok.value(f)?);
        }
    }
    tok.require(")")?;
    Ok(row)
}

// Identity mode is a file marker only. Batch writes derive their mode from
// validated columns. Never execute a SET statement supplied by a file.
#[derive(Default)]
struct Identity(Option<Table>);
impl Identity {
    fn marker(&mut self, tok: &mut Tokens<'_>, p: &Profile, plan: &Plan) -> Result<bool> {
        if !tok.dm || !tok.eat("SET") {
            return Ok(false);
        }
        tok.require("IDENTITY_INSERT")?;
        let t = tok.table(p, plan)?;
        if tok.eat("ON") {
            if self.0.replace(t).is_some() {
                return Err(SQL);
            }
        } else {
            tok.require("OFF")?;
            if self.0.take() != Some(t) {
                return Err(SQL);
            }
        }
        if !tok.rest.trim().is_empty() {
            tok.require(";")?;
        }
        Ok(true)
    }
    fn check(&self, table: Option<&Table>) -> Result<()> {
        if self.0.is_some() && self.0.as_ref() != table {
            return Err(SQL);
        }
        Ok(())
    }
}

// MySQL and DM DDL commit immediately. Validate the entire input with the same
// grammar before the first CREATE. Never execute the file as raw SQL.
async fn preflight(
    input: &mut BufReader<tokio::fs::File>,
    link: &mut Link,
    p: &Profile,
    plan: &Plan,
    progress: &mut meter::Reader<'_>,
) -> Result<()> {
    use tokio::io::AsyncSeekExt;
    let mut known = BTreeMap::<String, Vec<Field>>::new();
    let mut indexes = std::collections::BTreeSet::new();
    let mut data = false;
    let mut identity = Identity::default();
    let mut line = Vec::new();
    let mut budget = 0;
    while statement(input, &p.driver, &mut line, progress).await? {
        let s = std::str::from_utf8(&line).map_err(|_| FORMAT)?;
        let mut tok = Tokens::new(s.trim().trim_end_matches(';'), &p.driver);
        while !tok.rest.trim().is_empty() {
            if identity.marker(&mut tok, p, plan)? {
                continue;
            }
            if tok.dm && tok.eat("COMMENT") {
                identity.check(None)?;
                let (t, note) = ddl::comment(&mut tok)?;
                let fields = known.get(&t.name).ok_or(SQL)?;
                if data
                    || note
                        .column
                        .as_ref()
                        .is_some_and(|v| !fields.iter().any(|f| f.name == *v))
                {
                    return Err(SQL);
                }
                continue;
            }
            if tok.eat("CREATE") {
                identity.check(None)?;
                if data {
                    return Err("请将建表语句放在所有数据之前，数据已停止导入。");
                }
                if !tok.eat("TABLE") {
                    let Link::Dm(c) = link else { return Err(SQL) };
                    let idx = ddl::dm_index(&mut tok)?;
                    if !idx.matches(known.get(&idx.on().name).ok_or(SQL)?) {
                        return Err(SQL);
                    }
                    if !c
                        .rows(
                            "SELECT 1 FROM ALL_INDEXES WHERE OWNER=? AND INDEX_NAME=?",
                            &[&p.database, &idx.name],
                        )
                        .await?
                        .is_empty()
                        || !indexes.insert(idx.name)
                    {
                        return Err("名称或键值已存在，请检查后重试。");
                    }
                    continue;
                }
                let t = tok.table(p, plan)?;
                let schema = ddl::parse(&mut tok)?;
                let exists = match link {
                    Link::Dm(c) => !c.rows(
                        "SELECT 1 FROM ALL_OBJECTS WHERE OWNER=? AND OBJECT_NAME=?",
                        &[&t.schema, &t.name],
                    ).await?.is_empty(),
                    Link::My(c) => sqlx::query_scalar::<_,i64>(
                        "SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=?",
                    ).bind(&t.name).fetch_one(c).await.map_err(failure)? != 0,
                    Link::Pg(_) => return Err(INVALID),
                };
                if exists || known.insert(t.name, schema.preflight_fields()).is_some() {
                    return Err("名称或键值已存在，请检查后重试。");
                }
                continue;
            }
            data = true;
            tok.require("INSERT")?;
            tok.require("INTO")?;
            let t = tok.table(p, plan)?;
            identity.check(Some(&t))?;
            let cols = match known.entry(t.name.clone()) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    check_table(link, &t).await?;
                    e.insert(columns(link, &t, false, false).await?)
                }
            };
            let (names, _) = insert_fields(&mut tok, cols)?;
            loop {
                next_row(&mut tok, &names)?;
                cooperate(&mut budget).await;
                if !tok.eat(",") {
                    break;
                }
            }
            if !tok.rest.trim().is_empty() {
                tok.require(";")?;
            }
        }
    }
    identity.check(None)?;
    input.rewind().await.map_err(|_| FILE)?;
    Ok(())
}
pub(super) async fn import(link: &mut Link, p: &Profile, plan: &Plan, path: &Path) -> Result<u64> {
    let file = tokio::fs::File::open(path).await.map_err(|_| FILE)?;
    let meta = file.metadata().await.map_err(|_| FILE)?;
    if !meta.is_file() {
        return Err(FILE);
    }
    let mut input = BufReader::with_capacity(128 * 1024, file);
    let pg = matches!(link, Link::Pg(_));
    let check = !pg && plan.with_ddl;
    let mut progress = meter::Reader::new(&plan.meter, meta.len(), check);
    if check {
        preflight(&mut input, link, p, plan, &mut progress).await?;
        plan.meter.phase("导入数据");
    }
    let mut current: Option<(Table, Vec<Field>)> = None;
    let mut batch = Batch::default();
    let mut total = 0;
    let mut structures = 0;
    let mut created = std::collections::BTreeSet::new();
    let mut pending = false;
    if pg {
        exec(link, "BEGIN".into()).await?;
        pending = true;
    }
    let mut identity = Identity::default();
    let mut line = Vec::new();
    let mut budget = 0;
    while statement(&mut input, &p.driver, &mut line, &mut progress).await? {
        let s = std::str::from_utf8(&line).map_err(|_| FORMAT)?;
        let mut tok = Tokens::new(s.trim().trim_end_matches(';'), &p.driver);
        while !tok.rest.trim().is_empty() {
            if identity.marker(&mut tok, p, plan)? {
                continue;
            }
            if tok.quoted() && tok.eat("COMMENT") {
                identity.check(None)?;
                let (mut t, note) = ddl::comment(&mut tok)?;
                if tok.dm {
                    t.schema.clone_from(&p.database);
                }
                if !plan.with_ddl || !created.contains(&(t.schema.clone(), t.name.clone())) {
                    return Err(SQL);
                }
                exec(link, note.sql(&t)?).await?;
                continue;
            }
            if tok.eat("CREATE") {
                identity.check(None)?;
                if !plan.with_ddl {
                    return Err("文件含表结构，请确认后启用「创建表结构」。");
                }
                if !pg && pending {
                    return Err("请将建表语句放在所有数据之前，数据已停止导入。");
                }
                if !tok.eat("TABLE") {
                    let (t, sql) = if tok.dm {
                        let idx = ddl::dm_index(&mut tok)?;
                        let mut target = idx.on().clone();
                        target.schema.clone_from(&p.database);
                        let sql = idx.sql(&target)?;
                        (target, sql)
                    } else if pg {
                        ddl::index(&mut tok, plan.table.as_ref())?
                    } else {
                        return Err(SQL);
                    };
                    if !created.contains(&(t.schema, t.name)) {
                        return Err(SQL);
                    }
                    exec(link, sql).await?;
                    continue;
                }
                let t = tok.table(p, plan)?;
                let schema = ddl::parse(&mut tok)?;
                plan.meter.focus(&t);
                if !pg {
                    plan.meter.non_atomic();
                }
                ddl::create(link, &t, &schema, pg).await?;
                created.insert((t.schema, t.name));
                structures += 1;
                continue;
            }
            tok.require("INSERT")?;
            tok.require("INTO")?;
            let t = tok.table(p, plan)?;
            identity.check(Some(&t))?;
            if current.as_ref().is_none_or(|(old, _)| old != &t) {
                if let Some((old, cols)) = &current {
                    let n = batch.flush(link, old, cols).await?;
                    plan.meter.rows(n);
                    total += n;
                    advance_sequences(link, old).await?;
                }
                if !pending {
                    exec(link, "START TRANSACTION".into()).await?;
                    pending = true;
                }
                plan.meter.focus(&t);
                check_table(link, &t).await?;
                current = Some((t.clone(), columns(link, &t, pg, false).await?));
            }
            let (_, cols) = current.as_ref().ok_or(SQL)?;
            let (names, _) = insert_fields(&mut tok, cols)?;
            loop {
                let row = next_row(&mut tok, &names)?;
                cooperate(&mut budget).await;
                let n = batch.push(link, &t, cols, row).await?;
                plan.meter.rows(n);
                total += n;
                if !tok.eat(",") {
                    break;
                }
            }
            if !tok.rest.trim().is_empty() {
                tok.require(";")?;
            }
        }
    }
    identity.check(None)?;
    if let Some((t, cols)) = &current {
        let n = batch.flush(link, t, cols).await?;
        plan.meter.rows(n);
        total += n;
        advance_sequences(link, t).await?;
    }
    if total == 0 && structures == 0 {
        return Err("文件没有可导入的数据。");
    }
    if pending {
        plan.meter.phase("提交中");
        exec(link, "COMMIT".into()).await.map_err(|_| UNKNOWN)?;
    }
    Ok(total)
}

#[test]
fn exact_timestamp_and_vector_literals_stay_restricted() -> Result<()> {
    let field = |ty: &str| Field {
        name: "v".into(),
        ty: ty.into(),
        nullable: true,
        generated: false,
    };
    let time = [field("datetime")];
    let stamp = [field("timestamp")];
    let utc = "INSERT INTO t(v) VALUES(FROM_UNIXTIME(TIMESTAMPDIFF(MICROSECOND, '1970-01-01 00:00:00', '2026-02-01 02:03:04.123456') * 0.000001))";
    assert_eq!(
        parse_rows(utc, "mysql", &stamp)?[0]["v"].as_deref(),
        Some("2026-02-01 02:03:04.123456")
    );
    for bad in [
        utc.replace("0.000001", "1"),
        utc.replace("1970", "1971"),
        utc.replace("2026", "' + NOW() + '"),
    ] {
        assert!(parse_rows(&bad, "mysql", &stamp).is_err());
    }
    assert!(parse_rows(utc, "mysql", &time).is_err());
    let sql = r#"INSERT INTO T("v") VALUES(TO_TIMESTAMP('2024-01-01 12:00:00.123456789','YYYY-MM-DD HH24:MI:SS.FF9'))"#;
    assert_eq!(
        parse_rows(sql, "dm", &time)?[0]["v"].as_deref(),
        Some("2024-01-01 12:00:00.123456789")
    );
    assert!(parse_rows(&sql.replace("FF9", "FF6"), "dm", &time).is_err());
    let zoned = [field("datetime with time zone")];
    let tz = r#"INSERT INTO T("v") VALUES(TO_TIMESTAMP_TZ('2024-01-01 12:00:00.123456789 +05:30','YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM'))"#;
    assert_eq!(
        parse_rows(tz, "dm", &zoned)?[0]["v"].as_deref(),
        Some("2024-01-01 12:00:00.123456789 +05:30")
    );
    assert!(parse_rows(&tz.replace("+05:30", "05:30"), "dm", &zoned).is_err());
    assert!(parse_rows(&tz.replace(" TZH:TZM", ""), "dm", &zoned).is_err());
    assert!(parse_rows(tz, "dm", &time).is_err());
    assert!(parse_rows(sql, "dm", &[field("timestamp with local time zone")]).is_ok());
    assert!(parse_rows(&sql.replace("123456789", "1234567890"), "dm", &time).is_err());
    let vector = [field("vector")];
    let sql = "INSERT INTO t(v) VALUES(STRING_TO_VECTOR('[1.25, -2.34e+2]'))";
    assert_eq!(
        parse_rows(sql, "mysql", &vector)?[0]["v"].as_deref(),
        Some("[1.25, -2.34e+2]")
    );
    assert!(parse_rows(&sql.replace("1.25", "ABS(2)"), "mysql", &vector).is_err());
    assert!(parse_rows(&sql.replace("STRING_TO_VECTOR", "CONCAT"), "mysql", &vector).is_err());
    Ok(())
}
#[test]
fn typed_transfer_sql_and_jsonl_preserve_wire_values() -> Result<()> {
    for (driver, ty, value) in [
        ("postgres", "bit", "001000010"),
        ("postgres", "varbit", ""),
        ("postgres", "bytea", r"\x000aff"),
        ("postgres", "_int4", "[0:2]={12,NULL,42}"),
        (
            "postgres",
            "timestamptz",
            "2026-01-01 00:00:00.123456+05:30",
        ),
        (
            "mysql",
            "bit",
            "1111111111111111111111111111111111111111111111111111111111111111",
        ),
        ("mysql", "varbinary", "000AFF"),
        (
            "mysql",
            "geometry",
            "4326:0101000000000000000000F03F0000000000000040",
        ),
        ("mysql", "vector", "[1.0, -2.376, 0.0]"),
        ("mysql", "time", "-838:59:59.000000"),
        ("dm", "raw", "00FF"),
        ("dm", "datetime", "2024-01-02 11:22:33.123456789"),
        ("dm", "number", "123456789012345678901234567890.12345678"),
        (
            "dm",
            "datetime with time zone",
            "2026-01-02 03:04:05.123456789 +05:30",
        ),
    ] {
        let fields = [Field {
            name: "v".into(),
            ty: ty.into(),
            generated: false,
            nullable: true,
        }];
        for json in [false, true] {
            let dialect = match driver {
                "mysql" => Dialect::Mysql,
                "postgres" => Dialect::Postgres,
                _ => Dialect::Dm,
            };
            let mut encoder =
                Encoder::new(&fields, json, dialect, "INSERT INTO tab (\"v\") VALUES (")?;
            let s = std::str::from_utf8(encoder.row(|_| Ok(Some(value)))?).map_err(|_| FORMAT)?;
            let mut row = if json {
                decode(s)?
            } else {
                let sql = if driver == "mysql" {
                    s.replace('"', "\u{60}")
                } else {
                    s.into()
                };
                parse_rows(&sql, driver, &fields)?.pop().ok_or(FORMAT)?
            };
            if json && driver == "mysql" && ty == "bit" {
                row.insert(
                    "v".into(),
                    Some(wire::json_bits(row["v"].as_deref().ok_or(FORMAT)?)?),
                );
            }
            assert_eq!(row["v"].as_deref(), Some(value), "{driver} {ty} {json}");
        }
    }
    assert!(decode(r#"{"v":{"a":[1234567890123456789012.0001]}}"#).is_err());
    let fields = [Field {
        name: "v".into(),
        ty: "bit".into(),
        generated: false,
        nullable: true,
    }];
    assert_eq!(
        parse_rows("INSERT INTO t(v) VALUES (X'81')", "mysql", &fields)?[0]["v"].as_deref(),
        Some("10000001")
    );
    for bad in ["B'102'", "B''", "X'1'", "B'1' + 1"] {
        assert!(
            parse_rows(
                &format!("INSERT INTO t(v) VALUES ({bad})"),
                "mysql",
                &fields
            )
            .is_err()
        );
    }
    Ok(())
}

#[test]
fn dm_literals_preserve_precision_and_do_not_run_expressions() -> Result<()> {
    let cols = [
        ("ID", "bigint"),
        ("name", "varchar"),
        ("d", "date"),
        ("T", "timestamp"),
        ("B", "blob"),
    ]
    .map(|(name, ty)| Field {
        name: name.into(),
        ty: ty.into(),
        nullable: true,
        generated: false,
    });
    let sql = r#"INSERT INTO "Demo"."T" (id, "name", "d", T, B)
        VALUES (9007199254740993, 'a''b;\n中文', DATE '2026-12-20', TIMESTAMP '2026-12-21 12:23:24.123456', HEXTORAW('00FF'));"#;
    let rows = parse_rows(sql, "dm", &cols)?;
    assert_eq!(rows[0]["ID"].as_deref(), Some("9007199254740993"));
    assert_eq!(rows[0]["name"].as_deref(), Some(r"a'b;\n中文"));
    assert_eq!(rows[0]["T"].as_deref(), Some("2026-12-21 12:23:24.123456"));
    assert_eq!(rows[0]["B"].as_deref(), Some("00FF"));
    for bad in [
        sql.replace("00FF", "00GH"),
        sql.replace("00FF", "ABC"),
        sql.replace("HEXTORAW", "LENGTH"),
        format!("{sql} COMMIT;"),
    ] {
        assert!(parse_rows(&bad, "dm", &cols).is_err());
    }
    Ok(())
}

#[test]
fn dm_identity_markers_are_table_scoped() -> Result<()> {
    let mut p = Profile::new("dm");
    p.name = "fixture".into();
    p.user = "demo".into();
    p.host = "127.0.0.1".into();
    p.protect = false;
    p.database = "DEMO".into();
    let wrapped = "SET IDENTITY_INSERT demo.t ON; INSERT INTO demo.t (ID, X) VALUES (41, 'a''b;'); SET IDENTITY_INSERT demo.t OFF;";
    let (table, sql) = interactive(&p, wrapped)?;
    assert_eq!(table.name, "T");
    assert_eq!(
        sql.trim(),
        "INSERT INTO demo.t (ID, X) VALUES (41, 'a''b;');"
    );
    for bad in [
        wrapped.replace("demo.t ON", "other.t ON"),
        wrapped.replace("demo.t OFF", "demo.x OFF"),
        wrapped.replace("INTO demo.t", "INTO demo.x"),
        wrapped.replace(" ON;", " OFF;"),
        wrapped.replace("; SET IDENTITY_INSERT demo.t OFF;", ";"),
        format!("{wrapped} DELETE FROM demo.t;"),
    ] {
        assert!(target(&p, &bad).is_err());
    }
    let plan = Plan::new(Action::Import, None);
    let mut identity = Identity::default();
    let mut tok = Tokens::new(
        "SET IDENTITY_INSERT demo.t ON; SET IDENTITY_INSERT demo.x OFF;",
        "dm",
    );
    assert!(identity.marker(&mut tok, &p, &plan)?);
    assert!(identity.check(None).is_err());
    assert!(identity.marker(&mut tok, &p, &plan).is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "Isolated DM8 only, uses a new temporary schema"]
async fn dm_loopback_script_roundtrip() -> Result<()> {
    let path = std::env::var_os("FDSHELL_DM35").ok_or(INVALID)?;
    let pass = zeroize::Zeroizing::new(std::fs::read_to_string(path).map_err(|_| INVALID)?);
    let mut p = Profile::new("dm");
    p.name = "dm-transfer-lab".into();
    p.host = "127.0.0.1".into();
    p.port = 25236;
    p.user = "SYSDBA".into();
    p.database = p.user.clone();
    p.tls = false;
    p.protect = false;
    let mut c = dm::Session::open(&p, pass.trim()).await?;
    p.set_password(pass.trim())?;
    let name = format!("FDS_TRANSFER_{}", std::process::id());
    p.database.clone_from(&name);
    let path = std::env::temp_dir().join(format!("{name}.sql"));
    c.exec(&format!("CREATE SCHEMA {name} AUTHORIZATION SYSDBA"), &[])
        .await?;
    let mut written = false;
    let result: Result<()> = async {
        let t = Table {
            schema: name.clone(),
            name: "items".into(),
            base: true,
            comment: String::new(),
        };
        let table = source(&t, true)?;
        let create = format!(
            "CREATE TABLE {table} (ID BIGINT IDENTITY(1,1) NOT NULL, \
            NOTE VARCHAR(80), D DATE, TS TIMESTAMP(3), PAYLOAD VARBINARY(20), NS TIMESTAMP(9), \
            TZ TIMESTAMP(9) WITH TIME ZONE, LT TIMESTAMP(9) WITH LOCAL TIME ZONE, \
            NOT CLUSTER PRIMARY KEY(ID))"
        );
        c.exec(&create, &[]).await?;
        let sql = format!(
            "INSERT INTO {table} (ID,NOTE,D,TS,PAYLOAD,NS,TZ,LT) \
            VALUES (42, 'a''b;\n中文',DATE '2026-12-20', \
            TIMESTAMP '2026-12-20 12:34:56.123',HEXTORAW('00FF'), \
            TO_TIMESTAMP('2026-12-20 12:34:56.123456789','YYYY-MM-DD HH24:MI:SS.FF9'), \
            TO_TIMESTAMP_TZ('2026-12-20 12:34:56.123456789 +05:30','YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM'), \
            TO_TIMESTAMP('2026-12-20 12:34:56.123456789','YYYY-MM-DD HH24:MI:SS.FF9'));"
        );
        let sql =
            format!("SET IDENTITY_INSERT {table} ON;\n{sql}\nSET IDENTITY_INSERT {table} OFF;");
        if submit(&p, &sql).await? != 1 {
            return Err(FORMAT);
        }
        let mut out = Plan::new(Action::Export, Some(t));
        out.mode = 2;
        out.path = Some(path.clone());
        let n = execute(&p, &out).await?;
        written = true;
        if n != 1 {
            return Err(FORMAT);
        }
        c.exec(&format!("DROP TABLE {table}"), &[]).await?;
        let mut load = Plan::new(Action::Import, None);
        load.with_ddl = true;
        load.path = Some(path.clone());
        if execute(&p, &load).await? != 1 {
            return Err(FORMAT);
        }
        let verify = format!(
            "SELECT NOTE,TZ,LT FROM {table} WHERE ID=42 AND D=DATE '2026-12-20' \
            AND TS=TIMESTAMP '2026-12-20 12:34:56.123' AND PAYLOAD=HEXTORAW('00FF') \
            AND NS=TO_TIMESTAMP('2026-12-20 12:34:56.123456789','YYYY-MM-DD HH24:MI:SS.FF9')"
        );
        let rows = c.rows(&verify, &[]).await?;
        if rows.len() != 1 || dm::at(&rows[0], 0) != "a'b;\n中文"
            || dm::at(&rows[0], 1) != "2026-12-20 12:34:56.123456789 +05:30"
            || dm::at(&rows[0], 2) != "2026-12-20 12:34:56.123456789" {
            return Err(FORMAT);
        }
        Ok(())
    }
    .await;
    if written {
        let _ = std::fs::remove_file(path);
    }
    c.exec(&format!("DROP SCHEMA {name} CASCADE"), &[]).await?;
    result
}
