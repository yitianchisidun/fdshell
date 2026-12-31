use super::*;

#[test]
fn latency_belongs_to_the_connection_in_both_lists() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = ops_lab::scene();
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut book = crate::model::Book::default();
    let mut profile = Profile::new("ssh");
    profile.name = "a very long name for a server that must be truncated".into();
    profile.host = "localhost".into();
    profile.user = "demo".into();
    let ssh = book.put(profile.clone()).ok_or("ssh")?;
    let mut redis = Profile::new("redis");
    redis.name = "demo".into();
    redis.host = "localhost".into();
    redis.database = "0".into();
    let redis = book.put(redis).ok_or("redis")?;
    let mut app = Desktop::from_book(rt, &ctx, None, book, String::new());
    app.shell.branches.normal.groups[navigation::slot(Category::All)] = true;
    app.shell.record_latency(ssh, Some(123));
    app.shell.record_latency(redis, Some(0));
    let draw = |app: &mut Desktop| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(960., 760.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::left("tree")
                    .exact_width(220.)
                    .show(ctx, |ui| app.sidebar(ui));
                egui::CentralPanel::default().show(ctx, |ui| app.home(ui, 0.));
            },
        )
    };
    for hide in [false, true, false] {
        let mut edited = app.book.clone();
        edited.hide_latency = hide;
        app.replace_book(edited);
        draw(&mut app);
        let out = draw(&mut app);
        for label in ["123 ms", "<1 ms"] {
            let count = out
                .shapes
                .iter()
                .filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label))
                .count();
            assert_eq!(count, if hide { 0 } else { 2 }, "{label}");
        }
        assert!(app.probe.is_none());
    }
    let mut edited = app.book.clone();
    profile.id = ssh;
    profile.host = "other.invalid".into();
    edited.put(profile).ok_or("edit")?;
    app.replace_book(edited);
    assert!(!app.shell.latency.contains_key(&ssh));
    assert_eq!(app.shell.latency.get(&redis), Some(&0));
    Ok(())
}

#[test]
fn ssh_elapsed_time_follows_the_saved_owner_of_a_background_tab()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = ops_lab::scene();
    // This runtime is never driven. The synthetic terminal cannot contact a server.
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut book = crate::model::Book::default();
    let mut p = Profile::new("ssh");
    p.host = "localhost".into();
    p.user = "demo".into();
    let owner = book.put(p).ok_or("profile")?;
    let other = book.duplicate(owner, "copy").ok_or("duplicate")?;
    let mut app = Desktop::from_book(rt, &ctx, None, book, String::new());
    app.connection_action(&ctx, owner, tabs::Action::NewTerminal);
    let session = app.selected.ok_or("terminal")?;
    assert_ne!(session, owner);
    app.select(Some(other));
    app.poll_terminals(&ctx);
    assert!(app.shell.latency.is_empty());
    let terminal = app.terminals.get_mut(&session).ok_or("session")?;
    let clock = terminal.opening.clone().ok_or("opening")?;
    clock.finish(true);
    terminal.simulate_live();
    app.poll_terminals(&ctx);
    assert_eq!(app.shell.latency.get(&owner).copied(), clock.ms());
    assert_eq!(app.shell.latency.len(), 1);
    Ok(())
}

#[test]
fn worker_timing_is_consumed_once_and_cannot_switch_owners() {
    let mut shell = tools::ShellState::default();
    let clock = crate::task::Opening::start();
    let mut pending = Some(clock.clone());
    shell.poll_latency(7, &mut pending);
    assert!(pending.is_some() && shell.latency.is_empty());
    clock.finish(true);
    let sample = clock.ms();
    clock.finish(false);
    shell.poll_latency(7, &mut pending);
    shell.poll_latency(8, &mut pending);
    assert_eq!(shell.latency.get(&7).copied(), sample);
    assert!(sample.is_some() && pending.is_none() && !shell.latency.contains_key(&8));
    let failed = crate::task::Opening::start();
    failed.finish(false);
    shell.poll_latency(7, &mut Some(failed));
    assert!(shell.latency.is_empty());
}

