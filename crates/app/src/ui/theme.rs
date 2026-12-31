//! Shared appearance for the main window, native viewports and overlays.
mod clock;
mod dialog;
pub(crate) use dialog::{Dialog, dialog_heading, dialog_label, inspection_heading};
pub(crate) mod color_well;
pub(crate) mod reading;
pub(crate) use clock::time_columns;
mod fields;
pub(crate) mod glass;
#[cfg(test)]
mod overlay_tests;
pub(crate) use fields::{
    disclosure, drag_open, embedded_edit, entry, field_face, field_frame, key_recorder, line_edit,
    number, picker_face, search_face, seconds,
};
mod material;
pub(super) use material::{SWITCH_TRAVEL, paint_switch, track_pointer};
pub use material::{Slide, sidebar, tab_marker};
mod tokens;
pub(crate) use tokens::*;

use crate::egui::emath::GuiRounding;
use crate::egui::{self, Color32, Context, FontId, Rect, Response, Stroke, TextStyle, Ui, vec2};

// Synthetic substrate only. Keep the three colour samples independent
// of the active palette so optical comparisons remain reproducible.
#[cfg(test)]
const OPTICAL_SAMPLES: [Color32; 3] = [
    Color32::from_gray(26),
    Color32::from_gray(117),
    Color32::from_rgb(0, 147, 137),
];

/// Neutral reference card for the optical capture, sRGB 237.
#[cfg(test)]
const REFERENCE_CARD: Color32 = Color32::from_gray(237);

pub fn palette(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
}

pub fn colors(ui: &Ui) -> &'static Palette {
    palette(ui.visuals().dark_mode)
}

/// Let a vertical scroller use its panel's trailing padding. Content retains
/// its original width, so toggling overflow never moves row actions or headers.
pub fn edge_scroll<R>(
    ui: &mut Ui,
    padding: f32,
    show: impl FnOnce(&mut Ui, f32) -> egui::scroll_area::ScrollAreaOutput<R>,
) {
    let original = ui.available_rect_before_wrap();
    let edge = (original.right() + (padding - 1.).max(0.))
        .min(ui.clip_rect().right())
        .max(original.right());
    let mut track = ui.new_child(egui::UiBuilder::new().max_rect(original.with_max_x(edge)));
    let output = show(&mut track, original.width());
    super::chrome::protect_scroll(ui.ctx(), &output);
    ui.advance_cursor_after_rect(track.min_rect().with_max_x(original.right()));
}

/// A standalone panel owns the whole track. Padding belongs to its contents.
pub fn panel_scroll(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    inset: i8,
    content: impl FnOnce(&mut Ui),
) -> Rect {
    let output = egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin::same((inset - 1).max(0)))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    content(ui);
                });
        });
    super::chrome::protect_scroll(ui.ctx(), &output);
    output.inner_rect
}

pub fn install(ctx: &Context) {
    ctx.on_begin_pass(
        "focus-visible",
        std::sync::Arc::new(|ctx| {
            let modality = ctx.input(|i| {
                if i.pointer.any_pressed() {
                    Some(false)
                } else if i
                    .events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
                {
                    Some(true)
                } else {
                    None
                }
            });
            if let Some(keyboard) = modality {
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("keyboard-focus"), keyboard));
            }
        }),
    );
    for mode in [egui::Theme::Light, egui::Theme::Dark] {
        let dark = mode == egui::Theme::Dark;
        ctx.style_mut_of(mode, |style| {
            let p = palette(dark);
            for (role, size) in [
                (TextStyle::Body, BODY),
                (TextStyle::Button, BODY),
                (TextStyle::Small, CAPTION),
            ] {
                style.text_styles.insert(role, FontId::proportional(size));
            }
            style.text_styles.insert(
                TextStyle::Heading,
                FontId::new(TITLE, egui::FontFamily::Name("display".into())),
            );
            style.animation_time = REVEAL;
            style.spacing.button_padding = vec2(GUTTER, 5.);
            style.spacing.menu_margin = egui::Margin::same(5);
            // Keep short service lists fully visible at toolbar row height.
            style.spacing.combo_height = 288_f32.max(
                (crate::mcp::AUDIT_SERVICES.len() + 1) as f32
                    * (32. + style.spacing.item_spacing.y),
            );
            style.spacing.window_margin = egui::Margin::same(INSET as i8);
            style.spacing.scroll = egui::style::ScrollStyle {
                bar_width: SCROLLBAR,
                floating_width: SCROLLBAR * 0.5,
                handle_min_length: 24.,
                dormant_handle_opacity: 0.26,
                active_handle_opacity: 0.40,
                interact_handle_opacity: 0.50,
                active_background_opacity: 0.,
                interact_background_opacity: 0.,
                ..egui::style::ScrollStyle::floating()
            };
            let v = &mut style.visuals;
            v.override_text_color = Some(p.ink);
            v.weak_text_color = Some(p.muted);
            v.hyperlink_color = p.blue;
            v.warn_fg_color = p.warn;
            v.error_fg_color = p.failure;
            v.button_frame = false;
            v.selection.bg_fill = p.picked;
            v.selection.stroke = Stroke::new(1.25_f32, p.focus);
            v.window_stroke = Stroke::new(1_f32, p.line);
            v.panel_fill = p.bg;
            v.window_fill = p.glass;
            v.extreme_bg_color = p.glass;
            v.text_edit_bg_color = Some(p.glass);
            v.faint_bg_color = p.side;
            v.code_bg_color = p.side;
            v.interact_cursor = Some(egui::CursorIcon::PointingHand);
            v.menu_corner_radius = egui::CornerRadius::same(POPUP_RADIUS as u8);
            v.window_corner_radius = egui::CornerRadius::same(MODAL_RADIUS as u8);
            v.popup_shadow = egui::epaint::Shadow {
                offset: [0, 5],
                blur: 24,
                spread: 0,
                color: Color32::from_black_alpha(if dark { 84 } else { 39 }),
            };
            v.window_shadow = egui::epaint::Shadow {
                offset: [0, 12],
                blur: 36,
                ..v.popup_shadow
            };
            for (widget, fill, stroke, fg) in [
                (&mut v.widgets.noninteractive, p.bg, p.line, p.ink),
                (&mut v.widgets.inactive, p.bg, p.line, p.ink),
                (&mut v.widgets.hovered, p.hover, p.edge, p.heading),
                (&mut v.widgets.active, p.picked, p.focus, p.heading),
                (
                    &mut v.widgets.open,
                    p.picked,
                    Color32::TRANSPARENT,
                    p.heading,
                ),
            ] {
                widget.corner_radius = egui::CornerRadius::same(RADIUS as u8);
                widget.bg_fill = fill;
                widget.weak_bg_fill = fill;
                widget.bg_stroke = Stroke::new(1_f32, stroke);
                widget.fg_stroke = Stroke::new(1_f32, fg);
                widget.expansion = 0.;
            }
        });
    }
}

