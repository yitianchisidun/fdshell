//! Verify the inspected definition, exported script and imported catalog agree.
use super::*;
type Check<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn reject_unscoped_objects_and_unsafe_sequence_options() -> Result<()> {
    let table = Table {
        schema: "public".into(),
        name: "items".into(),
        base: true,
        comment: String::new(),
    };
    let valid = r#"CREATE TABLE public.items (id integer GENERATED ALWAYS AS IDENTITY (START WITH -2 INCREMENT BY -3 MINVALUE -200 MAXVALUE -1 CACHE 2 CYCLE), note text COLLATE "C");
        COMMENT ON COLUMN public.items.note IS E'it''s \\safe';"#;
    let parsed = decode(valid, &table, true)?;
    let sql = creation(&table, &parsed, true, false)?;
    assert!(sql[0].contains("START WITH -2 INCREMENT BY -3"));
    assert_eq!(
        sql[1],
        r#"COMMENT ON COLUMN "public"."items"."note" IS E'it''s \\safe'"#
    );
    for bad in [
        valid.replace("START WITH -2", "SEQUENCE NAME other"),
        valid.replace("CACHE 2", "CACHE now()"),
        valid.replace("items.note", "other.note"),
        valid.replace("items.note", "items.missing"),
        valid.replace("public.items", "other.items"),
        format!("{valid} DROP TABLE x;"),
    ] {
        assert!(decode(&bad, &table, true).is_err());
    }
    let dm = r#"CREATE TABLE "public"."items" ("x" INT); COMMENT ON COLUMN "public"."items"."x" IS 'a''b';"#;
    let cloned = super::super::dm_clone(&table, dm, "new")?;
    assert_eq!(
        cloned[1],
        r#"COMMENT ON COLUMN "public"."new"."x" IS 'a''b'"#
    );
    let mysql = "CREATE TABLE items (a bit(3) DEFAULT b'110', b int unsigned)";
    assert!(
        decode(mysql, &table, false)?.columns[0]
            .1
            .ends_with("b'110'")
    );
    assert!(decode(&mysql.replace("110", "12"), &table, false).is_err());
    Ok(())
}

fn profile() -> Check<Profile> {
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    let mut p = Profile::new(&driver);
    p.host = "127.0.0.1".into();
    p.name = "ddl".into();
    p.protect = false;
    p.tls = driver == "dm";
    if p.tls {
        let file = |key: &str| -> Check<zeroize::Zeroizing<String>> {
            Ok(zeroize::Zeroizing::new(std::fs::read_to_string(
                std::env::var(key)?,
            )?))
        };
        p.user = "SYSDBA".into();
        p.database = p.user.clone();
        p.port = std::env::var("FDSHELL_MCP_DM_TLS_PORT")?.parse()?;
        p.dm_keystore = std::env::var("FDSHELL_DM_KEYSTORE")?;
        p.set_dm_store_pass(&file("FDSHELL_DM_KEYSTORE_PASSWORD_FILE")?)?;
        p.set_password(file("FDSHELL_DM35")?.trim())?;
    } else {
        if !matches!(driver.as_str(), "postgres" | "mysql") {
            return Err("fixture".into());
        }
        p.user = "demo".into();
        p.port = std::env::var("LOOP_PORT")?.parse()?;
        p.database = "ddl73".into();
        p.set_password(&zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?))?;
    }
    Ok(p)
}

