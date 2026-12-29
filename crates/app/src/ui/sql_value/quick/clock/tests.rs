use super::*;
use crate::ui::{egui, localize as l};

type Test = Result<(), Box<dyn std::error::Error>>;

fn sample() -> Result<u64, Box<dyn std::error::Error>> {
    let stamp = SYSTEMTIME {
        wYear: 2026,
        wMonth: 12,
        wDay: 29,
        wHour: 1,
        wMinute: 15,
        wSecond: 53,
        wMilliseconds: 694,
        ..Default::default()
    };
    Ok(u64::from(winsafe::SystemTimeToFileTime(&stamp)?) + 8375)
}

#[test]
fn same_instant_preserves_offset_day_and_precision() -> Test {
    let ticks = sample()?;
    for (ty, time, utc, scale, expected) in [
        (
            "timestamptz",
            "10:32:18.941+00",
            true,
            3,
            "2026-12-29 01:15:53.694+00",
        ),
        ("timestamptz", "", true, 6, "2026-12-29 01:15:53.694837+00"),
        (
            "timestamptz",
            "10:32:18.941+08",
            true,
            6,
            "2026-12-29 09:15:53.694837+08",
        ),
        (
            "timestamptz",
            "10:32:18-04:30",
            true,
            0,
            "2026-12-28 20:45:53-04:30",
        ),
        ("timetz", "10:32:18+05:45", false, 2, "07:00:53.69+05:45"),
        ("timetz", "10:32:18-00:30:20", false, 0, "00:45:33-00:30:20"),
        ("timetz", "10:32:18+0630", false, 0, "07:45:53+0630"),
        ("timetz", "10:32:18Z", false, 1, "01:15:53.6Z"),
        ("timestamp", "", true, 0, "2026-12-29 01:15:53"),
        ("timestamp", "", true, 6, "2026-12-29 01:15:53.694837"),
        (
            "TIMESTAMP(9) WITH TIME ZONE",
            "01:03:00.002 +08:00",
            false,
            9,
            "2026-12-29 09:15:53.694837500 +08:00",
        ),
        (
            "DATETIME WITH TIME ZONE",
            "",
            false,
            3,
            "2026-12-29 01:15:53.694 +00:00",
        ),
    ] {
        let clock = Clock::at(ticks, ty, time, utc).ok_or("clock")?;
        assert_eq!(clock.value(&super::super::base_type(ty), scale), expected);
    }
    let pg = Clock::at(ticks, "timestamptz", "", true).ok_or("utc")?;
    assert_eq!(pg.midnight(3), "00:00:00.000+00");
    let local = local_equivalent("2026-12-29", "01:15:53.694837+00").ok_or("local")?;
    for ty in ["datetime", "timestamp", "timestamp with local time zone"] {
        let clock = Clock::at(ticks, ty, "", false).ok_or("wall")?;
        assert_eq!(clock.value(ty, 6), local);
        assert!(!clock.zoned());
    }
    Ok(())
}

#[test]
fn opening_keeps_the_server_time_only_now_replaces_it() -> Test {
    let ctx = egui::Context::default();
    crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
    crate::ui::theme::install(&ctx);
    let original = "2026-11-23 10:32:18.941+00";
    let mut next = None;
    let mut target = egui::Pos2::ZERO;
    for i in 0..5 {
        let mut input = egui::RawInput::default();
        if i >= 2 {
            input.events.push(egui::Event::PointerMoved(target));
            if i >= 3 {
                input.events.push(egui::Event::PointerButton {
                    pos: target,
                    button: egui::PointerButton::Primary,
                    pressed: i == 3,
                    modifiers: Default::default(),
                });
            }
        }
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(256.);
                next = super::super::time_picker(ui, "timestamptz", original, None, None, 410.);
            });
        });
        assert!(out.shapes.iter().any(
            |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="10:32:18.941+00 UTC")
        ));
        target = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == l("现在") => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .ok_or("now button")?;
        if i < 4 {
            assert_eq!(next, None);
        }
    }
    let now = next.ok_or("no replacement")?;
    assert!(now.ends_with("+00"));
    assert_eq!(now.len(), original.len());
    Ok(())
}

