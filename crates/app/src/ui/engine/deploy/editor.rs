use super::*;
const KEEP: &str = "配置包含额外字段，已保留完整 YAML。";

#[test]
fn form_preserves_compose_resource_limits_and_literal_dollars() -> Result<(), &'static str> {
    let model = serde_json::json!({"services":{"probe":{
        "image":"lab/busybox:latest","restart":"unless-stopped","cpus":0.5,
        "mem_limit":"128m","environment":{"EXAMPLE":"price$$1"},
        "command":["echo","$$HOME"]
    }}});
    let form = Spec::default().import(&model)?;
    assert_eq!(form.cpu, "0.5");
    assert_eq!(form.ram, "128");
    assert_eq!(&*form.env, "EXAMPLE=price$1\n");
    let doc = form.render()?;
    assert!(doc.contains("price$$1") && doc.contains("$$HOME") && !doc.contains("$$$$"));
    Ok(())
}
fn entry(ui: &mut Ui, label: &str, val: &mut String, hint: &str) -> bool {
    ui.label(l(label));
    ui.add_sized(
        vec2(ui.available_width(), theme::CONTROL),
        crate::ui::theme::entry(
            TextEdit::singleline(val)
                .hint_text(hint)
                .vertical_align(Align::Center)
                .margin(Margin::symmetric(9, 0)),
        ),
    )
    .changed()
}
fn multiline(ui: &mut Ui, s: &mut String, hint: &str, rows: usize) -> bool {
    crate::ui::form_lines(
        ui,
        TextEdit::multiline(s)
            .font(egui::TextStyle::Monospace)
            .hint_text(hint),
        rows,
    )
    .changed()
}
fn fields(ui: &mut Ui, mut f: impl FnMut(&mut Ui, usize)) {
    if ui.available_width() > 540. {
        ui.columns(2, |cols| {
            for (i, c) in cols.iter_mut().enumerate() {
                f(c, i);
            }
        });
    } else {
        f(ui, 0);
        f(ui, 1);
    }
}
fn random_password() -> Option<String> {
    let mut data = [0u8; 18];
    getrandom::fill(&mut data).ok()?;
    use base64::Engine;
    Some(format!(
        "Fd9-{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
    ))
}
impl Studio {
    pub(super) fn edit(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime) {
        let draft = &mut self.draft;
        let spec = &mut draft.spec;
        let dirty = &mut self.dirty;
        fields(ui, |ui, i| {
            if i == 0 {
                *dirty |= entry(ui, "项目名称", &mut draft.project, "demo");
            } else {
                ui.label(l("拉取策略"));
                let old = draft.policy;
                theme::segments(
                    ui,
                    &mut draft.policy,
                    &[l("缺失时拉取"), l("仅本地镜像"), l("始终拉取")],
                );
                *dirty |= old != draft.policy;
            }
        });
        let tabs = [l("基础配置"), l("网络与存储"), l("高级"), "Compose YAML"];
        let mut next = self.section;
        theme::segments(ui, &mut next, &tabs);
        if next != self.section {
            self.error = "";
            self.message = "";
            if draft.manual && next != 3 {
                let mut cmd = Command::new("composeRender", &draft.project);
                cmd.payload = draft.raw.to_string();
                let p = p.clone();
                self.start(ui, rt, "检查配置", async move {
                    let rows = run(&p, &p.password()?, &cmd).await?;
                    let model = metadata(rows.first().ok_or(KEEP)?);
                    let form = Spec::default().import(&model)?;
                    cmd.payload = form.render()?;
                    let rows = run(&p, &p.password()?, &cmd).await?;
                    if metadata(rows.first().ok_or(KEEP)?) != model {
                        return Err(KEEP);
                    }
                    Ok(Reply::Model(model, next))
                });
                return;
            }
            if next == 3 {
                self.previous = None;
                draft.raw = Zeroizing::new(spec.render().unwrap_or_default());
            }
            self.section = next;
        }
        ui.add_space(4.);
        match self.section {
            0 => {
                if entry(ui, "镜像地址", &mut spec.image, "nginx:stable") {
                    *dirty = true;
                    spec.secret = Zeroizing::default();
                }
                let new = Spec::new(&spec.image);
                if (new.driver != spec.driver
                    || new.password_var != spec.password_var
                    || new.needs_path != spec.needs_path
                    || new.port != spec.port
                    || new.mount != spec.mount
                    || spec.name.is_empty())
                    && secondary(ui, l("套用镜像默认配置"))
                {
                    if draft.project.is_empty() {
                        draft.project = new.name.clone();
                    }
                    *spec = new;
                    *dirty = true;
                }
                *dirty |= entry(ui, "服务名称", &mut spec.name, "web");
                if !spec.password_var.is_empty() {
                    fields(ui, |ui, i| {
                        if i == 0 {
                            ui.horizontal(|ui| {
                                ui.label(l("用户名"));
                            });
                            ui.add_enabled_ui(spec.driver != "mysql", |ui| {
                                *dirty |= ui
                                    .add_sized(
                                        vec2(ui.available_width(), theme::CONTROL),
                                        crate::ui::theme::entry(
                                            TextEdit::singleline(&mut spec.user)
                                                .margin(Margin::symmetric(9, 0))
                                                .vertical_align(Align::Center),
                                        ),
                                    )
                                    .changed();
                            });
                        } else {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().interact_size.y = 16.;
                                ui.label(l("密码"));
                                if ui.link(l("自动生成")).clicked()
                                    && let Some(s) = random_password()
                                {
                                    spec.secret = Zeroizing::new(s);
                                    *dirty = true;
                                }
                            });
                            *dirty |= crate::ui::check::password(ui, &mut spec.secret, l("必填"));
                        }
                    });
                    if matches!(spec.driver, "mysql" | "postgres") {
                        *dirty |= entry(ui, "初始数据库", &mut spec.db, l("可选"));
                    }
                }
                if spec.needs_path {
                    ui.colored_label(theme::colors(ui).warn, l("请核对版本并填写数据目录"));
                }
                ui.label(l("重启策略"));
                let before = spec.restart;
                theme::segments(
                    ui,
                    &mut spec.restart,
                    &[l("关闭"), l("手动停止除外"), l("失败时"), l("始终")],
                );
                *dirty |= before != spec.restart;
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.caption(l("目标"));
                    ui.monospace(p.target());
                    if !spec.host.is_empty() {
                        ui.monospace(format!("127.0.0.1:{} → {}", spec.host, spec.port));
                    }
                    if !spec.mount.is_empty() {
                        ui.monospace(format!("{} → {}", spec.volume, spec.mount));
                    }
                });
            }
            1 => {
                fields(ui, |ui, i| {
                    if i == 0 {
                        *dirty |= entry(ui, "引擎本机端口", &mut spec.host, "8080");
                    } else {
                        *dirty |= entry(ui, "容器端口", &mut spec.port, "80");
                    }
                });
                ui.label(l("其他端口"));
                *dirty |= multiline(ui, &mut spec.extra, "15672:15672", 2);
                fields(ui, |ui, i| {
                    if i == 0 {
                        *dirty |= entry(ui, "项目数据卷", &mut spec.volume, "data");
                    } else {
                        *dirty |= entry(ui, "容器目录", &mut spec.mount, "/data");
                    }
                });
                *dirty |= entry(ui, "已有网络", &mut spec.network, l("默认网络"));
                if p.tls {
                    ui.caption(l("端口绑定在引擎主机的回环地址。"));
                }
            }
            2 => {
                fields(ui, |ui, i| {
                    if i == 0 {
                        *dirty |= entry(ui, "CPU", &mut spec.cpu, "0.5");
                    } else {
                        *dirty |= entry(ui, "内存 MiB", &mut spec.ram, "512");
                    }
                });
                *dirty |= entry(ui, "启动参数", &mut spec.args, l("可选"));
                ui.label(l("环境变量"));
                *dirty |= multiline(ui, &mut spec.env, "KEY=value", 6);
                ui.caption(l("自填环境变量会写入模板。"));
            }
            _ => {
                let mut save = None;
                ui.horizontal_wrapped(|ui| {
                    if self.previous.is_some()
                        && secondary(ui, l("撤销导入"))
                        && let Some((raw, manual)) = self.previous.take()
                    {
                        draft.raw = raw;
                        draft.manual = manual;
                        *dirty = true;
                    }
                    if secondary(ui, l("导入文件")) {
                        save = Some(false);
                    }
                    if !draft.raw.is_empty() && secondary(ui, l("导出模板")) {
                        save = Some(true);
                    }
                    if icon_button(ui, "copy", l("复制"), vec2(28., 28.)).clicked() {
                        ui.ctx().copy_text(draft.raw.to_string());
                    }
                });
                if let Some(save) = save {
                    match if save {
                        Pick::Export("yaml")
                    } else {
                        Pick::DockerFile
                    }
                    .open(ui.ctx().clone())
                    {
                        Ok(rx) => self.choice = Some((rx, save)),
                        Err(e) => self.error = e,
                    }
                }
                crate::ui::theme::disclosure("GitHub").show(ui, |ui| {
                    entry(
                        ui,
                        "公开文件",
                        &mut self.url,
                        "https://github.com/owner/repo/blob/main/compose.yaml",
                    );
                });
                if !self.url.is_empty() && secondary(ui, l("读取到编辑器")) {
                    let url = self.url.clone();
                    self.start(ui, rt, "GitHub", async move {
                        review::github(url).await.map(Reply::Source)
                    });
                    return;
                }
                ui.caption(l("仅使用可信配置。导入会替换编辑区，导出会包含手填内容。"));
                if multiline(
                    ui,
                    &mut draft.raw,
                    "services:\n  web:\n    image: nginx:stable",
                    15,
                ) {
                    draft.manual = true;
                    *dirty = true;
                }
            }
        }
    }
}
impl Spec {
    pub(super) fn import(&self, model: &Value) -> Result<Spec, &'static str> {
        let services = model["services"]
            .as_object()
            .filter(|s| s.len() == 1)
            .ok_or(KEEP)?;
        let (name, obj) = services.iter().next().ok_or(KEEP)?;
        let mut spec = Spec::new(obj["image"].as_str().ok_or(KEEP)?);
        spec.name = name.clone();
        spec.restart = RESTART
            .iter()
            .position(|s| obj["restart"] == *s)
            .ok_or(KEEP)?;
        spec.host.clear();
        spec.port.clear();
        spec.extra.clear();
        if let Some(cpu) = obj["cpus"].as_number() {
            spec.cpu = cpu.to_string();
        }
        if let Some(ram) = obj["mem_limit"].as_str().and_then(|v| v.strip_suffix('m')) {
            spec.ram = ram.into();
        }
        for (i, p) in obj["ports"].as_array().into_iter().flatten().enumerate() {
            let h = p["published"].as_str().ok_or(KEEP)?;
            let c = p["target"].to_string();
            if i == 0 {
                spec.host = h.into();
                spec.port = c;
            } else {
                spec.extra.push_str(&format!("{h}:{c}\n"));
            }
        }
        spec.volume.clear();
        spec.mount.clear();
        if let Some(v) = obj["volumes"].as_array().and_then(|v| v.first()) {
            spec.volume = v["source"].as_str().ok_or(KEEP)?.into();
            spec.mount = v["target"].as_str().ok_or(KEEP)?.into();
        }
        if let Some(net) = model["networks"].as_object().and_then(|v| v.keys().next()) {
            spec.network = net.clone();
        }
        if let Some(vars) = obj["environment"].as_object() {
            for (k, v) in vars {
                // composeRender preserves literal $$ escapes. render() adds them back,
                // and the full document comparison must still match before switching.
                let raw = v.as_str().ok_or(KEEP)?;
                let text = raw.replace("$$", "$");
                match k.as_str() {
                    "POSTGRES_USER"
                    | "MONGO_INITDB_ROOT_USERNAME"
                    | "RABBITMQ_DEFAULT_USER"
                    | "MINIO_ROOT_USER" => spec.user = text,
                    "POSTGRES_DB" | "MYSQL_DATABASE" | "MARIADB_DATABASE" => spec.db = text,
                    s if s == spec.password_var && raw == SECRET => {}
                    _ => spec.env.push_str(&format!("{k}={text}\n")),
                }
            }
        }
        if !obj["command"].is_null() {
            spec.args = obj["command"].to_string().replace("$$", "$");
        }
        if self.image == spec.image {
            spec.secret = self.secret.clone();
        }
        Ok(spec)
    }
}
