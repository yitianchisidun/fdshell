//! Real, sparse, temporary files in the loopback-only OpenSSH fixture.
use super::*;
use crate::{
    adapter,
    files::preview::Source,
    ui::ops_lab::{click, scene},
};
use std::time::{Duration, Instant};

type Check = Result<(), Box<dyn std::error::Error>>;

fn settle(mut ready: impl FnMut() -> Option<bool>) -> Check {
    let since = Instant::now();
    loop {
        if let Some(ok) = ready() {
            return if ok {
                Ok(())
            } else {
                Err("SFTP rejected the fixture request".into())
            };
        }
        if since.elapsed() > Duration::from_secs(20) {
            return Err("fixture request timed out".into());
        }
        std::thread::sleep(Duration::from_millis(12));
    }
}

#[test]
#[ignore = "Requires disposable SSH fixture with Python 3"]
fn ssh_vm_log_windows() -> Check {
    let mut p = Profile::new("ssh");
    p.port = adapter::ssh_vm::activate()?;
    p.host = "127.0.0.1".into();
    p.user = "fixture".into();
    p.name = "SFTP log fixture".into();
    let ctx = scene();
    let rt = Runtime::new()?;
    let run = |cmd: &str| -> Check {
        rt.block_on(async {
            let (process, _) = adapter::approved_ssh(&p, "").await?;
            tokio::time::timeout(
                Duration::from_secs(12),
                crate::mcp::providers::run_command(process, cmd),
            )
            .await??;
            Ok(())
        })
    };
    let mut browser = Browser::default();
    let out = std::env::var_os("FDSHELL_SSH_VM_PNG").map(std::path::PathBuf::from);

    // The guest is throwaway and the mounted root is tmpfs. Seek over a hole
    // so a multi-gigabyte fixture costs under 1 MiB in actual guest RAM.
    for (name, size) in [
        ("demo.log.202612280000", 65_640_857_u64),
        ("demo.log", 3_006_477_106),
        ("demo.txt", 3_006_477_106),
    ] {
        run(&format!(
            r#"python3 -I -c 'f=open("{name}","xb");f.write(b"HEAD\n"+b"x"*32760+"🚀".encode()+b"\nSECOND\n"+b"y"*33000);t=("".join("2026-12-29 08:21:%02d  \x1b[32mINFO\x1b[0m  worker %03d   处理完成\n"%(i%60,i) for i in range(1500))+"末尾\n").encode();f.seek({size}-len(t));f.write(t);f.close()'"#
        ))?;
    }
    browser.load(&rt, ctx.clone(), p.clone(), Default::default(), ".".into());
    settle(|| browser.poll())?;
    let preview = |name: &str| -> Result<Preview, Box<dyn std::error::Error>> {
        let entry = browser
            .entries
            .iter()
            .find(|e| e.name == name)
            .ok_or("missing fixture file")?;
        let edit = crate::files::preview::log::default_edit(entry, true);
        assert!(!edit);
        let mut v = Preview::new(Source::for_view(&browser.path, entry)?, edit);
        v.open(&rt, &ctx, &p, &browser);
        settle(|| v.poll())?;
        Ok(v)
    };
    let show = |ui: &mut Ui, v: &mut Preview| {
        super::super::contents(ui, &p, v, &mut false, true, (&rt, &browser))
    };
    let body = |v: &Preview| {
        v.result
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|p| p.text.clone())
            .unwrap_or_default()
    };
    for _ in 0..3 {
        let regular = preview("demo.txt")?;
        assert!(body(&regular).starts_with("HEAD") && regular.draft.is_none());
        assert_eq!(regular.log.as_ref().ok_or("large text")?.end, 32768);
    }
    eprintln!("SFTP 2.8 GiB ordinary text: three separate opens and closes, first 32 KiB only");
    let mut archive = preview("demo.log.202612280000")?;
    let state = archive.log.as_ref().ok_or("log mode")?;
    assert_eq!(state.end - state.start, 32768);
    assert!(state.cleaned && body(&archive).ends_with("末尾\n"));
    click(&ctx, l("开头"), |ui| show(ui, &mut archive))?;
    settle(|| archive.poll())?;
    assert!(body(&archive).starts_with("HEAD\n") && body(&archive).ends_with("🚀"));
    let page = archive.log.as_ref().ok_or("log mode")?.end;
    archive.request_log(&rt, &ctx, &p, &browser, Seek::After(page));
    settle(|| archive.poll())?;
    assert!(body(&archive).starts_with("\nSECOND"));
    archive.request_log(&rt, &ctx, &p, &browser, Seek::Before(page));
    settle(|| archive.poll())?;
    assert!(body(&archive).starts_with("HEAD"));
    click(&ctx, l("末尾"), |ui| show(ui, &mut archive))?;
    settle(|| archive.poll())?;
    assert!(body(&archive).ends_with("末尾\n"));
    eprintln!("SFTP 62.6 MiB: bounded head, next, previous, end, ANSI and UTF-8 verified");
    // Use a stale directory row, and append again while following.
    run("echo update >> demo.log")?;
    // A dense tail must produce a bounded result immediately, even on a
    // sparse file with several GiB before it. Jump using the verified offset
    // after stripping ANSI escapes and accounting for multi-byte characters.
    let mut large = preview("demo.log")?;
    let search = &mut large.log.as_mut().ok_or("log mode")?.search;
    let started = Instant::now();
    search.query = "处理完成".to_owned();
    search.start(&rt, &ctx, &p, &large.source, large.source.size, false);
    settle(|| search.job.as_mut()?.poll().map(|r| r.is_ok()))?;
    let hit = {
        let results = search.results.lock().map_err(|_| "search lock")?;
        assert!(results.limited && results.hits.len() == 200);
        assert!(large.source.size - results.start <= 32768);
        assert!(results.hits[0].1.contains("worker 1499"));
        results.hits[0].0
    };
    eprintln!(
        "SFTP search 2.8 GiB: 200 hits within last 32 KiB including connection in {:?}",
        started.elapsed()
    );
    large.request_log(&rt, &ctx, &p, &browser, Seek::Hit(hit));
    settle(|| large.poll())?;
    assert!(large.find.open && body(&large)[large.find.anchor as usize..].starts_with("处理完成"));
    let mut tail = preview("demo.log")?;
    assert!(body(&tail).ends_with("update\n"));
    run("echo following >> demo.log")?;
    click(&ctx, l("跟随"), |ui| show(ui, &mut tail))?;
    assert!(tail.log.as_ref().is_some_and(|l| l.following));
    settle(|| tail.poll())?;
    assert!(body(&tail).ends_with("following\n"));
    if let Some(dir) = out {
        // Load the font atlas into this GPU capture even after simulated input.
        let ctx = scene();
        let mut capture = ui::test_frame::Capture::new(&rt, &ctx)?;
        for (theme, name, width) in [
            (egui::Theme::Light, "log-light", 925.),
            (egui::Theme::Dark, "log-dark", 490.),
        ] {
            ctx.set_theme(theme);
            let path = dir.join(format!("{name}.png"));
            for i in 0..4 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 540.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        ui::chrome::file_window(
                            ctx,
                            "127.0.0.1 · /home/fixture/demo.log",
                            false,
                            None,
                            |ui| show(ui, &mut tail),
                        );
                    },
                );
                capture.push(&ctx, &output, (i == 3).then_some(path.as_path()))?;
            }
        }
    }
    if tail.log.as_ref().is_some_and(|s| s.busy()) {
        settle(|| tail.poll())?;
    }
    let log = tail.log.as_mut().ok_or("log mode")?;
    assert!(log.following);
    // An unchanged poll must preserve the text allocation.
    let before = tail
        .result
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .ok_or("missing tail")?
        .text
        .as_ptr();
    tail.request_log(&rt, &ctx, &p, &browser, Seek::Tail);
    settle(|| tail.poll())?;
    let same = tail
        .result
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .ok_or("missing tail")?
        .text
        .as_ptr();
    assert_eq!(before, same);
    for cycle in 1..=2 {
        run(&format!("mv demo.log demo.log.{cycle}"))?;
        tail.request_log(&rt, &ctx, &p, &browser, Seek::Tail);
        settle(|| tail.poll())?;
        assert!(
            tail.log
                .as_ref()
                .is_some_and(|l| l.waiting == 1 && l.following)
        );
        run(&format!("echo 'next file number {cycle}' > demo.log"))?;
        tail.request_log(&rt, &ctx, &p, &browser, Seek::Tail);
        settle(|| tail.poll())?;
        assert_eq!(body(&tail), format!("next file number {cycle}\n"));
        run(&format!("echo 'append {cycle}' >> demo.log"))?;
        tail.request_log(&rt, &ctx, &p, &browser, Seek::Tail);
        settle(|| tail.poll())?;
        assert!(body(&tail).ends_with(&format!("append {cycle}\n")));
    }
    eprintln!("SFTP follow: two rotations with missing names, recreated paths and appends");
    tail.log.as_mut().ok_or("log mode")?.stop();
    run("printf 'new log\\n' > demo.log")?;
    tail.request_log(&rt, &ctx, &p, &browser, Seek::Tail);
    settle(|| tail.poll())?;
    assert!(tail.log.as_ref().is_some_and(|l| l.changed));
    assert_eq!(body(&tail), "new log\n");
    let started = Instant::now();
    let search = &mut tail.log.as_mut().ok_or("log mode")?.search;
    search.query = "new".to_owned();
    search.start(&rt, &ctx, &p, &tail.source, tail.source.size, false);
    settle(|| search.job.as_mut()?.poll().map(|r| r.is_ok()))?;
    let found = {
        let results = search.results.lock().map_err(|_| "search lock")?;
        assert_eq!(results.start, 0);
        assert_eq!(results.hits.len(), 1);
        results.hits[0].0
    };
    eprintln!(
        "SFTP search: 8 bytes including connection in {:?}",
        started.elapsed()
    );
    tail.request_log(&rt, &ctx, &p, &browser, Seek::Hit(found));
    settle(|| tail.poll())?;
    assert!(tail.find.open && tail.find.anchor == 0);
    run("printf 'old log\\n' > demo.log")?;
    tail.request_log(&rt, &ctx, &p, &browser, Seek::Hit(found));
    assert!(settle(|| tail.poll()).is_err());
    assert_eq!(body(&tail), "new log\n");
    run("mv demo.log rotated.txt && ln -s README.md demo.log")?;
    tail.request_log(&rt, &ctx, &p, &browser, Seek::Tail);
    assert!(settle(|| tail.poll()).is_err());
    assert!(tail.log.as_ref().is_some_and(|l| l.error.is_some()));
    assert_eq!(body(&tail), "new log\n");
    eprintln!("SFTP 2.8 GiB: stale size, append, follow, truncate and symlink rejection verified");
    Ok(())
}

