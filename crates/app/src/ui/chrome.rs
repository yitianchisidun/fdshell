//! Native viewport actions for the frameless desktop window.
use super::localize;
use eframe::egui::{
    self, Color32, CursorIcon, PointerButton, Pos2, Rect, ResizeDirection, Sense, Stroke,
    StrokeKind, Ui, ViewportCommand, pos2, vec2,
};

const BUTTON_WIDTH: f32 = 46.;
const BUTTON_HEIGHT: f32 = 36.;
const EDGE: f32 = 4.;

/// Eframe centers against the full monitor, including the Windows taskbar.
/// Keep equal margins without changing the size after the first paint.
pub(crate) fn fit_initial_window(mut viewport: egui::ViewportBuilder) -> egui::ViewportBuilder {
    if let (Some(mut pos), Some(mut size)) = (viewport.position, viewport.inner_size) {
        let min = viewport.min_inner_size.unwrap_or_default();
        for (offset, span, limit, inset) in [
            (&mut pos.x, &mut size.x, min.x, 16.),
            (&mut pos.y, &mut size.y, min.y, 52.),
        ] {
            let reserve = (inset - *offset).clamp(0., (*span - limit).max(0.) / 2.);
            *offset += reserve;
            *span -= reserve * 2.;
        }
        viewport = viewport.with_position(pos).with_inner_size(size);
    }
    viewport
}

// Winit may show an unpainted window for SW_MAXIMIZE. Allocate the first
// swap chain at the work-area size instead, then maximize after presenting.
// Keep the normal bounds for the first user-initiated restore.
pub(crate) fn startup_window(
    viewport: egui::ViewportBuilder,
    maximized: bool,
    normal: &std::sync::OnceLock<(Pos2, egui::Vec2)>,
) -> egui::ViewportBuilder {
    let viewport = fit_initial_window(viewport);
    #[cfg(windows)]
    if maximized
        && let (Some(pos), Some(size)) = (viewport.position, viewport.inner_size)
        && let Ok(info) = winsafe::HMONITOR::MonitorFromPoint(
            winsafe::POINT::default(),
            winsafe::co::MONITOR::DEFAULTTOPRIMARY,
        )
        .GetMonitorInfo()
    {
        let m = info.rcMonitor;
        let w = info.rcWork;
        let scale = (m.right - m.left) as f32 / (pos.x * 2. + size.x);
        if scale.is_finite() && scale > 0. && w.right > w.left && w.bottom > w.top {
            let _ = normal.set((pos, size));
            return viewport
                .with_position(pos2(w.left as f32 / scale, w.top as f32 / scale))
                .with_inner_size(
                    vec2((w.right - w.left) as f32, (w.bottom - w.top) as f32) / scale,
                );
        }
    }
    #[cfg(not(windows))]
    let _ = (maximized, normal);
    viewport
}

pub(crate) fn icon() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../../assets/mark.rgba").to_vec(),
        width: 128,
        height: 128,
    }
}

/// An opaque sheet keeps text legible even with system shadows disabled.
/// Leave the resize zone clear and let the desktop compositor own the shadow.
pub(crate) fn file_window(
    ctx: &egui::Context,
    title: &str,
    dirty: bool,
    hint: Option<&str>,
    show: impl FnOnce(&mut Ui),
) {
    #[cfg(windows)]
    let first_frame = ctx.cumulative_frame_nr() == 0;
    #[cfg(windows)]
    if ctx.input(|i| {
        i.focused
            && (first_frame
                || i.events
                    .iter()
                    .any(|event| matches!(event, egui::Event::WindowFocused(true))))
    }) && let Some(window) = winsafe::HWND::GetActiveWindow()
        && window.GetWindowText().as_deref() == Ok(title)
    {
        let _ = window.DwmExtendFrameIntoClientArea(&winsafe::MARGINS {
            cxLeftWidth: 1,
            cxRightWidth: 1,
            cyTopHeight: 1,
            cyBottomHeight: 1,
        });
    }
    let global = super::theme::reading::backdrop(ctx, super::theme::reading::Layer::Window);
    file_title(ctx, title, dirty, hint);
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(if global {
            egui::Color32::TRANSPARENT
        } else {
            ctx.style().visuals.window_fill
        }))
        .show(ctx, |ui| {
            if global {
                super::theme::reading::style_content(ui);
            }
            show(ui)
        });
    // Unframed windows still need a visible boundary with OS shadows off.
    if !ctx.input(|i| i.viewport().maximized == Some(true)) {
        let palette = super::theme::palette(ctx.style().visuals.dark_mode);
        let stroke = palette.bg.lerp_to_gamma(
            palette.edge,
            if ctx.input(|i| i.focused) { 0.74 } else { 0.54 },
        );
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("file-edge"),
        ))
        .rect_stroke(
            ctx.viewport_rect(),
            0.,
            Stroke::new(1_f32, stroke),
            StrokeKind::Inside,
        );
    }
    resize(ctx);
}

