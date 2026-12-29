//! Navigation geometry and selection travel. Optical compositing lives in glass.rs.
use super::{TRAVEL, colors, motion_enabled};
use crate::egui::{self, Rect, Ui, pos2, vec2};

/// Neutral surfaces keep the selection separate from semantic accent colors.
pub fn sidebar(ui: &Ui) {
    let r = ui.max_rect().expand(12.).intersect(ui.clip_rect());
    if r.is_positive() {
        ui.painter().rect_filled(r, 0., colors(ui).side);
    }
}

#[derive(Clone, Copy)]
struct Travel {
    from: f32,
    to: f32,
    start: f64,
    duration: f64,
    frame: u64,
}

impl Travel {
    fn settled(target: f32, frame: u64) -> Self {
        Self {
            from: target,
            to: target,
            start: 0.,
            duration: f64::from(TRAVEL),
            frame,
        }
    }

    fn step(&mut self, target: f32, frame: u64, now: f64, animate: bool) -> f32 {
        if !animate || frame.saturating_sub(self.frame) > 1 {
            *self = Self::settled(target, frame);
            return target;
        }
        self.frame = frame;
        let t = ((now - self.start) / self.duration).clamp(0., 1.) as f32;
        let position = self.to + (self.from - self.to) * (1. - t).powi(3);
        if target != self.to {
            // Retarget from the actual position. Rapid reversals should
            // not restart the full first-tap easing or queue animations.
            let interrupted = self.from != self.to && t < 1.;
            self.duration = f64::from(if interrupted { TRAVEL * 0.48 } else { TRAVEL });
            self.from = position;
            self.to = target;
            self.start = now;
        }
        position
    }
}

fn travel(ui: &Ui, id: egui::Id, target: f32) -> f32 {
    let frame = ui.ctx().cumulative_frame_nr();
    let now = ui.input(|i| i.time);
    let animate = motion_enabled(ui) && ui.is_rect_visible(ui.max_rect());
    let at = ui.data_mut(|d| {
        d.get_temp_mut_or_insert_with(id, || Travel::settled(target, frame))
            .step(target, frame, now, animate)
    });
    if at != target {
        ui.ctx().request_repaint();
    }
    at
}

// Keep a single trajectory for all rows in one popup. A changing target
// preserves velocity, including across the small gap between adjacent rows.
#[derive(Clone, Copy)]
struct MenuTrack {
    y: f32,
    speed: f32,
    time: f64,
    frame: u64,
}
impl MenuTrack {
    fn new(y: f32, time: f64, frame: u64) -> Self {
        Self {
            y,
            speed: 0.,
            time,
            frame,
        }
    }
    fn update(&mut self, target: f32, time: f64, frame: u64, direct: bool) -> f32 {
        let dt = (time - self.time).max(0.) as f32;
        if direct || frame.saturating_sub(self.frame) > 2 || dt > 0.18 {
            *self = Self::new(target, time, frame);
            return target;
        }
        self.time = time;
        self.frame = frame;
        // Closed-form critically damped spring, independent of refresh rate.
        let omega = 46_f32;
        let error = self.y - target;
        if error * self.speed > 0. {
            self.speed = 0.;
        }
        let slope = self.speed + omega * error;
        let decay = (-omega * dt).exp();
        let next = target + (error + slope * dt) * decay;
        self.speed = (self.speed - omega * slope * dt) * decay;
        self.y = next.clamp(self.y.min(target), self.y.max(target));
        if (self.y - target).abs() < 0.12 {
            self.y = target;
            self.speed = 0.;
        }
        self.y
    }
}

/// Reserve the highlight before drawing any labels. This keeps text above
/// the moving pill in either direction and leaves every hit box stationary.
#[derive(Clone, Copy)]
pub struct Slide {
    bed: egui::layers::ShapeIdx,
    shade: egui::layers::ShapeIdx,
    slot: egui::layers::ShapeIdx,
    origin: egui::Pos2,
    id: egui::Id,
}

impl Slide {
    pub fn new(ui: &Ui, id: egui::Id) -> Self {
        Self {
            bed: ui.painter().add(egui::Shape::Noop),
            shade: ui.painter().add(egui::Shape::Noop),
            slot: ui.painter().add(egui::Shape::Noop),
            origin: ui.next_widget_position(),
            id,
        }
    }

