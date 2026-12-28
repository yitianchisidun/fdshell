//! Reconstruct Kafka records only on explicit request. Regular drafts and
//! read filters never borrow the replay key, headers, partition or payload.
use super::*;
use crate::queue::{KafkaFields, KafkaHeader};

pub(super) enum Intent {
    None,
    Close,
    Publish,
}
pub(super) struct Draft {
    pub target: String,
    partition: u32,
    origin: i64,
    key: Option<String>,
    binary_key: bool,
    headers: Vec<(bool, KafkaHeader)>,
    body: String,
    binary: bool,
}

fn printable(bytes: &[u8], multiline: bool) -> Option<&str> {
    std::str::from_utf8(bytes).ok().filter(|v| {
        !v.chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\t')))
    })
}

fn display(encoded: Option<&str>) -> String {
    match encoded {
        None => "NULL".into(),
        Some("") => "\"\"".into(),
        Some(value) => STANDARD
            .decode(value)
            .ok()
            .and_then(|b| printable(&b, false).map(str::to_owned))
            .unwrap_or_else(|| format!("Base64  {value}")),
    }
}

fn header(ui: &mut Ui, h: &KafkaHeader, selected: Option<&mut bool>) {
    let name = display(Some(&h.name));
    let value = display(h.value.as_deref());
    let gap = ui.spacing().item_spacing.x;
    let w = (ui.available_width() - theme::ICON_BUTTON - gap).max(50.);
    let size = vec2(w, theme::ICON_BUTTON);
    let (r, inset) = if let Some(on) = selected {
        (theme::check_slot(ui, on, &name, size).rect, 24.)
    } else {
        (ui.allocate_exact_size(size, egui::Sense::hover()).0, 0.)
    };
    let start = r.left() + inset;
    let width = (w - inset - gap).max(0.);
    let left = (width * 0.38).round();
    for (label, x, width) in [
        (name, start, left),
        (value, start + left + gap, width - left),
    ] {
        let visible = &label[..label.floor_char_boundary(2048)];
        let text = egui::WidgetText::from(RichText::new(visible).monospace()).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            width,
            egui::TextStyle::Monospace,
        );
        let pos = egui::pos2(x, r.center().y - text.size().y * 0.5);
        ui.painter().galley(pos, text, theme::colors(ui).ink);
    }
    if icon(ui, "copy", "复制") {
        let raw = h.value.as_deref();
        let value = raw
            .and_then(|v| STANDARD.decode(v).ok())
            .and_then(|b| printable(&b, false).map(str::to_owned))
            .unwrap_or_else(|| raw.unwrap_or("NULL").to_owned());
        ui.ctx().copy_text(value);
    }
}

pub(super) fn inspect(ui: &mut Ui, packet: &Packet, body: &[u8], writable: bool) -> Option<Draft> {
    let key = display(packet.fields.key.as_deref());
    if let Some(value) = key.strip_prefix("Base64  ")
        && packet.fields.key.as_deref() == Some(value)
    {
        details::value(ui, "Key · Base64", value);
    } else {
        details::value(ui, "Key", &key);
    }
    if packet.null_body {
        details::value(ui, "Value", "NULL");
    }
    ui.separator();
    ui.strong(format!("Headers  ·  {}", packet.fields.headers.len()));
    egui::ScrollArea::vertical()
        .max_height(200.)
        .id_salt("peek-headers")
        .show_rows(ui, 28., packet.fields.headers.len(), |ui, range| {
            for index in range {
                ui.horizontal(|ui| header(ui, &packet.fields.headers[index], None));
            }
        });
    if writable {
        ui.separator();
        if body.is_empty() || body.len() > PAYLOAD_BYTES || packet.partition < 0 {
            ui.caption(l("空消息或超限消息不能复现。"));
        } else if secondary(ui, l("以此新建草稿")) {
            ui.close();
            return Draft::new(packet, body);
        }
    }
    None
}

