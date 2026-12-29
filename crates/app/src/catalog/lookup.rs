//! Look up an exact, visible base table. A substring search can miss it,
//! and an absent information_schema row does not prove the table is absent.
pub(crate) mod fields;
use super::{Link, READ, Table, UNSUPPORTED, catalog_error, ident, mysql_code};

#[derive(Debug, PartialEq)]
pub(crate) enum LookupError {
    Invalid,
    WrongDatabase,
    MissingSchema,
    SchemaDenied,
    MissingTable,
    HiddenOrMissing,
    NotBase,
    Denied,
    Read(&'static str),
}

impl LookupError {
    pub(super) fn desktop(self) -> &'static str {
        match self {
            Self::Invalid => UNSUPPORTED,
            Self::Read(msg) => msg,
            _ => READ,
        }
    }
    fn sql(err: sqlx::Error) -> Self {
        let code = err.as_database_error().and_then(|db| db.code());
        match (code.as_deref(), mysql_code(&err)) {
            (Some("42501"), _) | (_, Some(1142 | 1143 | 1227)) => Self::Denied,
            (Some("42P01"), _) | (_, Some(1146)) => Self::MissingTable,
            (Some("3F000"), _) => Self::MissingSchema,
            _ => Self::Read(catalog_error(&err)),
        }
    }
}

fn target(expected: Option<&str>, actual: Option<&str>) -> Result<(), LookupError> {
    if expected.is_some() && expected != actual {
        return Err(LookupError::WrongDatabase);
    }
    Ok(())
}

fn visible(access: Option<bool>, kind: Option<&str>) -> Result<(), LookupError> {
    match (access, kind) {
        (None, _) => Err(LookupError::MissingSchema),
        (Some(false), _) => Err(LookupError::SchemaDenied),
        (_, Some("BASE TABLE" | "TABLE")) => Ok(()),
        (_, Some(_)) => Err(LookupError::NotBase),
        (_, None) => Err(LookupError::HiddenOrMissing),
    }
}

impl Link {
    pub(crate) async fn resolve_base(
        &mut self,
        expected: Option<&str>,
        schema: &str,
        name: &str,
    ) -> Result<Table, LookupError> {
        ident(schema, true).map_err(|_| LookupError::Invalid)?;
        ident(name, true).map_err(|_| LookupError::Invalid)?;
        match self {
            Self::Pg(c) => {
                // Check USAGE and table visibility in the same round trip. Do not
                // probe pg_class for relations hidden from this account.
                let (database, access, kind) =
                    sqlx::query_as::<_, (String, Option<bool>, Option<String>)>(
                        "SELECT pg_catalog.current_database()::text,
                     (SELECT pg_catalog.has_schema_privilege(n.oid,'USAGE')
                      FROM pg_catalog.pg_namespace n WHERE n.nspname::text=$1),
                     (SELECT t.table_type::text FROM information_schema.tables t
                      WHERE t.table_schema::text=$1 AND t.table_name::text=$2
                      AND t.table_schema NOT IN ('pg_catalog','information_schema'))",
                    )
                    .bind(schema)
                    .bind(name)
                    .fetch_one(c)
                    .await
                    .map_err(LookupError::sql)?;
                target(expected, Some(&database))?;
                visible(access, kind.as_deref())?;
            }
            Self::My(c) => {
                let (database, kind) = sqlx::query_as::<_, (Option<String>, Option<String>)>(
                    "SELECT DATABASE(), (SELECT TABLE_TYPE FROM information_schema.tables
                     WHERE TABLE_SCHEMA=DATABASE() AND CAST(TABLE_SCHEMA AS BINARY)=CAST(? AS BINARY)
                     AND CAST(TABLE_NAME AS BINARY)=CAST(? AS BINARY))"
                ).bind(schema).bind(name).fetch_one(c).await.map_err(LookupError::sql)?;
                target(expected, database.as_deref())?;
                visible(Some(true), kind.as_deref())?;
            }
            Self::Dm(c) => {
                target(expected, Some(&c.schema))?;
                let rows=c.rows("SELECT OWNER,TABLE_NAME,TABLE_TYPE FROM ALL_TAB_COMMENTS WHERE OWNER=? AND TABLE_NAME=?", &[schema,name]).await.map_err(LookupError::Read)?;
                let kind = rows
                    .iter()
                    .find(|r| {
                        r.first().and_then(Option::as_deref) == Some(schema)
                            && r.get(1).and_then(Option::as_deref) == Some(name)
                    })
                    .and_then(|row| row.get(2)?.as_deref());
                visible(Some(true), kind)?;
            }
        }
        Ok(Table {
            schema: schema.into(),
            name: name.into(),
            base: true,
            comment: String::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn target_and_visibility_are_independent() {
        assert_eq!(
            target(Some("first"), Some("second")),
            Err(LookupError::WrongDatabase)
        );
        assert!(target(Some("first"), Some("first")).is_ok());
        assert_eq!(
            visible(Some(false), Some("BASE TABLE")),
            Err(LookupError::SchemaDenied)
        );
        assert_eq!(visible(None, None), Err(LookupError::MissingSchema));
        assert_eq!(visible(Some(true), None), Err(LookupError::HiddenOrMissing));
        assert_eq!(visible(Some(true), Some("VIEW")), Err(LookupError::NotBase));
        assert!(visible(Some(true), Some("BASE TABLE")).is_ok());
        assert!(visible(Some(true), Some("TABLE")).is_ok());
    }
}
