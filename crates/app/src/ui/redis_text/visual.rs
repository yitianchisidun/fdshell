use super::*;
use crate::{
    Desktop,
    ui::{
        ops_lab::{TestResult, scene},
        test_frame::Capture,
        theme,
    },
};
use egui::{Event, PointerButton, Theme};
use std::path::PathBuf;

const SAMPLE: &str = r#"{"device":"SN0128","online":true,"id":9007199254740993,"metrics":{"rpm":2800,"temp":21.8},"ports":[2,3],"site":"测试"}"#;

fn entry(raw: &str, p: &Profile) -> Snapshot {
    Snapshot {
        temporary: None,
        key: "edge:station:devices:0128".into(),
        browsing: true,
        kind: "string".into(),
        ttl: -1,
        string: Some(keys::string::Value::fixture(raw)),
        hash: None,
        members: None,
        edit: None,
        error: None,
        updated: None,
        started: std::time::Instant::now(),
        target: p.clone(),
        connection: None,
    }
}

#[test]
fn never_format_partial_binary_invalid_or_expanded_values() {
    let p = Profile::new("redis");
    let check = |raw: &str, editable: bool| {
        let mut k = entry(raw, &p);
        assert!(!default_view(&mut k, editable));
        assert!(k.string.as_ref().is_some_and(|v| v.formatted.is_none()));
    };
    check("{\"incomplete\":", true);
    check("{\"a\":1}\0", false);
    check(
        &format!("{}{}", SAMPLE, " ".repeat(keys::PREVIEW_LIMIT)),
        false,
    );
    check(&format!("{}{}", SAMPLE, " ".repeat(keys::EDIT_LIMIT)), true);
    check(&format!("[{}1]", "1,".repeat(18000)), true);
}

fn locate(out: &egui::FullOutput, title: &str) -> Option<egui::Pos2> {
    out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text().ends_with(title) => {
            Some(t.visual_bounding_rect().center())
        }
        _ => None,
    })
}

#[test]
fn redis_directory_and_value() -> TestResult {
    let root = std::env::var_os("FDSHELL_REDIS_UI").map(PathBuf::from);
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    for (scheme, width, scale) in [
        (Theme::Light, 940., 1.),
        (Theme::Dark, 530., 1.25),
        (Theme::Light, 360., 1.5),
    ] {
        let ctx = scene();
        ctx.set_theme(scheme);
        theme::glass::set_enabled(&ctx, true);
        theme::reduce_motion(&ctx, true);
        let mut cap = root
            .as_ref()
            .map(|_| Capture::new(&runtime, &ctx))
            .transpose()?;
        let mut app = Desktop::from_book(
            tokio::runtime::Builder::new_current_thread().build()?,
            &ctx,
            None,
            Default::default(),
            String::new(),
        );
        let mut p = Profile::new("redis");
        p.id = 42;
        p.protect = width < 900.;
        let mut k = entry(SAMPLE, &p);
        let mut page = keys::directory::Page::fixture();
        page.target = p.clone();
        page.names = vec![
            k.key.clone(),
            "edge:station:events:1974".into(),
            "edge:station:profile".into(),
            "app:accounts:permissions:100021".into(),
            "app:accounts:lastLogin:100022".into(),
            "cache:{391}:订单:待处理:8".into(),
            "cache:services:production:gateway:rest:rate_limit:1048".into(),
            "cache:sessions:143c9d08-2783-4c6d-afb4-141c0037a365".into(),
            "system_status".into(),
        ];
        page.hashes.insert(page.names[2].clone());
        page.info = (0..page.names.len())
            .map(|n| keys::logical::Info {
                kind: if n == 2 { "hash" } else { "string" }.into(),
                ttl: Some(if n % 2 == 0 { -1 } else { 7200 }),
                length: Some(100 + n as i64),
            })
            .collect();
        let long = page.names[6].clone();
        app.directory = Some(Box::new(page));
        let mut pos = egui::Pos2::ZERO;
        let mut copied = false;
        for frame in 0..14 {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 408.),
                )),
                time: Some(frame as f64 * 0.3),
                ..Default::default()
            };
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(scale);
            if matches!(frame, 2 | 6) {
                input.events.push(Event::PointerMoved(pos));
            }
            if matches!(frame, 3 | 4 | 7 | 8) {
                input.events.push(Event::PointerButton {
                    pos,
                    button: if frame < 5 {
                        PointerButton::Secondary
                    } else {
                        PointerButton::Primary
                    },
                    pressed: matches!(frame, 3 | 7),
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if frame < 10 {
                        app.directory_page(ui, p.clone());
                    } else {
                        let _ = crate::ui::hash::heading(ui, &p, &k);
                        assert!(matches!(
                            show(ui, &p, &mut k, &mut true, false),
                            Intent::Idle
                        ));
                    }
                });
            });
            if let (Some(root), Some(cap)) = (&root, &mut cap) {
                let path = root.join(format!("redis-{width}-{frame}.png"));
                cap.push(
                    &ctx,
                    &output,
                    matches!(frame, 1 | 6 | 13).then_some(path.as_path()),
                )?;
            }
            match frame {
                1 => pos = locate(&output, "rate_limit:1048").ok_or("key suffix")?,
                5 => pos = locate(&output, l("复制键名")).ok_or("copy action")?,
                13 => {
                    assert!(k.edit.is_none());
                    let value = k.string.as_ref().ok_or("string")?;
                    assert_eq!(value.full.as_deref(), Some(SAMPLE));
                    assert!(
                        value
                            .formatted
                            .as_ref()
                            .is_some_and(|s| s.contains("\n  \"device\":"))
                    );
                }
                _ => {}
            }
            copied |= output
                .platform_output
                .commands
                .iter()
                .any(|cmd| matches!(cmd,egui::OutputCommand::CopyText(t) if t==&long));
        }
        assert!(copied, "copy at {width}");
    }
    Ok(())
}

