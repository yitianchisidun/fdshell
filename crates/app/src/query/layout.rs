//! Whitespace-only layout, independent of query planning and connection state.
const UNCLOSED: &str = "引号或注释未闭合，已保留原文。";
pub(crate) fn span(text: &str, pg: bool) -> Result<usize, &'static str> {
    scan_span(text, if pg { "postgres" } else { "mysql" })
}
pub(crate) fn scan_span(text: &str, driver: &str) -> Result<usize, &'static str> {
    let bytes = text.as_bytes();
    let first = *bytes.first().ok_or(UNCLOSED)?;
    let pg = driver == "postgres";
    if text.starts_with("--") || (driver == "mysql" && first == b'#') {
        return Ok(text.find('\n').map_or(bytes.len(), |i| i + 1));
    }
    if text.starts_with("/*") {
        let mut level = 1;
        let mut i = 2;
        while i < bytes.len() {
            if bytes[i..].starts_with(b"*/") {
                level -= 1;
                i += 2;
                if level == 0 {
                    return Ok(i);
                }
            } else if pg && bytes[i..].starts_with(b"/*") {
                level += 1;
                i += 2;
            } else {
                i += 1;
            }
        }
        return Err(UNCLOSED);
    }
    if pg
        && first == b'$'
        && let Some(end) = text[1..].find('$')
    {
        let tag = &text[..end + 2];
        if tag[1..tag.len() - 1]
            .chars()
            .all(|c| c == '_' || c.is_alphanumeric())
            && !bytes[1].is_ascii_digit()
        {
            return text[tag.len()..]
                .find(tag)
                .map(|i| i + 2 * tag.len())
                .ok_or(UNCLOSED);
        }
    }
    if matches!(first, b'\'' | b'"' | 96) {
        let mut i = 1;
        while i < bytes.len() {
            if bytes[i] == first {
                if bytes.get(i + 1) != Some(&first) {
                    return Ok(i + 1);
                }
                i += 2;
            } else if bytes[i] == b'\\' && driver == "mysql" {
                i += 2;
            } else {
                i += 1;
            }
        }
        return Err(UNCLOSED);
    }
    let word = text
        .chars()
        .take_while(|c| {
            c.is_alphanumeric() || *c == '_' || (driver == "dm" && matches!(c, '$' | '#'))
        })
        .map(char::len_utf8)
        .sum::<usize>();
    Ok(word.max(text.chars().next().map_or(0, char::len_utf8)))
}

#[cfg(test)]
pub fn format(sql: &str, pg: bool, compact: bool) -> Result<String, &'static str> {
    format_for(sql, if pg { "postgres" } else { "mysql" }, compact)
}
pub fn format_for(sql: &str, driver: &str, compact: bool) -> Result<String, &'static str> {
    let pg = driver == "postgres";
    let mut out = String::with_capacity(sql.len());
    let mut rest = sql;
    let mut depth = 0usize;
    let mut width = 0;
    let mut previous = "";
    while !rest.trim_start().is_empty() {
        let trimmed = rest.trim_start();
        let spaces = &rest[..rest.len() - trimmed.len()];
        let (token, tail) = trimmed.split_at(scan_span(trimmed, driver)?);
        let clause = depth == 0
            && [
                "FROM",
                "WHERE",
                "GROUP",
                "HAVING",
                "ORDER",
                "LIMIT",
                "FETCH",
                "RETURNING",
                "VALUES",
                "SET",
                "UNION",
            ]
            .iter()
            .any(|v| token.eq_ignore_ascii_case(v));
        let split = previous == ";"
            || clause && !spaces.is_empty()
            || previous == "," && (depth == 0 || width + token.len() > 86)
            || previous.eq_ignore_ascii_case("VALUES") && token == "(";
        if !out.is_empty() && !out.ends_with('\n') {
            if !compact && split
                || pg
                    && previous.ends_with('\'')
                    && token.starts_with('\'')
                    && spaces.contains('\n')
            {
                out.push('\n');
                width = 0;
                if previous != ";" && !clause {
                    out.push_str("  ");
                    width = 2;
                }
            } else if !spaces.is_empty() || previous == "," {
                out.push(' ');
                width += 1;
            }
        }
        match token {
            "(" => depth += 1,
            ")" => depth = depth.saturating_sub(1),
            _ => {}
        }
        out.push_str(token);
        width += token.len();
        previous = token;
        rest = tail;
    }
    Ok(out)
}
#[test]
fn dm_preserves_dollar_names_hash_and_literal_backslashes() -> Result<(), &'static str> {
    let sql = r#"SELECT a#b, v$session, 'C:\', 'O''Brian' FROM "Sales"."Batch" WHERE id = 3"#;
    let pretty = format_for(sql, "dm", false)?;
    assert!(pretty.contains("v$session,"));
    assert!(pretty.contains("\nFROM \"Sales\".\"Batch\""));
    assert_eq!(format_for(&pretty, "dm", true)?, sql);
    Ok(())
}
#[test]
fn copied_insert_preserves_values_comments_and_dialects() -> Result<(), &'static str> {
    for (sql, pg, keep) in [
        (
            "INSERT INTO t(a,b) VALUES ('Win; x,  y','it''s\\nOK'), (NULL,'a');",
            false,
            "'Win; x,  y'",
        ),
        (
            "INSERT INTO t(a) VALUES ($x$a, b; \n text$x$);",
            true,
            "$x$a, b; \n text$x$",
        ),
        (
            "SELECT a,b FROM t -- unchanged\nWHERE c='ok'",
            true,
            "-- unchanged\nWHERE",
        ),
    ] {
        let formatted = format(sql, pg, false)?;
        assert!(formatted.contains(keep));
        assert_eq!(format(&formatted, pg, false)?, formatted);
        assert!(format(&formatted, pg, true)?.contains(keep));
    }
    assert!(format("INSERT INTO t VALUES ('x)", false, false).is_err());
    Ok(())
}
