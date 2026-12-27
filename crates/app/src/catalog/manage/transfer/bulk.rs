//! Run against a fresh loopback server only. All writes target one table
//! created by this test. The caller owns the disposable data directory.
use super::*;
use std::time::{Duration, Instant};

type Check = std::result::Result<(), Box<dyn std::error::Error>>;

fn fixture() -> std::result::Result<(Profile, bool), Box<dyn std::error::Error>> {
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    let pg = match driver.as_str() {
        "postgres" => true,
        "mysql" => false,
        _ => return Err("fixture".into()),
    };
    let mut p = Profile::new(&driver);
    p.name = "bulk".into();
    p.host = "127.0.0.1".into();
    p.user = "demo".into();
    p.protect = false;
    p.tls = false;
    p.port = std::env::var("LOOP_PORT")?.parse()?;
    p.database = if pg { "postgres" } else { "analytics" }.into();
    p.set_password(&std::env::var("LOOP_PASS")?)?;
    Ok((p, pg))
}

async fn snapshot(link: &mut Link, table: &Table, pg: bool) -> Result<Vec<Option<String>>> {
    let fields = columns(link, table, pg, false).await?;
    let sql = select(table, &fields, pg)?;
    macro_rules! read {
        ($c:expr) => {{
            let row = sqlx::query(AssertSqlSafe(sql))
                .fetch_one($c)
                .await
                .map_err(failure)?;
            (0..fields.len())
                .map(|i| row.try_get(i).map_err(failure))
                .collect()
        }};
    }
    match link {
        Link::My(c) => read!(c),
        Link::Pg(c) => read!(c),
        Link::Dm(_) => Err(INVALID),
    }
}

#[tokio::test]
#[ignore = "Requires the same disposable PostgreSQL/MySQL fixture as bulk_roundtrip"]
async fn typed_transfer_loopback() -> Check {
    let (p, pg) = fixture()?;
    let name = format!("fd_types_{:016x}", getrandom::u64().map_err(|_| "random")?);
    let table = Table {
        schema: if pg {
            "public".into()
        } else {
            p.database.clone()
        },
        name: name.clone(),
        comment: String::new(),
        base: true,
    };
    let (types, values) = if pg {
        (
            "b bytea, flags bit(9), stamp timestamp(6) with time zone, special integer[], duration time(6) with time zone",
            "decode('00ff10','hex'), B'001000010', '2026-04-02 15:16:17.123456+05:30', '[0:2]={12,NULL,42}', '23:44:55.000123-03:30'",
        )
    } else {
        (
            "b varbinary(8), flags bit(64), stamp timestamp(6), special point, duration time(6)",
            "X'00FF10', 18446744073709551615, '2026-04-02 15:16:17.123456', POINT(12.25,34.5), '-821:01:02.000123'",
        )
    };
    let mut link = connect(&p, false).await?;
    configure(&mut link, true).await?;
    if !pg {
        exec(&mut link, "SET SESSION time_zone = '+05:30'".into()).await?;
    }
    let dir = std::env::temp_dir().join(&name);
    std::fs::create_dir(&dir)?;
    let full = source(&table, pg)?;
    let create = format!("CREATE TABLE {full} (n decimal(38,8), {types}, memo varchar(40))");
    if let Err(e) = exec(&mut link, create).await {
        std::fs::remove_dir(&dir)?;
        return Err(e.into());
    }
    let result: Check = async {
        exec(&mut link, format!("INSERT INTO {full} VALUES (123456789012345678901234567890.12345678, {values}, NULL)")).await?;
        let expected = snapshot(&mut link, &table, pg).await?;
        if expected[0].as_deref() != Some("123456789012345678901234567890.12345678")
            || expected[2].as_deref() != Some(if pg { "001000010" } else { "1111111111111111111111111111111111111111111111111111111111111111" })
            || expected[6].is_some() {
            return Err("fixture values".into());
        }
        for json in [false, true] {
            let ext = if json { "jsonl" } else { "sql" };
            let path = dir.join(format!("{name}.{ext}"));
            let mut export = Plan::new(Action::Export, Some(table.clone()));
            export.mode = 1;
            export.json = json;
            export.path = Some(path.clone());
            if execute(&p, &export).await? != 1 { return Err("export count".into()); }
            exec(&mut link, format!("DELETE FROM {full}")).await?;
            let mut import = Plan::new(Action::Import, Some(table.clone()));
            import.path = Some(path.clone());
            if execute(&p, &import).await? != 1 || snapshot(&mut link, &table, pg).await? != expected {
                return Err("typed roundtrip".into());
            }
            eprintln!("{} {ext} 7 fields verified", p.driver);
            if json {
                for invalid in [r#"{"n":"0.000000001"}"#, r#"{"stamp":"2026-04-02 15:16:17.1234567"}"#] {
                    std::fs::write(&path, invalid)?;
                    if execute(&p, &import).await != Err(FORMAT) {
                        return Err("precision guard".into());
                    }
                }
                eprintln!("{} rejected decimal and timestamp rounding", p.driver);
            }
        }
        Ok(())
    }.await;
    let dropped = exec(&mut link, format!("DROP TABLE {full}")).await;
    for ext in ["sql", "jsonl"] {
        let path = dir.join(format!("{name}.{ext}"));
        if path.exists() {
            std::fs::remove_file(path)?;
        }
    }
    std::fs::remove_dir(&dir)?;
    dropped?;
    result
}

