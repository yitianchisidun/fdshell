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
    transfers(&mut d, &ctx, &p, images.as_deref(), capture.as_mut())?;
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

fn transfers(
    d: &mut Desktop,
    ctx: &egui::Context,
    p: &Profile,
    images: Option<&std::path::Path>,
    mut cap: Option<&mut crate::ui::test_frame::Capture>,
) -> crate::ui::ops_lab::TestResult {
    use crate::files::send::Transfer;
    use std::{
        fs,
        time::{Duration, Instant},
    };
    let root =
        std::env::temp_dir().join(format!("queue-{}", getrandom::u64().map_err(|_| "random")?));
    fs::create_dir(&root)?;
    let file = root.join("map-layer.txt");
    let folder = root.join("map-tiles");
    let child = folder.join("one.txt");
    let empty = folder.join("empty");
    fs::create_dir(&folder)?;
    fs::create_dir(&empty)?;
    fs::write(&child, "test")?;
    fs::write(&file, vec![b'x'; 1_048_583])?;
    let base = "/home/fixture";
    let id = p.id;
    assert_eq!(d.terminals[&id].browser.path, base);
    let enqueue = |d: &mut Desktop, path: std::path::PathBuf| -> crate::ui::ops_lab::TestResult {
        let q = &mut d.terminals.get_mut(&id).ok_or("session")?.transfer;
        q.gather(ctx, base.into(), false, vec![path])?;
        if let Transfer::Gathering { until, .. } =
            &mut q.live.back_mut().ok_or("missing batch")?.state
        {
            *until = Instant::now();
        }
        Ok(())
    };
    enqueue(d, file.clone())?;
    d.poll_terminals(ctx);
    enqueue(d, folder.clone())?;
    d.poll_terminals(ctx);
    let start = Instant::now();
    let mut overlap = false;
    let mut frames = 0;
    loop {
        d.poll_terminals(ctx);
        let t = &d.terminals[&id];
        assert!(!t.transfer.waiting());
        if t.transfer.live.len() == 2
            && t.transfer
                .live
                .iter()
                .all(|b| matches!(b.state, Transfer::Sending { .. }))
        {
            assert!(!t.transfer.can_edit("/home/fixture/map-layer.txt"));
            assert!(!t.transfer.can_edit("/home/fixture/map-tiles/one.txt"));
            assert!(t.transfer.can_edit("/home/fixture/map-tiles.conf"));
            overlap = true;
        }
        if t.transfer.available() && !t.browser.busy() {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "SFTP queue stalled"
        );
        if overlap && frames < 10 {
            let out = crate::ui::ops_lab::frame(ctx, vec![], |ui| d.ssh_workspace(ui, p.clone()));
            if let Some(c) = cap.as_mut() {
                let path = images
                    .filter(|_| frames == 9)
                    .map(|dir| dir.join("sftp-queue.png"));
                c.push(ctx, &out, path.as_deref())?;
            }
            frames += 1;
        }
        if frames == 10 {
            d.shell.audit = true;
        }
        std::thread::sleep(Duration::from_millis(6));
    }
    d.shell.audit = false;
    d.poll_terminals(ctx);
    let t = &d.terminals[&id];
    assert!(overlap);
    assert_eq!(t.transfer.history.rows.len(), 2);
    for r in &t.transfer.history.rows {
        assert_eq!(r.result, Ok(()));
        assert_eq!(r.tick.bytes, if r.directory { 4 } else { 1_048_583 });
        assert_eq!(r.tick.done, if r.directory { 3 } else { 1 });
        assert!(
            t.browser
                .entries
                .iter()
                .any(|e| e.name == r.name && e.directory == r.directory)
        );
    }
    // The editor can open after a drop while its local scan is in flight.
    use crate::files::preview::{Preview, Source};
    let entry = t
        .browser
        .entries
        .iter()
        .find(|e| e.name == "map-layer.txt")
        .ok_or("file")?;
    let source = Source::new(base, entry)?;
    enqueue(d, file.clone())?;
    let t = d.terminals.get_mut(&id).ok_or("session")?;
    t.previews.push(Preview::new(source, true));
    let start = Instant::now();
    loop {
        d.poll_terminals(ctx);
        let q = &d.terminals[&id].transfer;
        assert!(!q.waiting());
        if q.available() {
            assert_eq!(q.history.rows[0].result, Err("请先关闭对应的文件窗口。"));
            assert!(matches!(
                q.last,
                Transfer::Finished {
                    attempted: false,
                    ..
                }
            ));
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(6));
    }
    let preview = d
        .terminals
        .get_mut(&id)
        .ok_or("session")?
        .previews
        .pop()
        .ok_or("missing editor")?;
    assert!(preview.edit && preview.source.path == "/home/fixture/map-layer.txt");
    eprintln!("SSH VM: unrelated path editable, upload blocked before replacing an open editor");
    fs::remove_file(file)?;
    fs::remove_file(child)?;
    fs::remove_dir(empty)?;
    fs::remove_dir(folder)?;
    fs::remove_dir(root)?;
    eprintln!(
        "SSH VM: separate drops overlapped, file + directory with nested file and empty folder checked after refresh"
    );
    Ok(())
}