/// A short reveal over the actual first frame, with no blocking overlay or timer
/// once it settles. Render against the active palette, including on locked startup.
pub(crate) struct Reveal {
    restore: bool,
    bounds: Option<Rect>,
    icon: Option<super::brand::Brand>,
    frame: Option<u64>,
    elapsed: f32,
}
impl Reveal {
    pub(crate) fn new(restore: bool) -> Self {
        Self {
            restore,
            bounds: None,
            icon: None,
            frame: None,
            // Windows can reset the compositor surface during SW_MAXIMIZE
            // even when the client rectangle is unchanged. Show only our
            // clear color through that transition, never a logo twice.
            elapsed: if restore { -REVEAL } else { 0. },
        }
    }

    pub(super) fn frame(&mut self, ctx: &Context, reduced: bool) -> bool {
        if std::mem::take(&mut self.restore) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        let viewport = ctx.content_rect();
        if ctx.input(|i| {
            i.viewport().minimized == Some(true)
                || i.pointer.any_pressed()
                || !i.keys_down.is_empty()
        }) {
            return false;
        }
        let frame = ctx.cumulative_frame_nr();
        let stable = self.bounds.replace(viewport) == Some(viewport);
        // Keep the first native resize and font layout behind a solid theme surface.
        // Advance once per presented frame, even when egui repeats a layout pass.
        if stable
            && self
                .frame
                .replace(frame)
                .is_some_and(|last| frame > last && last != 0)
        {
            self.elapsed += ctx.input(|i| i.stable_dt.clamp(0., 1. / 24.));
        }
        let t = (self.elapsed / STARTUP).clamp(0., 1.);
        if t >= 1. || (reduced && self.elapsed >= 0.) {
            return false;
        }
        let p = palette(ctx.style().visuals.dark_mode);
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::new("startup"),
        ));
        let ease = |a: f32, b: f32| {
            let u = ((t - a) / (b - a)).clamp(0., 1.);
            u * u * (3. - 2. * u)
        };
        // The first layout is occluded only while the native window settles.
        // Reveal real geometry first. Nothing captures input or moves the workspace.
        let opacity = 1. - 0.12 * ease(0., 0.48) - 0.88 * ease(0.53, 1.);
        painter.rect_filled(viewport, 0., p.bg.gamma_multiply(opacity));
        if self.elapsed >= 0. {
            if self.icon.is_none() {
                self.icon = super::brand::Brand::load(ctx, 52.);
            }
            let Some(brand) = self.icon.as_ref() else {
                return false;
            };
            let arrive = ease(0., 0.31);
            let slide = ease(0.12, 0.52);
            let exit = ease(0.63, 0.94);
            let scale = ctx.pixels_per_point();
            let align = |x: f32| (x * scale).round() / scale;
            let center = viewport.center();
            let side = 36. + 16. * arrive;
            let height = brand.word.size()[1] as f32 / scale;
            let gap = align(14.);
            let travel = (super::brand::Brand::width(height) + gap) * 0.5;
            let x = center.x - travel * slide;
            let y = center.y + 10. * (1. - arrive);
            let bounds = Rect::from_min_size(
                egui::pos2(align(x - side * 0.5), align(y - side * 0.5)),
                vec2(side, side),
            );
            let alpha = (1. - exit) * ease(0., 0.21);
            brand.paint_mark(&painter, bounds, alpha);
            // Reveal the word as one stationary texture, aligned at native DPI.
            // No simulated typing, per-letter jumps, or font scaling.
            let word = Rect::from_min_size(
                egui::pos2(
                    align(center.x - travel + 26. + gap),
                    align(center.y - height * 0.5),
                ),
                brand.word.size_vec2() / scale,
            );
            painter.image(
                brand.word.id(),
                word,
                Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                p.heading.gamma_multiply(alpha * ease(0.39, 0.62)),
            );
        }
        ctx.request_repaint();
        true
    }
}

pub fn reduce_motion(ctx: &Context, reduce: bool) {
    ctx.data_mut(|d| d.remove_by_type::<HoverState>());
    for mode in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.style_mut_of(mode, |style| {
            style.animation_time = if reduce { 0. } else { REVEAL };
            style.scroll_animation = if reduce {
                egui::style::ScrollAnimation::none()
            } else {
                Default::default()
            };
        });
    }
}

pub fn motion(ui: &Ui, id: egui::Id, target: bool) -> f32 {
    if !motion_enabled(ui) {
        return if target { 1. } else { 0. };
    }
    ui.ctx().animate_bool_with_time(id, target, FEEDBACK)
}

// A virtual list can expose arbitrarily many widget IDs. Only keep a handful
// of active fades per viewport. Cold rows have neither a timer nor a map entry.
#[derive(Clone, Default)]
struct HoverState(Vec<(egui::Id, f32, u64)>);

impl HoverState {
    fn step(&mut self, id: egui::Id, hot: bool, delta: f32, frame: u64) -> f32 {
        const LIMIT: usize = 8;
        let index = match self.0.iter().position(|(key, _, _)| *key == id) {
            // A sizing pass and a paint pass can share one presented frame.
            Some(index) if self.0[index].2 == frame => {
                let v = self.0[index].1;
                return v * (2. - v);
            }
            Some(index) => index,
            None if !hot => return 0.,
            None => {
                if self.0.len() >= LIMIT {
                    self.0.remove(0);
                }
                self.0.push((id, 0., frame));
                self.0.len() - 1
            }
        };
        // Never replay the highlight when a virtualized row reappears.
        if frame.saturating_sub(self.0[index].2) > 1 {
            self.0[index].1 = 0.;
        }
        self.0[index].2 = frame;
        let v = (self.0[index].1 + if hot { delta } else { -delta }).clamp(0., 1.);
        if v == 0. {
            self.0.swap_remove(index);
        } else {
            self.0[index].1 = v;
        }
        v * (2. - v)
    }
}