impl Draft {
    fn new(packet: &Packet, body: &[u8]) -> Option<Self> {
        if body.is_empty() || body.len() > PAYLOAD_BYTES || packet.target.is_empty() {
            return None;
        }
        let partition = packet.partition.try_into().ok()?;
        let mut binary_key = false;
        let key = match packet.fields.key.as_ref() {
            Some(encoded) => {
                let bytes = STANDARD.decode(encoded).ok()?;
                Some(if let Some(s) = printable(&bytes, false) {
                    s.into()
                } else {
                    binary_key = true;
                    encoded.clone()
                })
            }
            None => None,
        };
        let text = printable(body, true);
        Some(Self {
            target: packet.target.clone(),
            partition,
            origin: packet.offset,
            key,
            binary_key,
            headers: packet
                .fields
                .headers
                .iter()
                .cloned()
                .map(|h| (false, h))
                .collect(),
            body: text.map_or_else(|| STANDARD.encode(body), str::to_owned),
            binary: text.is_none(),
        })
    }
    pub fn request(&self) -> Option<Request> {
        if self.binary {
            let bytes = STANDARD.decode(&self.body).ok()?;
            if bytes.len() > PAYLOAD_BYTES || bytes.iter().all(u8::is_ascii_whitespace) {
                return None;
            }
        } else if self.body.len() > PAYLOAD_BYTES || self.body.trim().is_empty() {
            return None;
        }
        let key = match &self.key {
            Some(value) if self.binary_key => {
                STANDARD.decode(value).ok()?;
                Some(value.clone())
            }
            Some(value) => Some(STANDARD.encode(value)),
            None => None,
        };
        Some(Request {
            op: "publish".into(),
            target: self.target.clone(),
            partition: self.partition,
            limit: 1,
            payload: self.body.clone(),
            binary: self.binary,
            kafka: Some(KafkaFields {
                key,
                headers: self
                    .headers
                    .iter()
                    .filter(|(yes, _)| *yes)
                    .map(|(_, h)| h.clone())
                    .collect(),
            }),
            ..Default::default()
        })
    }
    pub fn editor(&mut self, ui: &mut Ui, height: f32) -> Intent {
        let mut intent = Intent::None;
        ui.spacing_mut().interact_size.y = theme::CONTROL;
        let top = ui.next_widget_position().y;
        let count = self.headers.iter().filter(|(yes, _)| *yes).count();
        let title = format!("Headers  {count}/{}", self.headers.len());
        let role = Role::SubtleIcon("mqtt-options");
        let gap = ui.spacing().item_spacing.x;
        let measure = |s: &str| {
            ui.painter()
                .layout_no_wrap(
                    s.into(),
                    egui::FontId::proportional(theme::BODY),
                    theme::colors(ui).ink,
                )
                .size()
                .x
        };
        let header_width = crate::ui::controls::action_width(ui, &title, role);
        let publish_width = crate::ui::controls::action_width(ui, l("发布"), Role::Primary);
        let actions = header_width + publish_width + theme::ICON_BUTTON + gap * 2.;
        let number_width = (measure(&self.partition.to_string())
            + 2. * ui.spacing().button_padding.x)
            .max(ui.spacing().interact_size.x)
            .ceil();
        let partition_width = measure(l("分区")) + number_width + gap;
        let full = ui.available_width();
        let captions = if self.binary {
            "Value · Base64"
        } else {
            "Value · UTF-8"
        };
        let key_caption = if self.binary_key {
            "Key · Base64"
        } else if self.key.is_none() {
            "Key"
        } else {
            "Key · UTF-8"
        };
        let label_width = measure("Value · Base64").max(measure(key_caption)).ceil() + 2.;
        let inline = full >= actions + partition_width + measure(l("复现草稿")) + gap * 4. + 88.;
        ui.horizontal_wrapped(|ui| {
            ui.strong(l("复现草稿"))
                .on_hover_text(format!("{} · {}", l("位点"), self.origin));
            let reserve = if inline {
                actions + partition_width + gap * 2.
            } else {
                0.
            };
            let w = (ui.available_rect_before_wrap().width() - reserve - 2.)
                .floor()
                .max(32.);
            ui.allocate_ui(vec2(w, theme::CONTROL), |ui| {
                ui.set_width(w);
                ui.add(egui::Label::new(RichText::new(&self.target).monospace()).truncate())
                    .on_hover_text(&self.target);
            });
            ui.allocate_ui_with_layout(
                vec2(partition_width, theme::CONTROL),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.label(l("分区"));
                    ui.add_sized(
                        vec2(number_width, theme::CONTROL),
                        theme::number(
                            egui::DragValue::new(&mut self.partition).range(0..=i32::MAX as u32),
                        ),
                    );
                },
            );
            let room = ui.available_rect_before_wrap().width();
            if !inline && room > actions + gap {
                ui.add_space(room - actions - 2.);
            }
            let anchor = action(ui, &title, role);
            panels::panel(&anchor, ui, l("选择消息头"), 418., |ui| {
                ui.caption(l("只携带勾选的消息头，请核对追踪和身份信息。"));
                egui::ScrollArea::vertical()
                    .max_height(210.)
                    .id_salt("carry-headers")
                    .show_rows(ui, 28., self.headers.len(), |ui, range| {
                        for i in range {
                            let (enabled, h) = &mut self.headers[i];
                            ui.push_id(i, |ui| {
                                ui.horizontal(|ui| {
                                    header(ui, h, Some(enabled));
                                })
                            });
                        }
                    });
            });
            if primary_action(ui, l("发布"), !self.body.trim().is_empty()) {
                intent = Intent::Publish;
            }
            if icon(ui, "dismiss", "关闭复现草稿") {
                intent = Intent::Close;
            }
        });
        let code_limit = PAYLOAD_BYTES.div_ceil(3) * 4;
        let row = |ui: &mut Ui, label: &str| {
            ui.allocate_ui_with_layout(
                vec2(label_width, theme::CONTROL),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_width(label_width);
                    ui.label(label);
                },
            );
        };
        control_row(ui, |ui| {
            row(ui, key_caption);
            if let Some(key) = &mut self.key {
                ui.add_sized(
                    vec2(ui.available_width(), theme::CONTROL),
                    theme::entry(
                        theme::line_edit(key)
                            .font(egui::TextStyle::Monospace)
                            .margin(egui::Margin::symmetric(9, 0))
                            .char_limit(code_limit + 1)
                            .hint_text("\"\""),
                    ),
                );
            } else {
                ui.caption("NULL");
            }
        });
        let remaining = (height - (ui.next_widget_position().y - top) - 2.).max(54.);
        ui.allocate_ui_with_layout(
            vec2(full, remaining),
            egui::Layout::left_to_right(egui::Align::Min),
            |ui| {
                row(ui, captions);
                ui.add_sized(
                    vec2(ui.available_width(), remaining),
                    payload_edit(ui, &mut self.body, code_limit),
                );
            },
        );
        intent
    }
}

