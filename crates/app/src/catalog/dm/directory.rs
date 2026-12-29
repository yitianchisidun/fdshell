//! Fetch a bounded catalog page, never count rows in user tables.
//! Limit before joining primary keys, so a composite key cannot split a page.
use super::super::TableMeta;
use super::{DENIED, FAIL, Result, Session};

impl Session {
    pub async fn tables(
        &mut self,
        name: String,
        term: &str,
        reverse: bool,
        skip: i64,
    ) -> Result<Vec<TableMeta>> {
        let (cmp, dir) = if reverse { ("<", "DESC") } else { (">", "ASC") };
        let cond = if !name.is_empty() {
            format!("AND TABLE_NAME {cmp} ?")
        } else {
            String::new()
        };
        let schema = self.schema.clone();
        let mut args = vec![schema.as_str()];
        let filter = if term.is_empty() {
            ""
        } else {
            args.push(term);
            {
                args.push(term);
                " AND (INSTR(LOWER(TABLE_NAME),LOWER(?))>0 OR INSTR(LOWER(COMMENTS),LOWER(?))>0)"
            }
        };
        if !name.is_empty() {
            args.push(name.as_str());
        }
        let sql = format!(
            "SELECT TABLE_NAME,COMMENTS,TABLE_TYPE FROM ALL_TAB_COMMENTS
             WHERE OWNER=? {filter} {cond} ORDER BY TABLE_NAME {dir} LIMIT 101 OFFSET {skip}"
        );
        let mut page = Vec::new();
        for row in self.rows(&sql, &args).await? {
            let [Some(name), comment, kind]: [Option<String>; 3] =
                row.try_into().map_err(|_| FAIL)?
            else {
                return Err(FAIL);
            };
            let kind = if kind.as_deref() == Some("TABLE") {
                "BASE TABLE"
            } else {
                "VIEW"
            };
            page.push((
                schema.clone(),
                name,
                comment.unwrap_or_default(),
                kind.into(),
                None,
                None,
                None,
                None,
            ));
        }
        if page.is_empty() {
            return Ok(page);
        }
        // Joining all four DM dictionary views in one query makes the optimizer
        // expand the entire catalog, even for an empty page. Bind only page names.
        if let Err(e) = self.structure(&schema, &mut page).await {
            if !matches!(e, DENIED | super::ACCESS) {
                return Err(e);
            }
            // Treat the structure as unknown if a secondary dictionary view
            // is restricted. A field count alone would imply "no primary key".
            for row in &mut page {
                row.6 = None;
                row.7 = None;
            }
        }
        // DM can evaluate both branches of CASE before checking TABLE_TYPE.
        // Restrict the storage functions to real tables on this page only.
        if let Err(e) = self.storage(&schema, &mut page).await
            && !matches!(e, DENIED | super::ACCESS)
        {
            return Err(e);
        }
        Ok(page)
    }

    async fn structure(&mut self, schema: &str, page: &mut [TableMeta]) -> Result<()> {
        use std::collections::HashMap;
        let mut slots = HashMap::new();
        let mut args = vec![schema];
        for row in page.iter_mut().take(super::super::LIMIT) {
            args.push(row.1.as_str());
            slots.insert(row.1.as_str(), (&mut row.6, &mut row.7));
        }
        let filter = format!(
            "WHERE OWNER=? AND TABLE_NAME IN ({})",
            vec!["?"; slots.len()].join(",")
        );
        let sql = format!(
            "SELECT TABLE_NAME,COUNT(*) FROM ALL_TAB_COLS {filter} AND HIDDEN_COLUMN='NO' GROUP BY TABLE_NAME"
        );
        for row in self.rows(&sql, &args).await? {
            let [Some(name), fields]: [Option<String>; 2] = row.try_into().map_err(|_| FAIL)?
            else {
                return Err(FAIL);
            };
            if let Some(slot) = slots.get_mut(name.as_str()) {
                *slot.0 = fields;
            }
        }
        let sql = format!(
            "SELECT TABLE_NAME,CONSTRAINT_NAME FROM ALL_CONSTRAINTS {filter} AND CONSTRAINT_TYPE='P'"
        );
        let mut constraints = HashMap::new();
        for row in self.rows(&sql, &args).await? {
            let [Some(name), Some(key)]: [Option<String>; 2] = row.try_into().map_err(|_| FAIL)?
            else {
                return Err(FAIL);
            };
            constraints.insert(key, name);
        }
        if constraints.is_empty() {
            return Ok(());
        }
        let sql = format!(
            "SELECT TABLE_NAME,CONSTRAINT_NAME,POSITION,COLUMN_NAME FROM ALL_CONS_COLUMNS {filter} AND CONSTRAINT_NAME IN ({}) ORDER BY TABLE_NAME,POSITION",
            vec!["?"; constraints.len()].join(",")
        );
        args.extend(constraints.keys().map(String::as_str));
        let mut keys = HashMap::<String, Vec<(usize, String)>>::new();
        for row in self.rows(&sql, &args).await? {
            let [Some(name), Some(key), Some(pos), Some(column)]: [Option<String>; 4] =
                row.try_into().map_err(|_| FAIL)?
            else {
                return Err(FAIL);
            };
            if constraints.get(&key) == Some(&name) {
                keys.entry(name)
                    .or_default()
                    .push((pos.parse().map_err(|_| FAIL)?, column));
            }
        }
        for (name, parts) in keys {
            if let Some(slot) = slots.get_mut(name.as_str()) {
                *slot.1 = Some(serde_json::to_string(&parts).map_err(|_| FAIL)?);
            }
        }
        Ok(())
    }

