use super::*;

mod copy;
mod editor;
mod navigation;

#[test]
#[ignore = "Requires scripts/test_ssh_vm.py"]
fn ssh_vm_real() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::ops_lab::{check_form, file_menu, frame, scene};
    let port = crate::adapter::ssh_vm::activate()?;
    let mut p = Desktop::ssh_loopback_profile(port)?;
    check_form(&p, "")?;
    p.id = 44;
    p.protect = true;
    p.mcp_access = true;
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
    // The standard minimal fixture has no Python. The extended fixture also
    // exercises the Linux process panel before the light/dark captures.
    let expect_processes = std::env::var_os("FDSHELL_SSH_VM_EXPECT_PROC").is_some();
    let mut sent = false;
    let started = std::time::Instant::now();
    loop {
        d.poll_terminals(&ctx);
        let mut events = vec![];
        let t = d.terminals.get_mut(&44).ok_or("missing terminal")?;
        if !sent
            && t.status() == Status::Interactive
            && t.file_identity().is_some()
            && t.screen
                .lock()
                .is_ok_and(|s| s.screen().contents().contains("alpine-ssh:~$"))
        {
            assert!(t.send(b"pwd\r".to_vec()));
            if t.browser.path.is_empty() && !t.browser.busy() {
                t.browser.load(
                    &d.runtime,
                    ctx.clone(),
                    p.clone(),
                    Default::default(),
                    ".".into(),
                );
            }
            events.push(Event::Key {
                key: Key::M,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::CTRL | Modifiers::SHIFT,
            });
            sent = true;
        }
        let out = frame(&ctx, events, |ui| d.ssh_workspace(ui, p.clone()));
        if let Some(cap) = capture.as_mut() {
            cap.push(&ctx, &out, None)?;
        }
        let t = &d.terminals[&44];
        let shell = t
            .screen
            .lock()
            .is_ok_and(|s| s.screen().contents().contains("/home/fixture"));
        if t.metrics.history.len() >= 2
            && !t.browser.entries.is_empty()
            && shell
            && (!expect_processes || !t.metrics.processes.rows.is_empty())
        {
            if expect_processes {
                let visible = &t.metrics.processes.rows;
                assert!(visible.len() <= crate::files::processes::LIMIT);
                assert!(visible.iter().all(|row| row.pid != 1 || !row.allowed));
                eprintln!(
                    "SSH VM: desktop process panel loaded {} rows",
                    visible.len()
                );
            }
            assert_eq!(t.browser.path, "/home/fixture");
            file_menu(&t.browser.entries)?;
            eprintln!(
                "SSH VM: form, probe, terminal pwd, Ctrl+Shift+M, real SFTP menu, {} samples",
                t.metrics.history.len()
            );
            break;
        }
        assert!(
            started.elapsed().as_secs() < 22,
            "sent {sent}, shell {shell}, path {:?}, read_error {:?}, metrics {:?} err {:?}, samples {}",
            t.browser.path,
            t.browser.read_error,
            t.metrics.visible,
            t.metrics.error,
            t.metrics.history.len()
        );
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    if let (Some(dir), Some(cap)) = (&images, capture.as_mut()) {
        for (theme, name) in [
            (egui::Theme::Light, "ssh-vm-light.png"),
            (egui::Theme::Dark, "ssh-vm-dark.png"),
        ] {
            ctx.set_theme(theme);
            let path = dir.join(name);
            for i in 0..4 {
                let out = frame(&ctx, vec![], |ui| d.ssh_workspace(ui, p.clone()));
                cap.push(&ctx, &out, (i == 3).then_some(path.as_path()))?;
            }
        }
    }
    completion::live(&mut d, &ctx, &p, images.as_deref(), capture.as_mut())?;
    copy::live(&mut d, &ctx, &p, images.as_deref(), capture.as_mut())?;
    navigation::live(&mut d, &ctx, &p, images.as_deref(), capture.as_mut())?;
    let t = &d.terminals[&44];
    assert!(t.status() == Status::Interactive);
    let s = t.metrics.history.back().ok_or("missing metrics")?;
    assert!(s.at.elapsed().as_secs() < 30);
    let stats = crate::mcp::Stats::Ssh {
        cores: s.cores(),
        memory_kib: s.memory.ok_or("missing memory")?.0,
    };
    d.runtime
        .block_on(crate::mcp::operation::ssh_lab::exercise(p.clone(), stats))?;
    d.runtime.block_on(crate::files::change::vm_files(p))?;
    let t = &d.terminals[&44];
    for cols in [86, 66, 85, 74] {
        t.fit(42, cols);
        std::thread::sleep(std::time::Duration::from_millis(350));
        let mut parser = t.screen.lock().map_err(|_| "missing screen")?;
        let screen = parser.screen();
        assert_eq!(screen.size().1.get(), cols);
        assert_eq!(screen.scrollback_len(), 0);
        assert_eq!(screen.contents().matches("Welcome to Alpine!").count(), 1);
        crate::terminal::viewport::display(&mut parser, |page, pad| {
            assert_eq!(pad, 0);
            assert_eq!(page.contents().matches("Welcome to Alpine!").count(), 1);
        });
    }
    eprintln!("SSH VM: one login banner in screen and presentation after four resizes");
    assert!(d.terminals[&44].send(b"exit\r".to_vec()));
    Ok(())
}
