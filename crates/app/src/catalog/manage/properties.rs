//! Server-provided defaults. Only the database name comes from the navigation target.
use super::*;
#[derive(Clone)]
pub struct Properties {
    pub original: (String, String, i32),
    pub options: Vec<(String, String)>,
    pub selected: usize,
    pub limit: String,
}
impl Properties {
    pub fn selection(&self) -> Option<(String, String, i32)> {
        if self.options.is_empty() {
            let limit = self.limit.parse::<i32>().ok().filter(|v| *v >= -1)?;
            return Some((self.original.0.clone(), self.original.1.clone(), limit));
        }
        let (set, collation) = self.options.get(self.selected)?;
        Some((set.clone(), collation.clone(), self.original.2))
    }
    pub fn changed(&self) -> bool {
        self.selection().is_some_and(|v| v != self.original)
    }
    pub(super) fn sql(&self, p: &Profile) -> Result<String> {
        let pg = p.driver == "postgres";
        let database = ident(&p.database, pg)?;
        let (charset, collation, limit) = self.selection().ok_or(INVALID)?;
        if pg {
            return Ok(format!(
                "ALTER DATABASE {database} CONNECTION LIMIT {limit}"
            ));
        }
        if self.options.is_empty()
            || [&charset, &collation]
                .into_iter()
                .any(|n| n.is_empty() || !n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            return Err(INVALID);
        }
        Ok(format!(
            "ALTER DATABASE {database}\n  CHARACTER SET {charset}\n  COLLATE {collation}"
        ))
    }
}
pub async fn properties(p: &Profile) -> Result<Properties> {
    if !p.valid() || p.database.is_empty() {
        return Err(INVALID);
    }
    fetch(&mut connect(p, true).await?, &p.database).await
}
pub(super) async fn fetch(link: &mut Link, db: &str) -> Result<Properties> {
    let (original, options) = match link {
        Link::Dm(_) => return Err(super::INVALID),
        Link::My(c) => {
            let (charset,collation)=sqlx::query_as::<_,(String,String)>("SELECT DEFAULT_CHARACTER_SET_NAME,DEFAULT_COLLATION_NAME FROM information_schema.SCHEMATA WHERE SCHEMA_NAME=?").bind(db).fetch_one(&mut *c).await.map_err(failure)?;
            let opts=sqlx::query_as::<_,(String,String)>("SELECT CHARACTER_SET_NAME,COLLATION_NAME FROM information_schema.COLLATIONS ORDER BY CHARACTER_SET_NAME,IS_DEFAULT DESC,COLLATION_NAME").fetch_all(c).await.map_err(failure)?;
            ((charset, collation, -1), opts)
        }
        Link::Pg(c) => {
            let row=sqlx::query_as::<_,(String,String,i32)>("SELECT pg_catalog.pg_encoding_to_char(encoding)::text,datcollate::text,datconnlimit FROM pg_catalog.pg_database WHERE datname=$1::name").bind(db).fetch_one(c).await.map_err(failure)?;
            (row, Vec::new())
        }
    };
    let selected = options
        .iter()
        .position(|(a, b)| *a == original.0 && *b == original.1)
        .unwrap_or(options.len());
    Ok(Properties {
        selected,
        limit: original.2.to_string(),
        original,
        options,
    })
}
