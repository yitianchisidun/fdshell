//! Regular regression coverage for swept selection, without a broker or GPU.
use crate::egui::{self, Event, PointerButton, Pos2, Rect, pos2, vec2};
use crate::ui::theme;

#[test]
fn picker_sweep_commits_on_release_only() {
    for glass in [false, true] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::glass::set_enabled(&ctx, glass);
        let mut trigger = Pos2::ZERO;
        let mut rows = [trigger; 4];
        let mut value = 0;
        let mut open = false;
        for i in 0..85 {
            let pos = match i {
                0..=5 | 24..=31 | 50..=57 | 69..=75 => trigger,
                6..=11 => trigger + vec2(0., 9.),
                12..=15 => rows[1],
                16..=23 | 32..=37 => rows[3],
                38..=40 => rows[2],
                41..=49 | 58..=63 | 76..=81 => rows[0],
                _ => pos2(500., 300.),
            };
            let mut events = vec![Event::PointerMoved(pos)];
            if matches!(
                i,
                5 | 20 | 27 | 28 | 36 | 44 | 53 | 54 | 61 | 66 | 72 | 73 | 78 | 81
            ) {
                events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: matches!(i, 5 | 27 | 36 | 53 | 61 | 72 | 78),
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let raw = egui::RawInput {
                events,
                time: Some(f64::from(i) / 60.),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(560., 380.))),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let labels = ["a", "b", "c", "d"];
                    let out = theme::combo("duration")
                        .width(172.)
                        .selected_text(labels[value])
                        .show_ui(ui, |ui| {
                            for (n, label) in labels.iter().enumerate() {
                                let row = ui
                                    .add_enabled_ui(n != 1, |ui| {
                                        theme::choice(ui, &mut value, n, *label)
                                    })
                                    .inner;
                                rows[n] = row.rect.center();
                            }
                        });
                    trigger = out.response.rect.center();
                    open = out.inner.is_some();
                });
            });
            if matches!(i, 11 | 16 | 33 | 42 | 59 | 77) {
                assert!(open, "did not open {i} {glass}, {trigger:?} {rows:?}");
            }
            if matches!(i, 23 | 49 | 68 | 84) {
                assert!(!open, "did not close {i} {glass}");
            }
            let expected = if (20..44).contains(&i) { 3 } else { 0 };
            assert_eq!(value, expected, "frame {i} glass={glass} {rows:?}");
        }
    }
}

#[test]
#[ignore = "Native centre transmission and popup drag paths"]
fn transmission_capture() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::test_frame::Capture;
    use egui::Theme;
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, scheme) in [("light", Theme::Light), ("dark", Theme::Dark)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        theme::glass::set_enabled(&ctx, true);
        ctx.set_theme(scheme);
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut segment = 0;
        let mut value = 0;
        let mut trigger = Pos2::ZERO;
        let mut target = trigger;
        let mut first = trigger;
        for i in 0..60 {
            let pos = match i {
                0..=8 => pos2(75., 24.),
                9..=11 => pos2(120., 24.),
                12..=21 => pos2(75., 24.),
                22..=31 => trigger,
                32..=34 => trigger + vec2(0., 11.),
                35..=39 => first,
                40..=53 => target,
                _ => pos2(410., 48.),
            };
            let mut events = vec![Event::PointerMoved(pos)];
            if matches!(i, 5 | 15 | 31 | 52) {
                events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: matches!(i, 5 | 31),
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut raw = egui::RawInput {
                events,
                time: Some(f64::from(i) / 60.),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(432., 338.))),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(2.);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    // Real accent colours must remain visible through the
                    // centre before, during and after the drag.
                    let p = theme::colors(ui);
                    for (x, c) in [(26., p.failure), (111., p.blue)] {
                        ui.painter().rect_filled(
                            Rect::from_min_size(pos2(x, 0.), vec2(14., 56.)),
                            0.,
                            c,
                        );
                    }
                    theme::segments(ui, &mut segment, &["连接", "数据库", "消息队列"]);
                    ui.add_space(26.);
                    ui.label("SSH 空闲断开");
                    let labels = ["从不", "15 分钟", "30 分钟", "60 分钟", "120 分钟"];
                    trigger = theme::combo("limit")
                        .width(184.)
                        .selected_text(labels[value])
                        .show_ui(ui, |ui| {
                            for (n, label) in labels.iter().enumerate() {
                                let hit = theme::choice(ui, &mut value, n, *label);
                                if n == 0 {
                                    first = hit.rect.center();
                                }
                                if n == 3 {
                                    target = hit.rect.center();
                                }
                            }
                        })
                        .response
                        .rect
                        .center();
                });
            });
            let path = root.join(format!("through-{mode}-{i}.png"));
            let take = matches!(i, 2 | 8 | 10 | 14 | 26 | 38 | 42 | 49 | 56);
            cap.push(&ctx, &out, take.then_some(path.as_path()))?;
            if matches!(i, 2 | 8 | 14 | 26) {
                let rgb = image::open(&path)?.into_rgb8();
                let left = rgb.get_pixel(66, 49).0;
                let right = rgb.get_pixel(236, 49).0;
                println!("transmission {mode} {i} {left:?} {right:?}");
                assert!(
                    left[0].saturating_sub(left[2]) > 24 && right[2].saturating_sub(right[0]) > 24
                );
            }
            assert_eq!(value, if i >= 52 { 3 } else { 0 }, "drag at {mode} {i}");
        }
    }
    Ok(())
}

