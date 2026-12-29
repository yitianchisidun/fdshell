//! One bounded page of accessible databases. Never enumerate tables to build it.
use super::{Link, Result};
mod handoff;
pub(crate) use handoff::Handoff;
type Entry = (String, String, String);
pub(crate) const LIMIT: usize = 200;
#[derive(Default, Clone)]
pub(crate) struct Cursor {
    edge: Option<String>,
    reverse: bool,
    index: usize,
}
pub(crate) struct Page {
    pub(crate) handoff: Option<Handoff>,
    pub(crate) login: Option<Box<crate::Profile>>,
    pub rows: Vec<Entry>,
    pub index: usize,
    pub more: bool,
    pub filter: String,
    pub visible: bool,
}
impl Page {
    pub fn step(&self, reverse: bool) -> Option<Cursor> {
        if reverse && self.index == 0 || !reverse && !self.more {
            return None;
        }
        if reverse && self.rows.is_empty() {
            return Some(Cursor::jump(self.index - 1));
        }
        let edge = if reverse {
            self.rows.first()
        } else {
            self.rows.last()
        }?;
        Some(Cursor {
            edge: Some(edge.0.clone()),
            reverse,
            index: if reverse {
                self.index.checked_sub(1)?
            } else {
                self.index.checked_add(1)?
            },
        })
    }
}
impl Cursor {
    pub(crate) fn jump(index: usize) -> Self {
        Self {
            index,
            ..Default::default()
        }
    }
    #[cfg(test)]
    pub async fn fetch(self, mut link: Link) -> Result<Page> {
        self.fetch_on(&mut link).await
    }
    pub(crate) async fn fetch_on(self, link: &mut Link) -> Result<Page> {
        let skip = if self.edge.is_none() {
            self.index.checked_mul(LIMIT).ok_or(super::FAIL)?
        } else {
            0
        };
        let (cmp, dir) = if self.reverse {
            ("<", "DESC")
        } else {
            (">", "ASC")
        };
        let mut rows=match link{
            Link::Dm(c)=>Ok(c.schema_page(self.edge.as_deref(),self.reverse,"",skip).await?.into_iter().map(|s|(s,String::new(),String::new())).collect()),Link::Pg(conn)=>{
                let sql=format!("SELECT datname::text,pg_catalog.pg_encoding_to_char(encoding)::text,datcollate::text
                  FROM pg_catalog.pg_database WHERE datallowconn AND NOT datistemplate
                  AND pg_catalog.has_database_privilege(oid,'CONNECT')
                  AND ($1::text IS NULL OR datname {cmp} $1::name) ORDER BY datname {dir} LIMIT 201 OFFSET {skip}");
                sqlx::query_as::<_,Entry>(sqlx::AssertSqlSafe(sql)).bind(self.edge.as_deref()).fetch_all(conn).await
            }
            Link::My(conn)=>{
                let sql=format!("SELECT SCHEMA_NAME,DEFAULT_CHARACTER_SET_NAME,DEFAULT_COLLATION_NAME
                  FROM information_schema.SCHEMATA WHERE (? IS NULL OR CAST(SCHEMA_NAME AS BINARY) {cmp} CAST(? AS BINARY))
                  ORDER BY CAST(SCHEMA_NAME AS BINARY) {dir} LIMIT 201 OFFSET {skip}");
                sqlx::query_as::<_,Entry>(sqlx::AssertSqlSafe(sql)).bind(self.edge.as_deref()).bind(self.edge.as_deref()).fetch_all(conn).await
            }
        }.map_err(|_|"无法获取库列表。请检查权限或手动填写库名。")?;
        let more = self.reverse && !rows.is_empty() || rows.len() > LIMIT;
        rows.truncate(LIMIT);
        if self.reverse {
            rows.reverse();
        }
        Ok(Page {
            handoff: None,
            login: None,
            rows,
            index: self.index,
            more,
            visible: true,
            filter: String::new(),
        })
    }
}

/// A filtered keyset page for the query switcher. Do not enumerate other databases' tables.
pub(crate) async fn matching_names(p: crate::Profile, term: String) -> Result<Vec<String>> {
    let secret = p.password()?;
    let mut link = crate::adapter::resume_catalog(&p, &secret).await?;
    match &mut link{
        Link::Dm(c)=>return c.schemas(None,false,&term).await,Link::Pg(c)=>sqlx::query_scalar("SELECT datname::text FROM pg_catalog.pg_database WHERE datallowconn AND NOT datistemplate AND pg_catalog.has_database_privilege(oid,'CONNECT') AND strpos(lower(datname::text),lower($1))>0 ORDER BY datname LIMIT 200").bind(term).fetch_all(c).await,
        Link::My(c)=>sqlx::query_scalar("SELECT SCHEMA_NAME FROM information_schema.SCHEMATA WHERE LOCATE(LOWER(?),LOWER(SCHEMA_NAME))>0 ORDER BY SCHEMA_NAME LIMIT 200").bind(term).fetch_all(c).await,
    }.map_err(|_|"无法搜索数据库，请检查连接和权限。")
}

// The SQL editor only needs eligible table names and types. Do not make
// changing databases wait for storage statistics, comments or index metadata.
impl super::Browser {
    pub(crate) async fn for_editor(
        mut link: Link,
        p: &crate::Profile,
        start: std::time::Instant,
    ) -> Result<Box<Self>> {
        let names:Vec<(String,String,String)>=match &mut link {
            Link::Pg(c)=>sqlx::query_as("SELECT table_schema::text,table_name::text,table_type::text
                FROM information_schema.tables WHERE table_schema NOT IN ('pg_catalog','information_schema')
                ORDER BY table_schema::text COLLATE \"C\",table_name::text COLLATE \"C\" LIMIT 101")
                .fetch_all(c).await.map_err(|e|super::catalog_error(&e))?,
            Link::My(c)=>sqlx::query_as("SELECT TABLE_SCHEMA,TABLE_NAME,TABLE_TYPE
                FROM information_schema.tables WHERE TABLE_SCHEMA=DATABASE()
                ORDER BY CAST(TABLE_NAME AS BINARY) LIMIT 101")
                .fetch_all(c).await.map_err(|e|super::catalog_error(&e))?,
            Link::Dm(c)=>c.rows("SELECT TABLE_NAME,TABLE_TYPE FROM ALL_TAB_COMMENTS WHERE OWNER=? ORDER BY TABLE_NAME LIMIT 101", &[&p.database]).await?
                .into_iter().map(|r| {
                  let [Some(name),kind]:[Option<String>;2]=r.try_into().map_err(|_| super::FAIL)? else {return Err(super::FAIL)};
                  Ok((p.database.clone(),name,if kind.as_deref()==Some("TABLE") {"BASE TABLE"} else {"VIEW"}.into()))
                }).collect::<Result<_>>()?,
        };
        let page = super::metadata(
            names
                .into_iter()
                .map(|(s, n, k)| (s, n, String::new(), k, None, None, None, None))
                .collect(),
            p.driver != "mysql",
            false,
            0,
        )?;
        Ok(Box::new(Self::from_page(
            page,
            Some(link),
            p,
            start.elapsed().as_millis(),
        )))
    }
}

#[tokio::test]
#[ignore = "requires synthetic fd35 loopback databases"]
async fn session_switch_and_empty_pages() -> Result<()> {
    use super::{Window, loopback_profile};
    use crate::adapter;
    for driver in ["postgres", "mysql", "dm"] {
        let mut p = loopback_profile(driver)?;
        let pass = p.password()?;
        p.set_password("")?;
        let db = std::mem::take(&mut p.database);
        let start = std::time::Instant::now();
        let adapter::Report::Databases(mut dir) =
            adapter::list_databases(&p, &pass, Cursor::default()).await?
        else {
            return Err("directory");
        };
        assert!(dir.rows.iter().any(|row| row.0 == db));
        assert_eq!(
            dir.login
                .as_deref()
                .ok_or("missing temporary login")?
                .password()?
                .as_str(),
            pass.as_str()
        );
        let directory = start.elapsed();
        let adapter::Report::Databases(empty) =
            adapter::list_databases(&p, &pass, Cursor::jump(500)).await?
        else {
            return Err("directory");
        };
        assert!(empty.rows.is_empty() && !empty.more);
        assert_eq!(empty.step(true).ok_or("previous")?.index, 499);
        let empty_page = start.elapsed() - directory;
        p.database = db;
        let mut b = adapter::open_using(&p, &pass, false, dir.handoff.take()).await?;
        assert!(!p.has_password() && !b.target().has_password());
        assert_eq!(b.authenticated().password()?.as_str(), pass.as_str());
        let tables = start.elapsed() - directory - empty_page;
        b.stop();
        let mut link = b.lease(false).acquire().await?;
        let reconnect = start.elapsed() - directory - empty_page - tables;
        assert!(
            link.list(5, None, false, "fdshell_no_match_74")
                .await?
                .tables
                .is_empty()
        );
        let empty_search = start.elapsed() - directory - empty_page - tables - reconnect;
        let switching = std::time::Instant::now();
        for i in 0..4 {
            let mut other = p.clone();
            if i % 2 == 0 {
                other.database = match driver {
                    "postgres" => "postgres",
                    "mysql" => "information_schema",
                    _ => "CTISYS",
                }
                .into();
            }
            let secret = b.authenticated().password()?;
            let previous = match &b.link {
                Some(Link::Dm(c)) => c.process_id(),
                _ => None,
            };
            let previous_session = Handoff::editor(&other, &mut b);
            b = adapter::open_using(&other, &secret, true, previous_session).await?;
            if let Some(Link::Dm(c)) = &mut b.link {
                if previous.is_some() {
                    assert_eq!(previous, c.process_id());
                }
                assert_eq!(c.current_schema().await?, other.database);
            }
            assert!(b.target().same_target(&other) && !other.has_password());
        }
        eprintln!(
            "{driver}: directory={directory:?} empty-page={empty_page:?} tables={tables:?} reconnect={reconnect:?} empty-search={empty_search:?} total={:?} including four editor switches {:?}",
            start.elapsed(),
            switching.elapsed()
        );
        if driver == "dm" {
            continue;
        }
        let table = format!("fs74_{:x}", getrandom::u32().map_err(|_| "test")?);
        async fn run(link: &mut Link, sql: String) -> Result<()> {
            match link {
                Link::Pg(c) => {
                    sqlx::query(sqlx::AssertSqlSafe(sql))
                        .execute(c)
                        .await
                        .map_err(|_| "pg fixture")?;
                }
                Link::My(c) => {
                    sqlx::query(sqlx::AssertSqlSafe(sql))
                        .execute(c)
                        .await
                        .map_err(|_| "mysql fixture")?;
                }
                _ => return Err("driver"),
            }
            Ok(())
        }
        run(
            &mut link,
            format!("CREATE TABLE {table} (a INT, b INT, PRIMARY KEY(b,a))"),
        )
        .await?;
        let check: Result<()> = async {
            run(
                &mut link,
                format!("INSERT INTO {table} VALUES(1,1),(2,2),(3,3)"),
            )
            .await?;
            if driver == "postgres" {
                run(&mut link, format!("ANALYZE {table}")).await?;
            }
            let items = link.list(0, None, false, &table).await?;
            let stat = &items.stats[0];
            assert_eq!(stat.fields, Some(2));
            assert_eq!(stat.primary.as_deref(), Some("b, a"));
            assert!(stat.rows.is_some() && stat.bytes.is_some());
            let t = items.tables[0].clone();
            let first = link.preview(t.clone(), Window::first(2), None).await?;
            let after = Window::jump(&first, 10, None, None);
            let empty = link.preview(t.clone(), after, None).await?;
            assert!(empty.rows.is_empty() && empty.index == 10 && !empty.more);
            let back = Window::jump(&empty, 1, None, None);
            let last = link.preview(t, back, None).await?;
            assert_eq!(last.rows.len(), 1);
            Ok(())
        }
        .await;
        run(&mut link, format!("DROP TABLE {table}")).await?;
        check?;
    }
    Ok(())
}
