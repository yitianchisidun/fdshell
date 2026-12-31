//! Local tabs own their processes. Their IDs are never connection IDs.
use super::{Desktop, Tab, Ui, egui, l};
use crate::terminal::{LocalShell, Status, Terminal};
use crate::ui::{chrome, console, loading_content, primary, ssh, theme};

pub(super) struct Session {
    shell: LocalShell,
    pub(super) terminal: Terminal,
}

impl Session {
    pub(super) fn live(&self) -> bool {
        matches!(
            self.terminal.status(),
            Status::Interactive | Status::Connecting
        )
    }
}

impl Desktop {
    pub(in crate::ui) fn terminal_limit(&self) -> bool {
        self.terminals.len() + self.shell.tabs.local.len() >= 8
    }

    pub(super) fn local_live(&self, id: u64) -> bool {
        self.shell.tabs.local.get(&id).is_some_and(Session::live)
    }

    pub(in crate::ui) fn open_local(&mut self, ctx: &egui::Context, shell: LocalShell) {
        if self.committing
            || self.saving.is_some()
            || self.draft.is_some()
            || self.shell.tabs.pending.is_some()
            || self.shell.settings.is_some()
        {
            return;
        }
        if self.terminal_limit() {
            self.notice = "最多同时打开 8 个内嵌终端。".into();
            return;
        }
        let tabs = &mut self.shell.tabs;
        tabs.local_serial += 1;
        let id = tabs.local_serial;
        let title = shell.title(id);
        let terminal = Terminal::local(&self.runtime, ctx.clone(), shell, title);
        tabs.local.insert(id, Session { shell, terminal });
        tabs.open(Tab::Local(id));
        self.focus_local(id);
    }

    pub(super) fn focus_local(&mut self, id: u64) {
        if !self.shell.tabs.local.contains_key(&id) {
            return;
        }
        self.select(None);
        self.shell.audit = false;
        self.shell.tabs.active_local = Some(id);
        if let Some(session) = self.shell.tabs.local.get_mut(&id) {
            session.terminal.focus = true;
        }
    }

    pub(in crate::ui) fn poll_local(&mut self, ctx: &egui::Context) {
        let current = self.shell.tabs.active_local;
        let visible = !self.shell.audit
            && self.shell.settings.is_none()
            && !ctx.input(|i| i.viewport().minimized == Some(true));
        for (&id, session) in &mut self.shell.tabs.local {
            let terminal = &mut session.terminal;
            let show = visible && current == Some(id);
            if terminal.set_visible(show) {
                if show {
                    terminal.focus = true;
                } else if current != Some(id) {
                    terminal.view = Default::default();
                }
            }
        }
    }

