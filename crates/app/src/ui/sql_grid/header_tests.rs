use super::*;
use crate::{
    catalog::ColumnInfo,
    locale::Language,
    ui::{
        ops_lab::{TestResult, scene},
        test_frame::Capture,
    },
};
use egui::{Event, PointerButton, Theme};
use std::path::PathBuf;

fn text_rect(output: &egui::FullOutput, label: &str) -> Option<Rect> {
    output.shapes.iter().rev().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == label && s.clip_rect.contains(t.pos) => {
            // Wrapped labels in a horizontal row use an indented galley.
            Some(
                t.galley
                    .rows
                    .first()?
                    .rect_without_leading_space()
                    .translate(t.pos.to_vec2()),
            )
        }
        _ => None,
    })
}

#[test]
fn header_popup_geometry() -> TestResult {
    let mut v = Preview::fixture();
    v.columns[0] = ("id".into(), "bigint".into());
    v.info.push(Some(ColumnInfo {
        declaration: "bigint".into(),
        time_precision: None,
        utc: false,
        key: Some(KeyKind::Primary),
        nullable: false,
        choices: Vec::new(),
        default: None,
        automatic: true,
        literal: false,
        comment: "主键ID".into(),
    }));
    let note = "A field with a long comment that should wrap inside the window and remain readable at the far right.";
    v.info.extend([
        None,
        Some(ColumnInfo {
            declaration: "int4".into(),
            time_precision: None,
            utc: false,
            key: None,
            nullable: true,
            choices: Vec::new(),
            default: Some("7".into()),
            automatic: false,
            literal: false,
            comment: note.into(),
        }),
    ]);
    v.order = Order::by(&v, 0, Some(false));
    let rows: Vec<_> = (0..v.rows.len()).collect();
    let root = std::env::var_os("FDSHELL_HEADER_PATH").map(PathBuf::from);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    for (scheme, width, glass, lang) in [
        (Theme::Light, 540., true, Language::Simplified),
        (Theme::Dark, 345., true, Language::Simplified),
        (Theme::Dark, 710., false, Language::English),
        (Theme::Light, 314., false, Language::Japanese),
    ] {
        lang.activate();
        let ctx = scene();
        ctx.set_theme(scheme);
        theme::glass::set_enabled(&ctx, glass);
        theme::reduce_motion(&ctx, true);
        let mut cap = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
        let mut time = 0.;
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let mut pos = egui::Pos2::ZERO;
            let mut sort = None;
            let last = if width >= 540. { 21 } else { 15 };
            for frame in 0..=last {
                time += 0.2;
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 355.))),
                    time: Some(time),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                if matches!(frame, 2 | 12 | 16) {
                    input.events.push(Event::PointerMoved(pos));
                }
                if matches!(frame, 8 | 9 | 13 | 14) {
                    input.events.push(Event::PointerButton {
                        pos,
                        button: if frame < 10 {
                            PointerButton::Secondary
                        } else {
                            PointerButton::Primary
                        },
                        pressed: matches!(frame, 8 | 13),
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let output = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut grid = Grid::default();
                        draw(
                            ui,
                            egui::ScrollArea::both().auto_shrink([false, false]),
                            &v,
                            &rows,
                            0,
                            &mut grid,
                        );
                        if grid.sort.is_some() {
                            sort = grid.sort;
                        }
                    });
                });
                if let (Some(root), Some(cap)) = (&root, &mut cap) {
                    let path = root.join(format!("header-{width}-{scale}-{frame}.png"));
                    cap.push(
                        &ctx,
                        &output,
                        matches!(frame, 7 | 13 | 21).then_some(path.as_path()),
                    )?;
                }
                if frame == 15 && last == 21 {
                    pos = text_rect(&output, "field_2")
                        .ok_or("right column")?
                        .center();
                }
                if frame == 21 {
                    let tip = output
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text() == note => {
                                Some(t.visual_bounding_rect())
                            }
                            _ => None,
                        })
                        .ok_or("missing right tip")?;
                    assert!(
                        tip.left() >= 4.
                            && tip.right() <= width - 4.
                            && tip.width() > 160.
                            && tip.bottom() < 350.,
                        "tip {width} {scale} {tip:?}"
                    );
                }
                if frame == 1 {
                    pos = text_rect(&output, "id").ok_or("missing column")?.center();
                }
                if frame == 7 {
                    let mut line = None::<Rect>;
                    for label in ["bigint", l("主键"), "NOT NULL", l("自动生成")] {
                        let next = text_rect(&output, label).ok_or(label)?;
                        assert!(next.right() + 5. <= width, "tip {width} {scale} {label}");
                        if let Some(previous) = line {
                            assert!(
                                previous.right() + 4. <= next.left()
                                    || previous.bottom() <= next.top() + 1.,
                                "tip overlaps {width} {scale} {label} {previous:?} {next:?}"
                            );
                        }
                        line = Some(next);
                    }
                    let comment = text_rect(&output, "主键ID").ok_or("comment")?;
                    assert!(comment.top() > line.ok_or("metadata")?.bottom() + 5.);
                }
                if frame == 11 {
                    let labels = [
                        "复制字段名",
                        "复制全部列名 · SQL",
                        "复制全部列名 · JSON",
                        "固定到此列",
                        "升序",
                        "降序",
                        "恢复默认排序",
                    ];
                    let order = text_rect(&output, l("升序")).ok_or("order")?;
                    assert!(
                        output.shapes.iter().any(|s| {
                            let egui::Shape::Path(mark) = &s.shape else {
                                return false;
                            };
                            let [a, b, c] = mark.points.as_slice() else {
                                return false;
                            };
                            (a.y - order.center().y).abs() < 1.
                                && a.y < b.y
                                && c.y < a.y
                                && c.x + 8. < order.left()
                                && a.x > order.left() - 26.
                        }),
                        "missing or overlapping check at {width} {scale}"
                    );
                    let mut previous = None::<Rect>;
                    for label in labels {
                        let rect = text_rect(&output, l(label)).ok_or(label)?;
                        assert!(rect.right() < width, "{width} {scale} {label}");
                        if let Some(prior) = previous {
                            assert!(
                                (rect.left() - prior.left()).abs() < 1.,
                                "{label} {rect:?} {prior:?}"
                            );
                            assert!(rect.center().y - prior.center().y >= theme::CONTROL - 1.);
                        }
                        previous = Some(rect);
                        assert!(!output.shapes.iter().any(|s| {
                            matches!(&s.shape, egui::Shape::Text(t) if t.galley.text()==l(label) && t.galley.elided)
                        }), "{label} elided");
                    }
                    pos = text_rect(&output, l("降序"))
                        .ok_or("missing sort")?
                        .center();
                }
            }
            assert_eq!(sort, Some((0, Some(true))));
        }
    }
    Language::System.activate();
    Ok(())
}

