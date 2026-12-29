//! Scoped MQTT connection panels. Keep credential checks in the parent form.
use super::*;
use crate::ui::TOOL_BUTTON;
use egui::{Align, Layout, ScrollArea};

#[cfg(test)]
mod tests;

fn presets(ui: &mut Ui, s: &mut mqtt::Settings) {
    let mut entries: Vec<_> = s
        .presets
        .split('\n')
        .map(|line| line.trim_end_matches('\r').to_owned())
        .collect();
    let next = entries.len();
    let mut changed = false;
    let mut remove = None;
    let mut add = false;
    // Leave the floating scrollbar its own lane even when adding the first
    // overflow row. The header and every remove button share a trailing edge.
    let width = (ui.available_width() - ui.spacing().scroll.bar_width).max(1.);
    ui.scope(|ui| {
        ui.set_width(width);
        control_row(ui, |ui| {
            ui.strong(l("订阅预设"));
            ui.caption(l("可选"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if entries.len() >= 256 || entries.last().is_some_and(String::is_empty) {
                    ui.disable();
                }
                add = icon_button(ui, "add", l("添加"), TOOL_BUTTON).clicked();
            });
        });
    });
    if add {
        entries.push(String::new());
        changed = true;
    }
    const GAP: f32 = 6.;
    ScrollArea::vertical()
        .id_salt("preset-list")
        .max_height(4. * theme::CONTROL + 3. * GAP)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(GAP, GAP);
            for (i, entry) in entries.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    control_row(ui, |ui| {
                        glyph(ui, "mqtt-sub", theme::ICON);
                        // desired_width measures just the text. Size the whole
                        // field including its horizontal padding instead.
                        let field_width = (ui.available_width() - TOOL_BUTTON.x - GAP).max(1.);
                        let input = ui.add_sized(
                            vec2(field_width, theme::CONTROL),
                            theme::entry(
                                theme::line_edit(entry)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY)
                                    .char_limit(16384)
                                    .hint_text("lab/+/state"),
                            ),
                        );
                        if add && i == next {
                            input.request_focus();
                            input.scroll_to_me(None);
                        }
                        changed |= input.changed();
                        if !entry.is_empty() && !mqtt::topic(entry, true) {
                            ui.painter().rect_stroke(
                                input.rect,
                                6.,
                                egui::Stroke::new(1_f32, theme::colors(ui).failure),
                                egui::StrokeKind::Inside,
                            );
                            input.on_hover_text(l("过滤器无效"));
                        }
                        if icon_button(ui, "dismiss", l("删除"), TOOL_BUTTON).clicked() {
                            remove = Some(i);
                        }
                    });
                });
            }
        });
    if let Some(i) = remove {
        entries.remove(i);
        changed = true;
    }
    if changed {
        s.presets = entries.join("\n");
    }
    if s.presets
        .lines()
        .any(|f| !f.is_empty() && !mqtt::topic(f, true))
    {
        ui.colored_label(theme::colors(ui).failure, l("过滤器无效"));
    } else {
        ui.caption(l("仅保存过滤器，连接后可按需订阅"));
    }
}
fn session(ui: &mut Ui, s: &mut mqtt::Settings) {
    field(
        ui,
        "Client ID",
        &mut s.client,
        if s.clean {
            l("自动生成")
        } else {
            l("必填")
        },
    );
    ui.add_space(8.);
    ui.columns(2, |c| {
        option(&mut c[0], l("清理会话"), &mut s.clean);
        option(&mut c[1], l("自动重连"), &mut s.reconnect);
    });
    if !s.clean && s.client.is_empty() {
        ui.colored_label(theme::colors(ui).warn, l("恢复会话需要固定的客户端 ID"));
    }
    ui.add_space(8.);
    ui.columns(if s.v5 { 2 } else { 1 }, |c| {
        c[0].label(l("心跳间隔"));
        let mut keep = u32::from(s.keep);
        seconds_field(&mut c[0], &mut keep, 5, 65535);
        s.keep = keep as u16;
        if s.v5 {
            c[1].label(l("会话过期"));
            seconds_field(&mut c[1], &mut s.expiry, 0, u32::MAX);
            c[1].caption(l("0 秒表示断开即过期"));
        }
    });
    ui.add_space(6.);
    ui.separator();
    presets(ui, s);
}
fn seconds_field(ui: &mut Ui, value: &mut u32, min: u32, max: u32) {
    theme::seconds(ui, value, min..=max, ui.available_width());
}
pub(in crate::ui) fn settings(
    ui: &mut Ui,
    p: &mut Profile,
    check: &mut super::super::check::Check,
    rt: &Runtime,
    notice: &mut String,
) {
    if let Some(reply) = check.pem.as_mut().and_then(crate::task::Task::poll) {
        check.pem = None;
        match reply {
            Ok(Some(pem)) => match p.set_identity(&pem) {
                Ok(()) => notice.clear(),
                Err(e) => *notice = e.into(),
            },
            Ok(None) => (),
            Err(e) => *notice = e.into(),
        }
    }
    let attach = p.validation_error().is_none() && !check.running();
    let Some(s) = &mut p.mqtt else { return };
    if check.connection_page == 1 {
        session(ui, s);
        return;
    }
    if check.connection_page == 2 {
        if p.tls {
            control_row(ui, |ui| {
                ui.strong(l("自定义 CA 证书"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled_ui(!s.ca.is_empty(), |ui| secondary(ui, l("恢复默认")))
                        .inner
                    {
                        s.ca.clear();
                    }
                });
            });
            crate::ui::form_lines(
                ui,
                TextEdit::multiline(&mut s.ca)
                    .font(egui::TextStyle::Monospace)
                    .char_limit(16384)
                    .hint_text("-----BEGIN CERTIFICATE-----"),
                4,
            );
            ui.add_space(6.);
            control_row(ui, |ui| {
                glyph(ui, "permissions", 16.);
                ui.label("mTLS");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if s.identity.is_some() {
                        if secondary(ui, l("移除客户端证书")) {
                            s.identity = None;
                        }
                    } else if ui
                        .add_enabled_ui(attach, |ui| {
                            action(ui, l("添加客户端证书"), Role::SubtleIcon("add"))
                                .on_hover_text(l("选择客户端证书和私钥"))
                                .clicked()
                        })
                        .inner
                    {
                        match archive::pick_identity(ui.ctx(), rt) {
                            Ok(task) => check.pem = Some(task),
                            Err(e) => *notice = e.into(),
                        }
                    }
                });
            });
        } else {
            ui.caption(l("启用 TLS 后可配置证书"));
        }
        return;
    }
    ui.add_space(8.);
    ui.columns(2, |cols| {
        let mut version = usize::from(s.v5);
        let mut transport = usize::from(s.ws);
        cols[0].label(l("协议版本"));
        theme::segments(&mut cols[0], &mut version, &["3.1.1", "5.0"]);
        s.v5 = version == 1;
        cols[0].caption(l(if s.v5 {
            "支持过期、属性和请求响应"
        } else {
            "兼容旧版设备与服务"
        }));
        cols[1].label(l("传输方式"));
        theme::segments(&mut cols[1], &mut transport, &["TCP", "WebSocket"]);
        s.ws = transport == 1;
        cols[1].caption(l(if s.ws {
            "使用服务端提供的 WebSocket 地址"
        } else {
            "直连服务器，通常选此项"
        }));
    });
    if s.ws {
        field(ui, l("路径"), &mut s.path, "/mqtt");
    }
}
