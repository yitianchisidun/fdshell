//! Native SFTP windows use desktop points. Resolve placement once per file so
//! redraws, title changes and moving the parent never undo a manual move.
use eframe::egui::{self, Context, Rect, ViewportBuilder, ViewportId, pos2, vec2};

pub(super) fn fit(owner: Rect, work: Rect) -> Rect {
    let room = (owner.size().min(work.size()) - vec2(48., 48.)).max(vec2(490., 260.));
    let size = room.min(vec2(960., 680.)).min(work.size());
    let start = (owner.center() - size * 0.5)
        .max(work.min)
        .min(work.max - size);
    Rect::from_min_size(start, size)
}

fn work_area(owner: Rect, scale: f32) -> Rect {
    #[cfg(windows)]
    if scale.is_finite() && scale > 0. {
        let p = owner.center() * scale;
        if let Ok(info) = winsafe::HMONITOR::MonitorFromPoint(
            winsafe::POINT {
                x: p.x.round() as i32,
                y: p.y.round() as i32,
            },
            winsafe::co::MONITOR::DEFAULTTONEAREST,
        )
        .GetMonitorInfo()
        {
            let w = info.rcWork;
            if w.right > w.left && w.bottom > w.top {
                return Rect::from_min_max(
                    pos2(w.left as f32, w.top as f32) / scale,
                    pos2(w.right as f32, w.bottom as f32) / scale,
                );
            }
        }
    }
    #[cfg(not(windows))]
    let _ = scale;
    owner
}

pub(super) fn builder(ctx: &Context, initial: &mut Option<Rect>) -> ViewportBuilder {
    let mut builder = ViewportBuilder::default()
        .with_decorations(false)
        .with_has_shadow(true)
        .with_inner_size([960., 680.])
        .with_min_inner_size([490., 260.]);
    if initial.is_none()
        && let Some(parent) = ctx.input(|i| i.viewport().inner_rect)
        && parent.is_finite()
        && parent.is_positive()
    {
        *initial = Some(fit(parent, work_area(parent, ctx.pixels_per_point())));
    }
    if let Some(rect) = initial {
        builder = builder.with_position(rect.min).with_inner_size(rect.size());
    }
    builder
}

// Only draw on the owner behind its focused child. Avoid transparent native
// surfaces (some graphics backends composite their margins as solid black).
pub(super) fn shadow(ctx: &Context, id: ViewportId) {
    let Some(rect) = ctx.input(|i| {
        let child = i.raw.viewports.get(&id)?;
        if child.focused != Some(true)
            || child.minimized == Some(true)
            || child.maximized == Some(true)
        {
            return None;
        }
        let owner = i.viewport();
        let ratio = child.native_pixels_per_point? / owner.native_pixels_per_point?;
        let bounds = child.outer_rect.or(child.inner_rect)?;
        let offset = owner.inner_rect?.min.to_vec2();
        Some(Rect::from_min_max(
            bounds.min * ratio - offset,
            bounds.max * ratio - offset,
        ))
    }) else {
        return;
    };
    if !rect.is_finite() || !rect.is_positive() || !ctx.viewport_rect().intersects(rect.expand(30.))
    {
        return;
    }
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        id.0.with("file-shadow"),
    ));
    let dark = ctx.style().visuals.dark_mode;
    for (offset, blur, alpha) in [
        (1, 6, if dark { 68 } else { 34 }),
        (6, 24, if dark { 104 } else { 46 }),
    ] {
        let shadow = egui::Shadow {
            offset: [0, offset],
            blur,
            spread: 0,
            color: egui::Color32::from_black_alpha(alpha),
        };
        painter.add(shadow.as_shape(rect, 4.));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centered_on_owner_and_constrained_to_the_actual_monitor() {
        for scale in [1., 1.25, 1.5, 2.] {
            let screen = Rect::from_min_size(pos2(-1920., 0.) / scale, vec2(1920., 1040.) / scale);
            let owner = screen.shrink(32.);
            let rect = fit(owner, screen);
            assert!(rect.center().distance(owner.center()) < 0.01);
            assert!(owner.contains_rect(rect));
            assert!(screen.contains_rect(fit(owner.translate(vec2(-560., 330.)), screen)));
        }
    }
}
