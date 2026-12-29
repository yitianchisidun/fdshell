//! DM8 object names are schema-scoped. Generated and constraint-backed
//! indexes are owned by the engine and must not be offered for deletion.
use super::*;
use crate::catalog::dm;

pub const DM_RULES: &[&str] = &["NO ACTION", "SET DEFAULT", "CASCADE", "SET NULL"];

const INDEXES: &str = r#"SELECT i.INDEX_NAME,DBMS_METADATA.GET_DDL('INDEX',i.INDEX_NAME,i.OWNER)
            FROM ALL_INDEXES i WHERE i.TABLE_OWNER=? AND i.TABLE_NAME=? AND i.OWNER=i.TABLE_OWNER
            AND i.GENERATED='N' AND NOT EXISTS (SELECT 1 FROM ALL_CONSTRAINTS k WHERE k.OWNER=i.OWNER
                AND k.TABLE_NAME=i.TABLE_NAME AND k.INDEX_NAME=i.INDEX_NAME AND k.CONSTRAINT_TYPE IN ('P','U'))
            ORDER BY i.INDEX_NAME"#;

// The same index text feeds the standalone copy action, table definition
// and dump. Preserve all index modifiers and quoted identifiers verbatim.
fn index_sql(raw: &str) -> Result<String> {
    fn after<'a>(sql: &'a str, keyword: &str) -> Option<&'a str> {
        let (token, rest) = sql.split_once(char::is_whitespace)?;
        token
            .eq_ignore_ascii_case(keyword)
            .then(|| rest.trim_start())
    }
    let sql = raw.trim().trim_end_matches(';').trim_end();
    let mut body = after(sql, "CREATE").ok_or(INVALID)?;
    if let Some(rest) = after(body, "OR") {
        body = after(rest, "REPLACE").ok_or(INVALID)?;
    }
    if body.is_empty() || after(body, "OR").is_some() {
        return Err(INVALID);
    }
    Ok(format!("CREATE {body}"))
}