#[test]
fn logo_drag_moves_the_native_window_and_spares_toolbar_actions() -> std::io::Result<()> {
    for (x, expected) in [(55., true), (164., true), (258., false)] {
        let ctx = egui::Context::default();
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let mut moved = false;
        for step in 0..3 {
            let mut input = egui::RawInput::default();
            let pos = egui::pos2(x + if step == 2 { 70. } else { 0. }, 19.);
            input.events.push(egui::Event::PointerMoved(pos));
            if step == 1 {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    pressed: true,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let out = ctx.run(input, |ctx| {
                egui::SidePanel::left("drag-tree")
                    .exact_width(282.)
                    .show(ctx, |ui| app.sidebar(ui));
            });
            moved |= out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::StartDrag));
        }
        assert_eq!(moved, expected, "x={x}");
    }
    Ok(())
}

#[test]
fn wrapped_options_toggle_on_label_and_track() {
    let ctx = egui::Context::default();
    let mut value = false;
    let mut run = |events| {
        let mut rect = egui::Rect::NOTHING;
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rect = ui
                        .scope(|ui| {
                            ui.set_width(140.);
                            option(
                                ui,
                                "Read-only protection for the current connection",
                                &mut value,
                            )
                        })
                        .response
                        .rect;
                });
            },
        );
        (rect, value)
    };
    let (r, _) = run(vec![]);
    assert!(r.height() > 28. && r.width() <= 141., "{r:?}");
    for (pos, want) in [
        (r.left_center() + vec2(10., 0.), true),
        (r.right_center() - vec2(18., 0.), false),
    ] {
        let press = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        run(vec![egui::Event::PointerMoved(pos), press(true)]);
        assert_eq!(run(vec![press(false)]).1, want);
    }
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    let left = r.right_center() - vec2(34., 0.);
    let right = r.right_center() - vec2(11., 0.);
    for (from, to, want) in [(left, right, true), (right, left, false)] {
        run(vec![egui::Event::PointerMoved(from), press(from, true)]);
        assert_ne!(run(vec![egui::Event::PointerMoved(to)]).1, want);
        assert_eq!(run(vec![press(to, false)]).1, want);
    }
}
#[test]
fn secondary_text_cannot_displace_commands_or_menu_actions() {
    let ctx = egui::Context::default();
    for width in [130., 210., 320.] {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(width);
                for (name, style, suffix) in [
                    (
                        "touch",
                        RowStyle::Completion,
                        "更新时间戳，默认在文件不存在时创建空文件",
                    ),
                    (
                        "sudo -i",
                        RowStyle::Completion,
                        "Run the target user's login shell",
                    ),
                    ("HGET", RowStyle::Completion, "<key> <field>"),
                    ("Copy", RowStyle::Shortcut, "Ctrl+Shift+C"),
                    ("docker ps", RowStyle::Code, "Docker"),
                ] {
                    styled_row(ui, "ssh", name, false, 28., style, suffix);
                }
            });
        });
        for name in ["touch", "sudo -i", "HGET", "Copy", "docker ps"] {
            assert!(
                out.shapes
                    .iter()
                    .any(|s| matches!(&s.shape,egui::Shape::Text(label)
                    if label.galley.text()==name && !label.galley.elided)),
                "{name} at {width}"
            );
        }
    }
}
#[test]
fn rail_symbols_share_a_center_at_every_scale() {
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(scale);
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(36.);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.;
                        let a = icon_button(ui, "add", "Add", vec2(30., 30.));
                        let b = icon_button(ui, "book", "Library", vec2(30., 30.));
                        assert_eq!(a.rect.y_range(), b.rect.y_range());
                        assert!(a.rect.left() > b.rect.right());
                    });
                });
            });
        });
        let marks: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Mesh(m) => Some((m.calc_bounds(), m.vertices[0].uv)),
                _ => None,
            })
            .collect();
        assert_eq!(marks.len(), 2);
        let [(add, plus_uv), (book, book_uv)] = [marks[0], marks[1]];
        assert_ne!(plus_uv, book_uv);
        assert_eq!(add.size(), book.size());
        assert!(book.is_finite() && add.is_finite());
        assert!((add.center().y - book.center().y).abs() * scale <= 0.5);
        assert!(book.right() < add.left());
    }
}
#[test]
fn action_baselines_match_for_both_themes() {
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let ctx = egui::Context::default();
        ctx.set_theme(theme);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.set_height(52.);
                    let a = action(ui, "Apply", Role::Primary);
                    let b = action(ui, "Cancel", Role::Secondary);
                    let d = action(ui, "Remove", Role::Danger);
                    assert_eq!(a.rect.height(), ACTION_HEIGHT);
                    assert_eq!(a.rect.y_range(), b.rect.y_range());
                    assert_eq!(a.rect.y_range(), d.rect.y_range());
                    assert!(b.rect.right() < a.rect.left());
                });
            });
        });
    }
}
#[test]
fn tree_text_advances_once_per_level_including_leaves() {
    let ctx = egui::Context::default();
    for (width, step) in [(162., 9.), (234., 11.)] {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(width, 400.),
            )),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    let mut level = TreeLevel::ROOT;
                    for title in ["All", "Folder", "Conn", "DB", "Tables", "Orders"] {
                        ui.horizontal(|ui| {
                            level.indent(ui);
                            if title == "Orders" {
                                tree_leaf(ui, "grid", title, false);
                            } else {
                                branch(ui, "folder", title, "", true, false);
                            }
                        });
                        level = level.child();
                    }
                });
        });
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if !t.galley.text().is_empty() => Some(t.pos.x),
                _ => None,
            })
            .collect();
        assert_eq!(labels.len(), 6);
        assert!(
            labels.windows(2).all(|w| (w[1] - w[0] - step).abs() < 0.6),
            "{labels:?}"
        );
    }
}
#[test]
fn full_menu_row_is_one_target() {
    verify_click(None);
}
#[test]
fn branch_arrow_icon_and_text_are_one_target() {
    for x in [12., 34., 74.] {
        verify_click(Some(x));
    }
}
fn verify_click(offset: Option<f32>) {
    let ctx = egui::Context::default();
    let mut expected = None;
    for event in 0..4 {
        let mut raw = egui::RawInput::default();
        if let Some(r) = expected {
            let r: egui::Rect = r;
            let pos = r.left_center() + vec2(offset.unwrap_or(r.width() - 5.), 0.);
            raw.events.push(egui::Event::PointerMoved(pos));
            if event > 1 {
                raw.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: event == 2,
                    modifiers: Default::default(),
                });
            }
        }
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let hit = if offset.is_some() {
                    branch(ui, "folder", "Folder", "", false, false)
                } else {
                    menu_item(ui, "ssh", "SSH")
                };
                expected = Some(hit.rect);
                if event > 0 {
                    assert!(hit.hovered());
                }
                assert_eq!(hit.clicked(), event == 3);
            });
        });
    }
}

