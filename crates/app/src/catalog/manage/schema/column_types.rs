//! Designer choices and type modifiers shared by CREATE, ADD and ALTER.
use super::*;

const INTERVALS: &[&str] = &[
    "INTERVAL YEAR",
    "INTERVAL MONTH",
    "INTERVAL YEAR TO MONTH",
    "INTERVAL DAY",
    "INTERVAL DAY TO HOUR",
    "INTERVAL DAY TO MINUTE",
    "INTERVAL DAY TO SECOND",
    "INTERVAL HOUR",
    "INTERVAL HOUR TO MINUTE",
    "INTERVAL HOUR TO SECOND",
    "INTERVAL MINUTE",
    "INTERVAL MINUTE TO SECOND",
    "INTERVAL SECOND",
];
const COMMON: &[&str] = &[
    "CHAR", "VARCHAR", "DECIMAL", "NUMERIC", "FLOAT", "REAL", "BIT",
];
const MYSQL: &[&str] = &[
    "INT",
    "TINYINT",
    "MEDIUMINT",
    "DOUBLE",
    "DATETIME",
    "YEAR",
    "BINARY",
    "VARBINARY",
    "TINYTEXT",
    "MEDIUMTEXT",
    "LONGTEXT",
    "TINYBLOB",
    "BLOB",
    "MEDIUMBLOB",
    "LONGBLOB",
    "ENUM",
    "SET",
    "GEOMETRY",
    "POINT",
    "LINESTRING",
    "POLYGON",
    "MULTIPOINT",
    "MULTILINESTRING",
    "MULTIPOLYGON",
    "GEOMETRYCOLLECTION",
    "VECTOR",
    "DEC",
    "FIXED",
    "BOOL",
    "DOUBLE PRECISION",
    "CHARACTER",
    "CHARACTER VARYING",
    "GEOMCOLLECTION",
];
const POSTGRES: &[&str] = &[
    "UUID",
    "JSONB",
    "BYTEA",
    "DOUBLE PRECISION",
    "TIMETZ",
    "TIMESTAMPTZ",
    "INTERVAL",
    "XML",
    "INET",
    "CIDR",
    "MACADDR",
    "MACADDR8",
    "MONEY",
    "VARBIT",
    "TSVECTOR",
    "TSQUERY",
    "JSONPATH",
    "POINT",
    "LINE",
    "LSEG",
    "BOX",
    "PATH",
    "POLYGON",
    "CIRCLE",
    "INT4RANGE",
    "INT8RANGE",
    "NUMRANGE",
    "TSRANGE",
    "TSTZRANGE",
    "DATERANGE",
    "INT4MULTIRANGE",
    "INT8MULTIRANGE",
    "NUMMULTIRANGE",
    "TSMULTIRANGE",
    "TSTZMULTIRANGE",
    "DATEMULTIRANGE",
    "SMALLSERIAL",
    "SERIAL",
    "BIGSERIAL",
    "OID",
    "PG_LSN",
    "自定义类型",
    "PG_SNAPSHOT",
    "TXID_SNAPSHOT",
    "REGCLASS",
    "REGCOLLATION",
    "REGCONFIG",
    "REGDICTIONARY",
    "REGNAMESPACE",
    "REGOPER",
    "REGOPERATOR",
    "REGPROC",
    "REGPROCEDURE",
    "REGROLE",
    "REGTYPE",
    "CHARACTER",
    "CHARACTER VARYING",
    "BIT VARYING",
    "TIME WITHOUT TIME ZONE",
    "TIMESTAMP WITHOUT TIME ZONE",
    "TIME WITH TIME ZONE",
    "TIMESTAMP WITH TIME ZONE",
];
pub fn types(pg: bool) -> impl Iterator<Item = &'static str> {
    TYPES
        .iter()
        .chain(COMMON)
        .chain(if pg { POSTGRES } else { MYSQL })
        .chain(if pg { INTERVALS } else { &[] })
        .copied()
}

