use super::*;
impl Studio {
    pub fn open_apps(&mut self, ui: &Ui, p: &Profile, rt: &Runtime) {
        self.active = true;
        self.discard = false;
        self.dirty = false;
        self.apps = true;
        self.pending = None;
        self.plan = None;
        let p = p.clone();
        self.start(ui, rt, "刷新", async move {
            request(&p, "apps", "", "", 0).await.map(Reply::Apps)
        });
    }
    pub(super) fn app_list(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime) {
        if let Some((name, op, ids)) = &self.pending {
            let op = op.clone();
            let ids = ids.clone();
            let name = name.clone();
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("{}  ·  {}  ·  {}", name, label(&op), ids.len()));
                if secondary(ui, l("取消")) {
                    self.pending = None;
                }
                if !p.protect && primary(ui, l("确认")) {
                    self.pending = None;
                    let p = p.clone();
                    self.start(ui, rt, "应用", async move {
                        for id in ids {
                            request(&p, &op, &id, "", 0).await?;
                        }
                        request(&p, "apps", "", "", 0).await.map(Reply::Apps)
                    });
                }
            });
            return;
        }
        search_box(ui, &mut self.search, l("搜索应用"), "", theme::CONTROL);
        let mut groups = std::collections::BTreeMap::<String, Vec<(&Item, Value)>>::new();
        for row in &self.rows {
            let data = metadata(row);
            let name = data["project"].as_str().unwrap_or_default();
            groups.entry(name.to_owned()).or_default().push((row, data));
        }
        let term = self.search.trim().to_lowercase();
        let mut found = false;
        for (project, rows) in groups {
            let name = if project.is_empty() {
                l("独立容器")
            } else {
                &project
            };
            if !name.to_lowercase().contains(&term)
                && !rows.iter().any(|(r, data)| {
                    r.name.to_lowercase().contains(&term)
                        || r.info.to_lowercase().contains(&term)
                        || data["service"]
                            .as_str()
                            .is_some_and(|s| s.to_lowercase().contains(&term))
                })
            {
                continue;
            }
            found = true;
            let live = rows
                .iter()
                .filter(|(r, data)| review::ready(r, data["status"].as_str().unwrap_or_default()))
                .count();
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                glyph(ui, "workspace", 18.);
                ui.strong(name);
                let color = if live == rows.len() {
                    theme::colors(ui).success
                } else {
                    theme::colors(ui).warn
                };
                ui.colored_label(color, format!("{live} / {}", rows.len()));
                if p.protect || project.is_empty() {
                    return;
                }
                for op in ["start", "stop"] {
                    let ids = rows
                        .iter()
                        .filter(|(r, _)| {
                            if op == "start" {
                                matches!(r.kind.as_str(), "created" | "exited")
                            } else {
                                r.kind == "running"
                            }
                        })
                        .map(|(r, _)| r.key.clone())
                        .collect::<Vec<_>>();
                    if !ids.is_empty() && secondary(ui, label(op)) {
                        self.pending = Some((project.clone(), op.into(), ids));
                    }
                }
                if let Some(list) = self.history.get(&project) {
                    for (i, draft) in list.iter().enumerate() {
                        if secondary(
                            ui,
                            if i == 0 {
                                l("编辑配置")
                            } else {
                                l("上次配置")
                            },
                        ) {
                            self.draft = draft.clone();
                            self.apps = false;
                            self.section = if draft.manual { 3 } else { 0 };
                            self.message = "";
                            self.dirty = false;
                            self.error = "";
                        }
                    }
                    if let Some(current) = list
                        .first()
                        .filter(|d| !d.manual && !d.spec.driver.is_empty())
                        && live > 0
                    {
                        let forwarded = self.forwarded.entry(project.clone()).or_default();
                        if p.tls {
                            ui.caption(l("已转发的本机端口"));
                            ui.add_sized(
                                vec2(86., theme::CONTROL),
                                crate::ui::theme::entry(
                                    TextEdit::singleline(forwarded)
                                        .hint_text("1–65535")
                                        .vertical_align(Align::Center),
                                ),
                            );
                        }
                        if let Some(profile) = current.spec.connection(p, forwarded) {
                            if secondary(ui, l("新建连接")) {
                                self.connect = Some(profile);
                            }
                        } else if p.tls {
                            ui.caption(l("端口绑定在引擎主机的回环地址。"));
                        }
                    }
                }
            });
            for (r, data) in rows {
                ui.horizontal_wrapped(|ui| {
                    if ui.link(&r.name).clicked() {
                        self.inspect = Some(r.key.clone());
                        self.active = false;
                    }
                    let state = data["status"].as_str().unwrap_or(&r.kind);
                    ui.colored_label(
                        if review::ready(r, state) {
                            theme::colors(ui).success
                        } else if state.contains("(unhealthy)") || r.kind == "dead" {
                            theme::colors(ui).failure
                        } else if r.kind == "running" || r.kind == "restarting" {
                            theme::colors(ui).warn
                        } else {
                            theme::colors(ui).muted
                        },
                        state,
                    );
                    ui.monospace(&r.info);
                    for port in data["ports"].as_array().into_iter().flatten() {
                        if port["PublicPort"].as_u64().is_some_and(|n| n > 0) {
                            ui.caption(format!(
                                "{}:{} → {}",
                                port["IP"].as_str().unwrap_or_default(),
                                port["PublicPort"],
                                port["PrivatePort"]
                            ));
                        }
                    }
                });
            }
        }
        if !found {
            ui.caption(l("暂无匹配结果"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    #[test]
    fn application_search_respects_services_health_and_clicks()
    -> Result<(), Box<dyn std::error::Error>> {
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let p = Profile::new("docker");
        for (width, scale, theme) in [
            (420., 1.5, egui::Theme::Dark),
            (900., 1., egui::Theme::Light),
        ] {
            let ctx = egui::Context::default();
            ctx.set_fonts(crate::desktop_fonts());
            crate::ui::theme::install(&ctx);
            ctx.set_theme(theme);
            ctx.set_pixels_per_point(scale);
            let mut studio = Studio {
                rows: vec![Item {
                    name: "order-test".into(),
                    key: "id-1".into(),
                    kind: "running".into(),
                    body: Some(base64::engine::general_purpose::STANDARD.encode(
                        serde_json::json!({"project":"demo","service":"backend","status":"Up (unhealthy)"}).to_string()
                    )),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let draw = |studio: &mut Studio, events| {
                ctx.run(
                    egui::RawInput {
                        events,
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, 330.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| studio.app_list(ui, &p, &rt));
                    },
                )
            };
            let locate = |frame: &egui::FullOutput, text: &str| {
                frame.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        Some(t.pos + t.galley.size() / 2.)
                    }
                    _ => None,
                })
            };
            studio.search = "none".into();
            draw(&mut studio, vec![]);
            assert!(locate(&draw(&mut studio, vec![]), l("暂无匹配结果")).is_some());
            studio.search = "BACKEND".into();
            let frame = draw(&mut studio, vec![]);
            assert!(locate(&frame, "0 / 1").is_some());
            let pos = locate(&frame, "order-test").ok_or("container link")?;
            let event = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            draw(
                &mut studio,
                vec![egui::Event::PointerMoved(pos), event(true)],
            );
            draw(&mut studio, vec![event(false)]);
            assert_eq!(studio.inspect.as_deref(), Some("id-1"));
        }
        Ok(())
    }
}
