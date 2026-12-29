use super::*;
#[test]
fn migration_reuses_only_matching_batch_statements() -> Result<()> {
    let column = Spec {
        name: "payload".into(),
        raw: "blob".into(),
        size: 0,
        scale: 0,
        nullable: true,
        key: 0,
        generated: false,
    };
    for target in [Mysql, Pg, Dm] {
        let job = Job {
            table: Table {
                schema: "src".into(),
                name: "items".into(),
                comment: String::new(),
                base: true,
            },
            types: vec![mapping(&column, Mysql, target)?],
            columns: vec![column.clone()],
            ddl: String::new(),
            dest: target.full("dst", "items")?,
        };
        let mut inserts = Inserts::new(&job, target);
        let batch = inserts.statement(128)?;
        assert!(Arc::ptr_eq(&batch, &inserts.statement(128)?));
        let tail = inserts.statement(2)?;
        assert_eq!(&*tail, job.insert(target, 2)?);
        assert_eq!(
            tail.matches(if target == Pg { '$' } else { '?' }).count(),
            2
        );
        assert_eq!(inserts.statement(128)?, batch);
    }
    Ok(())
}

fn profile(engine: Engine) -> Result<Profile> {
    crate::catalog::loopback_profile(match engine {
        Mysql => "mysql",
        Pg => "postgres",
        Dm => "dm",
    })
}
async fn pair(a: Engine, b: Engine) -> Result<()> {
    let p = profile(a)?;
    let target = profile(b)?;
    let name = format!(
        "fd35_{a:?}_{b:?}_{}",
        getrandom::u64().map_err(|_| INVALID)?
    )
    .to_lowercase();
    let t = Table {
        schema: if a == Pg {
            "public".into()
        } else {
            p.database.clone()
        },
        name: name.clone(),
        base: true,
        comment: String::new(),
    };
    let dest = Table {
        schema: if b == Pg {
            "public".into()
        } else {
            target.database.clone()
        },
        ..t.clone()
    };
    let mut src = connect(&p, false).await?;
    let mut dst = connect(&target, false).await?;
    let query = format!(
        "SELECT {}; SELECT 7; SELECT 7; SELECT {}",
        i64::MIN,
        i64::MAX
    );
    let parsed = crate::query::read::parse_for(&query, &p, std::iter::empty())?;
    let batch = src.execute(parsed).await?;
    assert_eq!(
        batch.rows,
        [i64::MIN, 7, 7, i64::MAX].map(|v| [v.to_string()])
    );
    let table = a.full(&t.schema, &t.name)?;
    let out = b.full(&dest.schema, &dest.name)?;
    let (binary, hex) = match a {
        Mysql => ("VARBINARY(16)", "X'00FF10'"),
        Pg => ("BYTEA", "decode('00FF10','hex')"),
        Dm => ("VARBINARY(16)", "HEXTORAW('00FF10')"),
    };
    let cols = ["id", "title", "price", "binval", "issued", "memo"]
        .map(|n| a.quote(n))
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    let [id, title, price, bin, issued, memo] = cols.as_slice() else {
        return Err(INVALID);
    };
    let ts = if a == Mysql {
        "DATETIME(6)"
    } else {
        "TIMESTAMP(6)"
    };
    command(&mut src,&format!("CREATE TABLE {table} ({id} BIGINT PRIMARY KEY,{title} VARCHAR(120) NOT NULL,{price} DECIMAL(28,6),{bin} {binary},{issued} {ts},{memo} VARCHAR(100))")).await?;
    let result=async{
 command(&mut src,&format!("INSERT INTO {table} VALUES(9007199254740993,'中文 O''Brien',1234567890123456789.123456,{hex},'2026-01-02 03:04:05.123456',NULL)")).await?;
 let extra=(1..=129).map(|i|format!("({i},'extra',NULL,NULL,NULL,NULL)")).collect::<Vec<_>>().join(", ");
 command(&mut src,&format!("INSERT INTO {table} VALUES {extra}")).await?;
 let mut plan=Plan::new(Action::Migrate,None);plan.destination=Some(target.clone());plan.tables=vec![t];
 let bp=inspect(&p,&plan,&mut src,&mut dst).await?;
 assert_eq!(bp.lines.len(),6);
 assert_eq!(bp.jobs[0].columns[0].key,1);
 plan.mapping=Some(bp);
 plan.mode=0;assert_eq!(run(&p,&plan).await,Err(CHANGED));plan.mode=2;
 plan.meter=meter::Meter::start(&plan,plan.tables.len());
 assert_eq!(run(&p,&plan).await?,130);
 let status=plan.meter.snapshot().ok_or(INVALID)?;
 assert_eq!((status.step,status.total,status.rows),(2,2,130));
 assert!(matches!(inspect(&p,&plan,&mut src,&mut dst).await,Err(CONFLICT)));
 let job=&plan.mapping.as_ref().ok_or(INVALID)?.jobs[0];
 let read=format!("{} WHERE {}=9007199254740993", Job{table:dest,..job.clone()}.select(b)?,b.quote("id")?);
 macro_rules! row{($c:expr)=>{{
 let r=sqlx::query(AssertSqlSafe(read)).fetch_one($c).await.map_err(failure)?;
 (0..6).map(|i|r.try_get::<Option<String>,_>(i).map_err(failure)).collect::<Result<Vec<_>>>()?
 }};}
 let values=match &mut dst{Link::Pg(c)=>row!(c),Link::My(c)=>row!(c),Link::Dm(c)=>c.rows(&read,&[]).await?.pop().ok_or(INVALID)?};
 assert_eq!(dm::at(&values,0),"9007199254740993");assert_eq!(dm::at(&values,1),"中文 O'Brien");assert_eq!(dm::at(&values,2),"1234567890123456789.123456");
 assert_eq!(dm::at(&values,3).to_uppercase(),"00FF10");assert_eq!(dm::at(&values,4),"2026-01-02 03:04:05.123456");assert_eq!(values[5],None);
 Ok(())
 }.await;
    let _ = command(&mut src, &format!("DROP TABLE {table}")).await;
    let _ = command(&mut dst, &format!("DROP TABLE {out}")).await;
    result
}
#[tokio::test]
#[ignore = "requires three disposable loopback fixtures and FDSHELL_DM35"]
async fn migration_loopback_matrix() {
    let mut failures = vec![];
    for (a, b) in [
        (Pg, Mysql),
        (Mysql, Pg),
        (Dm, Mysql),
        (Mysql, Dm),
        (Pg, Dm),
        (Dm, Pg),
    ] {
        let result = pair(a, b).await;
        eprintln!("{a:?} → {b:?} {result:?}");
        if result.is_err() {
            failures.push((a, b));
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[tokio::test]
#[ignore = "disposable DM8 only"]
async fn dm_loopback_catalog_and_clone() -> Result<()> {
    let p = profile(Dm)?;
    let mut link = connect(&p, false).await?;
    let Link::Dm(c) = &mut link else {
        return Err(INVALID);
    };
    assert!(c.schemas(None, false, "").await?.contains(&p.database));
    let t = Table {
        schema: p.database.clone(),
        name: format!("FD_QUERY_{}", std::process::id()),
        base: true,
        comment: String::new(),
    };
    let name = Dm.full(&t.schema, &t.name)?;
    let clone = Table {
        name: format!("{}_COPY", t.name),
        ..t.clone()
    };
    let copy = Dm.full(&clone.schema, &clone.name)?;
    command(
        &mut link,
        &format!("CREATE TABLE {name} (ID BIGINT IDENTITY(1,1) PRIMARY KEY, TITLE VARCHAR(32))"),
    )
    .await?;
    let res = async {
        for i in 0..3 {
            command(
                &mut link,
                &format!("INSERT INTO {name}(TITLE) VALUES ('q{i}')"),
            )
            .await?;
        }
        let page = link.list(0, None, false, &t.name).await?;
        assert!(page.tables.iter().any(|x| x.base && x.name == t.name));
        for (n, query) in [
            format!("SELECT ID,TITLE FROM {name} WHERE ID = 2 LIMIT 5"),
            format!("EXPLAIN SELECT * FROM {name} LIMIT 20"),
            format!(
                "SELECT TITLE,COUNT(*) AS TOTAL FROM {name} GROUP BY TITLE ORDER BY TITLE LIMIT 20"
            ),
        ]
        .iter()
        .enumerate()
        {
            let parsed = crate::query::read::parse_for(query, &p, [&t].into_iter())?;
            let v = link.execute(parsed).await?;
            match n {
                0 => assert_eq!(v.rows[0], ["2", "q1"]),
                1 => assert!(!v.steps.is_empty()),
                _ => assert_eq!(v.rows.len(), 3),
            }
        }
        let mut plan = Plan::new(Action::Create, Some(t.clone()));
        plan.name = clone.name.clone();
        plan.clone_ddl = Some(crate::catalog::edit::actions::definition(&mut link, &t).await?);
        super::super::run(&mut link, &p, &plan).await?;
        let Link::Dm(c) = &mut link else {
            return Err(INVALID);
        };
        let m = dm::metadata(c, &clone).await?;
        assert_eq!(m.pk, [0]);
        assert!(m.info[0].as_ref().is_some_and(|i| i.automatic));
        Ok(())
    }
    .await;
    let _ = command(&mut link, &format!("DROP TABLE {copy}")).await;
    let _ = command(&mut link, &format!("DROP TABLE {name}")).await;
    res
}

#[tokio::test]
#[ignore = "requires disposable loopback PostgreSQL and MySQL"]
async fn mysql_preflight_rejects_folded_columns() -> Result<()> {
    let p = profile(Pg)?;
    let mut src = connect(&p, false).await?;
    let mut plan = Plan::new(Action::Migrate, None);
    plan.destination = Some(profile(Mysql)?);
    let name = format!("fd44_{}", getrandom::u64().map_err(|_| INVALID)?);
    let table = Pg.full("public", &name)?;
    command(
        &mut src,
        &format!(r#"CREATE TABLE {table} (id int, "ID" int)"#),
    )
    .await?;
    plan.tables.push(Table {
        schema: "public".into(),
        name,
        base: true,
        comment: String::new(),
    });
    let result = review(&p, &plan).await;
    command(&mut src, &format!("DROP TABLE {table}")).await?;
    assert!(matches!(result, Err(types::INCOMPATIBLE)));
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable loopback PostgreSQL with a fixture role allowed to create roles"]
async fn pg_preflight_rejects_partial_column_access() -> Result<()> {
    let p = profile(Pg)?;
    let mut src = connect(&p, false).await?;
    let name = format!("fd44_{}", getrandom::u64().map_err(|_| INVALID)?);
    let table = Pg.full("public", &name)?;
    command(&mut src, "BEGIN").await?;
    command(&mut src, &format!("CREATE ROLE {name} NOLOGIN")).await?;
    command(
        &mut src,
        &format!("CREATE TABLE {table} (id INT, internal_note TEXT)"),
    )
    .await?;
    command(&mut src, &format!("GRANT SELECT(id) ON {table} TO {name}")).await?;
    command(&mut src, &format!("SET LOCAL ROLE {name}")).await?;
    let mut plan = Plan::new(Action::Migrate, None);
    let dst = profile(Mysql)?;
    let mut target = connect(&dst, false).await?;
    plan.destination = Some(dst);
    plan.tables.push(Table {
        schema: "public".into(),
        name,
        base: true,
        comment: String::new(),
    });
    let result = inspect(&p, &plan, &mut src, &mut target).await;
    command(&mut src, "ROLLBACK").await?;
    assert!(matches!(result, Err(INVALID)));
    Ok(())
}
