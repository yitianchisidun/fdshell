//! Short, non-interactive acknowledgements. Never retain payloads or credentials.
use super::{egui, localize, theme};
use egui::{Context, Id, OutputCommand, Rect, vec2};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Success,
    Warning,
    Failure,
}
#[derive(Clone, Copy)]
struct Notice {
    start: f64,
    tone: Tone,
    label: &'static str,
    area: Option<Rect>,
    session: Option<u64>,
}
fn key(ctx: &Context) -> Id {
    Id::new(("feedback", ctx.viewport_id()))
}
#[cfg(test)]
pub(crate) fn failure(ctx: &Context) -> Option<&'static str> {
    let id = key(ctx);
    ctx.data(|d| d.get_temp::<Notice>(id))
        .filter(|n| n.tone == Tone::Failure)
        .map(|n| n.label)
}
pub(crate) fn success(ctx: &Context, label: &'static str) {
    post(ctx, Tone::Success, label);
}
pub(crate) fn post(ctx: &Context, tone: Tone, label: &'static str) {
    show(ctx, tone, label, None, None);
}
pub(super) fn centered(ctx: &Context, area: Rect, tone: Tone, label: &'static str) {
    show(ctx, tone, label, Some(area), None);
}
pub(super) fn session(ctx: &Context, id: u64, tone: Tone, label: &'static str) {
    show(ctx, tone, label, None, Some(id));
}
pub(super) fn retain_session(ctx: &Context, current: Option<u64>) {
    let id = key(ctx);
    ctx.data_mut(|d| {
        if d.get_temp::<Notice>(id)
            .is_some_and(|n| n.session.is_some() && n.session != current)
        {
            d.remove::<Notice>(id);
        }
    });
}
fn show(ctx: &Context, tone: Tone, label: &'static str, area: Option<Rect>, session: Option<u64>) {
    let id = key(ctx);
    let start = ctx.input(|i| i.time);
    ctx.data_mut(|d| {
        d.insert_temp(
            id,
            Notice {
                start,
                tone,
                label,
                area,
                session,
            },
        )
    });
    ctx.request_repaint();
}

// Handle explicit buttons and Ctrl+C in one place. Release the egui lock before OS calls.
fn dispatch(ctx: &Context, write: impl FnOnce(String) -> bool) {
    let text = ctx.output_mut(|out| {
        let mut last = None;
        out.commands.retain_mut(|cmd| match cmd {
            OutputCommand::CopyText(s) if !s.is_empty() => {
                last = Some(std::mem::take(s));
                false
            }
            _ => true,
        });
        last
    });
    if let Some(text) = text {
        if !text.contains(char::from(0)) && write(text) {
            success(ctx, "已复制");
        } else {
            post(ctx, Tone::Failure, "复制失败");
        }
    }
}

