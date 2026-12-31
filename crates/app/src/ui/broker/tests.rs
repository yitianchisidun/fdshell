use super::*;
#[test]
fn queue_inputs_are_centered_across_drivers() -> Result<(), Box<dyn std::error::Error>> {
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(780., 720.),
            )),
            ..Default::default()
        };
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(scale);
        for driver in ["kafka", "rocketmq", "rabbitmq"] {
            let mut p = Profile::new(driver);
            p.host = "host.example.com".into();
            p.user = "sample-user".into();
            let mut desktop = Desktop::from_book(
                tokio::runtime::Builder::new_current_thread().build()?,
                &ctx,
                None,
                Default::default(),
                String::new(),
            );
            let port = p.port.to_string();
            desktop.draft = Some(p);
            desktop.draft_secret = Zeroizing::new("sample".to_owned());
            let draw = |ctx: &egui::Context, desktop: &mut Desktop| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(504.);
                    desktop.form(ui);
                });
            };
            let _ = ctx.run(input.clone(), |ctx| draw(ctx, &mut desktop));
            let out = ctx.run(input.clone(), |ctx| draw(ctx, &mut desktop));
            let find = |s: &str| {
                out.shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) if t.galley.text() == s => {
                            Some(t.pos.y + t.galley.size().y * 0.5)
                        }
                        _ => None,
                    })
                    .ok_or_else(|| format!("missing {driver} {s}"))
            };
            let y = find("host.example.com")?;
            assert!(
                (y - find(&port)?).abs() <= 1.,
                "{driver} host/port at {scale}"
            );
            let account = find("sample-user")?;
            assert!(
                (account - find("••••••")?).abs() <= 1.,
                "{driver} credentials at {scale}"
            );
        }
    }
    Ok(())
}

#[test]
fn matching_messages_keep_opposite_click_targets() {
    let ctx = egui::Context::default();
    crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
    theme::install(&ctx);
    for width in [320., 517., 1152.] {
        let mut h = History::default();
        for out in [false, true] {
            h.push(
                Message {
                    topic: "site/motor/state".into(),
                    body: "状态".repeat(250).into_bytes(),
                    retain: true,
                    ..Default::default()
                },
                out,
            );
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(width, 3600.),
            )),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let area = ui.available_rect_before_wrap();
                let metrics = feed::Metrics::new(ui);
                let (hit, received) = h.rows[0].row(ui, false, &metrics, None);
                assert_eq!(hit.rect, received);
                let (hit, sent) = h.rows[1].row(ui, true, &metrics, None);
                assert_eq!(hit.rect, sent);
                assert!(area.contains_rect(received) && area.contains_rect(sent));
                assert!(received.bottom() <= sent.top());
                assert!(received.left() + 20. < sent.left());
                assert!(received.right() + 20. < sent.right());
                assert!(received.left() >= area.left() + 36.);
                assert!(sent.right() <= area.right() - 36.);
            });
        });
        for shape in output.shapes {
            if let egui::Shape::Text(t) = shape.shape {
                assert!(!t.galley.text().starts_with(l("发送")));
                assert!(!t.galley.text().starts_with(l("接收")));
            }
        }
    }
}

#[test]
fn message_whitespace_never_opens_inspection_or_a_context_menu() {
    use crate::ui::ops_lab::{frame, scene};
    use egui::{Event, PointerButton, pos2};
    for driver in ["mqtt", "kafka", "rocketmq", "rabbitmq"] {
        for out in [false, true] {
            let ctx = scene();
            let mut h = History::default();
            h.push(
                Message {
                    topic: "demo".into(),
                    body: b"hello".to_vec(),
                    ..Default::default()
                },
                out,
            );
            h.rows[0].queue = driver != "mqtt";
            let draw = |h: &mut History, events| {
                frame(&ctx, events, |ui| {
                    h.message_list(ui, 300., driver, true);
                })
            };
            draw(&mut h, vec![]);
            for x in [
                640.,
                if out { 28. } else { 1250. },
                if out { 1250. } else { 28. },
            ] {
                let pos = pos2(x, 30.);
                draw(&mut h, vec![Event::PointerMoved(pos)]);
                for button in [PointerButton::Primary, PointerButton::Secondary] {
                    for pressed in [true, false] {
                        draw(
                            &mut h,
                            vec![Event::PointerButton {
                                pos,
                                button,
                                pressed,
                                modifiers: Default::default(),
                            }],
                        );
                    }
                    assert!(
                        h.selected.is_none() && h.menu_row.is_none(),
                        "{driver} {out} {button:?} {x}"
                    );
                }
            }
            let pos = pos2(if out { 1180. } else { 100. }, 30.);
            draw(&mut h, vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                draw(
                    &mut h,
                    vec![Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                );
            }
            assert_eq!(h.selected, Some(1), "{driver} {out}");
        }
    }
}

#[test]
fn subscription_and_publish_rows_share_centers() -> Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut p = Profile::new("mqtt");
    p.protect = false;
    let mqtt = p.mqtt.as_mut().ok_or("MQTT profile")?;
    mqtt.v5 = true;
    mqtt.presets = "lab/#".into();
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        let mut w = Workspace {
            ready: true,
            options_open: true,
            options_tab: 1,
            ..Default::default()
        };
        w.draft.content_type = "application/custom".into();
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1100., 740.),
            )),
            ..Default::default()
        };
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(scale);
        for frame in 0..4 {
            input.time = Some(frame as f64 * 0.1);
            let out = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| w.show(ui, &p, &rt));
            });
            if frame != 3 {
                continue;
            }
            let center = |label: &str| {
                out.shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            Some(t.pos.y + t.galley.size().y * 0.5)
                        }
                        _ => None,
                    })
                    .min_by(f32::total_cmp)
                    .ok_or_else(|| format!("missing {label}"))
            };
            for (a, b) in [
                (l("订阅"), l("订阅预设")),
                (l("订阅"), l("搜索消息")),
                (l("发布选项"), l("恢复默认")),
                (l("内容类型"), "JSON"),
                (l("内容类型"), l("文本")),
            ] {
                let (y, z) = (center(a)?, center(b)?);
                assert!((y - z).abs() <= 1., "{scale}x {a} {y} vs {b} {z}");
            }
            assert_eq!(w.draft.content_type, "application/custom");
        }
    }
    Ok(())
}

