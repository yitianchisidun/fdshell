//! Exercise workspace frames. Only the explicit VM test opens a connection.
use super::*;
use egui::{Modifiers, PointerButton, pos2};

impl Desktop {
    /// Keep the system known_hosts and the user's identities outside this test.
    /// The caller passes the resulting draft to the isolated loopback probe.
    pub(crate) fn ssh_loopback_profile(port: u16) -> Result<Profile, &'static str> {
        use crate::ui::ops_lab::{click, frame};
        let ctx = egui::Context::default();
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .map_err(|_| "runtime")?;
        let mut desktop = Self::from_book(rt, &ctx, None, Default::default(), String::new());
        desktop.draft = Some(Profile::new("ssh"));
        let name_hint = crate::locale::tr(desktop.zh, "留空使用主机地址", "Defaults to host");
        let mut form = |ui: &mut Ui| {
            ui.set_width(504.);
            desktop.form(ui);
        };
        for (hint, text) in [
            (name_hint, "fixture".into()),
            ("app.example.com", "127.0.0.1".into()),
            ("22", port.to_string()),
            (l("用户名"), "fixture".into()),
        ] {
            click(&ctx, hint, &mut form).map_err(|_| hint)?;
            let all = Event::Key {
                key: Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            };
            frame(&ctx, vec![all, Event::Text(text)], &mut form);
        }
        let p = desktop.draft.take().ok_or("missing SSH draft")?;
        assert_eq!(p.host, "127.0.0.1");
        assert_eq!(p.port, port);
        assert_eq!(p.user, "fixture");
        assert_eq!(p.name, "fixture");
        assert!(p.valid() && !p.mcp_access && !p.has_password());
        Ok(p)
    }
}

#[test]
fn blank_ssh_form_accepts_local_target() -> Result<(), &'static str> {
    Desktop::ssh_loopback_profile(23456).map(drop)
}

mod split;
mod vm;

struct Session {
    ctx: egui::Context,
    desktop: Desktop,
    profile: Profile,
}

impl Session {
    fn closed(idle: bool) -> std::io::Result<Self> {
        let ctx = egui::Context::default();
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut desktop = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
        let mut profile = Profile::new("ssh");
        profile.id = 11;
        profile.host = "example.invalid".into();
        desktop.book.profiles.push(profile.clone());
        desktop.selected = Some(profile.id);
        desktop.connect_terminal(&ctx, profile.clone());
        desktop
            .terminals
            .get_mut(&11)
            .ok_or_else(|| std::io::Error::other("missing session"))?
            .simulate_disconnect(idle);
        desktop.poll_terminals(&ctx);
        let mut s = Self {
            ctx,
            desktop,
            profile,
        };
        s.frame(vec![]);
        Ok(s)
    }

    fn frame(&mut self, events: Vec<Event>) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(880., 500.),
            )),
            events,
            ..Default::default()
        };
        let _ = self.ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                self.desktop.ssh_workspace(ui, self.profile.clone())
            });
        });
    }

    fn click(&mut self, pos: egui::Pos2, button: PointerButton) {
        self.frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.frame(vec![]);
    }

    fn status(&self) -> Status {
        self.desktop.terminals[&11].status()
    }
}

fn enter(modifiers: Modifiers) -> Event {
    Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn reconnect_from_focused_terminal() -> std::io::Result<()> {
    for idle in [true, false] {
        let mut s = Session::closed(idle)?;
        s.click(pos2(160., 190.), PointerButton::Primary);
        assert!(s.ctx.memory(|m| m.has_focus(terminal_id(11))));
        s.frame(vec![enter(Modifiers::NONE)]);
        assert!(s.status() == Status::Connecting);
        assert!(!s.ctx.input(|i| i.key_pressed(Key::Enter)));
    }
    Ok(())
}

#[test]
fn reconnect_menu_opens_and_accepts_selection() -> std::io::Result<()> {
    let mut s = Session::closed(true)?;
    s.click(pos2(132., 90.), PointerButton::Secondary);
    let id = egui::Id::new(("reconnect", 11u64));
    let menu = s
        .ctx
        .read_response(id)
        .ok_or_else(|| std::io::Error::other("menu missing"))?;
    assert!(s.status() == Status::Closed);
    s.click(menu.rect.center(), PointerButton::Primary);
    assert!(s.status() == Status::Connecting);
    Ok(())
}

#[test]
fn reconnect_does_not_take_foreign_focus_or_shortcuts() -> std::io::Result<()> {
    let mut s = Session::closed(true)?;
    s.ctx
        .memory_mut(|m| m.request_focus(egui::Id::new("search")));
    s.frame(vec![enter(Modifiers::NONE)]);
    assert!(s.status() == Status::Closed);
    let mut s = Session::closed(false)?;
    s.frame(vec![enter(Modifiers::CTRL)]);
    assert!(s.status() == Status::Closed);
    Ok(())
}

#[test]
fn reconnect_on_notice_click_and_unfocused_pane() -> std::io::Result<()> {
    let mut s = Session::closed(true)?;
    let notice = s
        .ctx
        .read_response(terminal_id(11).with("notice"))
        .ok_or_else(|| std::io::Error::other("notice missing"))?;
    s.click(notice.rect.center(), PointerButton::Primary);
    assert!(s.status() == Status::Connecting);

    let mut s = Session::closed(false)?;
    s.frame(vec![enter(Modifiers::NONE)]);
    assert!(s.status() == Status::Connecting);
    Ok(())
}

#[test]
fn reconnect_skips_repeat_and_unrelated_popups() -> std::io::Result<()> {
    let mut s = Session::closed(true)?;
    s.ctx
        .memory_mut(|m| m.request_focus(terminal_id(11).with("notice")));
    // egui derives repeat from the previous frame's pressed keys.
    s.frame(vec![enter(Modifiers::SHIFT)]);
    s.frame(vec![enter(Modifiers::NONE)]);
    assert!(s.status() == Status::Closed);
    let mut s = Session::closed(true)?;
    egui::Popup::open_id(&s.ctx, egui::Id::new("another menu"));
    s.frame(vec![enter(Modifiers::NONE)]);
    assert!(s.status() == Status::Closed);
    Ok(())
}
