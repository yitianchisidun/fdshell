//! Exercise the inline editor, including RTL footers, font fallback and DPI rounding.
use super::*;
use crate::locale::Language;
use egui::{Event, Rect, vec2};

type Check = Result<(), Box<dyn std::error::Error>>;

fn exercise(
    ctx: &egui::Context,
    total: Total,
    scale: f32,
    mut capture: impl FnMut(&egui::FullOutput, bool) -> Check,
) -> Check {
    let mut pos = egui::Pos2::ZERO;
    for step in 0..20 {
        let events = match step {
            2 => vec![Event::PointerMoved(pos)],
            3 | 4 => vec![Event::PointerButton {
                pos,
                pressed: step == 3,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            }],
            7 => vec![Event::Text("13".into())],
            _ => vec![],
        };
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320., 240.))),
            events,
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .ok_or("root viewport")?
            .native_pixels_per_point = Some(scale);
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add_space(188.);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(12.);
                    if matches!(total, Total::AtLeast(_)) {
                        cached(ui, 8, 5..=15, true);
                    } else {
                        jump(ui, 8, total, matches!(total, Total::Estimate(_)));
                    }
                });
            });
        });
        let text = |label: &str| {
            out.shapes
                .iter()
                .rev()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        let r = Rect::from_min_size(t.pos, t.galley.size());
                        Some(r)
                    }
                    _ => None,
                })
                .ok_or_else(|| format!("missing {label} at {scale}x"))
        };
        if step == 1 {
            pos = text("9")?.center();
        }
        if step == 19 {
            let field = text("13")?;
            let suffix = text(&total.label(8)[2..])?;
            assert!(
                (field.center().y - suffix.center().y).abs() <= 1.5 / scale,
                "{field:?} {suffix:?} {scale}"
            );
            assert!(field.right() < suffix.left() && suffix.right() < ctx.content_rect().right());
            assert!(!egui::Popup::is_any_open(ctx));
        }
        capture(&out, step == 19)?;
    }
    Ok(())
}

#[test]
fn jump_rows_align_at_display_scale() -> Check {
    for lang in Language::ALL.into_iter().skip(1) {
        lang.activate();
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let ctx = super::super::ops_lab::scene();
            exercise(&ctx, Total::Estimate(300), scale, |_, _| Ok(()))?;
        }
    }
    Language::System.activate();
    Ok(())
}

#[test]
#[ignore = "GPU inline pager captures, FDSHELL_SQL_UI_DIR"]
fn inline_pager_capture() -> Check {
    let folder = std::path::PathBuf::from(std::env::var("FDSHELL_SQL_UI_DIR")?);
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    for (name, total, scheme, scale, glass, lang) in [
        (
            "exact",
            Total::known(30),
            egui::Theme::Light,
            1.,
            false,
            Language::Simplified,
        ),
        (
            "estimate",
            Total::Estimate(300),
            egui::Theme::Light,
            1.25,
            true,
            Language::Simplified,
        ),
        (
            "cached",
            Total::AtLeast(17),
            egui::Theme::Dark,
            1.5,
            true,
            Language::Simplified,
        ),
        (
            "english",
            Total::Estimate(300),
            egui::Theme::Dark,
            2.,
            false,
            Language::English,
        ),
    ] {
        lang.activate();
        let ctx = super::super::ops_lab::scene();
        ctx.set_theme(scheme);
        theme::glass::set_enabled(&ctx, glass);
        let mut cap = super::super::test_frame::Capture::new(&rt, &ctx)?;
        let path = folder.join(format!("{name}.png"));
        exercise(&ctx, total, scale, |output, last| {
            cap.push(&ctx, output, last.then_some(path.as_path()))?;
            Ok(())
        })?;
    }
    Language::System.activate();
    Ok(())
}

#[test]
fn long_paste_never_seeks_to_prefix_and_count_is_independent() -> Check {
    use super::super::ops_lab::{click, frame, scene};
    let ctx = scene();
    let mut count = false;
    let mut draw = |ui: &mut Ui| {
        let result = jump(ui, 0, Total::Estimate(200), true);
        assert_eq!(result.page, None);
        count |= result.count;
    };
    click(&ctx, "1", &mut draw)?;
    frame(&ctx, vec![], &mut draw);
    frame(
        &ctx,
        vec![egui::Event::Paste("12345678901".into())],
        &mut draw,
    );
    frame(&ctx, vec![press(egui::Key::Enter)], &mut draw);
    click(&ctx, "/ ≈200", &mut draw)?;
    assert!(count);
    Ok(())
}

pub(super) fn press(key: egui::Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }
}