pub fn feedback(ui: &Ui, hit: &Response, hot: bool) -> f32 {
    if ui.style().animation_time == 0. {
        return if hot { 1. } else { 0. };
    }
    let (dt, minimized) = ui.input(|i| (i.stable_dt, i.viewport().minimized == Some(true)));
    if minimized {
        return if hot { 1. } else { 0. };
    }
    let key = ui.ctx().viewport_id().0.with("fdshell-hover");
    let dt = dt.clamp(0.001, FEEDBACK);
    let frame = ui.ctx().cumulative_frame_nr();
    let level = ui.data_mut(|d| {
        d.get_temp_mut_or_default::<HoverState>(key)
            .step(hit.id, hot, dt / FEEDBACK, frame)
    });
    if level > 0. && level < 1. {
        ui.ctx().request_repaint();
    }
    level
}

/// Timed decoration is suspended while minimized. Input and deadlines keep running.
pub fn motion_enabled(ui: &Ui) -> bool {
    ui.style().animation_time > 0. && !ui.input(|i| i.viewport().minimized == Some(true))
}
/// Only visible, active indicators schedule another frame.
pub fn phase(ui: &Ui, rect: Rect) -> Option<f32> {
    if !ui.is_rect_visible(rect) || !motion_enabled(ui) {
        return None;
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(33));
    Some(ui.input(|i| (i.time / f64::from(CYCLE)).fract() as f32))
}

pub fn keyboard_focus(ui: &Ui) -> bool {
    ui.data(|d| {
        d.get_temp::<bool>(egui::Id::new("keyboard-focus"))
            .unwrap_or(true)
    })
}

/// A travelling selection and its resting, hovered and focused states
/// share the same silhouette. Dense data rows and cards keep their own shape.
pub(crate) fn choice_radius(rect: Rect) -> f32 {
    (rect.width().min(rect.height()) * 0.5).max(0.)
}

pub fn focus(ui: &Ui, rect: Rect, radius: f32) {
    if !keyboard_focus(ui) {
        return;
    }
    ui.painter().rect_stroke(
        rect,
        radius,
        ui.visuals().selection.stroke,
        egui::StrokeKind::Inside,
    );
}

/// A selected row, compact option or tile always uses the same plate.
/// Keep dense table cells on the content plane. Never refract their values.
fn item_face(
    ui: &Ui,
    rect: Rect,
    radius: f32,
    selected: bool,
    pressed: bool,
    hover: Color32,
) -> egui::Shape {
    let down = pressed && radius > 0. && motion_enabled(ui);
    let face = if down { rect.shrink(0.75) } else { rect };
    if radius > 0. && (selected || pressed) && glass::enabled(ui.ctx()) {
        return glass::item(ui, face, radius, down);
    }
    let fill = if selected || pressed {
        ui.visuals().selection.bg_fill
    } else {
        hover
    };
    egui::Shape::rect_filled(face, radius, fill)
}

pub(crate) fn tile(ui: &Ui, rect: Rect, hit: &Response, selected: bool) {
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, RADIUS, glass::inset(ui));
        surface(ui, rect, hit, None, selected, RADIUS);
    }
}

/// The secondary target (typically Close) shares the row background but keeps its own action.
pub fn surface(
    ui: &Ui,
    rect: Rect,
    hit: &Response,
    secondary: Option<&Response>,
    selected: bool,
    radius: f32,
) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let focused = hit.has_focus() || secondary.is_some_and(Response::has_focus);
    let pressed = hit.is_pointer_button_down_on()
        || secondary.is_some_and(Response::is_pointer_button_down_on);
    let hot = (focused && keyboard_focus(ui))
        || hit.hovered()
        || secondary.is_some_and(Response::hovered);
    let hover = if selected || pressed {
        Color32::TRANSPARENT
    } else {
        colors(ui).hover.gamma_multiply(feedback(ui, hit, hot))
    };
    if selected || pressed || hover != Color32::TRANSPARENT {
        ui.painter()
            .add(item_face(ui, rect, radius, selected, pressed, hover));
    }
    if focused && !pressed && ui.input(|i| !i.pointer.any_down()) {
        focus(ui, rect, radius);
    }
}

/// A quiet reading guide. Draw before hover, selection and semantic colors.
pub fn band(ui: &Ui, rect: Rect, index: usize) {
    if index % 2 == 1 && ui.is_rect_visible(rect) {
        let strength = if ui.visuals().dark_mode { 0.047 } else { 0.029 };
        ui.painter()
            .rect_filled(rect, 0., colors(ui).indicator.gamma_multiply(strength));
    }
}
/// User-selected sRGB values are independent of the interface palette.
pub(crate) fn srgb([r, g, b]: [u8; 3]) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Text selection must leave syntax colors and reading bands distinguishable.
pub(crate) fn text_selection(ui: &Ui) -> Color32 {
    colors(ui)
        .primary
        .gamma_multiply(if ui.visuals().dark_mode { 0.30 } else { 0.16 })
}

pub(crate) fn reading_stripes(ui: &Ui) -> [Color32; 2] {
    reading::stripes(ui, reading::file_paper(ui))
}
pub(crate) fn default_stripe(ui: &Ui) -> Color32 {
    let palette = colors(ui);
    palette.bg.lerp_to_gamma(
        palette.line,
        if ui.visuals().dark_mode { 0.44 } else { 0.64 },
    )
}

pub fn table_row(ui: &Ui, rect: Rect, hit: &Response, selected: bool) {
    surface(ui, rect, hit, None, selected, 0.);
    if selected {
        let inset = (rect.height() * 0.18).min(7.);
        ui.painter().rect_filled(
            Rect::from_min_size(
                rect.min + vec2(2., inset),
                vec2(3., rect.height() - 2. * inset),
            ),
            1.5,
            colors(ui).indicator,
        );
    }
}

