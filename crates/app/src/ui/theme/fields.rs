//! Recessed surfaces for editable content and raised ones for pickers.
//! Idle fields transmit the sheet directly. Never replay a field's
//! contents, cursor, password, or selection into another optical pass.
use super::{RADIUS, colors, glass, keyboard_focus};
use crate::egui::{self, Color32, Rect, Response, Shape, Stroke, StrokeKind, Ui, Widget, vec2};

#[derive(Clone, Copy)]
enum Kind {
    Input,
    Search(f32),
    Picker {
        open: bool,
        pressed: bool,
        lift: f32,
    },
}

fn surface(ui: &Ui, rect: Rect, kind: Kind, focus: bool, hot: bool) -> Shape {
    let p = colors(ui);
    let dark = ui.visuals().dark_mode;
    let raised = matches!(kind, Kind::Picker { .. });
    let engaged = matches!(
        kind,
        Kind::Picker { open: true, .. } | Kind::Picker { pressed: true, .. }
    );
    let face = if engaged && super::motion_enabled(ui) {
        rect.shrink(0.45)
    } else {
        rect
    };
    let search = matches!(kind, Kind::Search(_));
    let selector = match kind {
        Kind::Picker { lift, .. } if glass::enabled(ui.ctx()) => Some(lift),
        _ => None,
    };
    let keyboard = focus && keyboard_focus(ui);
    // The marker must stay at the top level for the GPU. One shared
    // surface covers the native combo and custom searchable buttons.
    if let Some(lift) = selector
        && !keyboard
    {
        return glass::picker(ui, face, lift);
    }
    let radius = if search || raised {
        super::choice_radius(face)
    } else {
        RADIUS.min(face.height() * 0.44)
    };
    let fill = if let Kind::Search(t) = kind {
        inset(ui, false, hot).lerp_to_gamma(inset(ui, true, false), t)
    } else if raised && dark {
        Color32::from_white_alpha(if engaged {
            18
        } else if hot {
            30
        } else {
            21
        })
    } else {
        inset(ui, focus, hot || engaged)
    };
    // Shape and luminance indicate the field. Use a single accent ring
    // for keyboard focus; no permanent perimeter or duplicate dark keyline.
    let mut layers = Vec::with_capacity(2);
    let live = !raised
        && glass::enabled(ui.ctx())
        && ui.is_enabled()
        && (search || (hot && super::motion_enabled(ui)))
        && face.width() <= if search { 1400. } else { 840. }
        && face.height() <= 52.;

    if selector.is_some() {
        layers.push(glass::picker(ui, face, 0.));
    } else if !live {
        layers.push(Shape::rect_filled(face, radius, fill));
    }
    // The host can clip exactly to the field (notably in Quick Reference).
    // Draw the full focus perimeter within its hit rectangle on every side.
    if let Kind::Search(t) = kind {
        // A single inset halo, never an underline or an outside stroke clipped by the host.
        let strength = if keyboard { 0.90 } else { 0.50 * t };
        if strength > 0.0 {
            layers.push(Shape::rect_stroke(
                face,
                radius,
                Stroke::new(
                    if keyboard { 1.6_f32 } else { 1.25_f32 },
                    p.primary.gamma_multiply(strength),
                ),
                StrokeKind::Inside,
            ));
        }
    } else if keyboard {
        layers.push(Shape::rect_stroke(
            face,
            radius,
            Stroke::new(1.5_f32, p.primary.gamma_multiply(0.87)),
            StrokeKind::Inside,
        ));
    }
    if focus && !keyboard && !raised && !search {
        let y = face.bottom() - 1.;
        layers.push(Shape::line_segment(
            [
                egui::pos2(face.left() + radius, y),
                egui::pos2(face.right() - radius, y),
            ],
            Stroke::new(1.2_f32, p.primary.gamma_multiply(0.78)),
        ));
    }
    if live {
        glass::field(Shape::rect_filled(face, radius, fill), Shape::Vec(layers))
    } else {
        // Mark tall editors too. Their recessed background is control ink,
        // never the substrate of a popup above the form.
        if face.height() > super::CONTROL * 2. {
            layers.push(Shape::Noop);
        }
        Shape::Vec(layers)
    }
}

fn inset(ui: &Ui, focused: bool, hovered: bool) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_black_alpha(if focused {
            68
        } else if hovered {
            58
        } else {
            44
        })
    } else {
        colors(ui).ink.gamma_multiply(if focused {
            0.042
        } else if hovered {
            0.069
        } else {
            0.055
        })
    }
}