#[test]
fn status_hover_shows_only_the_label_in_both_toolbar_layouts() {
    for width in [220., 360.] {
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.interaction.tooltip_delay = 0.);
        let render = |time| {
            let input = egui::RawInput {
                time: Some(time),
                events: vec![egui::Event::PointerMoved(egui::pos2(20., 20.))],
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    monitor::tool_clicked(ui, false, monitor::Tool::Status, width);
                });
            })
        };
        for i in 0..4 {
            render(i as f64);
        }
        let output = render(4.);
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        // Icon-only buttons need a tooltip. Full-width buttons already show the label.
        assert_eq!(labels, [localize("状态")]);
    }
}

#[test]
fn content_feedback_stays_centered_without_reserving_a_row() {
    let ctx = egui::Context::default();
    let area = egui::Rect::from_min_size(egui::pos2(100., 75.), vec2(310., 250.));
    for mode in 0..3 {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let ui = ui.new_child(egui::UiBuilder::new().max_rect(area));
                let before = ui.available_rect_before_wrap();
                match mode {
                    0 => failure_notice(&ui, "Missing directory"),
                    1 => progress_line(&ui, area),
                    _ => {
                        feedback::centered(ctx, area, feedback::Tone::Failure, "Save failed");
                        feedback::finish(ctx);
                    }
                }
                assert_eq!(ui.available_rect_before_wrap(), before);
            });
        });
        let labels: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t),
                _ => None,
            })
            .collect();
        if mode == 1 {
            assert!(labels.is_empty());
            assert!(
                out.shapes
                    .iter()
                    .any(|s| s.clip_rect.top() == area.top() && s.clip_rect.height() == 2.)
            );
            continue;
        }
        assert_eq!(labels.len(), 1);
        let label = labels[0];
        let center = label.pos + label.galley.size() * 0.5;
        assert!((center.y - area.center().y).abs() < 1.);
        if mode == 0 {
            assert_eq!(label.fallback_color, ctx.style().visuals.error_fg_color);
        }
    }
}

