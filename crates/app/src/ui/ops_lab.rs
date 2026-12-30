//! Shared off-screen controls for the opt-in loopback tests.
use super::*;
use crate::locale::localize as l;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use zeroize::Zeroizing;

pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) fn terminal_keys() -> Vec<u8> {
    use egui::Key::*;
    [
        Insert, PageUp, PageDown, F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12,
    ]
    .into_iter()
    .flat_map(|key| {
        ssh::input(&egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        })
        .unwrap_or_default()
    })
    .collect()
}

#[test]
fn xterm_extended_keys() {
    assert_eq!(terminal_keys(), b"\x1b[2~\x1b[5~\x1b[6~\x1bOP\x1bOQ\x1bOR\x1bOS\x1b[15~\x1b[17~\x1b[18~\x1b[19~\x1b[20~\x1b[21~\x1b[23~\x1b[24~");
}

pub(crate) fn file_menu(entries: &[crate::files::Entry]) -> Result<(), &'static str> {
    let file = entries
        .iter()
        .find(|e| e.name == "README.md")
        .ok_or("fixture file")?;
    let ctx = scene();
    let mut choice = remote::Choice::None;
    let mut draw = |ui: &mut Ui| {
        for entry in entries {
            let (row, _) = ssh::file_row(ui, entry, true, false);
            row.context_menu(|ui| {
                remote::menu(
                    ui,
                    "/srv",
                    Some(entry),
                    Some(&crate::files::send::Queue::default()),
                    &mut choice,
                )
            });
        }
    };
    let out = frame(&ctx, vec![], &mut draw);
    let pos = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == file.name => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .ok_or("file name")?;
    frame(&ctx, vec![egui::Event::PointerMoved(pos)], &mut draw);
    for pressed in [true, false] {
        frame(
            &ctx,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            }],
            &mut draw,
        );
    }
    assert!(click(&ctx, l("只读查看"), &mut draw).is_ok());
    assert!(matches!(choice, remote::Choice::View(e, false) if e.name == file.name));
    Ok(())
}

pub(super) fn frame(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    mut paint: impl FnMut(&mut Ui),
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1280., 800.),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, &mut paint);
        },
    )
}

pub(super) fn click(
    ctx: &egui::Context,
    label: &str,
    mut paint: impl FnMut(&mut Ui),
) -> TestResult {
    frame(ctx, vec![], &mut paint);
    let output = frame(ctx, vec![], &mut paint);
    let pos = output
        .shapes
        .iter()
        .rev()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let pos = t.pos + t.galley.size() * 0.5;
                s.clip_rect.contains(pos).then_some(pos)
            }
            _ => None,
        })
        .ok_or_else(|| format!("not visible: {label}"))?;
    frame(ctx, vec![egui::Event::PointerMoved(pos)], &mut paint);
    for pressed in [true, false] {
        frame(
            ctx,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            }],
            &mut paint,
        );
    }
    Ok(())
}

pub(super) fn check_form(p: &Profile, secret: &str) -> TestResult {
    let ctx = egui::Context::default();
    let mut desktop = Desktop::from_book(
        Runtime::new()?,
        &ctx,
        None,
        Default::default(),
        String::new(),
    );
    desktop.draft = Some(p.clone());
    desktop.draft_secret = Zeroizing::new(secret.to_owned());
    let mut form = |ui: &mut Ui| {
        ui.set_width(504.);
        desktop.form(ui);
    };
    if p.driver == "mqtt" {
        click(&ctx, l("会话与订阅"), &mut form)?;
    }
    if p.driver == "mqtt" || p.queue() {
        click(&ctx, l("安全与权限"), &mut form)?;
        click(&ctx, l("基本连接"), &mut form)?;
    }
    click(&ctx, l("测试连接"), &mut form)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) && desktop.check.running() {
        if let Some(ok) = desktop.check.poll() {
            assert!(ok, "{} probe failed", p.driver);
            let out = frame(&ctx, vec![], |ui| {
                ui.set_width(504.);
                desktop.form(ui);
            });
            assert!(out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.text().starts_with(l("连接成功")))));
            eprintln!("{} form probe OK", p.driver);
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err("probe did not finish".into())
}

pub(super) fn scene() -> egui::Context {
    let ctx = egui::Context::default();
    crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
    theme::install(&ctx);
    ctx
}
