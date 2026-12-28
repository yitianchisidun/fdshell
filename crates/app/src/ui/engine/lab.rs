//! Render and interact with data returned by the isolated Docker daemon.
use super::*;
use crate::ui::ops_lab::{TestResult, check_form, click, frame, scene};
use std::time::{Duration, Instant};

fn profile() -> Result<Profile, Box<dyn std::error::Error>> {
    let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("root")?)
        .join("fdshell-test-services/docker/client.pem");
    let mut p = Profile::new("docker");
    p.host = "127.0.0.1".into();
    p.port = 22376;
    p.name = "lab".into();
    p.set_password(&zeroize::Zeroizing::new(std::fs::read_to_string(path)?))?;
    Ok(p)
}

fn settle(ctx: &egui::Context, w: &mut Workspace, p: &Profile, rt: &Runtime) -> TestResult {
    let start = Instant::now();
    loop {
        frame(ctx, vec![], |ui| w.show(ui, p, rt));
        if !w.error.is_empty() {
            return Err(w.error.into());
        }
        if w.pending.is_none() && w.next.is_none() {
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(30) {
            return Err("Docker panel timed out".into());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
#[ignore = "Requires the local disposable Docker fixture"]
fn docker_lab_navigation() -> TestResult {
    let rt = Runtime::new()?;
    let _fixture = rt.block_on(crate::docker::LAB.lock());
    let mut p = profile()?;
    check_form(&p, &p.password()?)?;
    let ctx = scene();
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.set_theme(theme);
        let mut w = Workspace::default();
        settle(&ctx, &mut w, &p, &rt)?;
        for (tab, label, row) in [
            (0, "容器", "lab-hello"),
            (1, "镜像", "lab/busybox:latest"),
            (2, "网络", "lab-net"),
            (3, "卷", "lab-data"),
            (4, "引擎", ""),
        ] {
            if tab != 0 {
                click(&ctx, l(label), |ui| w.show(ui, &p, &rt))?;
                settle(&ctx, &mut w, &p, &rt)?;
            }
            assert_eq!(w.tab, tab);
            if !row.is_empty() {
                let name = w
                    .rows
                    .iter()
                    .find(|r| r.name.contains(row))
                    .ok_or("sample resource")?
                    .name
                    .clone();
                click(&ctx, &name, |ui| w.show(ui, &p, &rt))?;
                settle(&ctx, &mut w, &p, &rt)?;
                assert!(!w.sel.is_empty());
            }
            for (i, op) in DETAILS[tab].iter().enumerate() {
                if i > 0 {
                    click(&ctx, super::label(op), |ui| w.show(ui, &p, &rt))?;
                    settle(&ctx, &mut w, &p, &rt)?;
                }
                assert_eq!(w.mode, i);
                assert!(!w.content.is_empty(), "{op}");
                if *op == "logs" {
                    assert!(w.content.contains("hello"));
                }
                eprintln!("{theme:?} {op} OK");
            }
        }
        // Exercise the submenu without submitting a local file operation.
        p.protect = false;
        click(&ctx, l("容器"), |ui| w.show(ui, &p, &rt))?;
        settle(&ctx, &mut w, &p, &rt)?;
        click(&ctx, "lab-hello", |ui| w.show(ui, &p, &rt))?;
        settle(&ctx, &mut w, &p, &rt)?;
        click(&ctx, l("文件"), |ui| w.show(ui, &p, &rt))?;
        click(&ctx, l("下载文件"), |ui| w.show(ui, &p, &rt))?;
        assert!(
            w.draft
                .as_ref()
                .is_some_and(|cmd| cmd.op == "cpout" && cmd.target == w.sel)
        );
        p.protect = true;
    }
    Ok(())
}

#[test]
#[ignore = "requires disposable local Docker lab and bundled Compose"]
fn docker_lab_secondary() -> TestResult {
    let rt = Runtime::new()?;
    let _lock = rt.block_on(crate::docker::LAB.lock());
    let mut p = profile()?;
    p.protect = false;
    let ctx = scene();
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.set_theme(theme);
        let mut w = Workspace::default();
        settle(&ctx, &mut w, &p, &rt)?;
        let click_row = |w: &mut Workspace, s: &str| click(&ctx, l(s), |ui| w.show(ui, &p, &rt));
        click_row(&mut w, "未运行")?;
        assert_eq!(w.state_filter, 3);
        click_row(&mut w, "全部")?;
        assert_eq!(w.state_filter, 0);
        click_row(&mut w, "lab-hello")?;
        settle(&ctx, &mut w, &p, &rt)?;
        let id = w.sel.clone();
        assert_eq!(w.windows, Some(false));
        click_row(&mut w, "JSON")?;
        assert!(w.show_json && w.content.contains(&id));
        click_row(&mut w, "日志")?;
        settle(&ctx, &mut w, &p, &rt)?;
        assert!(!w.show_json && w.content.contains("hello"));
        click_row(&mut w, "仅警告和错误")?;
        let output = frame(&ctx, vec![], |ui| w.show(ui, &p, &rt));
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="0 / 1"))
        );
        click_row(&mut w, "仅警告和错误")?;
        for op in ["cpin", "cpout", "exportfs"] {
            click_row(&mut w, "文件")?;
            click_row(&mut w, label(op))?;
            assert!(
                w.draft
                    .as_ref()
                    .is_some_and(|d| d.op == op && d.target == id)
            );
            click_row(&mut w, "取消")?;
            assert!(w.draft.is_none());
        }
        click_row(&mut w, "单次命令")?;
        click_row(&mut w, "当前用户")?;
        assert!(w.draft.as_ref().is_some_and(|d| d.payload == "id"));
        click_row(&mut w, "单次命令")?;
        settle(&ctx, &mut w, &p, &rt)?;
        assert!(w.command_output && w.content.contains("uid="));
        click_row(&mut w, "返回日志")?;
        settle(&ctx, &mut w, &p, &rt)?;
        assert!(!w.command_output && w.content.contains("hello"));
        click_row(&mut w, "镜像")?;
        settle(&ctx, &mut w, &p, &rt)?;
        click_row(&mut w, "lab/busybox:latest")?;
        settle(&ctx, &mut w, &p, &rt)?;
        for op in [
            "build",
            "loadimage",
            "run",
            "tag",
            "rmi",
            "saveimage",
            "push",
        ] {
            if matches!(op, "saveimage" | "push") {
                click_row(&mut w, "更多操作")?;
            }
            click_row(&mut w, label(op))?;
            assert!(w.draft.as_ref().is_some_and(|d| d.op == op), "{op}");
            click_row(&mut w, "取消")?;
            assert!(w.draft.is_none());
        }
        click_row(&mut w, "配置部署")?;
        w.studio.exercise(&ctx, &p, &rt)?;
        eprintln!(
            "{theme:?} Docker secondary: 2 status filters, JSON, log filter, 10 drafts cancelled, one-off exec and back, 4 deployment pages"
        );
    }
    Ok(())
}