/// Compound controls (password, search, inline editor) own their outer hit
/// rectangle and continue to use the native inner TextEdit for IME and undo.
pub(crate) fn field_face(ui: &Ui, rect: Rect, focused: bool) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.painter().add(surface(
        ui,
        rect,
        Kind::Input,
        focused,
        ui.rect_contains_pointer(rect),
    ));
}

pub(crate) fn search_face(ui: &Ui, rect: Rect, focused: bool, t: f32) {
    if ui.is_rect_visible(rect) {
        ui.painter().add(surface(
            ui,
            rect,
            Kind::Search(t),
            focused,
            ui.rect_contains_pointer(rect),
        ));
    }
}

/// Shortcut inputs use the same recessed surface as search and inline editors.
/// Keep a native button for keyboard activation and accessible names.
pub(crate) fn key_recorder(ui: &mut Ui, text: &str, recording: bool) -> Response {
    let slot = ui.painter().add(Shape::Noop);
    let hit = ui.add_sized(
        [138., 28.],
        egui::Button::new(egui::RichText::new(text).monospace())
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .truncate(),
    );
    if ui.is_rect_visible(hit.rect) {
        ui.painter().set(
            slot,
            surface(
                ui,
                hit.rect,
                Kind::Input,
                recording || (hit.has_focus() && keyboard_focus(ui)),
                hit.hovered(),
            ),
        );
    }
    hit.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(crate) fn picker_face(ui: &Ui, rect: Rect, hit: &Response, open: bool) {
    if ui.is_rect_visible(rect) {
        ui.painter().add(picker(ui, rect, hit, open));
        if hit.enabled() {
            chevron(ui, rect.right_center() - vec2(13., 0.), hit.id, open);
        }
    }
}

pub(super) fn chevron(ui: &Ui, center: egui::Pos2, id: egui::Id, open: bool) {
    let angle = super::motion(ui, id.with("combo-chevron"), open) * std::f32::consts::PI;
    arrow(ui, center, angle);
}

pub(crate) fn disclosure(text: impl Into<egui::WidgetText>) -> egui::CollapsingHeader {
    egui::CollapsingHeader::new(text).icon(|ui, openness, hit| {
        let t = if super::motion_enabled(ui) {
            openness
        } else {
            openness.round()
        };
        let center = hit.rect.center();
        if hit.is_pointer_button_down_on() && hit.enabled() && glass::enabled(ui.ctx()) {
            let face = Rect::from_center_size(center, vec2(18., 18.));
            ui.painter()
                .add(glass::item(ui, face, 9., super::motion_enabled(ui)));
        }
        arrow(ui, center, (t - 1.) * std::f32::consts::FRAC_PI_2);
    })
}

fn arrow(ui: &Ui, center: egui::Pos2, angle: f32) {
    let rotate = egui::emath::Rot2::from_angle(angle);
    ui.painter().add(Shape::line(
        [vec2(-4., -2.), vec2(0., 2.), vec2(4., -2.)]
            .map(|d| center + rotate * d)
            .to_vec(),
        Stroke::new(1.4_f32, colors(ui).muted),
    ));
}

fn picker(ui: &Ui, rect: Rect, hit: &Response, open: bool) -> Shape {
    let pressed = hit.is_pointer_button_down_on();
    let lift = if glass::enabled(ui.ctx())
        && super::motion_enabled(ui)
        && ui.is_enabled()
        && rect.width() <= 840.
        && rect.height() <= 52.
    {
        // Keep the optical pass on the button for the opening sizing
        // frame. The next visible popup takes priority in Glass::find.
        super::feedback(ui, hit, hit.hovered() || pressed || (open && hit.clicked()))
            * if pressed { 0.80 } else { 0.46 }
    } else {
        0.
    };
    surface(
        ui,
        rect,
        Kind::Picker {
            open,
            pressed,
            lift,
        },
        hit.has_focus() && keyboard_focus(ui),
        hit.hovered(),
    )
}

/// Keep the 1pt layout reservation when switching appearance.
pub(crate) fn field_frame(ui: &Ui) -> egui::Frame {
    let (fill, line) = (inset(ui, false, false), Color32::TRANSPARENT);
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1_f32, line))
        .corner_radius(RADIUS)
}

