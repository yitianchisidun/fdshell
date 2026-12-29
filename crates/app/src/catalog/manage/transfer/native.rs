//! Restore native scripts in dependency order, even for cyclic foreign keys.
use super::{script::Tokens, *};

pub(super) async fn start(
    link: &mut Link,
    tables: &[Table],
    out: &mut BufWriter<tokio::fs::File>,
) -> Result<()> {
    match link {
        Link::Pg(_) => {
            let mut seen = std::collections::HashSet::new();
            for t in tables {
                if t.schema != "public" && seen.insert(&t.schema) {
                    let sql = format!("CREATE SCHEMA IF NOT EXISTS {};\n", ident(&t.schema, true)?);
                    out.write_all(sql.as_bytes()).await.map_err(|_| FILE)?;
                }
            }
        }
        Link::My(c) => {
            // SHOW CREATE must quote every identifier. Its text may be replayed
            // on a destination whose default SQL mode differs.
            sqlx::query("SET SESSION sql_quote_show_create = 1")
                .execute(c)
                .await
                .map_err(failure)?;
        }
        Link::Dm(_) => {}
    }
    Ok(())
}

pub(super) async fn definition(
    link: &mut Link,
    t: &Table,
    native: bool,
) -> Result<(String, String)> {
    if !native {
        return Ok((schema::definition(link, t).await?, String::new()));
    }
    if let Link::Pg(c) = link {
        return crate::catalog::edit::actions::pg_dump_definition(c, t).await;
    }
    let ddl = schema::definition(link, t).await?;
    if let Link::Dm(c) = link {
        return dm_export_ddl::split(c, t, ddl).await;
    }
    let (head, foreign) = split_foreign(ddl, &ident(&t.name, false)?, "mysql")?;
    Ok((head, foreign.join(";\n")))
}

fn foreign_key(clause: &str, driver: &str) -> Result<bool> {
    let mut tok = Tokens::new(clause, driver);
    if tok.eat("CONSTRAINT") {
        if tok.eat("FOREIGN") {
            return Ok(tok.eat("KEY"));
        }
        tok.name()?;
        return Ok(tok.eat("FOREIGN") && tok.eat("KEY"));
    }
    Ok(tok.eat("FOREIGN") && tok.eat("KEY"))
}

// Lex only the outer CREATE TABLE list. Preserve comments, defaults, CHECK,
// index expressions, physical options and subsequent statements verbatim.
// This is never used as an importer for arbitrary input.
pub(super) fn split_foreign(
    ddl: String,
    target: &str,
    driver: &str,
) -> Result<(String, Vec<String>)> {
    let mut tok = Tokens::new(&ddl, driver);
    tok.require("CREATE")?;
    tok.require("TABLE")?;
    let mut actual = ident(&tok.name()?, tok.quoted())?;
    if tok.eat(".") {
        actual.push('.');
        actual += &ident(&tok.name()?, tok.quoted())?;
    }
    if actual != target {
        return Err(FORMAT);
    }
    tok.require("(")?;
    let mut depth = 0usize;
    let prefix = ddl.len() - tok.rest.len();
    let mut start = prefix;
    let mut retained = vec![];
    let mut late = vec![];
    loop {
        let end = ddl.len() - tok.rest.len();
        let item = tok.next()?;
        match item {
            "(" => depth += 1,
            ")" if depth > 0 => depth -= 1,
            "," | ")" if depth == 0 => {
                let fragment = &ddl[start..end];
                if foreign_key(fragment, driver)? {
                    late.push(format!("ALTER TABLE {target} ADD {}", fragment.trim()));
                } else {
                    retained.push(fragment);
                }
                if item == ")" {
                    break;
                }
                start = ddl.len() - tok.rest.len();
            }
            ";" => return Err(FORMAT),
            _ => {}
        }
    }
    if late.is_empty() {
        return Ok((ddl, late));
    }
    if retained.is_empty() {
        return Err(FORMAT);
    }
    let mut head = ddl[..prefix].to_owned();
    head += &retained.join(",");
    head += "\n)";
    head += tok.rest;
    Ok((head, late))
}

#[test]
fn native_fk_clauses_skip_nested_and_quoted_content() -> Result<()> {
    let table = "`child`";
    let fk = "CONSTRAINT `f,k` FOREIGN KEY (`owner`) REFERENCES `parent` (`id`)";
    let head =
        "CREATE TABLE `child` (`owner` int, `note` varchar(80) COMMENT '), FOREIGN KEY(x) ,;'";
    let tail = ", CHECK ((`owner` IN (1,2)))) ENGINE=InnoDB COMMENT='(,)';";
    let (actual, late) = split_foreign(format!("{head}, {fk}{tail}"), table, "mysql")?;
    assert_eq!(late, [format!("ALTER TABLE {table} ADD {fk}")]);
    assert_eq!(actual.replace('\n', ""), format!("{head}{tail}"));
    for sql in [
        "CREATE TABLE IF NOT EXISTS `child` (x int)",
        "CREATE TABLE `other` (x int)",
        "CREATE TABLE `child` (x int, FOREIGN KEY (x) REFERENCES `other` (id)",
        "CREATE OR REPLACE TABLE `child` (x int)",
    ] {
        assert!(split_foreign(sql.into(), table, "mysql").is_err());
    }
    Ok(())
}