#[test]
fn sidebar_hides_connections_until_expanded_or_searched() -> std::io::Result<()> {
    let ctx = egui::Context::default();
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
    app.book.folders.push("Ops".into());
    let mut p = Profile::new("ssh");
    p.id = 1;
    p.name = "fixture-host".into();
    p.folder = "Ops".into();
    app.book.profiles.push(p);

    let render = |app: &mut Desktop| {
        let out = ctx.run(Default::default(), |ctx| {
            egui::SidePanel::left("test-tree")
                .exact_width(282.)
                .show(ctx, |ui| app.sidebar(ui));
        });
        let shown = |name: &str| {
            out.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(label) if label.galley.text() == name),
            )
        };
        (shown("Ops"), shown("fixture-host"))
    };
    assert_eq!(render(&mut app), (false, false));
    app.filter = "fixture".into();
    assert_eq!(render(&mut app), (true, true));
    app.filter.clear();
    assert_eq!(render(&mut app), (false, false));
    app.shell.branches.normal.groups[navigation::slot(Category::All)] = true;
    assert_eq!(render(&mut app), (true, false));
    app.shell.branches.normal.reveal(Category::All, "Ops");
    assert_eq!(render(&mut app), (true, true));
    app.shell = ShellState::default();
    assert_eq!(render(&mut app), (false, false));
    Ok(())
}

#[test]
fn navigation_idle_frames_with_large_book() -> std::io::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let ctx = egui::Context::default();
    let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
    app.book.profiles = (1..=10_000)
        .map(|id| {
            let mut p = Profile::new(if id % 2 == 0 { "ssh" } else { "mysql" });
            p.id = id;
            p.name = format!("production-server-{id}");
            p.host = "private.invalid".into();
            p
        })
        .collect();
    app.shell.branches.normal.groups[navigation::slot(Category::All)] = true;
    let profile = std::env::var_os("FDSHELL_PERF").is_some();
    for search in ["", "server-9", "server-10000"] {
        app.filter = search.into();
        let mut samples = vec![];
        for _ in 0..if profile { 23 } else { 2 } {
            let start = std::time::Instant::now();
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1280., 800.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("test-tree")
                        .exact_width(282.)
                        .show(ctx, |ui| app.sidebar(ui));
                    egui::CentralPanel::default().show(ctx, |ui| app.home(ui, 12.));
                },
            );
            samples.push(start.elapsed().as_micros());
            if search == "server-10000" {
                assert!(out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(label) if label.galley.text()=="production-server-10000")));
            }
        }
        if profile {
            let warm = &mut samples[3..];
            warm.sort_unstable();
            eprintln!(
                "PERF navigation filter={search:?} median={} us p95={} us",
                warm[9], warm[18]
            );
        }
    }
    Ok(())
}

#[test]
fn skeletons_are_clipped_bounded_and_static_when_motion_is_reduced() {
    let ctx = egui::Context::default();
    let rect = egui::Rect::from_min_size(egui::pos2(20., 20.), vec2(720., 300.));
    theme::reduce_motion(&ctx, true);
    for _ in 0..3 {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let before = ui.available_rect_before_wrap();
                loading_panel(ui, rect, false);
                assert_eq!(before, ui.available_rect_before_wrap());
            });
        });
        let count = out
            .shapes
            .iter()
            .filter(|s| s.clip_rect == rect.shrink2(vec2(12., 6.)))
            .count();
        assert_eq!(count, 36);
    }
}

