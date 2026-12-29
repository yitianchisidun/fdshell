use super::*;
use crate::ui::{ops_lab::scene, test_frame::Capture};
use std::path::PathBuf;

#[test]
fn rail_thumb_does_not_drag_the_splitter() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = scene();
    theme::reduce_motion(&ctx, true);
    let root = std::env::var_os("FDSHELL_EDGE_PATH").map(PathBuf::from);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut capture = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
    let mut time = 0.;
    for driver in ["mqtt", "kafka", "rabbitmq", "rocketmq"] {
        let mut p = Profile::new(driver);
        p.protect = false;
        let mqtt = driver == "mqtt";
        let mut w = Workspace {
            started: true,
            ..Default::default()
        };
        let mut m = super::super::Workspace::sample_feed(6);
        for n in 0..72 {
            w.resources.push(Item {
                name: format!("service-{n:02}"),
                info: format!("partition {n}"),
                ..Default::default()
            });
            m.subs.insert(format!("sensor/{n:02}/temperature"), 1);
            let feed = if mqtt { &mut m.history } else { &mut w.history };
            feed.push(
                Message {
                    topic: format!("demo-{n:02}"),
                    body: b"123".to_vec(),
                    ..Default::default()
                },
                false,
            );
        }
        ctx.set_theme(if matches!(driver, "mqtt" | "rabbitmq") {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        });
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1140., 648.));
        let mut bars: Vec<egui::Rect> = vec![];
        let mut events = Vec::new();
        for frame in 0..10 {
            time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events: std::mem::take(&mut events),
                time: Some(time),
                ..Default::default()
            };
            let mut right = 0.;
            let mut edge = 0.;
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    edge = ui.max_rect().right();
                    right = ui.max_rect().left()
                        + ui.available_width() * if mqtt { 0.25 } else { 0.26 };
                    ui.push_id(driver, |ui| {
                        if mqtt {
                            m.show(ui, &p, &rt);
                        } else {
                            w.show(ui, &p, &rt);
                        }
                    });
                });
            });
            if let (Some(cap), Some(root)) = (&mut capture, &root) {
                let file = root.join(format!("{driver}-{frame}.png"));
                cap.push(&ctx, &out, matches!(frame, 3 | 9).then_some(file.as_path()))?;
            }
            if frame == 3 || frame == 9 {
                assert!(
                    out.shapes.iter().any(|shape| {
                        matches!(&shape.shape, egui::Shape::Rect(r) if
                        (r.rect.right() - edge + 1.).abs() < 0.8 &&
                        r.rect.width() <= theme::SCROLLBAR + 0.5 &&
                        r.rect.height() >= 20.)
                    }),
                    "{driver}: feed bar missing at {edge}"
                );
                let mut thumbs = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Rect(r)
                            if (r.rect.right() - right + 1.).abs() < 0.8
                                && r.rect.width() <= theme::SCROLLBAR + 0.5
                                && r.rect.height() >= 20. =>
                        {
                            Some(r.rect)
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                thumbs.sort_by(|a, b| {
                    a.top()
                        .total_cmp(&b.top())
                        .then_with(|| a.height().total_cmp(&b.height()))
                });
                if frame == 9 {
                    assert!(
                        thumbs.iter().any(|r| r.top() > bars[0].top() + 12.
                            && (r.height() - bars[0].height()).abs() < 1.),
                        "{driver}: {thumbs:?}"
                    );
                    assert!(m.panes.sidebar.is_none() && w.panes.sidebar.is_none());
                } else {
                    assert_eq!(
                        thumbs.len(),
                        if mqtt { 4 } else { 2 },
                        "{driver} {right}: {thumbs:?}"
                    );
                    bars = thumbs;
                }
            }
            if (3..=6).contains(&frame) {
                let pos = bars[0].center() + vec2(0., if frame < 5 { 0. } else { 60. });
                events.push(egui::Event::PointerMoved(pos));
                if frame == 4 || frame == 6 {
                    events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: frame == 4,
                        modifiers: Default::default(),
                    });
                }
            }
        }
    }
    Ok(())
}
