//! Actual adapter → preview → staged write → verification → copied SQL roundtrip.
use super::*;

#[test]
#[ignore = "Only run on local disposable SQL fixtures"]
fn grid_type_roundtrip() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    let pg = match driver.as_str() {
        "postgres" => true,
        "mysql" => false,
        _ => return Err("fixture".into()),
    };
    let mut p = Profile::new(&driver);
    p.host = "127.0.0.1".into();
    p.user = "demo".into();
    p.name = "types".into();
    p.tls = false;
    p.protect = false;
    p.port = std::env::var("LOOP_PORT")?.parse()?;
    p.database = if pg { "postgres" } else { "analytics" }.into();
    let pw = zeroize::Zeroizing::new(std::env::var("LOOP_PASS")?);
    p.set_password(&pw)?;
    let name = format!("fds_types_{:08x}", getrandom::u32().map_err(|_| "random")?);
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
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let crate::adapter::Report::Catalog(mut b)=crate::adapter::run(&p,&pw,false,String::new()).await? else{return Err(FAIL)};
        let link=b.link.as_mut().ok_or(FAIL)?;
        let cols=if pg{
            "id BIGINT PRIMARY KEY, amount NUMERIC(65,6), wall TIMESTAMP(3), instant TIMESTAMPTZ(6), duration TIME(6), bytes BYTEA, mask BIT(8), flag BOOLEAN, doc JSONB, network INET, items INT[], tz TIMETZ(3), span INT4RANGE, delta INTERVAL, token UUID, addr MACADDR, shape POINT, ip CIDR, txt XML, flags VARBIT, d DATE"
        }else{
            "id BIGINT UNSIGNED PRIMARY KEY, amount DECIMAL(65,6), wall DATETIME(3), instant TIMESTAMP(6) NULL, duration TIME(6), bytes BLOB, mask BIT(8), flag BOOLEAN, doc JSON, status ENUM('a','b'), tags SET('a','b'), rawval VARBINARY(8), yr YEAR, d DATE, shape POINT"
        };
        let values=if pg{
            vec!["192.168.0.1","{1,2,3}","22:55:30.123+08","[1,7)","1 day","12345678-1234-1234-1234-123456789abc","08:00:2b:01:02:03","(1,2)","192.0.2.0/24","<a/>","000101","2028-02-29"]
        }else{vec!["b","a,b","00FF","2026","2028-02-29","0:0101000000000000000000F03F0000000000000040"]};
        async fn run(link:&mut Link,sql:String)->Result<()>{

            match link{
                Link::Pg(c)=>{sqlx::query(sqlx::AssertSqlSafe(sql)).execute(c).await.map_err(|_|FAIL)?;}
                Link::My(c)=>{sqlx::query(sqlx::AssertSqlSafe(sql)).execute(c).await.map_err(|_|FAIL)?;}
                Link::Dm(_)=>return Err(FAIL)
            }
            Ok(())
        }
        if pg{
            run(link,format!("CREATE TYPE {name}_state AS ENUM ('waiting','ready')")).await?;
        }
        let extra=if pg{format!(", state {name}_state, history {name}_state[]")}else{String::new()};
        run(link,format!("CREATE TABLE {name} ({cols}{extra})")).await?;
        run(link,format!("INSERT INTO {name}(id) VALUES (1)")).await?;
        let data=link.preview(table.clone(),Window::first(10),None).await?;
        assert!(!data.excluded.contains(&true),"{:?}",data.columns);
        for (col,scale,utc) in [(2,3,false),(3,6,true),(4,6,false)]{
            let info=data.info[col].as_ref().ok_or(FAIL)?;
            assert_eq!((info.time_precision,info.utc),(Some(scale),utc));
        }
        let mut inputs=vec!["12345678901234567890123456789012345678901234567890123456789.123456","2026-05-22 09:12:25",if pg{"2026-12-27 06:46:04.120000+00:00"}else{"2026-12-27 06:46:04.120000"},if pg{"09:12:25.000123"}else{"-111:22:33.000123"},if pg{r"\x00ff80"}else{"00FF80"},"00010101",if pg{"true"}else{"1"},r#"{"n":9007199254740993}"#];
        inputs.extend(values);
        if pg{inputs.extend(["ready","{waiting,ready}"]);}
        let mut changes=inputs.iter().enumerate().map(|(i,v)|Ok((Patch::new(&data,0,i+1)?,Some(v.to_string())))).collect::<Result<Vec<_>>>()?;
        if let Link::Pg(c)=link && let Err(e)=sqlx::query("SELECT XMLPARSE(DOCUMENT '<a/>')").execute(c).await{
            if e.as_database_error().is_none_or(|e|e.code().as_deref()!=Some("0A000")){return Err(FAIL)}
            assert!(write_changes(link,&changes,Some(&data.columns),None,None).await.is_err());
            let retry=link.preview(table.clone(),Window::first(10),None).await?;
            assert_eq!(retry.nulls,data.nulls);
            eprintln!("server lacks libxml, verified rollback, retesting XML NULL");
            changes.retain(|(p,_)|p.field.1!="xml");
        }
        write_changes(link,&changes,Some(&data.columns),None,None).await?;
        let mut result=link.preview(table.clone(),Window::first(10),None).await?;
        assert_eq!(result.rows[0][1],inputs[0]);
        assert_eq!(result.rows[0][2],if pg{"2026-05-22 09:12:25"}else{"2026-05-22 09:12:25.000"});
        assert!(result.rows[0][3].starts_with("2026-12-27 06:46:04.12"));
        assert_eq!(result.rows[0][5],inputs[4]);
        assert_eq!(result.rows[0][6],if pg{"00010101"}else{"10101"});
        assert!(result.rows[0][8].contains("9007199254740993"));
        let lossy=Patch::new(&result,0,2)?;
        assert!(lossy.write(link,Some("2026-05-22 09:12:25.123456")).await.is_err());
        result.rows[0][0]="2".to_string();
        run(link,result.insert_sql(pg,0..1,None)?).await?;
        let again=link.preview(table,Window::first(10),None).await?;
        assert_eq!(again.rows.len(),2);
        assert_eq!(again.rows[0][1..],again.rows[1][1..]);
        eprintln!("verified {} {} columns",driver,again.columns.len());
        run(link,format!("DROP TABLE {name}")).await?;
        if pg{run(link,format!("DROP TYPE {name}_state")).await?;}
        Ok(())
    })?;
    Ok(())
}
