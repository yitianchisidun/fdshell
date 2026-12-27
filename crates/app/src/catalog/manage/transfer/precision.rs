//! Reject source digits that the server would silently round or truncate.
use super::*;

// PostgreSQL 15/16 information_schema reports the raw low 16 bits.
// NUMERIC typmod actually packs a signed scale into 11 bits.
pub(in crate::catalog) fn pg_scale(n: i32) -> i32 {
    if (1048..=2047).contains(&n) {
        n - 2048
    } else {
        n
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Decimal,
    Time,
}
fn kind(ty: &str) -> Option<Kind> {
    match ty {
        "decimal" | "numeric" | "number" | "dec" => Some(Kind::Decimal),
        "time"
        | "timetz"
        | "timestamp"
        | "timestamptz"
        | "datetime"
        | "datetime2"
        | "time with time zone"
        | "timestamp with time zone"
        | "timestamp with local time zone"
        | "datetime with local time zone"
        | "datetime with time zone" => Some(Kind::Time),
        _ => None,
    }
}

// Work on the original decimal spelling. A negative scale requires trailing
// zeros to the left of the decimal point, even for scientific notation.
fn decimal_fits(s: &str, scale: i32) -> bool {
    let s = s.trim();
    if matches!(s, "NaN" | "Infinity" | "-Infinity") {
        return true;
    }
    let (mantissa, exponent) = match s.split_once(['e', 'E']) {
        Some((m, e)) => match e.parse::<i32>() {
            Ok(n) => (m, i64::from(n)),
            Err(_) => return false,
        },
        None => (s, 0),
    };
    let m = mantissa.strip_prefix(['+', '-']).unwrap_or(mantissa);
    let (whole, fraction) = m.split_once('.').unwrap_or((m, ""));
    if m.is_empty()
        || m == "."
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let fraction = fraction.trim_end_matches('0');
    let places = if fraction.is_empty() {
        let n = whole.trim_end_matches('0').len();
        if n == 0 {
            return true;
        }
        n as i64 - whole.len() as i64
    } else {
        fraction.len() as i64
    };
    places - exponent <= i64::from(scale)
}

fn fits(value: &str, kind: Kind, scale: i32) -> bool {
    match kind {
        Kind::Decimal => decimal_fits(value, scale),
        Kind::Time => value.split_once('.').is_none_or(|(_, part)| {
            let end = part
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(part.len());
            part[..end].trim_end_matches('0').len() as i32 <= scale
        }),
    }
}

#[derive(Default)]
pub(super) struct Limits {
    table: Option<Table>,
    rules: Vec<(String, Kind, i32)>,
}

impl Limits {
    pub(super) async fn check(
        &mut self,
        link: &mut Link,
        t: &Table,
        cols: &[Field],
        rows: &[Record],
    ) -> Result<()> {
        if self.table.as_ref() != Some(t) {
            self.rules.clear();
            if cols.iter().any(|f| kind(&f.ty).is_some()) {
                // One metadata lookup per target table, shared by all batches.
                let scales: Vec<(String, Option<String>)> = match link {
                    Link::My(c) => sqlx::query_as("SELECT COLUMN_NAME, CAST(COALESCE(NUMERIC_SCALE,DATETIME_PRECISION) AS CHAR) FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=?")
                        .bind(&t.name).fetch_all(c).await.map_err(failure)?,
                    Link::Pg(c) => sqlx::query_as("SELECT column_name::text, COALESCE(numeric_scale,datetime_precision)::text FROM information_schema.columns WHERE table_schema=$1 AND table_name=$2")
                        .bind(&t.schema).bind(&t.name).fetch_all(c).await.map_err(failure)?,
                    Link::Dm(_) => return Err(INVALID),
                };
                let scales = scales.into_iter().collect::<BTreeMap<_, _>>();
                for f in cols {
                    let Some(k) = kind(&f.ty) else { continue };
                    if let Some(s) = scales.get(&f.name).ok_or(FORMAT)? {
                        let scale = s.parse().map_err(|_| FORMAT)?;
                        let scale = if matches!(link, Link::Pg(_)) && matches!(k, Kind::Decimal) {
                            pg_scale(scale)
                        } else {
                            scale
                        };
                        self.rules.push((f.name.clone(), k, scale));
                    }
                }
            }
            self.table = Some(t.clone());
        }
        for row in rows {
            for (name, kind, scale) in &self.rules {
                if let Some(Some(value)) = row.get(name)
                    && !fits(value, *kind, *scale)
                {
                    return Err(FORMAT);
                }
            }
        }
        Ok(())
    }
}

pub(super) fn integer(ty: &str, value: &str) -> Result<()> {
    if matches!(
        ty,
        "int"
            | "integer"
            | "smallint"
            | "tinyint"
            | "mediumint"
            | "bigint"
            | "int2"
            | "int4"
            | "int8"
            | "year"
    ) && !decimal_fits(value, 0)
    {
        return Err(FORMAT);
    }
    Ok(())
}

pub(in crate::catalog) fn check_dm(ty: &str, raw: &str, value: &str) -> Result<()> {
    integer(ty, value)?;
    if let Some(k) = kind(ty)
        && !raw.is_empty()
    {
        let scale = raw.parse::<i32>().map_err(|_| FORMAT)?;
        let scale = if ty.ends_with("with local time zone") {
            scale & 255
        } else {
            scale
        };
        if !fits(value, k, scale) {
            return Err(FORMAT);
        }
    }
    Ok(())
}

#[test]
fn typed_precision_checks_significant_digits_and_offsets() {
    assert!(integer("int", "1.50").is_err());
    assert!(integer("bigint", "1234567890123456789").is_ok());
    assert!(
        check_dm(
            "datetime with local time zone",
            "259",
            "2026-04-03 02:03:04.1234"
        )
        .is_err()
    );
    assert_eq!(pg_scale(2046), -2);
    assert_eq!(pg_scale(-2), -2);
    assert_eq!(pg_scale(1000), 1000);
    for (s, scale, expected) in [
        ("123456789012345678901234567890.12345678", 8, true),
        ("123456789012345678901234567890.12345678", 7, false),
        ("1.200", 1, true),
        ("+0.000", -3, true),
        ("-12300", -2, true),
        ("-12340", -2, false),
        ("-1.23e4", -2, true),
        ("1.23e-3", 4, false),
    ] {
        assert_eq!(decimal_fits(s, scale), expected);
    }
    assert!(fits("02:03:04.123000-03:30", Kind::Time, 3));
    assert!(!fits("2026-04-03 02:03:04.000001+05:30", Kind::Time, 3));
    assert!(!fits("2026-04-03 02:03:04.000000001", Kind::Time, 6));
}