#[test]
fn publish_template_does_not_arm_an_empty_message() {
    let mut w = Workspace::with_publish_template();
    assert!(!w.live());
    assert_eq!(w.draft.body, r#"{"message":"hello"}"#);
    w.draft.topic = "demo/send".into();
    assert!(w.live());
    assert!(w.draft.message().is_some());
    w.draft.properties = vec![("tag".into(), "a=b".into()), Default::default()];
    assert_eq!(
        w.draft.message().map(|m| m.properties),
        Some(vec![("tag".into(), "a=b".into())])
    );
    w.draft.retain = true;
    for mode in 0..4 {
        w.draft.format = mode;
        for body in ["", "  ", "\n"] {
            w.draft.body = body.into();
            assert!(!w.draft.has_content() && w.draft.message().is_none());
        }
    }
    w.draft.topic = "lab/+/state".into();
    w.draft.body = "ff".into();
    assert!(w.draft.message().is_none());
}
#[test]
fn feed_preserves_payloads_and_distinguishes_binary_data() {
    let wire = br#"{"id":99999999999999999999,"id":2,"note":"a,b:c \"ok\"","x":[true,false,null]}"#;
    let mut h = History::default();
    for out in [false, true] {
        h.push(
            Message {
                body: wire.to_vec(),
                topic: "lab/state".into(),
                ..Default::default()
            },
            out,
        );
    }
    let row = &h.rows[0];
    assert!(row.preview.text.contains('\n'));
    assert_eq!(
        value_format::json(&row.preview.text, true)
            .as_deref()
            .map(str::as_bytes),
        Some(wire.as_slice())
    );
    assert_eq!(h.rows[1].preview.text, row.preview.text);
    assert_eq!(h.rows[1].msg.body, wire);
    h.search = "\"id\":2".into();
    assert_eq!(h.counts(), [1, 1]);
    h.search = "\"id\": 2".into();
    assert_eq!(h.counts(), [1, 1]);
    h.select(1, 0);
    assert_eq!(h.rendered.as_bytes(), wire);
    let p = feed::Preview::new(&[0, 15, 255]);
    assert!(p.binary);
    assert_eq!(p.text, "HEX 00 0F FF");
    let sample = format!("{}温度", "a".repeat(383));
    let p = feed::Preview::new(sample.as_bytes());
    assert!(!p.binary && p.text == sample);
    assert_eq!(feed::Preview::new(b"a\nb\tc").text, "a\nb    c");
    assert!(feed::Preview::new(&[]).text.is_empty());
}

#[test]
fn wire_formats_and_retention() {
    let mut d = Composer {
        topic: "lab/a".into(),
        body: "FF 00".into(),
        format: 3,
        ..Default::default()
    };
    assert_eq!(d.message().map(|m| m.body), Some(vec![255, 0]));
    d.body = "f".into();
    assert!(d.message().is_none());
    d.format = 2;
    d.body = "/wA=".into();
    assert_eq!(d.message().map(|m| m.body), Some(vec![255, 0]));
    d.format = 1;
    d.body = "{invalid".into();
    assert!(d.message().is_none());
    d.body = r#"{"id":998877665544332211,"q":false}"#.into();
    assert_eq!(
        d.message().map(|m| m.body),
        Some(d.body.as_bytes().to_vec())
    );
    let mut h = History::default();
    for i in 0..5001 {
        h.push(
            Message {
                body: i.to_string().into_bytes(),
                ..Default::default()
            },
            false,
        );
    }
    assert_eq!(h.rows.len(), 5000);
    h.select(2, 0);
    assert_eq!(h.rendered, "1");
    for _ in 0..18 {
        h.push(
            Message {
                body: vec![0; mqtt::MAX],
                ..Default::default()
            },
            false,
        );
    }
    assert!(h.size <= 16 * mqtt::MAX && h.selected.is_none());
}

#[test]
fn receipts_and_retry() {
    let mut w = Workspace::default();
    let request = Action::Subscribe("a/+".into(), 2);
    w.pending = Some(request.clone());
    w.complete(Err(mqtt::DENIED));
    assert!(w.subs.is_empty());
    w.pending = Some(request);
    w.complete(Ok(Receipt::Subscribed(1)));
    assert_eq!(w.subs.get("a/+"), Some(&1));
    w.timer = Some((Instant::now(), Message::default(), Duration::from_secs(1)));
    w.pending = Some(Action::Publish(Message::default()));
    w.stop();
    assert!(w.timer.is_none() && w.pending.is_none() && w.history.counts() == [0, 0]);
    assert_eq!(w.error, mqtt::PENDING);
}

#[test]
fn subscription_and_drafts_follow_explicit_selection() {
    let mut w = Workspace::with_publish_template();
    w.filter = "/test".into();
    w.pending = Some(Action::Subscribe(w.filter.clone(), 0));
    w.complete(Ok(Receipt::Subscribed(0)));
    assert_eq!(w.draft.topic, "/test");
    assert!(w.draft.blocked(true, false, false).is_none());
    assert!(!w.live());
    w.draft.topic = "cmd".into();
    w.draft.body = "42".into();
    w.draft.retain = true;
    w.interval = 3;
    w.focus_topic(Topic::subscription("motor"));
    assert_eq!(w.draft.topic, "motor");
    assert_eq!(w.draft.body, HELLO);
    assert!(!w.draft.retain && w.interval == 0 && w.timer.is_none());
    w.filter = "/test".into();
    w.restoring = true;
    w.pending = Some(Action::Subscribe("/test".into(), 0));
    w.complete(Ok(Receipt::Subscribed(0)));
    assert_eq!(w.draft.topic, "motor");
    w.focus_topic(Topic::subscription("/test"));
    assert_eq!(w.draft.topic, "cmd");
    assert_eq!(w.draft.body, "42");
    assert!(w.draft.retain && w.interval == 3 && w.timer.is_none());
}
#[test]
fn filtered_history_keeps_counts_details_and_publish_targets_in_sync() {
    let mut w = Workspace::with_publish_template();
    for (name, out) in [
        ("a/x", false),
        ("b", true),
        ("a/", true),
        ("$SYS/test", false),
        ("a", false),
    ] {
        w.history.push(
            Message {
                topic: name.into(),
                body: name.as_bytes().to_vec(),
                ..Default::default()
            },
            out,
        );
    }
    w.history.select(2, 0);
    w.focus_topic(Topic::subscription("$share/group/a/+"));
    assert_eq!(w.history.counts(), [1, 1]);
    assert_eq!(w.history.rendered, "a/");
    assert!(w.draft.topic.is_empty() && w.draft.blocked(true, false, false).is_some());
    w.follow_record();
    assert_eq!(w.draft.topic, "a/");
    w.draft.topic = "override".into();
    w.history.select(1, 0);
    w.follow_record();
    assert_eq!(w.draft.topic, "override");
    w.history.direction = Some(false);
    w.history.clear_visible();
    w.history.direction = None;
    assert_eq!(w.history.counts(), [0, 1]);
    w.focus_topic(Topic::subscription("a/#"));
    assert_eq!(w.history.counts(), [1, 1]);
    w.focus_topic(Topic::subscription("#"));
    assert_eq!(w.history.counts(), [1, 2]);
    w.history.select(2, 0);
    assert_eq!(w.history.rendered, "b");
    w.history.search = "b".into();
    assert_eq!(w.history.counts(), [0, 1]);
    w.history.paused = Some(2);
    w.history.search.clear();
    assert_eq!(w.history.counts(), [0, 1]);
    w.focus_topic(Topic::subscription("$SYS/#"));
    assert!(w.history.selected.is_none() && w.history.rendered.is_empty());
    w.history.paused = None;
    assert_eq!(w.history.counts(), [1, 0]);
}
#[test]
fn drag_splitters_on_both_axes() {
    use egui::{Event, Rect, pos2, vec2};
    for horizontal in [false, true] {
        let ctx = egui::Context::default();
        let mut ratio = None;
        let start = pos2(180., 180.);
        let end = pos2(248., 256.);
        let press = Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        };
        for events in [
            vec![],
            vec![Event::PointerMoved(start), press],
            vec![Event::PointerMoved(end)],
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(500., 500.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let size = if horizontal {
                            vec2(340., 10.)
                        } else {
                            vec2(10., 340.)
                        };
                        panes::divider(
                            ui,
                            "drag",
                            Rect::from_center_size(start, size),
                            horizontal,
                            &mut ratio,
                            500.,
                        );
                    });
                },
            );
        }
        assert!(ratio.is_some_and(|v| (0.44..0.51).contains(&v)));
    }
}

