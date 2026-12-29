//! Standalone desktop stress fixtures. No credentials, file operations or network traffic.
use super::picker_tests::{click, frame_at, setup};
use super::*;
use crate::ui::theme;
use egui::{Event, Key, Modifiers, pos2};
use std::time::Instant;
type Check = Result<(), Box<dyn std::error::Error>>;

fn fill(app: &mut Desktop, n: usize) -> Result<Vec<u64>, &'static str> {
    let original = app
        .queries
        .open
        .values()
        .next()
        .ok_or("no fixture")?
        .doc
        .clone();
    let mut ids = Vec::new();
    for i in 0..n {
        let mut doc = original.clone();
        doc.title = format!("仓库检索 · {i:04}");
        let key = app.queries.insert(doc)?;
        app.focus_query(key);
        let v = crate::catalog::Preview::fixture();
        let d = app.queries.open.get_mut(&key).ok_or("missing draft")?;
        d.view = Some(crate::query::Results::new(&v));
        d.result = Some(v);
        ids.push(key);
    }
    Ok(ids)
}

fn mark(stage: &str) {
    eprintln!("MEM {stage}");
    std::thread::sleep(std::time::Duration::from_millis(90));
}
fn sample(stage: &str, mut draw: impl FnMut(usize)) {
    let mut times = Vec::new();
    for i in 0..108 {
        let start = Instant::now();
        draw(i);
        if i >= 8 {
            times.push(start.elapsed().as_micros());
        }
    }
    times.sort_unstable();
    eprintln!(
        "TIME {stage} p50={} p95={} max={} us",
        times[49], times[94], times[99]
    );
}

