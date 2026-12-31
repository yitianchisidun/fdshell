//! Edit a profile draft without mutating the live connection.
use super::*;

mod docker;

fn mcp_level(ui: &mut Ui, p: &mut Profile, confirm: &mut bool) {
    let ssh = p.driver == "ssh";
    let current = if !p.mcp_access {
        0
    } else if p.mcp_protected() {
        1
    } else {
        2
    };
    let mut level = current;
    ui.label(localize("MCP 权限上限"));
    theme::segments(
        ui,
        &mut level,
        &[localize("不开放"), localize("只读"), localize("所有权限")],
    );
    if !ssh && p.protect && level == 2 {
        *confirm = true;
    }
    if *confirm && !ssh && p.protect {
        let mut allow = false;
        let mut cancel = false;
        let dialog =
            theme::dialog(ui.ctx(), ui.id().with("confirm-mcp-full")).show(ui.ctx(), |ui| {
                ui.set_width((ui.ctx().content_rect().width() - 60.).clamp(230., 368.));
                ui.spacing_mut().item_spacing = vec2(8., 10.);
                crate::ui::theme::dialog_heading(ui, localize("关闭只读保护？"));
                ui.label(localize(
                    "保存后，本地可写入，MCP 可申请所有权限。每次新会话仍需授权。",
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    allow = primary(ui, localize("关闭保护"));
                    cancel = secondary(ui, localize("取消"));
                });
            });
        if cancel || dialog.should_close() {
            *confirm = false;
        } else if allow {
            *confirm = false;
            p.protect = false;
            level = 2;
        }
        if p.protect {
            return;
        }
    }
    *confirm = false;
    if current != level {
        p.mcp_access = level != 0;
        // SSH uses protect only for MCP, independent of the interactive terminal.
        if ssh {
            p.protect = level != 2;
        }
        p.mcp_read_only = !ssh && level == 1;
    }
}
impl Desktop {
    pub(super) fn cancel_profile(&mut self) {
        self.draft = None;
        self.shell.password_cleared = false;
        self.draft_secret = Default::default();
        self.check.reset_form();
        self.notice.clear();
    }
    pub(super) fn profile_body(&mut self, ui: &mut Ui, available: bool) {
        let viewport = ui.ctx().content_rect();
        ui.set_width((viewport.width() - 64.).clamp(300., 504.));
        ui.set_max_height((viewport.height() - 72.).max(256.));
        ui.add_enabled_ui(available, |ui| self.form(ui));
    }