    pub(in crate::ui) fn local_workspace(&mut self, ui: &mut Ui, id: u64) {
        let enabled = ui.is_enabled()
            && self.draft.is_none()
            && !self.library.open
            && self.shell.settings.is_none()
            && self.shell.tabs.pending.is_none()
            && self.shell.tabs.delete.is_none()
            && !egui::Popup::is_any_open(ui.ctx());
        let Some(session) = self.shell.tabs.local.get_mut(&id) else {
            return;
        };
        let owner = egui::Id::new(("local-terminal", id)).value();
        let t = &mut session.terminal;
        let enabled =
            enabled && (t.view.paste.is_some() || ui.memory(|m| m.top_modal_layer().is_none()));
        let status = t.status();
        let viewport = ui.available_size();
        if status == Status::Connecting {
            ssh::fit_pending(ui, t, viewport);
            loading_content(ui, false);
            return;
        }
        let live = status == Status::Interactive;
        t.was_live |= live;
        let mut retry = false;
        if live {
            let allow_find = enabled && t.view.paste.is_none();
            t.focus |= console::bar(ui, owner, &mut t.view, allow_find);
        } else {
            retry = enabled && ssh::retry_enter(ui, owner);
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if let Status::Failed(reason) = status {
                            ui.colored_label(theme::colors(ui).failure, l(reason));
                        } else {
                            ui.label(l("本地终端已退出。"));
                        }
                        retry |= ui
                            .add_enabled_ui(enabled, |ui| primary(ui, l("重新打开")))
                            .inner;
                    });
                });
        }
        if retry {
            *t = Terminal::local(
                &self.runtime,
                ui.ctx().clone(),
                session.shell,
                t.paste_target.clone(),
            );
            return;
        }
        let scroll = egui::ScrollArea::both()
            .id_salt(owner)
            .show(ui, |ui| ssh::paint(ui, t, owner, enabled && live, viewport));
        chrome::protect_scroll(ui.ctx(), &scroll);
        if !scroll.inner {
            crate::ui::feedback::post(
                ui.ctx(),
                crate::ui::feedback::Tone::Warning,
                "终端忙或连接已断开，未发送。",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        ops_lab::{click, frame, scene},
        tabs::CloseTarget,
    };

    #[test]
    fn local_terminal_keys_stay_with_the_focused_tab() -> Result<(), Box<dyn std::error::Error>> {
        use egui::{Event, Key, Modifiers};
        let ctx = scene();
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let mut open = |shell| -> Result<_, &'static str> {
            app.open_local(&ctx, shell);
            let id = app.shell.tabs.active_local.ok_or("local tab")?;
            let t = &mut app
                .shell
                .tabs
                .local
                .get_mut(&id)
                .ok_or("local session")?
                .terminal;
            t.simulate_live();
            t.screen
                .lock()
                .map_err(|_| "parser")?
                .process(b"fixture@host:~$ docker lo");
            Ok((id, t.capture_input()))
        };
        let (_, mut old) = open(LocalShell::PowerShell)?;
        let (id, mut active) = open(LocalShell::Cmd)?;
        for _ in 0..3 {
            frame(&ctx, vec![], |ui| app.local_workspace(ui, id));
        }
        assert!(app.shell.tabs.local[&id].terminal.hints.items.is_empty());
        let key = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let events = vec![
            Event::Text("测试".into()),
            key(Key::Tab, Modifiers::NONE),
            key(Key::ArrowUp, Modifiers::NONE),
            key(Key::C, Modifiers::CTRL),
            key(Key::L, Modifiers::CTRL),
            key(Key::Enter, Modifiers::NONE),
        ];
        frame(&ctx, events, |ui| app.local_workspace(ui, id));
        for packet in ["测试".as_bytes(), b"\t", b"\x1b[A", b"\x03", b"\x0c", b"\r"] {
            assert_eq!(active.try_recv()?.as_slice(), packet);
        }
        assert!(old.try_recv().is_err());
        app.shell.tabs.pending = Some(CloseTarget::Tab(Tab::Local(id)));
        frame(&ctx, vec![Event::Text("blocked".into())], |ui| {
            app.local_workspace(ui, id)
        });
        assert!(active.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn local_terminal_tabs_are_not_connections() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = scene();
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let serial = app.book.serial;
        app.open_local(&ctx, LocalShell::PowerShell);
        app.open_local(&ctx, LocalShell::PowerShell);
        app.open_local(&ctx, LocalShell::Cmd);
        let one = Tab::Local(1);
        let two = Tab::Local(2);
        assert_ne!(app.label_for(one).1, app.label_for(two).1);
        assert!(app.matches_tab(one, "powershell"));
        assert_eq!(app.selected_tab(), Some(Tab::Local(3)));
        app.choose_tab(&ctx, one);
        assert_eq!(app.selected_tab(), Some(one));
        assert!(app.ssh_session().is_none() && app.selected.is_none());
        assert!(app.terminals.is_empty() && app.shell.tabs.sessions.is_empty());
        assert!(app.tab_profile(one).is_none() && app.book.profiles.is_empty());
        assert_eq!(app.book.serial, serial);
        assert!(app.any_session());
        app.request_close(&ctx, two);
        assert_eq!(app.shell.tabs.pending, Some(CloseTarget::Tab(two)));
        app.approve_disconnect(&ctx, CloseTarget::Tab(two));
        assert_eq!(app.selected_tab(), Some(one));
        assert!(!app.shell.tabs.local.contains_key(&2));
        for _ in 0..7 {
            app.open_local(&ctx, LocalShell::Cmd);
        }
        assert_eq!(app.shell.tabs.local.len(), 8);
        assert_eq!(app.notice, "最多同时打开 8 个内嵌终端。");
        app.shell.tabs.pending = Some(CloseTarget::Window);
        app.approve_disconnect(&ctx, CloseTarget::Window);
        assert!(!app.any_session() && app.shell.tabs.local.is_empty());
        Ok(())
    }

    #[test]
    #[cfg(windows)]
    fn local_terminal_new_menu_and_enter_reopen() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = scene();
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut app = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        app.group = crate::ui::Category::All;
        let mut draw = |ui: &mut Ui| app.create_menu(ui, false);
        click(&ctx, l("新建连接或本地终端"), &mut draw)?;
        click(&ctx, LocalShell::Cmd.label(), &mut draw)?;
        let id = app.shell.tabs.active_local.ok_or("no local tab")?;
        let t = &mut app
            .shell
            .tabs
            .local
            .get_mut(&id)
            .ok_or("missing session")?
            .terminal;
        t.simulate_disconnect(false);
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, vec![], |ui| app.local_workspace(ui, id));
        frame(&ctx, vec![enter], |ui| app.local_workspace(ui, id));
        assert!(app.local_live(id));
        assert_eq!(app.shell.tabs.local.len(), 1);
        assert!(app.draft.is_none() && app.book.profiles.is_empty());
        Ok(())
    }
}
