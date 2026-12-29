//! Opt-in native egui workflow using only the disposable SQL fixtures.
use super::*;
mod live;
use crate::adapter::Report;
use crate::ui::{database, queries::tests::click_labels};
use egui::PointerButton::{Primary, Secondary};

#[test]
#[ignore = "requires loopback MySQL, PostgreSQL, DM8 and FDSHELL_DM35"]
fn database_form_and_live_menus() -> Result<(), Box<dyn std::error::Error>> {
    for driver in ["mysql", "postgres", "dm"] {
        let profile = crate::catalog::loopback_profile(driver)?;
        let password = profile.password()?;
        let rt = tokio::runtime::Runtime::new()?;
        let ctx = Context::default();
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        app.zh = true;
        let mut draft = Profile::new(driver);
        draft.port = profile.port;
        app.draft = Some(draft);
        app.draft_secret = password.clone();
        let account = format!("type:{}", profile.user);
        click_labels(
            |ui| app.form(ui),
            &[
                ("db.example.com", Primary),
                ("type:127.0.0.1", Primary),
                (l("用户名"), Primary),
                (&account, Primary),
                ("使用 TLS 加密", Primary),
                (l("测试连接"), Primary),
            ],
        );
        let mut scope = app.draft.take().ok_or("draft")?;
        assert_eq!(scope.host, "127.0.0.1");
        assert_eq!(scope.user, profile.user);
        assert!(scope.protect && !scope.tls && !scope.mcp_access);
        assert!(app.check.running());
        let start = std::time::Instant::now();
        while app.check.running() && start.elapsed() < Duration::from_secs(25) {
            if let Some(ok) = app.check.poll() {
                assert!(ok, "{driver} authentication");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!app.check.running());
        scope.name = driver.into();
        scope.id = profile.id;
        let Report::Databases(mut page) =
            app.runtime
                .block_on(crate::adapter::run(&scope, &password, false, String::new()))?
        else {
            return Err("directory".into());
        };
        assert!(page.rows.iter().any(|r| r.0 == profile.database));
        page.filter = profile.database.clone();
        let mut captured = None;
        click_labels(
            |ui| {
                database::directory(ui, &scope, &mut page, false);
                if let Some(event) = ui.data(|d| d.get_temp::<Event>(egui::Id::new("db-operation")))
                {
                    captured = Some(event);
                }
            },
            &[(&profile.database, Secondary), (l("新建查询"), Primary)],
        );
        let event = captured.ok_or("menu")?;
        assert!(matches!(event.intent, Intent::Activate(true)));
        assert_eq!(event.key, (scope.id, profile.database.clone()));
        scope.database = event.key.1;
        let Report::Catalog(browser) =
            app.runtime
                .block_on(crate::adapter::run(&scope, &password, false, String::new()))?
        else {
            return Err("catalog".into());
        };
        assert!(browser.target().same_target(&scope));
        eprintln!(
            "{driver} form → test → directory → query menu → catalog in {} ms",
            start.elapsed().as_millis()
        );
    }
    Ok(())
}

#[test]
fn sql_form_shows_scope_before_data_access() -> Result<(), Box<dyn std::error::Error>> {
    for (driver, theme, width) in [
        ("mysql", egui::Theme::Light, 520.),
        ("postgres", egui::Theme::Dark, 480.),
        ("dm", egui::Theme::Light, 380.),
    ] {
        let ctx = Context::default();
        ctx.set_fonts(crate::desktop_fonts());
        super::theme::install(&ctx);
        ctx.set_theme(theme);
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        for db in ["", "sales"] {
            let mut p = Profile::new(driver);
            p.database = db.into();
            p.mcp_access = true;
            p.protect = false;
            app.draft = Some(p);
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width, 880.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.form(ui));
                },
            );
            let hint = super::super::check::all_sql_targets(driver == "dm");
            let has = frame
                .shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==hint));
            assert_eq!(has, db.is_empty(), "{driver}: {db}");
        }
    }
    Ok(())
}
