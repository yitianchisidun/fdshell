use crate::egui::{self, Event, Rect, pos2, vec2};
use crate::ui::{test_frame::Capture, theme};

#[test]
#[ignore = "Opt-in GPU comparison at five display scales"]
fn navigation_lens_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(scheme);
        let mut cap = Capture::new(&rt, &ctx)?;
        for scale in [100, 125, 150, 175, 200] {
            let ppp = scale as f32 / 100.;
            let mut active = 0;
            let mut reference = Vec::new();
            for frame in 0..38 {
                let pos = pos2(
                    match frame {
                        0..=3 => 68.,
                        4 => 104.,
                        5..=7 => 142.,
                        8 => 166.,
                        _ => 210.,
                    },
                    24.,
                );
                let mut events = vec![Event::PointerMoved(pos)];
                if frame == 3 || frame == 10 {
                    events.push(Event::PointerButton {
                        pos,
                        pressed: frame == 3,
                        button: egui::PointerButton::Primary,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let mut raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(432., 60.))),
                    events,
                    ..Default::default()
                };
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp);
                theme::glass::set_enabled(&ctx, frame != 6);
                let out = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        theme::segments(ui, &mut active, &["全部连接", "数据库 · SQL", "消息队列"]);
                    });
                });
                let path = root.join(format!("rail-{mode}-{scale}-{frame}.png"));
                cap.push(
                    &ctx,
                    &out,
                    matches!(frame, 2 | 5 | 6 | 7 | 8 | 37).then_some(path.as_path()),
                )?;
                if frame == 6 || frame == 7 {
                    let ink = out
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text().contains("SQL") => {
                                Some(&t.galley.rows[0].visuals.mesh)
                            }
                            _ => None,
                        })
                        .ok_or("missing SQL label")?;
                    if frame == 6 {
                        reference = ink.vertices.clone();
                    } else {
                        assert_eq!(reference.len(), ink.vertices.len());
                        let mut max = 0_f32;
                        for (a, b) in reference.iter().zip(&ink.vertices) {
                            assert_eq!((a.uv, a.color), (b.uv, b.color));
                            max = max.max(a.pos.distance(b.pos));
                        }
                        assert!((0.15..=1.87).contains(&max), "edge displacement {max}");
                        println!("{mode} {scale}% peak displacement {max:.3} pt");
                    }
                }
                if frame == 7 || frame == 37 {
                    let callback=out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Vec(parts) if matches!(parts.get(1),Some(egui::Shape::Callback(_)))));
                    assert_eq!(callback, frame == 7, "{mode} {scale} {frame}");
                }
                assert_eq!(active, usize::from(frame >= 10), "{mode} {scale} {frame}");
            }
        }
    }
    Ok(())
}

/// Native pixels from the real switch path, with a known neutral backdrop.
/// Measure a 60 Hz press, crossing, release and the settled state separately.
#[test]
#[ignore = "Opt-in native switch frame comparison"]
fn switch_sequence_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for scale in [100, 125, 150, 175, 200, 400] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.set_theme(egui::Theme::Light);
        theme::glass::set_enabled(&ctx, true);
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut on = true;
        for frame in 0..34 {
            let mut raw = egui::RawInput {
                time: Some(f64::from(frame) / 60.),
                events: {
                    let at = ((frame as f32 - 11.) / 10.).clamp(0., 1.);
                    let pos = pos2(48. - 16. * at, 24.);
                    let mut events = vec![Event::PointerMoved(pos)];
                    if matches!(frame, 6 | 21) {
                        events.push(Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: frame == 6,
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                    events
                },
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(80., 48.))),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(scale as f32 / 100.);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(theme::REFERENCE_CARD))
                    .show(ctx, |ui| {
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(Rect::from_min_max(pos2(0., 9.), pos2(65., 39.))),
                            |ui| {
                                crate::ui::option(ui, "", &mut on);
                            },
                        );
                    });
            });
            assert_eq!(on, frame < 21);
            if frame < 6 || frame == 33 {
                assert!(
                    !out.shapes
                        .iter()
                        .any(|s| matches!(&s.shape,egui::Shape::Vec(v) if v.len()==5)),
                    "stale switch at {scale}% frame {frame}"
                );
            }
            let path = root.join(format!("switch-{scale}-{frame}.png"));
            cap.push(&ctx, &out, Some(&path))?;
        }
    }
    Ok(())
}

