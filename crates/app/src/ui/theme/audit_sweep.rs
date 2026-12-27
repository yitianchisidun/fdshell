//! Reproduce the two adjacent selectors in the audit toolbar, including
//! the blank space between items, the popup sizing pass and fractional DPI.
use crate::egui::{self, Event, PointerButton, Pos2, Rect, pos2, vec2};
use crate::ui::{audit, theme};

fn trace(ctx: &egui::Context, scale: f32, mut render: impl FnMut(i32, &egui::FullOutput)) {
    let labels = audit::scope_labels();
    let index = |name| {
        labels
            .iter()
            .position(|s| *s == name)
            .unwrap_or(labels.len())
    };
    let (rabbit, kafka) = (index("RabbitMQ"), index("Kafka"));
    assert!(rabbit < labels.len() && kafka < labels.len());
    let mut rows = [Rect::NOTHING; crate::mcp::AUDIT_SERVICES.len() + 1];
    let mut value = rabbit;
    let mut result = 0;
    let mut trigger = Pos2::ZERO;
    let mut open = false;
    for i in 0..71 {
        let middle = |at: usize| rows[at].center();
        let pos = match i {
            0..=9 | 31..=38 | 59..=61 => trigger,
            10..=15 => middle(rabbit),
            16..=23 => middle(rabbit).lerp(middle(kafka), (i - 15) as f32 / 8.),
            24..=30 => pos2(middle(kafka).x, rows[kafka].bottom() + 0.75),
            39..=42 => middle(kafka),
            43..=50 => middle(kafka).lerp(middle(rabbit), (i - 42) as f32 / 8.),
            51..=58 => middle(rabbit),
            62..=65 => trigger + vec2(0., 14.),
            _ => middle(kafka),
        };
        let mut events = vec![Event::PointerMoved(pos)];
        if matches!(i, 4 | 5 | 13 | 26 | 34 | 35 | 41 | 53 | 61 | 68) {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: matches!(i, 4 | 13 | 34 | 41 | 61),
                modifiers: egui::Modifiers::NONE,
            });
        }
        if i == 26 {
            // Mouse moves after release must not select an adjacent service.
            events.push(Event::PointerMoved(middle(kafka + 1)));
        }
        let mut raw = egui::RawInput {
            events,
            time: Some(f64::from(i) / 60.),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(288., 458.))),
            ..Default::default()
        };
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(scale);
        let out = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(8., 9.);
                ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.y = 32.;
                    let drop = theme::combo("scope")
                        .width(110.)
                        .truncate()
                        .selected_text(labels[value])
                        .show_ui(ui, |ui| {
                            for (n, label) in labels.iter().enumerate() {
                                rows[n] = theme::choice(ui, &mut value, n, *label).rect;
                            }
                        });
                    trigger = drop.response.rect.center();
                    open = drop.inner.is_some();
                    theme::combo("result").width(110.).truncate().show_index(
                        ui,
                        &mut result,
                        audit::RESULTS.len(),
                        |n| audit::RESULTS[n],
                    );
                });
            });
        });
        render(i, &out);
        if matches!(i, 9 | 25 | 40 | 52 | 67) {
            assert!(open, "missing list {i}");
        }
        if matches!(i, 30 | 58 | 70) {
            assert!(!open, "still open {i}");
        }
        assert_eq!(result, 0);
        let expected = if (26..53).contains(&i) || i >= 68 {
            kafka
        } else {
            rabbit
        };
        assert_eq!(
            value, expected,
            "frame {i} scale {scale} pointer {pos:?} Kafka {:?} RabbitMQ {:?}",
            rows[kafka], rows[rabbit]
        );
    }
}

#[test]
fn picker_audit_service_sweep() {
    for glass in [false, true] {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            theme::glass::set_enabled(&ctx, glass);
            trace(&ctx, scale, |_, _| {});
        }
    }
}

#[test]
#[ignore = "Real service picker and adjacent result selector with GPU composition"]
fn audit_filter_capture() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::test_frame::Capture;
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        theme::glass::set_enabled(&ctx, true);
        ctx.set_theme(scheme);
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut status = Ok(());
        trace(&ctx, 1.25, |i, out| {
            let path = root.join(format!("audit-{mode}-{i}.png"));
            if status.is_ok() {
                status = cap.push(&ctx, out, Some(&path));
            }
        });
        status?;
    }
    Ok(())
}

