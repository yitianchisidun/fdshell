//! DM8 standalone objects. Keep the active schema and the reviewed target fixed.
use super::{Change, INVALID, Kind, Object, Result, STALE};
use crate::catalog::dm::Session;

pub(super) async fn list(c: &mut Session, schema: &str) -> Result<Vec<Object>> {
    if c.schema != schema {
        return Err(INVALID);
    }
    let rows = c.rows(
        "SELECT OBJECT_NAME, OBJECT_TYPE, OBJECT_ID FROM ALL_OBJECTS \
         WHERE OWNER=? AND OBJECT_TYPE IN ('PROCEDURE','FUNCTION') ORDER BY OBJECT_TYPE, OBJECT_NAME",
        &[schema],
    ).await?;
    rows.into_iter()
        .map(|r| {
            let [Some(name), Some(kind), Some(id)] = r.as_slice() else {
                return Err(STALE);
            };
            let kind = match kind.as_str() {
                "FUNCTION" => Kind::Function,
                "PROCEDURE" => Kind::Procedure,
                _ => return Err(STALE),
            };
            let mut object = Object::new(kind, schema, name);
            object.oid = id.parse().map_err(|_| STALE)?;
            Ok(object)
        })
        .collect()
}

pub(super) async fn definition(c: &mut Session, object: &Object) -> Result<String> {
    if c.schema != object.schema {
        return Err(INVALID);
    }
    let mut rows = c.rows(
        "SELECT OBJECT_ID, DBMS_METADATA.GET_DDL(OBJECT_TYPE,OBJECT_NAME,OWNER) FROM ALL_OBJECTS \
         WHERE OWNER=? AND OBJECT_NAME=? AND OBJECT_TYPE=?",
        &[&object.schema, &object.name, object.kind.keyword()],
    ).await?;
    let row = rows.pop().ok_or(STALE)?;
    let [Some(id), Some(ddl)] = row.as_slice() else {
        return Err(STALE);
    };
    if !rows.is_empty() || object.oid != 0 && id.parse::<i64>().ok() != Some(object.oid) {
        return Err(STALE);
    }
    Ok(ddl.clone())
}

pub(super) async fn apply(
    c: &mut Session,
    object: &Object,
    change: Change,
    sql: &str,
) -> Result<()> {
    let target = object.qualified(true)?;
    let kind = object.kind.keyword();
    match change {
        Change::Drop => {
            definition(c, object).await?;
            c.exec(&format!("DROP {kind} {target}"), &[]).await?;
            return Ok(());
        }
        Change::Create => check_definition(sql, object, false)?,
        Change::Replace(original) => {
            if definition(c, object).await? != original {
                return Err(STALE);
            }
            check_definition(sql, object, true)?;
        }
    }
    c.exec(sql, &[]).await?;
    Ok(())
}