pub fn dm_types() -> impl Iterator<Item = &'static str> {
    [
        "BIGINT",
        "INTEGER",
        "SMALLINT",
        "VARCHAR(255)",
        "VARCHAR(64)",
        "CLOB",
        "BIT",
        "DECIMAL(18,2)",
        "DATE",
        "TIME",
        "TIMESTAMP",
        "TINYINT",
        "CHAR",
        "VARCHAR",
        "VARCHAR2",
        "NUMBER",
        "NUMERIC",
        "DECIMAL",
        "REAL",
        "DOUBLE",
        "FLOAT",
        "BINARY",
        "VARBINARY",
        "BLOB",
        "TEXT",
        "IMAGE",
        "DATETIME",
        "TIMESTAMP WITH TIME ZONE",
        "INTERVAL YEAR TO MONTH",
        "INTERVAL DAY TO SECOND",
        "自定义类型",
        "TIME WITH TIME ZONE",
        "TIMESTAMP WITH LOCAL TIME ZONE",
        "DATETIME WITH TIME ZONE",
        "CHARACTER",
        "ROWID",
        "DEC",
        "INT",
        "BYTE",
        "PLS_INTEGER",
        "RAW",
        "DOUBLE PRECISION",
        "LONG",
        "LONGVARCHAR",
        "LONGVARBINARY",
        "BFILE",
        "JSON",
        "JSONB",
    ]
    .into_iter()
    .chain(
        INTERVALS
            .iter()
            .copied()
            .filter(|v| !matches!(*v, "INTERVAL YEAR TO MONTH" | "INTERVAL DAY TO SECOND")),
    )
}

pub fn serial(ty: &str) -> bool {
    matches!(ty, "SMALLSERIAL" | "SERIAL" | "BIGSERIAL")
}

pub fn integer(ty: &str) -> bool {
    matches!(
        ty,
        "INT" | "BIGINT" | "INTEGER" | "SMALLINT" | "TINYINT" | "MEDIUMINT"
    )
}

// Only names supplied by the dialect list can enter a statement. Numeric
// parameters are parsed and re-rendered, never spliced in as SQL fragments.
pub struct Parameters {
    pub title: &'static str,
    min: i32,
    max: i32,
    scale: Option<(i32, i32)>,
}

impl Parameters {
    pub fn hint(&self) -> String {
        let mut hint = format!("{}…{}", self.min, self.max);
        if let Some((min, max)) = self.scale {
            hint.push_str(&format!(", {min}…{max}"));
        }
        hint
    }
}

pub fn parameters(driver: &str, choice: &str) -> Option<Parameters> {
    let base = choice.split('(').next()?;
    let head = base.split_whitespace().next()?;
    let (title, min, max, scale) = match (driver, head) {
        ("mysql", "DECIMAL" | "NUMERIC" | "DEC" | "FIXED") => ("精度,小数位", 1, 65, Some((0, 30))),
        ("postgres", "DECIMAL" | "NUMERIC") => ("精度,小数位", 1, 1000, Some((-1000, 1000))),
        ("dm", "DECIMAL" | "NUMERIC" | "NUMBER" | "DEC") => ("精度,小数位", 1, 38, Some((0, 38))),
        ("dm", "DATETIME" | "TIMESTAMP") => ("秒精度", 0, 9, None),
        (_, "TIME" | "TIMESTAMP" | "TIMETZ" | "TIMESTAMPTZ" | "DATETIME") => ("秒精度", 0, 6, None),
        ("dm", "INTERVAL") if base.ends_with("SECOND") => ("精度,小数位", 1, 9, Some((0, 6))),
        ("dm", "INTERVAL") => ("长度", 1, 9, None),
        ("postgres", "INTERVAL") if base == "INTERVAL" || base.ends_with("SECOND") => {
            ("秒精度", 0, 6, None)
        }
        ("mysql", "BIT") => ("长度", 1, 64, None),
        ("mysql", "VECTOR") => ("长度", 1, 16_383, None),
        ("mysql", "CHAR" | "BINARY" | "CHARACTER") if base != "CHARACTER VARYING" => {
            ("长度", 0, 255, None)
        }
        ("mysql", "VARCHAR" | "VARBINARY" | "CHARACTER") => ("长度", 0, 65_535, None),
        ("mysql", "FLOAT") => ("长度", 0, 53, None),
        ("postgres", "FLOAT") => ("长度", 1, 53, None),
        ("postgres", "CHAR" | "VARCHAR" | "CHARACTER") => ("长度", 1, 10_485_760, None),
        ("postgres", "BIT" | "VARBIT") => ("长度", 1, 83_886_080, None),
        ("dm", "FLOAT" | "DOUBLE") => ("长度", 1, 126, None),
        ("dm", "CHAR" | "VARCHAR" | "CHARACTER" | "VARCHAR2" | "BINARY" | "VARBINARY" | "RAW") => {
            ("长度", 1, 32_767, None)
        }
        _ => return None,
    };
    Some(Parameters {
        title,
        min,
        max,
        scale,
    })
}

