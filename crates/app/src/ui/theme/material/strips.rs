//! Exercise every segmented control and preset label set at a normal desktop
//! width. This supplements real screen captures, including rarely opened sheets.
use crate::egui::{self, Event, Rect, pos2, vec2};
use crate::ui::{test_frame::Capture, theme};

type Cases<'a> = std::collections::BTreeMap<&'a str, Vec<(&'a str, f32, &'a str, &'a str)>>;

fn strip(ui: &mut egui::Ui, labels: &[&str], preset: bool, current: &mut usize) {
    if !preset {
        theme::segments(ui, current, labels);
        return;
    }
    let index = match *labels {
        [a, b, c] => theme::presets(ui, [a, b, c], [a, b, c], Some(*current)),
        [a, b, c, d] => theme::presets(ui, [a, b, c, d], [a, b, c, d], Some(*current)),
        _ => unreachable!(),
    };
    if let Some(i) = index {
        *current = i;
    }
}

#[test]
#[ignore = "GPU selector matrix with synthetic labels, no live credentials"]
fn module_strips_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    std::fs::create_dir_all(&root)?;
    let input = include_str!("../../../../../../scripts/selector_cases.json");
    let cases: Cases<'_> = serde_json::from_str(input)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, dark) in [("light", false), ("dark", true)] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        theme::glass::set_enabled(&ctx, true);
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut paper = theme::reading::Cache::default();
        let prefs = crate::model::Reading {
            wallpaper: std::env::var_os("FDSHELL_STRIP_WALLPAPER").map(Into::into),
            opacity: 100,
            ..Default::default()
        };
        if prefs.wallpaper.is_some() {
            for _ in 0..200 {
                paper.sync(&ctx, &prefs, None);
                if !paper.loading() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(!paper.loading() && !paper.failed());
        }
        let mut clock = 0.;
        for &(name, width, names, kind) in cases.values().flatten() {
            if std::env::var("FDSHELL_STRIP").is_ok_and(|selected| selected != name) {
                continue;
            }
            let labels: Vec<_> = names.split('|').collect();
            let last = labels.len() - 1;
            let mut current = 0;
            let mut peaks = [0usize; 2];
            let stride = (width - 6.) / labels.len() as f32;
            // Use intermediate samples in every detent, including both outer edges.
            let steps = last * 8;
            let period = steps + 25;
            for f in 0..2 * period {
                let k = f % period;
                let reverse = f >= period;
                let t = k.saturating_sub(4).min(steps) as f32 / steps as f32;
                let x = 11. + stride * (0.5 + last as f32 * if reverse { 1. - t } else { t });
                let pos = pos2(x, 24.);
                let mut events = vec![Event::PointerMoved(pos)];
                let release = steps + 5;
                if k == 3 || k == release {
                    events.push(Event::PointerButton {
                        pos,
                        pressed: k == 3,
                        button: egui::PointerButton::Primary,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let mut raw = egui::RawInput {
                    time: Some(clock),
                    events,
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(width + 16., 50.))),
                    ..Default::default()
                };
                clock += 1. / 60.;
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(2.);
                let out = ctx.run(raw, |ctx| {
                    let mut frame = egui::Frame::central_panel(&ctx.style());
                    if prefs.wallpaper.is_some() {
                        assert!(theme::reading::backdrop(
                            ctx,
                            theme::reading::Layer::Workspace
                        ));
                        frame.fill = egui::Color32::TRANSPARENT;
                    }
                    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                        ui.push_id(name, |ui| {
                            strip(ui, &labels, kind == "preset", &mut current)
                        });
                    });
                });
                let expected = if reverse ^ (k >= release) { last } else { 0 };
                assert_eq!(current, expected, "{name} {mode} frame {f}");
                let crossing = (5..steps + 4).contains(&k);
                let path = root.join(format!("matrix-{name}-{mode}-{f}.png"));
                cap.push(
                    &ctx,
                    &out,
                    (crossing || k == 2 || k == period - 1).then_some(path.as_path()),
                )?;
                if crossing {
                    let jobs = ctx.tessellate(out.shapes, out.pixels_per_point);
                    assert!(
                        jobs.iter()
                            .any(|j| matches!(j.primitive, egui::epaint::Primitive::Callback(_))),
                        "missing pass {name} {mode} frame {f}"
                    );
                    // Ignore the blue accent, neutral shadow, rail and perimeter.
                    let image = image::open(&path)?.into_rgb8();
                    let n = image
                        .rows()
                        .skip(33)
                        .take(34)
                        .flatten()
                        .filter(|pixel| {
                            let [r, g, b] = pixel.0;
                            r.saturating_sub(g) > 16
                                || r.saturating_sub(b) > 16
                                || g.saturating_sub(b) > if dark { 24 } else { 16 }
                        })
                        .count();
                    peaks[usize::from(reverse)] += n;
                }
            }
            println!("{name} {mode} crossings {peaks:?}");
            assert!(
                peaks.into_iter().all(|n| n > 0),
                "no dispersion {name} {mode}"
            );
        }
    }
    Ok(())
}