    pub fn menu(ui: &Ui) -> Self {
        let key = ui.layer_id().id.with("menu-highlight");
        let pass = ui.ctx().cumulative_pass_nr();
        if let Some((at, slide)) = ui.data(|d| d.get_temp::<(u64, Self)>(key))
            && at == pass
        {
            return slide;
        }
        let slide = Self::new(ui, key);
        ui.data_mut(|d| d.insert_temp(key, (pass, slide)));
        slide
    }

    /// All sections share one pointer capture and one travelling surface.
    /// Drag previews follow the pointer, commit only on a release inside a row.
    pub fn sections(
        self,
        ui: &Ui,
        rows: &[egui::Response],
        selected: Option<usize>,
    ) -> Option<usize> {
        let bounds = rows.first()?.rect.union(rows.last()?.rect);
        let mut target = rows.iter().position(egui::Response::clicked);
        if let Some(Track { pos, released, .. }) = track_pointer(ui, rows, bounds)
            && bounds.contains(pos)
        {
            let hovered = rows
                .iter()
                .position(|hit| hit.enabled() && hit.rect.expand(0.5).contains(pos));
            if released {
                target = target.or(hovered);
            } else if let Some(row) = hovered.and_then(|i| rows.get(i)) {
                let y = pos
                    .y
                    .clamp(rows[0].rect.center().y, rows.last()?.rect.center().y);
                self.place(
                    ui,
                    row.rect.translate(vec2(0., y - row.rect.center().y)),
                    true,
                    true,
                );
                return None;
            }
        }
        if let Some(hit) = target.or(selected).and_then(|i| rows.get(i)) {
            self.paint(ui, hit.rect, false);
        }
        target
    }

    /// The document strip can have unequal widths. Preserve the exact close
    /// hit boxes and commit a horizontal drag only over a document body.
    pub fn documents(
        self,
        ui: &Ui,
        rows: &[(Rect, egui::Response)],
        selected: Option<usize>,
    ) -> Option<usize> {
        let strip = rows
            .first()?
            .0
            .union(rows.last()?.0)
            .expand(super::track_gap(ui));
        if super::glass::enabled(ui.ctx()) {
            ui.painter().set(
                self.bed,
                egui::Shape::rect_filled(
                    strip,
                    super::choice_radius(strip),
                    super::glass::bed(ui.visuals().dark_mode),
                ),
            );
        }
        let mut value = selected.unwrap_or(usize::MAX);
        selector_track(ui, rows, &mut value, Some(self));
        (value < rows.len() && Some(value) != selected).then_some(value)
    }

    pub(super) fn option(self, ui: &Ui, rect: Rect, pressed: bool, sweeping: bool) {
        // Follow a dragged option immediately. Hover keeps its spring.
        let mut face = rect;
        if sweeping
            && motion_enabled(ui)
            && let Some(p) = ui.input(|i| {
                i.pointer
                    .interact_pos()
                    .filter(|_| i.pointer.primary_down())
            })
        {
            let margin = rect.height() * 0.5;
            let clip = ui.clip_rect();
            let min = clip.top() + margin;
            let max = (clip.bottom() - margin).max(min);
            face = rect.translate(vec2(0., p.y.clamp(min, max) - rect.center().y));
        }
        let frame = ui.ctx().cumulative_frame_nr();
        let time = ui.input(|i| i.time);
        let target = face.center().y - self.origin.y;
        let direct = sweeping || pressed || !motion_enabled(ui);
        let y = ui.data_mut(|d| {
            d.get_temp_mut_or_insert_with(self.id.with("menu-y"), || {
                MenuTrack::new(target, time, frame)
            })
            .update(target, time, frame, direct)
        });
        if y != target {
            ui.ctx().request_repaint();
        }
        // Do not stretch the row on every hover transition. Keep a stable
        // optical lift while moving, with extra deformation only under press.
        let face = face.translate(vec2(0., y - target));
        let amount = if direct {
            if pressed && motion_enabled(ui) {
                1.
            } else {
                0.
            }
        } else {
            ((target - y).abs() / rect.height().max(1.)).min(1.)
        };
        if super::glass::enabled(ui.ctx()) {
            ui.painter()
                .set(self.shade, contact(ui, face, amount, Support::Sheet));
        }
        ui.painter().set(
            self.slot,
            super::glass::navigation_face(
                ui,
                face,
                super::choice_radius(face),
                colors(ui).picked,
                amount * 0.8,
            ),
        );
    }