/// Keep measured content (e.g. long file names) out of the split pane's
/// persisted width. The handle and available space alone determine the bounds.
pub fn pane_body(ui: &mut Ui, show: impl FnOnce(&mut Ui)) {
    let bounds = ui.available_rect_before_wrap();
    ui.expand_to_include_rect(bounds);
    let mut body = ui.new_child(egui::UiBuilder::new().max_rect(bounds));
    // Inherit the frame clip so edge_scroll can use the trailing padding.
    show(&mut body);
}

pub(super) const TRACK_HEIGHT: f32 = 33.;
const TRACK_INSET: f32 = 2.;

// Snap the outer boundary once, then inset *all* sides by the same
// physical distance. Rounding the inner curve separately shifts its centre.
fn track_gap(ui: &Ui) -> f32 {
    TRACK_INSET.round_to_pixels(ui.painter().pixels_per_point())
}

pub(super) fn track_bounds(ui: &Ui, slot: Rect) -> Rect {
    Rect::from_center_size(
        slot.center(),
        vec2(slot.width(), TRACK_HEIGHT.min(slot.height())),
    )
    .round_to_pixels(ui.painter().pixels_per_point())
}

pub(super) fn track_face(ui: &Ui, slot: Rect) -> Rect {
    slot.shrink(track_gap(ui).min(choice_radius(slot) * 0.9))
}

fn selector_row(
    ui: &mut Ui,
    width: f32,
    count: usize,
    enabled: usize,
) -> impl Fn(usize) -> (Rect, Response) + '_ {
    let (slot, hit) = ui.allocate_exact_size(vec2(width, TRACK_HEIGHT), egui::Sense::hover());
    let track = track_bounds(ui, slot);
    let fill = if glass::enabled(ui.ctx()) {
        glass::bed(ui.visuals().dark_mode)
    } else {
        colors(ui).side
    };
    ui.painter().rect_filled(track, choice_radius(track), fill);
    let stride = track.width() / count as f32;
    move |i| {
        let cell = Rect::from_min_max(
            track.min + vec2(i as f32 * stride, 0.),
            track.max - vec2((count - i - 1) as f32 * stride, 0.),
        );
        let r = cell.round_to_pixels(ui.painter().pixels_per_point());
        let face = track_face(ui, r);
        (
            face,
            ui.interact(
                r,
                hit.id.with(i),
                if i < enabled {
                    egui::Sense::click_and_drag()
                } else {
                    egui::Sense::hover()
                },
            ),
        )
    }
}

/// Preserve a single baseline. When localized titles cannot fit, use a menu
/// with the same choices instead of wrapping controls or clipping neighbors.
pub fn segments(ui: &mut Ui, current: &mut usize, labels: &[&str]) {
    limited_segments(ui, current, labels, labels.len());
}

/// Keep unavailable trailing options visible, including in the compact menu.
/// They never participate in pointer capture, keyboard focus or drag commits.
pub(super) fn limited_segments(ui: &mut Ui, current: &mut usize, labels: &[&str], enabled: usize) {
    let enabled = enabled.min(labels.len());
    if enabled == 0 {
        return;
    }
    let width = ui.available_width();
    let count = labels.len() as f32;
    let scale = ui.ctx().pixels_per_point();
    let w = (width / count - 2. * TRACK_INSET).max(1.);
    let font = FontId::proportional((BODY + CAPTION) * 0.5);
    let palette = colors(ui);
    if w < 32.
        || labels.iter().any(|label| {
            ui.painter()
                .layout_no_wrap((*label).into(), font.clone(), palette.ink)
                .size()
                .x
                + 12.
                > w
        })
    {
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = CONTROL;
            combo(ui.next_auto_id().with("compact-segments"))
                .width(width.max(1.))
                .truncate()
                .selected_text(labels.get(*current).copied().unwrap_or_default())
                .show_ui(ui, |ui| {
                    for (i, &label) in labels.iter().enumerate() {
                        if i < enabled {
                            choice(ui, current, i, label);
                        } else {
                            ui.add_enabled_ui(false, |ui| choice(ui, current, i, label));
                        }
                    }
                });
        });
        return;
    }
    let cells: Vec<_> = (0..labels.len())
        .map(selector_row(ui, width, labels.len(), enabled))
        .collect();
    let moving = material::thumb(ui, &cells[..enabled], current);
    for (i, ((rect, mut hit), &label)) in cells.into_iter().zip(labels).enumerate() {
        let selected = *current == i;
        if i < enabled && !selected && !moving {
            surface(ui, rect, &hit, None, false, choice_radius(rect));
        } else if hit.has_focus() {
            focus(ui, rect, choice_radius(rect));
        }
        ui.painter().text(
            // Compensate the desktop font's asymmetric line box.
            // Move by whole device pixels, never resample the run.
            rect.center() - vec2(0., (0.72 * scale).round() / scale),
            egui::Align2::CENTER_CENTER,
            label,
            font.clone(),
            if i >= enabled {
                ui.visuals().weak_text_color()
            } else if selected && glass::enabled(ui.ctx()) {
                palette.focus
            } else if selected {
                palette.heading
            } else {
                palette.segment_label
            },
        );
        if i < enabled && hit.clicked() && !selected {
            *current = i;
            hit.mark_changed();
            ui.ctx().request_repaint();
        }
        hit.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                i < enabled && ui.is_enabled(),
                *current == i,
                label,
            )
        });
        if i < enabled {
            hit.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
    }
    if moving && glass::enabled(ui.ctx()) {
        glass::segment_end(ui);
    }
}

pub fn preset_column_width(width: f32, count: usize) -> f32 {
    width / count.max(1) as f32
}

