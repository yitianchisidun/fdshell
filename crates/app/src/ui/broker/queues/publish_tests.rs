use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;
fn runtime() -> std::io::Result<Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

#[test]
fn direct_publish_keeps_routing_and_all_other_write_guards() -> TestResult {
    // This runtime is not driven. Inspect the queued intent without contacting a broker.
    let rt = runtime()?;
    let ctx = egui::Context::default();
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            for (driver, proxy, exchange) in [
                ("kafka", false, ""),
                ("rocketmq", false, ""),
                ("rocketmq", true, ""),
                ("rabbitmq", false, ""),
                ("rabbitmq", false, "events"),
            ] {
                let mut p = Profile::new(driver);
                p.rocket_proxy = proxy;
                let mut w = Workspace {
                    request: Request {
                        op: driver.into(),
                        target: "demo".into(),
                        broker: "node".into(),
                        partition: 2,
                        key: "key".into(),
                        exchange: exchange.into(),
                        payload: TEMPLATE.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                w.start(ui, &p, &rt, "publish");
                assert!(w.pending.is_none() && w.confirm.is_none());
                p.protect = false;
                w.start(ui, &p, &rt, "publish");
                assert!(w.confirm.is_none());
                w.request.payload = "other".into();
                w.start(ui, &p, &rt, "publish");
                let req = w.pending.as_ref().map(|job| &job.req);
                assert!(req.is_some_and(|r| r.write()
                    && r.op == "publish"
                    && r.payload == TEMPLATE
                    && r.exchange == exchange
                    && r.target == if exchange.is_empty() { "demo" } else { "key" }
                    && r.broker == if proxy { "auto" } else { "node" }
                    && r.partition == if proxy { 0 } else { 2 }));
                assert_eq!(w.request.target, "demo");
            }
            for op in ["create", "declare", "bind", "exchange", "ack", "requeue"] {
                let mut p = Profile::new(if op == "create" { "kafka" } else { "rabbitmq" });
                p.protect = false;
                let mut w = Workspace::default();
                w.start(ui, &p, &rt, op);
                assert!(w.pending.is_none() && w.confirm.is_some_and(|r| r.op == op));
            }
        });
    });
    Ok(())
}

#[test]
#[ignore = "Publishes synthetic messages to the isolated loopback queue lab"]
fn queue_lab_one_click() -> TestResult {
    let rt = runtime()?;
    for (driver, port, exchange) in [
        ("kafka", 19092, ""),
        ("rocketmq", 19876, ""),
        ("rabbitmq", 15673, ""),
        ("rabbitmq", 15673, "fdshell-lab"),
    ] {
        let mut p = Profile::new(driver);
        p.host = "127.0.0.1".into();
        p.name = "lab".into();
        p.port = port;
        p.protect = false;
        p.tls = false;
        let mut w = Workspace {
            started: true,
            compose: true,
            format: true,
            request: Request {
                op: driver.into(),
                target: "fdshell-demo".into(),
                exchange: exchange.into(),
                limit: 10,
                payload: r#"{"message":"fdshell-one-click"}"#.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        if driver == "rabbitmq" {
            p.user = "guest".into();
            w.password = Zeroizing::new("guest".into());
            if !exchange.is_empty() {
                w.request.key = "demo.hello".into();
            }
        }
        if driver == "rocketmq" {
            w.request.broker = "local-broker".into();
        }
        let ctx = egui::Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        theme::install(&ctx);
        let draw = |w: &mut Workspace, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1280., 760.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| w.show(ui, &p, &rt));
                },
            )
        };
        draw(&mut w, vec![]);
        let out = draw(&mut w, vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == l("发布") => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .ok_or("missing publish")?;
        for pressed in [true, false] {
            draw(
                &mut w,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert!(w.confirm.is_none());
        let job = w.pending.as_mut().ok_or("not submitted")?;
        assert_eq!(job.req.op, "publish");
        rt.block_on(&mut job.task)?;
        draw(&mut w, vec![]);
        assert_eq!(w.error, "", "{driver} {exchange}");
        assert_eq!(w.status, "已发布");
        assert_eq!(w.history.rows.len(), 1);
        assert!(
            w.history
                .rows
                .back()
                .is_some_and(|row| row.msg.body == w.request.payload.as_bytes())
        );
        eprintln!("{driver} {exchange} received one receipt");
    }
    Ok(())
}

#[test]
fn queue_reuse_requires_confirmation_and_preserves_routing() -> crate::ui::ops_lab::TestResult {
    use crate::ui::ops_lab::{click, frame, scene};
    for driver in ["kafka", "rocketmq", "rabbitmq"] {
        let ctx = scene();
        theme::reduce_motion(&ctx, true);
        let mut p = Profile::new(driver);
        p.name = "lab".into();
        p.host = "localhost".into();
        p.protect = false;
        let mut w = Workspace::default();
        w.request.op = driver.to_owned();
        w.request.payload = "draft".into();
        w.request.target = "destination".into();
        w.request.key = "key1".into();
        w.append(
            Item {
                name: "source".into(),
                body: Some(STANDARD.encode("new text")),
                ..Default::default()
            },
            false,
        );
        let seq = w.history.seq;
        for (label, body) in [("取消", "draft"), ("替换", "new text")] {
            w.history.pending_reuse = Some(seq);
            click(&ctx, l(label), |ui| w.resolve_reuse(ui.ctx(), &p))?;
            assert_eq!(w.request.payload, body);
            assert_eq!(w.request.target, "destination");
            assert_eq!(w.request.key, "key1");
            assert!(w.pending.is_none() && w.history.pending_reuse.is_none());
        }
        assert!(w.compose && !w.format && w.valid_payload());
        w.request.payload.clear();
        p.protect = true;
        w.history.pending_reuse = Some(seq);
        frame(&ctx, vec![], |ui| w.resolve_reuse(ui.ctx(), &p));
        assert!(w.request.payload.is_empty() && w.history.pending_reuse.is_none());
        p.protect = false;
        w.history.pending_reuse = Some(seq);
        w.history.remove_local(seq);
        frame(&ctx, vec![], |ui| w.resolve_reuse(ui.ctx(), &p));
        assert!(w.request.payload.is_empty() && w.history.pending_reuse.is_none());
    }
    Ok(())
}