// Exercise the real drag recognizer including empty space reserved for close.
#[test]
fn document_drag_honors_cancel_and_close_regions() {
    for reduced in [false, true] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::reduce_motion(&ctx, reduced);
        let mut selected = 0;
        let mut render = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(410., 96.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let slide = theme::Slide::new(ui, ui.id().with("documents"));
                        let mut x = 8.;
                        let rows = [80., 158., 110.].map(|width| {
                            let face = Rect::from_min_size(pos2(x, 12.), vec2(width, 32.));
                            x += width + 4.;
                            let mut body = face;
                            body.max.x -= 26.;
                            let hit = ui.interact(
                                body,
                                ui.next_auto_id().with(x as i32),
                                egui::Sense::click_and_drag(),
                            );
                            (face, hit)
                        });
                        if let Some(i) = slide.documents(ui, &rows, Some(selected)) {
                            selected = i;
                        }
                    });
                },
            );
            selected
        };
        let event = |pos, pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        assert_eq!(render(vec![]), 0);
        let start = pos2(30., 24.);
        for (end, escape, expected) in [
            (pos2(230., 24.), false, 0),
            (pos2(160., 72.), false, 0),
            (pos2(160., 24.), true, 0),
            (pos2(300., 24.), false, 2),
        ] {
            assert_eq!(
                render(vec![Event::PointerMoved(start), event(start, true)]),
                0
            );
            assert_eq!(render(vec![Event::PointerMoved(end)]), 0);
            if escape {
                render(vec![Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
            assert_eq!(render(vec![event(end, false)]), expected);
        }
        let b = pos2(162., 24.);
        assert_eq!(render(vec![Event::PointerMoved(b), event(b, true)]), 2);
        assert_eq!(render(vec![event(b, false)]), 1);
    }
}

/// Reference controls at 16.13s. Keep the scope
/// independent of the regular Chinese workspace strip and its test driver.
#[test]
#[ignore = "Opt-in native segmented control sequence"]
fn segment_sequence_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let runtime = tokio::runtime::Runtime::new()?;
    for (name, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(scheme);
        theme::glass::set_enabled(&ctx, true);
        let mut cap = Capture::new(&runtime, &ctx)?;
        let mut selected = 1;
        let mut samples = Vec::new();
        let mut cold = 0;
        for frame in 0..52 {
            let start = std::time::Instant::now();
            let t = ((frame as f32 - 10.) / 20.).clamp(0., 1.);
            let pos = pos2(120. + 74. * t, 25.);
            let mut events = vec![Event::PointerMoved(pos)];
            if matches!(frame, 6 | 30) {
                events.push(Event::PointerButton {
                    pos,
                    pressed: frame == 6,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut raw = egui::RawInput {
                events,
                time: Some(f64::from(frame) / 60.),
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(240., 50.))),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(2.);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    theme::segments(ui, &mut selected, &["Week", "Month", "Year"])
                });
            });
            assert_eq!(selected, if frame < 30 { 1 } else { 2 });
            if frame == 0 {
                cold = start.elapsed().as_micros();
            }
            if (6..=42).contains(&frame) {
                samples.push(start.elapsed().as_micros());
            }
            let path = root.join(format!("segment-{name}-{frame}.png"));
            cap.push(&ctx, &out, Some(&path))?;
            // The optical pass ends before the spring settles. Check all
            // frames spanning the handoff, including the native fallback.
            if frame >= 30 {
                let rgb = image::open(&path)?.into_rgb8();
                let highlighted = |start| {
                    (start..start + 90)
                        .flat_map(|x| (22..78).map(move |y| (x, y)))
                        .filter(|&(x, y)| {
                            let [r, _, b] = rgb.get_pixel(x, y).0;
                            b.saturating_sub(r) > 45
                        })
                        .count()
                };
                assert!(highlighted(346) > 50, "lost accent at {name} {frame}");
                assert!(highlighted(195) < 10, "stale accent at {name} {frame}");
            }
        }
        samples.sort_unstable();
        println!(
            "segment {name} cold={cold} us prepare p50={} p95={} max={} us",
            samples[18], samples[35], samples[36]
        );
    }
    Ok(())
}