#[test]
fn fractional_scroll_and_find_keep_headers_and_layout_fixed() -> TestResult {
    for scale in [1., 1.25, 1.5, 2.] {
        let ctx = scene();
        ctx.set_pixels_per_point(scale);
        let v = Preview::fixture();
        let id = egui::Id::new("scroll-find");
        let inner = id.with(&v.columns);
        ctx.data_mut(|d| d.insert_temp(inner.with("freeze"), 1usize));
        let rows: Vec<_> = (0..v.rows.len()).collect();
        let (mut term, mut field, mut cache) = (String::new(), None, Default::default());
        let mut anchor = None;
        for frame in 0..12 {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(780., 430.))),
                ..Default::default()
            };
            if frame == 4 {
                input.events.push(Event::Key {
                    key: egui::Key::F,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                });
            }
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let before = ui.available_rect_before_wrap();
                    let mut grid = find(ui, id, &v, &mut term, &mut field, &mut cache);
                    assert_eq!(ui.available_rect_before_wrap(), before);
                    let delta = frame as f32 * 0.17;
                    let scroll =
                        egui::ScrollArea::both().scroll_offset(vec2(170. + delta, 60. + delta));
                    draw(ui, scroll, &v, &rows, 0, &mut grid);
                });
            });
            let fixed = text_rect(&out, "field_0").ok_or("pinned header")?;
            if frame > 0 {
                assert_eq!(*anchor.get_or_insert(fixed), fixed);
            }
        }
    }
    Ok(())
}

#[test]
fn double_click_cell_opens_editor_or_readonly_details() -> TestResult {
    for (writable, pk, edit) in [
        (true, true, true),
        (true, false, false),
        (false, true, false),
    ] {
        let ctx = scene();
        let mut v = Preview::fixture();
        if !pk {
            v.pk.clear();
        }
        v.rows[0][1] = "abc0123".into();
        let rows: Vec<_> = (0..v.rows.len()).collect();
        let mut pos = egui::Pos2::ZERO;
        let mut activated = false;
        for frame in 0..8 {
            let mut input = egui::RawInput {
                time: Some(frame as f64 * 0.05),
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(770., 432.))),
                ..Default::default()
            };
            if frame == 2 {
                input.events.push(Event::PointerMoved(pos));
            } else if (3..=6).contains(&frame) {
                input.events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: frame % 2 == 1,
                    modifiers: Default::default(),
                });
            }
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut grid = Grid {
                        id: Some(ui.id()),
                        writable,
                        ..Default::default()
                    };
                    draw(ui, egui::ScrollArea::both(), &v, &rows, 0, &mut grid);
                    if grid.edit.is_some() || grid.detail.is_some() {
                        assert_eq!(grid.edit, edit.then_some((0, 1)));
                        assert_eq!(grid.detail, (!edit).then_some((0, 1)));
                        activated = true;
                    }
                });
            });
            if frame == 1 {
                pos = text_rect(&output, "abc0123")
                    .ok_or("missing first row")?
                    .center();
            }
        }
        assert!(activated, "writable={writable} pk={pk}");
    }
    Ok(())
}