/// Give text, hints and the caret the same centreline, including in
/// dense grids. Callers may reserve a different inset for inline icons.
pub(crate) fn line_edit(text: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text)
        .vertical_align(egui::Align::Center)
        .margin(egui::Margin::symmetric(9, 2))
}

/// Single-line input inside an already painted compound field.
pub(crate) fn embedded_edit(text: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    line_edit(text).frame(false).margin(0)
}

pub(crate) struct Entry<'a>(egui::TextEdit<'a>);

pub(crate) fn entry(edit: egui::TextEdit<'_>) -> Entry<'_> {
    Entry(edit)
}

impl Entry<'_> {
    pub(crate) fn show(self, ui: &mut Ui) -> egui::text_edit::TextEditOutput {
        let slot = ui.painter().add(Shape::Noop);
        let output = self.0.frame(false).show(ui);
        let hit = &output.response;
        if ui.is_rect_visible(hit.rect) {
            ui.painter().set(
                slot,
                surface(ui, hit.rect, Kind::Input, hit.has_focus(), hit.hovered()),
            );
        }
        output
    }
}

impl Widget for Entry<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        self.show(ui).response
    }
}

/// Numeric editors inside a compound field inherit its single optical surface.
pub(super) fn inline_number(value: egui::DragValue<'_>) -> impl Widget + '_ {
    move |ui: &mut Ui| {
        let style = ui.style().clone();
        quiet(ui);
        let hit = ui.add(value);
        ui.set_style(style);
        hit
    }
}

pub(crate) fn seconds(
    ui: &mut Ui,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    width: f32,
) {
    let slot = ui.painter().add(Shape::Noop);
    let field = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.set_width((width - 16.).max(48.));
            // Keep the suffix after the value even when the toolbar places
            // this field from the trailing edge.
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 24.),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().interact_size.y = 24.;
                    ui.spacing_mut().item_spacing.x = 4.;
                    let hit = ui.add_sized(
                        [ui.available_width() - 18., 24.],
                        inline_number(egui::DragValue::new(value).range(range)),
                    );
                    ui.label(
                        egui::RichText::new("s")
                            .size(super::CAPTION)
                            .color(colors(ui).muted),
                    );
                    hit
                },
            )
            .inner
        });
    let rect = field.response.rect;
    if ui.is_rect_visible(rect) {
        ui.painter().set(
            slot,
            surface(
                ui,
                rect,
                Kind::Input,
                field.inner.has_focus(),
                ui.rect_contains_pointer(rect),
            ),
        );
    }
}

pub(crate) fn number(value: egui::DragValue<'_>) -> impl Widget + '_ {
    move |ui: &mut Ui| {
        let slot = ui.painter().add(Shape::Noop);
        let hit = inline_number(value).ui(ui);
        if ui.is_rect_visible(hit.rect) {
            ui.painter().set(
                slot,
                surface(ui, hit.rect, Kind::Input, hit.has_focus(), hit.hovered()),
            );
        }
        hit
    }
}

// Suppress only the built-in button paint. Restoring before the menu body
// keeps the popup, submenus, and embedded editors on their own normal style.
fn quiet(ui: &mut Ui) {
    let visuals = ui.visuals_mut();
    visuals.text_edit_bg_color = Some(Color32::TRANSPARENT);
    let w = &mut visuals.widgets;
    for state in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        state.weak_bg_fill = Color32::TRANSPARENT;
        state.bg_stroke = Stroke::NONE;
    }
}

pub(crate) struct Picker(pub(super) egui::ComboBox);