#[test]
#[ignore = "Only run against a disposable loopback SQL fixture"]
fn time_picker_server_roundtrip() -> Test {
    let driver = std::env::var("FDSHELL_SQL_FIXTURE")?;
    assert!(matches!(driver.as_str(), "mysql" | "postgres" | "dm"));
    let mut p = crate::model::Profile::new(&driver);
    p.host = "127.0.0.1".into();
    p.port = std::env::var("LOOP_PORT")?.parse()?;
    p.user = "demo".into();
    p.database = if driver == "postgres" {
        "postgres".into()
    } else {
        std::env::var("LOOP_DB").unwrap_or_else(|_| "analytics".into())
    };
    p.tls = false;
    let pw = zeroize::Zeroizing::new(if driver == "dm" {
        p.user = "SYSDBA".into();
        p.database = p.user.clone();
        std::fs::read_to_string(std::env::var("FDSHELL_DM35")?)?
    } else {
        std::env::var("LOOP_PASS")?
    });
    let instant = sample()?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        match crate::adapter::sql_link(&p, pw.trim()).await? {
            crate::catalog::Link::Pg(mut c) => {
                for (zone, suffix) in [
                    ("UTC", "+00"),
                    ("Asia/Kathmandu", "+05:45"),
                    ("America/New_York", "-05"),
                ] {
                    sqlx::query("SELECT set_config('TimeZone',$1,false)")
                        .bind(zone)
                        .execute(&mut c)
                        .await?;
                    let v: String = sqlx::query_scalar(
                        "SELECT '2026-11-23 10:32:18.941+00'::timestamptz(3)::text",
                    )
                    .fetch_one(&mut c)
                    .await?;
                    assert!(v.ends_with(suffix));
                    let clock =
                        Clock::at(instant, "timestamptz", &v[11..], true).ok_or("pg clock")?;
                    let candidate = clock.value("timestamptz", 6);
                    let (read, correct): (String, bool) = sqlx::query_as(
                        "SELECT $1::text::timestamptz(6)::text,
                         $1::text::timestamptz(6)='2026-12-29 01:15:53.694837+00'::timestamptz",
                    )
                    .bind(&candidate)
                    .fetch_one(&mut c)
                    .await?;
                    assert_eq!(candidate, read);
                    assert!(correct);
                    eprintln!("verified {zone} {read}");
                }
            }
            crate::catalog::Link::My(mut c) => {
                let clock = Clock::at(instant, "timestamp", "", true).ok_or("mysql clock")?;
                let candidate = clock.value("timestamp", 6);
                sqlx::query("CREATE TEMPORARY TABLE clock_test (v TIMESTAMP(6))")
                    .execute(&mut c)
                    .await?;
                sqlx::query("INSERT INTO clock_test(v) VALUES (?)")
                    .bind(&candidate)
                    .execute(&mut c)
                    .await?;
                let (read, zone): (String, String) =
                    sqlx::query_as("SELECT CAST(v AS CHAR), @@session.time_zone FROM clock_test")
                        .fetch_one(&mut c)
                        .await?;
                assert_eq!(candidate, read);
                assert_eq!(zone, "+00:00");
                eprintln!("verified MySQL {read} {zone}");
            }
            crate::catalog::Link::Dm(mut c) => {
                // The result of SELECT TO_TIMESTAMP_TZ(...) has a default
                // scale of six. Exercise typed JDBC assignments like the editor.
                let id = getrandom::u32().map_err(|_| "random id")?;
                let name = format!("FDS_CLOCK_{id:08X}");
                c.exec(
                    &format!("CREATE TABLE {name} (V TIMESTAMP(9) WITH TIME ZONE)"),
                    &[],
                )
                .await?;
                let result = async {
                    let query = format!("SELECT V FROM {name}");
                    let initial = "2026-11-23 10:32:18.941002123 -07:00";
                    c.exec(
                        &format!("INSERT INTO {name} (V) VALUES (?)"),
                        &[(Some(initial), false)],
                    )
                    .await?;
                    let rows = c.rows(&query, &[]).await?;
                    let original = rows[0][0].as_deref().ok_or("no timestamp")?;
                    if original != initial {
                        return Err("DM8 initial timestamp precision");
                    }
                    let clock =
                        Clock::at(instant, "timestamp with time zone", &original[11..], false)
                            .ok_or("dm clock")?;
                    let candidate = clock.value("timestamptz", 9);
                    c.exec(
                        &format!("UPDATE {name} SET V=?"),
                        &[(Some(&candidate), false)],
                    )
                    .await?;
                    let saved = c.rows(&query, &[]).await?;
                    let read = saved[0][0].as_deref().ok_or("no timestamp")?;
                    eprintln!("verified DM8 {read}");
                    if candidate != read || read != "2026-12-28 18:15:53.694837500 -07:00" {
                        return Err("DM8 edit timestamp precision");
                    }
                    Ok(())
                }
                .await;
                c.exec(&format!("DROP TABLE {name}"), &[]).await?;
                result?;
            }
        }
        Ok(())
    })
}
