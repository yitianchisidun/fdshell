//! Use a disposable loopback VM only. Feed the same events as the desktop
//! and check the remote editor's cursor rather than just the encoded bytes.
use super::*;
use crate::ui::ops_lab::{TestResult, frame, scene};
use std::time::{Duration, Instant};

#[test]
#[ignore = "Requires scripts/test_ssh_vm.py with vi, optionally Vim and less"]
fn editor_navigation() -> TestResult {
    let mut p = Desktop::ssh_loopback_profile(crate::adapter::ssh_vm::activate()?)?;
    p.id = 44;
    let ctx = scene();
    let rt = tokio::runtime::Runtime::new()?;
    let images = std::env::var_os("FDSHELL_SSH_VM_PNG").map(std::path::PathBuf::from);
    let mut capture = images
        .as_ref()
        .map(|_| crate::ui::test_frame::Capture::new(&rt, &ctx))
        .transpose()?;
    let mut d = Desktop::from_book(rt, &ctx, None, Default::default(), String::new());
    d.book.profiles.push(p.clone());
    d.selected = Some(p.id);
    d.connect_terminal(&ctx, p.clone());
    let screen = d.terminals[&p.id].screen.clone();
    let mut draw = |events: Vec<Event>,
                    name: Option<&str>|
     -> Result<egui::FullOutput, Box<dyn std::error::Error>> {
        d.poll_terminals(&ctx);
        let out = frame(&ctx, events, |ui| d.ssh_workspace(ui, p.clone()));
        if let Some(cap) = capture.as_mut() {
            let path = images
                .as_ref()
                .zip(name)
                .map(|(dir, file)| dir.join(format!("{file}.png")));
            cap.push(&ctx, &out, path.as_deref())?;
        }
        Ok(out)
    };
    let wait = |label: &str, check: &dyn Fn(&vt100::Screen) -> bool| -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            {
                let guard = screen.lock().map_err(|_| "screen")?;
                let s = guard.screen();
                if check(s) {
                    return Ok(());
                }
                if Instant::now() > deadline {
                    eprintln!(
                        "{}: cursor={:?}, alt={} app={} mouse={:?} head={:?}, tail={:?}",
                        label,
                        s.cursor_position(),
                        s.alternate_screen(),
                        s.application_cursor(),
                        s.mouse_protocol_mode(),
                        s.contents().lines().next(),
                        s.contents().lines().last()
                    );
                    return Err(format!("timeout at {label}").into());
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    draw(vec![], None)?;
    wait("login", &|s| s.contents().contains("alpine-ssh:~$"))?;
    for _ in 0..4 {
        draw(vec![], None)?;
    }
    let pos = ctx
        .read_response(terminal_id(p.id))
        .ok_or("terminal")?
        .rect
        .center();
    draw(vec![Event::PointerMoved(pos)], None)?;
    for pressed in [true, false] {
        draw(vec![completion::button(pos, pressed)], None)?;
    }
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let mut editors = vec![("vi", "busybox vi")];
    if std::env::var_os("FDSHELL_SSH_VM_VIM").is_some() {
        editors.push(("vim", "vim -Nu NONE -i NONE -n"));
    }
    for (name, editor) in editors {
        let command = format!(
            "seq 1 160 | awk '{{printf \"row%03d abcdefghij\\n\",$1}}' > /tmp/test-lines && TERM=xterm-256color {editor} /tmp/test-lines"
        );
        draw(vec![Event::Text(command), key(Key::Enter)], None)?;
        wait("open", &|s| {
            s.contents().contains("row010 abc") && s.cursor_position() == (0, 0)
        })?;
        std::thread::sleep(Duration::from_millis(160));
        draw(vec![], Some(&format!("{name}-open")))?;
        {
            let guard = screen.lock().map_err(|_| "screen")?;
            let s = guard.screen();
            eprintln!(
                "{name} alt={} app={} mouse={:?}, cursor={:?}",
                s.alternate_screen(),
                s.application_cursor(),
                s.mouse_protocol_mode(),
                s.cursor_position()
            );
        }
        use Key::*;
        // Operate on the live right-click menu through real pointer frames.
        // BusyBox reports the current line, Vim paints its own number column.
        let mut choose = |label: &str| -> TestResult {
            eprintln!("selecting {name} {label}");
            draw(vec![Event::PointerMoved(pos)], None)?;
            std::thread::sleep(Duration::from_millis(220));
            draw(
                vec![],
                if name == "vim" && label == "隐藏行号" {
                    Some("vim-numbered")
                } else {
                    None
                },
            )?;
            draw(vec![], None)?;
            for pressed in [true, false] {
                draw(
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Secondary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    None,
                )?;
            }
            draw(vec![], None)?;
            std::thread::sleep(Duration::from_millis(230));
            for _ in 0..8 {
                draw(vec![], None)?;
            }
            let out = draw(vec![], Some(&format!("{name}-menu")))?;
            let target = completion::row(&out, crate::ui::localize(label))?.center();
            draw(vec![Event::PointerMoved(target)], None)?;
            for pressed in [true, false] {
                draw(
                    vec![
                        Event::PointerMoved(target),
                        completion::button(target, pressed),
                    ],
                    None,
                )?;
            }
            Ok(())
        };
        if name == "vi" {
            choose("隐藏行号")?;
            choose("显示行号")?;
        } else {
            choose("显示行号")?;
            wait("real line numbers", &|s| {
                s.contents()
                    .lines()
                    .next()
                    .is_some_and(|r| r.trim_start().starts_with("1 ") && r.contains("row001"))
            })?;
            std::thread::sleep(Duration::from_millis(120));
            choose("隐藏行号")?;
            wait("numbers off", &|s| {
                s.contents().starts_with("row001") && s.cursor_position() == (0, 0)
            })?;
        }
        let out = draw(vec![], Some(&format!("{name}-checked")))?;
        if name == "vi" {
            for n in ["1", "2", "10"] {
                assert!(completion::row(&out, n).is_ok(), "missing BusyBox line {n}");
            }
        }
        draw(vec![Event::PointerMoved(pos)], None)?;
        eprintln!("{name}: visible line numbers toggled via context menu");
        for (k, target) in [
            (ArrowDown, (1, 0)),
            (ArrowRight, (1, 1)),
            (ArrowUp, (0, 1)),
            (ArrowLeft, (0, 0)),
        ] {
            draw(vec![key(k)], None)?;
            wait(&format!("{name} {k:?}"), &|s| s.cursor_position() == target)?;
        }
        draw(vec![key(End)], None)?;
        wait("end", &|s| s.cursor_position() == (0, 16))?;
        draw(vec![key(Home)], None)?;
        wait("home", &|s| s.cursor_position() == (0, 0))?;
        let wheel = |y| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0., y),
            modifiers: Modifiers::ALT,
        };
        draw(vec![Event::PointerMoved(pos), wheel(-1.)], None)?;
        wait("alternate wheel down", &|s| s.cursor_position() == (3, 0))?;
        draw(vec![wheel(1.)], None)?;
        wait("alternate wheel up", &|s| s.cursor_position() == (0, 0))?;
        draw(vec![Event::Text("i".into())], None)?;
        for (k, target) in [
            (ArrowDown, (1, 0)),
            (ArrowRight, (1, 1)),
            (ArrowUp, (0, 1)),
            (ArrowLeft, (0, 0)),
        ] {
            draw(vec![key(k)], None)?;
            wait(&format!("{name} insert {k:?}"), &|s| {
                s.cursor_position() == target
            })?;
        }
        draw(
            vec![key(ArrowDown), key(ArrowRight), Event::Text("Z".into())],
            None,
        )?;
        wait("insert at target", &|s| s.contents().contains("rZow002"))?;
        draw(vec![], Some(&format!("{name}-insert")))?;
        draw(vec![key(Escape)], None)?;
        std::thread::sleep(Duration::from_millis(220));
        draw(vec![key(PageDown)], None)?;
        wait("page down", &|s| !s.contents().contains("row001"))?;
        draw(vec![key(PageUp)], None)?;
        wait("page up", &|s| s.contents().contains("row001"))?;
        draw(vec![Event::Text(":q!".into()), key(Enter)], None)?;
        wait("quit", &|s| {
            s.contents().trim_end().ends_with("alpine-ssh:~$")
        })?;
        eprintln!(
            "{name}: all four arrows in normal and insert modes, typed cell, page down/up, quit passed"
        );
    }
    if std::env::var_os("FDSHELL_SSH_VM_VIM").is_some() {
        draw(
            vec![
                Event::Text("TERM=xterm-256color less -X /tmp/test-lines".into()),
                key(Key::Enter),
            ],
            None,
        )?;
        wait("less open", &|s| s.contents().contains("row001 abc"))?;
        draw(vec![key(Key::ArrowDown)], None)?;
        wait("less down", &|s| s.contents().starts_with("row002 abc"))?;
        draw(vec![key(Key::ArrowUp)], None)?;
        wait("less up", &|s| s.contents().starts_with("row001 abc"))?;
        draw(vec![Event::Text("q".into())], None)?;
        wait("less quit", &|s| {
            s.contents().trim_end().ends_with("alpine-ssh:~$")
        })?;
    }
    Ok(())
}
