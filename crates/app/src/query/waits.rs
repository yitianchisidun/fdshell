//! Sample only lock edges whose two endpoints belong to the current login
//! and selected database. Never select statement text or client details.
use crate::{
    Profile,
    catalog::{self, Link},
};
use std::time::Duration;
use tokio::time::timeout;

pub(crate) const DENIED: &str = "无法读取锁等待，请检查监控权限及系统视图支持。";
const CONNECT: &str = "诊断连接超时";
pub(crate) const QUERY: &str = "读取锁等待超时";

#[derive(Debug, PartialEq)]
pub(crate) struct Edge {
    pub waiter: String,
    pub blocker: String,
    pub object: Option<String>,
    pub wait_ms: Option<u64>,
}
pub(crate) type Edges = Vec<Edge>;
type Row = (String, String, Option<String>, Option<i64>);

// Both projections use identical scope checks. Joining the blocker excludes
// prepared transactions without an attributable backend.
macro_rules! pg_sql {
    ($columns:literal, $joins:literal) => {
        concat!(
            "SELECT DISTINCT w.pid::text, b.pid::text, ",
            $columns,
            "
    FROM pg_catalog.pg_stat_activity w
    CROSS JOIN LATERAL pg_catalog.unnest(pg_catalog.pg_blocking_pids(w.pid)) e(pid)
    JOIN pg_catalog.pg_stat_activity b ON b.pid=e.pid
    ",
            $joins,
            "
    WHERE w.wait_event_type='Lock'
      AND w.datname=pg_catalog.current_database() AND b.datname=w.datname
      AND w.usename=session_user AND b.usename=w.usename
    LIMIT 101"
        )
    };
}
const PG: &str = pg_sql!("NULL::text, NULL::bigint", "");
// A transaction-ID wait often has no relation. Never infer it from a granted
// lock. Reading waitstart as an optional key also works on pre-14 servers.
const PG_DETAILS: &str = pg_sql!(
    "pg_catalog.quote_ident(n.nspname)||'.'||pg_catalog.quote_ident(c.relname),
     (EXTRACT(EPOCH FROM (pg_catalog.statement_timestamp() -
         (pg_catalog.to_jsonb(l)->>'waitstart')::timestamptz))*1000)::bigint",
    "LEFT JOIN pg_catalog.pg_locks l ON l.pid=w.pid AND NOT l.granted
     LEFT JOIN pg_catalog.pg_class c ON l.database=w.datid AND c.oid=l.relation
     LEFT JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace"
);