fn check_definition(sql: &str, object: &Object, replace: bool) -> Result<()> {
    let mut body = sql
        .trim()
        .strip_suffix(';')
        .unwrap_or(sql.trim())
        .trim_end();
    let words: &[&str] = if replace {
        &["CREATE", "OR", "REPLACE"]
    } else {
        &["CREATE"]
    };
    for word in words.iter().copied().chain([object.kind.keyword()]) {
        let (name, tail) = body.split_once(char::is_whitespace).ok_or(INVALID)?;
        if !name.eq_ignore_ascii_case(word) {
            return Err(INVALID);
        }
        body = tail.trim_start();
    }
    let mut rest = body.strip_prefix(&object.qualified(true)?).ok_or(INVALID)?;
    let view = object.kind == Kind::View;
    let mut depth = 0_u32;
    let mut ended = false;
    let mut declaring = false;
    let mut declaration = [""; 2];
    while !rest.trim_start().is_empty() {
        rest = rest.trim_start();
        let (token, next) = rest.split_at(crate::query::layout::scan_span(rest, "dm")?);
        rest = next;
        if token.starts_with("--") || token.starts_with("/*") {
            continue;
        }
        if ended {
            return Err(INVALID);
        }
        if view {
            if token == ";" {
                return Err(INVALID);
            }
            continue;
        }
        if token.eq_ignore_ascii_case("BEGIN") || depth > 0 && token.eq_ignore_ascii_case("CASE") {
            depth += 1;
        } else if depth == 0 {
            if token == ";" {
                // Only local scalar declarations are permitted before the first BEGIN.
                if !declaring
                    || !matches!(
                        declaration[1].to_ascii_uppercase().as_str(),
                        "BIGINT"
                            | "SMALLINT"
                            | "INT"
                            | "INTEGER"
                            | "BIT"
                            | "NUMBER"
                            | "NUMERIC"
                            | "DECIMAL"
                            | "DOUBLE"
                            | "REAL"
                            | "FLOAT"
                            | "CHAR"
                            | "VARCHAR"
                            | "VARCHAR2"
                            | "DATE"
                            | "TIMESTAMP"
                            | "BOOLEAN"
                            | "CLOB"
                            | "BLOB"
                    )
                {
                    return Err(INVALID);
                }
                declaration = [""; 2];
            } else if !declaring {
                declaring = token.eq_ignore_ascii_case("AS") || token.eq_ignore_ascii_case("IS");
            } else if let Some(slot) = declaration.iter_mut().find(|v| v.is_empty()) {
                *slot = token;
            }
        } else if token.eq_ignore_ascii_case("END") && depth > 0 {
            let suffix = rest
                .trim_start()
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or_default();
            if suffix.eq_ignore_ascii_case("CASE") {
                rest = &rest.trim_start()[suffix.len()..];
            }
            if !["IF", "LOOP", "WHILE"]
                .iter()
                .any(|k| suffix.eq_ignore_ascii_case(k))
            {
                depth -= 1;
                ended = depth == 0;
            }
        }
    }
    if !view && !ended {
        return Err(INVALID);
    }
    Ok(())
}

#[test]
fn definitions_are_bound_to_target_and_one_statement() -> Result<()> {
    for kind in [Kind::View, Kind::Procedure, Kind::Function] {
        let o = Object::new(kind, "demo", "items");
        let sql = o.create_sql(true, &super::Options::default(), kind.template("dm"))?;
        check_definition(&sql, &o, false)?;
        if kind == Kind::Function {
            let body = "(v IN INT) RETURN INT AS n INT := 0; BEGIN IF v > 0 THEN n := v; END IF; RETURN CASE WHEN n > 0 THEN n ELSE 0 END; END;";
            let ddl = o.create_sql(true, &super::Options::default(), body)?;
            check_definition(&ddl, &o, false)?;
            assert!(
                check_definition(
                    &ddl.replace("n INT := 0;", "n INT; DROP TABLE x;"),
                    &o,
                    false
                )
                .is_err()
            );
        }
        assert!(check_definition(&sql.replace("items", "other"), &o, false).is_err());
        assert!(check_definition(&format!("{sql} SELECT 1"), &o, false).is_err());
        assert!(check_definition(&sql, &o, true).is_err());
        let replacement = sql.replacen("CREATE ", "CREATE OR REPLACE  ", 1);
        check_definition(&replacement, &o, true)?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "Isolated DM8 only, uses a new temporary schema"]
async fn dm_loopback_object_roundtrip() -> Result<()> {
    let path = std::env::var_os("FDSHELL_DM35").ok_or(INVALID)?;
    let pass = zeroize::Zeroizing::new(std::fs::read_to_string(path).map_err(|_| INVALID)?);
    let mut p = super::Profile::new("dm");
    p.name = "dm-object-lab".into();
    p.host = "127.0.0.1".into();
    p.port = 25236;
    p.user = "SYSDBA".into();
    p.database = p.user.clone();
    p.tls = false;
    p.protect = false;
    let mut c = Session::open(&p, pass.trim()).await?;
    p.database = format!("FDS_OBJECTS_{}", std::process::id());
    p.set_password(pass.trim())?;
    c.exec(
        &format!("CREATE SCHEMA {} AUTHORIZATION SYSDBA", p.database),
        &[],
    )
    .await?;
    let result = super::roundtrip(&p).await;
    c.exec(&format!("DROP SCHEMA {} CASCADE", p.database), &[])
        .await?;
    result
}
