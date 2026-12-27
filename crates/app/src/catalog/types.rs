//! Built-in catalog names, never free-form SQL. Preserve server wire values.
pub(crate) fn pg_builtin(ty: &str) -> bool {
    // PostgreSQL uses _typename for arrays, regardless of the dimensions.
    matches!(
        ty.strip_prefix('_').unwrap_or(ty),
        "int2"
            | "int4"
            | "int8"
            | "numeric"
            | "float4"
            | "float8"
            | "money"
            | "bool"
            | "text"
            | "varchar"
            | "bpchar"
            | "name"
            | "bytea"
            | "bit"
            | "varbit"
            | "date"
            | "time"
            | "timetz"
            | "timestamp"
            | "timestamptz"
            | "interval"
            | "point"
            | "line"
            | "lseg"
            | "box"
            | "path"
            | "polygon"
            | "circle"
            | "inet"
            | "cidr"
            | "macaddr"
            | "macaddr8"
            | "tsvector"
            | "tsquery"
            | "xml"
            | "json"
            | "jsonb"
            | "jsonpath"
            | "uuid"
            | "pg_snapshot"
            | "txid_snapshot"
            | "regclass"
            | "regcollation"
            | "regconfig"
            | "regdictionary"
            | "regnamespace"
            | "regoper"
            | "regoperator"
            | "regproc"
            | "regprocedure"
            | "regrole"
            | "regtype"
            | "pg_lsn"
            | "oid"
            | "xid"
            | "xid8"
            | "cid"
            | "tid"
            | "int4range"
            | "int8range"
            | "numrange"
            | "tsrange"
            | "tstzrange"
            | "daterange"
            | "int4multirange"
            | "int8multirange"
            | "nummultirange"
            | "tsmultirange"
            | "tstzmultirange"
            | "datemultirange"
    )
}
/// PostgreSQL normalizes e.g. an INET host to a full-length network.
/// Only ask for equivalence on known builtins. Never coerce a reduced
/// precision or compare an arbitrary column type as SQL syntax.
pub(super) fn canonical(ty: &str, pg: bool) -> Option<String> {
    if !pg {
        return (ty == "json")
            .then(|| "SELECT CAST(CAST(? AS JSON) AS CHAR CHARACTER SET utf8mb4)".into());
    }
    let builtin = ty.strip_prefix('_').unwrap_or(ty);
    if !pg_builtin(ty)
        || !matches!(
            builtin,
            "jsonb"
                | "jsonpath"
                | "inet"
                | "cidr"
                | "macaddr"
                | "macaddr8"
                | "uuid"
                | "pg_lsn"
                | "tsvector"
                | "tsquery"
                | "int4range"
                | "int8range"
                | "numrange"
                | "daterange"
                | "int4multirange"
                | "int8multirange"
                | "nummultirange"
                | "datemultirange"
                | "point"
                | "line"
                | "lseg"
                | "polygon"
                | "circle"
                | "path"
                | "box"
                | "money"
                | "timestamptz"
                | "timetz"
                | "interval"
                | "int2"
                | "int4"
                | "int8"
                | "numeric"
                | "bool"
                | "text"
                | "varchar"
        )
    {
        return None;
    }
    if ty == "money"
        || ty.starts_with('_') && matches!(builtin, "timetz" | "timestamptz" | "interval" | "money")
    {
        return None;
    }
    Some(format!(
        "SELECT ($1::text)::pg_catalog.{ty}::pg_catalog.text"
    ))
}

// Explicitly quote each catalog identifier. Never take a type expression
// from an import file, a UI field or a struct reconstructed from clipboard SQL.
pub(super) fn named(ty: &str) -> Option<String> {
    let (schema, name) = ty.split_once('.')?;
    if schema.starts_with("pg_") || schema == "information_schema" || name.contains('.') {
        return None;
    }
    Some(format!(
        "{}.{}",
        super::ident(schema, true).ok()?,
        super::ident(name, true).ok()?
    ))
}
pub(super) fn filter_cast(ty: &str) -> super::Result<String> {
    if pg_builtin(ty) {
        Ok(if ty == "bit" { "varbit" } else { ty }.to_owned())
    } else {
        named(ty).ok_or(super::UNSUPPORTED)
    }
}

