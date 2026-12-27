//! DM uses JDBC placeholders and a row lock for read/compare/write on one session.
use super::*;

fn arg<'a>(ty: &str, value: Option<&'a str>) -> Result<(Option<&'a str>, bool)> {
    let hex = dm::binary(&ty.to_ascii_lowercase());
    if let Some(v) = value {
        if v.len() > VALUE_LIMIT {
            return Err(TOO_BIG);
        }
        if hex && (!v.len().is_multiple_of(2) || !v.bytes().all(|b| b.is_ascii_hexdigit())) {
            return Err(REJECTED);
        }
    }
    Ok((value, hex))
}

// Compare significand and power of ten without passing a 38-digit value through f64.
fn number(s: &str) -> Option<(bool, String, i32)> {
    let unsigned = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (mantissa, power) = match unsigned.split_once(['e', 'E']) {
        Some((n, e)) => (n, e.parse::<i32>().ok()?),
        None => (unsigned, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some((false, String::new(), 0));
    }
    let significant = digits.trim_end_matches('0');
    let zeros = digits.len() - significant.len();
    let exponent = power
        .checked_sub(fraction.len() as i32)?
        .checked_add(zeros as i32)?;
    Some((s.starts_with('-'), significant.to_owned(), exponent))
}

// A new row may have no known key to re-read. Prevent JDBC silently rounding
// exact numbers and fractional seconds before sending its INSERT.
fn check_insert(ty: &str, info: &crate::catalog::ColumnInfo, value: &str) -> Result<()> {
    if let Some(digits) = info.time_precision
        && let Some((_, fraction)) = value.split_once('.')
        && fraction
            .bytes()
            .take_while(u8::is_ascii_digit)
            .skip(usize::from(digits))
            .any(|b| b != b'0')
    {
        return Err(REJECTED);
    }
    let scale = match ty {
        "tinyint" | "smallint" | "int" | "integer" | "bigint" => Some(0),
        "dec" | "decimal" | "numeric" | "number" => info
            .declaration
            .strip_suffix(')')
            .and_then(|s| s.split_once(','))
            .and_then(|(_, s)| s.parse::<i32>().ok()),
        _ => None,
    };
    if let Some(scale) = scale {
        let (_, digits, power) = number(value.trim()).ok_or(REJECTED)?;
        if !digits.is_empty() && i64::from(power) + i64::from(scale) < 0 {
            return Err(REJECTED);
        }
    }
    Ok(())
}

// The server compacts JSON. Compare only the whitespace it can discard,
// preserving quoted spaces, escape sequences, duplicate keys and number text.
fn json_bytes(value: &str) -> impl Iterator<Item = u8> {
    let (mut quoted, mut escape) = (false, false);
    value.bytes().filter(move |&b| {
        if escape {
            escape = false;
        } else if b == b'\\' && quoted {
            escape = true;
        } else if b == b'"' {
            quoted = !quoted;
        }
        quoted || !matches!(b, b' ' | b'\t' | b'\n' | b'\r')
    })
}

fn matches_saved(ty: &str, actual: Option<&str>, requested: Option<&str>) -> bool {
    if actual == requested {
        return true;
    }
    let (Some(actual), Some(requested)) = (actual, requested) else {
        return false;
    };
    // A suffix such as +05:30 must not be trimmed as fractional seconds.
    fn unpad(v: &str) -> (&str, &str) {
        let (time, zone) = v
            .rsplit_once(' ')
            .filter(|(_, z)| z.starts_with(['+', '-']))
            .unwrap_or((v, ""));
        if time
            .split_once('.')
            .is_some_and(|(_, f)| f.bytes().all(|b| b.is_ascii_digit()))
        {
            (time.trim_end_matches('0').trim_end_matches('.'), zone)
        } else {
            (time, zone)
        }
    }
    let ty = ty.to_ascii_lowercase();
    match ty.as_str() {
        "timestamp"
        | "datetime"
        | "time"
        | "timestamp with time zone"
        | "time with time zone"
        | "datetime with time zone"
        | "timestamp with local time zone"
        | "datetime with local time zone" => unpad(actual) == unpad(requested),
        "tinyint" | "smallint" | "integer" | "int" | "bigint" | "decimal" | "numeric"
        | "number" | "dec" | "float" | "double precision" | "double" | "real" => {
            number(actual).is_some_and(|a| Some(a) == number(requested))
        }
        "char" | "nchar" => actual.trim_end_matches(' ') == requested.trim_end_matches(' '),
        "json" | "jsonb" => json_bytes(actual).eq(json_bytes(requested)),
        "binary" => actual.get(..requested.len()).is_some_and(|prefix| {
            prefix.eq_ignore_ascii_case(requested)
                && actual[requested.len()..].bytes().all(|b| b == b'0')
        }),
        "bit" | "boolean" | "bool" => {
            let bit = |s: &str| match s.to_ascii_lowercase().as_str() {
                "true" | "1" => Some(true),
                "false" | "0" => Some(false),
                _ => None,
            };
            bit(actual).is_some_and(|a| Some(a) == bit(requested))
        }
        _ => dm::binary(&ty) && actual.eq_ignore_ascii_case(requested),
    }
}

struct Target {
    source: String,
    predicate: String,
    read: String,
}

impl Target {
    fn new(v: &Preview) -> Result<Self> {
        let source = format!(
            "{}.{}",
            ident(&v.table.schema, true)?,
            ident(&v.table.name, true)?
        );
        let predicate =
            v.pk.iter()
                .map(|&i| {
                    let (name, ty) = v.columns.get(i).ok_or(CONFLICT)?;
                    if dm::binary(ty) || v.excluded.get(i) != Some(&false) {
                        return Err(UNSUPPORTED);
                    }
                    Ok(format!("{}=?", ident(name, true)?))
                })
                .collect::<Result<Vec<_>>>()?
                .join(" AND ");
        let projection = v
            .columns
            .iter()
            .zip(&v.excluded)
            .map(|((name, ty), skip)| {
                if *skip {
                    return Ok("'…'".to_owned());
                }
                let id = ident(name, true)?;
                Ok(dm::projection(&id, ty, VALUE_LIMIT + 1))
            })
            .collect::<Result<Vec<_>>>()?
            .join(", ");
        let read = format!("SELECT {projection} FROM {source} WHERE {predicate} FOR UPDATE NOWAIT");
        Ok(Self {
            source,
            predicate,
            read,
        })
    }
    async fn locked(&self, c: &mut dm::Session, keys: &[&str]) -> Result<dm::Values> {
        if keys.is_empty() || keys.iter().any(|s| s.chars().nth(256).is_some()) {
            return Err(INVALID);
        }
        let mut rows = c.rows(&self.read, keys).await?;
        if rows.len() != 1 {
            return Err(CONFLICT);
        }
        rows.pop().ok_or(CONFLICT)
    }
}

async fn apply(
    c: &mut dm::Session,
    table: &Table,
    changes: &[Change],
    expected: Option<&[(String, String)]>,
    delete: Option<&actions::Delete>,
    inserts: Option<&Inserts>,
) -> Result<SavedRows> {
    let fresh = dm::metadata(c, table).await?;
    if fresh.wide || !fresh.table.base || expected.is_some_and(|cols| cols != fresh.columns) {
        return Err(CONFLICT);
    }
    let target = Target::new(&fresh)?;
    if let Some(d) = delete {
        d.key.check_current(&fresh)?;
        let idx = (0..fresh.columns.len())
            .filter(|&i| !fresh.excluded[i])
            .collect::<Vec<_>>();
        if !idx.iter().map(|&i| &fresh.columns[i]).eq(&d.fields) {
            return Err(CONFLICT);
        }
        let sql = format!("DELETE FROM {} WHERE {}", target.source, target.predicate);
        for row in &d.rows {
            let keys = fresh
                .pk
                .iter()
                .map(|i| {
                    let pos = idx.iter().position(|k| k == i).ok_or(INVALID)?;
                    row.get(pos).and_then(Option::as_deref).ok_or(INVALID)
                })
                .collect::<Result<Vec<_>>>()?;
            let old = target.locked(c, &keys).await?;
            // Never treat an abbreviated field as a complete delete guard.
            if row.len() != idx.len()
                || row.iter().zip(&idx).any(|(s, &j)| {
                    s.as_ref().is_some_and(|s| s.chars().nth(256).is_some())
                        || old.get(j) != Some(s)
                })
            {
                return Err(CONFLICT);
            }
            let args = keys
                .into_iter()
                .map(|v| (Some(v), false))
                .collect::<Vec<_>>();
            if c.exec(&sql, &args).await? != 1 {
                return Err(CONFLICT);
            }
        }
    }
    let mut saved = Vec::new();
    for row in changes.chunk_by(|a, b| a.0.row == b.0.row) {
        let first = &row[0].0;
        first.check_current(&fresh)?;
        let keys = first
            .keys
            .iter()
            .map(|(_, _, s)| s.as_str())
            .collect::<Vec<_>>();
        let old = target.locked(c, &keys).await?;
        let mut args = Vec::new();
        let mut assignment = Vec::new();
        for (patch, value) in row {
            patch.check_current(&fresh)?;
            if patch.keys != first.keys || old.get(patch.col) != Some(&patch.old) {
                return Err(CONFLICT);
            }
            assignment.push(format!("{}=?", ident(&patch.field.0, true)?));
            args.push(arg(&patch.field.1, value.as_deref())?);
        }
        args.extend(keys.iter().map(|&s| (Some(s), false)));
        let sql = format!(
            "UPDATE {} SET {} WHERE {}",
            target.source,
            assignment.join(", "),
            target.predicate
        );
        if c.exec(&sql, &args).await? != 1 {
            return Err(CONFLICT);
        }
        let new_keys = first
            .keys
            .iter()
            .map(|(name, _, v)| {
                row.iter()
                    .find(|(p, _)| p.field.0 == *name)
                    .and_then(|(_, s)| s.as_deref())
                    .unwrap_or(v)
            })
            .collect::<Vec<_>>();
        let mut current = target.locked(c, &new_keys).await?;
        for (patch, value) in row {
            if !matches_saved(
                &patch.field.1,
                current.get(patch.col).ok_or(CONFLICT)?.as_deref(),
                value.as_deref(),
            ) {
                return Err(REJECTED);
            }
        }
        if expected.is_some() {
            for value in current.iter_mut().flatten() {
                if let Some((at, _)) = value.char_indices().nth(257) {
                    value.truncate(at);
                }
            }
            saved.push((first.row, current));
        }
    }
    if let Some(batch) = inserts {
        if batch.table != *table || expected.is_none() {
            return Err(CONFLICT);
        }
        for record in &batch.rows {
            let mut args = Vec::new();
            let mut names = Vec::new();
            let mut explicit_identity = false;
            for (name, value) in record {
                let i = fresh
                    .columns
                    .iter()
                    .position(|(n, _)| n == name)
                    .ok_or(CONFLICT)?;
                if fresh.excluded[i] {
                    return Err(UNSUPPORTED);
                }
                let info = fresh.info.get(i).and_then(Option::as_ref).ok_or(CONFLICT)?;
                let automatic = info.automatic;
                if automatic && value.is_none() {
                    continue;
                }
                explicit_identity |= automatic;
                names.push(ident(name, true)?);
                let ty = &fresh.columns[i].1;
                args.push(arg(ty, value.as_deref())?);
                if let Some(v) = value {
                    check_insert(ty, info, v)?;
                }
            }
            let sql = if names.is_empty() {
                let field = fresh
                    .columns
                    .iter()
                    .zip(&fresh.excluded)
                    .enumerate()
                    .find(|(i, (_, skip))| {
                        !**skip
                            && !fresh
                                .info
                                .get(*i)
                                .and_then(Option::as_ref)
                                .is_some_and(|info| info.automatic)
                    })
                    .map(|(_, field)| field)
                    .ok_or(UNSUPPORTED)?;
                format!(
                    "INSERT INTO {} ({}) VALUES (DEFAULT)",
                    target.source,
                    ident(&field.0.0, true)?
                )
            } else {
                format!(
                    "INSERT INTO {} ({}) VALUES ({})",
                    target.source,
                    names.join(", "),
                    vec!["?"; names.len()].join(", ")
                )
            };
            // IDENTITY_INSERT belongs to the connection, not the transaction.
            // Restore it before the next row, even when the INSERT was refused.
            if explicit_identity {
                c.exec(&format!("SET IDENTITY_INSERT {} ON", target.source), &[])
                    .await?;
            }
            let inserted = c.exec(&sql, &args).await;
            if explicit_identity {
                c.exec(&format!("SET IDENTITY_INSERT {} OFF", target.source), &[])
                    .await
                    .map_err(|_| UNKNOWN)?;
            }
            if inserted? != 1 {
                return Err(REJECTED);
            }
        }
    }
    Ok(saved)
}

pub(super) async fn write(
    c: &mut dm::Session,
    table: &Table,
    changes: &[Change],
    expected: Option<&[(String, String)]>,
    delete: Option<&actions::Delete>,
    inserts: Option<&Inserts>,
) -> Result<SavedRows> {
    c.transaction(2).await.map_err(|_| UNKNOWN)?;
    let result = apply(c, table, changes, expected, delete, inserts).await;
    c.transaction(if result.is_ok() { 3 } else { 4 })
        .await
        .map_err(|_| UNKNOWN)?;
    result
}

#[test]
fn compare_jdbc_scalars_without_loss() {
    for (ty, actual, input) in [
        ("BIT", "1", "TRUE"),
        ("binary", "0afe0000", "0AFE"),
        ("NCHAR", "文  ", "文"),
        ("NUMERIC", "0.00000000000000000001", "1E-20"),
        ("DOUBLE PRECISION", "1.0E22", "10e21"),
        (
            "time with time zone",
            "10:00:00.500 +05:30",
            "10:00:00.5 +05:30",
        ),
    ] {
        assert!(matches_saved(ty, Some(actual), Some(input)), "{ty}");
    }
    assert!(!matches_saved("binary", Some("0afe01"), Some("0afe")));
    assert!(!matches_saved(
        "decimal",
        Some("9007199254740993"),
        Some("9007199254740992")
    ));
    assert!(!matches_saved(
        "timestamp",
        Some("2026-01-01 00:00:00.123456789"),
        Some("2026-01-01 00:00:00.123456788")
    ));
    assert!(matches_saved(
        "timestamp",
        Some("2026-01-01 12:00:00.0"),
        Some("2026-01-01 12:00:00")
    ));
    assert!(!matches_saved(
        "decimal",
        Some("100000000000000000.1"),
        Some("100000000000000000.11")
    ));
    assert!(matches_saved("blob", Some("f1aa"), Some("F1AA")));
    assert!(matches_saved(
        "json",
        Some(r#"{"s":"a \" b"}"#),
        Some(r#"{ "s" : "a \" b" }"#)
    ));
    assert!(!matches_saved(
        "json",
        Some(r#"["a b"]"#),
        Some(r#"["ab"]"#)
    ));
    assert!(!matches_saved(
        "json",
        Some("[9007199254740993]"),
        Some("[9007199254740992]")
    ));
    assert!(arg("blob", Some("abc")).is_err());
    assert!(arg("varbinary", Some("00'0")).is_err());
    assert_eq!(arg("varbinary", Some("00AB")), Ok((Some("00AB"), true)));
}

#[cfg(test)]
async fn verify_types(link: &mut Link, table: &Table) -> Result<()> {
    let empty = link.preview(table.clone(), Window::first(10), None).await?;
    let record = [
        ("ID", "1"),
        ("Amount", "123456789012345678901.470000000"),
        ("T", "01:02:03.400"),
        ("STAMP", "2024-02-29 11:22:33.123456789"),
        ("TZ", "2024-02-29 11:22:33.340001234 -07:00"),
        ("LOCAL_TS", "2024-02-29 11:22:33.341234567"),
        ("FLAG", "1"),
        ("RN", "0afe"),
        ("FIX", "0afe"),
        ("BYTES_VAL", "00ff00"),
        ("PIC", "00ff00"),
        ("NOTE", "中文"),
        ("DOC", r#"{"key":123}"#),
        ("SPAN", "INTERVAL '0012-03' YEAR(4) TO MONTH"),
        (
            "DAYS_VAL",
            "INTERVAL '003 11:22:33.1234' DAY(3) TO SECOND(4)",
        ),
        ("SIGNED_VAL", "-9223372036854775808"),
        ("NUM", "0.00000000000000000001"),
    ];
    for (i, (name, _)) in record.iter().enumerate() {
        assert_eq!(empty.columns[i].0, *name);
        assert!(!empty.excluded[i], "{name}");
    }
    for (i, ty) in [
        (1, "NUMBER(32,9)"),
        (2, "TIME(3)"),
        (3, "DATETIME(9)"),
        (5, "TIMESTAMP(9) WITH LOCAL TIME ZONE"),
        (8, "BINARY(4)"),
        (12, "JSON"),
        (13, "INTERVAL YEAR(4) TO MONTH"),
        (14, "INTERVAL DAY(3) TO SECOND(4)"),
        (16, "DEC(38,20)"),
    ] {
        assert_eq!(empty.info[i].as_ref().ok_or(INVALID)?.declaration, ty);
    }
    for (i, digits) in [
        (1, None),
        (2, Some(3)),
        (3, Some(9)),
        (4, Some(9)),
        (5, Some(9)),
    ] {
        assert_eq!(
            empty.info[i].as_ref().ok_or(INVALID)?.time_precision,
            digits
        );
    }
    let inserts = Inserts {
        table: table.clone(),
        rows: vec![
            record
                .iter()
                .map(|(k, v)| (k.to_string(), Some(v.to_string())))
                .collect(),
        ],
    };
    write_changes(link, &[], Some(&empty.columns), None, Some(&inserts)).await?;
    let before = link.preview(table.clone(), Window::first(10), None).await?;
    assert_eq!(before.rows.len(), 1);
    for (i, (name, value)) in record.iter().enumerate() {
        assert!(
            matches_saved(&before.columns[i].1, Some(&before.rows[0][i]), Some(value)),
            "{name}: {:?}",
            before.rows[0][i]
        );
    }
    assert!(before.nulls[0][record.len()]);
    let mut changes = Vec::new();
    for (name, value) in [
        ("SIGNED_VAL", "1.50"),
        ("Amount", "1e-10"),
        ("T", "10:20:30.0123"),
        ("STAMP", "2024-02-29 11:22:33.1234567891"),
    ] {
        let invalid = Inserts {
            table: table.clone(),
            rows: vec![
                [
                    ("ID".into(), Some("2".into())),
                    (name.into(), Some(value.into())),
                ]
                .into_iter()
                .collect(),
            ],
        };
        assert_eq!(
            write_changes(link, &[], Some(&before.columns), None, Some(&invalid))
                .await
                .err(),
            Some(REJECTED)
        );
    }
    for (i, text) in [
        (1, "-12.3500"),
        (2, "04:05:06.1"),
        (3, "2024-02-29 11:22:33.987654321"),
        (4, "2024-02-29 11:22:33.345678901 +05:30"),
        (6, "false"),
        (7, "ABCD"),
        (8, "AA"),
        (9, "ABCD"),
        (10, "ABCD"),
        (11, "行"),
        (12, r#"{ "key": 234, "note": "a b" }"#),
        (16, "2e-20"),
    ] {
        changes.push((Patch::new(&before, 0, i)?, Some(text.into())));
    }
    write_changes(link, &changes, Some(&before.columns), None, None).await?;
    let after = link.preview(table.clone(), Window::first(10), None).await?;
    assert_eq!(after.rows[0][3], "2024-02-29 11:22:33.987654321");
    assert_eq!(after.rows[0][9], "abcd");
    let overflow = [(Patch::new(&after, 0, 1)?, Some("0.0000000001".into()))];
    assert!(
        write_changes(link, &overflow, Some(&after.columns), None, None)
            .await
            .is_err()
    );
    let final_page = link.preview(table.clone(), Window::first(10), None).await?;
    assert_eq!(final_page.rows, after.rows);
    // Clipboard literals use a different path from prepared JDBC parameters.
    let insert = final_page.insert_sql_for("dm", 0..1, None)?;
    let delete = actions::Delete::new(&final_page, &[0].into_iter().collect())?;
    write_changes(link, &[], Some(&final_page.columns), Some(&delete), None).await?;
    let Link::Dm(c) = link else {
        return Err(INVALID);
    };
    c.exec(insert.trim_end_matches(';'), &[]).await?;
    let restored = link.preview(table.clone(), Window::first(10), None).await?;
    assert_eq!(restored.rows, final_page.rows);
    assert_eq!(restored.nulls, final_page.nulls);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable DM8 on the dedicated loopback port"]
async fn dm_loopback_type_families() -> Result<()> {
    let p = crate::catalog::loopback_profile("dm")?;
    let mut c = dm::Session::open(&p, &p.password()?).await?;
    let name = format!("FDS_TYPES_{}", std::process::id());
    c.exec(&format!(r#"CREATE TABLE {name} (ID INT PRIMARY KEY,"Amount" NUMBER(32,9),
        T TIME(3), STAMP DATETIME(9), TZ TIMESTAMP(9) WITH TIME ZONE,
        LOCAL_TS TIMESTAMP(9) WITH LOCAL TIME ZONE, FLAG BIT, RN RAW(10), FIX BINARY(4),
        BYTES_VAL BLOB, PIC IMAGE, NOTE NCHAR(6), DOC JSON, SPAN INTERVAL YEAR(4) TO MONTH,
        DAYS_VAL INTERVAL DAY(3) TO SECOND(4), SIGNED_VAL BIGINT, NUM DEC(38,20), OPTIONAL_VAL CLOB)"#), &[]).await?;
    let table = Table {
        schema: p.database,
        name: name.clone(),
        base: true,
        comment: String::new(),
    };
    let mut link = Link::Dm(c);
    let result = verify_types(&mut link, &table).await;
    let Link::Dm(mut c) = link else {
        return Err(INVALID);
    };
    c.exec(&format!("DROP TABLE {name}"), &[]).await?;
    result
}

#[cfg(test)]
async fn verify_edits(link: &mut Link, table: &Table) -> Result<()> {
    let ddl = actions::definition(link, table).await?;
    if !ddl.contains(&table.name) || ddl.ends_with(';') {
        return Err("DM DDL");
    }
    let empty = link.preview(table.clone(), Window::first(10), None).await?;
    let batch = Inserts {
        table: table.clone(),
        rows: vec![
            [
                ("ID".into(), Some("1".into())),
                ("TITLE".into(), Some("O'Brien".into())),
                ("BYTES_VAL".into(), Some("abcd".into())),
            ]
            .into_iter()
            .collect(),
        ],
    };
    write_changes(link, &[], Some(&empty.columns), None, Some(&batch)).await?;
    let before = link.preview(table.clone(), Window::first(10), None).await?;
    if before.rows.len() != 1
        || before.rows[0][1] != "O'Brien"
        || !before.rows[0][2].eq_ignore_ascii_case("abcd")
    {
        return Err("DM inserted value");
    }
    let copy = before.insert_sql_for("dm", 0..1, None)?;
    if !copy.contains("HEXTORAW(") || !copy.contains("'O''Brien'") {
        return Err("DM copy");
    }
    let changes = vec![
        (Patch::new(&before, 0, 0)?, Some("3".into())),
        (Patch::new(&before, 0, 1)?, Some("edited".into())),
        (Patch::new(&before, 0, 2)?, Some("00EF".into())),
    ];
    write_changes(link, &changes, Some(&before.columns), None, None).await?;
    if write_changes(link, &changes, Some(&before.columns), None, None)
        .await
        .is_ok()
    {
        return Err("DM stale key");
    }
    let after = link.preview(table.clone(), Window::first(10), None).await?;
    if after.rows[0][0] != "3" || after.rows[0][1] != "edited" {
        return Err("DM changed key");
    }
    let mut duplicate = batch;
    duplicate.rows[0].insert("ID".into(), Some("3".into()));
    let failed = vec![(Patch::new(&after, 0, 1)?, Some("rollback".into()))];
    if write_changes(link, &failed, Some(&after.columns), None, Some(&duplicate))
        .await
        .is_ok()
    {
        return Err("DM duplicate key");
    }
    let fresh = link.preview(table.clone(), Window::first(10), None).await?;
    if fresh.rows != after.rows {
        return Err("DM rollback");
    }
    let delete = actions::Delete::new(&fresh, &[0].into_iter().collect())?;
    write_changes(link, &[], Some(&fresh.columns), Some(&delete), None).await?;
    if !link
        .preview(table.clone(), Window::first(10), None)
        .await?
        .rows
        .is_empty()
    {
        return Err("DM delete");
    }
    let Link::Dm(c) = link else {
        return Err(INVALID);
    };
    c.exec(copy.trim_end_matches(';'), &[]).await?;
    let restored = link.preview(table.clone(), Window::first(10), None).await?;
    if restored.rows != before.rows {
        return Err("DM copied INSERT differs");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated loopback DM8 and the JDBC bridge"]
async fn dm_loopback_edit_roundtrip() -> Result<()> {
    let path = std::env::var_os("FDSHELL_DM35").ok_or(INVALID)?;
    let pass = zeroize::Zeroizing::new(std::fs::read_to_string(path).map_err(|_| INVALID)?);
    let mut p = Profile::new("dm");
    p.host = "127.0.0.1".into();
    p.port = 25236;
    p.user = "SYSDBA".into();
    p.database = p.user.clone();
    p.tls = false;
    let mut c = dm::Session::open(&p, pass.trim()).await?;
    let name = format!("FDS_EDIT_{}", std::process::id());
    c.exec(
        &format!(
            "CREATE TABLE {name} (ID INT PRIMARY KEY, TITLE VARCHAR(64), BYTES_VAL VARBINARY(16))"
        ),
        &[],
    )
    .await?;
    let table = Table {
        schema: p.database,
        name: name.clone(),
        base: true,
        comment: String::new(),
    };
    let mut link = Link::Dm(c);
    let result = verify_edits(&mut link, &table).await;
    let Link::Dm(mut c) = link else {
        return Err(INVALID);
    };
    c.exec(&format!("DROP TABLE {name}"), &[]).await?;
    result?;
    c.exec(&format!("CREATE TABLE {name} (ID INT IDENTITY(1,1) PRIMARY KEY, TITLE VARCHAR(64) DEFAULT 'empty')"),&[]).await?;
    let result = async {
        let mut preview = dm::metadata(&mut c, &table).await?;
        if !preview.info[0].as_ref().is_some_and(|i| i.automatic) {
            return Err("DM identity metadata");
        }
        let manual = [
            ("ID".into(), Some("10".into())),
            ("TITLE".into(), Some("manual".into())),
        ]
        .into_iter()
        .collect::<std::collections::BTreeMap<String, Option<String>>>();
        let batch = Inserts {
            table: table.clone(),
            rows: vec![
                manual.clone(),
                [("TITLE".into(), Some("generated".into()))]
                    .into_iter()
                    .collect(),
                Default::default(),
            ],
        };
        write(
            &mut c,
            &table,
            &[],
            Some(&preview.columns),
            None,
            Some(&batch),
        )
        .await?;
        let duplicate = Inserts {
            table: table.clone(),
            rows: vec![manual],
        };
        if write(
            &mut c,
            &table,
            &[],
            Some(&preview.columns),
            None,
            Some(&duplicate),
        )
        .await
        .is_ok()
        {
            return Err("DM duplicate identity");
        }
        if c.exec(
            &format!("INSERT INTO {name} (ID,TITLE) VALUES (50,'unexpected')"),
            &[],
        )
        .await
        .is_ok()
        {
            return Err("DM identity setting leaked");
        }
        let rows = c
            .rows(&format!("SELECT ID,TITLE FROM {name} ORDER BY ID"), &[])
            .await?;
        if rows.len() != 3
            || rows[0][0].as_deref() != Some("10")
            || rows[1][1].as_deref() != Some("generated")
            || rows[2][1].as_deref() != Some("empty")
        {
            return Err("DM mixed identity");
        }
        preview.rows = vec![vec!["55".into(), "copied".into()]];
        preview.nulls = vec![vec![false; 2]];
        let copy = preview.insert_sql_for("dm", 0..1, None)?;
        for statement in copy.split_terminator(';') {
            c.exec(statement.trim(), &[]).await?;
        }
        let copied = c
            .rows(&format!("SELECT TITLE FROM {name} WHERE ID=55"), &[])
            .await?;
        if copied.len() != 1 || copied[0][0].as_deref() != Some("copied") {
            return Err("DM copied identity");
        }
        let generated = preview.insert_sql_for("dm", 1..2, None)?;
        if generated.contains("IDENTITY_INSERT") || preview.insert_sql_for("dm", 0..2, None).is_ok()
        {
            return Err("DM generated identity copy");
        }
        Ok(())
    }
    .await;
    c.exec(&format!("DROP TABLE {name}"), &[]).await?;
    result
}