// MySQL accounts include a host. Compare with the current foreground thread.
// A default database alone cannot scope a fully qualified lock target.
macro_rules! mysql_sql {
    ($columns:literal, $joins:literal) => {
        concat!(
            "SELECT DISTINCT CAST(w.PROCESSLIST_ID AS CHAR), CAST(b.PROCESSLIST_ID AS CHAR), ",
            $columns,
            "
    FROM performance_schema.data_lock_waits e
    JOIN performance_schema.data_locks l ON l.ENGINE=e.ENGINE
        AND l.ENGINE_LOCK_ID=e.REQUESTING_ENGINE_LOCK_ID
    JOIN performance_schema.threads w ON w.THREAD_ID=e.REQUESTING_THREAD_ID
    JOIN performance_schema.threads b ON b.THREAD_ID=e.BLOCKING_THREAD_ID
    JOIN performance_schema.threads me ON me.PROCESSLIST_ID=CONNECTION_ID()
    ",
            $joins,
            "
    WHERE e.ENGINE='INNODB' AND CAST(l.OBJECT_SCHEMA AS BINARY)=CAST(DATABASE() AS BINARY)
      AND CAST(w.PROCESSLIST_DB AS BINARY)=CAST(l.OBJECT_SCHEMA AS BINARY)
      AND CAST(b.PROCESSLIST_DB AS BINARY)=CAST(l.OBJECT_SCHEMA AS BINARY)
      AND CAST(w.PROCESSLIST_USER AS BINARY)=CAST(me.PROCESSLIST_USER AS BINARY)
      AND CAST(b.PROCESSLIST_USER AS BINARY)=CAST(me.PROCESSLIST_USER AS BINARY)
      AND CAST(w.PROCESSLIST_HOST AS BINARY)=CAST(me.PROCESSLIST_HOST AS BINARY)
      AND CAST(b.PROCESSLIST_HOST AS BINARY)=CAST(me.PROCESSLIST_HOST AS BINARY)
    LIMIT 101"
        )
    };
}
const MYSQL: &str = mysql_sql!("CAST(NULL AS CHAR), CAST(NULL AS SIGNED)", "");
const MYSQL_OBJECTS: &str = mysql_sql!("l.OBJECT_NAME, CAST(NULL AS SIGNED)", "");
// INNODB_TRX requires PROCESS, while the scoped Performance Schema read
// does not. MySQL 8.4 writes TRX_WAIT_STARTED as a server-local DATETIME
// with second precision even when the client session uses UTC.
const MYSQL_DETAILS: &str = mysql_sql!(
    "l.OBJECT_NAME, CAST(TIMESTAMPDIFF(SECOND,
        CONVERT_TZ(t.TRX_WAIT_STARTED,'SYSTEM','+00:00'),UTC_TIMESTAMP())*1000 AS SIGNED)",
    "LEFT JOIN information_schema.INNODB_TRX t ON t.TRX_MYSQL_THREAD_ID=w.PROCESSLIST_ID
        AND t.TRX_ID=e.REQUESTING_ENGINE_TRANSACTION_ID
        AND t.TRX_REQUESTED_LOCK_ID=e.REQUESTING_ENGINE_LOCK_ID"
);

// The login may own multiple schemas. Require both sessions and the blocked
// object itself to be in the selected schema. Omit unresolvable locks.
macro_rules! dm_sql {
    ($columns:literal) => {
        concat!(
            "SELECT DISTINCT e.ID, e.WAIT_FOR_ID, ",
            $columns,
            "
    FROM SYS.V$TRXWAIT e
    JOIN SYS.V$SESSIONS w ON w.TRX_ID=e.ID
    JOIN SYS.V$SESSIONS b ON b.TRX_ID=e.WAIT_FOR_ID
    JOIN SYS.V$LOCK l ON l.TRX_ID=e.ID AND l.BLOCKED=1
    JOIN SYS.SYSOBJECTS o ON o.ID=l.TABLE_ID
    WHERE w.USER_NAME=USER AND b.USER_NAME=USER
      AND w.CURR_SCH=? AND b.CURR_SCH=w.CURR_SCH
      AND o.SCHID=CURRENT_SCHID()
    LIMIT 101"
        )
    };
}
const DM: &str = dm_sql!("NULL, NULL");
const DM_DETAILS: &str = dm_sql!("o.NAME, e.WAIT_TIME");

/// A blocked editor must not own the connection used for its diagnosis.
pub(crate) async fn fetch(p: &Profile, secret: &str) -> Result<Edges, &'static str> {
    if !p.valid() || p.database.trim().is_empty() {
        return Err(DENIED);
    }
    let budget = if p.driver == "dm" {
        catalog::dm::SESSION_TIMEOUT
    } else {
        Duration::from_secs(10)
    };
    let mut link = timeout(budget, crate::adapter::sql_link(p, secret))
        .await
        .map_err(|_| CONNECT)??;
    sample(&mut link, &p.database, true).await
}

/// MCP borrows an idle link for its grant, including any pinned DM8 login
/// schema. Do not request object names or timing information on this path.
pub(crate) async fn read(link: &mut Link, database: &str) -> Result<Edges, &'static str> {
    sample(link, database, false).await
}