    async fn storage(&mut self, schema: &str, page: &mut [TableMeta]) -> Result<()> {
        let mut args = vec![schema];
        let mut slots = std::collections::HashMap::new();
        for entry in page
            .iter_mut()
            .take(super::super::LIMIT)
            .filter(|r| r.3 == "BASE TABLE")
        {
            args.push(entry.1.as_str());
            slots.insert(entry.1.as_str(), (&mut entry.4, &mut entry.5));
        }
        if slots.is_empty() {
            return Ok(());
        }
        let marks = vec!["?"; slots.len()].join(",");
        let sql = format!(
            "SELECT TABLE_NAME,TABLE_ROWCOUNT(OWNER,TABLE_NAME),
            CAST(TABLE_USED_PAGES(OWNER,TABLE_NAME) AS BIGINT)*PAGE()
            FROM ALL_TABLES WHERE OWNER=? AND TABLE_NAME IN ({marks})"
        );
        for row in self.rows(&sql, &args).await? {
            let [Some(name), count, bytes]: [Option<String>; 3] =
                row.try_into().map_err(|_| FAIL)?
            else {
                return Err(FAIL);
            };
            if let Some((r, b)) = slots.remove(name.as_str()) {
                *r = count;
                *b = bytes;
            }
        }
        Ok(())
    }
}

#[tokio::test]
#[ignore = "requires the disposable DM8 loopback fixture"]
async fn dm_directory_metadata() -> Result<()> {
    let p = crate::catalog::loopback_profile("dm")?;
    let mut c = Session::open(&p, &p.password()?).await?;
    let prefix = format!("Fs{:08x}", getrandom::u32().map_err(|_| FAIL)?);
    let table = format!("{prefix}_t");
    let view = format!("{prefix}_v");
    c.exec(
        &format!(r#"CREATE TABLE "{table}" (A INT, "b,x" INT, PRIMARY KEY("b,x", A))"#),
        &[],
    )
    .await?;
    let result = async {
        c.exec(&format!(r#"INSERT INTO "{table}" VALUES(1,2)"#), &[])
            .await?;
        c.exec(
            &format!(r#"CREATE VIEW "{view}" AS SELECT A FROM "{table}""#),
            &[],
        )
        .await?;
        let begin = std::time::Instant::now();
        let rows = c.tables(String::new(), &prefix, false, 0).await?;
        eprintln!("DM page {:?}", begin.elapsed());
        let data = super::super::metadata(rows, true, false, 0)?;
        assert_eq!(data.stats.len(), 2);
        let stats = &data.stats[0];
        assert_eq!(stats.fields, Some(2));
        assert_eq!(stats.primary.as_deref(), Some("b,x, A"));
        assert_eq!(stats.rows, Some(1));
        assert!(stats.bytes.is_some_and(|n| n > 0));
        let v = &data.stats[1];
        assert_eq!((v.fields, v.rows, v.bytes), (Some(1), None, None));
        assert!(
            c.tables(String::new(), &prefix, false, 100)
                .await?
                .is_empty()
        );
        let prev = c.tables(view.clone(), &prefix, true, 0).await?;
        assert_eq!(prev.len(), 1);
        Ok(())
    }
    .await;
    let _ = c.exec(&format!(r#"DROP VIEW "{view}""#), &[]).await;
    c.exec(&format!(r#"DROP TABLE "{table}""#), &[]).await?;
    result
}