#[test]
fn replay_keeps_route_and_auth_separate() -> Result<(), Box<dyn std::error::Error>> {
    let mut w = Workspace::default();
    w.request.op = "kafka".into();
    w.request.target = "test".into();
    w.request.payload = "existing".into();
    let packet = Packet {
        target: "test".into(),
        partition: 2,
        offset: 18,
        null_body: false,
        fields: KafkaFields {
            key: Some(String::new()),
            headers: vec![KafkaHeader {
                name: "eA==".into(),
                value: None,
            }],
        },
    };
    assert!(Draft::new(&packet, b"").is_none());
    let mut d = Draft::new(&packet, b"changed").ok_or("no draft")?;
    let request = d.request().ok_or("invalid")?;
    assert_eq!(request.partition, 2);
    let metadata = request.kafka.ok_or("metadata")?;
    assert_eq!(metadata.key.as_deref(), Some(""));
    assert!(metadata.headers.is_empty());
    d.headers[0].0 = true;
    assert!(d.request().ok_or("request")?.kafka == Some(packet.fields));
    w.replay = Some(Box::new(d));
    assert!(!w.switch("other".into()));
    assert_eq!(w.request.payload, "existing");
    let rt = Runtime::new()?;
    let ctx = crate::ui::ops_lab::scene();
    let mut p = Profile::new("kafka");
    p.protect = true;
    crate::ui::ops_lab::frame(&ctx, vec![], |ui| w.start(ui, &p, &rt, "publish"));
    assert!(w.pending.is_none());
    w.replay = None;
    assert!(w.switch("other".into()));
    assert!(w.request.kafka.is_none() && !w.request.binary);
    assert!(w.switch("test".into()));
    assert_eq!(w.request.payload, "existing");
    Ok(())
}

