//! Render complete service workspaces against disposable local fixtures.
//! Text and icon hit tests are constrained to visibly painted shapes.
use super::*;
use crate::ui::test_frame::Capture;
use std::{env, path::PathBuf};

type Check<T> = Result<T, Box<dyn std::error::Error>>;
struct Screen {
    ctx: egui::Context,
    capture: Capture,
    root: PathBuf,
    clicks: usize,
    shots: usize,
    copied: Option<String>,
}
impl Screen {
    fn new(rt: &Runtime, dark: bool) -> Check<Self> {
        let ctx = scene();
        ctx.set_theme(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let capture = Capture::new(rt, &ctx)?;
        let root = PathBuf::from(env::var("FDSHELL_SERVICE_SHOTS")?);
        Ok(Self {
            ctx,
            capture,
            root,
            clicks: 0,
            shots: 0,
            copied: None,
        })
    }
    fn render(
        &mut self,
        events: Vec<egui::Event>,
        paint: &mut impl FnMut(&mut Ui),
        shot: Option<&str>,
    ) -> Check<egui::FullOutput> {
        let out = frame(&self.ctx, events, paint);
        for command in &out.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copied = Some(text.clone());
            }
        }
        let path = shot.map(|name| self.root.join(format!("{name}.png")));
        self.capture.push(&self.ctx, &out, path.as_deref())?;
        Ok(out)
    }
    fn step(&mut self, key: &str, mut paint: impl FnMut(&mut Ui)) -> TestResult {
        self.render(vec![], &mut paint, None)?;
        if let Some(name) = key.strip_prefix('#') {
            for _ in 0..10 {
                self.render(vec![], &mut paint, None)?;
            }
            self.render(vec![], &mut paint, Some(name))?;
            self.shots += 1;
            return Ok(());
        }
        if let Some(text) = key.strip_prefix('=') {
            self.render(vec![egui::Event::Text(text.to_owned())], &mut paint, None)?;
            return Ok(());
        }
        if key.is_empty() {
            return Ok(());
        }
        let button = if key.starts_with('!') {
            egui::PointerButton::Secondary
        } else {
            egui::PointerButton::Primary
        };
        let key = key.trim_start_matches('!');
        let out = self.render(vec![], &mut paint, None)?;
        let icon = key.trim_start_matches(['<', '^']).strip_prefix('@');
        let symbol = if let Some(name) = icon {
            // Ask the actual icon painter for the texture coordinates of this glyph.
            let reference = frame(&scene(), vec![], |ui| {
                let side = if name == "mqtt-options-large" {
                    18.
                } else {
                    theme::ICON
                };
                crate::ui::icons::paint_glyph(
                    ui,
                    name.trim_end_matches("-large"),
                    egui::Rect::from_min_size(egui::pos2(30., 30.), vec2(side, side)),
                );
            });
            reference.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Mesh(m) => m.vertices.first().map(|v| v.uv),
                _ => None,
            })
        } else {
            None
        };
        let mut matches = out.shapes.iter().filter_map(|s| {
            let pos = match &s.shape {
                egui::Shape::Text(t)
                    if icon.is_none()
                        && (t.galley.text() == key.trim_start_matches('<')
                            || key
                                .strip_prefix('?')
                                .is_some_and(|f| t.galley.text().contains(f))) =>
                {
                    t.pos + t.galley.size() * 0.5
                }
                egui::Shape::Mesh(m)
                    if symbol.is_some() && m.vertices.first().map(|v| v.uv) == symbol =>
                {
                    m.calc_bounds().center()
                }
                _ => return None,
            };
            s.clip_rect.contains(pos).then_some(pos)
        });
        let pos = if key.starts_with('^') {
            matches.min_by(|a, b| a.y.total_cmp(&b.y))
        } else if key.starts_with('<') {
            matches.min_by(|a, b| a.x.total_cmp(&b.x))
        } else {
            matches.next_back()
        };
        let Some(pos) = pos else {
            self.render(vec![], &mut paint, Some("failure"))?;
            return Err(format!("missing visible target {key}").into());
        };
        self.click_at(pos, button, paint)
    }
    fn click_at(
        &mut self,
        pos: egui::Pos2,
        button: egui::PointerButton,
        mut paint: impl FnMut(&mut Ui),
    ) -> TestResult {
        self.render(vec![egui::Event::PointerMoved(pos)], &mut paint, None)?;
        for pressed in [true, false] {
            self.render(
                vec![egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Default::default(),
                }],
                &mut paint,
                None,
            )?;
        }
        self.clicks += 1;
        Ok(())
    }
    fn report(&self, service: &str) {
        eprintln!(
            "verified {service}: {} clicks, {} PNG",
            self.clicks, self.shots
        );
    }
}

