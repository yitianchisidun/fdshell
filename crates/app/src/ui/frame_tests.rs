//! Synthetic, offline native UI frames. Include tessellation, exclude GPU presentation and I/O.
use super::*;
use std::time::Instant;

pub(super) fn measure(name: &str, mut draw: impl FnMut(&mut Ui, usize)) {
    let profile = std::env::var_os("FDSHELL_PERF").is_some();
    let ctx = egui::Context::default();
    crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
    theme::install(&ctx);
    // Opt-in real GPU captures of the same fixtures used by the layout probes.
    // No connection library, network credentials or user content.
    #[allow(clippy::expect_used)]
    let mut capture = std::env::var_os("FDSHELL_FRAME_GALLERY").map(|folder| {
        let root = std::path::PathBuf::from(folder);
        std::fs::create_dir_all(&root).expect("capture folder");
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("capture runtime");
        let cap = super::test_frame::Capture::new(&rt, &ctx).expect("GPU");
        theme::glass::set_enabled(&ctx, true);
        (root, cap)
    });
    for (step, scale) in [1.0, 1.25, 1.5, 1.75, 2.0].into_iter().enumerate() {
        let dark = step % 2 == 0 && step != 0;
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let mut samples = Vec::new();

        ctx.set_pixels_per_point(scale);
        let size = if step == 1 || step == 4 {
            vec2(900., 615.)
        } else if dark {
            vec2(710., 480.)
        } else {
            vec2(1140., 720.)
        };
        for i in 0..if profile {
            65
        } else if capture.is_some() && name.starts_with("designer-") {
            5
        } else {
            4
        } {
            let start = Instant::now();
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    time: Some((i + step * 100) as f64 / 60.),
                    events: vec![egui::Event::PointerMoved(egui::pos2(
                        120.,
                        100. + (i % 20) as f32 * 12.,
                    ))],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| draw(ui, i));
                },
            );
            if let Some((root, cap)) = &mut capture {
                let path = root.join(format!("{name}-{step}-{i}.png"));
                #[allow(clippy::expect_used)]
                cap.push(
                    &ctx,
                    &out,
                    (i == 3 || name.starts_with("designer-")).then_some(path.as_path()),
                )
                .expect("frame capture");
            }
            let shapes = out.shapes.len();
            let meshes = ctx.tessellate(out.shapes, out.pixels_per_point);
            samples.push(start.elapsed().as_micros());
            assert!(!meshes.is_empty(), "{name}");
            if i >= 2 {
                assert!(shapes >= 3, "blank {name}");
            }
            if i >= 2 {
                assert!(meshes.iter().all(|m| m.clip_rect.is_finite()), "{name}");
            }
        }
        if profile {
            let warm = &mut samples[5..];
            warm.sort_unstable();
            eprintln!(
                "PERF {name} scale={scale} p50={} p95={} max={} us",
                warm[29], warm[56], warm[59]
            );
        }
    }
}

#[test]
fn frame_probe_workspaces() -> std::io::Result<()> {
    let ctx = egui::Context::default();
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
    for driver in [
        "ssh", "mysql", "postgres", "dm", "redis", "mqtt", "kafka", "rocketmq", "rabbitmq",
        "docker",
    ] {
        app.begin_connection(driver);
        measure(&format!("form-{driver}"), |ui, _| app.form(ui));
    }
    app.cancel_profile();
    let mut p = Profile::new("redis");
    p.id = 1;
    app.book.profiles.push(p);
    app.directory = Some(Box::new(crate::keys::directory::Page::fixture()));
    let profile = app.book.profiles[0].clone();
    measure("redis-directory-200", |ui, _| {
        app.directory_page(ui, profile.clone())
    });
    app.directory = None;
    app.open_console(1);
    let c = app
        .consoles
        .get_mut(&1)
        .ok_or_else(|| std::io::Error::other("console"))?;
    for n in 0..100 {
        c.lines.push_back(crate::keys::console::Line {
            command: zeroize::Zeroizing::new(format!("GET key:{n}")),
            reply: zeroize::Zeroizing::new(format!("{n} {}", "abcdefghij ".repeat(55))),
            hidden: false,
            layout: None,
        });
    }
    measure("redis-console-100", |ui, _| app.redis_console(ui, 1));
    app.close_console(1);
    app.shell.settings = Some(Default::default());
    measure("preferences", |ui, _| app.preferences(ui.ctx()));
    app.shell.settings = None;
    app.library.show("ssh");
    measure("library", |ui, _| {
        let _ = app.library.draw(ui.ctx(), true, &[]);
    });
    Ok(())
}

#[test]
fn frame_probe_tables() {
    let v = crate::catalog::Preview::fixture();
    let rows = (0..v.rows.len()).collect::<Vec<_>>();
    measure("sql-results-100x24", |ui, i| {
        let scroll = egui::ScrollArea::both()
            .scroll_offset(vec2((i % 20) as f32 * 60., (i % 40) as f32 * 76.));
        super::sql_grid::draw(ui, scroll, &v, &rows, 0, &mut Default::default());
    });
    let mut wide = crate::catalog::Preview::fixture();
    wide.columns = (0..384)
        .map(|j| (format!("列_{j}"), "int4".to_owned()))
        .collect();
    wide.excluded.resize(384, false);
    for r in &mut wide.rows {
        r.resize(384, "内容".to_owned());
    }
    for r in &mut wide.nulls {
        r.resize(384, false);
    }
    measure("sql-results-100x384", |ui, i| {
        let scroll = egui::ScrollArea::both().scroll_offset(vec2(
            if i % 2 == 0 { 0. } else { 46080. },
            (i % 40) as f32 * 76.,
        ));
        super::sql_grid::draw(ui, scroll, &wide, &rows, 0, &mut Default::default());
    });
    let mut h = audit::History::default();
    h.rows = (1..=50)
        .map(|id| {
            (
                id,
                crate::mcp::Entry {
                    detail: None,
                    at: std::time::SystemTime::now(),
                    client: format!("Client {id}"),
                    target: Some(1),
                    service: "SSH",
                    action: "执行命令",
                    command: None,
                    ok: id % 3 != 0,
                },
            )
        })
        .collect();
    measure("mcp-activity-50", |ui, _| activity::list(ui, &mut h));
    measure("loading", |ui, _| {
        super::loading_panel(ui, ui.available_rect_before_wrap(), false);
    });
}

#[test]
fn scrolled_sql_preserves_filtered_indices_and_can_return_to_header() {
    let ctx = egui::Context::default();
    crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
    let v = crate::catalog::Preview::fixture();
    let rows = (0..100).rev().step_by(2).collect::<Vec<_>>();
    for bottom in [false, true, true, false] {
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(600., 320.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    let offset = if bottom {
                        32. * (rows.len() + 1) as f32 - ui.available_height()
                    } else {
                        0.
                    };
                    let scroll = egui::ScrollArea::both().vertical_scroll_offset(offset);
                    super::sql_grid::draw(ui, scroll, &v, &rows, 100, &mut Default::default());
                });
            },
        );
        let has = |value: &str| {
            out.shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==value))
        };
        if !bottom {
            assert!(has("101") && has(&v.rows[99][0]));
        } else {
            assert!(has("150") && has(&v.rows[1][0]));
        }
    }
}