#[test]
fn picker_scrolls_while_held_in_a_short_viewport() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let labels = audit::scope_labels();
    let mut trigger = Pos2::ZERO;
    let mut clip = Rect::NOTHING;
    let mut first = Rect::NOTHING;
    let mut initial = 0.;
    let mut value = 0;
    for i in 0..68 {
        let pos = match i {
            0..=5 => trigger,
            6..=11 => trigger + vec2(0., 14.),
            _ => pos2(clip.center().x, clip.bottom() - 4.),
        };
        let mut events = vec![Event::PointerMoved(pos)];
        if matches!(i, 5 | 64) {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: i == 5,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let raw = egui::RawInput {
            events,
            time: Some(f64::from(i) / 60.),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(280., 230.))),
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                trigger = theme::combo("scroll")
                    .width(140.)
                    .selected_text(labels[value])
                    .show_ui(ui, |ui| {
                        clip = ui.clip_rect();
                        for (n, label) in labels.iter().enumerate() {
                            let row = theme::choice(ui, &mut value, n, *label);
                            if n == 0 {
                                first = row.rect;
                            }
                        }
                    })
                    .response
                    .rect
                    .center();
            });
        });
        if i == 11 {
            initial = first.top();
            assert!(clip.is_positive() && clip.bottom() < 230.);
        }
        if i < 64 {
            assert_eq!(value, 0);
        }
    }
    assert!(
        initial - first.top() > 80.,
        "clip {clip:?}, first {first:?} start {initial}"
    );
    assert_eq!(value, labels.len() - 1);
}

// Only an incident object can change the colour in a lens. Keep the
// pointer, clock, labels, underlying rail and camera fixed across captures.
#[test]
#[ignore = "GPU transmission, locality and colour budget"]
fn incident_colour_capture() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::test_frame::Capture;
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        theme::glass::set_enabled(&ctx, true);
        ctx.set_theme(scheme);
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut samples = Vec::new();
        let mut value = 0;
        for i in 0..25 {
            let pos = pos2(if i < 7 { 74. } else { 94. }, 24.);
            let mut events = vec![Event::PointerMoved(pos)];
            if i == 4 {
                events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut raw = egui::RawInput {
                events,
                time: Some(f64::from(i) / 60.),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(432., 50.))),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(2.);
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let p = theme::colors(ui);
                    let c = match i {
                        20 => Some(p.primary),
                        21 => Some(p.failure),
                        22 => Some(p.success),
                        23 => Some(p.primary),
                        _ => None,
                    };
                    if let Some(c) = c {
                        let width = if i == 23 { 194. } else { 17. };
                        ui.painter().rect_filled(
                            Rect::from_min_size(pos2(15., 0.), vec2(width, 50.)),
                            0.,
                            c,
                        );
                    }
                    theme::segments(ui, &mut value, &["连接", "数据库", "消息队列"]);
                });
            });
            let path = root.join(format!("incident-{mode}-{i}.png"));
            cap.push(&ctx, &out, (i >= 19).then_some(path.as_path()))?;
            if i >= 19 {
                samples.push(image::open(path)?.into_rgb8());
            }
        }
        for (number, sample) in samples.iter().enumerate().skip(1) {
            let delta = |x, y| {
                let rgb = sample.get_pixel(x, y).0;
                let base = samples[0].get_pixel(x, y).0;
                rgb.into_iter()
                    .zip(base)
                    .map(|(a, b)| a.abs_diff(b))
                    .max()
                    .unwrap_or_default()
            };
            let contact = (40..56).map(|x| delta(x, 50)).max().unwrap_or_default();
            let distant = (118..315)
                .flat_map(|x| (22..75).map(move |y| (x, y)))
                .map(|(x, y)| delta(x, y))
                .max()
                .unwrap_or_default();
            let [r, g, b] = sample.get_pixel(125, 50).0;
            let chroma = r.max(g).max(b) - r.min(g).min(b);
            println!("incident {mode} {number} local={contact} distant={distant} spread={chroma}");
            if number == 4 {
                assert!((12..=51).contains(&chroma));
            } else {
                assert!(distant <= 1);
            }
            if number < 4 {
                assert!(contact > 8);
            }
            if number == 5 {
                assert_eq!(contact, 0);
            }
        }
    }
    Ok(())
}

/// Same Chinese and Latin stems at rest and under a stationary long press.
/// Render physical density directly. Never rescale the reference screenshot.
#[test]
#[ignore = "GPU native coverage across desktop scale factors"]
fn native_label_capture() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::test_frame::Capture;
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        theme::glass::set_enabled(&ctx, true);
        ctx.set_theme(scheme);
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut selected = 1;
        let pos = pos2(216., 24.);
        let mut frame = 0;
        for percent in [100, 125, 150, 175, 200] {
            for step in 0..=35 {
                let mut events = vec![Event::PointerMoved(pos)];
                if matches!(step, 3 | 19) {
                    events.push(Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: step == 3,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let mut raw = egui::RawInput {
                    events,
                    time: Some(f64::from(frame) / 60.),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(432., 52.))),
                    ..Default::default()
                };
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(percent as f32 / 100.);
                let out = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        theme::segments(ui, &mut selected, &["全部连接", "数据库 SQL", "消息队列"]);
                    });
                });
                let dest = root.join(format!("type-{mode}-{percent}-{step}.png"));
                if matches!(step, 2 | 18) {
                    let jobs = ctx.tessellate(out.shapes.clone(), out.pixels_per_point);
                    assert_eq!(
                        jobs.iter().any(|job| matches!(
                            job.primitive,
                            egui::epaint::Primitive::Callback(_)
                        )),
                        step == 18
                    );
                }
                cap.push(&ctx, &out, matches!(step, 2 | 18).then_some(dest.as_path()))?;
                assert_eq!(selected, 1);
                frame += 1;
            }
        }
    }
    Ok(())
}
