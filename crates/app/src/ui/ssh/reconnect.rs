//! Exercise workspace frames. Only the explicit VM test opens a connection.
use super::*;
use egui::{Modifiers, PointerButton, pos2};

impl Desktop {
    /// Only called by the disposable loopback fixture. Use the normal editor,
    /// encrypted store and post-save reconnect path, with an isolated keypair.
    pub(crate) fn bind_loopback_from_terminal(
        p: &Profile,
        root: &std::path::Path,
    ) -> Result<Profile, Box<dyn std::error::Error>> {
        use crate::ui::ops_lab::{click, frame, scene};
        use std::time::{Duration, Instant};
        assert_eq!(p.host, "127.0.0.1");
        let root = root.join("binding_test");
        let (vault, mut book) = crate::storage::Vault::test_store(root.clone())?;
        let id = book.put(p.clone()).ok_or("insert profile")?;
        let ctx = scene();
        let mut app = Self::from_book(
            tokio::runtime::Runtime::new()?,
            &ctx,
            Some(std::sync::Arc::new(vault)),
            book,
            String::new(),
        );
        crate::ui::theme::reduce_motion(&ctx, true);
        app.select(Some(id));
        app.connection_action(&ctx, id, crate::ui::tabs::Action::Edit);
        let draft = app.draft.as_ref().ok_or("no draft")?;
        app.check.begin_identity(draft, &app.runtime, &ctx, true);
        let start = Instant::now();
        let mut render = |ui: &mut Ui| app.profile_body(ui, true);
        loop {
            let out = frame(&ctx, vec![], &mut render);
            if out.shapes.iter().any(
                |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==l("信任并连接")),
            ) {
                break;
            }
            if start.elapsed() > Duration::from_secs(17) {
                return Err("review not visible".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        click(&ctx, l("已核对，当前指纹一致"), &mut render)?;
        click(&ctx, l("信任并连接"), &mut render)?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(22) {
            if app.draft.is_some() {
                frame(&ctx, vec![], |ui| {
                    app.profile_body(ui, app.saving.is_none())
                });
            }
            app.poll(&ctx);
            if let Some(terminal) = app.terminals.get(&id) {
                match terminal.status() {
                    Status::Interactive => break,
                    Status::Failed(e) => return Err(e.into()),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        assert!(app.draft.is_none() && app.saving.is_none());
        assert!(
            app.terminals
                .get(&id)
                .is_some_and(|t| t.status() == Status::Interactive)
        );
        drop(app);
        let (_, disk) = crate::storage::Vault::test_store(root)?;
        let saved = disk
            .profiles
            .into_iter()
            .find(|x| x.id == id)
            .ok_or("missing pinned profile")?;
        assert!(saved.ssh_pin.is_some());
        Ok(saved)
    }

    pub(crate) fn review_new_ssh_draft(p: &Profile) -> crate::ui::ops_lab::TestResult {
        use crate::ui::ops_lab::{click, frame, scene};
        use std::time::{Duration, Instant};
        assert_eq!(p.host, "127.0.0.1");
        let ctx = scene();
        let mut app = Self::from_book(
            tokio::runtime::Runtime::new()?,
            &ctx,
            None,
            Default::default(),
            String::new(),
        );
        app.draft = Some(p.clone());
        app.shell.remember = true;
        let temporary = zeroize::Zeroizing::new(std::env::var("FDSHELL_FIXTURE_SECRET")?);
        app.draft_secret = temporary.clone();
        app.check.destination.edited(p, None, false);
        for confirm in [false, true] {
            click(&ctx, l("测试连接"), |ui| app.profile_body(ui, true))?;
            let start = Instant::now();
            loop {
                app.check.poll();
                let out = frame(&ctx, vec![], |ui| app.profile_body(ui, true));
                if out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text()==l("信任并测试"))) {
                    break;
                }
                if start.elapsed() > Duration::from_secs(20) {
                    return Err("draft did not enter review".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if !confirm {
                click(&ctx, l("取消"), |ui| app.profile_body(ui, true))?;
                assert!(app.draft.as_ref().is_some_and(|draft| draft.same_target(p)));
                assert!(app.check.identity.is_none() && !app.check.running());
                assert!(app.draft_secret.as_str() == temporary.as_str());
                continue;
            }
            for label in ["已核对指纹，允许此主机使用刚输入的密码", "信任并测试"]
            {
                click(&ctx, l(label), |ui| app.profile_body(ui, true))?;
            }
            let start = Instant::now();
            loop {
                frame(&ctx, vec![], |ui| app.profile_body(ui, true));
                if let Some(ok) = app.check.poll() {
                    assert!(ok);
                    break;
                }
                if start.elapsed() > Duration::from_secs(20) {
                    return Err("draft did not retest".into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(app.draft.as_ref().is_some_and(|d| d.ssh_pin.is_some()));
            assert!(app.saving.is_none() && app.book.profiles.is_empty());
        }
        Ok(())
    }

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

mod completion;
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
fn folded_file_drop_preserves_the_destination_across_frames()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::files::send::Transfer;
    for width in [880., 1280.] {
        let mut s = Session::closed(false)?;
        let id = s.profile.id;
        let t = s.desktop.terminals.get_mut(&id).ok_or("terminal")?;
        t.simulate_interactive(s.profile.clone());
        t.browser.path = "/upload".into();
        t.browser.path_input.clone_from(&t.browser.path);
        t.metrics.visible = Some(true);
        let mut frame = |init: bool, hover: bool, path: Option<&str>| {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width, 560.),
                )),
                events: vec![Event::PointerMoved(pos2(width - 26., 370.))],
                ..Default::default()
            };
            if hover {
                input.hovered_files.push(Default::default());
            }
            if let Some(name) = path {
                input.dropped_files.push(egui::DroppedFile {
                    path: Some(name.into()),
                    ..Default::default()
                });
            }
            let mut folded = false;
            let _ = s.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let key = ui.make_persistent_id(("remote_fold", id));
                    if init {
                        ui.data_mut(|d| d.insert_temp(key, true));
                    }
                    s.desktop.ssh_workspace(ui, s.profile.clone());
                    folded = ui.data(|d| d.get_temp::<bool>(key).unwrap_or_default());
                });
            });
            folded
        };
        assert!(frame(true, false, None));
        assert!(frame(false, true, None));
        assert!(frame(false, false, None)); // canceled
        assert!(frame(false, true, None));
        assert!(frame(false, false, Some("a.txt")));
        assert!(frame(false, false, Some("b.txt")));
        let t = &s.desktop.terminals[&id];
        assert!(
            matches!(t.transfer.front(),Transfer::Gathering{path,paths,shell:false,..} if path=="/upload" && paths.len()==2),
            "drop width {width}"
        );
        assert!(t.transfer.history.reveal_drop);
    }
    Ok(())
}

#[test]
fn follow_recovers_from_denied_directory_only_after_resume()
-> Result<(), Box<dyn std::error::Error>> {
    // The current-thread runtime is never polled. Inspect only the transition
    // into loading, without authenticating or contacting a server.
    let mut s = Session::closed(false)?;
    s.profile.user = "fixture".into();
    let t = s.desktop.terminals.get_mut(&11).ok_or("terminal")?;
    t.simulate_interactive(s.profile.clone());
    t.browser.read_error = Some("无法读取目录，请检查主机指纹、登录方式和 SFTP 权限。");
    t.browser.path = "/denied".into();
    t.browser.path_input.clone_from(&t.browser.path);
    t.follow.toggle();
    t.screen
        .lock()
        .map_err(|_| "parser")?
        .process(b"fixture@server:/public$ ");
    s.frame(vec![]);
    std::thread::sleep(std::time::Duration::from_millis(80));
    s.frame(vec![]);
    let t = s.desktop.terminals.get_mut(&11).ok_or("terminal")?;
    assert!(!t.browser.busy());
    t.follow.toggle();
    s.frame(vec![]);
    let files = &s.desktop.terminals[&11].browser;
    assert!(files.busy() && files.read_error.is_some());
    assert_eq!(files.path, "/denied");
    Ok(())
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

#[test]
fn first_use_requires_an_explicit_host_choice() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::ops_lab::{click, frame, scene};
    use crate::ui::test_frame::Capture;
    let key = format!("SHA256:{}", "x".repeat(43));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let root = std::env::var_os("FDSHELL_TRUST_PATH").map(std::path::PathBuf::from);
    for (n, enabled, button, wanted) in [
        (0, true, "信任并连接", Some(true)),
        (1, true, "取消", Some(false)),
        (2, false, "信任并连接", None),
    ] {
        let ctx = scene();
        ctx.set_theme(if n == 1 {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let mut capture = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
        let answer = std::cell::Cell::new(None);
        let mut paint = |ui: &mut Ui| {
            ui.set_width(if n == 1 { 310. } else { 460. });
            ui.spacing_mut().item_spacing.y = 10.;
            ui.monospace("fixture@127.0.0.1:2222");
            if let Some(choice) = host_prompt(ui, &key, enabled) {
                answer.set(Some(choice));
            }
        };
        for i in 0..3 {
            let events = if i == 2 {
                vec![Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]
            } else {
                vec![]
            };
            let out = frame(&ctx, events, &mut paint);
            assert!(answer.get().is_none());
            if let (Some(cap), Some(root)) = (&mut capture, &root) {
                let path = root.join(format!("trust-{n}.png"));
                cap.push(&ctx, &out, (i == 2).then_some(path.as_path()))?;
            }
        }
        click(&ctx, l(button), &mut paint)?;
        assert_eq!(answer.get(), wanted);
    }
    Ok(())
}

#[test]
fn repeat_drop_dismisses_only_the_transfer_popup_and_hides_when_switching()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::files::send::Transfer;
    let mut s = Session::closed(false)?;
    let id = s.profile.id;
    let t = s.desktop.terminals.get_mut(&id).ok_or("session")?;
    t.simulate_interactive(s.profile.clone());
    t.browser.path = "/upload".into();
    t.browser.path_input = "/upload".into();
    t.metrics.visible = Some(false);
    let frame = |s: &mut Session, path: Option<&str>| {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1050., 650.),
            )),
            events: vec![Event::PointerMoved(pos2(990., 310.))],
            ..Default::default()
        };
        if let Some(path) = path {
            input.dropped_files.push(egui::DroppedFile {
                path: Some(path.into()),
                ..Default::default()
            });
        }
        let _ = s.ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .show(ctx, |ui| s.desktop.ssh_workspace(ui, s.profile.clone()));
        });
    };
    frame(&mut s, Some("first.bin"));
    let expire = |s: &mut Session| -> Result<(), Box<dyn std::error::Error>> {
        let t = s.desktop.terminals.get_mut(&id).ok_or("session")?;
        let b = t.transfer.live.back_mut().ok_or("batch")?;
        if let Transfer::Gathering { until, .. } = &mut b.state {
            *until = std::time::Instant::now();
        }
        Ok(())
    };
    expire(&mut s)?;
    frame(&mut s, None);
    assert!(egui::Popup::is_any_open(&s.ctx));
    frame(&mut s, Some("next-folder"));
    let q = &s.desktop.terminals[&id].transfer;
    assert_eq!(q.live.len(), 2);
    assert_eq!(q.live[1].names, ["next-folder"]);
    expire(&mut s)?;
    frame(&mut s, None);
    assert!(egui::Popup::is_any_open(&s.ctx));
    s.desktop.shell.audit = true;
    assert_eq!(s.desktop.ssh_session(), None);
    s.desktop.poll_terminals(&s.ctx);
    assert!(!egui::Popup::is_any_open(&s.ctx));
    assert_eq!(s.desktop.terminals[&id].transfer.live.len(), 2);
    s.desktop.shell.audit = false;
    assert_eq!(s.desktop.ssh_session(), Some(id));
    s.desktop.active_console = Some(713);
    assert_eq!(s.desktop.ssh_session(), None);
    Ok(())
}
