//! Native DM8 DDL embeds foreign keys before later tables or rows exist.
use super::*;

pub(super) async fn split(c: &mut dm::Session, t: &Table, ddl: String) -> Result<(String, String)> {
    let (head, foreign) = native::split_foreign(ddl, &source(t, true)?, "dm")?;
    // Refuse an incomplete native file if the driver's table DDL omits a
    // constraint or uses a syntax the splitter could not recognize.
    let rows = c.rows(
        "SELECT COUNT(*) FROM ALL_CONSTRAINTS WHERE OWNER=? AND TABLE_NAME=? AND CONSTRAINT_TYPE='R'",
        &[&t.schema, &t.name],
    ).await?;
    if dm::at(rows.first().ok_or(FORMAT)?, 0).parse::<usize>().ok() != Some(foreign.len()) {
        return Err(FORMAT);
    }
    Ok((head, foreign.join(";\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs};
    type Check = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn native_dm_keeps_named_anonymous_and_disabled_constraints() -> Result<()> {
        let target = r#""S"."T""#;
        let ddl = r#"CREATE TABLE "S"."T" (
"VALUE" VARCHAR(50) DEFAULT 'x, FOREIGN KEY(a)''s',
"ID" INT,
CONSTRAINT "A" CHECK("ID" IN (1,2)),
FOREIGN KEY("ID") REFERENCES "S"."P"("KEY"),
CONSTRAINT "B" FOREIGN KEY("ID","VALUE") REFERENCES "S"."Q"("ID","VALUE") DISABLE)
STORAGE(ON "MAIN", CLUSTERBTR);
COMMENT ON COLUMN "S"."T"."ID" IS 'FK''s origin'"#;
        let (head, late) = native::split_foreign(ddl.to_owned(), target, "dm")?;
        assert_eq!(late.len(), 2);
        assert!(late[0].starts_with(r#"ALTER TABLE "S"."T" ADD FOREIGN KEY("#));
        assert!(late[1].ends_with(r#"REFERENCES "S"."Q"("ID","VALUE") DISABLE"#));
        assert!(head.contains("DEFAULT 'x, FOREIGN KEY(a)''s'"));
        assert!(head.contains(r#"CONSTRAINT "A" CHECK("ID" IN (1,2))"#));
        assert!(head.ends_with("IS 'FK''s origin'"));
        Ok(())
    }

    async fn snapshot(c: &mut dm::Session, schema: &str) -> Result<Vec<Vec<dm::Values>>> {
        let mut result = Vec::new();
        for sql in [
            "SELECT TABLE_NAME,COLUMN_NAME,DATA_TYPE,DATA_LENGTH,DATA_PRECISION,DATA_SCALE,NULLABLE,DATA_DEFAULT FROM ALL_TAB_COLUMNS WHERE OWNER=? ORDER BY TABLE_NAME,COLUMN_ID",
            "SELECT TABLE_NAME,CONSTRAINT_NAME,CONSTRAINT_TYPE,STATUS,R_CONSTRAINT_NAME,DELETE_RULE,SEARCH_CONDITION FROM ALL_CONSTRAINTS WHERE OWNER=? ORDER BY 1,2",
            "SELECT CONSTRAINT_NAME,COLUMN_NAME,POSITION FROM ALL_CONS_COLUMNS WHERE OWNER=? ORDER BY 1,3,2",
            "SELECT I.TABLE_NAME,I.INDEX_NAME,I.UNIQUENESS,C.COLUMN_POSITION,C.COLUMN_NAME,C.DESCEND FROM ALL_INDEXES I JOIN ALL_IND_COLUMNS C ON C.INDEX_OWNER=I.OWNER AND C.INDEX_NAME=I.INDEX_NAME WHERE I.TABLE_OWNER=? AND I.GENERATED='N' ORDER BY 1,2,4",
            "SELECT TABLE_NAME,COMMENTS FROM ALL_TAB_COMMENTS WHERE OWNER=? ORDER BY 1",
            "SELECT TABLE_NAME,COLUMN_NAME,COMMENTS FROM ALL_COL_COMMENTS WHERE OWNER=? ORDER BY 1,2",
            "SELECT DBMS_METADATA.GET_DDL('CONSTRAINT',CONSTRAINT_NAME,OWNER) FROM ALL_CONSTRAINTS WHERE OWNER=? AND CONSTRAINT_TYPE='R' ORDER BY CONSTRAINT_NAME",
        ] {
            result.push(c.rows(sql, &[schema]).await?);
        }
        for table in ["A_CHILD", "Z_PARENT"] {
            result.push(
                c.rows(&format!("SELECT * FROM {schema}.{table}"), &[])
                    .await?,
            );
        }
        Ok(result)
    }

    // Execute only the synthetic fixture's own native file against the
    // original, now-empty schema, without using the restricted importer.
    async fn replay(c: &mut dm::Session, script: &str) -> Result<()> {
        let mut sql = script::Tokens::new(script, "dm");
        while !sql.rest.trim().is_empty() {
            let start = sql.rest;
            while sql.next()? != ";" {}
            c.exec(start[..start.len() - sql.rest.len() - 1].trim(), &[])
                .await?;
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires a disposable loopback DM8 guest, LOOP_PORT and LOOP_PASS_FILE"]
    async fn native_dm_complete_schema_roundtrip() -> Check {
        let mut p = Profile::new("dm");
        p.name = "dm-schema-roundtrip".into();
        p.host = "127.0.0.1".into();
        p.port = env::var("LOOP_PORT")?.parse()?;
        p.user = "SYSDBA".into();
        p.tls = false;
        let secret = zeroize::Zeroizing::new(fs::read_to_string(
            env::var_os("LOOP_PASS_FILE").ok_or("fixture")?,
        )?);
        p.set_password(secret.trim())?;
        let mut c = dm::Session::open(&p, secret.trim()).await?;
        let schema = format!("DATA73_{:016X}", getrandom::u64().map_err(|_| "nonce")?);
        let path = env::temp_dir().join(format!("{schema}.sql"));
        let create = format!("CREATE SCHEMA {schema} AUTHORIZATION SYSDBA");
        let drop_schema = format!("DROP SCHEMA {schema} CASCADE");
        c.exec(&create, &[]).await?;
        p.database.clone_from(&schema);
        let result: Check = async {
            for ddl in [
                "CREATE TABLE @.Z_PARENT (ID INT NOT NULL, CODE VARCHAR(30) DEFAULT 'it''s,(1)', CHILD_ID INT, CONSTRAINT Z_PK PRIMARY KEY(ID,CODE), CONSTRAINT Z_U UNIQUE(CODE), CONSTRAINT Z_CHECK CHECK(ID > 0))",
                "CREATE TABLE @.A_CHILD (ID INT NOT NULL, PARENT_ID INT, CODE VARCHAR(30), CONSTRAINT A_PK PRIMARY KEY(ID), CONSTRAINT A_FK FOREIGN KEY(PARENT_ID,CODE) REFERENCES @.Z_PARENT(ID,CODE) ON DELETE CASCADE ON UPDATE CASCADE)",
                "ALTER TABLE @.Z_PARENT ADD CONSTRAINT Z_FK FOREIGN KEY(CHILD_ID) REFERENCES @.A_CHILD(ID)",
                "CREATE UNIQUE INDEX @.Z_INDEX ON @.Z_PARENT(CODE DESC, ID ASC)",
                "CREATE INDEX @.A_INDEX ON @.A_CHILD(CODE, PARENT_ID DESC)",
                "COMMENT ON TABLE @.Z_PARENT IS 'Parent''s name'",
                "COMMENT ON COLUMN @.A_CHILD.CODE IS '编号;\n说明'",
                "INSERT INTO @.Z_PARENT(ID) VALUES(7)",
                "INSERT INTO @.A_CHILD VALUES(9,7,'it''s,(1)')",
                "UPDATE @.Z_PARENT SET CHILD_ID=9",
            ] {
                c.exec(&ddl.replace('@', &schema), &[]).await?;
            }
            let before = snapshot(&mut c, &schema).await?;
            let mut plan = Plan::new(Action::Export, None);
            plan.native_ddl = true;
            plan.path = Some(path.clone());
            plan.tables = list(&p).await?;
            assert_eq!(plan.tables.len(), 2);
            assert_eq!(plan.tables[0].name, "A_CHILD");
            plan.meter = meter::Meter::start(&plan, plan.tables.len());
            assert_eq!(execute(&p, &plan).await?, 2);
            let status = plan.meter.snapshot().ok_or("missing progress")?;
            assert_eq!((status.step, status.total, status.rows), (7, 7, 2));
            let script = fs::read_to_string(&path);
            fs::remove_file(&path)?;
            let script = script?;
            assert!(!script.contains("OR REPLACE"));
            assert!(script.find("ALTER TABLE").ok_or("no fk")? > script.rfind("INSERT INTO").ok_or("no data")?);
            c.exec(&drop_schema, &[]).await?;
            c.exec(&create, &[]).await?;
            replay(&mut c, &script).await?;
            let after = snapshot(&mut c, &schema).await?;
            assert_eq!(before, after);
            Ok(())
        }.await;
        c.exec(&drop_schema, &[]).await?;
        result
    }
}