#[tokio::test]
#[ignore = "Disposable loopback database ddl73 or isolated DM8 TLS instance only"]
async fn ddl_catalog_roundtrip() -> Check {
    let p = profile()?;
    let pg = p.driver == "postgres";
    let dm = p.driver == "dm";
    let mut link = connect(&p, false).await?;
    let name = format!("ddl73_{:08x}", getrandom::u32().map_err(|_| "random")?);
    let t = Table {
        schema: if pg {
            "public".into()
        } else {
            p.database.clone()
        },
        name: if dm {
            name.to_ascii_uppercase()
        } else {
            name.clone()
        },
        comment: String::new(),
        base: true,
    };
    let full = source(&t, pg || dm)?;
    let path = std::env::temp_dir().join(format!("{name}.sql"));
    let fields = if pg {
        r#"(id integer GENERATED ALWAYS AS IDENTITY (START WITH 7 INCREMENT BY 3 CACHE 4) PRIMARY KEY, seq bigserial, txt text COLLATE "C", prices numeric(8,-1)[][], duration interval day to second(5), stamp timestamp(3) with time zone)"#
    } else if dm {
        "(ID BIGINT IDENTITY(3,2) NOT NULL, TXT VARCHAR(64), AMT DECIMAL(20,8), TS TIMESTAMP(6) WITH TIME ZONE, NOT CLUSTER PRIMARY KEY(ID))"
    } else {
        "(id bigint unsigned AUTO_INCREMENT PRIMARY KEY, txt varchar(60) COLLATE utf8mb4_bin COMMENT 'it''s a name', bits bit(6) DEFAULT b'101', amt decimal(20,8), kind enum('a','b''s'), KEY idx(txt(10) DESC)) DEFAULT CHARSET=utf8mb4 COMMENT='table''s note'"
    };
    exec(&mut link, format!("CREATE TABLE {full} {fields}")).await?;
    let mut wrote = false;
    let result: Check = async {
        if pg || dm {
            exec(&mut link, format!("COMMENT ON TABLE {full} IS 'a''b'")).await?;
            exec(
                &mut link,
                format!("COMMENT ON COLUMN {full}.txt IS '列;\n说明'"),
            )
            .await?;
        }
        if pg || dm {
            exec(
                &mut link,
                format!("CREATE UNIQUE INDEX {name}_idx ON {full} (txt DESC)"),
            )
            .await?;
        }
        let ddl = schema::definition(&mut link, &t).await?;
        let required: &[&str] = if pg {
            &[
                "numeric(8,-1)[][]",
                "START WITH 7 INCREMENT BY 3",
                "CACHE 4",
                "bigserial",
                "COLLATE \"C\"",
                "COMMENT ON COLUMN",
                "COMMENT ON TABLE",
                "CREATE UNIQUE INDEX",
            ]
        } else if dm {
            &[
                "IDENTITY",
                "COMMENT ON TABLE",
                "COMMENT ON COLUMN",
                "WITH TIME ZONE",
                "CREATE UNIQUE",
                "DESC",
            ]
        } else {
            &[
                "unsigned",
                "enum(",
                "utf8mb4_bin",
                "bit(6)",
                "COMMENT",
                "DESC",
            ]
        };
        for marker in required {
            if !ddl.contains(marker) {
                return Err(format!("missing {marker}").into());
            }
        }
        let mut out = Plan::new(Action::Export, Some(t.clone()));
        out.mode = 0;
        out.path = Some(path.clone());
        dispatch(&mut link, &p, &out).await?;
        wrote = true;
        if std::fs::read_to_string(&path)? != format!("{};\n", ddl.trim_end_matches(';')) {
            return Err("export mismatch".into());
        }
        exec(&mut link, format!("DROP TABLE {full}")).await?;
        let mut load = Plan::new(Action::Import, Some(t.clone()));
        load.path = Some(path.clone());
        load.with_ddl = true;
        dispatch(&mut link, &p, &load).await?;
        if schema::definition(&mut link, &t).await? != ddl {
            return Err("catalog mismatch".into());
        }
        if pg {
            let mut dst = connect(&p, false).await?;
            exec(&mut dst, "BEGIN".into()).await?;
            exec(&mut dst, "SAVEPOINT before_ddl".into()).await?;
            if !prepare(&mut link, &mut dst, &t, &t, true, true)
                .await?
                .is_empty()
            {
                return Err("unexpected changes".into());
            }
            exec(&mut dst, "ROLLBACK TO SAVEPOINT before_ddl".into()).await?;
            exec(&mut dst, "ROLLBACK".into()).await?;
        }
        Ok(())
    }
    .await;
    if wrote {
        std::fs::remove_file(path)?;
    }
    drop(link);
    let cleanup = exec(
        &mut connect(&p, false).await?,
        format!("DROP TABLE IF EXISTS {full}"),
    )
    .await;
    result?;
    cleanup?;
    Ok(())
}