#[test]
#[ignore = "Run with scripts/bench_tabs.ps1 to record process memory"]
fn many_tabs_probe() -> Check {
    let ctx = egui::Context::default();
    let (mut app, _) = setup(&ctx)?;
    crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
    theme::install(&ctx);
    theme::reduce_motion(&ctx, true);
    let glass = std::env::var("FDSHELL_BENCH_GLASS").as_deref() == Ok("on");
    theme::glass::set_enabled(&ctx, glass);
    for (i, driver) in [
        "ssh", "mysql", "redis", "docker", "mqtt", "kafka", "rocketmq", "rabbitmq", "dm",
    ]
    .into_iter()
    .enumerate()
    {
        let mut p = Profile::new(driver);
        p.id = 100 + i as u64;
        p.name = format!("Lab-{driver}");
        app.shell.tabs.open(Tab::Connection(p.id));
        app.book.profiles.push(p);
    }
    app.shell.invalidate_navigation();
    app.shell.tabs.open(Tab::Audit);
    let draw = |app: &mut Desktop, events| {
        let out = frame_at(&ctx, app, events, 1130.);
        let _ = std::hint::black_box(ctx.tessellate(out.shapes, out.pixels_per_point));
    };
    sample("small", |_| draw(&mut app, vec![]));
    mark("base");
    let mut ids = fill(&mut app, 128)?;
    mark("128");
    ids.extend(fill(&mut app, 128)?);
    mark("256");
    sample("strip", |_| draw(&mut app, vec![]));
    sample("switch", |i| {
        let k = ids[(i * 37) % ids.len()];
        app.focus_query(k);
        app.poll_queries(&ctx);
        draw(&mut app, vec![]);
        assert_eq!(
            app.queries.open[&k].result.as_ref().map(|v| v.rows.len()),
            Some(100)
        );
    });
    sample("pair", |i| {
        app.focus_query(ids[i % 2]);
        draw(&mut app, vec![]);
    });
    draw(&mut app, click(pos2(34., 25.)));
    draw(&mut app, vec![]);
    draw(&mut app, vec![Event::Text("west store sales 仓库".into())]);
    assert!(!app.shell.tabs.filter.is_empty());
    sample("filtered", |_| draw(&mut app, vec![]));
    draw(
        &mut app,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert!(!egui::Popup::is_any_open(&ctx));
    mark("switched");
    for id in ids {
        app.close_now(&ctx, Tab::Query(id));
    }
    assert_eq!(app.queries.open.len(), 2);
    draw(&mut app, vec![]);
    mark("closed");
    for _ in 0..3 {
        for id in fill(&mut app, 128)? {
            app.close_now(&ctx, Tab::Query(id));
        }
        draw(&mut app, vec![]);
        mark("cycle");
    }
    Ok(())
}

#[test]
fn strip_stays_anchored_and_reveals_a_hidden_target() {
    let mut tabs = Tabs::default();
    for id in 1..=40 {
        tabs.open(Tab::Query(id));
    }
    let end = tabs.visible(5, Some(Tab::Query(40)));
    assert_eq!(end[0], Tab::Query(36));
    for n in [38, 36, 39, 37] {
        assert_eq!(tabs.visible(5, Some(Tab::Query(n))), end);
    }
    assert_eq!(
        tabs.visible(3, Some(Tab::Query(30))),
        [Tab::Query(30), Tab::Query(31), Tab::Query(32)]
    );
    assert_eq!(tabs.close(Tab::Query(31)), Some(Tab::Query(32)));
    assert_eq!(
        tabs.visible(3, Some(Tab::Query(32))),
        [Tab::Query(30), Tab::Query(32), Tab::Query(33)]
    );
    assert!(tabs.visible(0, Some(Tab::Query(28))).is_empty());
    assert_eq!(tabs.visible(1, Some(Tab::Query(28))), [Tab::Query(28)]);
}

#[test]
fn compact_results_keep_nulls_order_search_and_unsaved_edits() -> Check {
    let ctx = egui::Context::default();
    let (mut app, _) = setup(&ctx)?;
    let ids = fill(&mut app, 4)?;
    let key = ids[3];
    let d = app.queries.open.get_mut(&key).ok_or("draft")?;
    d.doc.text.push_str(" -- 本地改动");
    d.edited();
    d.search = "温度".into();
    let view = d.view.as_mut().ok_or("view")?;
    let v = d.result.as_mut().ok_or("active")?;
    v.rows[2][2] = "温度 🌡\n\0".into();
    v.rows[2][3].clear();
    v.nulls[2][4] = true;
    v.rows[2][4] = "NULL".into();
    view.sort(v, (0, Some(true)));
    view.filter(v, &d.search, None);
    let expected = (v.rows.clone(), v.nulls.clone(), view.rows.clone());
    assert_eq!(expected.2.len(), 1);
    for _ in 0..4 {
        app.focus_query(ids[0]);
        app.focus_query(ids[1]);
        assert!(app.queries.open[&key].result.is_none());
        app.focus_query(key);
        let d = &app.queries.open[&key];
        assert!(d.dirty());
        assert_eq!(d.search, "温度");
        let v = d.result.as_ref().ok_or("restored")?;
        assert_eq!(v.rows, expected.0);
        assert_eq!(v.nulls, expected.1);
        assert_eq!(d.view.as_ref().ok_or("view")?.rows, expected.2);
    }
    app.focus_query(ids[1]);
    app.focus_query(ids[0]);
    app.close_now(&ctx, Tab::Query(key));
    assert_eq!(app.queries.closing, Some(key));
    assert_eq!(app.queries.active, Some(ids[0]));
    app.queries.closing = None;
    app.detach_database(11);
    app.focus_query(key);
    let d = &app.queries.open[&key];
    assert!(d.result.is_none() && d.view.is_none() && d.dirty());
    Ok(())
}

#[test]
fn background_results_and_cache_follow_their_owner() -> Check {
    let ctx = egui::Context::default();
    let (mut app, ids) = setup(&ctx)?;
    super::picker_tests::add_tables(&mut app)?;
    let key = ids[0];
    let mut v = crate::catalog::Preview::fixture();
    v.rows[0][2] = "后台结果".into();
    app.databases.get_mut(&11).ok_or("db")?.reply = Some((key, Ok(v)));
    app.poll_queries(&ctx);
    assert_eq!(app.queries.active, Some(ids[1]));
    assert!(app.queries.open[&key].result.is_none());
    app.focus_query(key);
    assert_eq!(
        app.queries.open[&key]
            .result
            .as_ref()
            .ok_or("restored")?
            .rows[0][2],
        "后台结果"
    );
    app.filter_tabs("west orders");
    assert_eq!(
        app.shell.tabs.filtered.as_ref().ok_or("hits")?.1,
        [Tab::Query(key)]
    );
    app.book.profiles[0].name = "North".into();
    app.shell.invalidate_navigation();
    app.filter_tabs("west orders");
    assert!(app.shell.tabs.filtered.as_ref().ok_or("hits")?.1.is_empty());
    app.filter_tabs("north orders");
    assert_eq!(
        app.shell.tabs.filtered.as_ref().ok_or("hits")?.1,
        [Tab::Query(key)]
    );
    app.dismiss_query(key);
    app.filter_tabs("north orders");
    assert!(app.shell.tabs.filtered.as_ref().ok_or("hits")?.1.is_empty());
    Ok(())
}

#[test]
fn narrow_results_restore_order_and_filtered_positions_after_switching() -> Check {
    use crate::catalog::{PackedRows, Preview};
    let mut v = Preview::fixture();
    for row in &mut v.rows {
        row.truncate(8);
    }
    for flags in &mut v.nulls {
        flags.truncate(8);
    }
    v.columns.truncate(8);
    v.rows[8][4] = "检索目标".into();
    v.nulls[84][5] = true;
    let expected = (v.rows.clone(), v.nulls.clone());
    let mut view = crate::query::Results::new(&v);
    view.filter(&v, "检索目标", Some(4));
    assert_eq!(view.rows, [8]);
    view.sort(&mut v, (0, Some(true)));
    assert_eq!(view.rows, [91]);
    let packed = PackedRows::pack(&mut v, &mut Default::default()).ok_or("narrow result")?;
    assert!(v.rows.is_empty() && v.nulls.is_empty());
    packed.restore(&mut v, Default::default());
    view.sort(&mut v, (1, Some(false)));
    view.sort(&mut v, (1, None));
    assert_eq!(view.rows, [8]);
    assert_eq!(v.rows, expected.0);
    assert_eq!(v.nulls, expected.1);
    v.nulls.pop();
    view.sort(&mut v, (0, Some(true)));
    assert_eq!(v.rows, expected.0);
    assert_eq!(v.nulls.len(), 99);
    Ok(())
}

#[test]
fn mixed_widths_and_large_values_round_trip_without_retaining_large_cells() -> Check {
    use crate::catalog::{PackedRows, Preview};
    let mut v = Preview::fixture();
    v.rows[0][0] = "x".repeat(32 * 1024);
    let mut reuse = Default::default();
    let first = PackedRows::pack(&mut v, &mut reuse).ok_or("dense")?;
    let mut second = Preview::fixture();
    second.rows.truncate(90);
    second.nulls.truncate(90);
    let mut other = Default::default();
    let small = PackedRows::pack(&mut second, &mut other).ok_or("small")?;
    small.restore(&mut second, reuse);
    assert_eq!(second.rows[0][0], "0");
    assert!(second.rows[0][0].capacity() < 1024);
    first.restore(&mut v, other);
    assert_eq!(v.rows[0][0].len(), 32 * 1024);
    assert_eq!(v.rows.len(), 100);
    let mut ragged = Preview::fixture();
    ragged.rows[3].pop();
    assert!(PackedRows::pack(&mut ragged, &mut Default::default()).is_none());
    assert_eq!(ragged.rows[3].len(), 23);
    ragged.rows.truncate(1);
    assert!(PackedRows::pack(&mut ragged, &mut Default::default()).is_none());
    Ok(())
}

#[test]
fn pending_drafts_finish_while_a_sibling_is_active() -> Check {
    let ctx = egui::Context::default();
    let (mut app, ids) = setup(&ctx)?;
    let key = ids[0];
    let d = app.queries.open.get_mut(&key).ok_or("draft")?;
    d.busy = true;
    d.insert = Some(crate::task::Task::start(
        &app.runtime,
        &ctx,
        "lost",
        async { Ok(7) },
    ));
    app.queries.pending_tasks.insert(key);
    app.runtime.block_on(tokio::task::yield_now());
    app.poll_queries(&ctx);
    let d = &app.queries.open[&key];
    assert_eq!(d.affected, Some(7));
    assert!(!d.busy);
    assert!(app.queries.pending_tasks.is_empty());
    assert_eq!(app.queries.active, Some(ids[1]));
    Ok(())
}

// Render the selected query, actual result grid and tab menu in the same frame.
#[test]
fn crowded_tab_frames() -> Check {
    let Some(dir) = std::env::var_os("FDSHELL_PICKER_PREVIEW") else {
        return Ok(());
    };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, theme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = egui::Context::default();
        let (mut app, _) = setup(&ctx)?;
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(theme);
        theme::reduce_motion(&ctx, true);
        let mut cap = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
        let ids = fill(&mut app, 128)?;
        for (glass, style, width, scale) in [
            (false, "flat", 960., 1.),
            (true, "glass", 1050., 1.25),
            (true, "narrow", 540., 1.5),
        ] {
            ctx.set_pixels_per_point(scale);
            theme::glass::set_enabled(&ctx, glass);
            app.focus_query(ids[127]);
            for i in 0..10 {
                if i == 1 {
                    app.focus_query(ids[126]);
                }
                let events = match i {
                    4 => click(pos2(34., 25.)),
                    9 => vec![Event::Key {
                        key: Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }],
                    _ => vec![],
                };
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, 550.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.horizontal(|ui| app.tabs(ui));
                            if let Some(k) = app.queries.active {
                                app.query_page(ui, k);
                            }
                        });
                    },
                );
                let path = dir.join(format!("many-{mode}-{style}-{i}.png"));
                cap.push(&ctx, &out, matches!(i, 3 | 8).then_some(path.as_path()))?;
                if i == 8 {
                    assert!(egui::Popup::is_any_open(&ctx));
                }
            }
            assert!(!egui::Popup::is_any_open(&ctx));
            assert_eq!(app.queries.active, Some(ids[126]));
        }
    }
    Ok(())
}