/// Real desktop compilation policy, as distinct from fixed-step frame capture.
/// The first drag must remain usable while the optical pass is warming up.
#[test]
#[ignore = "native GPU and FDSHELL_GLASS_PATH"]
fn first_drag_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let rt = tokio::runtime::Runtime::new()?;
    let mut cap = rt.block_on(Capture::with_compiler(&ctx, true))?;
    let mut selected = 0;
    for trial in 0..2 {
        if trial == 1 {
            std::thread::sleep(std::time::Duration::from_millis(3100));
        }
        let start = std::time::Instant::now();
        let mut samples = Vec::new();
        let mut ready = false;
        for frame in 0..360 {
            let p = pos2(if frame < 2 { 42. } else { 110. }, 25.);
            let mut events = vec![Event::PointerMoved(p)];
            if matches!(frame, 1 | 3 | 5) {
                events.push(Event::PointerButton {
                    pos: p,
                    pressed: frame != 3,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let begin = std::time::Instant::now();
            let raw = egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(240., 50.))),
                ..Default::default()
            };
            theme::glass::set_enabled(&ctx, true);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    theme::segments(ui, &mut selected, &["Week", "Month", "Year"])
                });
            });
            samples.push(begin.elapsed().as_micros());
            if frame == 3 {
                assert_eq!(selected, 1);
            }
            ready = frame >= 6
                && out
                    .shapes
                    .iter()
                    .any(|entry| matches!(&entry.shape, egui::Shape::Vec(v) if matches!(v.get(1),Some(egui::Shape::Callback(_)))));
            let path = root.join(format!("warm-{trial}-{frame}.png"));
            cap.push(&ctx, &out, (frame == 2 || ready).then_some(path.as_path()))?;
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        assert!(ready);
        println!(
            "drag {trial} ready={} ms prepare peak={} us",
            start.elapsed().as_millis(),
            samples.into_iter().max().unwrap_or_default()
        );
        let p = pos2(110., 25.);
        let out = ctx.run(
            egui::RawInput {
                events: vec![Event::PointerButton {
                    pos: p,
                    pressed: false,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |_| {},
        );
        cap.push(&ctx, &out, None)?;
        selected = 0;
    }
    Ok(())
}

#[test]
#[ignore = "GPU with FDSHELL_GLASS_PATH"]
fn preset_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (name, mode) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(mode);
        theme::glass::set_enabled(&ctx, true);
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut picked = None;
        for f in 0..66 {
            let x = match f {
                0..=4 => 48.,
                5..=20 => 48. + (f - 4) as f32 * 12.,
                21..=39 => 240.,
                _ => 16.,
            };
            let pos = pos2(x, if f >= 40 { 92. } else { 22. });
            let mut events = vec![Event::PointerMoved(pos)];
            if matches!(f, 4 | 20 | 39 | 42) {
                events.push(Event::PointerButton {
                    pos,
                    pressed: matches!(f, 4 | 39),
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut raw = egui::RawInput {
                events,
                time: Some(f64::from(f) / 60.),
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(296., 130.))),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(2.);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let labels = ["15 分钟", "1 小时", "1 天"];
                    if let Some(n) = theme::presets(ui, labels, labels, picked) {
                        picked = Some(n);
                    }
                    ui.add_space(8.);
                    let _ = theme::presets(
                        ui,
                        ["s", "min", "h", "d"],
                        ["秒", "分钟", "小时", "天"],
                        Some(1),
                    );
                    ui.add_space(8.);
                    let labels = ["单次", "1 s", "5 s", "30 s"];
                    let _ = theme::presets(ui, labels, labels, Some(2));
                });
            });
            assert_eq!(picked, if f < 20 { None } else { Some(2) }, "preset {f}");
            let p = root.join(format!("presets-{name}-{f}.png"));
            cap.push(
                &ctx,
                &out,
                matches!(f, 2 | 11 | 16 | 37 | 41 | 48 | 65).then_some(p.as_path()),
            )?;
        }
    }
    Ok(())
}

#[test]
#[ignore = "Opt-in application document bar capture"]
fn document_bar_capture() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{Desktop, Profile, tabs::Tab};
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (name, dark) in [("light", false), ("dark", true)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut desktop = Desktop::from_book(
            tokio::runtime::Builder::new_current_thread().build()?,
            &ctx,
            None,
            Default::default(),
            String::new(),
        );
        for (id, driver, title) in [
            (1, "mysql", "订单数据库"),
            (2, "redis", "Redis"),
            (3, "mqtt", "消息服务 · MQTT"),
        ] {
            let mut profile = Profile::new(driver);
            profile.id = id;
            profile.name = title.into();
            desktop.book.profiles.push(profile);
            desktop.shell.tabs.open(Tab::Connection(id));
        }
        desktop.shell.tabs.open(Tab::Audit);
        desktop.selected = Some(1);
        theme::glass::set_enabled(&ctx, true);
        let mut selected = 0;
        for frame in 0..160 {
            let step = frame % 40;
            let pos = pos2(
                match step {
                    0..=5 => 130.,
                    6 => 169.,
                    7 => 210.,
                    _ => 255.,
                },
                22.,
            );
            let pos = if frame % 80 >= 40 {
                pos2(
                    match step {
                        0..=5 => 255.,
                        6 => 210.,
                        7 => 169.,
                        _ => 130.,
                    },
                    22.,
                )
            } else {
                pos
            };
            let pos = if frame >= 80 {
                pos2(pos.x - 60., 63.)
            } else {
                pos
            };
            let mut events = vec![Event::PointerMoved(pos)];
            if matches!(step, 3 | 9) {
                events.push(Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: step == 3,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(725., 98.))),
                time: Some(f64::from(frame) / 60.),
                events,
                ..Default::default()
            };
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(ctx.style().visuals.panel_fill))
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| desktop.tabs(ui));
                        ui.allocate_ui(vec2(266., 34.), |ui| {
                            theme::segments(ui, &mut selected, &["操作记录", "在线客户端"]);
                        });
                    });
            });
            let path = root.join(format!("tabs-{name}-{frame}.png"));
            cap.push(&ctx, &out, Some(&path))?;
            if matches!(step, 5 | 7 | 39) {
                let jobs = ctx.tessellate(out.shapes, out.pixels_per_point);
                let optical = jobs
                    .iter()
                    .any(|j| matches!(j.primitive, egui::epaint::Primitive::Callback(_)));
                assert_eq!(optical, step != 39, "document strip {name} {frame}");
            }
            assert_eq!(
                selected,
                usize::from((89..129).contains(&frame)),
                "segment {frame}"
            );
            assert_eq!(
                desktop.selected,
                Some(if (9..49).contains(&frame) { 2 } else { 1 }),
                "{name} {frame}"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "Native document list sizing and search at desktop scale"]