#[test]
#[ignore = "Disposable Docker lab running fd-review-scroll with continuously numbered logs"]
fn docker_review_scrolling() -> TestResult {
    let rt = Runtime::new()?;
    let _fixture = rt.block_on(crate::docker::LAB.lock());
    let p = profile()?;
    let ctx = scene();
    let mut w = Workspace::default();
    settle(&ctx, &mut w, &p, &rt)?;
    let name = w
        .rows
        .iter()
        .find(|r| r.name.contains("fd-review-scroll"))
        .ok_or("test container")?
        .name
        .clone();
    for label in [name.as_str(), super::label("logs")] {
        click(&ctx, label, |ui| w.show(ui, &p, &rt))?;
        settle(&ctx, &mut w, &p, &rt)?;
    }
    assert_eq!(w.content.lines().count(), 200);
    if !w.follow {
        click(&ctx, l("自动刷新"), |ui| w.show(ui, &p, &rt))?;
        settle(&ctx, &mut w, &p, &rt)?;
    }
    assert!(w.follow);
    frame(
        &ctx,
        vec![
            egui::Event::PointerMoved(egui::pos2(1050., 620.)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., 540.),
                modifiers: Default::default(),
            },
        ],
        |ui| w.show(ui, &p, &rt),
    );
    for _ in 0..18 {
        frame(&ctx, vec![], |ui| w.show(ui, &p, &rt));
    }
    assert!(w.logs.held);
    if let Some(dir) = std::env::var_os("FDSHELL_PICKER_PREVIEW") {
        let tmp = scene();
        tmp.set_theme(egui::Theme::Light);
        crate::ui::theme::glass::set_enabled(&tmp, true);
        let path = std::path::PathBuf::from(dir).join("logs-held.png");
        let mut cap = crate::ui::test_frame::Capture::new(&rt, &tmp)?;
        for i in 0..5 {
            let out = frame(&tmp, vec![], |ui| w.show(ui, &p, &rt));
            cap.push(&tmp, &out, (i == 4).then_some(path.as_path()))?;
        }
    }
    let before = w.content.clone();
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(3100));
        frame(&ctx, vec![], |ui| w.show(ui, &p, &rt));
        assert!(w.pending.is_none() && w.next.is_none() && w.content == before);
    }
    click(&ctx, l("回到最新"), |ui| w.show(ui, &p, &rt))?;
    settle(&ctx, &mut w, &p, &rt)?;
    assert!(w.follow && !w.logs.held && w.content != before);
    eprintln!(
        "Held 200 lines across 3 polls, resumed {:?} -> {:?}",
        before.lines().last(),
        w.content.lines().last()
    );
    Ok(())
}