#[tokio::test]
#[ignore = "Disposable PostgreSQL loopback database ddl73 only"]
async fn pg_comments_in_nondefault_schema() -> Check {
    let mut p = profile()?;
    if p.driver != "postgres" {
        return Err("requires PostgreSQL fixture".into());
    }
    p.mcp_access = true;
    let mut link = connect(&p, false).await?;
    let nonce = getrandom::u32().map_err(|_| "random")?;
    let t = Table {
        schema: format!("DDL 73 {nonce:x}"),
        name: format!("Mixed_{nonce:x}"),
        comment: "stale tree label".into(),
        base: true,
    };
    let same = Table {
        schema: "public".into(),
        ..t.clone()
    };
    let owner = ident(&t.schema, true)?;
    let full = source(&t, true)?;
    let other = source(&same, true)?;
    let path = std::env::temp_dir().join(format!("ddl73-scope-{nonce:x}.sql"));
    exec(&mut link, format!("CREATE SCHEMA {owner}")).await?;
    let mut wrote = false;
    let mut created_public = false;
    let result: Check = async {
        exec(&mut link, format!("CREATE TABLE {other} (id integer)")).await?;
        created_public = true;
        exec(
            &mut link,
            format!(r#"CREATE TABLE {full} (id integer, "A""列" text)"#),
        )
        .await?;
        exec(&mut link, format!("CREATE INDEX note_idx ON {full}(id)")).await?;
        let note = "中文'.;\\\n".repeat(170);
        for (target, text) in [
            (format!(r#"COLUMN {full}."A""列""#), "last"),
            (format!("COLUMN {full}.id"), "first"),
            (format!("TABLE {full}"), &note[..]),
        ] {
            let literal = schema::literal(text, true)?;
            exec(&mut link, format!("COMMENT ON {target} IS {literal}")).await?;
        }
        let ddl = schema::definition(&mut link, &t).await?;
        let idx = ddl.find("CREATE INDEX").ok_or("missing index")?;
        let tab = ddl
            .find(&format!("COMMENT ON TABLE {full}"))
            .ok_or("missing table comment")?;
        let id = ddl
            .find(&format!("COMMENT ON COLUMN {full}.id IS 'first'"))
            .ok_or("missing id comment")?;
        let last = ddl
            .find(&format!(r#"COMMENT ON COLUMN {full}."A""列" IS 'last'"#))
            .ok_or("missing last column comment")?;
        assert!(idx < tab && tab < id && id < last);
        assert!(
            !schema::definition(&mut link, &same)
                .await?
                .contains("COMMENT ON")
        );
        assert_eq!(schema::ddl(&p, &t).await?, ddl);
        assert_eq!(schema::snapshot(&p, &t).await?.ddl, ddl);
        let tool = crate::mcp::providers::TOOLS
            .iter()
            .find(|tool| tool.name == "fdshell_sql_catalog")
            .ok_or("catalog tool")?;
        let mut assembled = String::new();
        p.protect = true;
        for page in 1..=10 {
            let args = serde_json::json!({"action":"ddl","schema":t.schema,"table":t.name,"page":page.to_string()});
            let raw = tool.execute(p.clone(), &args.to_string()).await?;
            let payload: serde_json::Value = serde_json::from_str(&raw)?;
            assembled.push_str(
                payload["rows"][0]["sql"]
                    .as_str()
                    .ok_or("missing MCP SQL")?,
            );
            if payload["next"].is_null() {
                assert!(page > 1);
                break;
            }
            assert_eq!(payload["next"], page + 1);
        }
        assert_eq!(assembled, ddl);
        p.protect = false;
        let mut out = Plan::new(Action::Export, Some(t.clone()));
        out.mode = 0;
        out.path = Some(path.clone());
        dispatch(&mut link, &p, &out).await?;
        wrote = true;
        assert_eq!(std::fs::read_to_string(&path)?, format!("{ddl}\n"));
        exec(&mut link, format!("DROP TABLE {full}")).await?;
        let mut load = Plan::new(Action::Import, Some(t.clone()));
        load.path = Some(path.clone());
        load.with_ddl = true;
        dispatch(&mut link, &p, &load).await?;
        assert_eq!(schema::definition(&mut link, &t).await?, ddl);
        Ok(())
    }.await;
    if wrote {
        std::fs::remove_file(path)?;
    }
    drop(link);
    let mut cleanup = connect(&p, false).await?;
    if created_public {
        exec(&mut cleanup, format!("DROP TABLE {other}")).await?;
    }
    exec(&mut cleanup, format!("DROP TABLE IF EXISTS {full}")).await?;
    exec(&mut cleanup, format!("DROP SCHEMA {owner}")).await?;
    result
}

#[tokio::test]
#[ignore = "Empty disposable PostgreSQL or MySQL databases ddl73 and restore73 only"]
async fn whole_database_native_restore() -> Check {
    let p = profile()?;
    let mut q = p.clone();
    q.database = "restore73".into();
    let pg = p.driver == "postgres";
    if !(pg || p.driver == "mysql") || !list(&p).await?.is_empty() || !list(&q).await?.is_empty() {
        return Err("requires empty databases".into());
    }
    let mut link = connect(&p, false).await?;
    let mut dest = connect(&q, false).await?;
    let tag = getrandom::u32().map_err(|_| "nonce")?;
    let namespace = format!(r#""Archive {tag:x}""#);
    let prefix = if pg {
        format!("{namespace}.")
    } else {
        String::new()
    };
    let child = format!("{prefix}a_orders");
    let owner = format!("{prefix}z_owner");
    let path = std::env::temp_dir().join(format!("ddl73-native-{tag:x}.sql"));
    let mut wrote = false;
    let result: Check = async {
        if pg {
            exec(&mut link, format!("CREATE SCHEMA {namespace}")).await?;
        }
        exec(&mut link,format!("CREATE TABLE {owner} (id integer PRIMARY KEY, latest integer, label varchar(80) NOT NULL UNIQUE)")).await?;
        let opts = if pg { "" } else { " COMMENT='table note'" };
        let detail = if pg { "" } else { " COMMENT 'column note'" };
        exec(&mut link,format!("CREATE TABLE {child} (
                  id integer PRIMARY KEY, own integer NOT NULL, note varchar(80) DEFAULT 'a,b(c)'{detail},
                  qty integer NOT NULL DEFAULT 7, CONSTRAINT positive CHECK (qty>0),
                  CONSTRAINT uq_item UNIQUE(own,note),
                  CONSTRAINT own_fk FOREIGN KEY (own) REFERENCES {owner}(id) ON DELETE CASCADE
                ){opts}")).await?;
        exec(&mut link,format!("ALTER TABLE {owner} ADD CONSTRAINT latest_fk FOREIGN KEY(latest) REFERENCES {child}(id) ON DELETE SET NULL")).await?;
        exec(
            &mut link,
            format!("CREATE INDEX ix_multi ON {child}(qty DESC,own)"),
        )
        .await?;
        if pg {
            for sql in [
                format!("CREATE UNIQUE INDEX ix_expr ON {child}(lower(note)) INCLUDE(qty) WHERE qty>1"),
                format!("COMMENT ON TABLE {child} IS 'table note'"),
                format!("COMMENT ON COLUMN {child}.note IS 'column note'"),
                format!("COMMENT ON INDEX {namespace}.ix_multi IS 'index note'"),
                format!("COMMENT ON CONSTRAINT own_fk ON {child} IS 'foreign note'"),
            ] {
                exec(&mut link, sql).await?;
            }
        } else {
            exec(
                &mut link,
                format!("CREATE UNIQUE INDEX ix_expr ON {child}((LOWER(note))) COMMENT 'index note'"),
            )
            .await?;
        }
        exec(
            &mut link,
            format!("INSERT INTO {owner} (id,label) VALUES (1,'owner')"),
        )
        .await?;
        exec(
            &mut link,
            format!("INSERT INTO {child} (id,own) VALUES (2,1)"),
        )
        .await?;
        exec(&mut link, format!("UPDATE {owner} SET latest=2 WHERE id=1")).await?;
        let mut out = Plan::new(Action::Export, None);
        out.mode = 2;
        out.tables = list(&p).await?;
        out.path = Some(path.clone());
        assert_eq!(out.tables.len(), 2);
        assert_eq!(out.tables[0].name, "a_orders");
        assert!(execute(&p, &out).await.is_err() && !path.exists());
        out.native_ddl = true;
        let rows = execute(&p, &out).await?;
        wrote = true;
        let sql = std::fs::read_to_string(&path)?;
        assert_eq!(rows, 2);
        assert_eq!(sql.matches("FOREIGN KEY").count(), 2);
        assert!(
            sql.find("ALTER TABLE").ok_or("missing late constraints")?
                > sql.rfind("INSERT INTO").ok_or("missing rows")?
        );
        let default_qty = if pg { "DEFAULT 7" } else { "DEFAULT '7'" };
        for key in [
            "table note",
            "column note",
            "index note",
            "ix_expr",
            "ix_multi",
            "CHECK",
            "PRIMARY KEY",
            default_qty,
            "uq_item",
        ] {
            if !sql.contains(key) {
                return Err(format!("missing {key}").into());
            }
        }
        // Only execute the synthetic script generated here in a clean loopback
        // database. Production imports continue to parse the restricted grammar.
        match &mut dest {
            Link::Pg(c) => sqlx::raw_sql(AssertSqlSafe(sql.as_str()))
                .execute(c)
                .await
                .map(|_| ())?,
            Link::My(c) => sqlx::raw_sql(AssertSqlSafe(sql.as_str()))
                .execute(c)
                .await
                .map(|_| ())?,
            _ => return Err("unexpected driver".into()),
        };
        let tables = list(&q).await?;
        assert_eq!(tables.len(), 2);
        for (source, restored) in out.tables.iter().zip(tables.iter()) {
            assert_eq!(
                schema::ddl(&p, source).await?,
                schema::ddl(&q, restored).await?
            );
        }
        let check = format!(
            "SELECT note FROM {child} c JOIN {owner} z ON c.own=z.id AND c.id=z.latest WHERE c.qty=7"
        );
        let value: String = match &mut dest {
            Link::Pg(c) => {
                sqlx::query_scalar(AssertSqlSafe(check))
                    .fetch_one(c)
                    .await?
            }
            Link::My(c) => {
                sqlx::query_scalar(AssertSqlSafe(check))
                    .fetch_one(c)
                    .await?
            }
            _ => return Err("unexpected driver".into()),
        };
        assert_eq!(value, "a,b(c)");
        Ok(())
    }.await;
    if wrote {
        std::fs::remove_file(&path)?;
    }
    for db in [&mut link, &mut dest] {
        let drop_fk = if pg {
            "DROP CONSTRAINT"
        } else {
            "DROP FOREIGN KEY"
        };
        for sql in [
            format!("ALTER TABLE {owner} {drop_fk} latest_fk"),
            format!("DROP TABLE IF EXISTS {child}"),
            format!("DROP TABLE IF EXISTS {owner}"),
        ] {
            let _ = exec(db, sql).await;
        }
        if pg {
            exec(db, format!("DROP SCHEMA IF EXISTS {namespace}")).await?;
        }
    }
    result?;
    assert!(list(&p).await?.is_empty() && list(&q).await?.is_empty());
    Ok(())
}
