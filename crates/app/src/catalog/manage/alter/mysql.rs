//! MySQL MODIFY replaces the entire column. Rebuild supported declarations
//! with the designer and refuse unsupported attributes before showing SQL.
use super::*;
use sqlx::MySqlConnection;

pub(super) async fn checks_supported(c: &mut MySqlConnection) -> Result<bool> {
    let version: String = sqlx::query_scalar("SELECT VERSION()")
        .fetch_one(c)
        .await
        .map_err(failure)?;
    Ok(supports_checks(&version))
}

fn supports_checks(version: &str) -> bool {
    let mut parts = version.split(['.', '-']).map(|s| s.parse::<u32>());
    matches!((parts.next(), parts.next(), parts.next()),(Some(Ok(a)), Some(Ok(b)), Some(Ok(c))) if (a,b,c) >= (8,0,16))
        && !version.to_ascii_lowercase().contains("mariadb")
}

pub(super) async fn unsigned(c: &mut MySqlConnection, t: &Table, name: &str) -> Result<bool> {
    let ty: String = sqlx::query_scalar(
        "SELECT COLUMN_TYPE FROM information_schema.COLUMNS
        WHERE TABLE_SCHEMA=DATABASE() AND CAST(TABLE_NAME AS BINARY)=CAST(? AS BINARY)
        AND CAST(COLUMN_NAME AS BINARY)=CAST(? AS BINARY)",
    )
    .bind(&t.name)
    .bind(name)
    .fetch_one(c)
    .await
    .map_err(failure)?;
    Ok(ty
        .split_ascii_whitespace()
        .any(|s| s.eq_ignore_ascii_case("unsigned")))
}

type Attributes = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

pub(super) async fn definition(
    c: &mut MySqlConnection,
    t: &Table,
    field: &Field,
    nullable: bool,
) -> Result<String> {
    let row = sqlx::query_as::<_,Attributes>(
        "SELECT c.COLUMN_TYPE,c.CHARACTER_SET_NAME,c.COLLATION_NAME,c.COLUMN_DEFAULT,c.COLUMN_COMMENT
         FROM information_schema.COLUMNS c JOIN information_schema.TABLES t USING(TABLE_SCHEMA,TABLE_NAME)
         WHERE c.TABLE_SCHEMA=DATABASE() AND CAST(c.TABLE_NAME AS BINARY)=CAST(? AS BINARY)
         AND CAST(c.COLUMN_NAME AS BINARY)=CAST(? AS BINARY)
         AND c.IS_NULLABLE=? AND c.DATA_TYPE=? AND c.COLUMN_KEY<>'PRI'
         AND c.EXTRA='' AND c.GENERATION_EXPRESSION='' AND t.ENGINE='InnoDB'
         AND (FIND_IN_SET('STRICT_TRANS_TABLES',@@SESSION.sql_mode)
              OR FIND_IN_SET('STRICT_ALL_TABLES',@@SESSION.sql_mode))"
    ).bind(&t.name).bind(&field.name).bind(if nullable {"NO"} else {"YES"})
        .bind(&field.ty).fetch_optional(c).await.map_err(failure)?.ok_or(UNSUPPORTED)?;
    rebuild(row, nullable)
}

fn rebuild(
    (original, charset, collation, default, comment): Attributes,
    nullable: bool,
) -> Result<String> {
    let original = original.to_ascii_uppercase();
    let declaration = original.strip_suffix(" UNSIGNED").unwrap_or(&original);
    let (base, args) = if let Some((base, tail)) = declaration.split_once('(') {
        (base, tail.strip_suffix(')').ok_or(UNSUPPORTED)?)
    } else {
        (declaration, "")
    };
    let text = matches!(
        base,
        "VARCHAR" | "CHAR" | "TEXT" | "TINYTEXT" | "MEDIUMTEXT" | "LONGTEXT"
    );
    if !text
        && !schema::integer(base)
        && !matches!(
            base,
            "DECIMAL" | "DATE" | "TIME" | "DATETIME" | "FLOAT" | "DOUBLE"
        )
    {
        return Err(UNSUPPORTED);
    }
    let column = schema::Column {
        kind: schema::types(false)
            .position(|ty| ty == base)
            .ok_or(UNSUPPORTED)?,
        unsigned: declaration != original,
        args: args.into(),
        ..Default::default()
    };
    let mut sql = column.ty(false).map_err(|_| UNSUPPORTED)?;
    if sql != original {
        return Err(UNSUPPORTED);
    }
    let word = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    match (text, charset, collation) {
        (true, Some(cs), Some(order)) if word(&cs) && word(&order) => {
            sql += &format!(
                " CHARACTER SET {} COLLATE {}",
                ident(&cs, false)?,
                ident(&order, false)?
            );
        }
        (false, None, None) => {}
        _ => return Err(UNSUPPORTED),
    }
    sql += if nullable { " NULL" } else { " NOT NULL" };
    for (label, value) in [
        ("DEFAULT", default),
        ("COMMENT", (!comment.is_empty()).then_some(comment)),
    ] {
        if let Some(text) = value {
            if text.chars().any(char::is_control) {
                return Err(UNSUPPORTED);
            }
            sql += &format!(
                " {label} {}",
                schema::literal(&text, false).map_err(|_| UNSUPPORTED)?
            );
        }
    }
    Ok(sql)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_must_enforce_checks() {
        for version in ["8.0.16", "8.4.8-commercial", "9.1.0"] {
            assert!(supports_checks(version));
        }
        for version in ["8.0.15", "5.7.32", "10.6.2-MariaDB", "unknown"] {
            assert!(!supports_checks(version));
        }
    }
    #[test]
    fn mysql_roundtrips_attributes_or_refuses() -> Result<()> {
        let attrs = |ty: &str| (ty.into(), None, None, Some("0".into()), "it's safe".into());
        assert_eq!(
            rebuild(attrs("int unsigned"), false)?,
            "INT UNSIGNED NOT NULL DEFAULT '0' COMMENT 'it''s safe'"
        );
        assert_eq!(
            rebuild(attrs("decimal(24,6)"), true)?,
            "DECIMAL(24,6) NULL DEFAULT '0' COMMENT 'it''s safe'"
        );
        let col = (
            "varchar(64)".into(),
            Some("utf8mb4".into()),
            Some("utf8mb4_bin".into()),
            Some("A'B".into()),
            "说明".into(),
        );
        assert_eq!(
            rebuild(col, false)?,
            "VARCHAR(64) CHARACTER SET `utf8mb4` COLLATE `utf8mb4_bin` NOT NULL DEFAULT 'A''B' COMMENT '说明'"
        );
        for ty in [
            "timestamp",
            "int zerofill",
            "enum('x')",
            "int;drop table x",
            "decimal(2,4)",
            "varchar(10)",
        ] {
            assert_eq!(rebuild(attrs(ty), false), Err(UNSUPPORTED));
        }
        Ok(())
    }
}
