//! One bounded page of accessible databases. Never enumerate tables to build it.
use super::{Link, Result};
type Entry = (String, String, String);
const LIMIT: usize = 200;
#[derive(Default, Clone)]
pub(crate) struct Cursor {
    edge: Option<String>,
    reverse: bool,
    index: usize,
}
pub(crate) struct Page {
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
        let more = self.reverse || rows.len() > LIMIT;
        rows.truncate(LIMIT);
        if self.reverse {
            rows.reverse();
        }
        if skip != 0 && rows.is_empty() {
            return Err(super::paging::OUT_OF_RANGE);
        }
        if self.edge.is_some() && rows.is_empty() {
            return Err(super::FAIL);
        }
        Ok(Page {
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
    let mut link = crate::adapter::sql_link(&p, &secret).await?;
    match &mut link{
        Link::Dm(c)=>return c.schemas(None,false,&term).await,Link::Pg(c)=>sqlx::query_scalar("SELECT datname::text FROM pg_catalog.pg_database WHERE datallowconn AND NOT datistemplate AND pg_catalog.has_database_privilege(oid,'CONNECT') AND strpos(lower(datname::text),lower($1))>0 ORDER BY datname LIMIT 200").bind(term).fetch_all(c).await,
        Link::My(c)=>sqlx::query_scalar("SELECT SCHEMA_NAME FROM information_schema.SCHEMATA WHERE LOCATE(LOWER(?),LOWER(SCHEMA_NAME))>0 ORDER BY SCHEMA_NAME LIMIT 200").bind(term).fetch_all(c).await,
    }.map_err(|_|"无法搜索数据库，请检查连接和权限。")
}
