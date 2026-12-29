use super::*;
use crate::ui::test_frame::Capture;
use std::path::PathBuf;

#[test]
fn library_scroll_tracks() -> Result<(), Box<dyn std::error::Error>> {
    let ctx = Context::default();
    crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
    theme::install(&ctx);
    theme::reduce_motion(&ctx, true);
    let root = std::env::var_os("FDSHELL_EDGE_PATH").map(PathBuf::from);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut capture = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
    let mut lib = Library::default();
    for (theme, width) in [
        (egui::Theme::Light, 1024.),
        (egui::Theme::Dark, 740.),
        (egui::Theme::Light, 600.),
    ] {
        ctx.set_theme(theme);
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            lib.show("postgres");
            for frame in 0..4 {
                let mut input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 590.))),
                    ..Default::default()
                };
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(scale);
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |_| {});
                    lib.draw(ctx, true, &[]);
                });
                if let (Some(cap), Some(path)) = (&mut capture, &root) {
                    let file = path.join(format!("reference-{width}-{scale}.png"));
                    cap.push(&ctx, &out, (frame == 3).then_some(file.as_path()))?;
                }
                if frame == 3 {
                    let bars = out
                        .shapes
                        .iter()
                        .filter_map(|item| match &item.shape {
                            egui::Shape::Rect(r)
                                if r.rect.width() <= theme::SCROLLBAR + 0.5
                                    && r.rect.height() > 20. =>
                            {
                                Some(r.rect)
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                    let body = (width - 32.).min(888.);
                    let start = (width - body) * 0.5;
                    let edges = [start + 152., start + 152. + body * 0.35, start + body];
                    for right in edges {
                        let track = bars
                            .iter()
                            .find(|r| (right - r.right() - 1.).abs() < 0.6)
                            .ok_or("missing edge scroll")?;
                        assert!((track.top() - bars[0].top()).abs() < 0.6);
                        assert!((track.bottom() - bars[0].bottom()).abs() < 0.6);
                    }
                    assert!(lib.visible.contains(&lib.selected));
                }
            }
        }
    }
    Ok(())
}
