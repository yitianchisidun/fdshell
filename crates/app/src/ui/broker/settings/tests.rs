use super::*;
use crate::ui::{ops_lab::scene, test_frame::Capture};
use egui::{Event, FullOutput, Pos2, Rect, Shape};

fn frame(
    ctx: &egui::Context,
    width: f32,
    scale: f32,
    events: Vec<Event>,
    draw: impl FnMut(&mut Ui),
) -> FullOutput {
    let mut raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width + 40., 490.))),
        events,
        ..Default::default()
    };
    raw.viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(scale);
    let mut draw = draw;
    ctx.run(raw, |ctx| {
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(20))
            .show(ctx, &mut draw);
    })
}

fn sample() -> mqtt::Settings {
    mqtt::Settings {
        presets: "lab/+/state\nlab/+/command\nlab/#".into(),
        ..Default::default()
    }
}

#[test]
fn preset_controls_align_with_the_text_and_stay_clickable() -> Result<(), &'static str> {
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let ctx = scene();
        for width in [300., 504.] {
            let mut s = sample();
            let draw = |s: &mut mqtt::Settings, events| {
                frame(&ctx, width, scale, events, |ui| presets(ui, s))
            };
            draw(&mut s, vec![]);
            let output = draw(&mut s, vec![]);
            let label = |value: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        Shape::Text(t) if t.galley.text() == value => {
                            Some(t.pos.y + t.galley.size().y * 0.5)
                        }
                        _ => None,
                    })
                    .ok_or("missing preset label")
            };
            // Inspect actual atlas glyphs, not the allocated row rectangles.
            let icons = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    let Shape::Mesh(mesh) = &shape.shape else {
                        return None;
                    };
                    let rect = mesh.calc_bounds();
                    ((rect.width() - theme::ICON).abs() < 0.1
                        && shape.clip_rect.contains_rect(rect))
                    .then_some(rect.center())
                })
                .collect::<Vec<_>>();
            assert_eq!(icons.len(), 7, "{scale}x {width}: {icons:?}");
            let add = icons[0];
            assert!(add.x + TOOL_BUTTON.x / 2. <= width + 20. - theme::SCROLLBAR + 0.5);
            let aligned = |a: f32, b: f32| {
                assert!(
                    (a - b).abs() * scale <= 1.01,
                    "{scale}x {width}: {a} vs {b}"
                )
            };
            aligned(add.y, label(l("订阅预设"))?);
            aligned(add.y, label(l("可选"))?);
            for (row, entry) in icons[1..].as_chunks::<2>().0.iter().zip(s.presets.lines()) {
                aligned(row[0].y, label(entry)?);
                aligned(row[1].y, row[0].y);
                aligned(row[1].x, add.x);
            }
            let click = |s: &mut mqtt::Settings, pos| {
                draw(s, vec![Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    draw(
                        s,
                        vec![Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: Default::default(),
                        }],
                    );
                }
            };
            click(&mut s, icons[4]);
            assert_eq!(s.presets, "lab/+/state\nlab/#");
            click(&mut s, add);
            draw(&mut s, vec![Event::Text("lab/new".into())]);
            assert_eq!(s.presets, "lab/+/state\nlab/#\nlab/new");
        }
    }
    Ok(())
}

#[test]
#[ignore = "Offscreen GPU, requires FDSHELL_SERVICE_SHOTS"]
fn preset_screenshots() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_SERVICE_SHOTS")?);
    let rt = Runtime::new()?;
    for (name, theme, width, scale) in [
        ("light", egui::Theme::Light, 504., 1.25),
        ("dark", egui::Theme::Dark, 300., 1.5),
    ] {
        let ctx = scene();
        ctx.set_theme(theme);
        let mut capture = Capture::new(&rt, &ctx)?;
        let mut s = sample();
        if width == 300. {
            s.presets
                .push_str("\nlab/+/sensor/+/very-long-topic/+/data\nlab/events");
        }
        let path = root.join(format!("mqtt-presets-{name}.png"));
        for i in 0..5 {
            let output = frame(&ctx, width, scale, vec![], |ui| session(ui, &mut s));
            capture.push(&ctx, &output, (i == 4).then_some(path.as_path()))?;
        }
    }
    Ok(())
}
