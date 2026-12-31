use super::*;
use crate::{
    catalog::{Browser, List},
    ui::{
        Profile,
        ops_lab::{TestResult, scene},
        test_frame::Capture,
    },
};
use egui::{Event, Key, Modifiers, PointerButton, Theme};
use std::path::PathBuf;

#[test]
fn selected_sql_null_is_blank_but_literal_and_empty_strings_are_data() -> TestResult {
    let root = std::env::var_os("FDSHELL_GRID_PATH").map(PathBuf::from);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut p = Profile::new("postgres");
    p.protect = false;
    for (scheme, width, scale, glass, writable) in [
        (Theme::Light, 840., 1., true, true),
        (Theme::Dark, 380., 1.25, false, true),
        (Theme::Dark, 640., 1.5, true, true),
        (Theme::Dark, 840., 1.75, true, false),
        (Theme::Light, 380., 2., false, false),
    ] {
        let ctx = scene();
        ctx.set_theme(scheme);
        theme::glass::set_enabled(&ctx, glass);
        theme::reduce_motion(&ctx, true);
        let mut cap = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
        let mut b = Browser::from_page(
            List {
                tables: vec![],
                stats: vec![],
                index: 0,
                more: false,
            },
            None,
            &p,
            0,
        );
        let mut v = Preview::fixture();
        v.columns[0].0 = "id".into();
        v.columns[1] = ("station_name".into(), "varchar".into());
        v.rows[0][1] = "阜阳测试线路18".into();
        v.rows[3][1] = "阜阳测试线路05 / Central station south entrance".into();
        v.rows[1][1] = "NULL".into();
        v.nulls[1][1] = true;
        v.rows[2][1] = "NULL".into();
        b.preview = Some(v);
        let mut pos = egui::Pos2::ZERO;
        for step in 0..=16 {
            let modifiers = if (5..=6).contains(&step) {
                Modifiers::CTRL
            } else {
                Modifiers::NONE
            };
            let events = match step {
                2 | 3 | 5 | 6 => vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        pressed: step == 2 || step == 5,
                        button: PointerButton::Primary,
                        modifiers,
                    },
                ],
                8 => {
                    b.actions.select(1, Modifiers::NONE);
                    b.edit_cell(&p, 1, 1)?;
                    vec![]
                }
                10 => vec![Event::Text("NULL".into())],
                12 => (0..4)
                    .map(|_| Event::Key {
                        key: Key::Backspace,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    })
                    .collect(),
                14 => vec![
                    Event::Ime(egui::ImeEvent::Enabled),
                    Event::Ime(egui::ImeEvent::Preedit("ce".into())),
                ],
                15 => vec![Event::Ime(egui::ImeEvent::Commit("测试".into()))],
                _ => vec![],
            };
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 206.))),
                events,
                modifiers,
                ..Default::default()
            };
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(scale);
            let preview = b.preview.as_ref().ok_or("preview")?;
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut grid = Grid {
                        writable,
                        actions: writable.then_some(&mut b.actions),
                        editor: b.editor.as_mut(),
                        ..Default::default()
                    };
                    draw(
                        ui,
                        egui::ScrollArea::both().auto_shrink([false, false]),
                        preview,
                        &[0, 1, 2, 3],
                        0,
                        &mut grid,
                    );
                });
            });
            if let (Some(root), Some(cap)) = (&root, &mut cap) {
                let path = root.join(format!("grid-{scheme:?}-{width}-{step}.png"));
                cap.push(
                    &ctx,
                    &out,
                    matches!(step, 4 | 9 | 11 | 16).then_some(path.as_path()),
                )?;
            }
            let nulls: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t)
                        if t.galley.text() == "NULL" && s.clip_rect.contains(t.pos) =>
                    {
                        Some(t.pos + t.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .collect();
            match step {
                1 => {
                    assert_eq!(nulls.len(), 2);
                    pos = nulls[0];
                }
                4 | 9 => {
                    assert_eq!(nulls.len(), 1);
                    assert!(nulls[0].y > pos.y);
                    // The cell must remain distinct from the row, before and after editing.
                    assert!(out.shapes.iter().any(|shape| matches!(&shape.shape,
                        egui::Shape::Rect(r) if r.rect.contains(pos)
                            && r.rect.height() <= ROW && r.rect.width() > 100.
                            && r.stroke.width >= 1. && r.fill.b() > r.fill.r()
                    )));
                    assert!(!b.dirty());
                    if !writable {
                        break;
                    }
                }
                7 => {
                    assert_eq!(nulls.len(), 2);
                    assert!(b.actions.rows.is_empty());
                }
                11 | 13 | 16 => {
                    let e = b.editor.as_ref().ok_or("editor")?;
                    let expected = match step {
                        11 => "NULL",
                        13 => "",
                        _ => "测试",
                    };
                    assert_eq!(e.pending_cell(1, 1), Some(Some(expected)));
                    assert!(e.dirty());
                }
                _ => {}
            }
        }
    }
    Ok(())
}

#[test]
fn find_stays_at_the_top_and_reveals_first_and_later_rows() -> TestResult {
    let root = std::env::var_os("FDSHELL_GRID_PATH").map(PathBuf::from);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    for (width, scheme) in [(380., Theme::Dark), (790., Theme::Light)] {
        let ctx = scene();
        ctx.set_theme(scheme);
        theme::reduce_motion(&ctx, true);
        let mut cap = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
        let mut v = Preview::fixture();
        v.columns[3] = ("station_name".into(), "varchar".into());
        v.rows[0][3] = "first-match".into();
        v.rows[60][3] = "last-match".into();
        let rows: Vec<_> = (0..v.rows.len()).collect();
        let id = egui::Id::new("find-dock");
        let (mut term, mut field, mut cache) = (String::new(), None, Default::default());
        let mut position = None;
        for frame in 0..=13 {
            let events = match frame {
                1 | 7 | 10 => vec![Event::Key {
                    key: if frame == 1 { Key::F } else { Key::F3 },
                    modifiers: if frame == 1 {
                        Modifiers::COMMAND
                    } else {
                        Modifiers::NONE
                    },
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                }],
                4 => vec![Event::Text("match".into())],
                _ => vec![],
            };
            let mut panel = None;
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 255.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut grid = find(ui, id, &v, &mut term, &mut field, &mut cache);
                        panel = grid.overlay;
                        let scroll = egui::ScrollArea::both().auto_shrink([false, false]);
                        draw(ui, scroll, &v, &rows, 0, &mut grid);
                    });
                },
            );
            if let (Some(root), Some(cap)) = (&root, &mut cap) {
                let path = root.join(format!("find-{width}-{frame}.png"));
                cap.push(
                    &ctx,
                    &out,
                    matches!(frame, 3 | 6 | 9 | 13).then_some(path.as_path()),
                )?;
            }
            if frame >= 3 {
                let panel = panel.ok_or("search")?;
                assert_eq!(*position.get_or_insert(panel.min), panel.min);
                if matches!(frame, 6 | 9 | 13) {
                    let label = if frame == 9 {
                        "last-match"
                    } else {
                        "first-match"
                    };
                    let hit = out
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t)
                                if t.galley.text() == label && s.clip_rect.contains(t.pos) =>
                            {
                                Some(Rect::from_min_size(t.pos, t.galley.size()))
                            }
                            _ => None,
                        })
                        .ok_or(label)?;
                    assert!(!hit.intersects(panel), "{width} {label} {panel:?} {hit:?}");
                }
            }
        }
    }
    Ok(())
}