/// A native caption cannot tint just the filename. Paint it in the same
/// draggable strip and use the same window actions as the primary viewport.
pub(super) fn file_title(ctx: &egui::Context, title: &str, dirty: bool, hint: Option<&str>) {
    let palette = super::theme::palette(ctx.style().visuals.dark_mode);
    egui::TopBottomPanel::top("file-caption")
        .exact_height(BUTTON_HEIGHT)
        .frame(egui::Frame::NONE.fill(super::theme::reading::rail(
            palette.side.lerp_to_gamma(palette.line, 0.70),
            super::theme::reading::window_paper(ctx),
        )))
        .show(ctx, |ui| {
            let rect = ui.max_rect();
            let end = rect.right() - 3. * BUTTON_WIDTH - 10.;
            let start = rect.left() + 36.;
            let painter = ui.painter().with_clip_rect(Rect::from_min_max(
                pos2(start, rect.top()),
                pos2(end, rect.bottom()),
            ));
            let colors = super::theme::colors(ui);
            let (prefix, name) = title
                .rsplit_once('/')
                .map_or(("", title), |(base, name)| (&title[..base.len() + 1], name));
            super::file_mark::paint(
                ui,
                name,
                false,
                Rect::from_center_size(rect.left_center() + vec2(20., 0.), vec2(16., 16.)),
            );
            let font = egui::FontId::proportional(14.);
            let file = painter.layout_no_wrap(
                name.to_owned(),
                font.clone(),
                if dirty {
                    colors.warn
                } else {
                    ui.visuals().text_color()
                },
            );
            let path =
                painter.layout_no_wrap(prefix.to_owned(), font, ui.visuals().weak_text_color());
            let mut pos = pos2(
                (end - path.size().x - file.size().x).min(start),
                rect.center().y - file.size().y / 2.,
            );
            let ink = ui.visuals().text_color();
            let width = path.size().x;
            painter.galley(pos, path, ink);
            pos.x += width;
            if let Some(text) = hint {
                let name = Rect::from_min_size(pos, file.size()).intersect(painter.clip_rect());
                if name.is_positive() {
                    ui.interact(name, ui.id().with("save-mode"), egui::Sense::hover())
                        .on_hover_text(text);
                }
            }
            painter.galley(pos, file, ink);
            ui.painter().hline(
                rect.x_range(),
                rect.bottom() - 0.5,
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
            controls(ui, false);
        });
}
// Windows can deliver a quick gesture entirely between two repaints. Native
// StartDrag then sees a released button. Recover just that missing displacement
// if the window has not already moved or snapped under the OS.
fn finish_caption_drag(ui: &Ui, response: &egui::Response) {
    let ctx = ui.ctx();
    let key = response.id.with(("caption-press", ctx.viewport_id()));
    let (pressed, released, bounds, active) = ctx.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.viewport().outer_rect,
            i.focused
                && i.viewport().maximized != Some(true)
                && i.viewport().fullscreen != Some(true),
        )
    });
    if !pressed && !released && active {
        return;
    }
    if !active || !ui.is_enabled() || response.double_clicked() {
        ctx.data_mut(|d| d.remove::<(Pos2, Rect)>(key));
        return;
    }
    if pressed {
        let start = caption_point(ctx, true).filter(|&pos| {
            response.interact_rect.contains(pos)
                && ctx.layer_id_at(pos) == Some(ui.layer_id())
                && !ctx.is_popup_open()
                && ctx.memory(|m| m.top_modal_layer().is_none())
        });
        ctx.data_mut(|d| {
            d.remove::<(Pos2, Rect)>(key);
            if let Some(pair) = start.zip(bounds) {
                d.insert_temp(key, pair);
            }
        });
    }
    if released
        && let Some((start, before)) = ctx.data_mut(|d| {
            let prior = d.get_temp::<(Pos2, Rect)>(key);
            d.remove::<(Pos2, Rect)>(key);
            prior
        })
        && bounds == Some(before)
        && let Some(end) = caption_point(ctx, false)
        && (end - start).length_sq() >= 25.
    {
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(before.min + (end - start)));
    }
}