#[test]
fn frame_probe_mqtt() -> std::io::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let mut p = Profile::new("mqtt");
    p.name = "lab".into();
    p.host = "localhost".into();
    p.protect = false;
    let mut w = Workspace::default();
    w.subs.insert("lab/+/state".into(), 1);
    for n in 0..5000 {
        w.history.push(
            Message {
                topic: format!("lab/{}/state", n % 20),
                body: format!(r#"{{"rpm":{n}}}"#).into_bytes(),
                ..Default::default()
            },
            n % 2 == 1,
        );
    }
    super::super::frame_tests::measure("mqtt", |ui, i| {
        if i % 4 == 0 {
            w.history.select(4999, 1);
        }
        if i % 4 == 2 {
            w.history.selected = None;
        }
        w.sidebar = i % 4 == 3;
        w.show(ui, &p, &rt);
    });
    Ok(())
}

#[test]
#[ignore = "Off-screen GPU snapshot, requires FDSHELL_MQTT_PREVIEW output directory"]
fn preview_mqtt() -> std::result::Result<(), Box<dyn std::error::Error>> {
    use eframe::egui_wgpu::{Renderer, ScreenDescriptor};
    use wgpu::*;
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_MQTT_PREVIEW")?);
    let rt = tokio::runtime::Runtime::new()?;
    let setup = rt.block_on(crate::graphics::capture_device())?;
    let (adapter, device, queue) = (setup.adapter, setup.device, setup.queue);
    let bench = std::env::var_os("FDSHELL_GLASS_BENCH").is_some();
    if bench {
        println!("Adapter: {}", adapter.get_info().name);
    }
    for (width, height, dark) in [
        (888, 440, false),
        (420, 540, false),
        (422, 540, true),
        (1091, 750, false),
        (1093, 750, true),
        (1090, 750, false),
        (1092, 750, true),
        (1094, 750, false),
        (1096, 750, true),
        (1154, 760, false),
        (1156, 760, true),
        (637, 540, false),
        (550, 210, false),
        (552, 210, true),
        (688, 263, false),
        (825, 315, false),
        (963, 368, true),
        (1100, 420, false),
        (1088, 720, false),
        (1151, 720, true),
        (522, 680, false),
        (1064, 720, false),
        (1074, 720, false),
        (1076, 720, true),
        (680, 750, false),
        (681, 650, false),
        (682, 650, true),
        (683, 650, false),
        (684, 650, true),
        (1056, 720, true),
        (1152, 700, false),
        (1216, 787, false),
        (864, 819, true),
        (517, 720, false),
        (576, 510, true),
        (896, 640, false),
        (960, 640, true),
        (1000, 680, false),
        (640, 800, false),
        (704, 760, false),
        (832, 708, true),
        (768, 620, false),
        (1134, 740, false),
        (614, 720, true),
        (1133, 740, false),
        (613, 720, true),
        (1120, 740, false),
        (1222, 800, false),
        (1198, 740, true),
        (1122, 740, true),
        (726, 692, false),
        (723, 700, true),
        (1024, 740, false),
    ] {
        if bench && !matches!(width, 1074 | 1076 | 1088) {
            continue;
        }
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let mut p = Profile::new("mqtt");
        p.name = "lab".into();
        p.host = "localhost".into();
        p.protect = false;
        if let Some(s) = &mut p.mqtt {
            s.presets = "fdshell/demo/#".into();
        }
        let mut desktop = Desktop::from_book(
            tokio::runtime::Builder::new_current_thread().build()?,
            &ctx,
            None,
            Default::default(),
            String::new(),
        );
        if matches!(width, 1090..=1094 | 1096) {
            desktop.book.disable_glass = Some(matches!(width, 1091 | 1093));
            desktop.show_settings();
        }
        if width == 768 {
            p.id = 7;
            desktop.book.profiles.push(p.clone());
            *desktop.book.directories_mut(crate::ui::Category::All) =
                vec!["测试".into(), "测试/2".into(), "测试/2/3".into()];
            desktop.shell.organize.pick(7, p.category());
        } else {
            if matches!(width, 681..=684) {
                p = Profile::new(if width % 2 == 1 { "kafka" } else { "rabbitmq" });
                p.host = "127.0.0.1".into();
                p.user = "demo".into();
                if width >= 683 {
                    desktop.check.connection_page = 1;
                }
            }
            if width == 680 {
                p = Profile::new("rocketmq");
                p.host = "proxy.example.com".into();
                p.rocket_proxy = true;
                p.port = 8081;
                p.rocket_topic = "orders.events".into();
            }
            if width == 704 {
                desktop.check.connection_page = 1;
                if let Some(s) = &mut p.mqtt {
                    s.presets = "fdshell/demo/#\nfdshell/demo/+/state\nfdshell/demo/command".into();
                }
            }
            if width == 832 {
                desktop.check.connection_page = 2;
            }
            if width == 726 {
                p = Profile::new("docker");
                p.host = "127.0.0.1".into();
                p.port = 22376;
                p.name = "Docker 本机测试".into();
            }
            desktop.draft = Some(p.clone());
        }
        let mut w = Workspace {
            options_tab: usize::from(matches!(width, 960 | 1000)),
            ..Workspace::sample_feed(11)
        };
        if width == 1024 {
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("preview-details"), true));
        }
        if matches!(width, 1216 | 864 | 517) {
            w.history = History::default();
            for (i, out) in [false, true, false, false, true, false]
                .into_iter()
                .enumerate()
            {
                let n = [1, 2, 2, 3, 1, 1][i];
                w.history.push(Message {
                    topic: format!("fdshell/demo/sensor-{n}/state"),
                    body:format!(r#"{{"device":"sensor-{n}","temperature":{}.5,"humidity":{},"online":true}}"#,20+n,42+n).into_bytes(),
                    qos: u8::from(i!=0),
                    retain: i==0 || i==3,
                    ..Default::default()
                },out);
                if let Some(r) = w.history.rows.back_mut() {
                    r.time = 48_723_015 + [0, 185, 188, 204, 412, 423][i];
                }
            }
            if width == 517 {
                w.history = History::default();
                for (n, body) in [
                    vec![0, 255, 17, 15],
                    vec![],
                    br#"{"long":9223372036854775807,"n":1}"#.to_vec(),
                    "中文".repeat(40).into_bytes(),
                ]
                .into_iter()
                .enumerate()
                {
                    w.history.push(
                        Message {
                            topic: format!("fdshell/{}/state", "温度/".repeat(18)),
                            body,
                            retain: n == 1,
                            ..Default::default()
                        },
                        n % 2 == 1,
                    );
                }
            }
            w.subs.clear();
            w.subs.insert("fdshell/demo/#".into(), 1);
        } else {
            w.history.select(3, 1);
            w.focus_topic(Topic::Exact("lab/motor-2/state".into()));
            w.options_open = matches!(width, 896 | 960 | 1000);
            if width == 1000 {
                w.draft.content_type = "application/json".into();
            }
            if width != 1152 {
                w.draft.topic = "lab/motor-2/set".into();
            }
            w.draft.body = r#"{"rpm":1350}"#.into();
            w.draft.format = 1;
        }
        let format = TextureFormat::Rgba8Unorm;
        let shared = std::sync::Arc::new(egui::epaint::mutex::RwLock::new(Renderer::new(
            &device,
            format,
            Default::default(),
        )));
        theme::glass::install(&ctx, &device, &queue, format, &shared, false);
        let density = match width {
            688 => 1.25,
            825 => 1.5,
            963 => 1.75,
            1100 => 2.,
            _ => 1.,
        };
        let control = matches!(width, 550 | 552) || density > 1.;
        ctx.set_pixels_per_point(density);
        let flat = std::env::var("FDSHELL_GLASS_BENCH").is_ok_and(|v| v == "off");
        theme::glass::set_enabled(&ctx, !flat && !matches!(width, 1091 | 1093));
        let screen = ScreenDescriptor {
            size_in_pixels: [width, height],
            pixels_per_point: density,
        };
        let size = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&TextureDescriptor {
            label: None,
            size,
            format,
            dimension: TextureDimension::D2,
            mip_level_count: 1,
            sample_count: 1,
            usage: TextureUsages::COPY_SRC | TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let stride = (width * 4).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&BufferDescriptor {
            label: None,
            size: u64::from(stride * height),
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut reference = crate::reference::Library::default();
        reference.show("");
        let mut toggle = true;
        let mut samples = Vec::new();
        let mut layout = Vec::new();
        let mut submit = Vec::new();
        let mut wait = Vec::new();
        let swipe = matches!(width, 1091 | 1093);
        if swipe {
            theme::reduce_motion(&ctx, dark);
        }
        let frames = if bench {
            132
        } else if matches!(width, 1091 | 1093 | 1094 | 1096) {
            10
        } else {
            6
        };
        for frame in 0..frames {
            if width == 888 {
                theme::glass::set_enabled(&ctx, frame != 2 && frame != 3);
            }
            let start = std::time::Instant::now();
            let output = ctx.run(
                egui::RawInput {
                    events: if matches!(width, 420 | 422) && (1..=2).contains(&frame) {
                        let pos = egui::pos2(42., 23.);
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed: frame == 1,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ]
                    } else if matches!(width, 1094 | 1096) && (4..=5).contains(&frame) {
                        let pos = egui::pos2(920., 425.);
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed: frame == 4,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ]
                    } else if swipe && (4..=5).contains(&frame) {
                        let pos = egui::pos2(if frame == 4 { 924. } else { 988. }, 282.);
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed: frame == 4,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ]
                    } else if control && frame == 2 {
                        let pos = egui::pos2(406., 93.);
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed: true,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ]
                    } else {
                        Vec::new()
                    },
                    time: Some(f64::from(frame) * 0.1),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width as f32, height as f32) / density,
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if matches!(width, 1090..=1094 | 1096) {
                            if matches!(width, 1094 | 1096) {
                                // A square-cornered selection and zebra bands used
                                // to shine straight across the settings sheet.
                                for (y, h, tint) in [
                                    (191., 36., theme::colors(ui).picked),
                                    (263., 42., theme::colors(ui).side),
                                    (346., 32., theme::colors(ui).ink),
                                ] {
                                    ui.painter().rect_filled(
                                        egui::Rect::from_min_size(
                                            egui::pos2(0., y),
                                            vec2(width as f32, h),
                                        ),
                                        0.,
                                        tint,
                                    );
                                }
                            }
                            desktop.preferences(ctx);
                        } else if matches!(width, 420 | 422) {
                            // A scrolled connection list runs behind the popup on a
                            // maximized display. Exercise both orientations and widths.
                            for (x, y, w, h) in [(146., 120., 4., 360.), (82., 224., 194., 8.)] {
                                let rect = egui::Rect::from_min_size(egui::pos2(x, y), vec2(w, h));
                                ui.painter().rect_filled(
                                    rect,
                                    3.,
                                    theme::colors(ui).ink.gamma_multiply(0.4),
                                );
                            }
                            desktop.create_menu(ui, false);
                        } else if width == 888 {
                            // The red strip ends OUTSIDE the glass. A tint or
                            // blur alone must not pass this refraction check.
                            let painter = ui.painter();
                            let rect = |x, y, w, h| {
                                egui::Rect::from_min_size(egui::pos2(x, y), vec2(w, h))
                            };
                            painter.rect_filled(rect(0., 0., 888., 440.), 0., egui::Color32::WHITE);
                            painter.rect_filled(rect(154., 0., 14., 440.), 0., egui::Color32::RED);
                            painter.rect_filled(
                                rect(306., 0., 140., 440.),
                                0.,
                                theme::colors(ui).success,
                            );
                            painter.rect_filled(
                                rect(446., 0., 140., 440.),
                                0.,
                                theme::colors(ui).gold,
                            );
                            painter.rect_filled(
                                rect(174., 80., 540., 280.),
                                theme::MODAL_RADIUS,
                                theme::colors(ui).glass,
                            );
                        } else if matches!(width, 1154 | 1156 | 637) {
                            ui.painter().circle_filled(
                                egui::pos2(150., 526.),
                                118.,
                                theme::colors(ui).sky,
                            );
                            reference.draw(ctx, true, &[]);
                        } else if control {
                            let palette = theme::colors(ui);
                            for (i, color) in
                                [palette.sky, palette.success, palette.gold, palette.rose]
                                    .into_iter()
                                    .enumerate()
                            {
                                ui.painter().circle_filled(
                                    egui::pos2(96. + 120. * i as f32, 180.),
                                    57.,
                                    color,
                                );
                            }
                            let rect =
                                egui::Rect::from_min_size(egui::pos2(96., 26.), vec2(358., 158.));
                            ui.painter()
                                .rect_filled(rect, theme::MODAL_RADIUS, palette.glass);
                            ui.scope_builder(
                                egui::UiBuilder::new().max_rect(rect.shrink(20.)),
                                |ui| {
                                    ui.heading("外观");
                                    ui.add_space(10.);
                                    crate::ui::option(ui, "液态玻璃", &mut toggle);
                                    ui.separator();
                                    crate::ui::option(ui, "启用动画", &mut true);
                                },
                            );
                        } else if matches!(
                            width,
                            1134 | 614 | 1133 | 613 | 1120 | 723 | 1122 | 1222 | 1198
                        ) {
                            crate::ui::engine::preview(ui, &rt);
                        } else if width == 768 {
                            desktop.folder_dialog(ctx);
                        } else if matches!(width, 640 | 704 | 832 | 726 | 680..=684) {
                            modal(ctx, "profile").show(ctx, |ui| {
                                desktop.profile_body(ui, true);
                            });
                        } else {
                            if matches!(width, 1088 | 1151 | 522 | 1064 | 1056 | 1074 | 1076) {
                                if matches!(width, 1064 | 1056 | 1074 | 1076) {
                                    ctx.data_mut(|d| {
                                        d.insert_temp(
                                            egui::Id::new("queue-panel"),
                                            l(match width {
                                                1064 => "读取起点",
                                                1074 => "新建交换机",
                                                1076 => "消息详情",
                                                _ => "读取筛选",
                                            })
                                            .to_owned(),
                                        )
                                    });
                                }
                                queues::preview(
                                    ui,
                                    match width {
                                        1088 => "kafka",
                                        1151 | 1074 => "rabbitmq",
                                        _ => "rocketmq",
                                    },
                                    &rt,
                                );
                            } else {
                                w.show(ui, &p, &rt)
                            }
                        }
                    });
                },
            );
            if matches!(width, 420 | 422) && frame == frames - 1 {
                let jobs = ctx.tessellate(output.shapes.clone(), 1.);
                assert!(
                    jobs.iter()
                        .any(|job| matches!(job.primitive, egui::epaint::Primitive::Callback(_))),
                    "creation menu should open"
                );
            }
            if matches!(width, 1094 | 1096) && frame >= 3 {
                let jobs = ctx.tessellate(output.shapes.clone(), 1.);
                // Only one control lens is allocated. The search field yields it to
                // the pressed picker, and the open menu occludes both of them.
                let rects: Vec<_> = jobs
                    .iter()
                    .filter_map(|job| match &job.primitive {
                        egui::epaint::Primitive::Callback(c) => Some(c.rect),
                        _ => None,
                    })
                    .collect();
                assert_eq!(rects.len(), 2, "settings {width} frame {frame}: {rects:?}");
                let small = rects
                    .iter()
                    .min_by(|a, b| a.area().total_cmp(&b.area()))
                    .ok_or("no search surface")?;
                assert!(
                    if frame == 3 {
                        small.center().x < 400. && small.height() < 60.
                    } else if frame <= 5 {
                        small.contains(egui::pos2(920., 425.))
                    } else {
                        small.center().x > 700. && (frame < frames - 1 || small.height() > 60.)
                    },
                    "settings {width} frame {frame}: {rects:?}"
                );
            }
            if width == 888 {
                let active = output
                    .shapes
                    .iter()
                    .any(|s| matches!(s.shape, egui::Shape::Callback(_)));
                assert_eq!(active, frame != 2 && frame != 3);
            }
            let mut renderer = shared.write();
            for (id, delta) in &output.textures_delta.set {
                renderer.update_texture(&device, &queue, *id, delta);
            }
            let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
            let prepared = start.elapsed();
            if swipe && frame == frames - 1 {
                assert!(
                    theme::glass::enabled(&ctx),
                    "dragging inside the settings sheet must commit"
                );
            }
            if control && frame == frames - 1 {
                assert_eq!(output.pixels_per_point, density);
                // Nested control callbacks are flattened during tessellation.
                assert_eq!(
                    jobs.iter()
                        .filter(|job| matches!(job.primitive, egui::epaint::Primitive::Callback(_)))
                        .count(),
                    2,
                    "active switch and panel at {density}x"
                );
            }
            let mut encoder = device.create_command_encoder(&Default::default());
            let commands = renderer.update_buffers(&device, &queue, &mut encoder, &jobs, &screen);
            {
                let mut pass = encoder
                    .begin_render_pass(&RenderPassDescriptor {
                        color_attachments: &[Some(RenderPassColorAttachment {
                            view: &view,
                            resolve_target: None,
                            depth_slice: None,
                            ops: Operations {
                                load: LoadOp::Clear(Color::BLACK),
                                store: StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    })
                    .forget_lifetime();
                renderer.render(&mut pass, &jobs, &screen);
            }
            if frame == frames - 1 {
                encoder.copy_texture_to_buffer(
                    texture.as_image_copy(),
                    TexelCopyBufferInfo {
                        buffer: &buffer,
                        layout: TexelCopyBufferLayout {
                            bytes_per_row: Some(stride),
                            ..Default::default()
                        },
                    },
                    size,
                );
            }
            queue.submit(commands.into_iter().chain([encoder.finish()]));
            if bench {
                let queued = start.elapsed();
                device.poll(PollType::wait_indefinitely())?;
                let completed = start.elapsed();
                if frame >= 11 && frame < frames - 1 {
                    samples.push(completed.as_micros());
                    layout.push(prepared.as_micros());
                    submit.push((queued - prepared).as_micros());
                    wait.push((completed - queued).as_micros());
                }
            }
        }
        if bench {
            // Host timings only. Poll includes queueing and scheduler latency.
            for (name, mut times) in [("prepare", layout), ("encode", submit), ("wait", wait)] {
                assert_eq!(times.len(), 120);
                times.sort_unstable();
                println!(
                    "phase {width} {name} p50={} p95={} us",
                    times[59], times[113]
                );
            }
            samples.sort_unstable();
            println!("frame {width} p50={} p95={} us", samples[59], samples[113]);
        }
        buffer
            .slice(..)
            .map_async(MapMode::Read, |r| assert!(r.is_ok()));
        device.poll(PollType::wait_indefinitely())?;
        let data = buffer.slice(..).get_mapped_range();
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for row in data.chunks_exact(stride as usize) {
            pixels.extend_from_slice(&row[..(width * 4) as usize]);
        }
        image::save_buffer(
            root.join(format!("mqtt-{width}.png")),
            &pixels,
            width,
            height,
            image::ColorType::Rgba8,
        )?;
        if matches!(width, 420 | 422) {
            let sample = |x: usize, y: usize| pixels[4 * (y * width as usize + x)];
            let vertical = sample(148, 178).abs_diff(sample(164, 178));
            let horizontal = sample(164, 228).abs_diff(sample(164, 239));
            println!("menu {width} vertical={vertical} horizontal={horizontal}");
            assert!(
                vertical <= 2 && horizontal <= 2,
                "scrollbar leaks through {width}: vertical={vertical} horizontal={horizontal}"
            );
            // The button ends at y=40. A formerly bright blue stripe was
            // projected into the menu immediately below its top edge.
            for y in 45..51 {
                for x in 20..95 {
                    let i = 4 * (y * width as usize + x);
                    assert!(
                        pixels[i + 2].saturating_sub(pixels[i]) < 20,
                        "trigger colour at {x},{y}"
                    );
                }
            }
        }
        if matches!(width, 1094 | 1096) {
            let at = |x: usize, y: usize| pixels[4 * (y * width as usize + x)];
            for x in [263, 590, 702] {
                for (on, outside) in [(216, 235), (284, 316), (357, 386)] {
                    assert!(
                        at(x, on).abs_diff(at(x, outside)) <= 2,
                        "row bleed at {x},{on}: {} vs {}",
                        at(x, on),
                        at(x, outside)
                    );
                }
            }
            // The menu overlaps a switch. The switch should not be mistaken
            // for an interactive option inside the list.
            for x in 920..940 {
                let i = 4 * (472 * width as usize + x);
                assert!(
                    pixels[i + 1].abs_diff(pixels[i]) < 18,
                    "ghost switch at {x}"
                );
            }
        }
        if width == 1156 {
            let i = 4 * (440 * 1156 + 186);
            let rgb = &pixels[i..i + 3];
            assert!(rgb[2] > rgb[0] + 12, "sidebar must transmit colour");
            assert!(
                rgb[1] < 88,
                "bright graphics should not wash out sidebar labels"
            );
        }
        if width == 888 {
            let channel = |x: usize, c: usize| pixels[(220 * 888 + x) * 4 + c];
            println!(
                "lip {} {} interior {} {}",
                channel(175, 0),
                channel(175, 1),
                channel(390, 1),
                channel(390, 0)
            );
            assert!(
                channel(175, 0).saturating_sub(channel(175, 1)) > 80,
                "edge must bend the stripe into the glass"
            );
            // Verify a hard one-pixel transition and the same transmission
            // near the edge and at the center on a constant background.
            assert!(channel(305, 0).saturating_sub(channel(306, 0)) > 104);
            for x in [307, 322, 360, 390, 442] {
                for c in 0..3 {
                    assert!(channel(x, c).abs_diff(channel(390, c)) <= 1);
                    assert!(pixels[(86 * 888 + x) * 4 + c].abs_diff(channel(x, c)) <= 2);
                }
            }
            assert!(channel(230, 1) > 240, "neutral background must stay clear");
            assert!(
                channel(390, 1).saturating_sub(channel(390, 0)) > 25,
                "green must transmit across the interior"
            );
            assert!(
                channel(500, 0).saturating_sub(channel(500, 2)) > 25,
                "warm hues must transmit across the interior"
            );
        }
    }
    Ok(())
}

#[test]
fn remove_local_preserves_filters_and_updates_comparison_details() {
    let mut h = History::default();
    for text in ["sensor a", "hidden", "sensor b", "sensor c"] {
        h.push(
            Message {
                topic: "lab".into(),
                body: text.as_bytes().to_vec(),
                ..Default::default()
            },
            false,
        );
    }
    h.search = "sensor".into();
    h.paused = Some(3);
    h.select(3, 4);
    assert!(h.rendered.contains("sensor a"));
    h.remove_local(1);
    assert_eq!(h.selected, Some(3));
    assert_eq!(h.rendered, l("没有上一条消息"));
    assert_eq!(h.counts(), [1, 0]);
    h.find = Some(Box::default());
    h.remove_local(3);
    h.remove_local(3);
    assert!(h.find.is_none() && h.selected.is_none() && h.rendered.is_empty());
    assert_eq!(h.counts(), [0, 0]);
    assert_eq!(h.size, h.rows.iter().map(Record::size).sum::<usize>());
    assert_eq!(h.rows.len(), 2);
    assert_eq!(h.paused, Some(3));
    assert_eq!(h.seq, 4);
}

// Check the actual popup across drivers and permission states. Keep the
// analysis actions between the copy/reuse group and local deletion.
pub(super) fn check_message_menu(menu: &egui::FullOutput, copy: &str, reuse: bool) {
    let mut labels = menu
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .skip_while(|text| *text != copy);
    assert_eq!(labels.next(), Some(copy));
    if reuse {
        assert_eq!(labels.next(), Some(l("填入发布区")));
    }
    if copy == l("复制主题") {
        assert_eq!(labels.next(), Some(l("只看此主题")));
    }
    for action in ["对比字段", "查找关联记录", "删除本地记录"] {
        assert_eq!(labels.next(), Some(l(action)));
    }
}

#[test]
fn row_menu_copies_exact_wire_text_or_binary_without_changing_selection()
-> std::result::Result<(), &'static str> {
    use crate::ui::ops_lab::{frame, scene};
    use egui::{Event, OutputCommand, PointerButton, pos2};
    for (body, expected) in [
        (&b"  {\"x\":1}\r\n"[..], "  {\"x\":1}\r\n"),
        (b"\0a", "AGE="),
        (b"\xff\x80", "/4A="),
        (b"", ""),
    ] {
        let ctx = scene();
        let mut h = History::default();
        h.push(
            Message {
                topic: "lab".into(),
                body: body.to_vec(),
                ..Default::default()
            },
            true,
        );
        let label = h.rows[0].copy_label();
        let draw = |h: &mut History, events| {
            frame(&ctx, events, |ui| {
                h.list(ui, 240., "mqtt");
            })
        };
        let press = |pos, button, pressed| {
            vec![Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Default::default(),
            }]
        };
        let at = pos2(1180., 30.);
        draw(&mut h, vec![]);
        draw(&mut h, vec![Event::PointerMoved(at)]);
        for down in [true, false] {
            draw(&mut h, press(at, PointerButton::Secondary, down));
        }
        assert_eq!(h.menu_row, Some(1));
        for _ in 0..10 {
            h.push(
                Message {
                    topic: "lab".into(),
                    body: b"new".to_vec(),
                    ..Default::default()
                },
                true,
            );
        }
        draw(&mut h, vec![]);
        let out = draw(&mut h, vec![]);
        let find = |label: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
        };
        let delete = find(l("删除本地记录")).ok_or("local delete action")?;
        check_message_menu(&out, l("复制主题"), false);
        assert!(find(l("填入发布区")).is_none());
        if body.is_empty() {
            assert!(find(label).is_none());
        }
        let pos = find(label).unwrap_or(delete);
        draw(&mut h, vec![Event::PointerMoved(pos)]);
        draw(&mut h, press(pos, PointerButton::Primary, true));
        let out = draw(&mut h, press(pos, PointerButton::Primary, false));
        let copied = out
            .platform_output
            .commands
            .iter()
            .find_map(|cmd| match cmd {
                OutputCommand::CopyText(s) => Some(s.as_str()),
                _ => None,
            });
        assert_eq!(copied, (!body.is_empty()).then_some(expected));
        assert!(h.selected.is_none());
        assert_eq!(h.rows[0].seq, if body.is_empty() { 2 } else { 1 });
    }
    Ok(())
}

