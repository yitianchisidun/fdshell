use super::*;
use crate::ui::{ops_lab::scene, test_frame::Capture};
use std::path::PathBuf;

#[test]
fn copy_identifier_from_empty_message_never_uses_the_composite_caption()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::ops_lab::frame;
    use egui::{Event, OutputCommand, PointerButton};
    let long = "长".repeat(300);
    for (driver, key, body, label, expected) in [
        ("mqtt", "ignored", None, "复制主题", "sensors/a"),
        ("kafka", long.as_str(), None, "复制 Key", long.as_str()),
        ("kafka", "a\0b", Some(""), "复制 Key 为 Base64", "YQBi"),
        ("rocketmq", "red blue", None, "复制 Key", "red blue"),
        ("rabbitmq", "jobs.*", None, "复制路由键", "jobs.*"),
    ] {
        let ctx = scene();
        let mut w = Workspace::default();
        w.request.op = driver.into();
        if driver == "mqtt" {
            w.history.push(
                Message {
                    topic: "sensors/a".into(),
                    content_type: "fdshell/queue".into(),
                    properties: vec![("Key".into(), "untrusted".into())],
                    ..Default::default()
                },
                false,
            );
        } else {
            w.append(
                Item {
                    name: "orders".into(),
                    key: key.into(),
                    body: body.map(str::to_owned),
                    kafka: (driver == "kafka").then(|| queue::KafkaFields {
                        key: Some(STANDARD.encode(key)),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                false,
            );
        }
        let mut draw = |events| {
            frame(&ctx, events, |ui| {
                w.history.list(ui, 260., driver);
            })
        };
        let text = |out: &egui::FullOutput, label: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
        };
        let empty = if driver == "kafka" && body.is_none() {
            "Value · NULL"
        } else {
            l("空载荷")
        };
        let pos = text(&draw(vec![]), empty).ok_or("empty message display")?;
        let mut click = |pos, button| {
            draw(vec![Event::PointerMoved(pos)]);
            let press = |pressed| {
                vec![Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Default::default(),
                }]
            };
            draw(press(true));
            draw(press(false));
            draw(vec![])
        };
        let menu = click(pos, PointerButton::Secondary);
        super::super::tests::check_message_menu(&menu, l(label), false);
        let pos = text(&menu, l(label)).ok_or("missing copy action")?;
        draw(vec![Event::PointerMoved(pos)]);
        let press = |pressed| {
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            }]
        };
        draw(press(true));
        let output = draw(press(false));
        assert!(
            output
                .platform_output
                .commands
                .iter()
                .any(|c| { matches!(c, OutputCommand::CopyText(text) if text == expected) })
        );
        assert!(w.history.selected.is_none() && w.pending.is_none());
    }
    Ok(())
}

#[test]
fn return_to_tab_dismisses_transient_panels_without_losing_drafts()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::ops_lab::frame;
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let ctx = scene();
    let mut p = Profile::new("mqtt");
    p.protect = false;
    let mut m = super::super::Workspace {
        options_open: true,
        options_tab: 1,
        ..Default::default()
    };
    m.draft.content_type = "application/custom".into();
    let mut q = Workspace {
        started: true,
        ..Default::default()
    };
    let kafka = Profile::new("kafka");
    q.request.op = kafka.driver.clone();
    q.request.payload = "draft".into();
    q.history.push(
        Message {
            topic: "example".into(),
            body: b"selected".to_vec(),
            ..Default::default()
        },
        false,
    );
    q.history.select(1, 1);
    for _ in 0..2 {
        frame(&ctx, vec![], |ui| m.show(ui, &p, &rt));
        assert!(m.options_open);
    }
    frame(&ctx, vec![], |ui| q.show(ui, &kafka, &rt));
    q.inspect_next = Some(1);
    frame(&ctx, vec![], |ui| m.show(ui, &p, &rt));
    assert!(!m.options_open);
    assert_eq!(m.draft.content_type, "application/custom");
    frame(&ctx, vec![], |ui| q.show(ui, &kafka, &rt));
    assert!(q.inspect_next.is_none() && !egui::Popup::is_any_open(&ctx));
    assert_eq!(q.history.selected, Some(1));
    assert_eq!(q.request.payload, "draft");
    assert!(m.pending.is_none() && q.pending.is_none());
    Ok(())
}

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