fn caption_point(ctx: &egui::Context, down: bool) -> Option<Pos2> {
    ctx.input(|i| {
        i.events.iter().rev().find_map(|event| match event {
            egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                ..
            } if *pressed == down => Some(*pos),
            _ => None,
        })
    })
}

/// The logo and the space after the tabs are both native caption areas.
pub(super) fn caption(ui: &Ui, drag: Rect) {
    if drag.is_positive() {
        let response = ui.interact(drag, ui.id().with("window-drag"), Sense::click_and_drag());
        finish_caption_drag(ui, &response);
        if response.double_clicked() {
            let maximized = ui.input(|i| i.viewport().maximized == Some(true));
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if response.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }
}

pub(super) fn controls(ui: &mut Ui, busy: bool) {
    let maximized = ui.input(|i| i.viewport().maximized == Some(true));
    let client = if maximized {
        ui.ctx().content_rect()
    } else {
        ui.ctx().content_rect().shrink(EDGE)
    };
    let bar = ui.max_rect();
    let left = bar.right() - 3. * BUTTON_WIDTH;
    let top = bar.center().y - BUTTON_HEIGHT / 2.;
    let drag = Rect::from_min_max(
        pos2(ui.cursor().left(), bar.top().max(client.top())),
        pos2(left, bar.bottom()),
    );
    caption(ui, drag);

    let buttons = [
        ("最小化", ViewportCommand::Minimized(true)),
        (
            if maximized { "还原" } else { "最大化" },
            ViewportCommand::Maximized(!maximized),
        ),
        ("关闭窗口", ViewportCommand::Close),
    ];
    for (index, (label, command)) in buttons.into_iter().enumerate() {
        let close = index == 2;
        let enabled = !close || !busy;
        let rect = Rect::from_min_size(
            pos2(left + index as f32 * BUTTON_WIDTH, top),
            vec2(BUTTON_WIDTH, BUTTON_HEIGHT),
        );
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui
            .interact(
                rect.intersect(client),
                ui.id().with(("window-button", index)),
                sense,
            )
            .on_hover_text(localize(label));
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, localize(label))
        });
        let hot = enabled && (response.hovered() || response.is_pointer_button_down_on());
        let painter = ui.painter();
        let visuals = ui.visuals();
        if hot {
            let fill = if close {
                super::theme::colors(ui).danger
            } else {
                visuals.widgets.hovered.bg_fill
            };
            painter.rect_filled(rect, 4., fill);
        }
        if response.has_focus() && super::theme::keyboard_focus(ui) {
            painter.rect_stroke(rect, 4., visuals.selection.stroke, StrokeKind::Inside);
        }
        let ink = if !enabled {
            visuals.weak_text_color()
        } else if hot && close {
            Color32::WHITE
        } else {
            visuals.text_color()
        };
        let pen = Stroke::new(1_f32, ink);
        let c = rect.center();
        let line = |a: egui::Vec2, b: egui::Vec2| {
            painter.line_segment([c + a, c + b], pen);
        };
        match index {
            0 => line(vec2(-5., 0.), vec2(5., 0.)),
            1 => {
                let mut square = Rect::from_center_size(c, vec2(10., 10.));
                if maximized {
                    line(vec2(-3., -3.), vec2(-3., -5.));
                    line(vec2(-3., -5.), vec2(5., -5.));
                    line(vec2(5., -5.), vec2(5., 3.));
                    line(vec2(5., 3.), vec2(3., 3.));
                    square.max += vec2(-2., 0.);
                    square.min += vec2(0., 2.);
                }
                painter.rect_stroke(square, 1., pen, StrokeKind::Middle);
            }
            _ => {
                line(vec2(-5., -5.), vec2(5., 5.));
                line(vec2(5., -5.), vec2(-5., 5.));
            }
        }
        if enabled && response.clicked() {
            ui.ctx().send_viewport_cmd(command);
        }
    }
}

