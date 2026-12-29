//! Only generate SQL for projections that map back to a single real table.
use super::{Preview, Result, edit::Editor, ident};
use std::fmt::Write as _;

const NO_TARGET: &str = "结果没有唯一的目标表或字段，无法生成 INSERT。";
const PARTIAL: &str = "包含截断或未读取的字段，请改用完整导出。";

// MySQL before 8.0.19 doesn't accept a UTC offset in a datetime literal.
// Multiplication by a fixed-point decimal keeps all six fractional digits.
pub(super) const UTC_PREFIX: &str =
    "FROM_UNIXTIME(TIMESTAMPDIFF(MICROSECOND, '1970-01-01 00:00:00', '";
pub(super) const UTC_SUFFIX: &str = "') * 0.000001)";

fn quote(out: &mut String, value: &str, pg: bool) {
    if !pg && value.contains(['\\', '\0', '\r', '\n', '\x1a']) {
        // Portable across both MySQL backslash modes.
        out.push_str("CONVERT(X'");
        for b in value.bytes() {
            let _ = write!(out, "{b:02X}");
        }
        out.push_str("' USING utf8mb4)");
    } else {
        if pg && value.contains(['\\', '\r', '\n']) {
            out.push('E');
        }
        out.push('\'');
        for c in value.chars() {
            if pg && matches!(c, '\r' | '\n') {
                out.push_str(if c == '\r' { "\\r" } else { "\\n" });
                continue;
            }
            if matches!(c, '\'' | '\\') {
                out.push(c);
            }
            out.push(c);
        }
        out.push('\'');
    }
}
pub(in crate::catalog) fn literal(
    out: &mut String,
    value: &str,
    driver: &str,
    ty: &str,
) -> Result<()> {
    if driver == "mysql" {
        // The connection reads TIMESTAMP in UTC. A plain datetime spelling
        // would silently change the instant in a non-UTC client. DATETIME
        // is a wall clock and must not receive a zone.
        if ty == "timestamp" && mysql_utc(value) {
            out.push_str(UTC_PREFIX);
            out.push_str(value);
            out.push_str(UTC_SUFFIX);
            return Ok(());
        }
        if super::types::mysql_bytes(ty) {
            if !super::types::valid_hex(value) {
                return Err(super::UNSUPPORTED);
            }
            let _ = write!(out, "X'{value}'");
            return Ok(());
        }
        if ty == "bit" {
            if value.is_empty()
                || value.len() > 64
                || !value.bytes().all(|b| matches!(b, b'0' | b'1'))
            {
                return Err(super::UNSUPPORTED);
            }
            let _ = write!(out, "b'{value}'");
            return Ok(());
        }
        if super::types::mysql_geometry(ty) {
            let (srid, hex) = super::manage::transfer::wire::geometry(value)?;
            let _ = write!(out, "ST_GeomFromWKB(X'{hex}',{srid})");
            return Ok(());
        }
        if ty == "vector" {
            out.push_str("STRING_TO_VECTOR(");
            quote(out, value, false);
            out.push(')');
            return Ok(());
        }
    }
    if driver != "mysql" && value.contains('\0') {
        return Err(super::UNSUPPORTED);
    }
    if driver != "dm" {
        quote(out, value, driver == "postgres");
        return Ok(());
    }
    let base = ty
        .split('(')
        .next()
        .unwrap_or(ty)
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "binary" | "varbinary" | "raw" | "long raw" | "longvarbinary" | "image" | "blob" => {
            if !value.len().is_multiple_of(2) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(super::UNSUPPORTED);
            }
            out.push_str("HEXTORAW('");
            out.push_str(value);
            out.push_str("')");
            return Ok(());
        }
        "integer" | "int" | "tinyint" | "smallint" | "bigint" | "number" | "numeric"
        | "decimal" | "dec" | "float" | "real" | "double" | "double precision" | "bit"
            if value
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'E' | b'e'))
                && value.parse::<f64>().is_ok_and(f64::is_finite) =>
        {
            // Validate grammar, never round the actual DECIMAL through a float.
            out.push_str(value);
            return Ok(());
        }
        "date" if value.len() == 10 => out.push_str("DATE "),
        "timestamp with time zone" | "datetime with time zone"
            if value
                .split_once('.')
                .is_some_and(|(_, s)| s.bytes().take_while(u8::is_ascii_digit).count() > 6) =>
        {
            let _ = write!(
                out,
                "TO_TIMESTAMP_TZ('{}','YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM')",
                value.replace('\'', "''")
            );
            return Ok(());
        }
        "timestamp"
        | "datetime"
        | "timestamp with local time zone"
        | "datetime with local time zone"
            if value.split_once('.').is_some_and(|(_, s)| s.len() > 6) =>
        {
            let _ = write!(
                out,
                "TO_TIMESTAMP('{}','YYYY-MM-DD HH24:MI:SS.FF9')",
                value.replace('\'', "''")
            );
            return Ok(());
        }
        "timestamp" | "datetime" => out.push_str("TIMESTAMP "),
        _ => {}
    }
    out.push('\'');
    out.push_str(&value.replace('\'', "''"));
    out.push('\'');
    Ok(())
}

