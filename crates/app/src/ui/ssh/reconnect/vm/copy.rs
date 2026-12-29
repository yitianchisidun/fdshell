//! Check the native Ctrl+C event against the disposable guest's foreground read.
use super::*;
use crate::ui::{ops_lab::TestResult, test_frame::Capture};
use completion::button;
use std::time::{Duration, Instant};

pub(super) fn live(
    desktop: &mut Desktop,
    ctx: &egui::Context,
    profile: &Profile,
    images: Option<&std::path::Path>,
    mut capture: Option<&mut Capture>,
) -> TestResult {
    let t = &desktop.terminals[&profile.id];
    let size = t.zoom.size();
    let screen = t.screen.clone();
    let wait = |tail: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !screen
            .lock()
            .is_ok_and(|p| p.screen().contents().trim_end().ends_with(tail))
        {
            assert!(Instant::now() < deadline, "missing test output: {tail}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    assert!(t.send(b"echo 'X report.log Y'; read v && echo got=$v\r".to_vec()));
    wait("X report.log Y");
    let y = {
        let mut p = screen.lock().map_err(|_| "parser")?;
        tty::display(&mut p, |s, _| {
            let (rows, cols) = s.size();
            (0..rows.get())
                .find(|&r| s.contents_between(r, 0, r, cols.get()).trim_end() == "X report.log Y")
        })
        .ok_or("output row")?
    };
    let mut draw =
        |events: Vec<Event>, name: Option<&str>| -> Result<_, Box<dyn std::error::Error>> {
            // egui-winit on Windows translates Ctrl+C into Copy before painting.
            let modifiers = if events.contains(&Event::Copy) {
                Modifiers::CTRL | Modifiers::COMMAND
            } else {
                Modifiers::NONE
            };
            let raw = egui::RawInput {
                screen_rect: Some(ctx.viewport_rect()),
                modifiers,
                events,
                ..Default::default()
            };
            let mut cell = egui::Vec2::ZERO;
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    cell = terminal_font(ui, size).1;
                    desktop.ssh_workspace(ui, profile.clone());
                });
            });
            if let Some(cap) = capture.as_mut() {
                let path = images.zip(name).map(|(dir, file)| dir.join(file));
                cap.push(ctx, &out, path.as_deref())?;
            }
            // Observe the platform command without touching the user's clipboard.
            let copies = out
                .platform_output
                .commands
                .into_iter()
                .filter_map(|c| match c {
                    egui::OutputCommand::CopyText(text) => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>();
            Ok((cell, copies))
        };
    let (cell, _) = draw(vec![], None)?;
    let id = terminal_id(profile.id);
    let origin = ctx.read_response(id).ok_or("terminal")?.rect.min + vec2(12., 9.);
    let at = |x: usize| origin + vec2((x as f32 + 0.5) * cell.x, (f32::from(y) + 0.5) * cell.y);
    let start = at(2);
    let end = at(2 + "report.log".len() - 1);
    draw(vec![Event::PointerMoved(start)], None)?;
    draw(vec![button(start, true)], None)?;
    draw(vec![Event::PointerMoved(end)], None)?;
    draw(vec![button(end, false)], None)?;
    assert!(ctx.memory(|m| m.has_focus(id)));
    draw(vec![], Some("ssh-selection.png"))?;
    let (_, copies) = draw(vec![Event::Copy], Some("ssh-ctrl-c.png"))?;
    assert_eq!(copies, ["report.log"]);
    let empty = at(24);
    draw(vec![Event::PointerMoved(empty)], None)?;
    draw(vec![button(empty, true)], None)?;
    draw(vec![button(empty, false)], None)?;
    // The first read can acknowledge only if no ETX reached it during copy.
    draw(
        vec![Event::Text("#ok".into()), enter(Modifiers::NONE)],
        None,
    )?;
    wait("fixture@alpine-ssh:~$");
    assert!(
        screen
            .lock()
            .map_err(|_| "parser")?
            .screen()
            .contents()
            .lines()
            .any(|line| line.trim_end() == "got=#ok")
    );
    draw(
        vec![
            Event::Text("echo waiting; read v".into()),
            enter(Modifiers::NONE),
        ],
        None,
    )?;
    wait("waiting");
    let (_, copies) = draw(vec![Event::Copy], None)?;
    assert!(copies.is_empty());
    wait("fixture@alpine-ssh:~$");
    draw(vec![], Some("ssh-interrupt.png"))?;
    eprintln!(
        "SSH VM: pointer selection copied report.log once, foreground read acknowledged input, unselected Ctrl+C interrupted the next read"
    );
    Ok(())
}
