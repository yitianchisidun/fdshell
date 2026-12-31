//! Validate the rendered keystore row and the native picker's completion.
use super::*;
use crate::{
    locale::Language,
    ui::{ops_lab::scene, test_frame::Capture},
};
use egui::{Rect, Shape};

fn draw(
    ctx: &egui::Context,
    state: &mut Check,
    p: &mut Profile,
    width: f32,
    scale: f32,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(
            egui::Pos2::ZERO,
            vec2(width + 40., if width < 396. { 214. } else { 132. }),
        )),
        events,
        ..Default::default()
    };
    input
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(scale);
    ctx.run(input, |ctx| {
        let before = p.clone();
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(20))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(16., 4.);
                ui.spacing_mut().interact_size.y = 20.;
                state.dm_tls(ui, p);
            });
        if before != *p {
            state.invalidate_input();
        }
    })
}

#[test]
fn selected_file_focuses_store_password_only() -> Result<(), &'static str> {
    let ctx = egui::Context::default();
    let mut state = Check::default();
    let mut p = Profile::new("dm");
    p.host = "localhost".into();
    p.user = "demo".into();
    p.set_password("login-canary")?;
    let frame = |state: &mut Check, p: &mut Profile, events| draw(&ctx, state, p, 504., 1., events);
    frame(&mut state, &mut p, vec![]);
    let (tx, rx) = tokio::sync::oneshot::channel();
    state.file_picker = Some(rx);
    tx.send(Some(vec![r"C:\dm\.keystore".into()]))
        .map_err(|_| "picker")?;
    frame(&mut state, &mut p, vec![]);
    let output = frame(
        &mut state,
        &mut p,
        vec![egui::Event::Text("store-canary".into())],
    );
    assert!(
        !output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape,Shape::Text(t) if t.galley.text().contains("canary")))
    );
    assert_eq!(&p.dm_keystore, r"C:\dm\.keystore");
    assert_eq!(p.dm_store_pass()?.as_str(), "store-canary");
    // New trust material invalidates a login sealed before the file was selected.
    assert!(!p.has_password() && p.password().is_err());
    p.set_password("login-canary")?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    state.file_picker = Some(rx);
    tx.send(None).map_err(|_| "cancel")?;
    frame(&mut state, &mut p, vec![]);
    assert_eq!(p.dm_store_pass()?.as_str(), "store-canary");
    assert_eq!(p.password()?.as_str(), "login-canary");
    Ok(())
}

#[test]
fn dm_field_baselines_and_wrapping() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::var_os("FDSHELL_DM_FORM_SHOTS").map(std::path::PathBuf::from);
    let rt = root.as_ref().map(|_| Runtime::new()).transpose()?;
    for (scheme, lang, width) in [
        (egui::Theme::Light, Language::Simplified, 504.),
        (egui::Theme::Dark, Language::English, 300.),
    ] {
        lang.activate();
        let ctx = scene();
        ctx.set_theme(scheme);
        let mut capture = rt
            .as_ref()
            .map(|runtime| Capture::new(runtime, &ctx))
            .transpose()?;
        let mut state = Check::default();
        let mut p = Profile::new("dm");
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let mut out = draw(&ctx, &mut state, &mut p, width, scale, vec![]);
            if let Some(cap) = &mut capture {
                cap.push(&ctx, &out, None)?;
            }
            out = draw(&ctx, &mut state, &mut p, width, scale, vec![]);
            let center = |label: &str| {
                out.shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Text(t) if t.galley.text() == label => {
                            Some(t.pos.y + t.galley.size().y * 0.5)
                        }
                        _ => None,
                    })
                    .ok_or("missing field label")
            };
            let path = center(".keystore")?;
            let pass = center(l("密码"))?;
            let icons = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Mesh(m) => Some(m.calc_bounds().center()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(icons.len(), 2);
            let aligned = |a: f32, b: f32| {
                assert!((a - b).abs() * scale <= 1.01, "{width} @ {scale}x: {a} {b}")
            };
            aligned(icons[0].y, path);
            aligned(icons[1].y, pass);
            if width > 400. {
                aligned(path, pass);
                aligned(center(l("达梦密钥库"))?, center(l("密钥库密码"))?);
            } else {
                assert!(pass > path + 32.);
                aligned(icons[0].x, icons[1].x);
            }
            if let (Some(root), Some(cap)) = (&root, &mut capture) {
                cap.push(
                    &ctx,
                    &out,
                    Some(&root.join(format!("dm-store-{width}-{scale}.png"))),
                )?;
            }
        }
    }
    Language::System.activate();
    Ok(())
}