#[test]
#[ignore = "Opt-in benchmark on a disposable PostgreSQL/MySQL fixture"]
fn bulk_roundtrip() -> Check {
    let (p, pg) = fixture()?;
    let driver = &p.driver;
    let name = format!("fds_bulk_{:08x}", getrandom::u32().map_err(|_| "random")?);
    let table = Table {
        name: name.clone(),
        schema: if pg {
            "public".into()
        } else {
            p.database.clone()
        },
        comment: String::new(),
        base: true,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let mut c=connect(&p,false).await?;
        exec(&mut c,format!("CREATE TABLE {name}(id INTEGER PRIMARY KEY, msg TEXT, note VARCHAR(80))")).await?;
        for batch in 0..100 {
            let mut sql=format!("INSERT INTO {name} VALUES ");
            for i in 0..1000 {
                let id=batch*1000+i;
                let msg=if i%3==0 {"NULL"} else {"'汉字, ''q'' 🐚'"};
                if i>0 {sql.push(',');}
                sql.push_str(&format!("({id},'{}',{msg})","x".repeat(240)));
            }
            exec(&mut c,sql).await?;
        }
        let directory=std::env::temp_dir().join(&name);
        std::fs::create_dir(&directory)?;
        for json in [false,true] {
            let ext=if json {"jsonl"} else {"sql"};
            let path=directory.join(format!("{name}.{ext}"));
            let mut plan=Plan::new(Action::Export,Some(table.clone()));
            plan.mode=1;
            plan.json=json;
            plan.path=Some(path.clone());
            if pg && !json {
                // Dropping the pending read-only transfer must not publish a partial file.
                assert!(tokio::time::timeout(Duration::from_millis(25),execute(&p,&plan)).await.is_err());
                assert!(!path.exists());
                assert_eq!(std::fs::read_dir(&directory)?.count(),0);
            }
            for op in [Action::Export,Action::Import] {
                if op==Action::Import {exec(&mut c,format!("DELETE FROM {name}")).await?;}
                plan.op=op;
                let before=Instant::now();
                let mut gaps=Vec::new();
                let mut last=before;
                let mut beat=tokio::time::interval(Duration::from_millis(4));
                beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let job=execute(&p,&plan);
                tokio::pin!(job);
                let count=loop {
                    tokio::select! {
                        result=&mut job=>break result?,
                        _=beat.tick()=>{ gaps.push(last.elapsed().as_micros()); last=Instant::now(); }
                    }
                };
                let elapsed=before.elapsed().as_millis();
                assert_eq!(count,100000);
                gaps.push(last.elapsed().as_micros());
                gaps.sort_unstable();
                println!("bulk {driver} {ext} {} rows={count} bytes={} ms={elapsed} gap_p95_us={} gap_max_us={}",
                    if op==Action::Export {"export"} else {"import"},path.metadata()?.len(),gaps[gaps.len()*95/100],gaps[gaps.len()-1]);
            }
            let check=format!("SELECT COUNT(*) FROM {name} WHERE LENGTH(msg)=240 AND (note IS NULL OR note='汉字, ''q'' 🐚')");
            let count:i64=match &mut c {
                Link::My(q)=>sqlx::query_scalar(AssertSqlSafe(check)).fetch_one(q).await?,
                Link::Pg(q)=>sqlx::query_scalar(AssertSqlSafe(check)).fetch_one(q).await?,
                Link::Dm(_)=>return Err("fixture".into())
            };
            assert_eq!(count,100000);
            std::fs::remove_file(path)?;
        }
        exec(&mut c,format!("DROP TABLE {name}")).await?;
        std::fs::remove_dir(directory)?;
        Ok(())
    })
}