#[test]
fn mqtt_reused_payload_preserves_exact_bytes_for_device_logs_and_control_characters() {
    let mut draft = Composer::new_publish();
    for (payload, format) in [
        ("[device] running", 0),
        ("{status: OK}", 0),
        ("{\"id\": 12345678901234567890}\r\n", 1),
        (" \t\n", 2),
        ("x\x07y", 2),
    ] {
        draft.reuse(&Message {
            topic: "plant/a".into(),
            body: payload.as_bytes().to_vec(),
            ..Default::default()
        });
        assert_eq!(draft.format, format);
        assert!(
            draft
                .message()
                .is_some_and(|msg| msg.body == payload.as_bytes())
        );
    }
}

#[test]
fn mqtt_isolate_topic_restores_wildcard_and_leaves_draft_and_freeze_alone()
-> crate::ui::ops_lab::TestResult {
    use crate::ui::ops_lab::{click, frame, scene};
    use egui::{Event, PointerButton, pos2};
    let ctx = scene();
    theme::reduce_motion(&ctx, true);
    let mut w = Workspace::with_publish_template();
    let filter = Topic::subscription("$share/team/plant/+");
    w.focus_topic(filter.clone());
    w.draft.topic = "send/elsewhere".into();
    w.draft.body = "edited".into();
    w.interval = 15;
    for topic in ["plant/a", "plant/b", "plant/a/other", "field/c"] {
        w.history.push(
            Message {
                topic: topic.into(),
                body: b"sample".to_vec(),
                ..Default::default()
            },
            false,
        );
    }
    w.history.paused = Some(w.history.seq);
    w.history.search = "sample".into();
    assert_eq!(w.history.counts(), [2, 0]);
    let pos = pos2(100., 30.);
    let mut draw = |ui: &mut Ui| {
        w.history.message_list(ui, 240., "mqtt", false);
    };
    frame(&ctx, vec![], &mut draw);
    frame(&ctx, vec![Event::PointerMoved(pos)], &mut draw);
    for pressed in [true, false] {
        frame(
            &ctx,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            }],
            &mut draw,
        );
    }
    click(&ctx, l("只看此主题"), &mut draw)?;
    assert_eq!(w.history.scope.label(), "plant/a");
    assert_eq!(w.history.counts(), [1, 0]);
    w.clear_topic_filter();
    assert!(w.history.scope == filter);
    assert_eq!(w.history.counts(), [2, 0]);
    assert_eq!(w.history.paused, Some(4));
    assert_eq!(w.history.search, "sample");
    assert_eq!(w.draft.topic, "send/elsewhere");
    assert_eq!(w.draft.body, "edited");
    assert_eq!(w.interval, 15);
    assert!(w.pending.is_none() && w.timer.is_none());
    w.history.isolate_topic("plant/b".into());
    w.focus_topic(Topic::All);
    assert!(w.history.before_isolation.is_none());
    Ok(())
}