#[test]
fn cold_picker_drag_survives_batched_pointer_events() {
    let mut end = Pos2::ZERO;
    // Establish the location of the third row, then repeat with completely
    // fresh contexts and no cached popup geometry.
    for split in [0, 1, 2, 3, 4] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut trigger = Pos2::ZERO;
        let mut value = 0;
        let mut open = false;
        for i in 0..12 {
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480., 375.))),
                time: Some(f64::from(i) / 60.),
                ..Default::default()
            };
            let press = |pressed, pos| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            if i == 4 {
                raw.events
                    .extend([Event::PointerMoved(trigger), press(true, trigger)]);
            }
            if split == 0 {
                if i == 5 {
                    raw.events.push(press(false, trigger));
                }
            } else {
                if i == 4 + i32::from(split > 2) {
                    raw.events.push(Event::PointerMoved(end));
                }
                if i == 3 + split {
                    raw.events.push(press(false, end));
                }
            }
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out = theme::combo("batch")
                        .width(140.)
                        .selected_text("a")
                        .show_ui(ui, |ui| {
                            for n in 0..4 {
                                let row = theme::choice(ui, &mut value, n, format!("choice {n}"));
                                if n == 2 && split == 0 {
                                    end = row.rect.center();
                                }
                            }
                        });
                    trigger = out.response.rect.center();
                    open = out.inner.is_some();
                });
            });
            if i < 3 + split {
                assert_eq!(value, 0);
            }
        }
        if split == 0 {
            assert_ne!(end, Pos2::ZERO);
        } else {
            assert_eq!(
                (value, open),
                (2, false),
                "split {split} at {trigger:?} -> {end:?}"
            );
        }
    }
}

#[test]
fn open_picker_handles_single_frame_drags_in_both_directions() {
    for (from, to, expected) in [(3, 0, 0), (0, 3, 3), (2, 1, 2), (1, 0, 2), (3, 4, 2)] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut trigger = Pos2::ZERO;
        let mut rows = [pos2(370., 260.); 5];
        let mut value = 2;
        for i in 0..13 {
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480., 375.))),
                time: Some(f64::from(i) / 60.),
                ..Default::default()
            };
            let press = |pressed, pos| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            if i == 3 {
                raw.events
                    .extend([Event::PointerMoved(trigger), press(true, trigger)]);
            }
            if i == 4 {
                raw.events.push(press(false, trigger));
            }
            if i == 9 {
                assert_ne!(rows[0], rows[4]);
                raw.events.extend([
                    Event::PointerMoved(rows[from]),
                    press(true, rows[from]),
                    Event::PointerMoved(rows[to]),
                    press(false, rows[to]),
                ]);
            }
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out =
                        theme::combo("open")
                            .width(140.)
                            .selected_text("b")
                            .show_ui(ui, |ui| {
                                for (n, pos) in rows[..4].iter_mut().enumerate() {
                                    *pos = ui
                                        .add_enabled_ui(n != 1, |ui| {
                                            theme::choice(ui, &mut value, n, n.to_string())
                                        })
                                        .inner
                                        .rect
                                        .center();
                                }
                            });
                    trigger = out.response.rect.center();
                });
            });
            if i < 9 {
                assert_eq!(value, 2);
            }
        }
        assert_eq!(value, expected, "{from} to {to}");
    }
}

#[path = "audit_sweep.rs"]
mod audit_sweep;

#[test]
fn picker_and_option_use_the_same_idle_plate() {
    for mode in [egui::Theme::Light, egui::Theme::Dark] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::glass::set_enabled(&ctx, true);
        ctx.set_theme(mode);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = egui::Rect::from_min_size(egui::pos2(2., 3.), egui::vec2(125., 32.));
                let row = theme::glass::navigation_face(ui, r, 16., theme::colors(ui).picked, 0.);
                let button = super::surface(
                    ui,
                    r,
                    super::Kind::Picker {
                        open: false,
                        pressed: false,
                        lift: 0.,
                    },
                    false,
                    false,
                );
                assert_eq!(button, row);
                for width in [120., 361., 760.] {
                    let item = r.with_max_x(r.min.x + width);
                    let pressed =
                        theme::item_face(ui, item, 16., false, true, egui::Color32::TRANSPARENT);
                    assert_eq!(pressed, theme::glass::picker(ui, item.shrink(0.75), 0.48));
                    let active =
                        theme::item_face(ui, item, 16., true, false, egui::Color32::TRANSPARENT);
                    assert_eq!(active, theme::glass::picker(ui, item, 0.));
                }
                let label = theme::glass::picker(ui, r, 0.8);
                assert!(matches!(label, egui::Shape::Vec(v) if v.len() == 4));
            });
        });
    }
}
