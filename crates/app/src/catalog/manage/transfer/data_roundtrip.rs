//! Opt-in, synthetic rows only. Requires a disposable loopback database named
//! data73 for MySQL/PostgreSQL, or the dedicated TLS DM test instance.
use super::*;
use std::{env, fs};

type Check<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn fixture() -> Check<Profile> {
    let driver = env::var("FDSHELL_SQL_FIXTURE")?;
    let mut p = Profile::new(&driver);
    p.name = "data-roundtrip".into();
    p.host = "127.0.0.1".into();
    p.protect = false;
    p.tls = driver == "dm";
    let secret = |key: &str| -> Check<zeroize::Zeroizing<String>> {
        Ok(zeroize::Zeroizing::new(fs::read_to_string(
            env::var_os(key).ok_or("fixture")?,
        )?))
    };
    let key = match driver.as_str() {
        "postgres" | "mysql" => {
            p.port = env::var("LOOP_PORT")?.parse()?;
            p.user = "demo".into();
            p.database = "data73".into();
            "LOOP_PASS_FILE"
        }
        "dm" => {
            p.port = env::var("FDSHELL_MCP_DM_TLS_PORT")?.parse()?;
            p.user = "SYSDBA".into();
            p.database = p.user.clone();
            p.dm_keystore = env::var("FDSHELL_DM_KEYSTORE")?;
            p.set_dm_store_pass(&secret("FDSHELL_DM_KEYSTORE_PASSWORD_FILE")?)?;
            "FDSHELL_DM35"
        }
        _ => return Err("unknown fixture".into()),
    };
    p.set_password(secret(key)?.trim())?;
    Ok(p)
}

async fn read(
    p: &Profile,
    link: &mut Link,
    t: &Table,
    fields: &str,
) -> Result<crate::catalog::Preview> {
    let sql = format!("SELECT {fields} FROM {} LIMIT 10", t.name);
    let plan = crate::query::read::parse_for(&sql, p, std::iter::once(t))?;
    link.execute(plan).await
}

// Only statements generated from this fixture's own fields. Use the engine
// directly, so symmetric mistakes in the exporter/importer cannot cancel out.
async fn replay(link: &mut Link, sql: &str) -> Result<()> {
    if matches!(link, Link::My(_)) {
        exec(link, "SET SESSION time_zone = '+05:30'".into()).await?;
    }
    if matches!(link, Link::Dm(_)) {
        let mut statements = sql.trim().split(";\n");
        for _ in 0..3 {
            exec(
                link,
                statements
                    .next()
                    .ok_or(FORMAT)?
                    .trim_end_matches(';')
                    .to_owned(),
            )
            .await?;
        }
        if statements.next().is_some() {
            return Err(FORMAT);
        }
    } else {
        exec(link, sql.trim().trim_end_matches(';').to_owned()).await?;
    }
    configure(link, false).await
}