pub(super) fn mysql_utc(s: &str) -> bool {
    // Also used for pending edits. Never interpolate free-form input.
    let (clock, fraction) = s.split_once('.').unwrap_or((s, ""));
    let mask = b"####-##-## ##:##:##";
    !clock.starts_with("0000")
        && clock.len() == mask.len()
        && clock.bytes().zip(mask).all(|(b, &m)| {
            if m == b'#' {
                b.is_ascii_digit()
            } else {
                b == m
            }
        })
        && (clock.len() == s.len() || (1..=6).contains(&fraction.len()))
        && fraction.bytes().all(|b| b.is_ascii_digit())
}

impl Preview {
    pub fn can_insert_sql(&self) -> bool {
        self.table.base
            && !self.insert_names.is_empty()
            && self.insert_names.len() == self.columns.len()
    }
    #[cfg(test)]
    pub fn insert_sql(
        &self,
        pg: bool,
        rows: impl Iterator<Item = usize>,
        editor: Option<&Editor>,
    ) -> Result<String> {
        self.insert_sql_for(if pg { "postgres" } else { "mysql" }, rows, editor)
    }
    pub fn insert_sql_for(
        &self,
        driver: &str,
        rows: impl Iterator<Item = usize>,
        editor: Option<&Editor>,
    ) -> Result<String> {
        if !matches!(driver, "mysql" | "postgres" | "dm") {
            return Err(super::UNSUPPORTED);
        }
        let pg = driver != "mysql";
        if !self.can_insert_sql() {
            return Err(NO_TARGET);
        }
        if self.wide || self.excluded.contains(&true) {
            return Err(PARTIAL);
        }
        let mut rows = rows.peekable();
        let first = *rows.peek().ok_or("没有可复制的行。")?;
        let identity = self
            .info
            .iter()
            .position(|item| driver == "dm" && item.as_ref().is_some_and(|info| info.automatic));
        let explicit = |r| {
            identity.is_some_and(|i| {
                editor
                    .and_then(|e| e.pending_cell(r, i))
                    .map_or(r < self.rows.len(), |v| v.is_some())
            })
        };
        let set_identity = explicit(first);
        let mut seen = std::collections::HashSet::new();
        let names = self
            .insert_names
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != identity || set_identity)
            .map(|(i, name)| {
                if !seen.insert(name) {
                    return Err(NO_TARGET);
                }
                Ok((i, ident(name, pg)?))
            })
            .collect::<Result<Vec<_>>>()?;
        if names.is_empty() {
            return Err(NO_TARGET);
        }
        let target = format!(
            "{}.{}",
            ident(&self.table.schema, pg)?,
            ident(&self.table.name, pg)?
        );
        let mut out = String::new();
        if set_identity {
            let _ = writeln!(out, "SET IDENTITY_INSERT {target} ON;");
        }
        let cols = names
            .iter()
            .map(|(_, name)| name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let override_id =
            if driver == "postgres" && self.info.iter().flatten().any(|info| info.automatic) {
                " OVERRIDING SYSTEM VALUE"
            } else {
                ""
            };
        let _ = writeln!(out, "INSERT INTO {target} ({cols}){override_id}\nVALUES");
        let mut empty = true;
        for r in rows {
            if explicit(r) != set_identity {
                return Err("请分批复制自动生成和手动指定自增值的行。");
            }
            if !empty {
                out.push_str(",\n");
            }
            empty = false;
            out.push_str("  (");
            for (position, &(c, _)) in names.iter().enumerate() {
                if position != 0 {
                    out.push_str(", ");
                }
                if let Some(change) = editor.and_then(|e| e.pending_cell(r, c)) {
                    match change {
                        Some(v) => literal(&mut out, v, driver, &self.columns[c].1)?,
                        None => out.push_str("NULL"),
                    }
                } else if let Some(row) = self.rows.get(r) {
                    let value = row.get(c).ok_or(PARTIAL)?;
                    if *self
                        .nulls
                        .get(r)
                        .and_then(|values| values.get(c))
                        .ok_or(PARTIAL)?
                    {
                        out.push_str("NULL");
                    } else if value.chars().nth(256).is_some() {
                        return Err(PARTIAL);
                    } else {
                        literal(&mut out, value, driver, &self.columns[c].1)?;
                    }
                } else {
                    out.push_str("DEFAULT");
                }
                if out.len() > 16 * 1024 * 1024 {
                    return Err("内容过大，请分批复制或导出。");
                }
            }
            out.push(')');
        }
        out.push(';');
        if set_identity {
            let _ = write!(out, "\nSET IDENTITY_INSERT {target} OFF;");
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mysql_timestamp_includes_utc_but_datetime_remains_local() -> Result<()> {
        for (ty, value, expected) in [
            (
                "timestamp",
                "2026-02-01 02:03:04",
                "FROM_UNIXTIME(TIMESTAMPDIFF(MICROSECOND, '1970-01-01 00:00:00', '2026-02-01 02:03:04') * 0.000001)",
            ),
            (
                "timestamp",
                "2026-02-01 02:03:04.123456",
                "FROM_UNIXTIME(TIMESTAMPDIFF(MICROSECOND, '1970-01-01 00:00:00', '2026-02-01 02:03:04.123456') * 0.000001)",
            ),
            (
                "datetime",
                "2026-02-01 02:03:04.123456",
                "'2026-02-01 02:03:04.123456'",
            ),
            ("timestamp", "0000-00-00 00:00:00", "'0000-00-00 00:00:00'"),
            (
                "timestamp",
                "2026-02-01 02:03:04+02:00",
                "'2026-02-01 02:03:04+02:00'",
            ),
            ("timestamp", "2026-02-01 02:03:0'", "'2026-02-01 02:03:0'''"),
        ] {
            let mut sql = String::new();
            literal(&mut sql, value, "mysql", ty)?;
            assert_eq!(sql, expected);
        }
        assert!(literal(&mut String::new(), "a\0b", "postgres", "text").is_err());
        Ok(())
    }

    #[test]
    fn dm_sql_keeps_qualified_names_literal_backslashes_and_typed_values() -> Result<()> {
        let mut v = Preview::fixture();
        v.table.name = "A\"B".into();
        v.table.schema = "SALES".into();
        for (i, (ty, value)) in [
            ("NUMBER(38,0)", "97878765432109876543210987654321098765"),
            ("varchar2", "O'Brian\\tmp"),
            ("varbinary", "00FF10"),
            ("date", "2026-12-19"),
            ("datetime", "2026-12-19 11:12:13.123456"),
        ]
        .into_iter()
        .enumerate()
        {
            v.columns[i].1 = ty.into();
            v.rows[0][i] = value.into();
        }
        v.nulls[0][5] = true;
        let s = v.insert_sql_for("dm", 0..1, None)?;
        assert!(s.starts_with(r#"INSERT INTO "SALES"."A""B" ("field_0""#));
        assert!(s.contains(r#"97878765432109876543210987654321098765, 'O''Brian\tmp', HEXTORAW('00FF10'), DATE '2026-12-19', TIMESTAMP '2026-12-19 11:12:13.123456', NULL"#));
        v.rows[0][2] = "0F')".into();
        assert!(v.insert_sql_for("dm", 0..1, None).is_err());
        Ok(())
    }
    #[test]
    fn sql_preserves_aliases_nulls_and_precision() -> Result<()> {
        let mut v = Preview::fixture();
        v.table.name = "a\u{60}b".into();
        v.columns[0].0 = "display".into();
        v.rows[0][0] = "9787876543210987654".into();
        v.rows[0][1] = "O'Brian".into();
        v.rows[0][2] = "NULL".into();
        v.nulls[0][3] = true;
        v.rows[0][4] = "a\\b".into();
        let s = v.insert_sql(false, 0..2, None)?;
        assert!(s.contains("\u{60}a\u{60}\u{60}b\u{60} (\u{60}field_0\u{60}"));
        assert!(s.contains("'9787876543210987654', 'O''Brian', 'NULL', NULL, CONVERT(X'615C62'"));
        assert!(v.insert_sql(true, 0..1, None)?.contains("E'a\\\\b'"));
        v.rows[0][2] = "你".repeat(257);
        assert_eq!(v.insert_sql(true, 0..1, None), Err(PARTIAL));
        v.insert_names.clear();
        assert_eq!(v.insert_sql(true, 0..1, None), Err(NO_TARGET));
        Ok(())
    }
}