pub(super) fn mysql_builtin(ty: &str) -> bool {
    matches!(
        ty,
        "tinyint"
            | "smallint"
            | "mediumint"
            | "int"
            | "bigint"
            | "decimal"
            | "double"
            | "float"
            | "date"
            | "datetime"
            | "timestamp"
            | "time"
            | "year"
            | "char"
            | "varchar"
            | "text"
            | "tinytext"
            | "mediumtext"
            | "longtext"
            | "json"
            | "enum"
            | "set"
            | "bit"
            | "vector"
    ) || mysql_bytes(ty)
        || mysql_geometry(ty)
}
pub(super) fn mysql_bytes(ty: &str) -> bool {
    matches!(
        ty,
        "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob"
    )
}
pub(super) fn mysql_geometry(ty: &str) -> bool {
    matches!(
        ty,
        "geometry"
            | "point"
            | "linestring"
            | "polygon"
            | "multipoint"
            | "multilinestring"
            | "multipolygon"
            | "geometrycollection"
            | "geomcollection"
    )
}
pub(super) fn mysql_text(id: &str, ty: &str) -> String {
    let inner = match ty {
        "bit" => format!("BIN({id})"),
        "vector" => format!("VECTOR_TO_STRING({id})"),
        t if mysql_bytes(t) => format!("HEX({id})"),
        t if mysql_geometry(t) => format!("CONCAT(ST_SRID({id}),':',HEX(ST_AsWKB({id})))"),
        _ => return format!("CAST({id} AS CHAR CHARACTER SET utf8mb4)"),
    };
    format!("CAST({inner} AS CHAR CHARACTER SET utf8mb4)")
}

pub(super) fn valid_hex(s: &str) -> bool {
    s.len().is_multiple_of(2) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// Limit comparison to exact decimal padding. Never accept truncation, a
// different instant, changed sign or a suffix that is part of the time zone.
pub(super) fn same_value(ty: &str, left: Option<&str>, right: Option<&str>) -> bool {
    if left == right {
        return true;
    }
    let (Some(a), Some(b)) = (left, right) else {
        return false;
    };
    match ty {
        "numeric" | "decimal" | "time" | "timestamp" | "datetime" | "timetz" | "timestamptz" => {
            unpad(a) == unpad(b)
        }
        "bool" => matches!((a, b), ("true", "t" | "1") | ("false", "f" | "0")),
        "bytea" | "uuid" => a.eq_ignore_ascii_case(b),
        t if mysql_bytes(t) || mysql_geometry(t) => a.eq_ignore_ascii_case(b),
        "bit" => {
            a.trim_start_matches('0') == b.trim_start_matches('0')
                && !b.is_empty()
                && b.bytes().all(|c| matches!(c, b'0' | b'1'))
        }
        _ => false,
    }
}
fn unpad(s: &str) -> (&str, &str) {
    let (v, zone) = if s.contains(':') {
        let start = s.find(':').unwrap_or(0);
        s[start..]
            .find(['+', '-'])
            .map(|i| s.split_at(start + i))
            .unwrap_or((s, ""))
    } else {
        (s, "")
    };
    let v = if let Some((_, frac)) = v.split_once('.')
        && !frac.is_empty()
        && frac.bytes().all(|c| c.is_ascii_digit())
    {
        v.trim_end_matches('0').trim_end_matches('.')
    } else {
        v
    };
    let zone = if zone.len() == 6
        && zone.ends_with(":00")
        && zone.as_bytes()[1..3].iter().all(u8::is_ascii_digit)
    {
        &zone[..3]
    } else {
        zone
    };
    (v, zone)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn types_and_canonical_values() {
        for t in [
            "_numeric",
            "_int4",
            "varbit",
            "box",
            "interval",
            "bytea",
            "tstzmultirange",
            "macaddr8",
            "jsonpath",
        ] {
            assert!(pg_builtin(t))
        }
        for t in [
            "__int4",
            "text[]",
            "my_enum",
            "int4) --",
            "pg_catalog.text",
            "_",
        ] {
            assert!(!pg_builtin(t))
        }
        for (t, a, b, ok) in [
            ("timestamp", "12:11:10.000", "12:11:10", true),
            ("timestamptz", "12:11:10.1+00", "12:11:10.100+00:00", true),
            ("timetz", "12:11:10.100+08", "12:11:10.100+00", false),
            ("numeric", "9007199254740993.00", "9007199254740993", true),
            ("decimal", "10.00", "10.001", false),
            ("varchar", "1.0", "1", false),
            ("bit", "101", "00101", true),
            ("bytea", r"\xFFFF", r"\xffff", true),
        ] {
            assert_eq!(same_value(t, Some(a), Some(b)), ok)
        }
        assert!(!same_value("text", None, Some("")));
        assert_eq!(named("sales.Level").as_deref(), Some("\"sales\".\"Level\""));
        assert!(named("pg_catalog.fake").is_none() && named("public.one.sql").is_none());
    }
}