fn resource() -> Check<String> {
    let name = env::var("FDSHELL_SERVICE_FIXTURE")?;
    if name.len() != 20
        || !name.starts_with("lab-")
        || !name[4..].bytes().all(|v| v.is_ascii_hexdigit())
    {
        return Err("isolated fixture required".into());
    }
    Ok(name)
}

#[test]
fn queue_actions_fit_when_seeking_by_time() -> TestResult {
    let rt = Runtime::new()?;
    let ctx = scene();
    let mut issues = Vec::new();
    for lang in crate::locale::Language::ALL.into_iter().skip(1) {
        lang.activate();
        for driver in ["kafka", "rocketmq", "rabbitmq"] {
            let mut p = fixture(driver, 1);
            p.protect = false;
            let mut w = Workspace {
                started: true,
                compose: true,
                request: Request {
                    op: driver.into(),
                    target: "orders".into(),
                    limit: 10,
                    timestamp: 1800000000000,
                    offset: -1,
                    payload: TEMPLATE.into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            w.history.push(
                Message {
                    body: b"hello".to_vec(),
                    ..Default::default()
                },
                false,
            );
            w.history.select(1, 0);
            let mut titles = vec![l("发布"), l("收起发布区")];
            if w.rabbit() {
                titles.push(label("requeue"));
            } else {
                titles.extend([l("读取"), l("查询积压")]);
            }
            for width in [420., 840., 1080., 1280., 1600.] {
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 800.));
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| w.show(ui, &p, &rt));
                    },
                );
                for title in &titles {
                    let fits = out.shapes.iter().any(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == *title => s
                            .clip_rect
                            .intersect(screen)
                            .expand(1.)
                            .contains_rect(egui::Rect::from_min_size(t.pos, t.galley.size())),
                        _ => false,
                    });
                    if !fits {
                        issues.push(format!("{lang:?} {driver} {width} {title}"));
                    }
                }
            }
        }
    }
    assert!(issues.is_empty(), "{issues:?}");
    Ok(())
}

