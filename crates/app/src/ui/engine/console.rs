use super::*;
use crate::terminal::{Status, Terminal};

#[test]
fn console_uses_selected_container_platform_after_switching_panels() {
    let mut w = Workspace::default();
    w.select("windows".into());
    w.record_detail("inspect", r#"{"Platform":"windows"}"#.into());
    for op in ["logs", "changes", "stats", "top"] {
        w.record_detail(op, r#"{"Platform":"linux"}"#.into());
        let shell = Console::new(String::new(), &w.sel, w.windows);
        assert!(shell.first);
        assert_eq!(shell.command.key, "cmd.exe");
    }
    w.select("linux".into());
    assert!(!Console::new(String::new(), &w.sel, w.windows).first);
    w.record_detail("inspect", r#"{"Platform":"linux"}"#.into());
    let shell = Console::new(String::new(), &w.sel, w.windows);
    assert!(shell.first);
    assert_eq!(shell.command.key, "/bin/sh");
}

pub(super) struct Console {
    name: String,
    command: Command,
    terminal: Option<Terminal>,
    first: bool,
    failed_input: bool,
}
impl Console {
    pub(super) fn new(name: String, id: &str, windows: Option<bool>) -> Self {
        let mut command = Command::new("shell", id);
        command.key = if windows == Some(true) {
            "cmd.exe"
        } else {
            "/bin/sh"
        }
        .into();
        Self {
            name,
            command,
            terminal: None,
            failed_input: false,
            first: windows.is_some(),
        }
    }
    pub(super) fn show(&mut self, ui: &mut Ui, p: &Profile, rt: &Runtime) -> bool {
        if p.protect {
            return false;
        }
        if std::mem::take(&mut self.first) {
            self.terminal = Some(Terminal::container(
                rt,
                ui.ctx().clone(),
                p.clone(),
                self.command.clone(),
            ));
        }
        let status = self.terminal.as_ref().map(Terminal::status);
        let active = matches!(status, Some(Status::Connecting | Status::Interactive));
        let mut back = false;
        Frame::NONE
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().interact_size.y = theme::CONTROL;
                    if secondary(ui, l("返回容器")) {
                        back = true;
                    }
                    ui.separator();
                    glyph(ui, "docker", 18.);
                    ui.strong(&self.name);
                    ui.separator();
                    if active {
                        ui.monospace(&self.command.key);
                        if !self.command.tags.is_empty() {
                            ui.caption(&self.command.tags);
                        }
                        if status == Some(Status::Interactive) {
                            ui.colored_label(theme::colors(ui).success, l("已连接"));
                        } else {
                            ui.caption(l("正在连接"));
                        }
                        if danger(ui, l("断开")) {
                            self.terminal = None;
                        }
                    } else {
                        for s in ["/bin/sh", "/bin/bash", "/bin/ash", "cmd.exe", "pwsh"] {
                            if crate::ui::theme::option(
                                ui,
                                self.command.key == s,
                                s.rsplit('/').next().unwrap_or(s),
                            )
                            .clicked()
                            {
                                self.command.key = s.into();
                            }
                        }
                    }
                });
                if !active {
                    ui.horizontal_wrapped(|ui| {
                        for (val, hint) in [
                            (&mut self.command.key, l("Shell 路径")),
                            (&mut self.command.tags, l("用户（默认使用容器配置）")),
                        ] {
                            ui.add_sized(
                                vec2(ui.available_width().clamp(140., 216.), theme::CONTROL),
                                crate::ui::theme::entry(
                                    TextEdit::singleline(val)
                                        .char_limit(128)
                                        .vertical_align(Align::Center)
                                        .margin(Margin::symmetric(9, 0))
                                        .hint_text(hint),
                                ),
                            );
                        }
                        if ui
                            .add_enabled_ui(!self.command.key.trim().is_empty(), |ui| {
                                primary(ui, l("打开终端"))
                            })
                            .inner
                        {
                            self.command.key = self.command.key.trim().into();
                            self.command.tags = self.command.tags.trim().into();
                            self.terminal = Some(Terminal::container(
                                rt,
                                ui.ctx().clone(),
                                p.clone(),
                                self.command.clone(),
                            ));
                            self.failed_input = false;
                        }
                    });
                }
            });
        ui.separator();
        if back {
            return false;
        }
        if let Some(t) = self.terminal.as_mut() {
            let session = ui.id().with(("docker-tty", p.id)).value();
            let enabled = ui.is_enabled();
            match t.status() {
                Status::Connecting => {
                    loading_panel(ui, ui.available_rect_before_wrap(), false);
                    return true;
                }
                Status::Closed => {
                    ui.caption(l("终端已退出，可更换 Shell 后重新打开。"));
                }
                Status::Failed(e) => {
                    ui.colored_label(theme::colors(ui).failure, l(e));
                }
                Status::Interactive => {}
            }
            if self.failed_input {
                ui.colored_label(
                    theme::colors(ui).failure,
                    l("输入未发送，请检查连接或缩短粘贴内容。"),
                );
            }
            t.focus |= crate::ui::console::bar(ui, session, &mut t.view, enabled);
            let viewport = ui.available_size();
            let scroll = ScrollArea::both().id_salt(session).show(ui, |ui| {
                self.failed_input = !crate::ui::ssh::paint(ui, t, session, enabled, viewport);
            });
            crate::ui::chrome::protect_scroll(ui.ctx(), &scroll);
        }
        true
    }
}