#[test]
fn mqtt_row_reuse_is_local_and_requires_consent_for_an_edited_draft()
-> crate::ui::ops_lab::TestResult {
    use crate::ui::ops_lab::{click, frame, scene};
    use egui::{Event, PointerButton, pos2};
    let ctx = scene();
    theme::reduce_motion(&ctx, true);
    let mut p = Profile::new("mqtt");
    p.name = "lab".into();
    p.host = "localhost".into();
    p.protect = false;
    let mut w = Workspace::with_publish_template();
    w.history.push(
        Message {
            topic: "plant/a".into(),
            body: b"a\0b".to_vec(),
            qos: 1,
            retain: true,
            ..Default::default()
        },
        false,
    );
    let mut draw = |ui: &mut Ui| {
        w.history.message_list(ui, 240., "mqtt", true);
    };
    let pos = pos2(100., 30.);
    frame(&ctx, vec![], &mut draw);
    frame(&ctx, vec![Event::PointerMoved(pos)], &mut draw);
    for pressed in [true, false] {
        frame(
            &ctx,
            vec![Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Secondary,
                modifiers: Default::default(),
            }],
            &mut draw,
        );
    }
    let menu = frame(&ctx, vec![], &mut draw);
    check_message_menu(&menu, l("复制主题"), true);
    click(&ctx, l("填入发布区"), &mut draw)?;
    assert_eq!(w.history.pending_reuse, Some(1));
    frame(&ctx, vec![], |ui| w.resolve_reuse(ui.ctx(), &p));
    assert_eq!(w.draft.topic, "plant/a");
    assert_eq!(w.draft.format, 2);
    assert_eq!(w.draft.message().ok_or("payload")?.body, b"a\0b");
    assert!(!w.draft.retain && w.pending.is_none() && w.timer.is_none());
    w.draft.body = "edited".into();
    w.interval = 15;
    for (label, body, interval) in [("取消", "edited", 15), ("替换", "YQBi", 0)] {
        w.history.pending_reuse = Some(1);
        click(&ctx, l(label), |ui| w.resolve_reuse(ui.ctx(), &p))?;
        assert_eq!(w.draft.body, body);
        assert_eq!(w.interval, interval);
        assert!(w.history.pending_reuse.is_none() && w.pending.is_none() && w.timer.is_none());
    }
    w.draft = Composer::new_publish();
    p.protect = true;
    w.history.pending_reuse = Some(1);
    frame(&ctx, vec![], |ui| w.resolve_reuse(ui.ctx(), &p));
    assert!(w.history.pending_reuse.is_none() && w.draft.topic.is_empty());
    p.protect = false;
    w.history.pending_reuse = Some(1);
    w.history.remove_local(1);
    frame(&ctx, vec![], |ui| w.resolve_reuse(ui.ctx(), &p));
    assert!(w.history.pending_reuse.is_none() && w.draft.topic.is_empty());
    Ok(())
}