/// Compact, optionally unselected strip for timed presets and unit pickers.
/// The native text and accessible labels stay fixed as the thumb moves.
pub fn presets<const N: usize>(
    ui: &mut Ui,
    labels: [&str; N],
    descriptions: [&str; N],
    selected: Option<usize>,
) -> Option<usize> {
    let p = colors(ui);
    let width = ui.available_width();
    if N == 0 || width < 8. {
        return None;
    }
    let cells = std::array::from_fn::<_, N, _>(selector_row(ui, width, N, N));
    let mut value = selected.unwrap_or(usize::MAX);
    let moving = material::thumb(ui, &cells, &mut value);
    let mut committed = (value < N && selected != Some(value)).then_some(value);
    for (i, (rect, mut hit)) in cells.into_iter().enumerate() {
        let on = value == i;
        if !on && !moving {
            surface(ui, rect, &hit, None, false, choice_radius(rect));
        } else if hit.has_focus() {
            focus(ui, rect, choice_radius(rect));
        }
        let fg = if on {
            p.focus
        } else if glass::enabled(ui.ctx()) {
            p.segment_label
        } else {
            p.ink
        };
        let galley =
            ui.painter()
                .layout_no_wrap(labels[i].to_owned(), FontId::proportional(CAPTION), fg);
        let trimmed = galley.size().x + 4. > rect.width();
        ui.painter()
            .with_clip_rect(ui.clip_rect().intersect(rect))
            .galley(rect.center() - galley.size() * 0.5, galley, fg);
        if hit.clicked() {
            committed = Some(i);
        }
        if committed == Some(i) {
            hit.mark_changed();
        }
        hit.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                ui.is_enabled(),
                on,
                descriptions[i],
            )
        });
        if trimmed || descriptions[i] != labels[i] {
            hit = hit.on_hover_text(descriptions[i]);
        }
        hit.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    if moving && glass::enabled(ui.ctx()) {
        glass::segment_end(ui);
    }
    if committed.is_some() {
        ui.ctx().request_repaint();
    }
    committed
}

pub fn popup(ui: &Ui) -> egui::Frame {
    popup_frame(ui.style())
}
/// Find tools share one elevated surface. Keep the list or document underneath flat.
// One input baseline, three equal trailing hit areas and the same inset
// in anchored, floating and inline search panels.
pub(super) const FIND_GAP: f32 = 4.;
pub(super) const FIND_SLOT: f32 = ICON_BUTTON + FIND_GAP;
pub(super) const FIND_STEP_WIDTH: f32 = 3. * FIND_SLOT;
pub(super) fn find_panel(ui: &mut Ui, width: f32, contents: impl FnOnce(&mut Ui)) {
    popup(ui)
        .inner_margin(5)
        .shadow(egui::epaint::Shadow {
            blur: 12,
            offset: [0, 2],
            color: Color32::from_black_alpha(if ui.visuals().dark_mode { 58 } else { 27 }),
            spread: 0,
        })
        .show(ui, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(FIND_GAP, FIND_GAP);
            ui.spacing_mut().interact_size.y = ICON_BUTTON;
            contents(ui);
        });
}
/// Fallback for an OS document viewport embedded by the platform.
pub(super) fn document_window<'a>(ctx: &Context, title: egui::RichText) -> egui::Window<'a> {
    egui::Window::new(title).frame(egui::Frame::window(&ctx.style()))
}

pub(crate) fn dialog(ctx: &Context, id: egui::Id) -> Dialog {
    Dialog {
        id,
        frame: egui::Frame::window(&ctx.style()),
    }
}

pub(crate) fn panel_dialog(ctx: &Context, name: &str) -> Dialog {
    let mut panel = dialog(ctx, egui::Id::new(name));
    panel.frame = panel.frame.inner_margin(0);
    panel
}

fn modal_surface(id: egui::Id, frame: egui::Frame) -> egui::Modal {
    egui::Modal::new(id).frame(frame)
}

pub fn popup_frame(style: &egui::Style) -> egui::Frame {
    egui::Frame::popup(style)
}

/// Editing a draft needs an explicit exit. Escape belongs to the topmost
/// popup first. A stray click on the backdrop must not throw away input.
pub fn cancel_edit<T>(response: &egui::ModalResponse<T>) -> bool {
    !response.backdrop_response.clicked() && response.should_close()
}

/// Supporting text, not a disabled control.
pub trait Caption {
    fn caption(&mut self, text: impl Into<egui::RichText>) -> Response;
}

impl Caption for Ui {
    fn caption(&mut self, text: impl Into<egui::RichText>) -> Response {
        self.label(text.into().size(CAPTION).color(colors(self).muted))
    }
}

/// One surface below the real egui button. Preserve its hit target, text
/// layout, focus events and accessibility metadata, including popup clipping.
pub fn option(ui: &mut Ui, selected: bool, text: impl Into<egui::WidgetText>) -> Response {
    compact_option(ui, selected, text, None, false)
}

pub fn compact_option(
    ui: &mut Ui,
    selected: bool,
    text: impl Into<egui::WidgetText>,
    size: Option<[f32; 2]>,
    truncate: bool,
) -> Response {
    let popup = size.is_none()
        && (ui.stack().contained_in(egui::UiKind::Popup)
            || ui.stack().contained_in(egui::UiKind::Menu));
    let slide = popup.then(|| Slide::menu(ui));
    let slot = ui.painter().add(egui::Shape::Noop);
    // The leading check stays aligned while the highlight follows the pointer.
    // A trailing column remains available for shortcuts and submenus.
    let text = text.into();
    let button = if popup {
        // Native context menus shrink button padding to two points. Keep the
        // check in its own column instead of letting the label overlap it.
        let inset = if ui.stack().contained_in(egui::UiKind::Menu) {
            36.
        } else {
            26.
        };
        let gap = ui.spacing().button_padding.x + ui.spacing().icon_spacing;
        let mark = egui::Atom::custom(
            ui.next_auto_id().with("check"),
            vec2((inset - gap).max(11.), 11.),
        );
        egui::Button::selectable(selected, (mark, text)).min_size(vec2(0., CONTROL))
    } else {
        egui::Button::selectable(selected, text)
    }
    .fill(Color32::TRANSPARENT)
    .stroke(Stroke::NONE);
    let button = if truncate { button.truncate() } else { button };
    let button = if popup {
        button.sense(egui::Sense::click_and_drag())
    } else {
        button
    };
    let mut hit = match size {
        Some(size) => ui.add_sized(size, button),
        None => ui.add(button),
    };
    if let Some(slide) = slide {
        popup_option(ui, slide, &mut hit, selected, false);
    } else if ui.is_rect_visible(hit.rect) {
        let r = hit.rect;
        let p = colors(ui);
        let focus = hit.has_focus() && keyboard_focus(ui);
        let hover = hit.enabled() && (hit.hovered() || focus);
        let pressed = hit.is_pointer_button_down_on();
        if pressed || selected || hover {
            ui.painter()
                .set(slot, item_face(ui, r, RADIUS, selected, pressed, p.hover));
        }
        if focus {
            self::focus(ui, r, RADIUS);
        }
    }
    hit
}
/// Allow the lens to span a whole item while the drag target excludes
/// accessory controls such as Close. Never synthesize a click on those.
pub(crate) fn popup_row(
    ui: &mut Ui,
    slide: Slide,
    r: Rect,
    hit: &mut Response,
    cursor: bool,
) -> bool {
    let sweeping = fields::sweep(ui, hit);
    if !ui.is_rect_visible(r) {
        return false;
    }
    let focus = hit.has_focus() && keyboard_focus(ui);
    let down = ui.input(|i| i.pointer.primary_down());
    // Half of the gutter belongs to each neighbour, including when the
    // pointer is only hovering. Otherwise crossing a gap resets the lens.
    let hover = !down
        && (hit.hovered()
            || ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| {
                fields::row_contains(ui, hit, p) && ui.ctx().layer_id_at(p) == Some(hit.layer_id)
            }));
    if hit.enabled() && (sweeping || hover || (!down && (focus || cursor))) {
        slide.option(ui, r, sweeping || hit.is_pointer_button_down_on(), sweeping);
        return true;
    }
    false
}