impl Picker {
    pub(crate) fn width(self, width: f32) -> Self {
        Self(self.0.width(width))
    }
    pub(crate) fn truncate(self) -> Self {
        Self(self.0.truncate())
    }
    pub(crate) fn selected_text(self, text: impl Into<egui::WidgetText>) -> Self {
        Self(self.0.selected_text(text))
    }
    pub(crate) fn show_ui<R>(
        self,
        ui: &mut Ui,
        body: impl FnOnce(&mut Ui) -> R,
    ) -> egui::InnerResponse<Option<R>> {
        let slot = ui.painter().add(Shape::Noop);
        let style = ui.style().clone();
        quiet(ui);
        // A combo measures its child inside the button margin, then adds
        // the margin back. Match the actual toolbar height before centering
        // the label so the face and the hit box do not sink below siblings.
        let row = ui.available_rect_before_wrap().height();
        if ui.layout().main_dir().is_horizontal() && (row - super::CONTROL).abs() <= 1. {
            let line = ui
                .text_style_height(&egui::TextStyle::Button)
                .max(style.spacing.icon_width);
            ui.spacing_mut().interact_size.y = row;
            ui.spacing_mut().button_padding.y = ((row - line) * 0.5).max(0.);
        }
        // Fit the list to the larger side of its anchor. egui otherwise
        // clips long menus in short windows before the scroll area ends.
        let viewport = ui.ctx().content_rect();
        let top = ui.next_widget_position().y;
        let room =
            (top - viewport.top()).max(viewport.bottom() - top - ui.spacing().interact_size.y);
        let height = ui.spacing().combo_height.min((room - 20.).max(56.));
        let out = self.0.height(height).show_ui(ui, |popup| {
            popup.spacing_mut().button_padding = style.spacing.button_padding;
            popup.spacing_mut().interact_size.y = style.spacing.interact_size.y;
            popup.visuals_mut().widgets = style.visuals.widgets.clone();
            popup.visuals_mut().text_edit_bg_color = style.visuals.text_edit_bg_color;
            let release = popup.layer_id().id.with("picker-release");
            let pending = !popup.is_sizing_pass()
                && popup.data(|d| d.get_temp::<(u64, egui::Pos2)>(release).is_some());
            let result = body(popup);
            if pending {
                popup.data_mut(|d| d.remove::<(u64, egui::Pos2)>(release));
            }
            result
        });
        ui.set_style(style);
        let hit = &out.response;
        let id = hit.id.with("popup");
        drag_open(ui, hit, id);
        if ui.is_rect_visible(hit.rect) {
            ui.painter()
                .set(slot, picker(ui, hit.rect, hit, out.inner.is_some()));
        }
        out
    }

    pub(crate) fn show_index<T: Into<egui::WidgetText>>(
        self,
        ui: &mut Ui,
        index: &mut usize,
        count: usize,
        label: impl Fn(usize) -> T,
    ) -> Response {
        let old = *index;
        let mut hit = self
            .selected_text(label(old))
            .show_ui(ui, |ui| {
                for i in 0..count {
                    super::choice(ui, index, i, label(i));
                }
            })
            .response;
        if old != *index {
            hit.mark_changed();
        }
        hit
    }
}

fn button_position(i: &egui::InputState, pressed: bool) -> Option<egui::Pos2> {
    i.events.iter().rev().find_map(|e| match e {
        egui::Event::PointerButton {
            pos,
            pressed: state,
            button: egui::PointerButton::Primary,
            ..
        } if *state == pressed => Some(*pos),
        _ => None,
    })
}

fn starts_here(ui: &Ui, hit: &Response, p: egui::Pos2) -> bool {
    hit.enabled() && hit.interact_rect.contains(p) && ui.ctx().layer_id_at(p) == Some(hit.layer_id)
}

// A cold popup needs an extra layout pass. Input may contain a whole
// drag between paints, so keep the actual press and release positions.
pub(crate) fn drag_open(ui: &Ui, hit: &Response, id: egui::Id) {
    if !ui.input(|i| i.pointer.primary_down() || i.pointer.primary_released()) {
        return;
    }
    let capture = hit.id.with("press-drag");
    let frame = ui.ctx().cumulative_frame_nr();
    let (pressed, released, down, pos, cancel) = ui.input(|i| {
        (
            button_position(i, true),
            button_position(i, false),
            i.pointer.primary_down(),
            i.pointer.interact_pos(),
            !i.focused || i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed(),
        )
    });
    if cancel || !hit.enabled() || (!down && released.is_none()) {
        ui.data_mut(|d| d.remove::<(u64, egui::Pos2)>(capture));
        return;
    }
    let start = if let Some(p) = pressed {
        starts_here(ui, hit, p).then_some(p)
    } else {
        ui.data(|d| d.get_temp::<(u64, egui::Pos2)>(capture))
            .filter(|(last, _)| frame.saturating_sub(*last) <= 1)
            .map(|(_, p)| p)
    };
    let Some(start) = start else { return };
    if released.or(pos).is_some_and(|p| (p.y - start.y).abs() > 6.) {
        if !egui::Popup::is_id_open(ui.ctx(), id) {
            egui::Popup::open_id(ui.ctx(), id);
        }
        arm(ui, id);
        if let Some(p) = released {
            ui.data_mut(|d| d.insert_temp(id.with("picker-release"), (frame, p)));
        }
        ui.ctx().request_repaint();
    } else if down {
        ui.data_mut(|d| d.insert_temp(capture, (frame, start)));
        return;
    }
    ui.data_mut(|d| d.remove::<(u64, egui::Pos2)>(capture));
}