#[test]
#[ignore = "Loopback Kafka lab only. Uses a dedicated test topic."]
fn kafka_draft_roundtrip() -> crate::ui::ops_lab::TestResult {
    use crate::ui::ops_lab::{click, frame, scene};
    let mut p = Profile::new("kafka");
    p.name = "replay-loopback".into();
    p.host = "127.0.0.1".into();
    p.port = 19092;
    p.tls = false;
    p.protect = false;
    let rt = Runtime::new()?;
    let run = |q: &Request| rt.block_on(queue::run(&p, "", q));
    let target = "fdshell-replay-lab";
    let command = |op: &str| Request {
        target: target.into(),
        op: op.into(),
        limit: 20,
        ..Default::default()
    };
    if !run(&command("list"))?.iter().any(|i| i.name == target) {
        run(&Request {
            partition: 1,
            ..command("create")
        })?;
    }
    let fields = KafkaFields {
        key: Some(STANDARD.encode([255, 0, 42])),
        headers: [
            None,
            Some(vec![]),
            Some(vec![0, 255]),
            Some(b"private-test".to_vec()),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, value)| KafkaHeader {
            name: STANDARD.encode(if i == 3 { "trace-id" } else { "x-tag" }),
            value: value.map(|b| STANDARD.encode(b)),
        })
        .collect(),
    };
    let payload = STANDARD.encode([255, 0, 10, 1]);
    let initial = Request {
        kafka: Some(fields.clone()),
        binary: true,
        payload: payload.clone(),
        ..command("publish")
    };
    let offset = run(&initial)?[0].offset;
    let read = || {
        run(&Request {
            offset,
            ..command("read")
        })
    };
    let end = || -> Result<i64, &'static str> {
        run(&command("detail"))?[0]
            .metrics
            .and_then(|m| m.end)
            .ok_or("no offset")
    };
    let item = read()?.remove(0);
    assert!(item.kafka.as_ref() == Some(&fields));
    assert!(!serde_json::to_string(&item)?.contains("Kafka"));
    let mut w = Workspace {
        started: true,
        request: Request {
            payload: "preserved".into(),
            ..command("kafka")
        },
        ..Default::default()
    };
    w.append(item, false);
    w.history.select(1, 0);
    let ctx = scene();
    let preview = |w: &mut Workspace, name: &str, panel: &str| -> crate::ui::ops_lab::TestResult {
        if let Some(dir) = std::env::var_os("FDSHELL_PICKER_PREVIEW") {
            let path = std::path::PathBuf::from(dir).join(format!("replay-{name}.png"));
            let ctx = scene();
            ctx.set_theme(egui::Theme::Light);
            crate::ui::theme::glass::set_enabled(&ctx, true);
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("queue-panel"), l(panel).to_owned()));
            let mut cap = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
            for i in 0..18 {
                let out = frame(&ctx, vec![], |ui| w.show(ui, &p, &rt));
                cap.push(&ctx, &out, (i == 17).then_some(path.as_path()))?;
            }
        }
        Ok(())
    };
    click(&ctx, l("主题与正文"), |ui| w.show(ui, &p, &rt))?;
    click(&ctx, l("消息头名称"), |ui| w.show(ui, &p, &rt))?;
    w.history.search = "trace-id".into();
    assert_eq!(w.history.counts(), [1, 0]);
    preview(&mut w, "search", "")?;
    // Scope two levels of search to the same record. Neither may publish.
    let key = |key, modifiers| egui::Event::Key {
        key,
        modifiers,
        physical_key: None,
        pressed: true,
        repeat: false,
    };
    for events in [
        vec![key(egui::Key::F, egui::Modifiers::COMMAND)],
        vec![],
        vec![egui::Event::Text("0A".into())],
        vec![],
    ] {
        frame(&ctx, events, |ui| w.show(ui, &p, &rt));
    }
    assert!(w.history.find.as_ref().is_some_and(|f| f.hits.len == 1));
    preview(&mut w, "body", "")?;
    frame(
        &ctx,
        vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        |ui| w.show(ui, &p, &rt),
    );
    assert!(w.history.find.is_none());
    assert_eq!(w.history.search, "trace-id");
    assert_eq!(w.request.payload, "preserved");
    assert_eq!(end()?, offset + 1);
    w.history.search.clear();
    click(&ctx, l("消息头名称"), |ui| w.show(ui, &p, &rt))?;
    click(&ctx, l("主题与正文"), |ui| w.show(ui, &p, &rt))?;
    preview(&mut w, "details", "消息详情")?;
    let create = |w: &mut Workspace| -> crate::ui::ops_lab::TestResult {
        let r = w.history.current().ok_or("selected")?;
        let mut draft = None;
        let packet = r.packet.as_ref().ok_or("packet")?;
        click(&ctx, l("以此新建草稿"), |ui| {
            ui.set_width(420.);
            if let Some(value) = inspect(ui, packet, &r.msg.body, true) {
                draft = Some(value);
            }
        })?;
        w.replay = Some(Box::new(draft.ok_or("create draft")?));
        w.compose = true;
        Ok(())
    };
    create(&mut w)?;
    assert_eq!(end()?, offset + 1);
    w.replay = None;
    assert_eq!(end()?, offset + 1);
    create(&mut w)?;
    let draft = w.replay.as_mut().ok_or("replay")?;
    assert!(draft.headers.iter().all(|(enabled, _)| !enabled));
    for (selected, _) in &mut draft.headers[..3] {
        *selected = true;
    }
    let ctx = scene();
    preview(&mut w, "headers", "选择消息头")?;
    preview(&mut w, "editor", "")?;
    for _ in 0..3 {
        frame(&ctx, vec![], |ui| w.show(ui, &p, &rt));
    }
    click(&ctx, l("发布"), |ui| w.show(ui, &p, &rt))?;
    rt.block_on(&mut w.pending.as_mut().ok_or("send")?.task)?;
    frame(&ctx, vec![], |ui| w.show(ui, &p, &rt));
    assert!(w.error.is_empty(), "{}", w.error);
    assert_eq!(w.request.payload, "preserved");
    assert_eq!(end()?, offset + 2);
    let sent = read()?.remove(1);
    assert_eq!(sent.body, Some(payload));
    let mut expected = fields;
    expected.headers.truncate(3);
    assert!(sent.kafka == Some(expected));
    eprintln!(
        "Offsets {offset}..{}: create +0, cancel +0, explicit publish +1; binary key/body and three headers matched",
        offset + 1
    );
    Ok(())
}

