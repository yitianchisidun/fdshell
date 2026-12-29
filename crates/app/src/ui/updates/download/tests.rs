use super::*;
use crate::locale::Language;
use crate::ui::{
    ops_lab::scene,
    test_frame::Capture,
    updates::{Gate, Updates},
};
use std::{path::PathBuf, sync::Arc};
use tokio::{runtime::Builder, sync::oneshot};

fn fixture(size: u64) -> Release {
    Release {
        version: "1.2.3".into(),
        tag: "v1.2.3".into(),
        digest: "a".repeat(64),
        size,
        installer: None,
    }
}

#[tokio::test]
async fn progress_requires_increasing_counts_and_a_final_reply() -> io::Result<()> {
    let file = fixture(10);
    for bad in [
        "1\n", "11\n", "4\n2\n", "4\n4\n", "0\n", "bogus\n", "10\n{}",
    ] {
        assert!(
            Download::new(&file).read(bad.as_bytes()).await.is_err(),
            "{bad}"
        );
    }
    let job = Download::new(&file);
    let too_large = vec![b' '; 65537];
    assert!(job.read(too_large.as_slice()).await.is_err());
    let partial = b"1\n7\n{\"Error\":\"local\"}";
    assert_eq!(job.read(&partial[..]).await?.error, "local");
    assert!(!job.matches(&file));
    let retry = Download::new(&file);
    let input = b"1\n7\n10\n{\"Items\":[],\"Error\":\"\"}";
    assert!(retry.read(&input[..]).await?.error.is_empty());
    assert!(retry.matches(&file));
    assert!(!retry.matches(&fixture(11)));
    Ok(())
}

#[test]
fn interrupted_download_discards_progress_but_allows_retry() -> io::Result<()> {
    let rt = Builder::new_current_thread().enable_all().build()?;
    let ctx = egui::Context::default();
    let mut updates = Updates {
        available: Some(fixture(100)),
        ..Default::default()
    };
    let (tx, rx) = oneshot::channel();
    let job = Arc::new(Download::new(
        updates
            .available
            .as_ref()
            .ok_or_else(|| io::Error::other("release missing"))?,
    ));
    job.received.store(30, Ordering::Relaxed);
    updates.pending = Some(rx);
    updates.download = Some(job);
    let _ = tx.send(Err("下载未完成，请检查网络和磁盘空间"));
    updates.poll(&rt, &ctx, false);
    assert!(updates.pending.is_none() && updates.download.is_none() && !updates.ready());
    updates.start(&rt, &ctx, true);
    assert_eq!(
        updates
            .download
            .ok_or_else(|| io::Error::other("retry not started"))?
            .received
            .load(Ordering::Relaxed),
        0
    );
    Ok(())
}

#[test]
#[ignore = "isolated LOCALAPPDATA, public MSI, version, size and digest"]
fn live_progress() -> Result<(), Box<dyn std::error::Error>> {
    let version = std::env::var("FDSHELL_TEST_VERSION")?;
    let release = Release {
        tag: format!("v{version}"),
        version,
        digest: std::env::var("FDSHELL_TEST_DIGEST")?,
        size: std::env::var("FDSHELL_TEST_SIZE")?.parse()?,
        installer: None,
    };
    let cache = PathBuf::from(std::env::var("LOCALAPPDATA")?).join("fdshell/updates");
    assert!(!cache.exists(), "use a new isolated cache");
    let job = Arc::new(Download::new(&release));
    let ctx = scene();
    let mut app = crate::Desktop::from_book(
        Builder::new_current_thread().enable_all().build()?,
        &ctx,
        None,
        Default::default(),
        String::new(),
    );
    app.shell.updates.download = Some(job.clone());
    app.show_settings();
    let rt = Builder::new_current_thread().enable_all().build()?;
    let reply = rt.block_on(async {
        let mut last = 0;
        let mut samples = 0;
        let mut timer = tokio::time::interval(Duration::from_millis(50));
        let transfer = job.fetch();
        tokio::pin!(transfer);
        loop {
            tokio::select! {
                answer = &mut transfer => {
                    println!("intermediate samples {samples}");
                    assert!(samples>0);
                    app.show_settings();
                    assert!(app.shell.updates.download.as_ref().is_some_and(|active|Arc::ptr_eq(active,&job)));
                    assert_eq!(app.shell.updates.progress(),Some(100));
                    break answer;
                }
                _ = timer.tick() => {
                    let n = job.received.load(Ordering::Relaxed);
                    assert!(last <= n && n <= release.size);
                    if n>last && n<release.size {
                        samples+=1;
                        if samples==1 { app.shell.settings=None; println!("settings closed at {n}"); }
                        if samples==3 {
                            app.show_settings();
                            assert_eq!(app.shell.settings.as_ref().map(|d|d.section),Some(3));
                            println!("reopened at {n}");
                            app.shell.settings=None;
                        }
                        if samples%10 == 1 {println!("received {n} / {}", release.size);}
                    }
                    last=n;
                }
            }
        }
    })?;
    assert!(reply.error.is_empty(), "{}", reply.error);
    assert!(job.matches(&release));
    let result = release.verify(false)?.ok_or("unverified")?;
    assert!(result.installer.is_some());
    Ok(())
}