#[test]
#[ignore = "Run with scripts/bench_tabs.ps1 -Render and an optimized test binary"]
fn multi_page_render_probe() -> Check {
    let ctx = egui::Context::default();
    let (mut app, _) = setup(&ctx)?;
    crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
    theme::install(&ctx);
    ctx.add_plugin(crate::graphics::FontSheet::default());
    let mut cap = crate::ui::test_frame::Capture::new(&app.runtime, &ctx)?;
    theme::glass::set_enabled(
        &ctx,
        std::env::var("FDSHELL_BENCH_GLASS").as_deref() == Ok("on"),
    );
    let mut p = Profile::new("mqtt");
    p.id = 100;
    p.name = "Lab MQTT".into();
    app.book.profiles.push(p.clone());
    app.shell.invalidate_navigation();
    app.shell.tabs.open(Tab::Connection(p.id));
    app.shell.tabs.open(Tab::Audit);
    app.brokers
        .insert(p.id, crate::ui::broker::Workspace::sample_feed(500));
    // Include connection tabs opened implicitly by focusing a query.
    let total = if std::env::var("FDSHELL_BENCH_PROFILE").as_deref() == Ok("daily") {
        15usize
    } else {
        260usize
    };
    let extra = total
        .checked_sub(app.shell.tabs.opened.len())
        .ok_or("fixture overflow")?;
    let ids = fill(&mut app, extra)?;
    assert_eq!(app.shell.tabs.opened.len(), total);
    mark("loaded");
    for run in 0..2 {
        let mut durations = Vec::new();
        for i in 0..112 {
            let t = Instant::now();
            let target = match i % 4 {
                0 => Tab::Audit,
                2 => Tab::Connection(p.id),
                _ => Tab::Query(ids[(i * 37) % ids.len()]),
            };
            app.choose_tab(&ctx, target);
            app.poll_queries(&ctx);
            assert_eq!(app.selected_tab(), Some(target));
            let out = ctx.run(
                egui::RawInput {
                    max_texture_side: (i == 0).then(|| cap.texture_limit()),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1152., 720.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| app.tabs(ui));
                        match target {
                            Tab::Query(k) => app.query_page(ui, k),
                            Tab::Audit => app.audit_page(ui),
                            _ => app
                                .brokers
                                .entry(p.id)
                                .or_default()
                                .show(ui, &p, &app.runtime),
                        }
                    });
                },
            );
            cap.present(&ctx, &out)?;
            if i >= 12 {
                durations.push(t.elapsed().as_micros());
            }
        }
        durations.sort_unstable();
        eprintln!(
            "TIME render{run} p50={} p95={} max={} us",
            durations[49], durations[94], durations[99]
        );
        mark("rendered");
    }
    for id in ids {
        app.close_now(&ctx, Tab::Query(id));
    }
    assert_eq!(app.queries.open.len(), 2);
    mark("closed");
    Ok(())
}
