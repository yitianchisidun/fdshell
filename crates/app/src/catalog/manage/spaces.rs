//! Namespace DDL and physical storage are distinct. Only the server opens these paths.
use super::{Action, INVALID, Plan, Profile, Result, ident};

fn quoted(value: &str, pg: bool, storage: bool) -> Result<String> {
    let name = value.to_ascii_lowercase();
    if value.trim() != value
        || value.len() > if pg { 63 } else { 128 }
        || name.starts_with("pg_")
        || name == "information_schema"
        || (!pg
            && matches!(
                name.as_str(),
                "sys" | "sysdba" | "sysauditor" | "syssso" | "sysdbo" | "ctisys"
            ))
        || (storage
            && !pg
            && matches!(name.as_str(), "system" | "roll" | "temp" | "main" | "hmain"))
    {
        return Err(INVALID);
    }
    ident(value, true)
}

fn location(path: &str) -> Result<String> {
    let win = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && (path.get(1..3) == Some(":\\") || path.get(1..3) == Some(":/"));
    let path = if win {
        path.replace('\\', "/")
    } else {
        path.to_string()
    };
    if path.len() > 255
        || path.trim() != path
        || !(win || path.starts_with('/'))
        || path.starts_with("//")
        || path.contains(['\'', '\\'])
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .skip(1)
            .any(|part| matches!(part, "." | ".." | ""))
    {
        return Err(INVALID);
    }
    Ok(path)
}

impl Plan {
    pub(super) fn space_statement(&self, p: &Profile) -> Result<String> {
        let pg = p.driver == "postgres";
        if (!pg && p.driver != "dm") || p.database.is_empty() {
            return Err(INVALID);
        }
        let storage = matches!(self.op, Action::CreateSpace | Action::RenameSpace);
        let name = quoted(&self.name, pg, storage)?;
        Ok(match self.op {
            Action::CreateSchema => format!("CREATE SCHEMA {name}"),
            Action::RenameSchema | Action::RenameSpace
                if self.schema != self.name && (storage || pg) =>
            {
                let original = quoted(&self.schema, pg, storage)?;
                let object = if storage { "TABLESPACE" } else { "SCHEMA" };
                format!("ALTER {object} {original} RENAME TO {name}")
            }
            Action::CreateSpace => {
                let path = location(&self.location)?;
                if pg {
                    format!("CREATE TABLESPACE {name} LOCATION '{path}'")
                } else {
                    let mb = self
                        .size_mb
                        .parse::<u32>()
                        .ok()
                        .filter(|v| (16..=32768).contains(v))
                        .ok_or(INVALID)?;
                    if !path.to_ascii_lowercase().ends_with(".dbf") {
                        return Err(INVALID);
                    }
                    format!("CREATE TABLESPACE {name} DATAFILE '{path}' SIZE {mb} AUTOEXTEND OFF")
                }
            }
            _ => return Err(INVALID),
        })
    }
}

#[test]
fn space_plans_follow_server_dialects_and_never_overwrite_files() -> Result<()> {
    for driver in ["dm", "postgres", "mysql"] {
        let mut p = Profile::new(driver);
        p.name = "test".into();
        p.host = "localhost".into();
        p.user = "tester".into();
        p.database = "lab".into();
        p.protect = false;
        let mut op = Plan::new(Action::CreateSchema, None);
        op.name = "sales".into();
        if driver == "mysql" {
            assert!(op.statement(&p).is_err());
            continue;
        }
        assert_eq!(op.statement(&p)?, r#"CREATE SCHEMA "sales""#);
        op.op = Action::RenameSchema;
        assert_eq!(op.statement(&p).is_ok(), driver == "postgres");
        op.op = Action::CreateSpace;
        for path in [
            "",
            "relative.dbf",
            "/../bad.dbf",
            "/a/'b.dbf",
            "//server/a.dbf",
        ] {
            op.location = path.into();
            assert!(op.statement(&p).is_err())
        }
        op.location = r"D:\data\file.dbf".into();
        let sql = op.statement(&p)?;
        assert!(sql.contains("'D:/data/file.dbf'") && !sql.contains("REUSE"));
        assert_eq!(sql.contains("AUTOEXTEND OFF"), driver == "dm");
        op.op = Action::RenameSpace;
        op.schema = "archive".into();
        assert_eq!(
            op.statement(&p)?,
            r#"ALTER TABLESPACE "archive" RENAME TO "sales""#
        );
        op.schema = if driver == "dm" {
            "SYSTEM"
        } else {
            "pg_default"
        }
        .into();
        assert!(op.statement(&p).is_err());
        p.protect = true;
        op.schema = "archive".into();
        assert!(op.statement(&p).is_err());
    }
    Ok(())
}
