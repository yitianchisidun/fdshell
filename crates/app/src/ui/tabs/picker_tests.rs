use super::*;
use crate::model::Environment;
use egui::{Event, Key, Modifiers, pos2};

pub(super) fn setup(
    ctx: &egui::Context,
) -> Result<(Desktop, Vec<u64>), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut app = Desktop::from_book(rt, ctx, None, Default::default(), String::new());
    let mut ids = Vec::new();
    for (id, name, env) in [
        (11, "West", Environment::Test),
        (12, "East", Environment::Prod),
    ] {
        let mut p = Profile::new("postgres");
        p.id = id;
        p.name = name.into();
        p.environment = Some(env);
        p.host = "host.invalid".into();
        p.user = "private_user".into();
        p.database = "store".into();
        let mut doc = crate::query::Document::new(&p, None, "orders".into());
        doc.source = Some(("sales".into(), "orders".into()));
        doc.text = "SELECT 'not_in_search'".into();
        app.book.profiles.push(p);
        app.shell.invalidate_navigation();
        let key = app.queries.insert(doc)?;
        app.focus_query(key);
        ids.push(key);
    }
    Ok((app, ids))
}

fn frame(ctx: &egui::Context, app: &mut Desktop, events: Vec<Event>) -> egui::FullOutput {
    frame_at(ctx, app, events, 580.)
}

pub(super) fn frame_at(
    ctx: &egui::Context,
    app: &mut Desktop,
    events: Vec<Event>,
    width: f32,
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(width, 360.),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| app.tabs(ui));
            });
        },
    )
}

pub(super) fn click(pos: egui::Pos2) -> Vec<Event> {
    let mut events = vec![Event::PointerMoved(pos)];
    for pressed in [true, false] {
        events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
    }
    events
}
fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn search_switches_between_identical_query_titles_by_source()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = egui::Context::default();
    let (mut app, ids) = setup(&ctx)?;
    for events in [
        vec![],
        click(pos2(34., 25.)),
        vec![],
        vec![],
        click(pos2(100., 75.)),
        vec![Event::Text("west store sales orders".into())],
    ] {
        frame(&ctx, &mut app, events);
    }
    assert_eq!(app.shell.tabs.filter, "west store sales orders");
    assert_eq!(app.queries.active, Some(ids[1]));
    frame(&ctx, &mut app, vec![key(Key::Enter)]);
    assert_eq!(app.queries.active, Some(ids[0]));
    assert!(!egui::Popup::is_any_open(&ctx));
    assert_eq!(app.queries.open.len(), 2);
    assert!(
        app.queries
            .open
            .values()
            .all(|d| !d.busy && d.doc.text == "SELECT 'not_in_search'")
    );
    Ok(())
}

#[test]
fn tab_scope_only_uses_the_bound_database_and_public_labels()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = egui::Context::default();
    let (mut app, ids) = setup(&ctx)?;
    let tab = Tab::Query(ids[0]);
    assert!(app.matches_tab(tab, "west store orders sales"));
    assert!(!app.matches_tab(tab, "east orders"));
    for term in ["host.invalid", "private_user", "not_in_search"] {
        assert!(!app.matches_tab(tab, term));
    }
    let mut target = app.book.profiles[0].clone();
    target.database = "archive:2026".into();
    app.queries
        .open
        .get_mut(&ids[0])
        .ok_or("missing")?
        .retarget(&target);
    assert!(app.matches_tab(tab, "archive:2026 west"));
    assert!(!app.matches_tab(tab, "store"));
    app.book.profiles[0].user = "new".into();
    assert!(!app.matches_tab(tab, "archive"));
    Ok(())
}

#[test]
fn keyboard_can_reach_the_last_hidden_result_without_closing_tabs()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = egui::Context::default();
    let (mut app, ids) = setup(&ctx)?;
    for i in 0..16 {
        let mut doc = app.queries.open[&ids[0]].doc.clone();
        doc.title = format!("draft {i}");
        let id = app.queries.insert(doc)?;
        app.focus_query(id);
    }
    let last = app.queries.active;
    app.focus_query(ids[1]);
    let opened = app.shell.tabs.opened.clone();
    assert_eq!(opened.len(), 20);
    for events in [
        vec![],
        click(pos2(34., 25.)),
        vec![],
        vec![],
        vec![key(Key::ArrowUp)],
        vec![key(Key::Enter)],
    ] {
        frame(&ctx, &mut app, events);
    }
    assert_eq!(app.queries.active, last);
    assert_eq!(app.shell.tabs.opened, opened);
    Ok(())
}