pub(super) fn finish(ctx: &Context) {
    #[cfg(windows)]
    dispatch(ctx, |text| {
        arboard::Clipboard::new()
            .and_then(|mut c| c.set_text(text))
            .is_ok()
    });
    let id = key(ctx);
    let Some(note) = ctx.data(|d| d.get_temp::<Notice>(id)) else {
        return;
    };
    let age = ctx.input(|i| i.time - note.start) as f32;
    let duration = if note.area.is_some() && note.tone == Tone::Failure {
        4.
    } else {
        theme::NOTICE
    };
    let left = duration - age;
    if left <= 0. {
        ctx.data_mut(|d| d.remove::<Notice>(id));
        return;
    }
    let mut painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, id));
    let style = ctx.style();
    let motion = style.animation_time > 0. && !ctx.input(|i| i.viewport().minimized == Some(true));
    if motion && (age < theme::FEEDBACK || left < theme::REVEAL) {
        painter.set_opacity(((age / theme::FEEDBACK).min(left / theme::REVEAL)).clamp(0.05, 1.));
        ctx.request_repaint_after(Duration::from_millis(16));
    } else {
        let wait = if motion { left - theme::REVEAL } else { left };
        ctx.request_repaint_after(Duration::from_secs_f32(wait.max(0.001)));
    }
    let colors = theme::palette(style.visuals.dark_mode);
    let ink = match note.tone {
        Tone::Success => colors.success,
        Tone::Warning => colors.warn,
        Tone::Failure => colors.failure,
    };
    let screen = note
        .area
        .unwrap_or_else(|| ctx.content_rect())
        .intersect(ctx.content_rect());
    let text = painter.layout(
        localize(note.label).into(),
        egui::FontId::proportional(theme::BODY),
        ink,
        (screen.width() - 84.).clamp(60., 380.),
    );
    let size = vec2(58. + text.size().x, text.size().y.max(18.) + 20.);
    let center = if note.area.is_some() {
        screen.center()
    } else {
        screen.center_bottom() - vec2(0., (screen.height() * 0.12).min(64.) + size.y / 2.)
    };
    let rect = Rect::from_center_size(center, size);
    painter.add(
        style
            .visuals
            .popup_shadow
            .as_shape(rect, theme::POPUP_RADIUS),
    );
    painter.rect(
        rect,
        theme::POPUP_RADIUS,
        colors.bg,
        egui::Stroke::new(1_f32, colors.line),
        egui::StrokeKind::Inside,
    );
    let c = rect.left_center() + vec2(25., 0.);
    let pen = egui::Stroke::new(1.7_f32, ink);
    match note.tone {
        Tone::Success => {
            painter.circle_stroke(c, 7.5, pen);
            painter.add(egui::Shape::line(
                vec![c + vec2(-3.7, 0.), c + vec2(-1., 2.6), c + vec2(3.9, -2.9)],
                pen,
            ));
        }
        Tone::Warning => {
            painter.add(egui::Shape::convex_polygon(
                vec![c - vec2(0., 8.), c + vec2(8., 7.), c + vec2(-8., 7.)],
                colors.caution,
                egui::Stroke::NONE,
            ));
            let dark = theme::palette(false).ink;
            painter.line_segment(
                [c - vec2(0., 2.), c + vec2(0., 2.)],
                egui::Stroke::new(1.6_f32, dark),
            );
            painter.circle_filled(c + vec2(0., 4.4), 0.95, dark);
        }
        Tone::Failure => {
            painter.circle_stroke(c, 7.5, pen);
            for v in [vec2(3., 3.), vec2(-3., 3.)] {
                painter.line_segment([c - v, c + v], pen);
            }
        }
    }
    painter.galley(c + vec2(17., -text.size().y / 2.), text, ink);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipboard_reports_outcome_once_without_retaining_text() {
        let ctx = Context::default();
        for (written, tone) in [(true, Tone::Success), (false, Tone::Failure)] {
            ctx.copy_text("synthetic".to_string());
            dispatch(&ctx, |v| v == "synthetic" && written);
            let mut repeated = false;
            dispatch(&ctx, |_| {
                repeated = true;
                false
            });
            assert!(!repeated);
            let id = key(&ctx);
            assert_eq!(
                ctx.data(|d| d.get_temp::<Notice>(id).map(|n| n.tone)),
                Some(tone)
            );
        }
    }
    #[test]
    fn feedback_replaces_and_expires_even_without_motion() {
        let ctx = Context::default();
        theme::reduce_motion(&ctx, true);
        let id = key(&ctx);
        for now in [0., 1., 2., 3.] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(now),
                    ..Default::default()
                },
                |ctx| {
                    if now == 0. {
                        success(ctx, "已复制");
                    }
                    if now == 1. {
                        post(ctx, Tone::Warning, "已取消");
                    }
                    finish(ctx);
                },
            );
            assert_eq!(ctx.data(|d| d.get_temp::<Notice>(id).is_some()), now < 3.);
        }
    }
}