fn document_list_capture() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{Desktop, Profile, tabs::Tab};
    // The glass output hook moves complete text runs into the GPU ink
    // plane. Inspect layout before that hook, and verify ink after rendering.
    type LayoutRow = (String, Rect, Rect);
    #[derive(Default, Clone)]
    struct Rows(std::sync::Arc<std::sync::Mutex<Vec<LayoutRow>>>);
    impl egui::Plugin for Rows {
        fn debug_name(&self) -> &'static str {
            "tab-list-layout-check"
        }
        fn output_hook(&mut self, out: &mut egui::FullOutput) {
            let Ok(mut rows) = self.0.lock() else { return };
            rows.clear();
            for s in &out.shapes {
                if let egui::Shape::Text(t) = &s.shape
                    && t.pos.y > 78.
                    && t.galley.text().contains(" · ")
                    && s.clip_rect.contains(t.pos + t.galley.size() * 0.5)
                {
                    rows.push((
                        t.galley.text().to_owned(),
                        Rect::from_min_size(t.pos, t.galley.size()),
                        s.clip_rect,
                    ));
                }
            }
        }
    }
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (name, dark) in [("light", false), ("dark", true)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        theme::glass::set_enabled(&ctx, true);
        let rows = Rows::default();
        ctx.add_plugin(rows.clone());
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut desktop = Desktop::from_book(
            tokio::runtime::Builder::new_current_thread().build()?,
            &ctx,
            None,
            Default::default(),
            String::new(),
        );
        for id in 1..=8 {
            let driver = if id <= 3 { "mysql" } else { "redis" };
            let mut profile = Profile::new(driver);
            profile.id = id;
            profile.name = format!("{driver} · {id:02}");
            desktop.book.profiles.push(profile);
        }
        for frame in 0..95 {
            let total = if frame < 12 {
                3
            } else if frame < 23 {
                5
            } else {
                8
            };
            for id in 1..=total {
                desktop.shell.tabs.open(Tab::Connection(id));
            }
            desktop.selected = Some(3);
            let pos = if frame < 6 {
                pos2(31., 23.)
            } else if frame < 9 {
                pos2(86., 172.)
            } else if frame == 9 {
                pos2(287., 172.)
            } else if frame < 70 {
                pos2(86., 147.)
            } else {
                pos2(86., 69.)
            };
            let mut events = vec![Event::PointerMoved(pos)];
            if matches!(frame, 2 | 3 | 73 | 74) {
                events.push(Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: matches!(frame, 2 | 73),
                    modifiers: Default::default(),
                });
            }
            if frame == 34 {
                events.push(Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -450.),
                    modifiers: Default::default(),
                });
            }
            if frame == 77 {
                events.push(Event::Text("mysql".into()));
            }
            if frame == 86 {
                events.push(Event::Text("!".into()));
            }
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(510., 314.))),
                time: Some(f64::from(frame) / 60.),
                events,
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(1.25);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(ctx.style().visuals.panel_fill))
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| desktop.tabs(ui));
                        ui.allocate_ui(vec2(266., 34.), |ui| {
                            let mut selected = 0;
                            theme::segments(ui, &mut selected, &["操作记录", "在线客户端"]);
                        });
                    });
            });
            let take = matches!(frame, 5 | 8 | 9 | 11 | 22 | 33 | 69 | 85 | 94);
            let path = root.join(format!("choices-{name}-{frame}.png"));
            cap.push(&ctx, &out, take.then_some(path.as_path()))?;
            if take {
                let layout = rows.0.lock().map_err(|_| "rows")?;
                let pixels = image::open(&path)?.into_rgb8();
                let mut labels = Vec::new();
                for (label, bounds, clip) in layout.iter() {
                    assert!(
                        clip.expand(0.5).contains_rect(*bounds),
                        "clipped {name} {frame}"
                    );
                    let scale = out.pixels_per_point;
                    let mut lo = 255u8;
                    let mut hi = 0u8;
                    for y in (bounds.top() * scale) as u32..(bounds.bottom() * scale) as u32 {
                        for x in (bounds.left() * scale) as u32..(bounds.right() * scale) as u32 {
                            let green = pixels.get_pixel(x, y)[1];
                            lo = lo.min(green);
                            hi = hi.max(green);
                        }
                    }
                    assert!(
                        hi.saturating_sub(lo) > 24,
                        "missing ink {name} {frame} {label}"
                    );
                    labels.push(label.as_str());
                }
                println!("{name} {frame}: {labels:?}");
                assert_eq!(
                    labels.len(),
                    match frame {
                        5 | 8 | 9 | 11 | 85 => 3,
                        94 => 0,
                        _ => 5,
                    }
                );
                if frame == 69 {
                    assert_eq!(labels.last(), Some(&"redis · 08"));
                }
                if frame == 85 {
                    assert_eq!(labels.first(), Some(&"mysql · 01"));
                }
            }
        }
    }
    Ok(())
}