    pub(super) fn form(&mut self, ui: &mut Ui) {
        let z = self.zh;
        let Some(p) = &mut self.draft else {
            return;
        };
        if ui.is_enabled() {
            self.check.review_change(p, &self.runtime, ui.ctx());
        }
        if let Some(panel) = &mut self.check.identity {
            let direct = panel.direct;
            let verified_source = self
                .book
                .profiles
                .iter()
                .find(|old| direct && old.id == p.id && old.same_target(p));
            let before = p.clone();
            let typed = !direct && !self.draft_secret.is_empty();
            let stored = !typed && (direct || self.shell.remember) && p.has_password();
            if !panel.show(ui, p, &self.runtime, typed, stored) {
                return;
            }
            self.check.invalidate_input();
            self.notice.clear();
            if before.ssh_pin == p.ssh_pin {
                if direct {
                    self.cancel_profile();
                }
                return;
            }
            if !direct {
                // A fresh pin changes the password binding. Consent covers
                // only the credential tested on this exact draft.
                if (typed || stored)
                    && let Err(err) =
                        self.check
                            .destination
                            .authorize(p, stored.then_some(&before), true)
                {
                    self.notice = err.into();
                    return;
                }
                self.check.start_test(
                    p,
                    &self.draft_secret,
                    self.shell.remember,
                    &self.runtime,
                    ui.ctx(),
                );
                return;
            }
            let Some(source) = verified_source else {
                self.notice = crate::adapter::host::STALE.into();
                return;
            };
            // A change-of-key approval includes explicit credential consent,
            // only for the original saved profile behind this failed terminal.
            if source.has_password()
                && let Err(e) = self.check.destination.authorize(p, Some(source), true)
            {
                self.notice = e.into();
                return;
            }
            self.save_profile_form(ui.ctx());
            return;
        }
        let original = p.clone();
        let remember = self.shell.remember;
        let mut password_changed = false;
        let mut port_text = self
            .check
            .port_input
            .take()
            .unwrap_or_else(|| p.port.to_string());
        let mut port_changed = false;
        ui.spacing_mut().item_spacing = vec2(16., 4.);
        ui.spacing_mut().interact_size.y = 20.;
        let title = if p.id == 0 {
            tr(z, "新建连接", "New connection")
        } else {
            tr(z, "编辑连接", "Edit connection")
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GUTTER;
            glyph(ui, &p.driver, 22.);
            crate::ui::theme::dialog_heading(
                ui,
                format!(
                    "{title} · {}",
                    if p.driver == "ssh" { "SSH" } else { p.label() }
                ),
            );
        });
        ui.add_space(8.);
        let docker = p.driver == "docker";
        let dm = p.driver == "dm";
        let ssh = p.driver == "ssh";
        let redis = p.driver == "redis";
        let mqtt = p.driver == "mqtt";
        let rocket = p.driver == "rocketmq";
        let queue = p.queue();
        if queue {
            theme::segments(
                ui,
                &mut self.check.connection_page,
                &[localize("基本连接"), localize("安全与权限")],
            );
            ui.add_space(8.);
        }
        if mqtt {
            theme::segments(
                ui,
                &mut self.check.connection_page,
                &[
                    localize("基本连接"),
                    localize("会话与订阅"),
                    localize("安全与权限"),
                ],
            );
            ui.add_space(7.);
        }
        let page = self.check.connection_page;
        // Only fields scroll. The identity, page switcher and test/save controls
        // stay visible even when the viewport is short or the font is scaled.
        let mut needs_consent = false;
        let mut docker_error = None;
        let mut scope_request = None;
        let status_height = if self.notice.is_empty() && !self.check.has_message() {
            0.
        } else {
            76.
        };
        let body_height = (ui.available_height() - theme::CONTROL - 24. - status_height).max(96.);
        theme::edge_scroll(ui, theme::INSET, |ui, width| {
            egui::ScrollArea::vertical()
                .id_salt((
                    "profile-fields",
                    original.id,
                    original.driver.as_str(),
                    page,
                ))
                .auto_shrink([false, true])
                .max_height(body_height)
                .show(ui, |ui| {
                    ui.set_width(width);
                    let start = ui.cursor().top();
                    if !(mqtt || queue) || page == 0 {
                        ui.horizontal_top(|ui| {
                            let width = ui.available_width() - 144. - ui.spacing().item_spacing.x;
                            let layout = egui::Layout::top_down(egui::Align::Min);
                            ui.allocate_ui_with_layout(vec2(width, 56.), layout, |ui| {
                                field(
                                    ui,
                                    tr(z, "连接名称", "Name"),
                                    &mut p.name,
                                    tr(z, "留空使用主机地址", "Defaults to host"),
                                );
                            });
                            ui.allocate_ui_with_layout(vec2(144., 56.), layout, |ui| {
                                connect::environment(ui, &mut p.environment)
                            });
                        });
                        ui.add_space(9.);
                        if rocket {
                            let mut protocol = usize::from(p.rocket_proxy);
                            theme::segments(
                                ui,
                                &mut protocol,
                                &["Remoting  ·  4.x / 5.x", "gRPC  ·  5.x Proxy"],
                            );
                            if p.rocket_proxy != (protocol == 1) {
                                p.rocket_proxy = protocol == 1;
                                if p.port == if p.rocket_proxy { 9876 } else { 8081 } {
                                    p.port = if p.rocket_proxy { 8081 } else { 9876 };
                                    port_text = p.port.to_string();
                                    port_changed = true;
                                }
                            }
                            ui.add_space(6.);
                        }
                        if p.driver == "mqtt" {
                            ui.caption(localize("主机和端口必填，账号与密码按服务端要求填写"));
                        }
                        if docker {
                            docker_error = docker::transport(ui, p, &self.book.profiles).err();
                            // Only mTLS accepts a file in the draft secret. Docker over SSH
                            // uses the separately sealed password of the selected profile.
                            if !p.tls || original.tls != p.tls {
                                self.draft_secret = Default::default();
                                self.check.destination = Default::default();
                                port_text = p.port.to_string();
                            }
                            ui.add_space(8.);
                        }
                        if !docker || p.tls {
                            ui.horizontal_top(|ui| {
                                let port_width = if queue { 144. } else { 104. };
                                let w =
                                    ui.available_width() - port_width - ui.spacing().item_spacing.x;
                                ui.allocate_ui_with_layout(
                                    vec2(w, 56.),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        field(
                                            ui,
                                            match p.driver.as_str() {
                                                "rocketmq" if p.rocket_proxy => "Proxy",
                                                "rocketmq" => "NameServer",
                                                "kafka" => "Bootstrap server",
                                                _ => tr(z, "主机地址", "Host"),
                                            },
                                            &mut p.host,
                                            match p.driver.as_str() {
                                                "ssh" => "app.example.com",
                                                "redis" => "cache.example.com",
                                                "docker" => "docker.example.com",
                                                "mqtt" | "rabbitmq" => "broker.example.com",
                                                "kafka" => "kafka.example.com",
                                                "rocketmq" if p.rocket_proxy => "proxy.example.com",
                                                "rocketmq" => "nameserver.example.com",
                                                _ => "db.example.com",
                                            },
                                        );
                                    },
                                );
                                ui.allocate_ui_with_layout(
                                    vec2(port_width, 56.),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.horizontal(|ui| ui.label(tr(z, "端口", "Port")));
                                        port_changed = check::input(ui, &mut port_text, "", false);
                                        if port_changed {
                                            p.port = if port_text.len() <= 5
                                                && port_text.bytes().all(|b| b.is_ascii_digit())
                                            {
                                                port_text.parse().unwrap_or_default()
                                            } else {
                                                0
                                            };
                                        }
                                    },
                                );
                            });
                            ui.add_space(9.);
                        }
                        if docker {
                            if original.target() != p.target() || original.tls != p.tls {
                                self.check.pem = None;
                            }
                            self.shell.remember = p.tls || p.docker_ssh() && p.has_password();
                            if p.tls {
                                if let Some(reply) =
                                    self.check.pem.as_mut().and_then(crate::task::Task::poll)
                                {
                                    self.check.pem = None;
                                    match reply {
                                        Ok(Some(pem))
                                            if pem.matches("BEGIN CERTIFICATE").count() > 1 =>
                                        {
                                            self.draft_secret = pem;
                                            password_changed = true;
                                        }
                                        Ok(Some(_)) => {
                                            self.notice =
                                                localize("PEM 需包含客户端证书、私钥和 CA 证书。")
                                                    .into()
                                        }
                                        Ok(None) => {}
                                        Err(e) => self.notice = e.into(),
                                    }
                                }
                                ui.horizontal(|ui| {
                                    let loaded = p.has_password() || !self.draft_secret.is_empty();
                                    if ui
                                        .add_enabled_ui(self.check.pem.is_none(), |ui| {
                                            secondary(
                                                ui,
                                                localize(if loaded {
                                                    "替换证书"
                                                } else {
                                                    "添加客户端证书"
                                                }),
                                            )
                                        })
                                        .inner
                                    {
                                        match broker::archive::pick_identity(
                                            ui.ctx(),
                                            &self.runtime,
                                        ) {
                                            Ok(t) => self.check.pem = Some(t),
                                            Err(e) => self.notice = e.into(),
                                        }
                                    }
                                    if loaded {
                                        ui.colored_label(theme::colors(ui).success, "mTLS  ✓");
                                    }
                                });
                                ui.caption(localize("PEM 需包含客户端证书、私钥和 CA 证书。"));
                            }
                        } else {
                            if ssh && self.check.ssh_method(ui, p) {
                                self.draft_secret = Default::default();
                                self.shell.remember = false;
                                self.shell.password_cleared = false;
                            }
                            ui.columns(2, |c| {
                                field(
                                    &mut c[0],
                                    if rocket {
                                        "AccessKey"
                                    } else {
                                        tr(z, "账号", "User")
                                    },
                                    &mut p.user,
                                    if rocket || p.driver == "kafka" {
                                        localize("可选")
                                    } else if redis {
                                        "default"
                                    } else {
                                        localize("用户名")
                                    },
                                );
                                if ssh && p.ssh_key_only() {
                                    self.check.ssh_identity(&mut c[1], p);
                                    return;
                                }
                                c[1].horizontal(|ui| {
                                    ui.label(if rocket {
                                        "SecretKey"
                                    } else {
                                        tr(z, "密码", "Password")
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            crate::ui::theme::checkbox(
                                                ui,
                                                &mut self.shell.remember,
                                                localize("保存密码"),
                                            )
                                            .on_hover_text(localize("在本机保存"));
                                        },
                                    );
                                });
                                let saved = self
                                    .book
                                    .profiles
                                    .iter()
                                    .find(|old| old.id == p.id && old.has_password());
                                if remember != self.shell.remember {
                                    self.shell.password_cleared = false;
                                }
                                let saved = saved.filter(|_| {
                                    self.shell.remember && !self.shell.password_cleared
                                });
                                let hint = if saved.is_some() {
                                    "••••••••"
                                } else if ssh {
                                    localize("留空使用密钥")
                                } else if (rocket || p.driver == "kafka") && p.user.is_empty() {
                                    localize("可选")
                                } else {
                                    localize("密码")
                                };
                                password_changed = self.check.credential(
                                    &mut c[1],
                                    &mut self.draft_secret,
                                    hint,
                                    saved,
                                );
                                if password_changed {
                                    if self.draft_secret.is_empty() && self.shell.remember {
                                        self.shell.password_cleared = true;
                                        self.shell.remember = false;
                                    } else if self.shell.password_cleared
                                        && !self.draft_secret.is_empty()
                                    {
                                        self.shell.remember = true;
                                        self.shell.password_cleared = false;
                                    }
                                }
                            });
                        }
                    }
                    if ssh {
                        self.check.ssh_timing(ui, p, &original);
                    }
                    self.check.destination.stage_auxiliary(&original, p);
                    let stored = self.book.profiles.iter().find(|entry| entry.id == p.id);
                    let endpoint_changed = original.user != p.user
                        || original.host != p.host
                        || original.port != p.port;
                    if docker && endpoint_changed && p.mcp_access {
                        p.mcp_access = false;
                        ui.caption(localize("连接目标已更改，请重新设置 MCP 权限。"));
                    }
                    if endpoint_changed
                        && (p.sync_workspace(stored.unwrap_or(&original))
                            || !original.database.is_empty() && p.database.is_empty())
                    {
                        // Dropping a scope must not silently grant access to every database.
                        if p.mcp_access {
                            p.mcp_access = false;
                            ui.caption(localize("连接目标已更改，请重新设置 MCP 权限。"));
                        }
                        ui.caption(localize(if dm {
                            "修改目标后请重新选择模式。"
                        } else {
                            "修改目标后请重新选择数据库。"
                        }));
                    }
                    // A Docker SSH password is never a candidate for the PEM reuse prompt.
                    let saved =
                        stored.filter(|old| old.has_password() && (!docker || old.tls && p.tls));
                    if password_changed {
                        let source =
                            saved.filter(|_| !docker && remember && !self.shell.password_cleared);
                        self.check
                            .destination
                            .edited(p, source, self.draft_secret.is_empty());
                    }
                    if !docker
                        && saved.is_some()
                        && self.draft_secret.is_empty()
                        && !self.shell.remember
                    {
                        ui.colored_label(theme::colors(ui).warn, localize("已取消保存密码"));
                    }
                    if !docker || p.tls {
                        self.check.destination.show(
                            ui,
                            p,
                            saved,
                            self.shell.remember,
                            &mut self.notice,
                        );
                    }
                    if mqtt {
                        super::broker::settings(
                            ui,
                            p,
                            &mut self.check,
                            &self.runtime,
                            &mut self.notice,
                        );
                    }
                    if p.driver == "rabbitmq" && page == 0 {
                        ui.add_space(9.);
                        ui.columns(2, |c| {
                            field(&mut c[0], "Virtual host", &mut p.database, "/");
                            field(
                                &mut c[1],
                                "Management API",
                                &mut p.management,
                                if p.tls { "15671" } else { "15672" },
                            );
                        });
                    } else if p.driver == "kafka" && page == 0 {
                        ui.add_space(9.);
                        ui.horizontal(|ui| {
                            ui.label("SASL");
                            if p.user.is_empty() {
                                ui.caption(localize("匿名连接"));
                            }
                        });
                        ui.add_enabled_ui(!p.user.is_empty(), |ui| {
                            let options = ["PLAIN", "SCRAM-SHA-256", "SCRAM-SHA-512"];
                            let mut index =
                                options.iter().position(|v| *v == p.database).unwrap_or(0);
                            let old = index;
                            theme::segments(ui, &mut index, &options);
                            if index != old {
                                p.database = options[index].into();
                            }
                        });
                    } else if rocket && page == 0 {
                        ui.add_space(8.);
                        ui.columns(2, |c| {
                            field(
                                &mut c[0],
                                localize("命名空间"),
                                &mut p.rocket_ns,
                                localize("可选"),
                            );
                            field(
                                &mut c[1],
                                localize("主题"),
                                &mut p.rocket_topic,
                                if p.rocket_proxy {
                                    localize("必填")
                                } else {
                                    localize("可选")
                                },
                            );
                        });
                        ui.caption(localize("指定主题后直接验证路由，无需列举全部主题。"));
                    }
                    if redis {
                        ui.add_space(9.);
                        ui.columns(2, |c| {
                            field(&mut c[0], tr(z, "逻辑库", "DB index"), &mut p.database, "0")
                        });
                    }
                    ui.add_space(10.);
                    if !docker && !ssh && (!mqtt || page == 0) && (!queue || page == 1) {
                        if !queue {
                            ui.separator();
                        }
                        option(ui, tr(z, "使用 TLS 加密", "Use TLS"), &mut p.tls);
                        if p.driver == "rabbitmq"
                            && original.tls != p.tls
                            && p.port == if p.tls { 5672 } else { 5671 }
                        {
                            p.port = if p.tls { 5671 } else { 5672 };
                            port_text = p.port.to_string();
                        }
                        if dm {
                            self.check.dm_tls(ui, p);
                        } else if p.tls {
                            ui.caption(tr(
                                z,
                                "验证服务器证书和主机名。",
                                "Verify certificate and hostname.",
                            ));
                        }
                    }
                    if ssh && p.ssh_pin.is_some() {
                        ui.separator();
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(localize("已绑定主机指纹"));
                            if secondary(ui, localize("恢复系统校验")) {
                                p.ssh_pin = None;
                            }
                        });
                        if let Some(key) = p.ssh_pin.as_ref().and_then(|pin| pin.key()) {
                            check::identity::fingerprint(ui, &key);
                        }
                    }
                    if (!mqtt || page == 2) && (!queue || page == 1) {
                        if !ssh {
                            ui.separator();
                            option(
                                ui,
                                tr(z, "只读保护", "Read-only protection"),
                                &mut p.protect,
                            );
                            ui.caption(tr(
                                z,
                                "同时限制本地和 MCP 写入。",
                                "Blocks local and MCP writes.",
                            ));
                        }
                        ui.separator();
                        // Removing local protection must not lift an existing agent limit.
                        if !ssh && original.protect && !p.protect && p.mcp_access {
                            p.mcp_read_only = true;
                        }
                        mcp_level(ui, p, &mut self.check.confirm_full);
                        if p.mcp_access {
                            if p.docker_ssh() {
                                ui.caption(localize(
                                    "仅授权 Docker 工具，不开放 SSH 命令或文件访问。",
                                ));
                            }
                            if matches!(p.driver.as_str(), "mysql" | "postgres" | "dm") {
                                let page = stored
                                    .filter(|s| {
                                        self.draft_secret.is_empty()
                                            && s.credential_target() == p.credential_target()
                                    })
                                    .and_then(|s| self.db_lists.get(&s.id));
                                let allowed = !(dm && p.tls && !p.has_dm_store_pass())
                                    && !self.check.picking()
                                    && !self.check.destination.pending(
                                        p,
                                        saved,
                                        self.shell.remember,
                                    );
                                scope_request = self.check.sql_scope(ui, p, page, allowed);
                            }
                            if p.mcp_unencrypted() {
                                ui.colored_label(
                                    theme::colors(ui).warn,
                                    localize("MCP 将沿用非 TLS 连接，仅限可信网络。"),
                                );
                            }
                            if ssh {
                                if p.mcp_protected() {
                                    ui.caption(tr(
                                        z,
                                        "只允许预设查询命令。",
                                        "Only built-in inspection commands.",
                                    ));
                                } else {
                                    ui.colored_label(
                                        ui.visuals().warn_fg_color,
                                        tr(
                                            z,
                                            "完整授权后可执行任意命令。",
                                            "Full approval allows arbitrary commands.",
                                        ),
                                    );
                                }
                            } else if matches!(p.driver.as_str(), "mysql" | "postgres" | "dm")
                                && p.mcp_protected()
                            {
                                // Read-only is already explicit in the permission selector.
                            } else if p.mcp_protected() {
                                ui.caption(localize(if p.protect {
                                    "只读保护已开启，不能授予写入权限。"
                                } else {
                                    "仅限制 MCP，不影响手动操作。"
                                }));
                            } else if docker {
                                ui.caption(localize("所有权限包括启停容器和部署本地镜像。"));
                            } else if p.queue() {
                                ui.caption(localize("所有权限包括发布消息。"));
                            } else if p.driver == "mqtt" {
                                ui.caption(localize("可授权订阅与发布。"));
                            } else {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    localize(if p.driver == "redis" {
                                        "可授权查询及条件更新。"
                                    } else {
                                        "可授权查询、条件更新和新增可空字段。"
                                    }),
                                );
                            }
                        }
                    }
                    if mqtt || queue {
                        let height = if mqtt {
                            390.
                        } else if rocket {
                            338.
                        } else {
                            278.
                        };
                        ui.add_space((start + height - ui.cursor().top()).max(0.));
                    }
                    if let (Some(before), Some(after)) = (&original.mqtt, &p.mqtt) {
                        let standard = |tls, ws| match (tls, ws) {
                            (true, true) => 8084,
                            (true, false) => 8883,
                            (false, true) => 8083,
                            _ => 1883,
                        };
                        if (before.ws != after.ws || original.tls != p.tls)
                            && p.port == standard(original.tls, before.ws)
                        {
                            p.port = standard(p.tls, after.ws);
                            port_text = p.port.to_string();
                            port_changed = true;
                        }
                    }
                    self.check.destination.stage_auxiliary(&original, p);
                    if !p.identity_valid()
                        && let Some(m) = &mut p.mqtt
                    {
                        m.identity = None;
                    }
                    // Secondary controls may have changed the endpoint after drawing the consent row.
                    needs_consent =
                        self.check
                            .destination
                            .restore_auxiliary(ui, p, &mut self.notice)
                            || (!docker || p.tls)
                                && self
                                    .check
                                    .destination
                                    .pending(p, saved, self.shell.remember)
                            || docker && p.tls && !p.has_password() && self.draft_secret.is_empty();
                    if original != *p
                        || port_changed
                        || password_changed
                        || remember != self.shell.remember
                    {
                        let keep_page = !password_changed
                            && !port_changed
                            && remember == self.shell.remember
                            && p.mcp_access
                            && original.database != p.database
                            && original.credential_target() == p.credential_target();
                        let page_cache = self.check.scope_page.take().filter(|_| keep_page);
                        self.check.invalidate_input();
                        self.check.scope_page = page_cache;
                        scope_request = None;
                        if mqtt || queue {
                            self.check.connection_page = page;
                        }
                        self.notice.clear();
                    }
                    self.check.port_input = Some(port_text);
                })
        });
        if let Some(error) = docker_error {
            self.notice = error.into();
        }
        ui.separator();
        if !self.notice.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, localize(&self.notice));
        }
        self.check.status(ui);
        let mut cancel = false;
        let mut save = false;
        let unavailable =
            dm && p.tls && !p.has_dm_store_pass() || p.docker_ssh() && p.host.is_empty();
        if let Some(cursor) = scope_request
            && !needs_consent
            && !unavailable
            && !self.check.picking()
        {
            self.check.load_scope(
                ui.ctx(),
                &self.runtime,
                p,
                &self.draft_secret,
                self.shell.remember,
                cursor,
            );
        }
        ui.horizontal(|ui| {
            ui.set_height(32.);
            ui.spacing_mut().item_spacing.x = 8.;
            ui.add_enabled_ui(
                !unavailable && !needs_consent && !self.check.picking(),
                |ui| {
                    self.check.control(
                        ui,
                        p,
                        &self.draft_secret,
                        self.shell.remember,
                        &self.runtime,
                    )
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                save = ui
                    .add_enabled_ui(
                        !unavailable
                            && !needs_consent
                            && !self.check.running()
                            && !self.check.picking(),
                        |ui| {
                            primary(
                                ui,
                                localize(if p.id == 0 {
                                    "创建并打开"
                                } else {
                                    "保存连接"
                                }),
                            )
                        },
                    )
                    .inner;
                cancel = secondary(ui, tr(z, "取消", "Cancel"));
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    self.check.success(ui)
                });
            });
        });
        if save {
            self.save_profile_form(ui.ctx());
        } else if cancel {
            self.cancel_profile();
        }
    }
    fn save_profile_form(&mut self, ctx: &egui::Context) {
        let blocker = self
            .draft
            .as_ref()
            .filter(|p| p.id != 0)
            .and_then(|p| self.save_blocker(p.id));
        let Some(p) = self.draft.as_ref() else {
            return;
        };
        let ssh = p.driver == "ssh";
        if let Some(error) = p.validation_error() {
            self.notice = error.into();
            return;
        }
        if ssh
            && !self.draft_secret.is_empty()
            && !crate::askpass::valid_password(self.draft_secret.as_bytes())
        {
            self.notice = "SSH 密码不能包含换行或空字符，最多 1022 字节。".into();
            return;
        }
        let mut book = self.book.clone();
        if p.id != 0
            && self
                .book
                .queries
                .iter()
                .any(|q| q.owner == p.id && !q.belongs(p))
        {
            self.notice = crate::query::BOUND.into();
            return;
        }
        if let Some(id) = book.put(p.clone()) {
            if p.id == 0
                && let Some(path) = &self.shell.organize.creating
            {
                book.placements.insert(id, path.clone());
            }
            let Some(stored) = book.profiles.iter_mut().find(|item| item.id == id) else {
                return;
            };
            if self.shell.remember && self.draft_secret.is_empty() && !stored.has_password() {
                self.notice = localize("请先输入密码。").into();
                return;
            }
            if (!self.shell.remember || !self.draft_secret.is_empty())
                && let Err(e) = stored.set_password(if self.shell.remember {
                    &self.draft_secret
                } else {
                    ""
                })
            {
                self.notice = e.into();
                return;
            }
            if p.id != 0 {
                if self.book.profiles.iter().find(|old| old.id == id) == Some(stored)
                    && self.draft_secret.is_empty()
                {
                    self.cancel_profile();
                    return;
                }
                if let Some(reason) = blocker {
                    self.notice = reason.into();
                    return;
                }
            }
            self.save(ctx, book, Some(id));
        } else {
            self.notice = p
                .validation_error()
                .unwrap_or("目标无效，请编辑连接。")
                .into();
        }
    }
}