/// A searched list can paint its own clipped text, while the marker,
/// highlight and gesture remain identical to a standard popup.
pub(crate) fn popup_option(
    ui: &mut Ui,
    slide: Slide,
    hit: &mut Response,
    selected: bool,
    cursor: bool,
) {
    let r = hit.rect;
    popup_row(ui, slide, r, hit, cursor);
    if !ui.is_rect_visible(r) {
        return;
    }
    let focus = hit.has_focus() && keyboard_focus(ui);
    if selected {
        popup_check(ui, r);
    }
    if focus {
        self::focus(ui, r, choice_radius(r));
    }
}

pub(crate) fn popup_check(ui: &Ui, r: Rect) {
    let x = if ui.stack().contained_in(egui::UiKind::Menu) {
        18.
    } else {
        13.
    };
    checkmark(ui, r.left_center() + vec2(x, 0.), colors(ui).ink);
}

fn checkmark(ui: &Ui, c: egui::Pos2, ink: Color32) {
    ui.painter().add(egui::Shape::line(
        vec![c + vec2(-4., 0.), c + vec2(-1.3, 2.9), c + vec2(4.6, -3.3)],
        Stroke::new(1.65_f32, ink),
    ));
}

pub fn choice<T: PartialEq>(
    ui: &mut Ui,
    value: &mut T,
    next: T,
    text: impl Into<egui::WidgetText>,
) -> Response {
    let mut hit = option(ui, *value == next, text);
    if hit.clicked() && *value != next {
        *value = next;
        hit.mark_changed();
    }
    hit
}

/// Reserve a row before measuring text. Otherwise an early label is centred
/// in the menu's shorter interaction slot even when a later control is taller.
pub(crate) fn wrapped_controls(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), CONTROL),
        egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
        |ui| {
            ui.spacing_mut().interact_size.y = ICON_BUTTON;
            contents(ui);
        },
    );
}

pub(crate) fn control_row(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), CONTROL),
        egui::Layout::left_to_right(egui::Align::Center),
        contents,
    );
}

/// Command menus can have zero vertical spacing. A form needs a gutter,
/// including when its trigger happens to live inside a toolbar or menu.
pub(crate) fn panel_body(ui: &mut Ui, width: f32) {
    ui.set_width(width);
    ui.spacing_mut().item_spacing = vec2(GUTTER, GUTTER);
    ui.spacing_mut().interact_size.y = 24.;
}

/// Place the padded frame inside the viewport and choose the vertical
/// side independently. A narrow window must not push it over the trigger.
pub(crate) fn anchored_panel<'a>(
    ui: &Ui,
    base: egui::Popup<'a>,
    trigger: Rect,
    width: f32,
) -> egui::Popup<'a> {
    let screen = ui.ctx().content_rect();
    let frame = popup(ui).inner_margin(14);
    let outer = width + frame.total_margin().sum().x;
    let left = screen.left() + 10.;
    let x = trigger
        .left()
        .clamp(left, (screen.right() - 10. - outer).max(left));
    base.anchor(Rect::from_min_size(
        egui::pos2(x, trigger.top()),
        vec2(outer, trigger.height()),
    ))
    .align(egui::RectAlign::BOTTOM_START)
    .align_alternatives(&[egui::RectAlign::TOP_START])
    .layout(egui::Layout::top_down(egui::Align::Min))
    .frame(frame)
    .gap(6.)
    .width(outer)
    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
}

pub fn combo(id: impl std::hash::Hash) -> fields::Picker {
    let key = egui::Id::new(&id);
    fields::Picker(
        egui::ComboBox::from_id_salt(id).icon(move |ui, rect, _, open| {
            fields::chevron(ui, rect.center(), ui.id().with(key), open);
        }),
    )
}

pub fn checkbox(ui: &mut Ui, checked: &mut bool, label: &str) -> Response {
    let gap = GUTTER * 0.75;
    let text = (!label.is_empty()).then(|| {
        egui::WidgetText::from(label).into_galley(
            ui,
            None,
            (ui.available_width() - CHECK_SIZE - gap).max(0.),
            TextStyle::Button,
        )
    });
    let height = ui.spacing().interact_size.y.max(20.);
    let size = text.as_ref().map_or(vec2(height, height), |g| {
        vec2(
            (CHECK_SIZE + gap + g.size().x).max(height),
            height.max(g.size().y),
        )
    });
    let hit = check_slot(ui, checked, label, size);
    if let Some(galley) = text
        && ui.is_rect_visible(hit.rect)
    {
        let pos = hit.rect.left_center() + vec2(CHECK_SIZE + gap, -galley.size().y * 0.5);
        ui.painter().galley(pos, galley, colors(ui).ink);
    }
    hit
}

const CHECK_SIZE: f32 = 16.;