/// Replay equal-speed strokes at identical physical positions in both directions.
/// A rendered callback is required throughout, including the second gesture.
#[test]
#[ignore = "Opt-in bidirectional native navigation capture"]
fn reverse_lens_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(scheme);
        theme::glass::set_enabled(&ctx, true);
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut active = 0;
        let mut peaks = [0usize; 2];
        for frame in 0..100 {
            let i = frame % 50;
            let reverse = frame >= 50;
            let phase = (i as f32 - 9.).clamp(0., 20.);
            let x = if reverse {
                210. - phase * 7.
            } else {
                70. + phase * 7.
            };
            let pos = pos2(x, 24.);
            let mut events = vec![Event::PointerMoved(pos)];
            if matches!(i, 3 | 29) {
                events.push(Event::PointerButton {
                    pos,
                    pressed: i == 3,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut raw = egui::RawInput {
                time: Some(f64::from(frame) / 60.),
                events,
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(432., 60.))),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(2.);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    theme::segments(ui, &mut active, &["全部连接", "数据库 · SQL", "消息队列"]);
                });
            });
            let path = root.join(format!("stroke-{mode}-{frame}.png"));
            cap.push(&ctx, &out, Some(&path))?;
            assert_eq!(active, usize::from(reverse ^ (i >= 29)), "{mode} {frame}");
            if (10..29).contains(&i) {
                // Exclude the upper/lower rail and the regular blue or cyan
                // foreground. A callback alone is not evidence of dispersion.
                let rgb = image::open(&path)?.into_rgb8();
                let split = rgb
                    .rows()
                    .skip(33)
                    .take(34)
                    .flatten()
                    .filter(|pixel| {
                        let [r, g, b] = pixel.0;
                        r.saturating_sub(g) > 16
                            || r.saturating_sub(b) > 16
                            || g.saturating_sub(b) > if mode == "light" { 16 } else { 24 }
                    })
                    .count();
                peaks[usize::from(reverse)] += split;
                let jobs = ctx.tessellate(out.shapes, out.pixels_per_point);
                assert!(
                    jobs.iter()
                        .any(|j| matches!(j.primitive, egui::epaint::Primitive::Callback(_))),
                    "lost lens at {mode} {frame}"
                );
            }
        }
        println!("crossings {mode} {peaks:?}");
        assert!(peaks[0].min(peaks[1]) > 900);
        assert!(peaks[0].abs_diff(peaks[1]) < peaks[0] / 8);
    }
    Ok(())
}

/// Input over a real modal, then a combo opening over the form. Use hit
/// rectangles returned by the actual widgets for every step.
#[test]
#[ignore = "Opt-in native nested form and picker interaction"]
fn field_lens_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(scheme);
        let mut cap = Capture::new(&rt, &ctx)?;
        for scale in [100, 125, 150, 175, 200] {
            let mut field = egui::Pos2::ZERO;
            let mut trigger = field;
            let mut value = String::new();
            let mut selection = 0;
            let mut choice = trigger;
            for i in 0..44 {
                theme::glass::set_enabled(&ctx, i < 41);
                let pos = match i {
                    0..=10 => field,
                    11..=16 => trigger,
                    17..=38 => choice,
                    _ => pos2(7., 7.),
                };
                let mut events = vec![Event::PointerMoved(pos)];
                if matches!(i, 5 | 6 | 13 | 14 | 37 | 38) {
                    events.push(Event::PointerButton {
                        pos,
                        pressed: matches!(i, 5 | 13 | 37),
                        button: egui::PointerButton::Primary,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                if i == 8 {
                    events.push(Event::Text("本机测试".into()));
                }
                let mut raw = egui::RawInput {
                    time: Some((f64::from(i) + f64::from(scale) * 3.) / 60.),
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(480., 358.))),
                    events,
                    ..Default::default()
                };
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale as f32 / 100.);
                let mut opened = false;
                let out = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let p = theme::colors(ui);
                        for (x, color) in [(115., p.blue), (265., p.track_on), (414., p.gold)] {
                            ui.painter().circle_filled(pos2(x, 335.), 79., color);
                        }
                    });
                    theme::dialog(ctx, egui::Id::new("nested-form")).show(ctx, |ui| {
                        ui.set_width(356.);
                        ui.spacing_mut().item_spacing.y = 7.;
                        ui.heading("编辑连接");
                        ui.label("连接名称");
                        field = ui
                            .add_sized(
                                [356., 32.],
                                theme::entry(
                                    crate::ui::theme::line_edit(&mut value)
                                        .margin(egui::Margin::symmetric(8, 0))
                                        .hint_text("连接名称"),
                                ),
                            )
                            .rect
                            .center();
                        ui.label("环境");
                        let items = ["未标记", "测试", "生产"];
                        trigger = theme::combo("env")
                            .width(356.)
                            .selected_text(items[selection])
                            .show_ui(ui, |ui| {
                                opened = true;
                                for (n, label) in items.iter().enumerate() {
                                    let hit = theme::choice(ui, &mut selection, n, *label);
                                    if n == 1 {
                                        choice = hit.rect.center();
                                    }
                                }
                            })
                            .response
                            .rect
                            .center();
                        ui.add_enabled(
                            false,
                            theme::entry(
                                crate::ui::theme::line_edit(&mut "localhost").desired_width(340.),
                            ),
                        );
                        ui.separator();
                        ui.horizontal(|ui| {
                            crate::ui::secondary(ui, "取消");
                            crate::ui::primary(ui, "保存连接");
                        });
                    });
                });
                if (18..37).contains(&i) {
                    assert!(opened, "menu {mode} {scale} {i}");
                }
                if i == 40 {
                    assert_eq!(value, "本机测试");
                    assert_eq!(selection, 1);
                    assert!(!opened);
                }
                let path = root.join(format!("form-{mode}-{scale}-{i}.png"));
                let take = matches!(i, 9 | 12 | 31 | 40 | 43);
                cap.push(&ctx, &out, take.then_some(path.as_path()))?;
                if take {
                    let jobs = ctx.tessellate(out.shapes, out.pixels_per_point);
                    let count = jobs
                        .iter()
                        .filter(|j| matches!(j.primitive, egui::epaint::Primitive::Callback(_)))
                        .count();
                    if i == 43 {
                        assert_eq!(count, 0);
                    } else if i == 9 || i == 12 || i == 31 {
                        assert!(count >= 2, "missing surface {mode} {scale} {i}: {count}");
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "Continuous switching, including synchronized GPU completion"]
fn rapid_switch_probe() -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Runtime::new()?;
    for glass in [true, false] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        theme::glass::set_enabled(&ctx, glass);
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut selected = 0;
        let mut elapsed = Vec::new();
        let mut ui_time = Vec::new();
        let mut commits = 0;
        let mut centers = [pos2(0., 0.); 3];
        for i in 0..384 {
            let t = i % 8;
            let index = (i / 8 + 1) % 3;
            let pos = centers[index];
            let mut events = vec![Event::PointerMoved(pos)];
            if t == 2 || t == 3 {
                events.push(Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: t == 2,
                    modifiers: Default::default(),
                });
            }
            let start = std::time::Instant::now();
            let out = ctx.run(
                egui::RawInput {
                    time: Some(i as f64 / 120.),
                    events,
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(444., 88.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let r = ui.available_rect_before_wrap();
                        for (n, center) in centers.iter_mut().enumerate() {
                            *center =
                                pos2(r.left() + r.width() * (n as f32 + 0.5) / 3., r.top() + 16.);
                        }
                        theme::segments(
                            ui,
                            &mut selected,
                            &["全部连接", "数据库 · SQL", "消息队列"],
                        );
                    });
                },
            );
            let prepare = start.elapsed().as_micros();
            if t == 3 {
                assert_eq!(selected, index, "frame {i}");
                commits += 1;
            }
            cap.present(&ctx, &out)?;
            if i >= 24 {
                ui_time.push(prepare);
                elapsed.push(start.elapsed().as_micros());
            }
        }
        ui_time.sort_unstable();
        elapsed.sort_unstable();
        println!(
            "rapid glass={glass} commits={commits} samples={} prep95={} p50={} p95={} p99={} max={} over16={}",
            elapsed.len(),
            ui_time[342],
            elapsed[180],
            elapsed[342],
            elapsed[356],
            elapsed[359],
            elapsed.iter().filter(|&&t| t > 16667).count()
        );
    }
    Ok(())
}