#[test]
#[ignore = "Disposable loopback Redis. Uses a short-lived random key in DB 2."]
fn redis_live_default_format() -> TestResult {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut p = Profile::new("redis");
    p.host = "127.0.0.1".into();
    p.port = std::env::var("LOOP_PORT")?.parse()?;
    p.database = "2".into();
    p.tls = false;
    let secret = Zeroizing::new(std::env::var("LOOP_PASS")?);
    let key = format!("format-{:016x}", getrandom::u64().map_err(|_| "random")?);
    let mut c = rt.block_on(keys::wire::connect(&p, &secret))?;
    let ok = rt.block_on(
        redis::cmd("SET")
            .arg(&key)
            .arg(SAMPLE)
            .arg("EX")
            .arg(60)
            .arg("NX")
            .query_async::<redis::Value>(&mut c.inner),
    )?;
    assert_eq!(ok, redis::Value::Okay);
    let root = std::env::var_os("FDSHELL_REDIS_UI").map(PathBuf::from);
    for protect in [false, true] {
        p.protect = protect;
        let mut value = rt.block_on(async {
            let link = keys::wire::connect(&p, &secret).await?;
            let crate::Report::Key(k) = keys::read(link, &p, key.clone()).await? else {
                return Err("missing key");
            };
            Ok(k)
        })?;
        let ctx = scene();
        ctx.set_theme(if protect { Theme::Dark } else { Theme::Light });
        theme::reduce_motion(&ctx, true);
        let mut cap = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
        for frame in 0..3 {
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(560., 408.),
                    )),
                    time: Some(frame as f64 * 0.3),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let _ = crate::ui::hash::heading(ui, &p, &value);
                        assert!(matches!(
                            show(ui, &p, &mut value, &mut true, false),
                            Intent::Idle
                        ));
                    });
                },
            );
            if let (Some(root), Some(cap)) = (&root, &mut cap) {
                let file = root.join(format!("live-redis-protected-{protect}.png"));
                cap.push(&ctx, &out, (frame == 2).then_some(file.as_path()))?;
            }
        }
        assert!(value.edit.is_none());
        let data = value.string.as_ref().ok_or("string")?;
        assert_eq!(data.full.as_deref(), Some(SAMPLE));
        assert!(
            data.formatted
                .as_ref()
                .is_some_and(|s| s.contains("\n  \"device\":") && s.contains("9007199254740993"))
        );
    }
    let original = rt.block_on(
        redis::cmd("GET")
            .arg(&key)
            .query_async::<String>(&mut c.inner),
    )?;
    assert_eq!(original, SAMPLE);
    rt.block_on(redis::cmd("DEL").arg(key).query_async::<()>(&mut c.inner))?;
    Ok(())
}

#[test]
fn redis_preview_controls() -> TestResult {
    let root = std::env::var_os("FDSHELL_REDIS_CONTROLS").map(PathBuf::from);
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    for (theme, scale) in [(Theme::Dark, 1.25), (Theme::Light, 1.)] {
        let ctx = scene();
        ctx.set_theme(theme);
        theme::reduce_motion(&ctx, true);
        let mut cap = root
            .as_ref()
            .map(|_| Capture::new(&runtime, &ctx))
            .transpose()?;
        for glass in [false, true] {
            theme::glass::set_enabled(&ctx, glass);
            for (width, protect) in [(360., true), (460., false), (530., true)] {
                let mut p = Profile::new("redis");
                p.protect = protect;
                let mut k = entry(SAMPLE, &p);
                let mut copy = egui::Pos2::ZERO;
                let mut copied = false;
                for frame in 0..if protect { 7 } else { 4 } {
                    let mut input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 320.),
                        )),
                        time: Some(ctx.cumulative_frame_nr() as f64 * 0.3),
                        ..Default::default()
                    };
                    input
                        .viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .native_pixels_per_point = Some(scale);
                    if frame == 4 {
                        input.events.push(Event::PointerMoved(copy));
                    }
                    if frame >= 5 {
                        input.events.push(Event::PointerButton {
                            pos: copy,
                            button: PointerButton::Primary,
                            pressed: frame == 5,
                            modifiers: Default::default(),
                        });
                    }
                    let out = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let _ = crate::ui::hash::heading(ui, &p, &k);
                            let intent = show(ui, &p, &mut k, &mut true, protect);
                            assert!(
                                matches!(intent, Intent::Idle | Intent::Copied),
                                "unexpected control action"
                            );
                            copied |= matches!(intent, Intent::Copied);
                        });
                    });
                    if let (Some(root), Some(cap)) = (&root, &mut cap) {
                        let path = root.join(format!("control-{width}-{scale}-{glass}.png"));
                        cap.push(&ctx, &out, (frame == 3).then_some(path.as_path()))?;
                    }
                    if frame == 3 {
                        copy =
                            egui::pos2(width - 30., locate(&out, "JSON").ok_or("header")?.y + 42.);
                        for title in ["JSON", "120 B"] {
                            let pos = locate(&out, title).ok_or(title)?;
                            assert!(pos.x > 0. && pos.x < width);
                        }
                        assert!(k.edit.is_none());
                    }
                }
                assert_eq!(copied, protect, "copy at {width} / {scale} / {glass}");
            }
        }
    }
    Ok(())
}
