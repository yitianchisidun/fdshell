//! Object identity is scoped to the resolved base table, including dialects
//! where DROP INDEX only takes a schema and an index name.
use super::*;

pub(crate) async fn checks(link: &mut Link, t: &Table) -> Result<Vec<(String, String)>> {
    match link {
        Link::Pg(c) => sqlx::query_as(
            "SELECT k.conname::text, pg_catalog.pg_get_constraintdef(k.oid)
             FROM pg_catalog.pg_constraint k JOIN pg_catalog.pg_class r ON r.oid=k.conrelid
             JOIN pg_catalog.pg_namespace n ON n.oid=r.relnamespace
             WHERE n.nspname=$1 AND r.relname=$2 AND k.contype='c'",
        )
        .bind(&t.schema)
        .bind(&t.name)
        .fetch_all(c)
        .await
        .map_err(failure),
        Link::My(c) => {
            if !mysql::checks_supported(c).await? {
                return Ok(Vec::new());
            }
            sqlx::query_as(
                "SELECT k.CONSTRAINT_NAME, CONCAT('CHECK (',d.CHECK_CLAUSE,') ',IF(k.ENFORCED='YES','ENFORCED','NOT ENFORCED'))
                 FROM information_schema.TABLE_CONSTRAINTS k JOIN information_schema.CHECK_CONSTRAINTS d
                 USING(CONSTRAINT_SCHEMA,CONSTRAINT_NAME)
                 WHERE k.TABLE_SCHEMA=DATABASE() AND CAST(k.TABLE_NAME AS BINARY)=CAST(? AS BINARY)
                 AND k.CONSTRAINT_TYPE='CHECK'"
            ).bind(&t.name).fetch_all(c).await.map_err(failure)
        }
        Link::Dm(c) => c
            .rows(
                "SELECT CONSTRAINT_NAME,SEARCH_CONDITION FROM ALL_CONSTRAINTS
             WHERE OWNER=? AND TABLE_NAME=? AND CONSTRAINT_TYPE='C'",
                &[&t.schema, &t.name],
            )
            .await?
            .into_iter()
            .map(|row| match row.as_slice() {
                [Some(name), Some(expr)] => Ok((name.to_owned(), format!("CHECK ({expr})"))),
                _ => Err(CHANGED),
            })
            .collect(),
    }
}

pub(super) async fn pg_removal(
    c: &mut sqlx::PgConnection,
    t: &Table,
    remove: Removal<'_>,
) -> Result<()> {
    let (query,name) = match remove {
        Removal::Check(name) => (
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k
             JOIN pg_catalog.pg_class t ON t.oid=k.conrelid
             JOIN pg_catalog.pg_namespace n ON n.oid=t.relnamespace
             WHERE n.nspname=$1 AND t.relname=$2 AND k.conname=$3 AND k.contype='c' AND k.conislocal)",name),
        Removal::Index(name) => (
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_index i
             JOIN pg_catalog.pg_class t ON t.oid=i.indrelid
             JOIN pg_catalog.pg_namespace n ON n.oid=t.relnamespace
             JOIN pg_catalog.pg_class r ON r.oid=i.indexrelid AND r.relnamespace=n.oid
             WHERE n.nspname=$1 AND t.relname=$2 AND r.relname=$3 AND r.relkind='i'
             AND NOT i.indisprimary AND NOT i.indisreplident AND NOT i.indisclustered
             AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k WHERE k.conindid=i.indexrelid))",name),
    };
    let found: bool = sqlx::query_scalar(query)
        .bind(&t.schema)
        .bind(&t.name)
        .bind(name)
        .fetch_one(c)
        .await
        .map_err(failure)?;
    if !found {
        return Err(CHANGED);
    }
    Ok(())
}

pub(super) async fn validate(link: &mut Link, t: &Table, remove: Removal<'_>) -> Result<()> {
    let found = match link {
        Link::Pg(c) => return pg_removal(c, t, remove).await,
        Link::My(c) => {
            let (query, name) = match remove {
                Removal::Check(name) => {
                    if !mysql::checks_supported(c).await? {
                        return Err(CHECK_VERSION);
                    }
                    ("SELECT COUNT(*) FROM information_schema.TABLE_CONSTRAINTS
                      WHERE TABLE_SCHEMA=DATABASE() AND CAST(TABLE_NAME AS BINARY)=CAST(? AS BINARY)
                      AND CAST(CONSTRAINT_NAME AS BINARY)=CAST(? AS BINARY) AND CONSTRAINT_TYPE='CHECK'",name)
                }
                Removal::Index(name) => (
                    "SELECT COUNT(*) FROM information_schema.STATISTICS
                      WHERE TABLE_SCHEMA=DATABASE() AND CAST(TABLE_NAME AS BINARY)=CAST(? AS BINARY)
                      AND CAST(INDEX_NAME AS BINARY)=CAST(? AS BINARY)
                      AND INDEX_NAME<>'PRIMARY' AND SEQ_IN_INDEX=1",
                    name,
                ),
            };
            sqlx::query_scalar::<_, i64>(query)
                .bind(&t.name)
                .bind(name)
                .fetch_one(c)
                .await
                .map_err(failure)?
                == 1
        }
        Link::Dm(_) => match remove {
            Removal::Check(name) => checks(link, t).await?.iter().any(|(key, _)| key == name),
            // The designer excludes generated and constraint-owned DM indexes.
            Removal::Index(name) => schema::metadata(link, t)
                .await?
                .iter()
                .any(|(group, key, _)| group == "1" && name == key),
        },
    };
    found.then_some(()).ok_or(CHANGED)
}