/// The row's text is part of the hit target. A separate copy button can
/// follow it without also changing selection.
pub(crate) fn check_slot(
    ui: &mut Ui,
    checked: &mut bool,
    name: &str,
    size: egui::Vec2,
) -> Response {
    let (rect, mut hit) = ui.allocate_exact_size(size, egui::Sense::click());
    if hit.clicked() {
        *checked = !*checked;
        hit.mark_changed();
    }
    hit.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *checked, name)
    });
    if !ui.is_rect_visible(rect) {
        return hit;
    }
    let p = colors(ui);
    let hot = hit.hovered() && ui.is_enabled();
    let down = hit.is_pointer_button_down_on();
    let hover = feedback(ui, &hit, hot);
    let center = if rect.width() == rect.height() {
        rect.center()
    } else {
        rect.left_center() + vec2(CHECK_SIZE * 0.5, 0.)
    };
    let square = Rect::from_center_size(center, egui::Vec2::splat(CHECK_SIZE)).shrink(if down {
        0.5
    } else {
        0.
    });
    let radius = 4.;
    if hit.has_focus() {
        focus(ui, square.expand(2.5), radius + 2.5);
    }
    let tone = if down {
        p.primary_pressed
    } else if hot {
        p.primary_hover
    } else {
        p.primary
    };
    if *checked {
        let alpha = if glass::enabled(ui.ctx()) { 0.94 } else { 1. };
        ui.painter()
            .rect_filled(square, radius, tone.gamma_multiply(alpha));
        checkmark(ui, square.center(), p.on_primary);
    } else {
        let fill = if glass::enabled(ui.ctx()) {
            glass::inset(ui)
        } else {
            p.glass
        };
        ui.painter().rect_filled(square, radius, fill);
        if hover > 0. {
            ui.painter()
                .rect_filled(square, radius, tone.gamma_multiply(0.10 * hover));
        }
        ui.painter().rect_stroke(
            square,
            radius,
            Stroke::new(1. + 0.4 * hover, if hot { tone } else { p.edge }),
            egui::StrokeKind::Inside,
        );
    }
    hit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_does_not_grow_with_virtual_lists_or_replay_stale_rows() {
        let mut states = HoverState::default();
        for n in 0..10_000 {
            assert_eq!(states.step(egui::Id::new(n), false, 0.1, n), 0.);
        }
        assert!(states.0.is_empty());
        for n in 0..10_000 {
            states.step(egui::Id::new(n), true, 0.2, n);
        }
        assert_eq!(states.0.len(), 8);
        let id = egui::Id::new(9999_u64);
        assert_eq!(states.step(id, false, 0.1, 10_010), 0.);
        assert_eq!(states.0.len(), 7);
        let rising = states.step(id, true, 0.3, 10_011);
        assert_eq!(rising, states.step(id, true, 0.3, 10_011));
        assert!(rising > states.step(id, false, 0.1, 10_012));
        assert_eq!(states.step(id, false, 1., 10_013), 0.);
    }

    #[test]
    fn both_themes_apply_to_controls_and_overlays() {
        let ctx = egui::Context::default();
        install(&ctx);
        for mode in [egui::Theme::Light, egui::Theme::Dark] {
            let style = ctx.style_of(mode);
            let p = palette(mode == egui::Theme::Dark);
            assert_eq!(style.visuals.panel_fill, p.bg);
            assert_eq!(style.visuals.widgets.hovered.bg_fill, p.hover);
            assert_ne!(
                style.visuals.widgets.hovered.bg_fill,
                style.visuals.selection.bg_fill
            );
            assert_eq!(style.visuals.weak_text_color(), p.muted);
            assert_eq!(style.visuals.error_fg_color, p.failure);
            assert_eq!(style.spacing.scroll.bar_width, SCROLLBAR);
            let services = super::super::audit::scope_labels();
            assert!(
                style.spacing.combo_height
                    >= services.len() as f32 * (32. + style.spacing.item_spacing.y)
            );
            assert_eq!(
                egui::Frame::popup(&style).corner_radius,
                egui::CornerRadius::same(POPUP_RADIUS as u8)
            );
            assert_eq!(
                egui::Frame::window(&style).corner_radius,
                egui::CornerRadius::same(MODAL_RADIUS as u8)
            );
        }
    }

    #[test]
    fn full_panel_scroll_preserves_content_padding_in_both_layouts() {
        let ctx = egui::Context::default();
        install(&ctx);
        for (width, height, pad) in [(350., 630., 12), (600., 92., 5), (450., 330., 24)] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, height),
                )),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.inner_margin(1))
                    .show(ctx, |ui| {
                        let track = panel_scroll(ui, "status", pad, |ui| {
                            let rect = ui.available_rect_before_wrap();
                            assert!((rect.left() - f32::from(pad)).abs() < 0.1);
                            assert!((rect.top() - f32::from(pad)).abs() < 0.1);
                            assert!((rect.right() + f32::from(pad) - width).abs() < 0.1);
                            ui.set_height(2400.);
                        });
                        assert!((track.top() - 1.).abs() < 0.1);
                        assert!((track.right() + 1. - width).abs() < 0.1);
                        assert!((track.bottom() + 1. - height).abs() < 0.1);
                    });
            });
        }
    }
    #[test]
    fn panel_scroll_reserves_only_one_point_without_moving_rows() {
        let ctx = egui::Context::default();
        install(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    let right = ui.max_rect().right();
                    for inset in [4, 12, 18, 24, 96] {
                        egui::Frame::NONE
                            .inner_margin(egui::Margin {
                                right: inset,
                                ..Default::default()
                            })
                            .show(ui, |ui| {
                                let width = ui.available_width();
                                edge_scroll(ui, f32::from(inset), |ui, content| {
                                    assert_eq!(content, width);
                                    let scroll = egui::ScrollArea::vertical()
                                        .auto_shrink([false, false])
                                        .max_height(44.)
                                        .show(ui, |ui| {
                                            ui.set_width(content);
                                            ui.set_height(1000.);
                                        });
                                    assert!((scroll.inner_rect.right() - right + 1.).abs() < 0.1);
                                    scroll
                                });
                                assert!(ui.min_rect().width() <= width + 0.1);
                            });
                    }
                });
        });
    }
    #[test]
    fn launch_uses_moving_application_texture_and_stops_on_input() {
        let ctx = Context::default();
        let mut reveal = Reveal::new(false);
        let mut samples = Vec::new();
        for frame in 0..40 {
            let out = ctx.run(
                egui::RawInput {
                    time: Some(f64::from(frame) / 60.),
                    ..Default::default()
                },
                |ctx| {
                    assert!(reveal.frame(ctx, false));
                },
            );
            let icon = reveal.icon.as_ref().map(|pair| pair.mark.id());
            if let Some(rect) = out.shapes.iter().find_map(|item| match &item.shape {
                egui::Shape::Mesh(m) if Some(m.texture_id) == icon => Some(m.calc_bounds()),
                _ => None,
            }) {
                samples.push(rect);
            }
        }
        assert_eq!(samples.len(), 40);
        assert!(samples[15].width() > samples[0].width() + 10.);
        assert!(samples[39].center().x < samples[0].center().x - 20.);
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::PointerButton {
                    pos: egui::Pos2::ZERO,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| assert!(!reveal.frame(ctx, false)),
        );
    }
    #[test]
    fn first_frame_restores_once_and_reveal_stops() {
        for reduced in [false, true] {
            let ctx = Context::default();
            let mut reveal = Reveal::new(true);
            for frame in 0..88 {
                let output = ctx.run(
                    egui::RawInput {
                        time: Some(if frame == 0 {
                            0.
                        } else {
                            1. + f64::from(frame) / 60.
                        }),
                        ..Default::default()
                    },
                    |ctx| {
                        let live = reveal.frame(ctx, reduced);
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.label("workspace");
                        });
                        if frame <= 4 {
                            assert!(live && reveal.icon.is_none());
                        }
                        if reduced && frame >= 14 || frame == 87 {
                            assert!(!live);
                        }
                    },
                );
                let text_index = |s: &str| {
                    output.shapes.iter().position(|item|matches!(&item.shape,egui::Shape::Text(t) if t.galley.text()==s && item.clip_rect.intersects(t.visual_bounding_rect())))
                };
                if frame == 41 || frame == 54 || frame == 87 {
                    let backdrop = text_index("workspace");
                    let logo = output.shapes.iter().position(|item| {
                        matches!(
                            &item.shape, egui::Shape::Mesh(m)
                            if Some(m.texture_id) == reveal.icon.as_ref().map(|pair|pair.word.id())
                                && item.clip_rect.intersects(m.calc_bounds())
                        )
                    });
                    assert!(backdrop.is_some());
                    if reduced || frame == 87 {
                        assert!(logo.is_none());
                    } else {
                        assert!(logo > backdrop, "brand must be drawn above the workspace");
                    }
                }
                let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
                assert_eq!(
                    commands
                        .iter()
                        .filter(|cmd| matches!(cmd, egui::ViewportCommand::Maximized(true)))
                        .count(),
                    usize::from(frame == 0)
                );
            }
        }
    }

    #[test]
    fn transitions_settle_and_respect_reduced_motion() {
        let ctx = egui::Context::default();
        let mut levels = Vec::new();
        for frame in 0..24 {
            let raw = egui::RawInput {
                time: Some(f64::from(frame) / 60.),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.style_mut().animation_time = REVEAL;
                    let id = ui.id().with("panel");
                    levels.push(motion(ui, id, frame > 0));
                    ui.style_mut().animation_time = 0.;
                    assert_eq!(motion(ui, id, false), 0.);
                    assert_eq!(motion(ui, id, true), 1.);
                });
            });
        }
        assert!(levels.iter().any(|&v| v > 0. && v < 1.));
        assert_eq!(levels.last(), Some(&1.));
    }
    #[test]
    fn minimized_windows_do_not_animate() {
        let ctx = egui::Context::default();
        install(&ctx);
        let mut input = egui::RawInput::default();
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .minimized = Some(true);
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let hit = ui.button("item");
                assert!(!motion_enabled(ui));
                assert!(phase(ui, hit.rect).is_none());
                assert_eq!(feedback(ui, &hit, true), 1.);
                assert_eq!(motion(ui, hit.id, false), 0.);
                assert_eq!(motion(ui, hit.id, true), 1.);
            });
        });
    }

    #[test]
    fn reduced_motion_stops_spinners_scroll_and_hover_in_both_themes() {
        let ctx = egui::Context::default();
        install(&ctx);
        reduce_motion(&ctx, true);
        for mode in [egui::Theme::Light, egui::Theme::Dark] {
            let style = ctx.style_of(mode);
            assert_eq!(style.animation_time, 0.);
            assert_eq!(style.scroll_animation, egui::style::ScrollAnimation::none());
        }
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let hit = ui.button("X");
                assert_eq!(feedback(ui, &hit, true), 1.);
                assert_eq!(feedback(ui, &hit, false), 0.);
                assert!(phase(ui, hit.rect).is_none());
            });
        });
        reduce_motion(&ctx, false);
        assert_eq!(ctx.style().animation_time, REVEAL);
    }
}