/// Scoped to an individual popup layer, never to a menu command. Native
/// clicks, typing and wheel/scrollbar gestures keep egui semantics.
fn arm(ui: &Ui, layer: egui::Id) {
    let frame = ui.ctx().cumulative_frame_nr();
    ui.data_mut(|d| d.insert_temp(layer.with("picker-sweep"), frame));
}

// egui reserves item_spacing between painted pills. Split the gutter at
// its midpoint (half-open), without extending into a scrollbar or another
// popup. resolve from the button event, not the final cursor of the frame.
pub(super) fn row_contains(ui: &Ui, hit: &Response, p: egui::Pos2) -> bool {
    let band = hit
        .rect
        .expand2(vec2(0., ui.spacing().item_spacing.y.max(0.) * 0.5))
        .intersect(ui.clip_rect());
    hit.enabled() && ui.is_enabled() && band.contains(p) && p.y < band.bottom()
}

pub(super) fn sweep(ui: &mut Ui, hit: &mut Response) -> bool {
    let (pressed, down, up, pos, cancelled) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.primary_released(),
            i.pointer.interact_pos(),
            !i.focused || i.key_pressed(egui::Key::Escape) || i.pointer.secondary_pressed(),
        )
    });
    let layer = ui.layer_id().id;
    let key = layer.with("picker-sweep");
    let release = layer.with("picker-release");
    let frame = ui.ctx().cumulative_frame_nr();
    let deferred = ui
        .data(|d| d.get_temp::<(u64, egui::Pos2)>(release))
        .filter(|(last, _)| frame.saturating_sub(*last) <= 2 && !pressed && !down)
        .map(|(_, p)| p);
    if !down && !up && !cancelled && deferred.is_none() {
        return false;
    }
    if cancelled {
        ui.data_mut(|d| d.remove::<u64>(key));
        return false;
    }
    if pressed {
        let (start, end) = ui.input(|i| (button_position(i, true), button_position(i, false)));
        let captured = start.is_some_and(|p| {
            row_contains(ui, hit, p) && ui.ctx().layer_id_at(p) == Some(hit.layer_id)
        });
        if up
            && let Some((from, to)) = start.zip(end)
            && (from.y - to.y).abs() > 6.
        {
            // The target may precede this row. Resolve both directions on
            // the next pass after identifying the enabled source row.
            if captured {
                ui.data_mut(|d| d.insert_temp(release, (frame, to)));
                ui.ctx().request_repaint();
            }
            return false;
        }
        if captured {
            arm(ui, layer);
        }
    }
    if deferred.is_none()
        && !ui
            .data(|d| d.get_temp::<u64>(key))
            .is_some_and(|n| frame.saturating_sub(n) <= 1)
    {
        return false;
    }
    if down {
        arm(ui, layer);
    }
    let release_at = up
        .then(|| ui.input(|i| button_position(i, false)))
        .flatten();
    let Some(pos) = deferred.or(release_at).or(pos) else {
        return false;
    };
    let up = up || deferred.is_some();
    if ui.is_sizing_pass() {
        if up {
            ui.data_mut(|d| d.insert_temp(release, (frame, pos)));
            ui.ctx().request_repaint();
        }
        return false;
    }
    let over = row_contains(ui, hit, pos)
        && (deferred.is_some() || ui.ctx().layer_id_at(pos) == Some(hit.layer_id));
    if up {
        // Releasing outside is cancellation. Close the popup but never let
        // this gesture select a control on a different popup layer.
        ui.close();
        if over {
            ui.data_mut(|d| d.remove::<u64>(key));
            hit.flags
                .insert(egui::response::Flags::FAKE_PRIMARY_CLICKED);
        }
    } else if over {
        let clip = ui.clip_rect();
        let margin = 13.;
        let dy = (clip.top() + margin - pos.y).max(0.) - (pos.y + margin - clip.bottom()).max(0.);
        if dy.abs() > 0.1 {
            ui.scroll_with_delta_animation(
                vec2(0., dy * 0.75),
                egui::style::ScrollAnimation::none(),
            );
            ui.ctx().request_repaint();
        }
    }
    over
}

#[cfg(test)]
#[path = "sweep_tests.rs"]
mod sweep_tests;
