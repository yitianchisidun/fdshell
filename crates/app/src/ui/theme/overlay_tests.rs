use super::*;
use crate::ui::{ops_lab, test_frame::Capture};
use egui::{pos2, vec2};

// Two otherwise identical scenes. The lower picker and checkmark must
// not change a single pixel of the settled open menu above them.
#[test]
fn covered_glyph_frames() -> Result<(), Box<dyn std::error::Error>> {
    let Some(dir) = std::env::var_os("FDSHELL_PICKER_PREVIEW") else {
        return Ok(());
    };
    let root = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&root)?;
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = ops_lab::scene();
        ctx.set_theme(scheme);
        reduce_motion(&ctx, true);
        let mut cap = Capture::new(&rt, &ctx)?;
        let mut first = 0;
        let mut second = 0;
        let mut target = egui::Pos2::ZERO;
        let mut open = false;
        for i in 0..22 {
            let glass_on = i < 14;
            glass::set_enabled(&ctx, glass_on);
            let under = !(10..14).contains(&i) && i < 18;
            let events = if i == 2 || i == 3 {
                vec![
                    egui::Event::PointerMoved(target),
                    egui::Event::PointerButton {
                        pos: target,
                        button: egui::PointerButton::Primary,
                        pressed: i == 2,
                        modifiers: Default::default(),
                    },
                ]
            } else {
                vec![]
            };
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(352., 218.))),
                    events,
                    time: Some(i as f64 / 30.),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.add_space(8.);
                        let hit = combo("font")
                            .width(154.)
                            .show_index(ui, &mut first, 3, |n| {
                                ["Hack", "Consolas", "Courier New"][n]
                            });
                        target = hit.rect.center();
                        open = egui::Popup::is_id_open(ctx, hit.id.with("popup"));
                        ui.add_space(7.);
                        if under {
                            combo("timeout")
                                .width(154.)
                                .show_index(ui, &mut second, 2, |n| ["60 min", "120 min"][n]);
                            ui.horizontal(|ui| {
                                ui.add_space(112.);
                                checkbox(ui, &mut true, "");
                            });
                        }
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(Rect::from_min_size(pos2(194., 16.), vec2(148., 185.))),
                            |ui| {
                                checkbox(ui, &mut true, "trace-id");
                                checkbox(ui, &mut false, "content-type");
                                ui.add_enabled_ui(false, |ui| {
                                    checkbox(ui, &mut true, "partition");
                                });
                            },
                        );
                    });
                },
            );
            let path = root.join(format!("covered-{mode}-{i}.png"));
            cap.push(
                &ctx,
                &out,
                ([9, 13, 17, 21].contains(&i)).then_some(path.as_path()),
            )?;
            if i >= 9 {
                assert!(open);
            }
        }
        for i in [9, 17] {
            let read = |n| {
                image::open(root.join(format!("covered-{mode}-{n}.png"))).map(|im| im.to_rgba8())
            };
            let a = read(i)?;
            let b = read(i + 4)?;
            let delta = (54..132)
                .flat_map(|y| (106..155).map(move |x| (x, y)))
                .filter(|&(x, y)| a.get_pixel(x, y) != b.get_pixel(x, y))
                .count();
            eprintln!("{mode} frame {i}: {delta} changed pixels");
            assert_eq!(delta, 0);
        }
    }
    Ok(())
}

#[test]
fn checkboxes_change_once_by_label_or_space_and_ignore_disabled_clicks()
-> crate::ui::ops_lab::TestResult {
    let ctx = ops_lab::scene();
    for active in [false, true] {
        glass::set_enabled(&ctx, active);
        let mut selected = false;
        let mut edits = 0;
        let mut draw = |ui: &mut Ui| {
            let hit = checkbox(ui, &mut selected, "Select this record");
            if hit.changed() {
                edits += 1;
            }
            hit.request_focus();
            ui.add_enabled_ui(false, |ui| {
                assert!(!checkbox(ui, &mut false, "Disabled").changed());
            });
        };
        ops_lab::click(&ctx, "Select this record", &mut draw)?;
        ops_lab::frame(
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
            &mut draw,
        );
        ops_lab::click(&ctx, "Disabled", &mut draw)?;
        assert_eq!(edits, 2);
        assert!(!selected);
    }
    Ok(())
}

#[test]
fn toolbar_control_alignment() {
    for factor in [1., 1.25, 1.5, 2.] {
        let ctx = ops_lab::scene();
        ctx.set_pixels_per_point(factor);
        for label in ["主题与正文", "Key", "Header name"] {
            let mut delta = 0.;
            for _ in 0..3 {
                ops_lab::frame(&ctx, vec![], |ui| {
                    ui.allocate_ui_with_layout(
                        vec2(580., CONTROL),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let a = combo("range")
                                .width(114.)
                                .truncate()
                                .selected_text(label)
                                .show_ui(ui, |_| {})
                                .response
                                .rect;
                            let b = ui
                                .add_sized(
                                    vec2(180., CONTROL),
                                    entry(line_edit(&mut "field".to_string())),
                                )
                                .rect;
                            delta = (a.center().y - b.center().y).abs();
                        },
                    );
                });
            }
            eprintln!("picker {factor} {label}, centers delta {delta}");
            assert!(delta <= 1.);
        }
    }
}