#[test]
fn download_layout() -> Result<(), Box<dyn std::error::Error>> {
    let rt = Builder::new_current_thread().enable_all().build()?;
    let ctx = scene();
    let path = std::env::var_os("FDSHELL_PROGRESS_PATH").map(PathBuf::from);
    let mut cap = path.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
    let file = fixture(93_155_328);
    let job = Arc::new(Download::new(&file));
    let mut updates = Updates {
        available: Some(file),
        download: Some(job.clone()),
        ..Default::default()
    };
    let mut auto = true;
    for (mode, lang, w) in [
        (egui::Theme::Light, Language::Simplified, 660.),
        (egui::Theme::Dark, Language::English, 310.),
        (egui::Theme::Light, Language::Japanese, 414.),
        (egui::Theme::Dark, Language::Traditional, 610.),
    ] {
        lang.activate();
        ctx.set_theme(mode);
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            for n in [0, 34_798_000, job.total] {
                job.received.store(n, Ordering::Relaxed);
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(w + 40., 332.),
                    )),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(20))
                        .show(ctx, |ui| {
                            assert!(!updates.panel(ui, &rt, &mut auto, Gate::Ready));
                            assert!(ui.min_rect().width() <= w + 1.);
                        });
                });
                let visible = |s: &str| {
                    out.shapes.iter().any(
                        |shape| matches!(&shape.shape,egui::Shape::Text(t) if t.galley.text()==s),
                    )
                };
                assert_eq!(visible("37%"), n == 34_798_000);
                assert!(!visible(l("退出并安装")));
                if let (Some(cap), Some(root)) = (&mut cap, &path) {
                    cap.push(
                        &ctx,
                        &out,
                        Some(&root.join(format!("progress-{w}-{scale}-{n}.png"))),
                    )?;
                }
            }
        }
    }
    Language::System.activate();
    Ok(())
}

#[test]
fn background_reading_progress_survives_settings_close() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ui::{
        ops_lab::{click, frame},
        theme,
    };
    let ctx = scene();
    theme::reduce_motion(&ctx, true);
    let mut app = crate::Desktop::from_book(
        Builder::new_current_thread().enable_all().build()?,
        &ctx,
        None,
        Default::default(),
        String::new(),
    );
    let release = fixture(100);
    let job = Arc::new(Download::new(&release));
    job.received.store(26, Ordering::Relaxed);
    let (tx, rx) = oneshot::channel();
    app.shell.updates = Updates {
        available: Some(release),
        pending: Some(rx),
        download: Some(job.clone()),
        ..Default::default()
    };
    app.show_settings();
    click(&ctx, l("后台下载"), |ui| app.preferences(ui.ctx()))?;
    assert!(app.shell.settings.is_none());
    job.received.store(62, Ordering::Relaxed);
    let out = frame(&ctx, vec![], |ui| {
        ui.set_width(244.);
        app.bottom_tools(ui);
    });
    assert!(
        out.shapes
            .iter()
            .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="62%"))
    );
    app.show_settings();
    assert_eq!(app.shell.settings.as_ref().map(|d| d.section), Some(3));
    app.shell.updates.start(&app.runtime, &ctx, true);
    assert!(
        app.shell
            .updates
            .download
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &job))
    );
    assert!(tx.send(Err("下载未完成，请检查网络和磁盘空间")).is_ok());
    app.shell.updates.poll(&app.runtime, &ctx, false);
    assert_eq!(app.shell.updates.progress(), None);
    assert!(!app.shell.updates.ready());
    Ok(())
}