    pub(in crate::ui) fn command(self, ui: &Ui, rect: Rect, hit: &egui::Response) {
        let following = hit.contains_pointer() && ui.input(|i| i.pointer.primary_down());
        self.option(
            ui,
            rect,
            following || hit.is_pointer_button_down_on(),
            following,
        );
    }

    pub fn paint(self, ui: &Ui, rect: Rect, pressed: bool) {
        self.place(ui, rect, pressed, false);
    }

    /// Expanding a branch moves the selected category without changing selection.
    /// Keep its background attached to the row, even during a scroll or resize.
    pub(in crate::ui) fn category(self, ui: &Ui, rect: Rect, pressed: bool) {
        let layout = (ui.id(), rect.translate(-self.origin.to_vec2()));
        let moved = ui.data_mut(|data| {
            let last = data.get_temp_mut_or_insert_with(self.id.with("category-rect"), || layout);
            let moved = last.0 == layout.0
                && (last.1.min.distance(layout.1.min) > 0.5
                    || last.1.max.distance(layout.1.max) > 0.5);
            *last = layout;
            moved
        });
        if moved {
            self.settle(ui, rect);
        }
        self.paint(ui, rect, pressed);
    }

    fn settle(self, ui: &Ui, rect: Rect) {
        let delta = rect.center() - self.origin;
        let frame = ui.ctx().cumulative_frame_nr();
        ui.data_mut(|d| {
            for (key, value) in [("x", delta.x), ("y", delta.y), ("width", rect.width())] {
                d.insert_temp(self.id.with(key), Travel::settled(value, frame));
            }
        });
    }

    fn place(self, ui: &Ui, rect: Rect, pressed: bool, follow: bool) {
        let delta = rect.center() - self.origin;
        if follow {
            self.settle(ui, rect);
        }
        let center = self.origin
            + vec2(
                travel(ui, self.id.with("x"), delta.x),
                travel(ui, self.id.with("y"), delta.y),
            );
        let width = travel(ui, self.id.with("width"), rect.width());
        let face = Rect::from_center_size(center, vec2(width, rect.height())).shrink(
            if pressed && motion_enabled(ui) {
                0.8
            } else {
                0.
            },
        );
        let distance = center.distance(rect.center());
        let lift = if motion_enabled(ui) {
            if follow {
                1.
            } else {
                (distance / rect.height()).min(1.)
            }
        } else {
            0.
        };
        let glass = super::glass::enabled(ui.ctx());
        let lift = if glass && motion_enabled(ui) {
            lift.max(super::motion(ui, self.id.with("press"), pressed))
        } else {
            lift
        };
        let face = face.expand2(vec2(4., 2.) * lift);
        if glass {
            ui.painter()
                .set(self.shade, contact(ui, face, lift, Support::Sheet));
        }
        ui.painter().set(
            self.slot,
            super::glass::navigation_face(
                ui,
                face,
                super::choice_radius(face),
                colors(ui).picked,
                lift * 0.80,
            ),
        );
    }
}

pub(crate) const SWITCH_TRAVEL: f32 = 16.;

// A single diffuse contact shadow moves with the thumb; no stacked strokes.
// Skip shadows outside the clip and in accessible flat mode.
enum Support {
    Sheet,
    Track,
}
fn contact(ui: &Ui, rect: Rect, lift: f32, support: Support) -> egui::Shape {
    if !super::glass::enabled(ui.ctx()) || !ui.is_rect_visible(rect.expand(8.)) {
        return egui::Shape::Noop;
    }
    let broad = rect.width() > 48.;
    // A sheet already has elevation. Bound the row's secondary shadow
    // to the inter-row gap so its neighbour never appears selected.
    let shade = if matches!(support, Support::Sheet) {
        egui::epaint::Shadow {
            offset: [0, 1],
            blur: (5. + 4. * lift) as u8,
            spread: 0,
            color: egui::Color32::from_black_alpha(if ui.visuals().dark_mode { 26 } else { 9 }),
        }
    } else {
        egui::epaint::Shadow {
            offset: [0, (if broad { 3. } else { 1. } + 1.5 * lift).round() as i8],
            blur: (if broad { 11. } else { 5. } + 6. * lift).round() as u8,
            spread: 0,
            color: egui::Color32::from_black_alpha(if ui.visuals().dark_mode {
                24
            } else {
                (if broad { 5. + 9. * lift } else { 7. } + 2. * lift) as u8
            }),
        }
    };
    egui::Shape::from(shade.as_shape(
        rect,
        egui::CornerRadius::same(super::choice_radius(rect).round() as u8),
    ))
}