async fn mysql(c: &mut sqlx::MySqlConnection, details: bool) -> Result<Vec<Row>, sqlx::Error> {
    // Disabled instrumentation must not appear as zero waits.
    sqlx::query("SELECT 1 FROM performance_schema.threads WHERE PROCESSLIST_ID=CONNECTION_ID()")
        .fetch_one(&mut *c)
        .await?;
    let sql = if details { MYSQL_DETAILS } else { MYSQL };
    match sqlx::query_as(sql).fetch_all(&mut *c).await {
        Err(sqlx::Error::Database(db))
            if details
                && db
                    .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
                    .is_some_and(|e| matches!(e.number(), 1142 | 1227)) =>
        {
            sqlx::query_as(MYSQL_OBJECTS).fetch_all(c).await
        }
        result => result,
    }
}

async fn sample(link: &mut Link, database: &str, details: bool) -> Result<Edges, &'static str> {
    timeout(Duration::from_secs(6), async {
        let rows: Vec<Row> = match link {
            Link::Pg(c) => sqlx::query_as(if details { PG_DETAILS } else { PG })
                .fetch_all(c)
                .await
                .map_err(|_| DENIED)?,
            Link::My(c) => mysql(c, details).await.map_err(|_| DENIED)?,
            Link::Dm(c) => {
                if database.is_empty() || database != c.schema {
                    return Err(DENIED);
                }
                c.rows(if details { DM_DETAILS } else { DM }, &[database])
                    .await
                    .map_err(|_| DENIED)?
                    .into_iter()
                    .map(|row| {
                        let [Some(a), Some(b), name, ms] = row.as_slice() else {
                            return Err(DENIED);
                        };
                        Ok((
                            a.clone(),
                            b.clone(),
                            name.clone(),
                            ms.as_ref().and_then(|v| v.parse().ok()),
                        ))
                    })
                    .collect::<Result<_, &'static str>>()?
            }
        };
        validate(rows)
    })
    .await
    .map_err(|_| QUERY)?
}

fn validate(rows: Vec<Row>) -> Result<Edges, &'static str> {
    if rows.len() > 101 {
        return Err(DENIED);
    }
    rows.into_iter().map(|(waiter, blocker, object, ms)| {
        if [&waiter, &blocker].iter().any(|s| {
            s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit())
                || !matches!(s.parse::<u64>(), Ok(1..))
        }) {
            return Err(DENIED);
        }
        let object = object.filter(|s| {
            !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(|c|
                c.is_control() || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
        });
        Ok(Edge { waiter, blocker, object, wait_ms: ms.and_then(|v| v.try_into().ok()) })
    }).collect()
}

#[test]
fn waits_reject_untrusted_results() {
    for bad in [
        "",
        "0",
        "+1",
        "-2",
        "1\n",
        "SQL text",
        "18446744073709551616",
    ] {
        assert_eq!(
            validate(vec![(bad.into(), "1".into(), None, None)]),
            Err(DENIED)
        );
        assert_eq!(
            validate(vec![("1".into(), bad.into(), None, None)]),
            Err(DENIED)
        );
    }
    let row = ("42".into(), "34".into(), None, None);
    assert!(validate(vec![row.clone(); 101]).is_ok());
    assert_eq!(validate(vec![row; 102]), Err(DENIED));
}

#[test]
fn waits_optional_fields_stay_unknown() -> Result<(), &'static str> {
    for bad in ["", "a\nb", "a\u{202e}b", &"x".repeat(257)] {
        let rows = validate(vec![("42".into(), "34".into(), Some(bad.into()), Some(-1))])?;
        assert_eq!(rows[0].object, None);
        assert_eq!(rows[0].wait_ms, None);
    }
    let rows = validate(vec![("42".into(), "34".into(), Some("表".into()), Some(0))])?;
    assert_eq!(rows[0].object.as_deref(), Some("表"));
    assert_eq!(rows[0].wait_ms, Some(0));
    Ok(())
}
