//! Loss-aware type translation. Never interpolate a vendor type string as target SQL.
use super::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Engine {
    Mysql,
    Pg,
    Dm,
}
use Engine::*;
impl Engine {
    pub fn parse(id: &str) -> Result<Self> {
        match id {
            "mysql" => Ok(Mysql),
            "postgres" => Ok(Pg),
            "dm" => Ok(Dm),
            _ => Err(INVALID),
        }
    }
    pub fn quote(self, s: &str) -> Result<String> {
        if match self {
            Pg => s.len() > 63,
            Mysql => s.chars().count() > 64 || s.ends_with(' '),
            Dm => s.len() > 128,
        } {
            return Err("目标标识符超长或不兼容");
        }
        ident(s, self != Mysql)
    }
    pub fn full(self, schema: &str, name: &str) -> Result<String> {
        Ok(format!("{}.{}", self.quote(schema)?, self.quote(name)?))
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Column {
    pub name: String,
    pub raw: String,
    pub size: i32,
    pub scale: i32,
    pub nullable: bool,
    pub key: i32,
    pub generated: bool,
}
pub(super) const INCOMPATIBLE: &str = "存在不兼容的字段类型或精度";
#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub(super) enum Wire {
    Text,
    Number,
    Binary,
    Bits(u8),
    Boolean,
    Date,
    Time,
    Timestamp,
    Instant,
    Zoned,
    Json,
}
pub(super) fn mapping(c: &Column, src: Engine, dst: Engine) -> Result<(String, Wire)> {
    use Wire::*;
    if c.generated {
        return Err("计算列需要手动迁移");
    }
    let (p, s) = (c.size, c.scale);
    let raw = c.raw.to_ascii_lowercase();
    let choose = |mysql: &str, pg: &str, dm: &str| match dst {
        Mysql => mysql.to_string(),
        Pg => pg.to_string(),
        Dm => dm.to_string(),
    };
    let (ty, wire) = match raw.as_str() {
        "tinyint" | "tinyint unsigned" | "smallint" | "int2" | "year" | "byte" => {
            ("SMALLINT".into(), Number)
        }
        "smallint unsigned" | "int" | "integer" | "int4" | "mediumint" | "mediumint unsigned" => {
            ("INTEGER".into(), Number)
        }
        "int unsigned" | "integer unsigned" | "bigint" | "int8" => ("BIGINT".into(), Number),
        "bigint unsigned" => ("DECIMAL(20,0)".into(), Number),
        "number" | "dec" | "decimal" | "numeric" => {
            // PostgreSQL allows both negative scale and more fractional than
            // significant digits. Widen only the integer or fractional side.
            if p == 0 && src == Pg || s == i32::MIN && src == Dm {
                (choose("LONGTEXT", "NUMERIC", "CLOB"), Text)
            } else {
                if p <= 0 || !(-1000..=1000).contains(&s) {
                    return Err(INCOMPATIBLE);
                }
                let digits = p.checked_sub(s.min(0)).ok_or(INCOMPATIBLE)?.max(s);
                let scale = s.max(0);
                let limit = match dst {
                    Pg => 1000,
                    Mysql => 65,
                    Dm => 38,
                };
                if digits > limit || dst == Mysql && scale > 30 {
                    return Err(INCOMPATIBLE);
                }
                (format!("DECIMAL({digits},{scale})"), Number)
            }
        }
        "bool" | "boolean" | "bit(1)" | "dm-bit" => (choose("BOOLEAN", "BOOLEAN", "BIT"), Boolean),
        ty if src == Mysql && ty.starts_with("bit(") => {
            let width = ty
                .strip_prefix("bit(")
                .and_then(|v| v.strip_suffix(')'))
                .and_then(|v| v.parse::<u8>().ok())
                .filter(|v| (2..=64).contains(v))
                .ok_or(INCOMPATIBLE)?;
            (
                if dst == Pg {
                    format!("BIT({width})")
                } else {
                    format!("VARCHAR({width})")
                },
                Bits(width),
            )
        }
        "real" | "float4" => (choose("FLOAT", "REAL", "REAL"), Number),
        "float" | "double precision" | "double" | "float8" => {
            (choose("DOUBLE", "DOUBLE PRECISION", "DOUBLE"), Number)
        }
        "varchar" | "nvarchar" | "varchar2" | "nvarchar2" | "character varying" | "char"
        | "nchar" | "character" | "bpchar"
            if p > 0
                && p <= match dst {
                    Dm => 2000,
                    Mysql => 16000,
                    Pg => 10485760,
                } =>
        {
            (
                if dst == Dm {
                    format!("VARCHAR({p} CHAR)")
                } else {
                    format!("VARCHAR({p})")
                },
                Text,
            )
        }
        "uuid" => ("VARCHAR(36)".into(), Text),
        "xml" | "clob" | "text" | "tinytext" | "mediumtext" | "longtext" | "nvarchar"
        | "character varying" | "varchar" | "varchar2" | "nvarchar2" | "bpchar" | "char"
        | "character" | "nchar" | "longvarchar" | "long" => {
            (choose("LONGTEXT", "TEXT", "CLOB"), Text)
        }
        "enum" | "set" if src == Mysql => (choose("LONGTEXT", "TEXT", "CLOB"), Text),
        ty if src == Mysql && (ty == "vector" || crate::catalog::types::mysql_geometry(ty)) => {
            (choose("LONGTEXT", "TEXT", "CLOB"), Text)
        }
        "bit" | "bit varying" | "interval" | "inet" | "cidr" | "macaddr" | "macaddr8"
        | "jsonpath"
            if src == Pg =>
        {
            (choose("LONGTEXT", "TEXT", "CLOB"), Text)
        }
        // MySQL native JSON normalizes duplicate keys and numeric literals.
        "json" | "jsonb" => (choose("LONGTEXT", "JSON", "CLOB"), Json),
        "bytea" | "blob" | "longblob" | "tinyblob" | "mediumblob" | "varbinary" | "binary"
        | "image" | "raw" | "long raw" | "longvarbinary" => {
            (choose("LONGBLOB", "BYTEA", "BLOB"), Binary)
        }
        "date" => ("DATE".into(), Date),
        // MySQL TIME can be a signed duration of up to 838 hours.
        "time" if src == Mysql && (0..=6).contains(&s) => ("VARCHAR(17)".into(), Text),
        "timestamp" if src == Mysql && (0..=6).contains(&s) => (
            if dst == Pg {
                format!("TIMESTAMP({s}) WITH TIME ZONE")
            } else {
                "VARCHAR(40)".into()
            },
            Instant,
        ),
        "time with time zone" | "timestamp with time zone" | "datetime with time zone"
            if (0..=9).contains(&s) =>
        {
            ("VARCHAR(64)".into(), Zoned)
        }
        "time" | "time without time zone" if (0..=6).contains(&s) => (format!("TIME({s})"), Time),
        "datetime" | "timestamp" | "datetime2" if src == Dm && (7..=9).contains(&s) => {
            ("VARCHAR(40)".into(), Text)
        }
        "datetime" | "datetime2" | "timestamp" | "timestamp without time zone"
            if (0..=6).contains(&s) =>
        {
            (
                format!(
                    "{}({s})",
                    if dst == Mysql {
                        "DATETIME"
                    } else {
                        "TIMESTAMP"
                    }
                ),
                Timestamp,
            )
        }
        ty if src == Pg
            && crate::catalog::types::pg_builtin(ty)
            && (ty.starts_with('_')
                || matches!(
                    ty,
                    "point"
                        | "line"
                        | "lseg"
                        | "box"
                        | "path"
                        | "polygon"
                        | "circle"
                        | "tsvector"
                        | "tsquery"
                        | "pg_lsn"
                        | "oid"
                        | "xid"
                        | "xid8"
                        | "cid"
                        | "tid"
                )
                || ty.ends_with("range")) =>
        {
            (choose("LONGTEXT", "TEXT", "CLOB"), Text)
        }
        _ => return Err(INCOMPATIBLE),
    };
    if c.key > 0
        && matches!(
            ty.as_str(),
            "LONGTEXT" | "BLOB" | "CLOB" | "LONGBLOB" | "JSON"
        )
    {
        return Err("目标主键类型不兼容");
    }
    Ok((ty, wire))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_specific_mappings_preserve_values() -> Result<()> {
        let map = |src, dst, raw: &str, size, scale| {
            mapping(
                &Column {
                    name: "field".into(),
                    raw: raw.into(),
                    size,
                    scale,
                    nullable: true,
                    key: 0,
                    generated: false,
                },
                src,
                dst,
            )
        };
        assert_eq!(map(Pg, Mysql, "numeric", 4, -2)?.0, "DECIMAL(6,0)");
        assert_eq!(map(Pg, Dm, "numeric", 3, 5)?.0, "DECIMAL(5,5)");
        assert_eq!(map(Pg, Mysql, "numeric", 0, 0)?.0, "LONGTEXT");
        assert_eq!(map(Dm, Pg, "number", 38, i32::MIN)?.0, "NUMERIC");
        assert!(map(Pg, Mysql, "numeric", 65, -1).is_err());
        assert!(map(Pg, Mysql, "numeric", 40, 31).is_err());
        assert_eq!(
            map(Mysql, Pg, "bit(64)", 64, 0)?,
            ("BIT(64)".into(), Wire::Bits(64))
        );
        assert!(map(Mysql, Pg, "bit(65)", 65, 0).is_err());
        assert_eq!(map(Mysql, Pg, "year", 4, 0)?.0, "SMALLINT");
        assert_eq!(map(Mysql, Pg, "time", 0, 6)?.0, "VARCHAR(17)");
        assert_eq!(
            map(Mysql, Pg, "timestamp", 0, 6)?.0,
            "TIMESTAMP(6) WITH TIME ZONE"
        );
        assert_eq!(map(Mysql, Pg, "datetime", 0, 6)?.0, "TIMESTAMP(6)");
        assert_eq!(
            map(Pg, Mysql, "timestamp with time zone", 0, 6)?.1,
            Wire::Zoned
        );
        assert_eq!(map(Dm, Mysql, "datetime", 0, 9)?.0, "VARCHAR(40)");
        assert_eq!(map(Dm, Mysql, "raw", 0, 0)?.1, Wire::Binary);
        for t in ["_int4", "int4range", "inet", "json", "jsonb", "bit varying"] {
            assert_eq!(map(Pg, Mysql, t, 0, 0)?.0, "LONGTEXT");
        }
        for t in ["geometry", "enum", "set", "vector"] {
            assert_eq!(map(Mysql, Pg, t, 0, 0)?.0, "TEXT");
        }
        Ok(())
    }
    #[test]
    fn exact_types_and_rejections() -> Result<()> {
        let mut c = Column {
            name: "code".into(),
            raw: "bigint unsigned".into(),
            size: 20,
            scale: 0,
            nullable: false,
            key: 1,
            generated: false,
        };
        assert_eq!(mapping(&c, Mysql, Pg)?.0, "DECIMAL(20,0)");
        c.raw = "numeric".into();
        c.size = 39;
        assert!(mapping(&c, Pg, Dm).is_err());
        c.size = 38;
        c.scale = 8;
        assert_eq!(mapping(&c, Pg, Dm)?.0, "DECIMAL(38,8)");
        for raw in [
            "timestamp with local time zone",
            "enum",
            "geometry",
            "varchar);drop",
        ] {
            c.raw = raw.into();
            assert!(mapping(&c, Pg, Mysql).is_err());
        }
        assert_eq!(Dm.quote("a\"b")?, "\"a\"\"b\"");
        assert!(Pg.quote(&"表".repeat(22)).is_err());
        Ok(())
    }
}
