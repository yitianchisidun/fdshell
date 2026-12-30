//! Detached table cardinality and sparse, exact primary-key positions.
//! Bound the number of sockets, statements, markers and the read snapshot lifetime.
use super::{Browser, Data, FAIL, Lease, Link, Preview, Result, TIMEOUT, Table, Task, ident};
use crate::egui;
use sqlx::Connection;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::{runtime::Runtime, sync::Semaphore};

const MIN_STRIDE: u64 = 65536;
const MAX_MARKS: usize = 256;
static SLOTS: Semaphore = Semaphore::const_new(1);

#[derive(Default)]
pub(super) struct Positions {
    pub rows: u64,
    // Each marker is the LAST row of a complete block, ranked from one.
    pub key: Option<(String, String)>,
    pub marks: Vec<(u64, String)>,
}

struct Job {
    slot: u64,
    manual: bool,
    work: crate::task::Task<Positions>,
}

#[derive(Default)]
pub(super) struct Counts {
    known: BTreeMap<u64, Positions>,
    attempted: BTreeSet<u64>,
    job: Option<Job>,
}
impl Counts {
    pub fn remove(&mut self, id: &u64) {
        self.known.remove(id);
        self.attempted.remove(id);
        if self.job.as_ref().is_some_and(|j| j.slot == *id) {
            self.job = None;
        }
    }
    pub fn get(&self, slot: u64) -> Option<&Positions> {
        self.known.get(&slot)
    }
    pub fn end(&mut self, slot: u64, rows: u64) {
        if self.get(slot).is_none_or(|p| p.rows != rows) {
            self.remove(&slot);
            self.known.insert(
                slot,
                Positions {
                    rows,
                    ..Default::default()
                },
            );
        }
    }
    pub fn cancel(&mut self) {
        if let Some(job) = self.job.take() {
            self.attempted.remove(&job.slot);
        }
    }
}

impl Browser {
    pub fn counting(&self) -> bool {
        self.totals
            .job
            .as_ref()
            .is_some_and(|j| Some(j.slot) == self.slot())
    }
    pub fn count_rows(&mut self, rt: &Runtime, ctx: &egui::Context, manual: bool) {
        let (Some(slot), Some(v)) = (self.slot(), self.preview.as_ref()) else {
            return;
        };
        if !v.table.base
            || !v.more
            || !self.available()
            || self.total().is_some()
            || self.counting()
            || !manual && (!self.active() || self.totals.attempted.contains(&slot))
        {
            return;
        }
        let table = v.table.clone();
        let estimate = self.estimate(&table);
        let key = single_key(v);
        let lease = Lease {
            link: None,
            profile: self.authenticated().clone(),
            probe: false,
        };
        self.totals.cancel();
        self.totals.attempted.insert(slot);
        let work = crate::task::Task::start(rt, ctx, FAIL, async move {
            if !manual {
                tokio::time::sleep(Duration::from_millis(450)).await;
            }
            let _permit = SLOTS.acquire().await.map_err(|_| FAIL)?;
            tokio::time::timeout(Duration::from_secs(if manual { 90 } else { 40 }), async {
                let mut link = lease.acquire().await?;
                collect(&mut link, table, key, estimate).await
            })
            .await
            .map_err(|_| TIMEOUT)?
        });
        self.totals.job = Some(Job { slot, manual, work });
    }
    pub(super) fn poll_count(&mut self) {
        let Some(job) = &mut self.totals.job else {
            return;
        };
        let Some(res) = job.work.poll() else { return };
        let (slot, manual) = (job.slot, job.manual);
        self.totals.job = None;
        if let Some(page) = self.snapshot(slot) {
            match res {
                Ok(p) if p.rows > (page.index * page.size + page.rows.len()) as u64 => {
                    self.totals.known.insert(slot, p);
                }
                Err(err) if manual && Some(slot) == self.slot() => self.note = Some(err),
                _ => {}
            }
        }
    }
}

fn single_key(v: &Preview) -> Option<(String, String)> {
    let [col] = v.pk.as_slice() else { return None };
    let key = v.columns.get(*col)?;
    // Sparse rank samples must not retain arbitrary user text or truncated keys.
    (!super::paging::text_key(&key.1)).then(|| key.clone())
}