#[test]
fn connection_mcp_roles_are_independent_of_manual_writes() -> Result<(), Box<dyn std::error::Error>>
{
    use super::ops_lab::{click, scene};
    let ctx = scene();
    theme::reduce_motion(&ctx, true);
    for driver in [
        "ssh", "mysql", "postgres", "dm", "redis", "mqtt", "kafka", "rocketmq", "rabbitmq",
        "docker",
    ] {
        let mut p = Profile::new(driver);
        p.tls = true;
        if matches!(driver, "mysql" | "postgres" | "dm") {
            p.database = "demo".into();
        }
        let mut confirm = false;
        if driver != "ssh" {
            p.protect = true;
            click(&ctx, localize("所有权限"), |ui| {
                mcp_level(ui, &mut p, &mut confirm)
            })?;
            assert!(confirm && !p.mcp_access && p.protect);
            click(&ctx, localize("取消"), |ui| {
                mcp_level(ui, &mut p, &mut confirm)
            })?;
            assert!(!confirm && !p.mcp_access && p.protect);
            click(&ctx, localize("只读"), |ui| {
                mcp_level(ui, &mut p, &mut confirm)
            })?;
            click(&ctx, localize("所有权限"), |ui| {
                mcp_level(ui, &mut p, &mut confirm)
            })?;
            assert!(confirm && p.mcp_protected());
            click(&ctx, localize("关闭保护"), |ui| {
                mcp_level(ui, &mut p, &mut confirm)
            })?;
            assert!(!confirm && p.mcp_access && !p.mcp_protected());
        }
        for (label, expected) in [("只读", 1), ("所有权限", 2), ("只读", 1), ("不开放", 0)]
        {
            click(&ctx, localize(label), |ui| {
                mcp_level(ui, &mut p, &mut confirm)
            })?;
            assert!(driver == "ssh" || !p.protect);
            assert_eq!(p.mcp_access, expected != 0, "{driver} {label}");
            let saved: Profile = serde_json::from_slice(&serde_json::to_vec(&p)?)?;
            let choices = crate::mcp::consent::options(&saved);
            assert_eq!(choices.is_empty(), expected == 0, "{driver} {label}");
            assert_eq!(
                choices.iter().any(|s| !s.read()),
                expected == 2,
                "{driver} {label}"
            );
        }
    }
    Ok(())
}