async fn native_sequence(p: &Profile, link: &mut Link, t: &Table, full: &str) -> Check {
    // The last generated ID is deliberately different from MAX(id).
    exec(
        link,
        format!("ALTER TABLE {full} ALTER COLUMN id RESTART WITH 19"),
    )
    .await?;
    let mut export = Plan::new(Action::Export, Some(t.clone()));
    export.mode = 2;
    export.native_ddl = true;
    let path = env::temp_dir().join(format!("{}-native.sql", t.name));
    export.path = Some(path.clone());
    export.meter = meter::Meter::start(&export, 1);
    let n = execute(p, &export).await?;
    let status = export.meter.snapshot().ok_or("export progress")?;
    assert_eq!((status.step, status.total, status.rows), (4, 4, n));
    let script = fs::read_to_string(&path);
    fs::remove_file(path)?;
    let script = script?;
    let expected = format!(
        "SELECT pg_catalog.setval(pg_catalog.pg_get_serial_sequence('{full}', 'id')::pg_catalog.regclass, 19, false);"
    );
    if n != 1 || script.lines().last() != Some(expected.as_str()) {
        return Err("native identity state".into());
    }
    exec(
        link,
        format!("ALTER TABLE {full} ALTER COLUMN id RESTART WITH 1"),
    )
    .await?;
    exec(link, expected.trim_end_matches(';').to_owned()).await?;
    let Link::Pg(c) = link else {
        return Err("dialect".into());
    };
    let next: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
        "INSERT INTO {full} DEFAULT VALUES RETURNING id"
    )))
    .fetch_one(c)
    .await?;
    if next != 19 {
        return Err("native next id".into());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires a disposable database and fixture secret files"]
async fn clipboard_query_and_export_replay() -> Check {
    roundtrip(fixture()?).await
}

#[tokio::test]
#[ignore = "requires synthetic fd35 loopback databases"]
async fn three_engine_export_replay() -> Check {
    for driver in ["postgres", "mysql", "dm"] {
        roundtrip(crate::catalog::loopback_profile(driver)?).await?;
        eprintln!("export and replay {driver} passed");
    }
    Ok(())
}

async fn roundtrip(p: Profile) -> Check {
    let mut link = connect(&p, false).await?;
    configure(&mut link, true).await?;
    let mut name = format!("data73_{:016x}", getrandom::u64().map_err(|_| "random")?);
    let pg = p.driver == "postgres";
    let dm = p.driver == "dm";
    if dm {
        name.make_ascii_uppercase();
    }
    let t = Table {
        name: name.clone(),
        schema: if pg {
            "public".into()
        } else {
            p.database.clone()
        },
        comment: String::new(),
        base: true,
    };
    let full = source(&t, p.driver != "mysql")?;
    let (id, types, values) = match p.driver.as_str() {
        "postgres" => (
            "BIGINT GENERATED ALWAYS AS IDENTITY",
            "bytea, flags bit(9), stamp timestamptz, extra_col integer[]",
            "decode('0001ff','hex'), B'001000010', '2026-12-21 10:12:13.123456+02:00', '[0:2]={1,NULL,42}'",
        ),
        "mysql" => (
            "BIGINT UNSIGNED AUTO_INCREMENT",
            "varbinary(16), flags bit(64), stamp timestamp(6), extra_col datetime(6)",
            "X'0001FF', 18446744073709551615, '2026-12-21 10:12:13.123456', '2026-12-21 10:12:13.123456'",
        ),
        "dm" => (
            "BIGINT IDENTITY(1,1)",
            "VARBINARY(16), flags BIT, stamp TIMESTAMP(9) WITH TIME ZONE, extra_col TIMESTAMP(9)",
            "HEXTORAW('0001FF'), 1, TO_TIMESTAMP_TZ('2026-12-21 10:12:13.123456789 +05:30','YYYY-MM-DD HH24:MI:SS.FF9 TZH:TZM'), TO_TIMESTAMP('2026-12-21 10:12:13.123456789','YYYY-MM-DD HH24:MI:SS.FF9')",
        ),
        _ => return Err("fixture".into()),
    };
    let create = format!(
        "CREATE TABLE {full} (id {id} PRIMARY KEY, note varchar(40), \
         n decimal(38,8), payload {types}, missing integer)"
    );
    exec(&mut link, create).await?;
    let path = env::temp_dir().join(format!("{name}.sql"));
    let mut written = false;
    let result: Check = async {
        let insert = format!(
            "INSERT INTO {full} (note,n,payload,flags,stamp,extra_col) \
             VALUES ('a''b 二', 123456789012345678901234567890.12345678, {values})"
        );
        exec(&mut link, insert).await?;
        let original = read(&p, &mut link, &t, "*").await?;
        let selection =
            "note AS txt, id AS original_id, n, payload, flags, stamp, extra_col, missing";
        let alias = read(&p, &mut link, &t, selection).await?;
        let cell = original.rows.first().ok_or("missing fixture row")?;
        if cell[2] != "123456789012345678901234567890.12345678" || !original.nulls[0][7] {
            return Err("unexpected fixture projection".into());
        }
        let mut export = Plan::new(Action::Export, Some(t.clone()));
        export.mode = 1;
        export.path = Some(path.clone());
        export.meter = meter::Meter::start(&export, 1);
        let n = execute(&p, &export).await?;
        written = true;
        let status = export.meter.snapshot().ok_or("export progress")?;
        if (status.step, status.total, status.rows) != (3, 3, n) {
            return Err("export progress".into());
        }
        if n != 1 {
            return Err("export count".into());
        }
        let copied = original.insert_sql_for(&p.driver, 0..1, None)?;
        let projected = alias.insert_sql_for(&p.driver, 0..1, None)?;
        let exported = fs::read_to_string(&path)?;
        for (mode, sql) in [
            ("grid", &copied),
            ("alias", &projected),
            ("file", &exported),
        ] {
            for native in [false, true] {
                eprintln!("{} {mode} native={native}", p.driver);
                exec(&mut link, format!("DELETE FROM {full}")).await?;
                if native {
                    replay(&mut link, sql).await?;
                } else if mode == "file" {
                    let mut import = Plan::new(Action::Import, Some(t.clone()));
                    import.path = Some(path.clone());
                    import.meter = meter::Meter::start(&import, 0);
                    if execute(&p, &import).await? != 1 {
                        return Err("import count".into());
                    }
                    let status = import.meter.snapshot().ok_or("import progress")?;
                    let bytes = exported.len() as u64;
                    if (status.input, status.rows) != (Some((bytes, bytes)), 1) {
                        return Err("import progress".into());
                    }
                } else if script::submit(&p, sql).await? != 1 {
                    return Err("paste count".into());
                }
                let actual = read(&p, &mut link, &t, "*").await?;
                if original.rows != actual.rows || original.nulls != actual.nulls {
                    return Err("roundtrip mismatch".into());
                }
            }
        }
        if pg {
            native_sequence(&p, &mut link, &t, &full).await?;
        }
        Ok(())
    }
    .await;
    let dropped = exec(&mut link, format!("DROP TABLE {full}")).await;
    if written {
        fs::remove_file(path)?;
    }
    dropped?;
    result
}