// Snapshot all ranks in one transaction. Bound the number of round trips even
// for a stale or absent catalog estimate. The final COUNT covers the remainder.
async fn collect(
    link: &mut Link,
    table: Table,
    key: Option<(String, String)>,
    estimate: Option<u64>,
) -> Result<Positions> {
    let Some((name, ty)) =
        key.filter(|_| !matches!(link, Link::Dm(_)) && estimate.is_none_or(|n| n >= MIN_STRIDE))
    else {
        let Data::Count(rows) = Task::Count(table).read(link).await? else {
            return Err(FAIL);
        };
        return Ok(Positions {
            rows,
            ..Default::default()
        });
    };
    link.base_table(&table.schema, &table.name).await?;
    let pg = matches!(link, Link::Pg(_));
    let column = ident(&name, pg)?;
    let source = format!(
        "{}{}.{}",
        if pg { "ONLY " } else { "" },
        ident(&table.schema, pg)?,
        ident(&table.name, pg)?
    );
    let stride = estimate
        .unwrap_or(0)
        .div_ceil(160)
        .clamp(MIN_STRIDE, 1_000_000);
    let (value, marker) = match ty.as_str() {
        "int2" | "int4" | "int8" | "uuid" if pg => {
            ("sample.k::text".to_owned(), format!("($1::text)::{ty}"))
        }
        "int" | "integer" | "tinyint" | "smallint" | "mediumint" | "bigint" if !pg => (
            "CAST(sample.k AS CHAR)".to_owned(),
            "CAST(? AS DECIMAL(20,0))".into(),
        ),
        _ => return Err(FAIL),
    };
    let mut p = Positions {
        key: Some((name, ty)),
        ..Default::default()
    };
    // Seek using the native index ordering. In particular, ORDER BY id
    // beside SELECT id::text can silently select the cast output in PostgreSQL.
    let at = |from: &str| {
        format!(
            "SELECT {value} FROM (SELECT src.{column} AS k {from} ORDER BY src.{column} LIMIT 1 OFFSET {}) AS sample",
            stride - 1
        )
    };
    let first = at(&format!("FROM {source} AS src"));
    let tail = format!("FROM {source} AS src WHERE src.{column} > {marker}");
    let next = at(&tail);
    let count = format!("SELECT COUNT(*) {tail}");
    macro_rules! read_blocks {
        ($tx:ident) => {{
            let mut mark: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(first))
                .fetch_optional(&mut *$tx)
                .await
                .map_err(|_| FAIL)?;
            while let Some(k) = mark {
                p.rows += stride;
                p.marks.push((p.rows, k.clone()));
                if p.marks.len() == MAX_MARKS {
                    break;
                }
                mark = sqlx::query_scalar(sqlx::AssertSqlSafe(next.as_str()))
                    .bind(k)
                    .fetch_optional(&mut *$tx)
                    .await
                    .map_err(|_| FAIL)?;
            }
            let remaining: i64 = if let Some((_, k)) = p.marks.last() {
                sqlx::query_scalar(sqlx::AssertSqlSafe(count))
                    .bind(k)
                    .fetch_one(&mut *$tx)
                    .await
            } else {
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                    "SELECT COUNT(*) FROM {source}"
                )))
                .fetch_one(&mut *$tx)
                .await
            }
            .map_err(|_| FAIL)?;
            p.rows += u64::try_from(remaining).map_err(|_| FAIL)?;
            $tx.rollback().await.map_err(|_| FAIL)?;
        }};
    }
    match link {
        Link::Pg(c) => {
            let mut tx = c
                .begin_with("START TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
                .await
                .map_err(|_| FAIL)?;
            for s in [
                "SET LOCAL search_path = pg_catalog",
                "SET LOCAL statement_timeout = 30000",
            ] {
                sqlx::query(s).execute(&mut *tx).await.map_err(|_| FAIL)?;
            }
            read_blocks!(tx);
        }
        Link::My(c) => {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .execute(&mut *c)
                .await
                .map_err(|_| FAIL)?;
            let mut tx = c
                .begin_with("START TRANSACTION READ ONLY")
                .await
                .map_err(|_| FAIL)?;
            read_blocks!(tx);
        }
        Link::Dm(_) => return Err(FAIL),
    }
    Ok(p)
}

#[test]
#[ignore = "isolated page_heavy(id, label) fixture, id = 2 * label + 1"]
fn live_sparse_pages() -> std::result::Result<(), Box<dyn std::error::Error>> {
    use super::{Window, paging::Order};
    use std::time::Instant;
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    let mut profile = crate::Profile::new(&driver);
    profile.database = match driver.as_str() {
        "postgres" => "postgres",
        "mysql" => "analytics",
        _ => return Err("fixture".into()),
    }
    .into();
    profile.user = "demo".into();
    profile.port = std::env::var("LOOP_PORT")?.parse()?;
    profile.host = "127.0.0.1".into();
    profile.tls = false;
    let pass = zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?);
    let rows: usize = std::env::var("LOOP_ROWS")?.parse()?;
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let mut link = crate::adapter::sql_link(&profile, &pass).await?;
        let table = link
            .list(0, None, false, "page_heavy")
            .await?
            .tables
            .into_iter()
            .find(|t| t.name == "page_heavy")
            .ok_or(FAIL)?;
        let mut page = link
            .preview(table.clone(), Window::first(300), None)
            .await?;
        let t = Instant::now();
        let p = collect(
            &mut link,
            table.clone(),
            single_key(&page),
            Some(rows as u64),
        )
        .await?;
        eprintln!(
            "{driver} {rows} rows, {} markers, preparation {:?}",
            p.marks.len(),
            t.elapsed()
        );
        assert_eq!(p.rows, rows as u64);
        assert!(!p.marks.is_empty() && p.marks.len() <= MAX_MARKS);
        let last = (rows - 1) / 300;
        for desc in [false, true] {
            if desc {
                page = link
                    .preview(
                        table.clone(),
                        Window::ordered(300, Order::by(&page, 0, Some(true))),
                        None,
                    )
                    .await?;
            }
            for index in [last / 2, last, last - 1, 2, 1, last / 3, 0] {
                let t = Instant::now();
                let w = Window::jump(&page, index, None, Some(&p));
                page = link.preview(table.clone(), w, None).await?;
                eprintln!(
                    "{driver} desc={desc} page={} duration={:?}",
                    index + 1,
                    t.elapsed()
                );
                assert_eq!(page.index, index);
                assert_eq!(page.more, index < last);
                assert_eq!(page.rows.len(), (rows - index * 300).min(300));
                for (i, row) in page.rows.iter().enumerate() {
                    let n = index * 300 + i;
                    let value = if desc { rows - n } else { n + 1 };
                    assert_eq!(row[0], (2 * value + 1).to_string());
                    assert_eq!(row[1], value.to_string());
                }
            }
        }
        Ok::<_, &'static str>(())
    })?;
    Ok(())
}