/// Feed equal label runs and cell geometry through both real entry points.
/// Only the document bar reserves its paint slots before laying out the text.
/// A callback count alone cannot detect divergent material or missing ink.
#[test]
#[ignore = "Paired GPU captures at identical physical coordinates"]
fn selector_parity_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, dark) in [("light", false), ("dark", true)] {
        for document in [false, true] {
            let ctx = egui::Context::default();
            crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
            theme::install(&ctx);
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let mut cap = Capture::new(&rt, &ctx)?;
            theme::glass::set_enabled(&ctx, true);
            for scale in [100, 125, 150, 175, 200] {
                let mut current = 0;
                for f in 0..68 {
                    let k = f % 34;
                    let t = ((k as f32 - 5.) / 8.).clamp(0., 1.);
                    let pos = pos2(78. + if f >= 34 { 1. - t } else { t } * 132., 24.);
                    let mut events = vec![Event::PointerMoved(pos)];
                    if matches!(k, 3 | 14) {
                        events.push(Event::PointerButton {
                            pos,
                            pressed: k == 3,
                            button: egui::PointerButton::Primary,
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                    let mut raw = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(288., 48.))),
                        time: Some(f64::from((scale - 100) * 68 + f) / 60.),
                        events,
                        ..Default::default()
                    };
                    raw.viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .native_pixels_per_point = Some(scale as f32 / 100.);
                    let out = ctx.run(raw, |ctx| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE.fill(ctx.style().visuals.panel_fill))
                            .show(ctx, |ui| {
                                let p = theme::colors(ui);
                                let cells = [78., 210.].map(|x| {
                                    let slot =
                                        Rect::from_center_size(pos2(x, 24.), vec2(132., 44.));
                                    let rect = theme::track_face(ui, theme::track_bounds(ui, slot));
                                    let hit = ui.interact(
                                        rect,
                                        ui.next_auto_id().with(x as u32),
                                        egui::Sense::click_and_drag(),
                                    );
                                    (rect, hit)
                                });
                                let bed = theme::track_bounds(
                                    ui,
                                    Rect::from_center_size(pos2(144., 24.), vec2(264., 44.)),
                                );
                                let slide = theme::Slide::new(ui, ui.id().with("tabs"));
                                let mut moving = false;
                                if !document {
                                    ui.painter().rect_filled(
                                        bed,
                                        theme::choice_radius(bed),
                                        theme::glass::bed(dark),
                                    );
                                    moving = super::thumb(ui, &cells, &mut current);
                                }
                                for (i, label) in ["操作记录", "在线客户端"].iter().enumerate()
                                {
                                    ui.painter().text(
                                        cells[i].0.center(),
                                        egui::Align2::CENTER_CENTER,
                                        *label,
                                        egui::FontId::proportional(13.),
                                        if i == current {
                                            p.primary
                                        } else {
                                            p.segment_label
                                        },
                                    );
                                }
                                if document {
                                    if let Some(i) = slide.documents(ui, &cells, Some(current)) {
                                        current = i;
                                    }
                                } else if moving {
                                    theme::glass::segment_end(ui);
                                }
                            });
                    });
                    assert_eq!(current, usize::from((14..48).contains(&f)));
                    let prefix = root.join(format!("match-{mode}-{scale}-{f}"));
                    let path = prefix.with_extension(if document {
                        "document.png"
                    } else {
                        "segment.png"
                    });
                    let check = matches!(k, 2 | 4 | 6..=14 | 17 | 33);
                    cap.push(&ctx, &out, check.then_some(path.as_path()))?;
                    if document && check {
                        let a = image::open(prefix.with_extension("segment.png"))?.into_rgb8();
                        let b = image::open(&path)?.into_rgb8();
                        let peak = a
                            .as_raw()
                            .iter()
                            .zip(b.as_raw())
                            .map(|(x, y)| x.abs_diff(*y))
                            .max()
                            .ok_or("empty pair")?;
                        assert_eq!(peak, 0, "{mode} {scale}% frame {f}");
                    }
                }
            }
        }
    }
    Ok(())
}