/// Toggle geometry: 2.3:1 track, inset thumb at rest,
/// one continuous surface that grows beyond the track on contact.
pub(crate) fn paint_switch(ui: &Ui, r: Rect, t: f32, lift: f32, moving: bool) {
    let p = colors(ui);
    let glass = super::glass::enabled(ui.ctx());
    let outline = p.switch_off.lerp_to_gamma(p.switch_on, t);
    let track = if glass {
        // Let the activated bed bleed into the moving lens as it collapses.
        // Never leave a green trace on the idle off state.
        p.track_off.lerp_to_gamma(
            p.track_on,
            t + 0.235 * lift * (1. - t) + 0.062 * t * (1. - t) * lift,
        )
    } else {
        outline
    };
    ui.painter()
        .add(egui::epaint::RectShape::filled(r, 10., track).with_round_to_pixels(false));
    if glass {
        ui.painter().rect_stroke(
            r,
            10.,
            egui::Stroke::new(0.5_f32, outline.gamma_multiply(0.14)),
            egui::StrokeKind::Inside,
        );
    }
    let pull = if moving {
        ui.input(|i| i.pointer.velocity().x.abs() / 1800.).min(1.)
    } else {
        0.
    };
    // Let just the optical mass trail the gesture slightly. The active
    // region and the value are always tied to the raw pointer.
    let lag = if glass && moving {
        ui.input(|i| i.pointer.velocity().x * 0.016).clamp(-2., 2.) * (4. * t * (1. - t))
    } else {
        0.
    };
    let knob = Rect::from_center_size(
        r.center() + vec2(SWITCH_TRAVEL * (t - 0.5) - lag, 0.),
        vec2(
            27. + (14. + 1.5 * pull) * lift,
            17. + (11. + 2. * pull) * lift,
        ),
    );
    ui.painter().add(contact(ui, knob, lift, Support::Track));
    let face = if glass && !ui.visuals().dark_mode {
        p.knob
    } else {
        egui::Color32::WHITE
    };
    super::glass::switch_face(ui, knob, face, lift);
}

pub fn tab_marker(ui: &Ui, strip: Rect, id: egui::Id, selected: Rect) {
    if strip.width() < 28. {
        return;
    }
    let target = selected.center().x - strip.left();
    let x = travel(ui, id, target).clamp(14., strip.width() - 14.);
    let bar = Rect::from_center_size(
        pos2(strip.left() + x, selected.bottom() - 2.),
        vec2(28., 2.5),
    );
    ui.painter().rect_filled(bar, 2., colors(ui).indicator);
}

#[derive(Clone, Copy)]
pub(crate) struct Track {
    pub origin: egui::Pos2,
    pub pos: egui::Pos2,
    pub released: bool,
}