#[test]
fn clear_search_is_a_single_edit_and_restores_keyboard_focus() {
    let ctx = egui::Context::default();
    let mut value = String::from("narrow");
    let mut frame = |events| {
        let mut result = None;
        let _ = ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(196., 64.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(180.);
                    let r = search_box(ui, &mut value, "Search", "Ctrl+K", 30.);
                    result = Some((
                        r.changed(),
                        r.has_focus(),
                        value.clone(),
                        egui::pos2(ui.max_rect().right(), r.rect.center().y),
                    ));
                });
            },
        );
        result.unwrap_or_default()
    };
    let pos = frame(vec![]).3 - vec2(15., 0.);
    let click = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![egui::Event::PointerMoved(pos), click(true)]);
    let (changed, focused, text, _) = frame(vec![click(false)]);
    assert!(changed && focused && text.is_empty());
    assert!(!frame(vec![]).0);
    assert_eq!(frame(vec![egui::Event::Text("ok".into())]).2, "ok");
}

#[test]
fn compact_segments_keep_long_options_inside_a_single_row() {
    for (width, scale) in [(160., 1.), (243., 1.5), (502., 2.)] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.set_pixels_per_point(scale);
        // egui applies zoom against the previous frame's screen rect first.
        let _ = ctx.run(Default::default(), |_| {});
        let mut value = 1;
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width + 16., 90.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(width);
                        let r = ui
                            .scope(|ui| {
                                theme::segments(
                                    ui,
                                    &mut value,
                                    &[
                                        "Basic settings",
                                        "Session & subscriptions",
                                        "Security and access",
                                    ],
                                )
                            })
                            .response
                            .rect;
                        assert!(
                            r.width() <= width + 1. && r.height() <= 36.,
                            "{width} {r:?}"
                        );
                        assert_eq!(value, 1);
                    });
                },
            );
        }
    }
}

#[test]
fn connection_actions_stay_on_screen_in_a_short_window() -> Result<(), Box<dyn std::error::Error>> {
    let folder = std::env::var_os("FDSHELL_PROFILE_PREVIEW").map(std::path::PathBuf::from);
    if let Some(root) = &folder {
        std::fs::create_dir_all(root)?;
    }
    check_profiles(vec2(670., 480.), egui::Theme::Light, folder.as_deref())?;
    check_profiles(vec2(1240., 760.), egui::Theme::Dark, folder.as_deref())
}

fn check_profiles(
    size: egui::Vec2,
    scheme: egui::Theme,
    folder: Option<&std::path::Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    let ctx = egui::Context::default();
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut capture = folder
        .map(|_| test_frame::Capture::new(&rt, &ctx))
        .transpose()?;
    let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
    ctx.set_theme(scheme);
    theme::reduce_motion(&ctx, true);
    theme::glass::set_enabled(&ctx, true);
    for driver in [
        "ssh", "mysql", "postgres", "dm", "redis", "docker", "kafka", "rocketmq", "rabbitmq",
        "mqtt",
    ] {
        app.begin_connection(driver);
        let draft = app.draft.as_mut().ok_or("missing draft")?;
        draft.mcp_access = true;
        let port = draft.port.to_string();
        for page in 0..match driver {
            "mqtt" => 3,
            "kafka" | "rocketmq" | "rabbitmq" => 2,
            _ => 1,
        } {
            app.check.connection_page = page;
            for n in 0..4 {
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                let frame = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |_| {});
                        let m = modal(ctx, "profile").show(ctx, |ui| {
                            app.profile_body(ui, true);
                        });
                        if n >= 2 {
                            assert!(
                                screen.expand(1.).contains_rect(m.response.rect),
                                "{driver} page {page} {:?}",
                                m.response.rect
                            );
                        }
                    },
                );
                assert_eq!(
                    app.check.port_input.as_deref(),
                    Some(port.as_str()),
                    "{driver} {page}"
                );
                if let (Some(root), Some(cap)) = (folder, capture.as_mut()) {
                    let path = root.join(format!("{driver}-{page}-{scheme:?}.png"));
                    cap.push(&ctx, &frame, (n == 3).then_some(path.as_path()))?;
                }
                if n >= 2 {
                    for label in [localize("创建并打开"), localize("测试连接")] {
                        assert!(
                            frame.shapes.iter().any(|s| match &s.shape {
                                egui::Shape::Text(t) if t.galley.text() == label =>
                                    s.clip_rect.expand(1.).intersect(screen).contains_rect(
                                        egui::Rect::from_min_size(t.pos, t.galley.size())
                                    ),
                                _ => false,
                            }),
                            "{driver} page {page}: {label}"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
fn draft_dialog_ignores_backdrop_but_accepts_explicit_escape() {
    let ctx = egui::Context::default();
    let draw = |events| {
        let mut result = (false, false);
        let _ = ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(670., 480.),
                )),
                ..Default::default()
            },
            |ctx| {
                let m = modal(ctx, "draft").show(ctx, |ui| {
                    ui.set_width(280.);
                    ui.label("A draft");
                });
                result = (m.backdrop_response.clicked(), theme::cancel_edit(&m));
            },
        );
        result
    };
    draw(vec![]);
    draw(vec![]);
    let pos = egui::pos2(24., 24.);
    let press = |pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    draw(vec![egui::Event::PointerMoved(pos), press(true)]);
    assert_eq!(draw(vec![press(false)]), (true, false));
    assert!(
        draw(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE
        }])
        .1
    );
}

