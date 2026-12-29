//! Execute the closed diagnostic grammar. Never send editor text or aliases
//! to a driver. Preserve the connection's current_schema and current_user.
use super::*;
use query::read::diagnostic::{Diagnostic, Engine};

impl Link {
    pub(super) async fn diagnostic(&mut self, plan: Diagnostic) -> Result<Preview> {
        let compiled = plan.compile(match self {
            Self::Pg(_) => Engine::Pg,
            Self::My(_) => Engine::My,
            Self::Dm(_) => Engine::Dm,
        })?;
        let columns = compiled.columns;
        let n = columns.len();
        let values = match self {
            Self::Pg(c) => {
                // All functions, casts and operators use pg_catalog explicitly.
                // Changing search_path here would falsify current_schema().
                let mut tx = c
                    .begin_with("START TRANSACTION READ ONLY")
                    .await
                    .map_err(|e| read_error(&e))?;
                let mut locked = Vec::new();
                for table in plan.probes() {
                    let name = format!(
                        "{}.{}",
                        ident(&table.schema, true)?,
                        ident(&table.name, true)?
                    );
                    if locked.contains(&name) {
                        continue;
                    }
                    // Guard against a view replacing a table after discovery.
                    let lock = format!("LOCK TABLE {name} IN ACCESS SHARE MODE");
                    sqlx::query(sqlx::AssertSqlSafe(lock))
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| read_error(&e))?;
                    let kind: Option<String> = sqlx::query_scalar(
                        "SELECT relkind::pg_catalog.text FROM pg_catalog.pg_class
                         WHERE oid OPERATOR(pg_catalog.=)
                         pg_catalog.to_regclass($1::pg_catalog.text)::pg_catalog.oid",
                    )
                    .bind(&name)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|e| read_error(&e))?;
                    if !matches!(kind.as_deref(), Some("r" | "p")) {
                        return Err(UNSUPPORTED);
                    }
                    locked.push(name);
                }
                let mut q = sqlx::query(sqlx::AssertSqlSafe(compiled.sql)).persistent(false);
                for arg in compiled.args {
                    q = q.bind(arg);
                }
                let row = q.fetch_one(&mut *tx).await.map_err(|e| read_error(&e))?;
                tx.commit().await.map_err(|e| read_error(&e))?;
                (0..n)
                    .map(|i| row.try_get(i).map_err(|_| FAIL))
                    .collect::<Result<Vec<Option<String>>>>()?
            }
            Self::My(c) => {
                let mut q = sqlx::query(sqlx::AssertSqlSafe(compiled.sql)).persistent(false);
                for v in compiled.args {
                    q = q.bind(v);
                }
                let row = q.fetch_one(c).await.map_err(|e| read_error(&e))?;
                (0..n)
                    .map(|i| row.try_get(i).map_err(|_| FAIL))
                    .collect::<Result<Vec<Option<String>>>>()?
            }
            Self::Dm(c) => {
                let args = compiled.args.iter().map(String::as_str).collect::<Vec<_>>();
                let mut rows = c.rows(&compiled.sql, &args).await?;
                if rows.len() != 1 {
                    return Err(FAIL);
                }
                rows.pop().ok_or(FAIL)?
            }
        };
        if values.len() != n {
            return Err(FAIL);
        }
        Ok(Preview {
            table: Table {
                schema: String::new(),
                name: String::new(),
                comment: String::new(),
                base: false,
            },
            steps: vec![],
            insert_names: vec![],
            full_name: String::new(),
            size: 1,
            index: 0,
            more: false,
            wide: false,
            order: None,
            pk: vec![],
            info: vec![],
            columns,
            excluded: vec![false; n],
            nulls: vec![values.iter().map(Option::is_none).collect()],
            rows: vec![values.into_iter().map(Option::unwrap_or_default).collect()],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{adapter, query::read::parse_for};
    #[tokio::test]
    #[ignore = "isolated data73 database with business.tasks"]
    async fn postgres_loopback() -> Result<()> {
        if std::env::var("FDSHELL_SQL_FIXTURE").as_deref() != Ok("postgres") {
            return Err(FAIL);
        }
        let mut p = Profile::new("postgres");
        p.id = 777;
        p.name = "loopback".into();
        p.host = "127.0.0.1".into();
        p.port = std::env::var("LOOP_PORT")
            .map_err(|_| FAIL)?
            .parse()
            .map_err(|_| FAIL)?;
        p.user = "demo".into();
        p.database = "data73".into();
        p.tls = false;
        p.protect = true;
        let path = std::env::var_os("LOOP_PASS_FILE").ok_or(FAIL)?;
        let pass = zeroize::Zeroizing::new(std::fs::read_to_string(path).map_err(|_| FAIL)?);
        let mut link = adapter::resume_catalog(&p, pass.trim()).await?;
        let t = Table {
            schema: "business".into(),
            name: "tasks".into(),
            comment: String::new(),
            base: true,
        };
        let text = "SELECT current_database() AS db, split_part(version(), ' ', 2) AS pg_version, EXISTS (SELECT 1 FROM business.tasks LIMIT 1) AS task_exists, has_table_privilege('business.tasks', 'SELECT') AS can_select";
        let v = link.execute(parse_for(text, &p, [&t].into_iter())?).await?;
        assert_eq!(
            v.columns.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
            ["db", "pg_version", "task_exists", "can_select"]
        );
        assert_eq!(v.rows[0][0], "data73");
        assert!(v.rows[0][1].starts_with(|c: char| c.is_ascii_digit()));
        assert!(matches!(v.rows[0][2].as_str(), "true" | "false"));
        assert_eq!(v.rows[0][3], "true");
        let plan = parse_for(
            "SELECT current_schema(), current_user, session_user, version(), has_schema_privilege('business','usage'), has_database_privilege(current_database(), 'connect')",
            &p,
            [&t].into_iter(),
        )?;
        let v = link.execute(plan).await?;
        assert_eq!(v.rows[0][1], "demo");
        assert_eq!(v.rows[0][2], "demo");
        assert!(v.rows[0][3].contains("PostgreSQL"));
        assert_eq!(v.rows[0][4], "true");
        assert_eq!(v.rows[0][5], "true");
        Ok(())
    }
    #[tokio::test]
    #[ignore = "isolated MySQL and DM8 loopback fixtures"]
    async fn mysql_and_dm_loopback() -> Result<()> {
        for (driver, text) in [
            (
                "mysql",
                "SELECT DATABASE() AS db, VERSION(), CURRENT_USER, USER(), SCHEMA()",
            ),
            (
                "dm",
                "SELECT SF_GET_SCHEMA_NAME_BY_ID(CURRENT_SCHID()) AS db, ID_CODE(), USER, SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA') FROM DUAL",
            ),
        ] {
            let mut p = loopback_profile(driver)?;
            p.protect = true;
            let mut link = adapter::resume_catalog(&p, &p.password()?).await?;
            let v = link
                .execute(parse_for(text, &p, std::iter::empty())?)
                .await?;
            assert_eq!(v.rows[0][0], p.database);
            assert_eq!(v.rows[0].last(), Some(&p.database));
            assert!(v.rows[0].iter().all(|s| !s.is_empty()));
            let v = link
                .execute(parse_for(
                    "SELECT 1 AS n, 'O''Neil' AS txt",
                    &p,
                    std::iter::empty(),
                )?)
                .await?;
            assert_eq!(v.rows[0], ["1", "O'Neil"]);
        }
        Ok(())
    }
}