fn resize_target(rect: Rect, pos: Pos2) -> Option<(ResizeDirection, CursorIcon)> {
    use ResizeDirection::*;
    if !rect.contains(pos) {
        return None;
    }
    let left = pos.x < rect.left() + EDGE;
    let right = pos.x > rect.right() - EDGE;
    let top = pos.y < rect.top() + EDGE;
    let bottom = pos.y > rect.bottom() - EDGE;
    Some(match (left, right, top, bottom) {
        (true, _, true, _) => (NorthWest, CursorIcon::ResizeNorthWest),
        (true, _, _, true) => (SouthWest, CursorIcon::ResizeSouthWest),
        (_, true, true, _) => (NorthEast, CursorIcon::ResizeNorthEast),
        (_, true, _, true) => (SouthEast, CursorIcon::ResizeSouthEast),
        (true, _, _, _) => (West, CursorIcon::ResizeWest),
        (_, true, _, _) => (East, CursorIcon::ResizeEast),
        (_, _, true, _) => (North, CursorIcon::ResizeNorth),
        (_, _, _, true) => (South, CursorIcon::ResizeSouth),
        _ => return None,
    })
}

// A visible scrollbar owns the entire gesture, including the first press.
// Reset the claim after every viewport pass. A window without overflow keeps
// all eight resize directions, including its bottom-right corner.
fn scroll_claim(ctx: &egui::Context) -> egui::Id {
    egui::Id::new(("scroll-hit", ctx.viewport_id()))
}
pub(super) fn protect_scroll<R>(
    ctx: &egui::Context,
    output: &egui::scroll_area::ScrollAreaOutput<R>,
) {
    let rect = output.inner_rect;
    let over = ctx.input(|i| {
        i.pointer.hover_pos().is_some_and(|p| {
            rect.contains(p)
                && ((output.content_size.y > rect.height() + 0.5
                    && p.x >= rect.right() - super::theme::SCROLLBAR)
                    || (output.content_size.x > rect.width() + 0.5
                        && p.y >= rect.bottom() - super::theme::SCROLLBAR))
        })
    });
    if over {
        let id = scroll_claim(ctx);
        ctx.data_mut(|data| data.insert_temp(id, true));
    }
}
pub(super) fn resize(ctx: &egui::Context) {
    let claim = scroll_claim(ctx);
    let scrolling = ctx
        .data_mut(|d| d.remove_temp::<bool>(claim))
        .unwrap_or(false);
    let bounds = ctx.content_rect();
    if ctx.input(|i| i.viewport().maximized == Some(true) || i.viewport().fullscreen == Some(true))
    {
        return;
    }
    // The frame is a hit zone only. Painting over the content here gives
    // every restored viewport an extra border, including the file viewer.
    if scrolling {
        return;
    }
    let target = ctx.input(|i| {
        let pressed = i.pointer.primary_pressed();
        if i.pointer.any_down() && !pressed {
            return None;
        }
        let (direction, cursor) = resize_target(bounds, i.pointer.hover_pos()?)?;
        Some((direction, cursor, pressed))
    });
    if let Some((direction, cursor, pressed)) = target {
        ctx.set_cursor_icon(cursor);
        if pressed {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_caption_drag_moves_only_an_unchanged_window() {
        for (start, end, already_moved, expected) in [
            (210., 410., false, true),
            (410., 210., false, true),
            (210., 410., true, false),
            (210., 212., false, false),
            (570., 410., false, false),
        ] {
            let ctx = egui::Context::default();
            let mut moves = vec![];
            for step in 0..3 {
                let mut input = egui::RawInput::default();
                let size = vec2(600., 360.);
                let shifted = step == 2 && already_moved;
                input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size));
                input
                    .viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .outer_rect = Some(Rect::from_min_size(
                    pos2(if shifted { 320. } else { 120. }, 160.),
                    size,
                ));
                for (x, pressed) in [(start, true), (end, false)] {
                    let event_frame = if already_moved && pressed { 1 } else { 2 };
                    if step == event_frame {
                        let pos = pos2(x, 18.);
                        input.events.push(egui::Event::PointerMoved(pos));
                        input.events.push(egui::Event::PointerButton {
                            pos,
                            pressed,
                            button: PointerButton::Primary,
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                }
                let output = ctx.run(input, |ctx| {
                    file_title(ctx, "demo · /example.sh", false, None)
                });
                for command in &output.viewport_output[&egui::ViewportId::ROOT].commands {
                    if let ViewportCommand::OuterPosition(p) = command {
                        moves.push(*p);
                    }
                }
            }
            assert_eq!(
                moves,
                if expected {
                    vec![pos2(120. + end - start, 160.)]
                } else {
                    vec![]
                }
            );
        }
    }

    #[test]
    fn overflow_edges_do_not_begin_a_window_resize() {
        for (pos, overflow) in [
            (pos2(498., 70.), true),
            (pos2(60., 297.), true),
            (pos2(498., 70.), false),
        ] {
            let ctx = egui::Context::default();
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500., 300.))),
                ..Default::default()
            };
            input.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let scroll =
                            egui::ScrollArea::both()
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    if overflow {
                                        ui.set_min_size(vec2(800., 700.));
                                    }
                                });
                        protect_scroll(ctx, &scroll);
                    });
                resize(ctx);
            });
            assert_eq!(
                out.viewport_output.values().any(|v| v
                    .commands
                    .iter()
                    .any(|c| matches!(c, ViewportCommand::BeginResize(_)))),
                !overflow
            );
        }
    }
    #[test]
    fn first_window_keeps_footer_visible_and_preserves_roomy_monitors() {
        for (width, height) in [(1280., 720.), (1536., 824.), (1920., 1080.)] {
            let size = egui::vec2(1240., 780_f32.min(height));
            let pos = egui::pos2((width - size.x) / 2., (height - size.y) / 2.);
            let fitted = fit_initial_window(
                egui::ViewportBuilder::default()
                    .with_inner_size(size)
                    .with_position(pos)
                    .with_min_inner_size([670., 480.]),
            );
            let start = fitted.position.unwrap_or_default();
            let end = start + fitted.inner_size.unwrap_or_default();
            assert!(start.y >= 52. && end.y <= height - 52.);
            assert_eq!(start.x, width - end.x);
            if height > 1000. {
                assert_eq!(fitted.inner_size, Some(size));
            }
        }
    }

    #[test]
    fn resizing_does_not_paint_a_window_outline() {
        for scale in [0.75, 1., 1.25, 1.5, 1.75, 2., 3.] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            let out = ctx.run(egui::RawInput::default(), resize);
            assert!(out.shapes.is_empty());
        }
    }

    #[test]
    fn only_the_outer_frame_initiates_resizing() {
        use ResizeDirection::*;
        let bounds = Rect::from_min_size(pos2(0., 0.), vec2(900., 600.));
        for (point, expected) in [
            (bounds.left_top(), NorthWest),
            (bounds.center_top(), North),
            (bounds.right_top(), NorthEast),
            (bounds.right_center(), East),
            (bounds.right_bottom(), SouthEast),
            (bounds.center_bottom(), South),
            (bounds.left_bottom(), SouthWest),
            (bounds.left_center(), West),
        ] {
            assert_eq!(resize_target(bounds, point).map(|t| t.0), Some(expected));
        }
        assert!(resize_target(bounds, bounds.center()).is_none());
        assert!(resize_target(bounds, pos2(877., 22.)).is_none());
        assert!(resize_target(bounds, pos2(-1., 0.)).is_none());
    }
}