#[test]
fn tab_picker_frames() -> Result<(), Box<dyn std::error::Error>> {
    let Some(dir) = std::env::var_os("FDSHELL_PICKER_PREVIEW") else {
        return Ok(());
    };
    let root = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (theme, name) in [(egui::Theme::Light, "light"), (egui::Theme::Dark, "dark")] {
        let ctx = egui::Context::default();
        let (mut app, _) = setup(&ctx)?;
        add_tables(&mut app)?;
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        crate::ui::theme::install(&ctx);
        ctx.set_theme(theme);
        crate::ui::theme::reduce_motion(&ctx, true);
        let mut cap = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
        for (i, events) in [
            vec![],
            vec![],
            click(pos2(34., 25.)),
            vec![],
            vec![],
            vec![],
        ]
        .into_iter()
        .enumerate()
        {
            let out = frame(&ctx, &mut app, events);
            let path = root.join(format!("tabs-{name}-flat.png"));
            cap.push(&ctx, &out, (i == 5).then_some(path.as_path()))?;
        }
        crate::ui::theme::glass::set_enabled(&ctx, true);
        for (i, events) in [
            vec![],
            vec![key(Key::ArrowDown)],
            vec![key(Key::ArrowDown)],
            vec![],
            vec![Event::Text("items".into())],
            vec![],
            vec![],
        ]
        .into_iter()
        .enumerate()
        {
            let out = frame(&ctx, &mut app, events);
            let path = root.join(format!("tabs-{name}-{i}.png"));
            cap.push(&ctx, &out, matches!(i, 3 | 6).then_some(path.as_path()))?;
        }
        app.book.profiles[0].name = "West · inventory-long-connection-name".into();
        for scale in [1.25, 1.5, 1.75, 2.] {
            ctx.set_pixels_per_point(scale);
            for i in 0..4 {
                let out = frame_at(&ctx, &mut app, vec![], 335.);
                let path = root.join(format!("tabs-{name}-{scale}.png"));
                cap.push(&ctx, &out, (i == 3).then_some(path.as_path()))?;
            }
        }
    }
    Ok(())
}

pub(super) fn add_tables(app: &mut Desktop) -> Result<(), Box<dyn std::error::Error>> {
    use crate::catalog::{Browser, List, Preview};
    app.book.hide_schema = true;
    for p in &app.book.profiles {
        let list = List {
            tables: vec![],
            stats: vec![],
            index: 0,
            more: false,
        };
        let mut b = Browser::from_page(list, None, p, 0);
        b.display_fixture(Preview::fixture());
        app.shell
            .tabs
            .open(Tab::Table(p.id, b.slot().ok_or("slot")?));
        app.databases.insert(p.id, Box::new(b));
    }
    Ok(())
}

#[test]
fn same_table_hidden_schema_and_ambiguous_enter() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = egui::Context::default();
    let (mut app, ids) = setup(&ctx)?;
    add_tables(&mut app)?;
    for events in [
        vec![],
        click(pos2(34., 25.)),
        vec![],
        vec![],
        vec![Event::Text("items ".into())],
        vec![key(Key::Enter)],
    ] {
        frame(&ctx, &mut app, events);
    }
    assert!(egui::Popup::is_any_open(&ctx));
    assert_eq!(app.queries.active, Some(ids[1]));
    frame(&ctx, &mut app, vec![Event::Text("wEsT public".into())]);
    frame(&ctx, &mut app, vec![key(Key::Enter)]);
    assert_eq!(app.selected_tab(), Some(Tab::Table(11, 1)));
    assert_eq!(app.queries.open.len(), 2);
    assert!(app.probe.is_none());
    Ok(())
}

#[test]
fn escape_and_no_results_keep_the_working_tab() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = egui::Context::default();
    let (mut app, ids) = setup(&ctx)?;
    for events in [
        vec![],
        click(pos2(34., 25.)),
        vec![],
        vec![],
        vec![Event::Text("not_in_search".into())],
        vec![key(Key::ArrowDown)],
        vec![key(Key::Enter)],
    ] {
        frame(&ctx, &mut app, events);
    }
    assert!(egui::Popup::is_any_open(&ctx));
    frame(&ctx, &mut app, vec![key(Key::Escape)]);
    assert!(!egui::Popup::is_any_open(&ctx));
    assert_eq!(app.queries.active, Some(ids[1]));
    Ok(())
}
