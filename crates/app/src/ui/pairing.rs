//! Named, local Agent configurations. Editing a name never rotates an identity.
use super::{
    danger, localize as l, primary, secondary,
    theme::{self, Caption as _},
};
use crate::{
    mcp::{
        Hub, PairedClient,
        agents::{Agent, Change, Directory, Identity},
    },
    storage::Vault,
};
use eframe::egui::{self, Ui};
use std::sync::Arc;
use tokio::{runtime::Runtime, sync::oneshot};

type Loaded = Result<(Arc<Directory>, Option<Identity>), &'static str>;
const READ_ERROR: &str = "无法读取 Agent，已暂停接入。请检查本机账户和存储。";
const WRITE_ERROR: &str = "无法保存 Agent，请检查本机存储。";

#[derive(Default)]
pub(super) struct Manager {
    directory: Option<Arc<Directory>>,
    pending: Option<oneshot::Receiver<Loaded>>,
    error: Option<&'static str>,
    selected: Option<Identity>,
    revision: u64,
}
impl Manager {
    pub(super) fn ready(&self) -> bool {
        self.directory.is_some()
    }
    pub(super) fn matches(&self, query: &str) -> bool {
        self.directory.as_ref().is_some_and(|d| {
            d.entries
                .iter()
                .any(|a| crate::search::contains(&a.name, query))
        })
    }
    fn start(
        &mut self,
        ctx: &egui::Context,
        rt: &Runtime,
        vault: &Arc<Vault>,
        change: Option<Change>,
    ) {
        if self.pending.is_some() {
            return;
        }
        let (tx, rx) = oneshot::channel();
        self.pending = Some(rx);
        self.error = None;
        let vault = vault.clone();
        let directory = self.directory.clone();
        let ctx = ctx.clone();
        rt.spawn_blocking(move || {
            let result = (|| {
                let Some(change) = change else {
                    return Ok((Arc::new(vault.agents().map_err(|_| READ_ERROR)?), None));
                };
                let mut data = directory.ok_or(READ_ERROR)?;
                let selected = Arc::make_mut(&mut data).update(change)?;
                vault.save_agents(&data).map_err(|_| WRITE_ERROR)?;
                Ok((data, selected))
            })();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    pub(super) fn poll(
        &mut self,
        ctx: &egui::Context,
        rt: &Runtime,
        vault: Option<&Arc<Vault>>,
        hub: &mut Hub,
    ) -> bool {
        if self.directory.is_none()
            && self.pending.is_none()
            && self.error.is_none()
            && let Some(v) = vault
        {
            self.start(ctx, rt, v, None);
        }
        if let Some(rx) = &mut self.pending {
            use oneshot::error::TryRecvError;
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return self.directory.is_some(),
                Err(TryRecvError::Closed) => Err(if self.directory.is_none() {
                    READ_ERROR
                } else {
                    WRITE_ERROR
                }),
            };
            self.pending = None;
            match result {
                Ok((directory, selected)) => {
                    hub.install_agents(directory.clone());
                    self.selected = selected.or_else(|| directory.entries.first().map(|a| a.key));
                    self.directory = Some(directory);
                    self.revision += 1;
                }
                Err(error) => self.error = Some(error),
            }
        }
        self.directory.is_some()
    }
}

#[derive(Default, PartialEq)]
enum Mode {
    #[default]
    List,
    New,
    Rename,
    Remove,
}
#[derive(Default)]
pub(super) struct Editor {
    mode: Mode,
    client: PairedClient,
    name: String,
    focus_name: bool,
    revision: u64,
    #[cfg(test)]
    more_pos: egui::Pos2,
    failed: bool,
}
impl Editor {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        manager: &mut Manager,
        rt: &Runtime,
        vault: Option<&Arc<Vault>>,
    ) {
        let Some(vault) = vault else { return };
        if let Some(error) = manager.error {
            ui.colored_label(ui.visuals().error_fg_color, l(error));
            if manager.directory.is_none() && secondary(ui, l("重试")) {
                manager.start(ui.ctx(), rt, vault, None);
            }
        }
        let Some(data) = manager.directory.clone() else {
            if manager.pending.is_some() {
                ui.caption(l("加载中"));
            }
            return;
        };
        if self.revision != manager.revision {
            *self = Self {
                revision: manager.revision,
                ..Default::default()
            };
        }
        let change = ui
            .add_enabled_ui(manager.pending.is_none(), |ui| {
                self.form(ui, &data, &mut manager.selected)
            })
            .inner;
        if let Some(change) = change {
            manager.start(ui.ctx(), rt, vault, Some(change));
        }
    }
    fn form(
        &mut self,
        ui: &mut Ui,
        data: &Directory,
        selected: &mut Option<Identity>,
    ) -> Option<Change> {
        let current = selected.and_then(|key| data.find(&key));
        let mut change = None;
        super::tools::group(ui, |ui| {
            if let Some(agent) = current {
                match self.mode {
                    Mode::List => {
                        for item in &data.entries {
                            ui.push_id(item.key, |ui| {
                                self.agent_row(ui, item, selected);
                            });
                            ui.separator();
                        }
                        theme::control_row(ui, |ui| {
                            let icon =
                                super::icon_button(ui, "add", l("新建 Agent"), super::TOOL_BUTTON);
                            if super::leading_secondary(ui, l("新建 Agent")) || icon.clicked() {
                                self.mode = Mode::New;
                                self.focus_name = true;
                                self.name.clear();
                                self.failed = false;
                            }
                        });
                        return;
                    }
                    Mode::Remove => {
                        ui.strong(&agent.name);
                        ui.caption(l("删除后将断开此 Agent 的会话并撤销授权，原配置将失效。"));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if danger(ui, l("确认删除")) {
                                change = Some(Change::Remove(agent.key));
                            }
                            if secondary(ui, l("取消")) {
                                self.mode = Mode::List;
                            }
                        });
                        return;
                    }
                    _ => {}
                }
            }
            let editing = current.filter(|_| self.mode == Mode::Rename);
            if editing.is_none() {
                row(ui, l("客户端"), |ui| {
                    theme::combo("agent-format")
                        .width(ui.available_width())
                        .truncate()
                        .selected_text(l(self.client.title()))
                        .show_ui(ui, |ui| {
                            for c in PairedClient::ALL {
                                theme::choice(ui, &mut self.client, c, l(c.title()));
                            }
                        });
                });
                ui.separator();
            }
            let suggested = if self.client == PairedClient::Json {
                l("自定义 Agent")
            } else {
                self.client.title()
            };
            let default_name = (1..=data.entries.len() + 1)
                .map(|i| {
                    if i == 1 {
                        suggested.to_owned()
                    } else {
                        format!("{suggested} {i}")
                    }
                })
                .find(|n| !data.entries.iter().any(|a| a.name.eq_ignore_ascii_case(n)))
                .unwrap_or_default();
            let mut submit = false;
            row(ui, l("名称"), |ui| {
                submit = super::check::name_input(
                    ui,
                    &mut self.name,
                    if editing.is_some() {
                        l("名称")
                    } else {
                        &default_name
                    },
                    std::mem::take(&mut self.focus_name),
                );
            });
            let name = if self.name.is_empty() && editing.is_none() {
                default_name
            } else {
                self.name.clone()
            };
            let valid = data.check(&name, editing.map(|a| a.key));
            if let Err(msg) = valid {
                ui.colored_label(ui.visuals().error_fg_color, l(msg));
            }
            ui.separator();
            theme::control_row(ui, |ui| {
                if editing.is_none() {
                    self.more(ui, None, selected);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let title = l(if editing.is_some() {
                        "保存名称"
                    } else {
                        "创建 Agent"
                    });
                    let pressed = ui
                        .add_enabled_ui(valid.is_ok(), |ui| primary(ui, title))
                        .inner;
                    if valid.is_ok() && (pressed || (submit && ui.is_enabled())) {
                        change = Some(if let Some(a) = editing {
                            Change::Rename(a.key, name)
                        } else {
                            Change::Create(self.client, name)
                        });
                    }
                    if !data.entries.is_empty() && secondary(ui, l("取消")) {
                        self.mode = Mode::List;
                    }
                });
            });
        });
        if self.failed {
            ui.colored_label(ui.visuals().error_fg_color, l("无法生成配对配置"));
        }
        change
    }
    fn agent_row(&mut self, ui: &mut Ui, item: &Agent, selected: &mut Option<Identity>) {
        ui.horizontal(|ui| {
            ui.set_height(46.);
            let copy = l("复制配置");
            let available = ui.available_width();
            let width = super::action_width(ui, copy, super::Role::Secondary);
            let compact = available < width + 236.;
            let reserve = if compact { super::TOOL_BUTTON.x } else { width };
            let detail =
                (available - reserve - super::TOOL_BUTTON.x - 2. * ui.spacing().item_spacing.x)
                    .max(64.);
            ui.allocate_ui_with_layout(
                egui::vec2(detail, 44.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(detail);
                    ui.spacing_mut().item_spacing.y = 2.;
                    let name = ui.add(egui::Label::new(super::bold(&item.name, 14.)).truncate());
                    if name.intrinsic_size.is_some_and(|s| s.x > name.rect.width()) {
                        name.on_hover_text(&item.name);
                    }
                    let id = item.label();
                    let client = l(item.client.title());
                    let text = if item.name == client {
                        id.clone()
                    } else {
                        format!("{client} · {id}")
                    };
                    ui.add(egui::Label::new(egui::RichText::new(text).small().weak()).truncate())
                        .on_hover_text(format!(
                            "{} · {} {id}\n{}",
                            client,
                            l("配对编号"),
                            l("配对编号固定，会话号随连接变化。")
                        ));
                },
            );
            let title = format!(
                "{}\n{}",
                l("复制「{name}」配置").replace("{name}", &item.name),
                l("共用此配置会共享配对授权。")
            );
            let hit = if compact {
                super::icon_button(ui, "copy-path", &title, super::TOOL_BUTTON)
            } else {
                super::action(ui, copy, super::Role::Secondary).on_hover_text(title)
            };
            if hit.clicked() {
                *selected = Some(item.key);
                self.copy(ui, item.config());
            }
            self.more(ui, Some(item), selected);
        });
    }
    fn copy(&mut self, ui: &mut Ui, config: Option<String>) {
        self.failed = config.is_none();
        if let Some(config) = config {
            // feedback::dispatch reports success only after the OS clipboard accepts the text.
            ui.ctx().copy_text(config);
        }
    }
    fn more(&mut self, ui: &mut Ui, item: Option<&Agent>, selected: &mut Option<Identity>) {
        let hit = super::icon_button(ui, "more-actions", l("更多操作"), super::TOOL_BUTTON);
        #[cfg(test)]
        if item.is_some_and(|a| Some(a.key) == *selected) {
            self.more_pos = hit.rect.center();
        }
        egui::Popup::menu(&hit)
            .gap(5.)
            .frame(theme::popup(ui))
            .show(|ui| {
                let labels = [l("重命名"), l("复制普通配置"), l("删除")];
                let menu = super::MenuWidth::fit(ui, &labels);
                if let Some(a) = item
                    && menu.item(ui, "rename", labels[0]).clicked()
                {
                    *selected = Some(a.key);
                    self.name.clone_from(&a.name);
                    self.mode = Mode::Rename;
                    self.focus_name = true;
                    ui.close();
                }
                if menu
                    .item(ui, "copy-path", labels[1])
                    .on_hover_text(l("仅当前会话有效，重连后重新申请。"))
                    .clicked()
                {
                    let client = item.map_or(self.client, |a| a.client);
                    self.copy(ui, client.ordinary());
                    ui.close();
                }
                if let Some(a) = item {
                    ui.separator();
                    if menu.item(ui, "trash", labels[2]).clicked() {
                        *selected = Some(a.key);
                        self.mode = Mode::Remove;
                        ui.close();
                    }
                }
            });
    }
}
fn row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    theme::control_row(ui, |ui| {
        let w = (ui.available_width() * 0.27).clamp(72., 108.);
        ui.allocate_ui_with_layout(
            egui::vec2(w, theme::CONTROL),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(w);
                ui.label(label);
            },
        );
        add(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        ops_lab::{click, frame, scene},
        test_frame::Capture,
    };
    type Check = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn named_agent_form_creates_copies_renames_and_removes() -> Check {
        use std::time::{Duration, Instant};
        let root = std::env::temp_dir().join(format!("fdshell-pairing-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        let (vault, _) = Vault::test_store(root.clone())?;
        let vault = Arc::new(vault);
        let ctx = scene();
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut manager = Manager::default();
        let mut hub = Hub::default();
        let mut poll = |manager: &mut Manager| -> Check {
            let start = Instant::now();
            while !manager.poll(&ctx, &rt, Some(&vault), &mut hub) || manager.pending.is_some() {
                if start.elapsed() > Duration::from_secs(5) || manager.error.is_some() {
                    return Err("save or load failed".into());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(manager.error.is_none());
            Ok(())
        };
        let mut editor = Editor::default();
        poll(&mut manager)?;
        let mut tap = |manager: &mut Manager, editor: &mut Editor, title: &str| -> Check {
            if matches!(title, "重命名" | "删除") {
                let pos = editor.more_pos;
                assert_ne!(pos, egui::Pos2::ZERO);
                for pressed in [true, false] {
                    frame(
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
                        |ui| editor.show(ui, manager, &rt, Some(&vault)),
                    );
                }
            }
            if title == "Enter" {
                let enter = egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    modifiers: Default::default(),
                    pressed: true,
                    repeat: false,
                };
                assert!(ctx.memory(|m| m.focused().is_some()));
                frame(
                    &ctx,
                    vec![egui::Event::Ime(egui::ImeEvent::Enabled), enter.clone()],
                    |ui| editor.show(ui, manager, &rt, Some(&vault)),
                );
                assert!(manager.pending.is_none());
                for events in [
                    vec![egui::Event::Ime(egui::ImeEvent::Preedit("yun".into()))],
                    vec![
                        egui::Event::Ime(egui::ImeEvent::Commit("运维".into())),
                        enter.clone(),
                    ],
                    vec![egui::Event::Ime(egui::ImeEvent::Disabled)],
                ] {
                    frame(&ctx, events, |ui| {
                        editor.show(ui, manager, &rt, Some(&vault))
                    });
                    assert!(manager.pending.is_none());
                    assert!(ctx.memory(|m| m.focused().is_some()));
                }
                assert_eq!(editor.name, "运维");
                frame(&ctx, vec![egui::Event::Text("助手".into()), enter], |ui| {
                    editor.show(ui, manager, &rt, Some(&vault))
                });
                assert!(manager.pending.is_some());
            } else {
                click(&ctx, title, |ui| {
                    editor.show(ui, manager, &rt, Some(&vault))
                })?;
            }
            poll(manager)?;
            frame(&ctx, vec![], |ui| {
                editor.show(ui, manager, &rt, Some(&vault))
            });
            Ok(())
        };
        frame(&ctx, vec![], |ui| {
            editor.show(ui, &mut manager, &rt, Some(&vault))
        });
        editor.name = "开发助手".into();
        tap(&mut manager, &mut editor, "创建 Agent")?;
        let first = manager.selected.ok_or("selection")?;
        for _ in 0..2 {
            tap(&mut manager, &mut editor, "复制配置")?;
            assert!(!editor.failed && manager.selected == Some(first));
        }
        tap(&mut manager, &mut editor, "重命名")?;
        editor.name = "开发测试".into();
        tap(&mut manager, &mut editor, "保存名称")?;
        assert!(manager.selected == Some(first));
        tap(&mut manager, &mut editor, "新建 Agent")?;
        tap(&mut manager, &mut editor, "Enter")?;
        assert_eq!(vault.agents()?.entries[1].name, "运维助手");
        assert_ne!(manager.selected, Some(first));
        tap(&mut manager, &mut editor, "删除")?;
        tap(&mut manager, &mut editor, "取消")?;
        assert_eq!(vault.agents()?.entries.len(), 2);
        tap(&mut manager, &mut editor, "删除")?;
        tap(&mut manager, &mut editor, "确认删除")?;
        assert!(manager.selected == Some(first));
        assert_eq!(vault.agents()?.entries[0].name, "开发测试");
        drop(rt);
        drop(vault);
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    #[ignore = "GPU render of Agent creation and named config"]
    fn agent_capture() -> Check {
        let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        for (title, theme_id, width, ppp) in [
            ("new", egui::Theme::Light, 400., 1.25),
            ("named", egui::Theme::Dark, 400., 1.25),
            ("compact", egui::Theme::Light, 305., 1.5),
        ] {
            let mut data = Directory::default();
            let mut selected = None;
            if title != "new" {
                selected = data.update(Change::Create(
                    PairedClient::Codex,
                    if title == "compact" {
                        "云平台运维助手一二三四五六七八九十开发测试助手".into()
                    } else {
                        "开发助手".into()
                    },
                ))?;
            }
            let mut editor = Editor::default();
            let ctx = scene();
            ctx.set_theme(theme_id);
            let mut capture = Capture::new(&rt, &ctx)?;
            let path = root.join(format!("agent-{title}.png"));
            for i in 0..4 {
                let mut raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 300.),
                    )),
                    ..Default::default()
                };
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp);
                let out = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(8., 5.);
                        ui.spacing_mut().interact_size.y = theme::CONTROL;
                        ui.heading(l("MCP 与 Agent"));
                        ui.add_space(10.);
                        editor.form(ui, &data, &mut selected);
                        ui.add_space(10.);
                        ui.strong(l("在线客户端"));
                        assert!(ui.min_rect().right() <= width + 0.5);
                    });
                });
                capture.push(&ctx, &out, (i == 3).then_some(path.as_path()))?;
            }
        }
        Ok(())
    }
    #[test]
    #[ignore = "GPU capture of the full MCP settings pane"]
    fn settings_capture() -> Check {
        use std::time::{Duration, Instant};
        let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
        for (name, dark, width, height, scale) in [
            ("empty", false, 850., 660., 1.25),
            ("list", true, 850., 660., 1.25),
            ("list-narrow", false, 635., 500., 1.5),
        ] {
            let home =
                std::env::temp_dir().join(format!("fdshell-preview-{name}-{}", std::process::id()));
            std::fs::create_dir(&home)?;
            {
                let (vault, mut book) = Vault::test_store(home.clone())?;
                let mut data = Directory::default();
                if name != "empty" {
                    data.update(Change::Create(PairedClient::Codex, "开发助手".into()))?;
                    data.update(Change::Create(PairedClient::WorkBuddy, "运维助手".into()))?;
                    data.update(Change::Create(PairedClient::Json, "测试助手".into()))?;
                    vault.save_agents(&data)?;
                }
                book.disable_updates = true;
                book.dark = Some(dark);
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let ctx = scene();
                let mut app =
                    crate::Desktop::from_book(rt, &ctx, Some(Arc::new(vault)), book, String::new());
                let start = Instant::now();
                while !app.journal.as_ref().is_some_and(Hub::available)
                    || !app
                        .shell
                        .agents
                        .poll(&ctx, &app.runtime, app.vault.as_ref(), &mut app.mcp)
                {
                    if start.elapsed() > Duration::from_secs(5) {
                        return Err("could not load settings".into());
                    }
                    std::thread::sleep(Duration::from_millis(8));
                }
                app.show_settings();
                app.shell.settings.as_mut().ok_or("no dialog")?.section = 2;
                let mut capture = Capture::new(&app.runtime, &ctx)?;
                let path = root.join(format!("agent-settings-{name}.png"));
                for i in 0..9 {
                    let mut raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, height),
                        )),
                        time: Some(0.1 * i as f64),
                        ..Default::default()
                    };
                    raw.viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .native_pixels_per_point = Some(scale);
                    let out = ctx.run(raw, |ctx| app.preferences(ctx));
                    capture.push(&ctx, &out, (i == 8).then_some(path.as_path()))?;
                }
            }
            for _ in 0..30 {
                if std::fs::remove_dir_all(&home).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!home.exists());
        }
        Ok(())
    }
}