#[test]
fn replay_editor_frames() -> crate::ui::ops_lab::TestResult {
    let Some(dir) = std::env::var_os("FDSHELL_PICKER_PREVIEW") else {
        return Ok(());
    };
    let root = std::path::PathBuf::from(dir);
    let packet = Packet {
        target: "fdshell-replay-lab".into(),
        partition: 0,
        offset: 1,
        null_body: false,
        fields: KafkaFields {
            key: Some("/wAq".into()),
            headers: ["trace-id", "type", "type", "encoding"]
                .into_iter()
                .map(|n| KafkaHeader {
                    name: STANDARD.encode(n),
                    value: Some(STANDARD.encode("private-test")),
                })
                .collect(),
        },
    };
    let rt = Runtime::new()?;
    for (width, mode, scheme, glass) in [
        (930., "wide", egui::Theme::Light, true),
        (376., "narrow", egui::Theme::Dark, true),
        (570., "medium", egui::Theme::Light, false),
    ] {
        let ctx = crate::ui::ops_lab::scene();
        ctx.set_theme(scheme);
        theme::reduce_motion(&ctx, true);
        theme::glass::set_enabled(&ctx, glass);
        let mut d = Draft::new(&packet, &[255, 0, 10, 1]).ok_or("draft")?;
        for h in &mut d.headers[1..] {
            h.0 = true;
        }
        let mut cap = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
        for i in 0..10 {
            if i == 4 {
                ctx.data_mut(|d| {
                    d.insert_temp(egui::Id::new("queue-panel"), l("选择消息头").to_owned())
                });
            }
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width, 480.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.add_space(244.);
                        ui.separator();
                        d.editor(ui, 204.);
                    });
                },
            );
            let path = root.join(format!("draft-{mode}-{i}.png"));
            cap.push(&ctx, &out, ([3, 9].contains(&i)).then_some(path.as_path()))?;
            if i == 3 {
                let text = |label: &str| {
                    out.shapes.iter().find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            Some((t.pos, t.galley.size()))
                        }
                        _ => None,
                    })
                };
                let (k, ks) = text("/wAq").ok_or("no key")?;
                let (v, vs) = text("/wAKAQ==").ok_or("no payload")?;
                let (a, ahs) = text("Key · Base64").ok_or("key label")?;
                let (b, bhs) = text("Value · Base64").ok_or("body label")?;
                eprintln!("{mode}: {k:?} {v:?}, {a:?} {b:?}, heights {ks:?} {vs:?}");
                assert!((k.x - v.x).abs() <= 1. && (ks.y - vs.y).abs() <= 1.);
                assert!((a.y + ahs.y / 2. - k.y - ks.y / 2.).abs() <= 1.);
                assert!((b.y + bhs.y / 2. - v.y - vs.y / 2.).abs() <= 1.);
                assert!(text(l("发布")).is_some_and(|(pos, size)| pos.x + size.x < width));
            }
        }
    }
    Ok(())
}