// A fast swipe can deliver the last movement and release in one frame.
// egui then reports neither a click nor drag_stopped. Keep the press owner
// until the primary button is released, even when the pointer leaves the row.
pub(crate) fn track_pointer<'a>(
    ui: &Ui,
    hits: impl IntoIterator<Item = &'a egui::Response>,
    track: Rect,
) -> Option<Track> {
    let (pressed, released, cancelled, origin, pos) = ui.input(|i| {
        let p = &i.pointer;
        let origin = if p.primary_pressed() && p.primary_released() {
            i.events.iter().rev().find_map(|event| match event {
                egui::Event::PointerButton {
                    pos,
                    pressed: true,
                    button: egui::PointerButton::Primary,
                    ..
                } => Some(*pos),
                _ => None,
            })
        } else {
            p.press_origin()
        };
        (
            p.primary_pressed(),
            p.primary_released(),
            i.key_pressed(egui::Key::Escape) || !i.focused,
            origin,
            p.interact_pos(),
        )
    });
    if !pressed && !released && !cancelled && !ui.input(|i| i.pointer.primary_down()) {
        return None;
    }
    let mut hits = hits.into_iter().peekable();
    let key = hits.peek()?.id.with("track-capture");
    let frame = ui.ctx().cumulative_frame_nr();
    type Capture = (u64, egui::Pos2);
    let start = if pressed {
        origin.filter(|p| {
            track.contains(*p)
                && ui.clip_rect().contains(*p)
                && hits.any(|hit| {
                    hit.enabled()
                        && (hit.is_pointer_button_down_on() || (released && hit.contains_pointer()))
                })
        })
    } else {
        ui.data(|d| d.get_temp::<Capture>(key))
            .filter(|(at, _)| frame.saturating_sub(*at) <= 1)
            .map(|(_, start)| start)
    };
    let active = start.zip(pos).filter(|_| !cancelled && ui.is_enabled());
    if let Some((start, _)) = active
        && !released
    {
        ui.data_mut(|d| d.insert_temp(key, (frame, start)));
    } else {
        ui.data_mut(|d| d.remove::<Capture>(key));
    }
    active.map(|(origin, pos)| Track {
        origin,
        pos,
        released,
    })
}

pub(super) fn thumb(ui: &Ui, cells: &[(Rect, egui::Response)], current: &mut usize) -> bool {
    selector_track(ui, cells, current, None)
}

/// A single rail for tab headers, segmented controls and presets. The
/// document adapter supplies paint slots before its icons, and excludes
/// close buttons from commits. All optics use the same local coordinates.
fn selector_track(
    ui: &Ui,
    cells: &[(Rect, egui::Response)],
    current: &mut usize,
    document: Option<Slide>,
) -> bool {
    let id = document
        .as_ref()
        .map_or(cells[0].1.id, |d| d.id)
        .with(("segment-travel", cells.len()));
    let optical = super::glass::enabled(ui.ctx());
    // The adapters supply the final face. Never shrink the end stops a
    // second time when clamping the magnified, moving lens.
    let cell = |i: usize| cells[i].0;
    let last = cells.len() - 1;
    let bounds = cell(0).union(cell(last)).expand(9.);
    let held = cells.iter().any(|(_, hit)| hit.is_pointer_button_down_on());
    if document.is_some()
        && let Some(i) = cells.iter().position(|(_, hit)| hit.clicked())
    {
        *current = i;
    }
    let mut drag = None;
    if let Some(Track {
        pos: p,
        released,
        origin,
    }) = track_pointer(ui, cells.iter().map(|(_, hit)| hit), bounds)
    {
        // Convert an arbitrary-width strip to continuous detents once.
        let b = cells.partition_point(|(r, _)| r.center().x < p.x).min(last);
        let a = b.saturating_sub(1);
        let left = cell(a).center().x;
        let x = a as f32 + ((p.x - left) / (cell(b).center().x - left).max(1.)).clamp(0., 1.);
        if released {
            if document.is_some() {
                if let Some(i) = cells
                    .iter()
                    .position(|(_, hit)| hit.enabled() && hit.rect.contains(p))
                {
                    *current = i;
                }
            } else if bounds.contains(p) {
                *current = x.round() as usize;
            }
            ui.ctx().request_repaint();
        } else if bounds.contains(p)
            && ((p.x - origin.x).abs() >= 1. || cells.iter().any(|(_, hit)| hit.dragged()))
        {
            drag = Some(x);
        }
    }
    if document.is_some() && !optical {
        return false;
    }
    if *current >= cells.len() && drag.is_none() {
        // A custom value has no matching preset. Never indicate the last
        // option or carry an old travel animation into a different value.
        ui.data_mut(|d| d.remove::<Travel>(id));
        return false;
    }
    let target = (*current).min(cells.len() - 1) as f32;
    let at = if let Some(x) = drag {
        let frame = ui.ctx().cumulative_frame_nr();
        ui.data_mut(|d| d.insert_temp(id, Travel::settled(x, frame)));
        x
    } else {
        travel(ui, id, target)
    };
    let at = at.clamp(0., last as f32);
    let phase = at.fract();
    let left = cell(at as usize);
    let right = cell((at as usize + 1).min(last));
    let stride = right.center().x - left.center().x;
    let first = Rect::from_center_size(
        left.center().lerp(right.center(), phase),
        left.size() + (right.size() - left.size()) * phase,
    );
    let animated = motion_enabled(ui);
    let lift = if animated {
        let pressure = super::motion(ui, id.with("press"), held);
        let pressure = if optical {
            pressure * (2. - pressure)
        } else {
            pressure
        };
        pressure
            .max(4. * phase * (1. - phase))
            .max(if drag.is_some() { 1. } else { 0. })
    } else {
        0.
    };
    // Grow towards free space while crossing. At either stop return within
    // the track so the selection cannot cover an adjacent close button.
    let stretch = (4. * phase * (1. - phase)).max(0.);
    // Under pressure the visible mass crosses the gap continuously.
    // Compress the response close to detents in both directions, keeping
    // the pointer and the actual commit position independent of this lens.
    let deflection = if optical && animated {
        (stride * (0.5 - phase) * stretch * 0.30).clamp(-4.0, 4.0)
    } else {
        0.
    };
    let (extra, rise) = if optical {
        let growth = pressure_size(first.width(), lift, stretch, drag.is_some() || held);
        let free =
            (ui.clip_rect().bottom() - first.bottom()).min(first.top() - ui.clip_rect().top());
        (growth.x, growth.y.min((free - 0.75).max(0.)))
    } else {
        (
            (first.width() * (0.108 + stretch * 0.117)).min(17.) * lift,
            (4.5 + stretch * 1.75) * lift,
        )
    };
    let r = first
        .translate(vec2(deflection, 0.))
        .expand2(vec2(extra, rise));
    // The optical mass trails a fast drag by less than a frame. Dampen
    // only the visual centre. Hit-testing and the released detent stay exact.
    let r = if drag.is_some() && optical && animated {
        let lag = ui
            .input(|i| i.pointer.velocity().x * 0.0075)
            .clamp(-2.25, 2.25);
        let lag = lag * (4. * phase * (1. - phase) + 0.45).min(1.);
        r.translate(vec2(-lag, 0.))
    } else {
        r
    };
    let r = if optical {
        // Clamp after pointer lag, including a single tab where neither
        // end has spare room. Motion must never push a cap through the rail.
        let start = cell(0).left();
        let end = cell(last).right();
        let width = r.width().min(end - start);
        let x = r.left().clamp(start, (end - width).max(start));
        Rect::from_min_size(pos2(x, r.top()), vec2(width, r.height()))
    } else {
        r.translate(vec2(
            (bounds.left() + 4. - r.left()).max(0.) - (r.right() - bounds.right() + 4.).max(0.),
            0.,
        ))
    };
    let (shadow, face) = selector(ui, r, lift);
    let moving = at != target || held || lift > 0.01;
    if let Some(doc) = document {
        ui.painter().set(doc.shade, shadow);
        ui.painter().set(doc.slot, face);
        if moving {
            super::glass::segment_end(ui);
        }
    } else {
        ui.painter().add(shadow);
        ui.painter().add(face);
    }
    moving
}

