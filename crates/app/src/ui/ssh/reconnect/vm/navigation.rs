//! Exercise the directory browser itself, with an IP connection and a
//! conventional login prompt carrying the guest's different host name.
use super::*;
use crate::ui::{
    ops_lab::{TestResult, frame},
    test_frame::Capture,
};
use std::time::{Duration, Instant};

pub(super) fn live(
    desktop: &mut Desktop,
    ctx: &egui::Context,
    profile: &Profile,
    images: Option<&std::path::Path>,
    mut capture: Option<&mut Capture>,
) -> TestResult {
    let id = profile.id;
    let home = "/home/fixture";
    for (command, prompt, expect, paused, name) in [
        (
            "cd /tmp && PS1=\"fixture@alpine-ssh:$PWD$ \"\r",
            "fixture@alpine-ssh:/tmp$",
            "/tmp",
            false,
            "follow-tmp.png",
        ),
        (
            "cd && PS1='fixture@alpine-ssh:~$ '\r",
            "fixture@alpine-ssh:~$",
            "/tmp",
            true,
            "follow-paused.png",
        ),
        ("", "fixture@alpine-ssh:~$", home, false, "follow-home.png"),
    ] {
        let t = desktop.terminals.get_mut(&id).ok_or("missing terminal")?;
        if t.follow.paused != paused {
            t.follow.toggle();
        }
        if !command.is_empty() {
            assert!(t.send(command.as_bytes().to_vec()));
        }
        let start = Instant::now();
        let mut settled = None;
        loop {
            desktop.poll_terminals(ctx);
            let out = frame(ctx, vec![], |ui| desktop.ssh_workspace(ui, profile.clone()));
            let t = &desktop.terminals[&id];
            let shown = t
                .screen
                .lock()
                .is_ok_and(|s| s.screen().contents().trim_end().ends_with(prompt));
            let ready = shown
                && !t.browser.busy()
                && t.browser.path == expect
                && t.browser.read_error.is_none();
            let done = ready
                && settled.get_or_insert_with(Instant::now).elapsed()
                    >= Duration::from_millis(if paused { 330 } else { 70 });
            if let Some(cap) = capture.as_mut() {
                let path = images.filter(|_| done).map(|dir| dir.join(name));
                cap.push(ctx, &out, path.as_deref())?;
            }
            if done {
                break;
            }
            if !ready {
                settled = None;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "follow expected={expect} actual={} prompt={shown} busy={} err={:?}",
                t.browser.path,
                t.browser.busy(),
                t.browser.read_error
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        eprintln!("SSH VM follow: prompt={prompt} paused={paused} SFTP={expect}");
    }
    Ok(())
}