#[test]
fn header_row_keeps_copy_separate_from_selection() -> crate::ui::ops_lab::TestResult {
    let ctx = crate::ui::ops_lab::scene();
    let h = KafkaHeader {
        name: STANDARD.encode("trace-id"),
        value: Some(STANDARD.encode("demo")),
    };
    let mut enabled = false;
    let copy_position = std::cell::Cell::new(egui::Pos2::ZERO);
    let selected = std::cell::Cell::new(false);
    let mut paint = |ui: &mut Ui| {
        ui.allocate_ui_with_layout(
            vec2(418., theme::ICON_BUTTON),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                header(ui, &h, Some(&mut enabled));
                selected.set(enabled);
                copy_position
                    .set(ui.min_rect().right_center() - vec2(theme::ICON_BUTTON * 0.5, 0.));
            },
        );
    };
    crate::ui::ops_lab::click(&ctx, "trace-id", &mut paint)?;
    let mut copied = false;
    assert!(selected.get(), "activate by name");
    let pos = copy_position.get();
    crate::ui::ops_lab::frame(&ctx, vec![egui::Event::PointerMoved(pos)], &mut paint);
    for pressed in [true, false] {
        let out = crate::ui::ops_lab::frame(
            &ctx,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
            &mut paint,
        );
        copied |= out
            .platform_output
            .commands
            .iter()
            .any(|o| matches!(o,egui::OutputCommand::CopyText(txt) if txt=="demo"));
    }
    assert!(enabled, "row selection");
    assert!(copied, "copy output");
    Ok(())
}