/// Expand the optical surface only. An adjacent close button keeps its hit box.
fn pressure_size(width: f32, lift: f32, stretch: f32, held: bool) -> egui::Vec2 {
    let extra = (width * (0.133 + stretch * 0.070)).min(15.) * lift + 4. * lift * (1. - lift);
    vec2(
        if held {
            extra
        } else {
            // At an end stop all remaining width projects inwards.
            // Keep the trailing cap off the neighbouring caption.
            extra.min(0.069 * width * lift)
        },
        (5.36 + stretch * 0.70) * lift,
    )
}

/// One selector for variable-width documents, segments and compact presets.
/// The document glyph pass also samples icons and keeps close targets fixed.
fn selector(ui: &Ui, r: Rect, lift: f32) -> (egui::Shape, egui::Shape) {
    let p = colors(ui);
    let fill = if ui.visuals().dark_mode {
        p.glass.lerp_to_gamma(p.heading, 0.14)
    } else if super::glass::enabled(ui.ctx()) {
        p.glass.lerp_to_gamma(p.bg, 0.5)
    } else {
        p.glass
    };
    let surface = super::glass::segment_face(ui, r, super::choice_radius(r), fill, lift * 0.80);
    (contact(ui, r, lift, Support::Track), surface)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_track_has_same_shape_across_documents_segments_and_presets() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            crate::ui::theme::install(&ctx);
            crate::ui::theme::glass::set_enabled(&ctx, true);
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| {
                        for w in [64., 120., 206.] {
                            let rect = Rect::from_min_size(pos2(15., 10.), vec2(w, 29.5));
                            assert!(matches!(
                                selector(ui, rect, 0.).1,
                                egui::Shape::Mesh(_) | egui::Shape::Rect(_)
                            ));
                            for lift in [0.25, 0.85, 1.] {
                                let (_, shape) = selector(ui, rect, lift);
                                assert!(matches!(shape,egui::Shape::Vec(v) if v.len()==6));
                                assert!(pressure_size(w, lift, 0., true).x > 0.);
                            }
                        }
                    })
                    .inner
            });
        }
    }
    #[test]
    fn menu_tracks_adjacent_targets_without_skipping_on_direction_changes() {
        for hz in [60., 120., 144.] {
            let mut track = MenuTrack::new(0., 0., 0);
            let mut last = 0.;
            for i in 1..=50 {
                let target = if i < 5 {
                    32.
                } else if i < 9 {
                    64.
                } else {
                    0.
                };
                let y = track.update(target, i as f64 / hz, i, false);
                if i < 9 {
                    assert!(y >= last && y <= target)
                } else {
                    assert!(y <= last && y >= 0.)
                }
                last = y;
            }
            assert_eq!(last, 0.);
            assert_eq!(track.update(112., 51. / hz, 51, true), 112.);
        }
    }

    #[test]
    fn active_category_tracks_tree_layout_but_keeps_selection_motion()
    -> crate::ui::ops_lab::TestResult {
        use crate::ui::{navigation::branch_row, ops_lab::scene, test_frame::Capture};
        let root = std::env::var_os("FDSHELL_NAVIGATION").map(std::path::PathBuf::from);
        let rt = tokio::runtime::Builder::new_current_thread().build()?;
        let mut drift: Vec<f32> = Vec::new();
        for (glass, scheme) in [
            (false, egui::Theme::Dark),
            (true, egui::Theme::Dark),
            (true, egui::Theme::Light),
        ] {
            let ctx = scene();
            ctx.set_theme(scheme);
            crate::ui::theme::glass::set_enabled(&ctx, glass);
            crate::ui::theme::reduce_motion(&ctx, false);
            let mut cap = root.as_ref().map(|_| Capture::new(&rt, &ctx)).transpose()?;
            let mut previous = 0.;
            for (index, time) in [0., 0.2, 0.4, 0.6, 0.64, 1., 1.2, 1.24]
                .into_iter()
                .enumerate()
            {
                let mut actual = 0.;
                let mut target = 0.;
                let frame = ctx.cumulative_frame_nr();
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(245., 282.))),
                        time: Some(time),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let slide = Slide::new(ui, ui.id().with("main-category"));
                            for (i, title) in ["SSH", "Redis"].into_iter().enumerate() {
                                let selected = i == usize::from(!(3..6).contains(&index));
                                if i == 1 && index != 1 {
                                    ui.add_space(125.);
                                }
                                let row = ui
                                    .push_id(("category", i), |ui| {
                                        branch_row(
                                            ui,
                                            if i == 0 { "ssh" } else { "redis" },
                                            (title, None),
                                            "1",
                                            false,
                                            selected,
                                            Some(slide),
                                        )
                                    })
                                    .inner;
                                if selected {
                                    target = row.rect.center().y;
                                    let Some(mut tr) =
                                        ui.data(|d| d.get_temp::<Travel>(slide.id.with("y")))
                                    else {
                                        actual = f32::NAN;
                                        return;
                                    };
                                    actual = slide.origin.y + tr.step(tr.to, frame, time, true);
                                }
                            }
                        });
                    },
                );
                assert!(actual.is_finite(), "missing selection track");
                if let (Some(root), Some(cap)) = (&root, &mut cap) {
                    let dark = scheme == egui::Theme::Dark;
                    let prefix = if dark { "tree" } else { "tree-light" };
                    let path = root.join(format!("{prefix}-{glass}-{index}.png"));
                    cap.push(&ctx, &out, Some(&path))?;
                    if matches!(index, 4 | 7) {
                        // The moving lens is halfway across a blank gap. Previous
                        // labels, icons and counts must not travel with it.
                        let rgb = image::open(&path)?.into_rgb8();
                        let ghost = rgb.enumerate_pixels().any(|(x, y, pixel)| {
                            (18..210).contains(&x)
                                && (74..147).contains(&y)
                                && pixel
                                    .0
                                    .iter()
                                    .any(|&v| if dark { v > 155 } else { v < 112 })
                        });
                        assert!(!ghost, "stale ink in {}", path.display());
                    }
                }
                if matches!(index, 1 | 2) {
                    drift.push((actual - target).abs());
                }
                if index == 4 {
                    assert!(
                        target < actual && actual < previous,
                        "upward travel {actual}"
                    );
                }
                if index == 7 {
                    assert!(
                        target > actual && actual > previous,
                        "downward travel {actual}"
                    );
                }
                previous = actual;
            }
        }
        assert!(
            drift.iter().all(|&error| error < 0.5),
            "layout drift = {drift:?}"
        );
        Ok(())
    }

    #[test]
    fn travel_retargets_without_jumps_and_snaps_after_inactivity() {
        let mut slide = Travel::settled(0., 0);
        assert_eq!(slide.step(3., 1, 10., true), 0.);
        let x = slide.step(3., 2, 10.05, true);
        assert!(x > 0. && x < 3.);
        assert_eq!(slide.step(0., 2, 10.05, true), x);
        assert!(slide.step(0., 3, 10.10, true) < x);
        assert_eq!(slide.step(0., 4, 10.17, true), 0.);
        assert_eq!(slide.step(0., 4, 10.30, true), 0.);
        assert_eq!(slide.step(2., 5, 10.31, false), 2.);
        assert_eq!(slide.step(1., 9, 10.34, true), 1.);
    }

    #[test]
    fn segmented_control_settles_without_an_idle_repaint_loop() {
        for reduced in [false, true] {
            let ctx = egui::Context::default();
            super::super::reduce_motion(&ctx, reduced);
            let mut current = 0;
            let mut frames = 0;
            let mut peak = 0;
            for frame in 0..55 {
                if frame == 7 {
                    current = 2;
                }
                if frame == 11 {
                    current = 1;
                }
                let output = ctx.run(
                    egui::RawInput {
                        time: Some(f64::from(frame) / 60.),
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(360., 180.))),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            sidebar(ui);
                            super::super::segments(ui, &mut current, &["All", "Active", "Paused"]);
                        });
                    },
                );
                let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
                let batches = ctx.tessellate(output.shapes, output.pixels_per_point);
                peak = peak.max(batches.len());
                if frame >= 7 && delay.is_zero() {
                    frames += 1;
                }
                if frame > 35 {
                    assert!(!delay.is_zero());
                }
            }
            assert_eq!(current, 1);
            if reduced {
                assert_eq!(frames, 0);
            } else {
                assert!((8..=22).contains(&frames));
            }
            assert!(peak <= 8);
            println!("reduced={reduced}, immediate repaints={frames}, peak batches={peak}");
        }
    }

    #[test]
    fn dragging_segments_commits_only_on_release_and_cancels_outside() {
        for reduced in [true, false] {
            let ctx = egui::Context::default();
            super::super::install(&ctx);
            super::super::reduce_motion(&ctx, reduced);
            let mut selected = 0;
            let mut render = |events| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(360., 100.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            super::super::segments(ui, &mut selected, &["A", "B", "C"])
                        });
                    },
                );
                selected
            };
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            render(vec![]);
            for (x, to, old, new) in [
                (52., pos2(302., 23.), 0, 2),
                (302., pos2(50., 78.), 2, 2),
                (302., pos2(52., 23.), 2, 0),
            ] {
                let from = pos2(x, 23.);
                assert_eq!(
                    render(vec![egui::Event::PointerMoved(from), button(from, true)]),
                    old
                );
                assert_eq!(render(vec![egui::Event::PointerMoved(to)]), old);
                assert_eq!(render(vec![button(to, false)]), new);
            }
            let from = pos2(52., 23.);
            let to = pos2(302., 23.);
            assert_eq!(
                render(vec![egui::Event::PointerMoved(from), button(from, true)]),
                0
            );
            assert_eq!(
                render(vec![egui::Event::PointerMoved(to), button(to, false)]),
                2
            );
        }
    }
}

#[cfg(test)]
mod gallery;

#[cfg(test)]
mod strips;
