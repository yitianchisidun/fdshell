//! Canonical transfer values on short-lived, job-owned connections.
use super::*;

pub(in crate::catalog::manage) async fn configure(link: &mut Link, write: bool) -> Result<()> {
    match link {
        Link::Pg(c) => {
            sqlx::raw_sql("SET TIME ZONE 'UTC'; SET DateStyle TO ISO, YMD; SET IntervalStyle TO postgres; SET bytea_output TO hex; SET extra_float_digits TO 3")
                .execute(c).await.map_err(failure)?;
        }
        Link::My(c) => {
            let sql = if write {
                "SET SESSION time_zone = '+00:00', SESSION sql_mode = CONCAT_WS(',',NULLIF(@@SESSION.sql_mode,''),'STRICT_ALL_TABLES,NO_AUTO_VALUE_ON_ZERO,NO_ZERO_DATE,NO_ZERO_IN_DATE')"
            } else {
                "SET SESSION time_zone = '+00:00'"
            };
            sqlx::raw_sql(sql).execute(c).await.map_err(failure)?;
        }
        Link::Dm(_) => {}
    }
    Ok(())
}

pub(in crate::catalog::manage) fn valid_bits(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0' | b'1'))
}

pub(super) fn json_bits(s: &str) -> Result<String> {
    if let Some(bits) = s.strip_prefix("b'").and_then(|s| s.strip_suffix('\'')) {
        return ((1..=64).contains(&bits.len()) && valid_bits(bits))
            .then(|| bits.to_owned())
            .ok_or(FORMAT);
    }
    if s.len() > 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(FORMAT);
    }
    let n = u64::from_str_radix(s, 16).map_err(|_| FORMAT)?;
    Ok(format!("{n:b}"))
}

pub(in crate::catalog::manage) fn has_offset(s: &str) -> bool {
    s.split_once(':')
        .is_some_and(|(_, tail)| tail.contains(['+', '-']) || tail.ends_with('Z'))
}

pub(super) fn validate_dm(ty: &str, value: &str) -> Result<()> {
    if dm::binary(ty) && !valid_hex(value) {
        return Err("二进制字段请输入十六进制。");
    }
    if ty.ends_with("with time zone") && !has_offset(value) {
        return Err(FORMAT);
    }
    Ok(())
}

pub(super) fn dm_nanos(ty: &str, value: &str) -> Result<Option<(bool, usize)>> {
    let zoned = match ty {
        "timestamp"
        | "datetime"
        | "datetime2"
        | "timestamp with local time zone"
        | "datetime with local time zone" => false,
        "timestamp with time zone" | "datetime with time zone" => true,
        _ => return Ok(None),
    };
    let Some((clock, tail)) = value.split_once('.') else {
        return Ok(None);
    };
    let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
    if digits <= 6 {
        return Ok(None);
    }
    let suffix = &tail[digits..];
    let shape = |s: &str, mask: &str| {
        s.len() == mask.len()
            && s.bytes().zip(mask.bytes()).all(|(c, m)| {
                if m == b'#' {
                    c.is_ascii_digit()
                } else {
                    c == m
                }
            })
    };
    if digits > 9
        || !shape(clock, "####-##-## ##:##:##")
        || if zoned {
            !shape(suffix, " +##:##") && !shape(suffix, " -##:##")
        } else {
            !suffix.is_empty()
        }
    {
        return Err(FORMAT);
    }
    Ok(Some((zoned, digits)))
}

pub(in crate::catalog) fn geometry(value: &str) -> Result<(u32, &str)> {
    let (srid, wkb) = value.split_once(':').ok_or(FORMAT)?;
    if !srid.bytes().all(|v| v.is_ascii_digit()) || wkb.len() < 10 || !valid_hex(wkb) {
        return Err(FORMAT);
    }
    Ok((srid.parse().map_err(|_| FORMAT)?, wkb))
}