fn modified(driver: &str, choice: &str, args: &str) -> Result<String> {
    if args.is_empty() {
        if driver == "mysql" && matches!(choice, "VARCHAR" | "CHARACTER VARYING" | "VARBINARY") {
            return Err(INVALID);
        }
        return Ok(choice.into());
    }
    let rule = parameters(driver, choice).ok_or(INVALID)?;
    let base = choice.split('(').next().ok_or(INVALID)?;
    let mut words = args.split_whitespace();
    let first = words.next().ok_or(INVALID)?;
    if driver == "dm"
        && matches!(base, "CHAR" | "VARCHAR" | "VARCHAR2" | "CHARACTER")
        && words.next().is_some_and(|s| s.eq_ignore_ascii_case("CHAR"))
        && words.next().is_none()
    {
        let n = first.parse::<i32>().map_err(|_| INVALID)?;
        if !(rule.min..=rule.max).contains(&n) {
            return Err(INVALID);
        }
        return Ok(format!("{base}({n} CHAR)"));
    }
    let mut parts = args
        .split(',')
        .map(|v| v.trim().parse::<i32>().map_err(|_| INVALID));
    let n = parts.next().ok_or(INVALID)??;
    let scale = parts.next().transpose()?;
    if !(rule.min..=rule.max).contains(&n) || parts.next().is_some() {
        return Err(INVALID);
    }
    if let Some(s) = scale {
        let (min, max) = rule.scale.ok_or(INVALID)?;
        if !(min..=max).contains(&s)
            || (driver != "postgres" && !base.starts_with("INTERVAL ") && s > n)
        {
            return Err(INVALID);
        }
    }
    if driver == "dm"
        && let Some((lead, end)) = base.split_once(" TO ")
    {
        let fraction = scale.map_or_else(String::new, |s| format!("({s})"));
        return Ok(format!("{lead}({n}) TO {end}{fraction}"));
    }
    if base.ends_with(" TIME ZONE") {
        let (ty, zone) = base.split_once(' ').ok_or(INVALID)?;
        return Ok(format!("{ty}({n}) {zone}"));
    }
    Ok(if let Some(s) = scale {
        format!("{base}({n},{s})")
    } else {
        format!("{base}({n})")
    })
}

fn members(base: &str, args: &str) -> Result<String> {
    let limit = if base == "SET" { 64 } else { 65_535 };
    let mut seen = std::collections::HashSet::new();
    let mut sql = format!("{base}(");
    for value in args.lines() {
        if seen.len() == limit
            || value.chars().count() > 255
            || value.ends_with(' ')
            || base == "SET" && value.contains(',')
            || !seen.insert(value)
        {
            return Err(INVALID);
        }
        if seen.len() > 1 {
            sql.push_str(", ");
        }
        sql.push_str(&literal(value, false)?);
    }
    if seen.is_empty() {
        return Err(INVALID);
    }
    sql.push(')');
    Ok(sql)
}

impl Column {
    /// Types accepted by ALTER COLUMN TYPE or MODIFY, excluding serial shorthand.
    pub fn ty(&self, pg: bool) -> Result<String> {
        self.definition(pg, false)
    }

    pub(super) fn definition(&self, pg: bool, creating: bool) -> Result<String> {
        let base = types(pg).nth(self.kind).ok_or(INVALID)?;
        if self.unsigned && (pg || !integer(base))
            || self.array && !pg
            || serial(base) && (!creating || self.array || self.default.is_some() || self.nullable)
            || !pg && base == "VECTOR" && self.primary
        {
            return Err(INVALID);
        }
        let mut ty = match base {
            "自定义类型" => qualified(&self.args, true)?,
            "ENUM" | "SET" => members(base, &self.args)?,
            _ => modified(if pg { "postgres" } else { "mysql" }, base, &self.args)?,
        };
        if self.unsigned {
            ty.push_str(" UNSIGNED");
        }
        if self.array {
            ty.push_str("[]");
        }
        Ok(ty)
    }

    pub fn dm_ty(&self) -> Result<String> {
        let base = dm_types().nth(self.kind).ok_or(INVALID)?;
        if self.unsigned || self.array {
            return Err(INVALID);
        }
        if base == "自定义类型" {
            return qualified(&self.args, true);
        }
        modified("dm", base, &self.args)
    }
}

#[cfg(test)]
mod tests;