/// Fixed-size real selector. Move the same neutral contour around the four
/// sides, then away. A central title should never light the straight edges.
#[test]
#[ignore = "Opt-in four-sided contact and clear-face test"]
fn contact_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (name, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(scheme);
        theme::glass::set_enabled(&ctx, true);
        let mut cap = Capture::new(&rt, &ctx)?;
        let face = Rect::from_min_max(pos2(52., 20.), pos2(224., 72.));
        for i in 0..12 {
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(276., 92.))),
                time: Some(i as f64 / 60.),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(2.);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let c = theme::colors(ui);
                    let painter = ui.painter();
                    painter.rect_filled(
                        Rect::from_min_max(pos2(5., 23.), pos2(271., 69.)),
                        23.,
                        c.segment_bed,
                    );
                    painter.add(theme::glass::segment_face(ui, face, 26., c.glass, 0.8));
                    painter.text(
                        face.center(),
                        egui::Align2::CENTER_CENTER,
                        "fdshell",
                        egui::FontId::proportional(13.),
                        c.ink,
                    );
                    if (4..8).contains(&i) {
                        let centre = [
                            pos2(54., 46.),
                            pos2(222., 46.),
                            pos2(138., 22.),
                            pos2(138., 70.),
                        ][i - 4];
                        painter.rect_filled(
                            Rect::from_center_size(centre, vec2(11., 11.)),
                            3.,
                            c.ink,
                        );
                    }
                    theme::glass::segment_end(ui);
                });
            });
            let path = root.join(format!("contact-{name}-{i}.png"));
            cap.push(&ctx, &out, (i >= 3).then_some(path.as_path()))?;
        }
    }
    Ok(())
}

/// A wide icon passes through a raised lens. The two hairlines are actual
/// content behind it. Neither their location nor their colour enters the shader.
#[test]
#[ignore = "Opt-in crossing of a rail, icon and lettering"]
fn artwork_capture() -> Result<(), Box<dyn std::error::Error>> {
    use egui::{Align2, Color32, FontId, Stroke, StrokeKind};
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    let ctx = egui::Context::default();
    crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
    theme::install(&ctx);
    ctx.set_theme(egui::Theme::Dark);
    theme::glass::set_enabled(&ctx, true);
    let mut cap = Capture::new(&rt, &ctx)?;
    for i in 0..35 {
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(426., 150.))),
            time: Some(i as f64 / 60.),
            ..Default::default()
        };
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(2.);
        let out = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let c = theme::colors(ui);
                let draw = ui.painter();
                let rail = Rect::from_min_max(pos2(6., 24.), pos2(420., 126.));
                let [background, line, accent] = theme::OPTICAL_SAMPLES;
                draw.rect_filled(rail, 51., background);
                if i != 34 {
                    draw.rect_stroke(rail, 51., Stroke::new(1_f32, line), StrokeKind::Inside);
                }
                let x = if i >= 33 {
                    166.
                } else {
                    166. + (i as f32 - 18.) * 4.
                };
                let face = Rect::from_center_size(pos2(x, 75.), vec2(164., 116.));
                draw.add(theme::glass::segment_face(ui, face, 58., c.glass, 1.));

                let white = Color32::WHITE;
                draw.rect_filled(
                    Rect::from_center_size(pos2(108., 64.), vec2(36., 36.)),
                    5.,
                    accent,
                );
                draw.rect_filled(
                    Rect::from_center_size(pos2(108., 71.), vec2(12., 4.)),
                    2.,
                    background,
                );
                draw.text(
                    pos2(108., 98.),
                    Align2::CENTER_CENTER,
                    "扫码",
                    FontId::proportional(16.),
                    accent,
                );
                draw.rect_filled(
                    Rect::from_center_size(pos2(214., 75.), vec2(86., 62.)),
                    31.,
                    accent,
                );
                draw.rect_filled(
                    Rect::from_center_size(pos2(214., 75.), vec2(26., 5.)),
                    3.,
                    white,
                );
                draw.rect_filled(
                    Rect::from_center_size(pos2(214., 75.), vec2(5., 26.)),
                    3.,
                    white,
                );
                draw.circle_filled(pos2(321., 64.), 17., white);
                draw.circle_filled(pos2(321., 64.), 7., background);
                draw.text(
                    pos2(321., 98.),
                    Align2::CENTER_CENTER,
                    "发现",
                    FontId::proportional(16.),
                    white,
                );
                theme::glass::segment_end(ui);
            });
        });
        let path = root.join(format!("artwork-dark-{i}.png"));
        cap.push(&ctx, &out, (i >= 3).then_some(path.as_path()))?;
    }
    Ok(())
}