pub(in crate::catalog) fn parameter(
    ty: &str,
    pg: bool,
    value: Option<String>,
    args: &mut Vec<Option<String>>,
) -> Result<String> {
    let v = value.as_deref();
    if let Some(s) = v {
        precision::integer(ty, s)?;
    }
    if pg {
        if !pg_builtin(ty) {
            let cast = crate::catalog::types::named(ty).ok_or(FORMAT)?;
            args.push(value);
            return Ok(format!("(${}::text)::{cast}", args.len()));
        }
        if ty == "bytea" && v.is_some_and(|s| !s.strip_prefix(r"\x").is_some_and(valid_hex)) {
            return Err("二进制字段请输入十六进制。");
        }
        if matches!(ty, "bit" | "varbit") && v.is_some_and(|s| !valid_bits(s)) {
            return Err(FORMAT);
        }
        // An explicit cast to BIT defaults to a single bit and can truncate.
        let cast = if ty == "bit" { "varbit" } else { ty };
        args.push(value);
        return Ok(format!("(${}::text)::pg_catalog.{cast}", args.len()));
    }
    if mysql_geometry(ty) {
        match v {
            Some(s) => {
                let (srid, wkb) = geometry(s)?;
                args.extend([Some(wkb.into()), Some(srid.to_string())]);
            }
            None => args.extend([None, None]),
        }
        return Ok("ST_GeomFromWKB(UNHEX(?),CAST(? AS UNSIGNED))".into());
    }
    let sql = if ty == "bit" {
        if v.is_some_and(|s| !(1..=64).contains(&s.len()) || !valid_bits(s)) {
            return Err(FORMAT);
        }
        "CAST(CONV(?,2,10) AS UNSIGNED)"
    } else if mysql_bytes(ty) {
        if v.is_some_and(|s| !valid_hex(s)) {
            return Err("二进制字段请输入十六进制。");
        }
        "UNHEX(?)"
    } else if ty == "vector" {
        "STRING_TO_VECTOR(?)"
    } else {
        "?"
    };
    args.push(value);
    Ok(sql.into())
}

#[test]
fn typed_parameters_reject_invalid_bytes_before_binding() -> Result<()> {
    assert_eq!(json_bits("11")?, "10001");
    assert_eq!(json_bits("b'11'")?, "11");
    let mut args = vec![];
    for (ty, pg, bad) in [
        ("bytea", true, "AA"),
        ("bytea", true, r"\xA"),
        ("bytea", true, r"\xGG"),
        ("bit", true, "1012"),
        ("bit", false, "3"),
        ("bit", false, ""),
        ("blob", false, "FF1"),
        ("point", false, "4326:GG"),
        ("geometry", false, "4294967296:0101000000"),
        ("_int4;drop", true, "{1}"),
    ] {
        assert!(parameter(ty, pg, Some(bad.into()), &mut args).is_err());
    }
    assert!(parameter("bit", false, Some("1".repeat(65)), &mut args).is_err());
    assert!(args.is_empty());
    let sql = parameter("bit", true, Some("000001".into()), &mut args)?;
    assert!(sql.ends_with("::pg_catalog.varbit"));
    let sql = parameter("_int4", true, Some("{1,2}".into()), &mut args)?;
    assert!(sql.ends_with("::pg_catalog._int4"));
    assert_eq!(
        parameter("bit", false, Some("1".repeat(64)), &mut args)?,
        "CAST(CONV(?,2,10) AS UNSIGNED)"
    );
    assert_eq!(
        parameter("blob", false, Some("00FF".into()), &mut args)?,
        "UNHEX(?)"
    );
    let sql = parameter(
        "point",
        false,
        Some("4326:0101000000000000000000F03F0000000000000040".into()),
        &mut args,
    )?;
    assert_eq!(sql.matches('?').count(), 2);
    assert_eq!(args[5].as_deref(), Some("4326"));
    assert!(has_offset("2026-05-01 11:45:32+05:30"));
    assert!(!has_offset("2026-05-01 11:45:32"));
    Ok(())
}