// DM8 includes table constraints but leaves out independent indexes and
// descriptions. Never copy the server's OR REPLACE onto a destination index.
pub(in crate::catalog) async fn dm_definition(c: &mut dm::Session, t: &Table) -> Result<String> {
    let table = source(t, true)?;
    let create = c
        .rows(
            "SELECT DBMS_METADATA.GET_DDL('TABLE',?,?) FROM DUAL",
            &[&t.name, &t.schema],
        )
        .await?;
    let mut sql = dm::at(create.first().ok_or(INVALID)?, 0)
        .trim_end()
        .trim_end_matches(';')
        .trim_end()
        .to_owned();
    if sql.is_empty() {
        return Err(INVALID);
    }
    for item in c.rows(INDEXES, &[&t.schema, &t.name]).await? {
        sql += ";\n";
        sql += &index_sql(dm::at(&item, 1))?;
    }
    let notes=c.rows(r#"SELECT NULL AS NAME,COMMENTS FROM ALL_TAB_COMMENTS WHERE OWNER=? AND TABLE_NAME=? AND COMMENTS IS NOT NULL
        UNION ALL SELECT COLUMN_NAME AS NAME,COMMENTS FROM ALL_COL_COMMENTS WHERE OWNER=? AND TABLE_NAME=? AND COMMENTS IS NOT NULL
        ORDER BY NAME NULLS FIRST"#, &[&t.schema,&t.name,&t.schema,&t.name]).await?;
    for note in notes {
        let target = match note.first().ok_or(INVALID)? {
            None => format!("TABLE {table}"),
            Some(col) => format!("COLUMN {table}.{}", ident(col, true)?),
        };
        let text = note.get(1).and_then(Option::as_deref).ok_or(INVALID)?;
        sql += &format!(";\nCOMMENT ON {target} IS {}", dm_literal(text)?);
    }
    Ok(sql)
}

pub(super) async fn metadata(
    c: &mut dm::Session,
    t: &Table,
) -> Result<Vec<(String, String, String)>> {
    let mut items = dm::structure(c, t).await?;
    for (group, sql) in [
        ("1", INDEXES),
        (
            "2",
            r#"SELECT CONSTRAINT_NAME,DBMS_METADATA.GET_DDL('CONSTRAINT',CONSTRAINT_NAME,OWNER)
            FROM ALL_CONSTRAINTS WHERE OWNER=? AND TABLE_NAME=? AND CONSTRAINT_TYPE='R' ORDER BY CONSTRAINT_NAME"#,
        ),
        (
            "3",
            r#"SELECT TRIGGER_NAME,TRIGGER_BODY FROM ALL_TRIGGERS
            WHERE TABLE_OWNER=? AND TABLE_NAME=? AND OWNER=TABLE_OWNER ORDER BY TRIGGER_NAME"#,
        ),
    ] {
        for row in c.rows(sql, &[&t.schema, &t.name]).await? {
            let name = dm::at(&row, 0);
            let definition = dm::at(&row, 1);
            if name.is_empty() || definition.is_empty() {
                return Err(INVALID);
            }
            let text = if group == "1" {
                index_sql(definition)?
            } else {
                definition.to_owned()
            };
            items.push((group.into(), name.into(), text));
        }
    }
    Ok(items)
}

impl Plan {
    pub(super) fn dm_parts(&self, p: &Profile, steps: &mut Vec<String>) -> Result<()> {
        let table = Table {
            schema: p.database.clone(),
            name: self.name.trim().into(),
            base: true,
            comment: String::new(),
        };
        let valid = |v: &str| self.columns.iter().any(|c| c.name.trim() == v.trim());
        for (i, part) in self.parts.iter().enumerate() {
            if !matches!(part.change, 7 | 8 | 12)
                || self.parts[..i]
                    .iter()
                    .any(|a| a.change == part.change && a.name.trim() == part.name.trim())
                || !part.extra.columns.split(',').all(valid)
                || (part.change == 12
                    && (!valid(&part.extra.remote) || !valid(&part.extra.columns)))
            {
                return Err(INVALID);
            }
            let mut a = Plan::new(Action::Alter, Some(table.clone()));
            a.name.clone_from(&part.name);
            a.change = part.change;
            a.extra.clone_from(&part.extra);
            steps.push(a.dm_object()?);
        }
        Ok(())
    }
    pub(super) fn dm_object(&self) -> Result<String> {
        let t = self.target()?;
        let table = source(t, true)?;
        let schema = ident(&t.schema, true)?;
        let name = ident(self.name.trim(), true)?;
        let scoped = format!("{schema}.{name}");
        let e = &self.extra;
        Ok(match self.change {
            7 => format!(
                "CREATE {}INDEX {scoped} ON {table} ({})",
                if e.unique { "UNIQUE " } else { "" },
                names(&e.columns, true)?
            ),
            8 => {
                if e.columns.split(',').count() != e.remote.split(',').count() {
                    return Err(INVALID);
                }
                let mut reference = qualified(&e.reference, true)?;
                if !e.reference.contains('.') {
                    reference = format!("{schema}.{reference}")
                }
                format!(
                    "ALTER TABLE {table} ADD CONSTRAINT {name} FOREIGN KEY ({}) REFERENCES {reference} ({}) ON DELETE {} ON UPDATE {}",
                    names(&e.columns, true)?,
                    names(&e.remote, true)?,
                    DM_RULES.get(e.delete).ok_or(INVALID)?,
                    DM_RULES.get(e.update).ok_or(INVALID)?
                )
            }
            9 => format!("DROP INDEX {scoped}"),
            10 => format!("ALTER TABLE {table} DROP CONSTRAINT {name}"),
            11 => format!("DROP TRIGGER {scoped}"),
            12 if e.timing == 0 && e.event < 2 => format!(
                "CREATE TRIGGER {scoped} BEFORE {} ON {table} FOR EACH ROW BEGIN :NEW.{} := :NEW.{}; END;",
                EVENTS[e.event],
                ident(e.columns.trim(), true)?,
                ident(e.remote.trim(), true)?
            ),
            _ => return Err(INVALID),
        })
    }
}

#[cfg(test)]
fn sample() -> (Profile, Plan) {
    let mut p = Profile::new("dm");
    p.host = "127.0.0.1".into();
    p.user = "SYSDBA".into();
    p.port = 25236;
    p.tls = false;
    p.protect = false;
    p.database = p.user.clone();
    p.name = "designer".into();
    let mut plan = Plan::new(Action::Create, None);
    let pid = std::process::id();
    plan.name = format!("FDS_DES_{pid}");
    plan.columns = ["ID", "PID", "VAL"]
        .into_iter()
        .map(|name| Column {
            name: name.into(),
            primary: name == "ID",
            nullable: name != "ID",
            ..Default::default()
        })
        .collect();
    for (change, prefix, columns, remote) in [
        (7, "IDX", "PID,VAL", ""),
        (8, "FK", "PID", "ID"),
        (12, "TR", "VAL", "ID"),
    ] {
        plan.parts.push(Part {
            name: format!("FDS_{prefix}_{pid}"),
            change,
            extra: Extra {
                columns: columns.into(),
                remote: remote.into(),
                reference: plan.name.clone(),
                unique: change == 7,
                ..Default::default()
            },
        });
    }
    (p, plan)
}
#[test]
fn dm_index_copy_never_replaces_an_existing_index() -> Result<()> {
    let body = r#"UNIQUE  INDEX "S"."OR REPLACE" ON "S"."T"("C" DESC)"#;
    for prefix in ["CREATE ", "CREATE OR REPLACE  ", " create\nOR   replace\t"] {
        let normalized = index_sql(&format!("{prefix}{body} ;\n"))?;
        assert_eq!(normalized, format!("CREATE {body}"));
        assert_eq!(index_sql(&normalized)?, normalized);
    }
    assert!(index_sql("CREATE OR DROP INDEX I").is_err());
    assert!(index_sql("ALTER INDEX I").is_err());
    Ok(())
}
#[test]
fn dm_designer_validation() -> Result<()> {
    let (p, mut plan) = sample();
    let steps = plan.dm_create(&p)?;
    assert_eq!(steps.len(), 4);
    assert!(steps[1].contains("UNIQUE INDEX \"SYSDBA\"."));
    assert!(steps[2].contains("REFERENCES \"SYSDBA\"."));
    assert!(steps[3].contains(":NEW.\"VAL\" := :NEW.\"ID\""));
    plan.parts[2].extra.event = 2;
    assert!(plan.dm_create(&p).is_err());
    plan.parts[2].extra.event = 1;
    plan.parts[1].extra.remote = "ID,VAL".into();
    assert!(plan.dm_create(&p).is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated loopback DM8 and JDBC"]
async fn dm_loopback_designer() -> Result<()> {
    let (p, plan) = sample();
    let path = std::env::var_os("FDSHELL_DM35").ok_or(INVALID)?;
    let pass = zeroize::Zeroizing::new(std::fs::read_to_string(path).map_err(|_| INVALID)?);
    let mut c = dm::Session::open(&p, pass.trim()).await?;
    let table = Table {
        schema: p.database.clone(),
        name: plan.name.clone(),
        base: true,
        comment: String::new(),
    };
    let sql = source(&table, true)?;
    let steps = plan.dm_create(&p)?;
    c.exec(&steps[0], &[]).await?;
    let result = async {
        for step in &steps[1..] {
            c.exec(step, &[]).await?;
        }
        let rows = metadata(&mut c, &table).await?;
        let definition = dm_definition(&mut c, &table).await?;
        if !rows.iter().any(|(kind, _, index)| {
            kind == "1" && index.starts_with("CREATE UNIQUE") && definition.contains(index)
        }) {
            return Err("DM index definition");
        }
        if !rows.iter().any(|(kind, name, definition)| {
            kind == "0" && name == "ID" && definition.contains("  ·  PK")
        }) || rows.len() != 6
            || plan.parts.iter().enumerate().any(|(i, part)| {
                !rows.iter().any(|(kind, name, definition)| {
                    kind == &(i + 1).to_string() && name == &part.name && definition.contains(name)
                })
            })
        {
            return Err("DM designer objects");
        }
        c.exec(&format!("INSERT INTO {sql} (ID) VALUES (1)"), &[])
            .await?;
        let copy = c.rows(&format!("SELECT VAL FROM {sql}"), &[]).await?;
        if copy.len() != 1 || copy[0][0].as_deref() != Some("1") {
            return Err("DM trigger");
        }
        for (i, part) in plan.parts.iter().enumerate().rev() {
            let mut drop = Plan::new(Action::Alter, Some(table.clone()));
            drop.change = i + 9;
            drop.name = part.name.clone();
            c.exec(&drop.dm_statement(&p)?, &[]).await?;
        }
        if metadata(&mut c, &table).await?.len() != 3 {
            return Err("DM designer cleanup");
        }
        Ok(())
    }
    .await;
    c.exec(&format!("DROP TABLE {sql}"), &[]).await?;
    result
}