#[test]
fn filtered_comparison_and_selection_exclude_hidden_messages() {
    let mut h = History::default();
    for text in ["sensor 1", "hidden", "sensor 3"] {
        h.push(
            Message {
                topic: "lab".into(),
                body: text.as_bytes().to_vec(),
                ..Default::default()
            },
            false,
        );
    }
    h.search = "sensor".into();
    h.select(2, 4);
    h.reconcile();
    assert_eq!(h.selected, Some(3));
    assert!(h.rendered.contains("sensor 1") && h.rendered.contains("sensor 3"));
    assert!(!h.rendered.contains("hidden"));
    h.search = "absent".into();
    h.reconcile();
    assert!(h.current().is_none() && h.rendered.is_empty());
}

impl Workspace {
    pub(in crate::ui) fn sample_feed(count: usize) -> Self {
        let mut w = Self {
            ready: true,
            draft: Composer::new_publish(),
            ..Default::default()
        };
        w.subs.insert("lab/+/state".into(), 1);
        for n in 0..count {
            w.history.push(
                Message {
                    topic: format!("lab/motor-{}/state", n % 3),
                    body: format!(r#"{{"rpm":{}, "online":true}}"#, n + 1200).into_bytes(),
                    qos: 1,
                    content_type: "application/json".into(),
                    properties: vec![("region".into(), "east".into())],
                    ..Default::default()
                },
                n % 4 == 1,
            );
        }
        w
    }
}

#[test]
fn seconds_keep_their_suffix_in_trailing_toolbars() -> Result<(), &'static str> {
    let ctx = crate::ui::ops_lab::scene();
    for layout in [
        egui::Layout::left_to_right(egui::Align::Center),
        egui::Layout::right_to_left(egui::Align::Center),
    ] {
        let out = crate::ui::ops_lab::frame(&ctx, vec![], |ui| {
            ui.allocate_ui_with_layout(vec2(300., theme::CONTROL), layout, |ui| {
                options::seconds(ui, &mut 123, 86_400);
            });
        });
        let position = |label: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
        };
        let value = position("123").ok_or("missing value")?;
        let unit = position("s").ok_or("missing unit")?;
        assert!(
            value.x < unit.x && (value.y - unit.y).abs() <= 1.5,
            "{value:?} {unit:?}"
        );
    }
    Ok(())
}