/// Compare the actual workspace, segmented control and preset at the two
/// end stops, plus the one-visible-document case in a narrow workspace.
#[test]
#[ignore = "Native rail and cap alignment at five display scales"]
fn endcap_capture() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{Desktop, Profile, tabs::Tab};
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (name, dark) in [("light", false), ("dark", true)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut desktop = Desktop::from_book(
            tokio::runtime::Builder::new_current_thread().build()?,
            &ctx,
            None,
            Default::default(),
            String::new(),
        );
        desktop.shell.tabs.open(Tab::Audit);
        let mut profile = Profile::new("ssh");
        profile.id = 1;
        profile.name = "192.0.2.10 · 测试连接 · 演示".into();
        desktop.book.profiles.push(profile);
        desktop.shell.tabs.open(Tab::Connection(1));
        desktop.selected = Some(1);
        theme::glass::set_enabled(&ctx, true);
        theme::reduce_motion(&ctx, true);
        let mut frame = 0;
        for scale in [100, 125, 150, 175, 200] {
            for (end, width) in [("first", 496.), ("last", 496.), ("single", 232.)] {
                let mut current = usize::from(end != "first");
                desktop.shell.audit = current == 0;
                let mut raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(width, 144.))),
                    time: Some(f64::from(frame) / 60.),
                    ..Default::default()
                };
                frame += 1;
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale as f32 / 100.);
                let out = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE.fill(ctx.style().visuals.panel_fill))
                        .show(ctx, |ui| {
                            ui.horizontal(|ui| desktop.tabs(ui));
                            let labels = ["操作记录", "在线客户端"];
                            theme::segments(ui, &mut current, &labels);
                            ui.add_space(6.);
                            theme::presets(ui, labels, labels, Some(current));
                        });
                });
                let path = root.join(format!("endcap-{name}-{scale}-{end}.png"));
                cap.push(&ctx, &out, Some(&path))?;
            }
        }
    }
    Ok(())
}

/// Compare the actual submitted pixels of a static scene before and after
/// changing activation. The first frame matters, not a later steady state.
#[test]
#[ignore = "native GPU and FDSHELL_GLASS_PATH"]
fn first_frame_after_restore() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let rt = tokio::runtime::Runtime::new()?;
    let mut cap = rt.block_on(Capture::with_compiler(&ctx, true))?;
    let mut failures = vec![];
    for glass in [false, true] {
        theme::glass::set_enabled(&ctx, glass);
        for (label, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
            ctx.set_theme(scheme);
            let mut render = |minimized: bool,
                              focused: bool,
                              shot: Option<&str>|
             -> Result<bool, Box<dyn std::error::Error>> {
                let mut raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(340., 100.))),
                    focused,
                    events: vec![Event::WindowFocused(focused)],
                    ..Default::default()
                };
                let vp = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
                vp.minimized = Some(minimized);
                vp.focused = Some(focused);
                let out = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let p = theme::colors(ui);
                        ui.painter().circle_filled(pos2(240., 51.), 37., p.blue);
                        ui.painter().text(
                            pos2(26., 50.),
                            egui::Align2::LEFT_CENTER,
                            "Connections   |   Query",
                            egui::FontId::proportional(15.),
                            p.ink,
                        );
                        theme::glass::thumb(
                            ui,
                            Rect::from_center_size(pos2(190., 50.), vec2(110., 44.)),
                            22.,
                            p.selection,
                            0.85,
                        );
                    });
                });
                let ready=out.shapes.iter().any(|entry| matches!(&entry.shape,egui::Shape::Vec(v) if matches!(v.get(1),Some(egui::Shape::Callback(_)))));
                let path = shot.map(|name| root.join(format!("{glass}-{label}-{name}.png")));
                cap.push(&ctx, &out, path.as_deref())?;
                Ok(ready)
            };
            for _ in 0..400 {
                if render(false, true, None)? == glass {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
            assert_eq!(render(false, true, Some("before"))?, glass);
            let original = std::fs::read(root.join(format!("{glass}-{label}-before.png")))?;
            for (name, minimized) in [("focus", false), ("restore", true)] {
                render(minimized, false, None)?;
                let ready = render(false, true, Some(name))?;
                let same =
                    original == std::fs::read(root.join(format!("{glass}-{label}-{name}.png")))?;
                println!("glass={glass} {label} {name} rendered={ready} identical={same}");
                if ready != glass || !same {
                    failures.push((glass, label, name));
                }
                if !same {
                    for _ in 0..400 {
                        if render(false, true, None)? == glass {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
    Ok(())
}
