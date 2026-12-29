//! Exercise the form picker without opening a desktop database tab.
use super::*;
use crate::ui::{
    ops_lab::{TestResult, scene},
    test_frame::Capture,
    theme,
};
use egui::{Event, PointerButton, Pos2, Rect};

#[test]
fn sql_scope_picker_is_explicit_and_reversible() -> TestResult {
    let root = std::env::var_os("FDSHELL_DM_FORM_SHOTS").map(std::path::PathBuf::from);
    let rt = Runtime::new()?;
    for (driver, glass, dark, width) in [
        ("mysql", false, false, 362.),
        ("postgres", true, false, 486.),
        ("dm", true, true, 362.),
    ] {
        let ctx = scene();
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        theme::glass::set_enabled(&ctx, glass);
        theme::reduce_motion(&ctx, true);
        let mut capture = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
        let mut state = Check::default();
        let mut profile = Profile::new(driver);
        profile.mcp_access = true;
        let fetch = l(if driver == "dm" {
            "获取模式列表"
        } else {
            "获取库列表"
        });
        let all = all_sql_targets(driver == "dm");
        let mut requests = 0;
        let mut allowed = false;
        let mut selection = String::new();
        let mut draw = |events,
                        name: &str,
                        allowed: bool,
                        selection: &mut String|
         -> Result<egui::FullOutput, Box<dyn std::error::Error>> {
            let out = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 366.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if state.sql_scope(ui, &mut profile, None, allowed).is_some() {
                            assert!(allowed);
                            requests += 1;
                            state.scope_page = Some(Page {
                                login: None,
                                handoff: None,
                                index: 0,
                                more: true,
                                filter: String::new(),
                                visible: false,
                                rows: ["analytics", "dev", "orders"]
                                    .into_iter()
                                    .map(|s| (s.to_owned(), String::new(), String::new()))
                                    .collect(),
                            });
                        }
                    });
                },
            );
            selection.clone_from(&profile.database);
            if let (Some(root), Some(cap)) = (&root, &mut capture) {
                let path = root.join(format!("scope-{driver}-{name}.png"));
                cap.push(&ctx, &out, (!name.is_empty()).then_some(path.as_path()))?;
            }
            Ok(out)
        };
        let locate = |out: &egui::FullOutput, label: &str| {
            out.shapes
                .iter()
                .rev()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.pos + t.galley.size() / 2.)
                    }
                    _ => None,
                })
                .ok_or_else(|| format!("{driver}: no {label}"))
        };
        let mut press = |pos: Pos2, allowed: bool, name: &str, selected: &mut String| {
            let button = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Default::default(),
            };
            draw(vec![Event::PointerMoved(pos)], "", allowed, selected)?;
            draw(vec![button(true)], "", allowed, selected)?;
            draw(vec![button(false)], "", allowed, selected)?;
            for _ in 0..8 {
                draw(vec![], "", allowed, selected)?;
            }
            draw(vec![], name, allowed, selected)
        };
        let first = press(Pos2::new(2., 2.), allowed, "blank", &mut selection)?;
        let y = locate(&first, all)?.y;
        let arrow = Pos2::new(width - 24., y);
        let menu = press(arrow, allowed, "blocked", &mut selection)?;
        let _ = press(locate(&menu, fetch)?, allowed, "", &mut selection)?;
        let _ = press(Pos2::new(2., 2.), allowed, "", &mut selection)?;
        allowed = true;
        let menu = press(arrow, allowed, "menu", &mut selection)?;
        let rows = press(locate(&menu, fetch)?, allowed, "rows", &mut selection)?;
        assert!(selection.is_empty());
        press(
            locate(&rows, "orders")?,
            allowed,
            "selected",
            &mut selection,
        )?;
        assert_eq!(selection, "orders");
        let menu = press(arrow, allowed, "restricted", &mut selection)?;
        press(locate(&menu, all)?, allowed, "cleared", &mut selection)?;
        assert!(selection.is_empty());
        press(Pos2::new(62., y), allowed, "", &mut selection)?;
        draw(
            vec![Event::Text("billing".into())],
            "typed",
            allowed,
            &mut selection,
        )?;
        assert_eq!(selection, "billing");
        assert_eq!(requests, 1);
    }
    Ok(())
}

#[test]
#[ignore = "Read-only disposable loopback SQL directory"]
fn sql_scope_directory_without_saved_database() -> TestResult {
    let driver = std::env::var("FDSHELL_SCOPE_DRIVER")?;
    let mut profile = if driver == "postgres" {
        let mut p = Profile::new("postgres");
        p.host = "127.0.0.1".into();
        p.name = "loopback".into();
        p.user = "demo".into();
        p.port = std::env::var("LOOP_PORT")?.parse()?;
        p.tls = false;
        let pass = Zeroizing::new(std::fs::read_to_string(
            std::env::var_os("LOOP_PASS_FILE").ok_or("password file")?,
        )?);
        p.set_password(pass.trim())?;
        p
    } else {
        crate::catalog::loopback_profile(&driver)?
    };
    profile.database.clear();
    profile.mcp_access = true;
    let rt = Runtime::new()?;
    let ctx = scene();
    let mut state = Check::default();
    state.load_scope(&ctx, &rt, &profile, "", true, Cursor::default());
    let start = std::time::Instant::now();
    while state.running() {
        let _ = state.poll();
        assert!(start.elapsed().as_secs() < 45);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if let Some(Err(e)) = state.result {
        return Err(e.into());
    }
    let page = state.scope_page.ok_or("no page")?;
    assert!(!page.rows.is_empty() && page.rows.len() <= 200);
    assert!(page.login.is_none() && page.handoff.is_none() && profile.database.is_empty());
    eprintln!(
        "{} entries in {}ms",
        page.rows.len(),
        start.elapsed().as_millis()
    );
    Ok(())
}