// A fast loopback can replace the home row with a database row between clicks.
#[test]
fn double_clicking_redis_does_not_open_the_db_under_the_pointer() {
    let ctx = egui::Context::default();
    let mut profile = Profile::new("redis");
    profile.id = 88;
    let frame = |home, events| {
        let mut opened = false;
        let _ = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rect = egui::Rect::from_min_size(egui::pos2(40., 40.), vec2(300., 40.));
                    let hit = ui.interact(rect, ui.id().with(home), egui::Sense::click());
                    opened = if home {
                        connect::activate_profile(&hit, &profile)
                    } else {
                        navigation_click(&hit)
                    };
                });
            },
        );
        opened
    };
    let click = |home, x| {
        let pos = egui::pos2(x, 60.);
        let event = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        frame(home, vec![]);
        frame(home, vec![egui::Event::PointerMoved(pos), event(true)]);
        frame(home, vec![event(false)])
    };
    assert!(click(true, 70.));
    assert!(
        !click(false, 71.),
        "second click passed through to a different page"
    );
    assert!(
        click(false, 151.),
        "a deliberate click elsewhere must work immediately"
    );
}

/// Generate only a new, empty benchmark root. Never read user profiles.
#[test]
#[ignore = "Used by scripts/bench_idle.ps1 with a fresh directory"]
fn prepare_idle_sample() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var_os("FDSHELL_IDLE_ROOT").ok_or("root")?);
    let glass = match std::env::var("FDSHELL_IDLE_GLASS")?.as_str() {
        "on" => true,
        "off" => false,
        _ => return Err("mode".into()),
    };
    if !root.is_absolute()
        || !root
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("fdshell-idle-"))
    {
        return Err("invalid sample root".into());
    }
    let dir = root.join("fdshell");
    std::fs::create_dir(&dir)?;
    let (vault, mut book) = crate::storage::Vault::test_store(dir.clone())?;
    book.disable_glass = Some(!glass);
    book.dark = Some(false);
    book.disable_updates = true;
    book.hide_latency = true;
    for id in 1..=14 {
        let mut p = crate::Profile::new("ssh");
        p.host = "127.0.0.1".into();
        p.user = "demo".into();
        p.name = format!("Lab {id}");
        p.id = id;
        book.profiles.push(p);
        book.serial = id;
    }
    vault.save(&mut book)?;
    drop(vault);
    let (_, check) = crate::storage::Vault::test_store(dir)?;
    assert_eq!(check.disable_glass, Some(!glass));
    assert_eq!(check.profiles.len(), 14);
    Ok(())
}