#[cfg(test)]
#[test]
#[ignore = "GPU first workspace reveal"]
fn startup_capture() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(std::env::var("FDSHELL_GLASS_PATH")?);
    let rt = tokio::runtime::Runtime::new()?;
    for (mode, scheme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
        let ctx = Context::default();
        crate::apply_mono(&ctx, crate::desktop_fonts(), Default::default());
        install(&ctx);
        ctx.set_theme(scheme);
        let mut cap = crate::ui::test_frame::Capture::new(&rt, &ctx)?;
        let mut open = Reveal::new(false);
        for i in 0..=56 {
            let out = ctx.run(
                egui::RawInput {
                    time: Some(f64::from(i) / 60.),
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(560., 260.))),
                    ..Default::default()
                },
                |ctx| {
                    let live = open.frame(ctx, false);
                    if i == 56 {
                        assert!(!live);
                    }
                    egui::SidePanel::left("nav")
                        .exact_width(130.)
                        .show(ctx, |ui| {
                            sidebar(ui);
                            for label in ["全部", "SSH", "数据库", "Redis", "MQTT"] {
                                ui.add_space(9.);
                                ui.label(label);
                            }
                        });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.label("连接与审计");
                        ui.separator();
                    });
                },
            );
            let path = root.join(format!("startup-{mode}-{i}.png"));
            cap.push(&ctx, &out, Some(path.as_path()))?;
        }
    }
    Ok(())
}