#[test]
fn file_overlay_frames() -> Check {
    let root = std::env::var_os("FDSHELL_PICKER_PREVIEW").map(std::path::PathBuf::from);
    let rt = Runtime::new()?;
    let p = Profile::new("ssh");
    let browser = Browser::default();
    let data = (0..75)
        .map(|i| {
            format!(
                "2026-12-29 11:42:{:02}   INFO   worker-{i:02}   同步完成\n",
                i % 60
            )
        })
        .collect::<String>();
    for (name, width, scheme) in [
        ("light", 760., egui::Theme::Light),
        ("dark", 410., egui::Theme::Dark),
    ] {
        let ctx = scene();
        ctx.set_theme(scheme);
        ui::theme::reduce_motion(&ctx, true);
        let mut cap = root
            .as_ref()
            .map(|_| ui::test_frame::Capture::new(&rt, &ctx))
            .transpose()?;
        let mut entry = crate::files::preview::tests::sample(5_886_335);
        entry.name = "service.log".into();
        let mut v = Preview::new(Source::for_view("/tmp", &entry)?, false);
        v.result = Some(Ok(crate::files::preview::Page::new(data.clone())));
        let log = v.log.as_mut().ok_or("log mode")?;
        log.start = v.source.size - data.len() as u64;
        log.end = v.source.size;
        let mut y = None;
        for frame in 0..13 {
            let search = &mut v.log.as_mut().ok_or("log mode")?.search;
            if frame == 3 {
                search.open = true;
                search.focus = true;
            }
            if frame == 7 {
                search.query = "同步".into();
                search.populate(data.as_bytes())?;
            }
            let events = match frame {
                10 => vec![egui::Event::Text("完成".into())],
                11 => vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }],
                _ => vec![],
            };
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 430.),
                    )),
                    time: Some(frame as f64 * 0.1),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE.fill(ctx.style().visuals.panel_fill))
                        .show(ctx, |ui| {
                            super::super::contents(
                                ui,
                                &p,
                                &mut v,
                                &mut false,
                                true,
                                (&rt, &browser),
                            );
                        });
                },
            );
            if let (Some(root), Some(cap)) = (&root, &mut cap) {
                let path = root.join(format!("whole-file-{name}-{frame}.png"));
                cap.push(
                    &ctx,
                    &output,
                    matches!(frame, 6 | 9).then_some(path.as_path()),
                )?;
            }
            if matches!(frame, 2 | 6 | 9 | 12) {
                let line = output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text().contains("worker-00") => {
                            Some(t.pos.y)
                        }
                        _ => None,
                    })
                    .ok_or("log line")?;
                assert_eq!(
                    *y.get_or_insert(line),
                    line,
                    "opening find must not shift the document"
                );
            }
            if frame == 10 {
                assert!(
                    v.log
                        .as_ref()
                        .is_some_and(|s| s.search.until.is_none() && s.search.open)
                );
            }
        }
        assert!(!v.find.open && v.log.as_ref().is_some_and(|s| !s.search.open));
    }
    Ok(())
}