#[test]
fn broker_errors_expire_without_clearing_a_new_error() {
    let mut notice = ErrorNotice::default();
    let start = Instant::now();
    let mut e = mqtt::DENIED;
    assert!(notice.visible(&mut e, start));
    assert!(notice.visible(&mut e, start + Duration::from_secs(7)));
    assert!(!notice.visible(&mut e, start + Duration::from_secs(8)));
    assert!(e.is_empty());
    e = mqtt::DENIED;
    assert!(notice.visible(&mut e, start));
    e = mqtt::LOST;
    assert!(notice.visible(&mut e, start + Duration::from_secs(8)));
    assert_eq!(e, mqtt::LOST);
}
#[test]
fn refused_pause_and_failed_resume_keep_prior_intent() {
    let p = Profile::new("mqtt");
    let mut w = Workspace::default();
    let name = "test/+".to_string();
    w.pending = Some(Action::Subscribe(name.clone(), 2));
    w.complete(Ok(Receipt::Subscribed(1)));
    w.pausing = true;
    w.pending = Some(Action::Unsubscribe(name.clone()));
    w.complete(Err(mqtt::DENIED));
    assert!(w.confirmed.contains(&name) && w.paused.is_empty());
    w.pausing = true;
    w.pending = Some(Action::Unsubscribe(name.clone()));
    w.complete(Ok(Receipt::Removed));
    w.pending = Some(Action::Subscribe(name.clone(), 1));
    w.complete(Err(mqtt::DENIED));
    assert!(w.paused.contains(&name) && w.confirmed.is_empty());
    w.plan_restore(&p);
    assert!(w.restore.is_empty());
    w.change_listener(&p, name, true);
    assert!(w.subs.is_empty() && w.paused.is_empty());
}
#[test]
fn tall_bubbles_stay_stable_and_only_the_painted_area_opens_details() {
    use crate::ui::ops_lab::{frame, scene};
    use egui::{Event, Modifiers, PointerButton, pos2};
    for out in [false, true] {
        let ctx = scene();
        let mut h = History::default();
        h.push(
            Message {
                topic: "thing/product/device/osd".into(),
                body: "test record\n".repeat(24).into_bytes(),
                ..Default::default()
            },
            out,
        );
        for &(x, y) in &[
            (25., 25.),
            (110., 28.),
            (124., 85.),
            (340., 280.),
            (900., 165.),
            (1210., 400.),
        ] {
            h.deselect();
            let at = pos2(x, y);
            let mut previous = None;
            for _ in 0..45 {
                let result = frame(&ctx, vec![Event::PointerMoved(at)], |ui| {
                    h.list(ui, 670., "mqtt");
                });
                let bubble = result.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if r.rect.height() > 450.
                            && r.rect.height() < 620.
                            && r.rect.width() > 130. =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                });
                assert!(bubble.is_some());
                if let Some(last) = previous {
                    assert_eq!(bubble, Some(last));
                }
                previous = bubble;
            }
            for pressed in [true, false] {
                frame(
                    &ctx,
                    vec![Event::PointerButton {
                        pos: at,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    }],
                    |ui| {
                        h.list(ui, 670., "mqtt");
                    },
                );
            }
            let expected = previous
                .is_some_and(|bubble| bubble.contains(at))
                .then_some(h.seq);
            assert_eq!(h.selected, expected, "{out} {at:?}");
        }
    }
}

#[test]
fn toolbar_only_controls_the_selected_saved_subscription() {
    let mut w = Workspace::default();
    for f in ["thing/#", "thing/+", "thing/", "$share/g/thing/#"] {
        w.subs.insert(f.into(), 1);
        w.focus_topic(Topic::subscription(f));
        assert_eq!(w.selected_listener(), Some(f));
    }
    for scope in [
        Topic::Prefix("thing/".into()),
        Topic::Exact("thing/1".into()),
        Topic::All,
    ] {
        w.focus_topic(scope);
        assert_eq!(w.selected_listener(), None);
    }
}
