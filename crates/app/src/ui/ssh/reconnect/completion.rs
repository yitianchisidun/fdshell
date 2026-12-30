//! Drive the shared SSH and container terminal with real egui pointer frames.
use super::*;
use crate::ui::ops_lab::{TestResult, frame};

pub(super) fn row(out: &egui::FullOutput, label: &str) -> Result<egui::Rect, &'static str> {
    out.shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
        .ok_or("completion row not visible")
}

pub(super) fn button(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

pub(super) fn live(
    desktop: &mut Desktop,
    ctx: &egui::Context,
    profile: &Profile,
    images: Option<&std::path::Path>,
    mut capture: Option<&mut crate::ui::test_frame::Capture>,
) -> TestResult {
    use std::time::{Duration, Instant};
    let t = &desktop.terminals[&profile.id];
    let screen = t.screen.clone();
    let wait = |expected: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !screen
            .lock()
            .is_ok_and(|s| s.screen().contents().trim_end().ends_with(expected))
        {
            assert!(Instant::now() < deadline, "missing PTY echo: {expected}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    // Alpine's default prompt omits the user. Change only this disposable ash.
    assert!(t.send(b"PS1='fixture@alpine-ssh:~$ '\r".to_vec()));
    wait("fixture@alpine-ssh:~$");
    let mut draw =
        |events, label: Option<&str>| -> Result<egui::FullOutput, Box<dyn std::error::Error>> {
            let out = frame(ctx, events, |ui| desktop.ssh_workspace(ui, profile.clone()));
            if let Some(cap) = capture.as_mut() {
                let path = images.zip(label).map(|(dir, file)| dir.join(file));
                cap.push(ctx, &out, path.as_deref())?;
            }
            Ok(out)
        };
    let id = terminal_id(profile.id);
    let pos = ctx.read_response(id).ok_or("terminal")?.rect.center();
    draw(vec![Event::PointerMoved(pos)], None)?;
    for pressed in [true, false] {
        draw(vec![button(pos, pressed)], None)?;
    }
    let key = |key, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let prompt_width = "fixture@alpine-ssh:~$ ".len() as u16;
    let at = |offset: u16| -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let parser = screen.lock().map_err(|_| "PTY")?;
            let col = parser.screen().cursor_position().1;
            drop(parser);
            if col == prompt_width + offset {
                return Ok(());
            }
            assert!(
                Instant::now() < deadline,
                "cursor at {col}, expected prompt + {offset}"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    };
    draw(vec![Event::Paste("thing/product/Z99".into())], None)?;
    wait("fixture@alpine-ssh:~$ thing/product/Z99");
    draw(vec![key(Key::A, Modifiers::CTRL)], None)?;
    at(0)?;
    draw(vec![key(Key::ArrowRight, Modifiers::NONE)], None)?;
    at(1)?;
    draw(vec![key(Key::ArrowLeft, Modifiers::NONE)], None)?;
    at(0)?;
    draw(vec![key(Key::E, Modifiers::CTRL)], None)?;
    at(17)?;
    let out = draw(vec![], Some("ssh-click-before.png"))?;
    let point = row(&out, "Z")?.center();
    draw(vec![Event::PointerMoved(point)], None)?;
    draw(vec![button(point, true)], None)?;
    draw(vec![button(point, false)], None)?;
    at(14)?;
    // Hit the very same cell again, this time from the start of the line.
    draw(vec![key(Key::A, Modifiers::CTRL)], None)?;
    at(0)?;
    draw(vec![button(point, true)], None)?;
    draw(vec![button(point, false)], None)?;
    at(14)?;
    draw(vec![Event::Text("mid/".into())], None)?;
    wait("fixture@alpine-ssh:~$ thing/product/mid/Z99");
    at(18)?;
    draw(vec![], Some("ssh-click-position.png"))?;
    draw(vec![key(Key::E, Modifiers::CTRL)], None)?;
    at(21)?;
    draw(vec![key(Key::U, Modifiers::CTRL)], None)?;
    wait("fixture@alpine-ssh:~$");
    eprintln!(
        "SSH VM: pasted command, Ctrl+A, Right, Left, Ctrl+E, click, insert and clear without Enter"
    );
    // The command spans two physical rows. Click into the first one.
    let width = screen.lock().map_err(|_| "screen")?.screen().size().1.get();
    let long = format!("tmp/Q{}", "x".repeat(usize::from(width)));
    draw(vec![Event::Paste(long)], None)?;
    at(5)?;
    let out = draw(vec![], Some("ssh-wrapped-before.png"))?;
    let target = row(&out, "Q")?.center();
    draw(vec![Event::PointerMoved(target)], None)?;
    draw(vec![button(target, true)], None)?;
    draw(vec![button(target, false)], None)?;
    at(4)?;
    draw(vec![Event::Text("a".into())], None)?;
    wait(&"x".repeat(12));
    at(5)?;
    assert!(
        screen
            .lock()
            .map_err(|_| "PTY")?
            .screen()
            .contents()
            .contains("tmp/aQ")
    );
    draw(vec![], Some("ssh-wrapped-edit.png"))?;
    draw(vec![key(Key::E, Modifiers::CTRL)], None)?;
    at(6)?;
    draw(vec![key(Key::U, Modifiers::CTRL)], None)?;
    wait("fixture@alpine-ssh:~$");
    eprintln!("SSH VM: click and insert across a soft wrap without Enter");
    draw(vec![Event::Text("docker lo".into())], None)?;
    wait("fixture@alpine-ssh:~$ docker lo");
    for _ in 0..4 {
        draw(vec![], None)?;
        std::thread::sleep(Duration::from_millis(45));
    }
    let out = draw(vec![], None)?;
    row(&out, "docker load")?;
    let line = row(&out, "docker logs")?;
    let pos = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t)
                if t.pos.x > line.right()
                    && (t.pos.y + t.galley.size().y / 2. - line.center().y).abs() < 2. =>
            {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .ok_or("command description")?;
    draw(vec![Event::PointerMoved(pos)], None)?;
    draw(vec![], Some("ssh-completion.png"))?;
    for pressed in [true, false] {
        draw(vec![button(pos, pressed)], None)?;
    }
    assert!(ctx.memory(|m| m.has_focus(id)));
    wait("fixture@alpine-ssh:~$ docker logs");
    draw(vec![Event::Text(" -f".into())], None)?;
    wait("fixture@alpine-ssh:~$ docker logs -f");
    draw(vec![], Some("ssh-completed.png"))?;
    // Clear the editable command without submitting it.
    assert!(desktop.terminals[&profile.id].send(vec![0x15]));
    wait("fixture@alpine-ssh:~$");
    eprintln!("SSH VM: click docker logs description, edit suffix and clear without Enter");
    // Force an actual four-column layout while a long command is editable.
    // No packet may resize either ConPTY or the remote shell, even briefly.
    let t = &desktop.terminals[&profile.id];
    let command = "docker load -i geoserver-3.0.3-linux-amd64.tar";
    assert!(t.send(command.as_bytes().to_vec()));
    wait(&format!("fixture@alpine-ssh:~$ {command}"));
    let grid = t.watch_grid();
    let original = screen.lock().map_err(|_| "PTY")?.screen().contents();
    for _ in 0..2 {
        let t = desktop.terminals.get_mut(&profile.id).ok_or("terminal")?;
        let out = frame(ctx, vec![], |ui| {
            let (_, cell) = terminal_font(ui, t.zoom.size());
            let size = vec2(24. + 4.5 * cell.x, ui.available_height());
            assert_eq!(grid_size(size, cell).1, 4);
            ui.set_width(size.x);
            assert!(paint(ui, t, profile.id, true, size));
        });
        if let Some(cap) = capture.as_mut() {
            cap.push(ctx, &out, None)?;
        }
        assert!(!grid.has_changed()?);
        std::thread::sleep(Duration::from_millis(80));
    }
    let out = frame(ctx, vec![], |ui| desktop.ssh_workspace(ui, profile.clone()));
    if let (Some(cap), Some(dir)) = (capture, images) {
        cap.push(ctx, &out, Some(&dir.join("ssh-grid-restored.png")))?;
    }
    assert_eq!(
        screen.lock().map_err(|_| "PTY")?.screen().contents(),
        original
    );
    assert!(desktop.terminals[&profile.id].send(vec![0x15]));
    wait("fixture@alpine-ssh:~$");
    eprintln!(
        "SSH VM: transient four-column frames preserved PTY size, scrollback text and editable line"
    );
    Ok(())
}

// A current-thread runtime is never polled. Capture only the PTY input channel.
fn simulate(mut check: impl FnMut(&egui::Context, &mut Terminal) -> TestResult) -> TestResult {
    let rt = tokio::runtime::Builder::new_current_thread().build()?;
    let ctx = egui::Context::default();
    let p = Profile::new("ssh");
    let mut term = Terminal::connect(&rt, ctx.clone(), p.clone(), Default::default());
    term.simulate_interactive(p);
    term.screen
        .lock()
        .map_err(|_| "parser")?
        .process(b"fixture@host:~$ docker lo");
    for _ in 0..3 {
        render(&ctx, &mut term, vec![]);
    }
    check(&ctx, &mut term)
}

#[test]
fn prompt_click_dispatches_only_on_release_and_drag_stays_local() -> TestResult {
    simulate(|ctx, term| {
        let mut input = term.capture_input();
        term.screen.lock().map_err(|_| "screen")?.process(b" Zabc");
        let out = render(ctx, term, vec![]);
        let pos = row(&out, "Z")?.center();
        let focus = pos + vec2(0., 65.);
        render(
            ctx,
            term,
            vec![Event::PointerMoved(focus), button(focus, true)],
        );
        render(ctx, term, vec![button(focus, false)]);
        render(ctx, term, vec![Event::PointerMoved(pos)]);
        render(ctx, term, vec![button(pos, true)]);
        assert!(input.try_recv().is_err());
        render(ctx, term, vec![button(pos, false), Event::Text("!".into())]);
        assert_eq!(input.try_recv()?.as_slice(), b"\x1b[D".repeat(4));
        assert_eq!(input.try_recv()?.as_slice(), b"!");
        render(ctx, term, vec![button(pos, true)]);
        let end = pos + vec2(21., 0.);
        render(ctx, term, vec![Event::PointerMoved(end)]);
        render(ctx, term, vec![button(end, false)]);
        assert!(term.view.selection.is_some());
        assert!(input.try_recv().is_err());
        Ok(())
    })
}

fn render(ctx: &egui::Context, term: &mut Terminal, events: Vec<Event>) -> egui::FullOutput {
    frame(ctx, events, |ui| {
        let size = ui.available_size();
        egui::ScrollArea::both().show(ui, |ui| assert!(paint(ui, term, 11, true, size)));
    })
}

#[test]
fn replaced_completion_and_foreign_focus_cannot_send_input() -> TestResult {
    simulate(|ctx, term| {
        let mut input = term.capture_input();
        let pos = row(&render(ctx, term, vec![]), "docker load")?.center();
        render(ctx, term, vec![Event::PointerMoved(pos)]);
        render(ctx, term, vec![button(pos, true)]);
        term.screen
            .lock()
            .map_err(|_| "parser")?
            .process(b"\r\x1b[Kfixture@host:~$ docker l");
        render(ctx, term, vec![button(pos, false)]);
        assert!(input.try_recv().is_err());
        let other = egui::Id::new("another terminal");
        ctx.memory_mut(|m| m.request_focus(other));
        render(ctx, term, vec![button(pos, true)]);
        assert!(!ctx.memory(|m| m.has_focus(terminal_id(11))));
        assert!(term.hints.items.is_empty() && input.try_recv().is_err());
        Ok(())
    })
}

#[test]
fn entire_completion_row_inserts_only_the_suffix_and_keeps_typing() -> TestResult {
    for (label, suffix, dx) in [
        ("docker load", "ad", 0.),
        ("docker logs", "gs", 106.),
        ("docker logs", "gs", 288.),
    ] {
        simulate(|ctx, term| {
            let mut input = term.capture_input();
            let mut render = |events| render(ctx, term, events);
            let area = row(&render(vec![]), label)?;
            let pos = if dx == 0. {
                area.center()
            } else {
                area.left_center() + vec2(dx, 0.)
            };
            render(vec![Event::PointerMoved(pos)]);
            render(vec![button(pos, true)]);
            assert!(input.try_recv().is_err());
            render(vec![button(pos, false)]);
            assert!(
                ctx.memory(|m| m.has_focus(terminal_id(11))),
                "{label} x={dx}"
            );
            assert_eq!(input.try_recv()?.as_slice(), suffix.as_bytes());
            render(vec![Event::Text(" -".into())]);
            assert_eq!(input.try_recv()?.as_slice(), b" -");
            assert!(input.try_recv().is_err());
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn negotiated_cursor_keys_and_wheel_do_not_leak_into_the_shell() -> TestResult {
    simulate(|ctx, term| {
        let mut input = term.capture_input();
        let send_mode = |t: &mut Terminal, code: &[u8]| -> TestResult {
            t.screen.lock().map_err(|_| "parser")?.process(code);
            Ok(())
        };
        let nav = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let pos = ctx
            .read_response(terminal_id(11))
            .ok_or("terminal")?
            .rect
            .center();
        let wheel = |modifiers| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0., -1.),
            modifiers,
        };
        render(ctx, term, vec![Event::PointerMoved(pos)]);
        send_mode(term, b"\x1b[?1049h\x1b[?1h")?;
        for (key, expected) in [
            (Key::ArrowDown, b"\x1bOB"),
            (Key::ArrowUp, b"\x1bOA"),
            (Key::ArrowLeft, b"\x1bOD"),
            (Key::ArrowRight, b"\x1bOC"),
            (Key::Home, b"\x1bOH"),
            (Key::End, b"\x1bOF"),
        ] {
            render(ctx, term, vec![nav(key, Modifiers::NONE)]);
            assert_eq!(input.try_recv()?.as_slice(), expected);
        }
        render(
            ctx,
            term,
            vec![
                nav(Key::ArrowDown, Modifiers::CTRL),
                nav(Key::L, Modifiers::CTRL),
            ],
        );
        assert_eq!(input.try_recv()?.as_slice(), b"\x1b[1;5B");
        assert_eq!(input.try_recv()?.as_slice(), b"\x0c");
        render(ctx, term, vec![wheel(Modifiers::NONE)]);
        assert_eq!(input.try_recv()?.as_slice(), b"\x1bOB\x1bOB\x1bOB");
        send_mode(term, b"\x1b[?1007l")?;
        render(ctx, term, vec![wheel(Modifiers::NONE)]);
        assert!(input.try_recv().is_err());
        send_mode(term, b"\x1b[?1000h\x1b[?1006h")?;
        render(ctx, term, vec![wheel(Modifiers::NONE)]);
        let msg = input.try_recv()?;
        assert!(msg.starts_with(b"\x1b[<65;") && msg.ends_with(b"M"));
        send_mode(term, b"\x1b[?1000l\x1b[?1006l\x1b[?1l\x1b[?1049l")?;
        render(ctx, term, vec![wheel(Modifiers::NONE)]);
        assert!(input.try_recv().is_err());
        render(ctx, term, vec![nav(Key::ArrowRight, Modifiers::NONE)]);
        assert_eq!(input.try_recv()?.as_slice(), b"\x1b[C");
        Ok(())
    })
}

#[test]
fn mixed_wheel_and_key_events_reach_the_pty_in_order() -> TestResult {
    simulate(|ctx, term| {
        let mut input = term.capture_input();
        term.screen
            .lock()
            .map_err(|_| "parser")?
            .process(b"\x1b[?1049h\x1b[?1h");
        let pos = ctx
            .read_response(terminal_id(11))
            .ok_or("terminal")?
            .rect
            .center();
        let wheel = |y| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0., y),
            modifiers: Modifiers::NONE,
        };
        render(ctx, term, vec![Event::PointerMoved(pos)]);
        render(
            ctx,
            term,
            vec![
                wheel(-1.),
                Event::Key {
                    key: Key::ArrowRight,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
                wheel(1.),
            ],
        );
        assert_eq!(input.try_recv()?.as_slice(), b"\x1bOB\x1bOB\x1bOB");
        assert_eq!(input.try_recv()?.as_slice(), b"\x1bOC");
        assert_eq!(input.try_recv()?.as_slice(), b"\x1bOA\x1bOA\x1bOA");
        assert!(input.try_recv().is_err());
        Ok(())
    })
}

#[test]
fn shifted_tab_is_backtab_in_both_cursor_modes() {
    for application in [false, true] {
        let mut tab = Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        };
        assert_eq!(
            terminal_input(&tab, application).as_deref(),
            Some(b"\x1b[Z".as_slice())
        );
        if let Event::Key { pressed, .. } = &mut tab {
            *pressed = false;
        }
        assert_eq!(terminal_input(&tab, application), None);
    }
}

#[test]
fn reviewed_paste_cancel_then_insert_is_one_packet() -> TestResult {
    simulate(|ctx, term| {
        let mut input = term.capture_input();
        let pos = egui::pos2(120., 110.);
        render(ctx, term, vec![Event::PointerMoved(pos), button(pos, true)]);
        render(ctx, term, vec![button(pos, false)]);
        for (label, source) in [
            ("取消", "echo first\r\necho second\r\n"),
            ("去掉末尾换行并插入", "echo 终端\r\n"),
            ("插入", "echo first\necho second"),
        ] {
            if label == "插入" {
                term.screen
                    .lock()
                    .map_err(|_| "screen")?
                    .process(b"\x1b[?2004h");
            }
            render(ctx, term, vec![Event::Paste(source.into())]);
            assert!(term.view.paste.is_some());
            assert!(input.try_recv().is_err());
            for _ in 0..4 {
                render(ctx, term, vec![]);
            }
            let pos = row(&render(ctx, term, vec![]), crate::locale::localize(label))?.center();
            render(ctx, term, vec![Event::PointerMoved(pos)]);
            render(ctx, term, vec![button(pos, true)]);
            render(ctx, term, vec![button(pos, false)]);
            assert!(term.view.paste.is_none());
            if label == "去掉末尾换行并插入" {
                assert_eq!(input.try_recv()?.as_slice(), "echo 终端".as_bytes());
            }
            if label == "插入" {
                assert_eq!(
                    input.try_recv()?.as_slice(),
                    b"\x1b[200~echo first\necho second\x1b[201~"
                );
            }
            assert!(input.try_recv().is_err());
            render(ctx, term, vec![]);
        }
        Ok(())
    })
}