#[test]
#[ignore = "Loopback Redis only, scripts/test_service_views.py"]
fn redis_service_views() -> TestResult {
    let rt = Runtime::new()?;
    let mut screen = Screen::new(&rt, false)?;
    let mut p = fixture("redis", env::var("LOOP_PORT")?.parse()?);
    p.id = 83;
    p.database = "3".into();
    let secret = Zeroizing::new(env::var("LOOP_PASS")?);
    p.set_password(&secret)?;
    let key = resource()?;
    let mut link = rt.block_on(crate::keys::wire::connect(&p, &secret))?;
    let c = &mut link.inner;
    assert_eq!(rt.block_on(redis::cmd("DBSIZE").query_async::<u64>(c))?, 0);
    rt.block_on(
        redis::cmd("XADD")
            .arg(&key)
            .arg("*")
            .arg("state")
            .arg("online")
            .query_async::<String>(c),
    )?;
    assert!(
        rt.block_on(
            redis::cmd("EXPIRE")
                .arg(&key)
                .arg(180)
                .query_async::<bool>(c)
        )?
    );
    let deadline = rt.block_on(redis::cmd("PEXPIRETIME").arg(&key).query_async::<i64>(c))?;
    let mut app =
        crate::Desktop::from_book(rt, &screen.ctx, None, Default::default(), String::new());
    app.book.profiles.push(p.clone());
    app.book.hide_preview = false;
    app.open_console(p.id);
    let draw = |app: &mut crate::Desktop, ui: &mut Ui| app.redis_console(ui, p.id);
    for (verb, result) in [
        ("XLEN", 1),
        ("EXISTS", 1),
        ("EXPIRETIME", (deadline + 500) / 1000),
        ("PEXPIRETIME", deadline),
    ] {
        screen.step(&format!("={verb}"), |ui| draw(&mut app, ui))?;
        if verb == "XLEN" {
            screen.step("#redis-completion", |ui| draw(&mut app, ui))?;
        }
        screen.step(&format!("{verb} <key>"), |ui| draw(&mut app, ui))?;
        screen.step(&format!("={key}"), |ui| draw(&mut app, ui))?;
        screen.step("@mqtt-play", |ui| draw(&mut app, ui))?;
        let start = Instant::now();
        while app.consoles[&p.id].busy() {
            app.poll_consoles(&screen.ctx);
            assert!(start.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(10));
        }
        let console = &app.consoles[&p.id];
        assert_eq!(console.error, None);
        assert_eq!(
            console
                .lines
                .back()
                .ok_or("missing Redis response")?
                .reply
                .as_str(),
            result.to_string()
        );
    }
    for cmd in [
        "#redis-deadline",
        &format!("=DEL {key}"),
        "@mqtt-play",
        "#redis-denied",
    ] {
        screen.step(cmd, |ui| draw(&mut app, ui))?;
    }
    assert!(app.consoles[&p.id].error.is_some());
    assert_eq!(
        app.runtime
            .block_on(redis::cmd("XLEN").arg(&key).query_async::<u64>(c))?,
        1
    );
    for cmd in ["=HELP", "@mqtt-play", "#redis-help", "@clear"] {
        screen.step(cmd, |ui| draw(&mut app, ui))?;
    }
    assert!(app.consoles[&p.id].lines.is_empty());
    // No stored password. Exercise real keyboard submission, authentication
    // recovery, selection of a history item and focus on an empty grid cell.
    app.close_console(p.id);
    app.book.profiles[0].set_password("")?;
    app.open_console(p.id);
    let key_press = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let enter = || key_press(egui::Key::Enter, egui::Modifiers::NONE);
    let ctx = screen.ctx.clone();
    let poll = |app: &mut crate::Desktop| {
        let start = Instant::now();
        while app.consoles[&p.id].busy() {
            app.poll_consoles(&ctx);
            assert!(start.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    screen.step("=PING", |ui| draw(&mut app, ui))?;
    screen.render(vec![enter()], &mut |ui| draw(&mut app, ui), None)?;
    poll(&mut app);
    assert!(app.consoles[&p.id].password_open);
    screen.step("", |ui| draw(&mut app, ui))?;
    screen.render(
        vec![egui::Event::Text(secret.to_string())],
        &mut |ui| draw(&mut app, ui),
        None,
    )?;
    assert_eq!(app.consoles[&p.id].text.as_str(), "PING");
    assert!(!app.consoles[&p.id].password.is_empty());
    screen.render(vec![enter()], &mut |ui| draw(&mut app, ui), None)?;
    assert!(!app.consoles[&p.id].busy());
    screen.render(vec![enter()], &mut |ui| draw(&mut app, ui), None)?;
    poll(&mut app);
    let console = &app.consoles[&p.id];
    assert_eq!(console.error, None);
    assert!(console.password.is_empty() && !console.password_open);
    assert_eq!(console.lines.len(), 1);
    assert_eq!(console.lines[0].command.as_str(), "PING");
    assert_eq!(console.lines[0].reply.as_str(), "PONG");
    screen.step("", |ui| draw(&mut app, ui))?;
    screen.ctx.memory_mut(|m| m.stop_text_input());
    screen.click_at(egui::pos2(370., 510.), egui::PointerButton::Primary, |ui| {
        draw(&mut app, ui)
    })?;
    screen.step("=GET draft", |ui| draw(&mut app, ui))?;
    assert_eq!(app.consoles[&p.id].text.as_str(), "GET draft");
    for (key, text) in [
        (egui::Key::ArrowUp, "PING"),
        (egui::Key::ArrowDown, "GET draft"),
    ] {
        screen.render(
            vec![key_press(key, egui::Modifiers::NONE)],
            &mut |ui| draw(&mut app, ui),
            None,
        )?;
        assert_eq!(app.consoles[&p.id].text.as_str(), text);
    }
    screen.render(
        vec![key_press(egui::Key::L, egui::Modifiers::CTRL)],
        &mut |ui| draw(&mut app, ui),
        None,
    )?;
    assert!(app.consoles[&p.id].lines.is_empty());
    assert_eq!(app.consoles[&p.id].text.as_str(), "GET draft");
    app.close_console(p.id);
    assert_eq!(
        app.runtime
            .block_on(redis::cmd("DEL").arg(&key).query_async::<u64>(c))?,
        1
    );
    screen.report("redis");
    Ok(())
}

#[test]
#[ignore = "Disposable Mosquitto only, scripts/test_service_views.py"]
fn mqtt_service_views() -> TestResult {
    let rt = Runtime::new()?;
    let mut screen = Screen::new(&rt, true)?;
    let mut p = fixture(
        "mqtt",
        env::var("FDSHELL_MQTT_PORTS")?
            .split(',')
            .next()
            .ok_or("port")?
            .parse()?,
    );
    p.protect = false;
    p.mqtt.as_mut().ok_or("settings")?.v5 = true;
    let topic = format!("{}/sensor", resource()?);
    let mut mqtt = super::super::super::Workspace::with_publish_template();
    let mut steps = |w: &mut super::super::super::Workspace, keys: &[&str]| -> TestResult {
        for key in keys {
            screen.step(key, |ui| w.show(ui, &p, &rt))?;
            let start = Instant::now();
            loop {
                w.poll(&screen.ctx, &p, &rt);
                assert_eq!(w.error, "", "{key}");
                if w.pending.is_none()
                    && (w.session.is_none() || w.ready)
                    && (*key != l("发布") || w.history.rows.len().is_multiple_of(2))
                {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(8), "{key}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(())
    };
    steps(
        &mut mqtt,
        &[
            l("遗嘱"),
            l("启用遗嘱"),
            "#mqtt-will",
            l("启用遗嘱"),
            l("遗嘱"),
            l("连接"),
        ],
    )?;
    assert!(mqtt.ready);
    mqtt.filter = topic.clone();
    steps(
        &mut mqtt,
        &[
            l("订阅"),
            "@mqtt-options-large",
            "5 min",
            l("属性"),
            "JSON",
            "#mqtt-properties",
            l("请求与响应"),
            "#mqtt-response",
            "@dismiss",
        ],
    )?;
    assert_eq!(mqtt.draft.expiry, 300);
    assert_eq!(mqtt.draft.content_type, "application/json");
    mqtt.draft.body = r#"{"reading":15,"voltage":212}"#.into();
    steps(&mut mqtt, &[l("发布"), l("冻结显示")])?;
    assert_eq!(mqtt.history.paused, Some(2));
    mqtt.draft.body = r#"{"reading":18,"voltage":208}"#.into();
    mqtt.draft.qos = 1;
    steps(&mut mqtt, &[l("发布"), "#mqtt-paused"])?;
    assert_eq!(mqtt.history.counts(), [1, 2]);
    assert_eq!(mqtt.history.rows.len(), 4);
    assert_eq!(mqtt.history.paused, Some(2));
    assert!(
        mqtt.history
            .rows
            .iter()
            .filter(|r| r.seq > 2)
            .all(|r| mqtt.history.visible(r) == r.out)
    );
    mqtt.history.search = "no-such-message".into();
    steps(
        &mut mqtt,
        &["#mqtt-filtered", l("清除筛选并查看"), "#mqtt-reveal"],
    )?;
    assert_eq!(mqtt.history.paused, Some(2));
    assert_eq!(mqtt.history.counts(), [1, 2]);
    assert!(mqtt.history.selected.is_some());
    mqtt.history.deselect();
    mqtt.draft.qos = 0;
    steps(
        &mut mqtt,
        &[
            l("恢复显示"),
            &format!("{}  2", l("接收")),
            "?reading\": 18",
            l("格式化"),
            "Base64",
            "#mqtt-base64",
            l("消息详情"),
            "#mqtt-details",
        ],
    )?;
    assert_eq!(mqtt.history.direction, Some(false));
    assert_eq!(mqtt.history.mode, 2);
    assert_eq!(
        mqtt.history.rendered,
        STANDARD.encode(br#"{"reading":18,"voltage":208}"#)
    );
    steps(
        &mut mqtt,
        &[
            l("消息详情"),
            "Base64",
            l("对比上一条"),
            "#mqtt-compare",
            l("对比上一条"),
            l("趋势"),
            "reading",
            "#mqtt-fields",
            "voltage",
            "#mqtt-trend",
        ],
    )?;
    assert_eq!(
        mqtt.history.trend.chosen.first().map(String::as_str),
        Some("/voltage")
    );
    assert_eq!(mqtt.history.trend.values(), [212., 208.]);
    let selected = mqtt.history.selected;
    steps(
        &mut mqtt,
        &["!?reading\": 15", "#mqtt-row-menu", l("复制正文")],
    )?;
    assert_eq!(mqtt.history.selected, selected);
    steps(
        &mut mqtt,
        &["!?reading\": 15", l("删除本地记录"), "#mqtt-row-deleted"],
    )?;
    assert_eq!(mqtt.history.counts(), [1, 2]);
    assert_eq!(mqtt.history.selected, selected);
    assert_eq!(mqtt.history.rows.len(), 3);
    steps(&mut mqtt, &[l("断开")])?;
    assert_eq!(
        screen.copied.as_deref(),
        Some(r#"{"reading":15,"voltage":212}"#)
    );
    assert!(mqtt.session.is_none());
    screen.report("mqtt");
    Ok(())
}

fn queue_steps(
    screen: &mut Screen,
    w: &mut Workspace,
    p: &Profile,
    rt: &Runtime,
    keys: &[&str],
) -> TestResult {
    for key in keys {
        eprintln!("{} {key}", p.driver);
        screen.step(key, |ui| w.show(ui, p, rt))?;
        let start = Instant::now();
        loop {
            screen.step("", |ui| w.show(ui, p, rt))?;
            assert_eq!(w.error, "", "{} {key}", p.driver);
            if w.pending.is_none() {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(14), "{key}");
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    Ok(())
}

#[test]
#[ignore = "New isolated brokers only, synthetic queue name is mandatory"]
fn queue_service_views() -> TestResult {
    let rt = Runtime::new()?;
    let name = resource()?;
    for (driver, port) in [("kafka", 19092), ("rocketmq", 19876), ("rabbitmq", 15673)] {
        let mut screen = Screen::new(&rt, driver == "rocketmq")?;
        let mut p = fixture(driver, port);
        p.protect = false;
        if driver == "rabbitmq" {
            p.user = "guest".into();
            p.management = "15674".into();
            p.set_password("guest")?;
        }
        let mut w = Workspace::default();
        let mut steps =
            |w: &mut Workspace, keys: &[&str]| queue_steps(&mut screen, w, &p, &rt, keys);
        steps(&mut w, &[""])?;
        if driver != "rocketmq" {
            assert!(!w.resources.iter().any(|r| r.name == name));
            steps(&mut w, &["@add"])?;
            w.new_name = name.clone();
            w.count = 2;
            let title = label(if driver == "kafka" {
                "create"
            } else {
                "declare"
            });
            steps(&mut w, &[title, &format!("#{driver}-create"), title])?;
            assert!(w.resources.iter().any(|r| r.name == name));
        }
        w.filter = name.clone();
        steps(&mut w, &[&name])?;
        assert_eq!(w.request.target, name);
        if driver == "rabbitmq" {
            let fanout = format!("{name}-all");
            steps(&mut w, &[&format!("<{}", l("交换机")), "@add", "fanout"])?;
            w.new_name = fanout.clone();
            steps(
                &mut w,
                &[
                    "#rabbitmq-fanout",
                    label("exchange"),
                    label("exchange"),
                    &format!("<{}", l("交换机")),
                    &fanout,
                ],
            )?;
            assert_eq!(w.request.exchange, fanout);
            assert!(w.request.key.is_empty());
            steps(&mut w, &[l("绑定"), "#rabbitmq-bind", label("bind")])?;
            assert_eq!(w.request.exchange, fanout);
            w.history.search = "hidden-value".into();
            steps(
                &mut w,
                &[
                    l("发布"),
                    "#rabbitmq-sent-filtered",
                    l("清除筛选并查看"),
                    "#rabbitmq-sent",
                ],
            )?;
            assert!(w.history.current().is_some_and(|r| r.out));
            assert_eq!(w.status, "已发布");
            assert_eq!(w.history.rows.len(), 1);
            assert_eq!(w.history.rows[0].msg.topic, fanout);
            steps(
                &mut w,
                &[label("requeue"), "#rabbitmq-requeue", label("requeue")],
            )?;
            assert_eq!(w.history.rows.len(), 1);
            let m = &w.history.rows[0].msg;
            assert_eq!(m.body, TEMPLATE.as_bytes());
            assert!(
                m.properties
                    .iter()
                    .any(|(k, v)| k == "Exchange" && v == &fanout)
            );
            steps(
                &mut w,
                &["@more-actions", label("ack"), "#rabbitmq-ack", l("取消")],
            )?;
            assert!(w.confirm.is_none());
            steps(&mut w, &["@more-actions", label("ack"), label("ack")])?;
            assert_eq!(w.history.rows.len(), 1);
            steps(&mut w, &[label("requeue"), label("requeue")])?;
            assert!(w.history.rows.is_empty());
        } else {
            assert_eq!(w.partitions.len(), 2);
            let target = w.partitions[1].name.clone();
            steps(&mut w, &[&target, l("写消息")])?;
            w.request.key = "sensor-37".into();
            w.request.payload = "status-online".into();
            w.format = false;
            w.history.search = "hidden-value".into();
            if driver == "rocketmq" {
                w.request.tags = "green".into();
            }
            steps(
                &mut w,
                &[
                    l("发布"),
                    &format!("#{driver}-sent-filtered"),
                    l("清除筛选并查看"),
                    &format!("#{driver}-sent"),
                    l("收起发布区"),
                    l("最新"),
                    l("时间"),
                    "5 min",
                    &format!("#{driver}-time"),
                    l("应用"),
                ],
            )?;
            assert_eq!(w.status, "已发布");
            assert!(w.history.current().is_some_and(|r| r.out));
            assert!(w.request.timestamp > 0);
            if driver == "kafka" {
                assert!(w.partitions[1].metrics.is_none());
                steps(&mut w, &["@reload"])?;
                assert_eq!(w.partitions[1].metrics.and_then(|m| m.end), Some(1));
            }
            steps(&mut w, &["@mqtt-options"])?;
            w.filter_draft.1 = "sensor-37".into();
            if driver == "rocketmq" {
                w.filter_draft.0 = "green".into();
            }
            steps(
                &mut w,
                &[&format!("#{driver}-filter"), l("应用"), l("读取")],
            )?;
            assert_eq!(w.history.rows.len(), 1);
            assert_eq!(w.history.rows[0].msg.body, b"status-online");
            steps(
                &mut w,
                &[
                    "status-online",
                    "@mqtt-details",
                    &format!("#{driver}-details"),
                    "@dismiss",
                ],
            )?;
            w.request.payload = TEMPLATE.into();
            w.format = true;
            steps(&mut w, &["@paste"])?;
            assert_eq!(w.request.payload, "status-online");
            assert!(w.compose && !w.format);
            w.group = format!("{name}-group");
            steps(&mut w, &[l("查询积压"), &format!("#{driver}-lag")])?;
            assert!(
                w.partitions
                    .iter()
                    .any(|i| i.metrics.and_then(|m| m.committed) == Some(-1))
            );
            steps(&mut w, &["@mqtt-options", l("恢复默认"), l("应用")])?;
            assert!(w.read_key.is_empty() && w.read_tag.is_empty());
        }
        screen.report(driver);
    }
    Ok(())
}

#[test]
#[ignore = "Ephemeral Mosquitto fixture and GPU. Run scripts/test_mqtt.py."]
fn local_broker_history() -> TestResult {
    use crate::storage::Vault;
    use std::sync::Arc;
    type Mqtt = super::super::super::Workspace;
    let mut p = fixture("mqtt", env::var("FDSHELL_MQTT_HISTORY_PORT")?.parse()?);
    p.mqtt.as_mut().ok_or("settings")?.v5 = true;
    p.id = 71;
    p.protect = false;
    let root = env::temp_dir().join(format!("fdshell-topics-{:016x}", getrandom::u64()?));
    std::fs::create_dir(&root)?;
    let (vault, mut book) = Vault::test_store(root.clone())?;
    book.profiles.push(p.clone());
    let vault = Arc::new(vault);
    let rt = Runtime::new()?;
    let mut screen = Screen::new(&rt, false)?;
    let ctx = screen.ctx.clone();
    let mut app = Desktop::from_book(rt, &ctx, Some(vault.clone()), book, String::new());
    app.select(Some(p.id));
    app.open_profile(&ctx, p.id);
    let tx = app.brokers[&p.id]
        .session
        .as_ref()
        .ok_or("expected auto connect")?
        .actions
        .clone();
    app.open_profile(&ctx, p.id);
    assert!(
        tx.same_channel(
            &app.brokers[&p.id]
                .session
                .as_ref()
                .ok_or("session")?
                .actions
        )
    );
    drop(tx);
    let settle = |w: &mut Mqtt, rt: &Runtime| -> TestResult {
        let start = Instant::now();
        loop {
            w.poll(&ctx, &p, rt);
            assert_eq!(w.error, "");
            if w.ready && !w.link.loading() && w.pending.is_none() && w.restore.is_empty() {
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(6) {
                return Err("no MQTT receipt".into());
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    };
    let w = app.brokers.get_mut(&p.id).ok_or("workspace")?;
    settle(w, &app.runtime)?;
    for (f, q) in [("sys/product/#", 1), ("thing/product/#", 2)] {
        w.filter = f.into();
        w.sub_q = q;
        screen.step(l("订阅"), |ui| w.show(ui, &p, &app.runtime))?;
        settle(w, &app.runtime)?;
    }
    assert_eq!(w.confirmed.len(), 2);
    screen.step("<@mqtt-pause", |ui| w.show(ui, &p, &app.runtime))?;
    settle(w, &app.runtime)?;
    assert!(w.paused.contains("sys/product/#") && w.confirmed.contains("thing/product/#"));
    screen.step("#mqtt-listeners", |ui| w.show(ui, &p, &app.runtime))?;
    // A long message extends behind the toolbar when scrolled to the end.
    for topic in ["sys/product/1", "thing/product/2"] {
        w.history.push(
            Message {
                topic: topic.into(),
                body: "sensor reading\n".repeat(120).into_bytes(),
                ..Default::default()
            },
            false,
        );
    }
    assert_eq!(w.history.scope.label(), "thing/product/#");
    screen.step("#mqtt-tall", |ui| w.show(ui, &p, &app.runtime))?;
    screen.step("^@mqtt-pause", |ui| w.show(ui, &p, &app.runtime))?;
    settle(w, &app.runtime)?;
    assert!(
        w.confirmed.is_empty() && w.paused.len() == 2,
        "toolbar must pause the selected subscription"
    );
    assert!(w.history.paused.is_none());
    screen.step("#mqtt-stopped", |ui| w.show(ui, &p, &app.runtime))?;
    screen.step("^@clear", |ui| w.show(ui, &p, &app.runtime))?;
    assert_eq!(w.history.rows.len(), 1);
    assert_eq!(w.history.rows[0].msg.topic, "sys/product/1");
    screen.step("^@mqtt-play", |ui| w.show(ui, &p, &app.runtime))?;
    settle(w, &app.runtime)?;
    assert!(w.paused.contains("sys/product/#") && w.confirmed.contains("thing/product/#"));
    w.focus_topic(Default::default());
    w.history.clear_visible();
    for dismiss in [true, false] {
        w.send(
            Action::Publish(Message {
                topic: "blocked/test".into(),
                qos: 1,
                body: b"refused".to_vec(),
                ..Default::default()
            }),
            &p,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while w.pending.is_some() && Instant::now() < deadline {
            w.poll(&ctx, &p, &app.runtime);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(w.error, mqtt::DENIED);
        screen.step("#mqtt-error", |ui| w.show(ui, &p, &app.runtime))?;
        assert!(w.notice.0.is_some());
        if dismiss {
            screen.step("^@dismiss", |ui| w.show(ui, &p, &app.runtime))?;
            assert!(w.pending.is_none() && w.notice.0.is_none());
        } else {
            let (_, until) = w.notice.0.ok_or("missing deadline")?;
            std::thread::sleep(until.saturating_duration_since(Instant::now()));
            screen.step("", |ui| w.show(ui, &p, &app.runtime))?;
        }
        assert!(w.error.is_empty() && w.ready);
        assert_eq!(w.subs.len(), 2);
        assert!(w.history.rows.is_empty());
    }
    app.brokers.remove(&p.id);
    app.open_profile(&ctx, p.id);
    let w = app.brokers.get_mut(&p.id).ok_or("reopened")?;
    settle(w, &app.runtime)?;
    assert!(w.paused.contains("sys/product/#") && !w.confirmed.contains("sys/product/#"));
    assert_eq!(w.subs["thing/product/#"], 2);
    let publish = |w: &mut Mqtt, topic: &str| -> TestResult {
        w.send(
            Action::Publish(Message {
                topic: topic.into(),
                body: b"synthetic".to_vec(),
                qos: 1,
                ..Default::default()
            }),
            &p,
        );
        settle(w, &app.runtime)
    };
    publish(w, "sys/product/1")?;
    publish(w, "thing/product/2")?;
    let until = Instant::now() + Duration::from_secs(3);
    while w.history.counts()[0] < 1 && Instant::now() < until {
        settle(w, &app.runtime)?;
        std::thread::sleep(Duration::from_millis(6));
    }
    assert_eq!(w.history.counts(), [1, 2]);
    screen.step("<@mqtt-play", |ui| w.show(ui, &p, &app.runtime))?;
    settle(w, &app.runtime)?;
    assert_eq!(w.confirmed.len(), 2);
    assert_eq!(w.subs["sys/product/#"], 1);
    publish(w, "sys/product/3")?;
    let until = Instant::now() + Duration::from_secs(3);
    while w.history.counts()[0] < 2 && Instant::now() < until {
        settle(w, &app.runtime)?;
        std::thread::sleep(Duration::from_millis(6));
    }
    assert_eq!(w.history.counts(), [2, 3]);
    ctx.set_theme(egui::Theme::Dark);
    screen.step("#mqtt-resumed", |ui| w.show(ui, &p, &app.runtime))?;
    w.change_listener(&p, "thing/product/#".into(), true);
    settle(w, &app.runtime)?;
    drop(app);
    drop(vault);
    let raw = std::fs::read(root.join("topics-71.fds"))?;
    assert!(!String::from_utf8_lossy(&raw).contains("sys/product"));
    std::fs::remove_file(root.join("topics-71.fds"))?;
    std::fs::remove_file(root.join("writer.lock"))?;
    for name in [
        "mcp-audit.sqlite3",
        "mcp-session.bin",
        "mcp-audit.sqlite3-shm",
        "mcp-audit.sqlite3-wal",
    ] {
        let file = root.join(name);
        if file.exists() {
            std::fs::remove_file(file)?;
        }
    }
    std::fs::remove_dir(root)?;
    Ok(())
}

#[test]
#[ignore = "Loopback RabbitMQ, disposable lab- queue with a single synthetic message"]
fn queue_lab_local_delete() -> TestResult {
    let rt = Runtime::new()?;
    let name = resource()?;
    let mut screen = Screen::new(&rt, false)?;
    let mut p = fixture("rabbitmq", 15673);
    p.user = "guest".into();
    p.management = "15674".into();
    p.protect = false;
    let mut w = Workspace::default();
    w.open(&Zeroizing::new("guest".into()));
    let read = label("requeue");
    queue_steps(&mut screen, &mut w, &p, &rt, &[""])?;
    assert!(w.resources.iter().any(|item| item.name == name));
    // The filter and the target must not have identical hit-test labels.
    w.filter = name[4..12].to_owned();
    queue_steps(
        &mut screen,
        &mut w,
        &p,
        &rt,
        &[&format!("?{}", &name[..12])],
    )?;
    assert_eq!(w.request.target, name);
    queue_steps(&mut screen, &mut w, &p, &rt, &[read, read])?;
    assert_eq!(w.history.rows.len(), 1);
    assert_eq!(w.history.rows[0].msg.body, b"sample-local");
    queue_steps(
        &mut screen,
        &mut w,
        &p,
        &rt,
        &[
            "!sample-local",
            "#menu-rabbitmq",
            l("复制正文"),
            "!sample-local",
            l("删除本地记录"),
            "#deleted-rabbitmq",
        ],
    )?;
    assert_eq!(screen.copied.as_deref(), Some("sample-local"));
    assert!(w.history.rows.is_empty() && w.confirm.is_none() && w.pending.is_none());
    queue_steps(
        &mut screen,
        &mut w,
        &p,
        &rt,
        &[read, read, "#reloaded-rabbitmq"],
    )?;
    assert_eq!(w.history.rows.len(), 1);
    assert_eq!(w.history.rows[0].msg.body, b"sample-local");
    Ok(())
}

#[test]
#[ignore = "Loopback mq/start.ps1, isolated read-only resources and GPU"]
fn queue_lab_watches() -> TestResult {
    let rt = Runtime::new()?;
    for (driver, port) in [("kafka", 19092), ("rocketmq", 19876), ("rabbitmq", 15673)] {
        let mut screen = Screen::new(&rt, driver == "rocketmq")?;
        let mut p = fixture(driver, port);
        let mut w = Workspace::default();
        if driver == "rabbitmq" {
            p.user = "guest".into();
            p.management = "15674".into();
            w.open(&Zeroizing::new("guest".into()));
        }
        queue_steps(&mut screen, &mut w, &p, &rt, &["", "fdshell-demo"])?;
        assert_eq!(w.recent.first().map(String::as_str), Some("fdshell-demo"));
        if driver != "rabbitmq" && w.partitions.len() > 1 {
            let second = w.partitions[1].name.clone();
            screen.step(&second, |ui| w.show(ui, &p, &rt))?;
        }
        screen.step("@mqtt-play", |ui| w.show(ui, &p, &rt))?;
        assert!(!w.monitors.is_empty());
        let start = Instant::now();
        loop {
            w.poll_monitors(&screen.ctx, &p, &rt);
            assert_eq!(w.error, "", "{driver}");
            if w.monitors.settled() {
                break;
            }
            if start.elapsed() > Duration::from_secs(15) {
                return Err(format!("{driver} monitor timeout").into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if driver == "rabbitmq" {
            assert!(w.history.rows.is_empty());
        } else {
            assert!(!w.history.rows.is_empty(), "{driver}");
        }
        screen.step(&format!("#watch-{driver}"), |ui| w.show(ui, &p, &rt))?;
        if driver != "rabbitmq" {
            let out = screen.render(vec![], &mut |ui| w.show(ui, &p, &rt), None)?;
            let pos = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if r.rect.left() > 365.
                            && r.rect.width() > 200.
                            && r.rect.height() > 85.
                            && r.rect.height() < 180. =>
                    {
                        Some(r.rect.right_bottom() - vec2(9., 9.))
                    }
                    _ => None,
                })
                .ok_or("missing bubble")?;
            screen.click_at(pos, egui::PointerButton::Primary, |ui| w.show(ui, &p, &rt))?;
            assert!(w.history.selected.is_some(), "{driver} {pos:?}");
            screen.step(&format!("#detail-{driver}"), |ui| w.show(ui, &p, &rt))?;
            assert!(egui::Popup::is_any_open(&screen.ctx));
            egui::Popup::close_all(&screen.ctx);
            let selected = w.history.current().ok_or("missing selection")?;
            let expected = selected.msg.body.clone();
            let before = w.history.rows.len();
            screen.click_at(pos, egui::PointerButton::Secondary, |ui| {
                w.show(ui, &p, &rt)
            })?;
            screen.step(&format!("#menu-{driver}"), |ui| w.show(ui, &p, &rt))?;
            screen.step(l("复制正文"), |ui| w.show(ui, &p, &rt))?;
            assert_eq!(
                screen.copied.as_deref().map(str::as_bytes),
                Some(expected.as_slice())
            );
            screen.click_at(pos, egui::PointerButton::Secondary, |ui| {
                w.show(ui, &p, &rt)
            })?;
            screen.step(l("删除本地记录"), |ui| w.show(ui, &p, &rt))?;
            assert_eq!(w.history.rows.len(), before - 1);
            assert!(w.history.selected.is_none() && w.pending.is_none());
            w.reset_feed();
            w.show_cached();
            assert_eq!(w.history.rows.len(), before - 1);
            screen.step(&format!("#deleted-{driver}"), |ui| w.show(ui, &p, &rt))?;
        }
        // Pause must stay operable while a separate request is pending.
        let (tx, rx) = oneshot::channel();
        w.pending = Some(Pending {
            task: rt.spawn(std::future::pending()),
            rx,
            req: Request::default(),
        });
        screen.step("@mqtt-pause", |ui| w.show(ui, &p, &rt))?;
        assert!(w.monitors.is_empty(), "{driver}");
        assert!(w.pending.is_some());
        w.pending = None;
        drop(tx);
        screen.step("@mqtt-play", |ui| w.show(ui, &p, &rt))?;
        assert!(!w.monitors.is_empty());
        screen.step(&format!("{}  1", l("监听中")), |ui| w.show(ui, &p, &rt))?;
        screen.step("^@mqtt-pause", |ui| w.show(ui, &p, &rt))?;
        assert!(w.monitors.is_empty(), "{driver} menu");
    }
    Ok(())
}
