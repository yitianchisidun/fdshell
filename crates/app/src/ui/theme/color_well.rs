//! Shared sRGB well. Selection is synchronous, only the lens animates.
use super::{colors, glass, motion};
use crate::{
    egui::{self, Align, Color32, Context, Rect, Sense, Stroke, Ui, vec2},
    files::picker::{Pick, Selection},
    locale::localize as l,
};

use super::srgb as rgb;
pub(crate) fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}
fn parse(text: &str) -> Option<[u8; 3]> {
    let value = text.trim();
    let value = value.strip_prefix('#').unwrap_or(value);
    if !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(value, 16).ok()?;
    match value.len() {
        3 => Some([
            ((n >> 8) * 17) as u8,
            (((n >> 4) & 15) * 17) as u8,
            ((n & 15) * 17) as u8,
        ]),
        6 => Some([(n >> 16) as u8, (n >> 8) as u8, n as u8]),
        _ => None,
    }
}
pub(crate) fn well(ui: &mut Ui, color: Color32, label: &str, active: bool) -> bool {
    let (r, hit) = ui.allocate_exact_size(vec2(34., 34.), Sense::click());
    let t = motion(ui, hit.id, active || hit.hovered() || hit.has_focus());
    let p = ui.painter();
    let ring = 12. + t;
    if active {
        p.circle_stroke(r.center(), 16., Stroke::new(1.5_f32, colors(ui).primary));
    }
    for i in 0..48 {
        let at = |n: usize| {
            r.center() + egui::Vec2::angled(std::f32::consts::TAU * n as f32 / 48.) * ring
        };
        p.line_segment(
            [at(i), at(i + 1)],
            Stroke::new(3.2_f32, rgb(hsb(i as f32 / 48., 0.92, 1.))),
        );
    }
    p.circle_filled(r.center(), ring - 3.5, color);
    hit.on_hover_text(label)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}
/// The value is sampled at the finger, never at a lagging animation position.
pub(crate) fn slider(ui: &mut Ui, label: &str, value: &mut u8) {
    percentage(ui, label, value, false);
}
pub(crate) fn zoom(ui: &mut Ui, value: &mut u8) {
    percentage(ui, l("缩放"), value, true);
}
fn percentage(ui: &mut Ui, label: &str, value: &mut u8, zoom: bool) {
    let max = 100;
    *value = (*value).min(max);
    // Reserve the whole row. Paint and hit-test independently, so changing
    // numbers, raising the lens, or switching language never moves the rail.
    let (row, slot) = ui.allocate_exact_size(vec2(ui.available_width(), 32.), Sense::hover());
    let label_w = (row.width() * 0.23).clamp(72., 94.);
    let area = Rect::from_min_max(row.min + vec2(label_w, 0.), row.max - vec2(50., 0.));
    let mut hit = ui.interact(area, slot.id.with("level"), Sense::click_and_drag());
    let rail = area.shrink2(vec2(10., 0.));
    let before = *value;
    let id = hit.id.with("contact");
    let glass = glass::enabled(ui.ctx());
    let prior = ui.data(|data| data.get_temp::<LevelDrag>(id));
    let mut drag = prior.unwrap_or_default();
    if let Some(pos) = hit.interact_pointer_pos() {
        // Preserve the point grabbed on the thumb. A track click, on
        // the other hand, seeks immediately even without a drag.
        if !drag.contact.down || ui.input(|i| i.pointer.primary_pressed()) {
            let center = rail.left() + rail.width() * f32::from(before) / f32::from(max);
            let dx = pos.x - center;
            drag.grab = if dx.abs() <= 9. { dx } else { 0. };
        }
        *value = (((pos.x - drag.grab - rail.left()) / rail.width().max(1.)).clamp(0., 1.)
            * f32::from(max))
        .round() as u8;
        hit.request_focus();
    }
    let (t, stretch) = if glass {
        let stretch = drag.contact.update(ui, &hit, false).x.abs();
        (drag.contact.lift, stretch)
    } else {
        drag.contact.down = hit.is_pointer_button_down_on();
        (0., 0.)
    };
    if drag.contact.down || t > 0. {
        ui.data_mut(|data| data.insert_temp(id, drag));
    } else if prior.is_some() {
        ui.data_mut(|data| data.remove::<LevelDrag>(id));
    }
    if hit.has_focus() {
        ui.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::Home) {
                *value = 0;
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::End) {
                *value = max;
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
                *value = value.saturating_sub(1)
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) {
                *value = value.saturating_add(1).min(max)
            }
        });
    }
    if before != *value {
        hit.mark_changed();
    }
    let p = ui.painter();
    let c = colors(ui);
    let font = FontId::proportional(super::BODY);
    p.text(
        row.left_center(),
        Align2::LEFT_CENTER,
        label,
        font.clone(),
        c.ink,
    );
    let f = *value as f32 / max as f32;
    let center = rail.left_center() + vec2(rail.width() * f, 0.);
    // Scale the macOS 2x reference (48 by 40, 12-pixel track) to our
    // compact desktop row. Only the moving lens changes shape.
    let scale = ui.ctx().pixels_per_point();
    let thickness = (4.5 * scale).round() / scale;
    let track = Rect::from_center_size(rail.center(), vec2(rail.width() + thickness, thickness));
    let muted = if ui.visuals().dark_mode {
        Color32::from_white_alpha(45)
    } else {
        Color32::from_black_alpha(22)
    };
    p.rect_filled(track, thickness * 0.5, muted);
    if f > 0. {
        let mut fill = track;
        fill.max.x = center.x + thickness * 0.5;
        p.rect_filled(fill, thickness * 0.5, c.primary);
    }
    let size = vec2(18., 15.) + vec2(11. + 5. * stretch, 7. - stretch) * t;
    let knob_rect = Rect::from_center_size(center, size);
    let radius = size.y * 0.5;
    let shadow = egui::epaint::Shadow {
        offset: [0, (1. + 2. * t) as i8],
        blur: (4. + 5. * t) as u8,
        spread: 0,
        color: Color32::from_black_alpha(47),
    };
    p.add(shadow.as_shape(knob_rect, radius));
    glass::thumb(ui, knob_rect, radius, Color32::WHITE, t);
    if hit.has_focus() && super::keyboard_focus(ui) {
        p.rect_stroke(
            knob_rect.expand(3.),
            14.,
            Stroke::new(2_f32, c.primary),
            egui::StrokeKind::Outside,
        );
    }

    hit.widget_info(|| egui::WidgetInfo::slider(hit.enabled(), *value as f64, label));
    hit.on_hover_cursor(egui::CursorIcon::PointingHand);
    let amount = if zoom {
        100 + 3 * u16::from(*value)
    } else {
        u16::from(*value)
    };
    p.text(
        row.right_center(),
        Align2::RIGHT_CENTER,
        format!("{amount}%"),
        font,
        c.ink,
    );
}

use egui::{Align2, FontId, Pos2, TextureHandle, Vec2, pos2};
use tokio::sync::oneshot::{self, error::TryRecvError};

type Color = [u8; 3];
const DEFAULTS: [Color; 6] = [
    [227, 77, 57],
    [36, 116, 217],
    [39, 132, 88],
    [242, 164, 19],
    [32, 33, 37],
    [255; 3],
];
fn hsb(h: f32, s: f32, v: f32) -> Color {
    egui::ecolor::Hsva::new(h, s, v, 1.)
        .to_rgb()
        .map(|x| (255. * x).round() as u8)
}
fn brightness([r, g, b]: Color) -> f32 {
    (54. * r as f32 + 183. * g as f32 + 19. * b as f32) / 65280.
}
fn contrast(color: Color) -> Color32 {
    if brightness(color) > 0.56 {
        rgb([18, 24, 32])
    } else {
        Color32::WHITE
    }
}
fn smooth(t: f32) -> f32 {
    let x = t.clamp(0., 1.);
    x * x * (3. - 2. * x)
}
// Contact stretch is visual only. The pointer is always sampled in logical coordinates.
#[derive(Clone, Copy, Default)]
struct LevelDrag {
    contact: Contact,
    grab: f32,
}
#[derive(Clone, Copy, Default)]
struct Contact {
    down: bool,
    start: f64,
    from: f32,
    lift: f32,
    travel: f64,
    velocity: Vec2,
    last: Pos2,
}
impl Contact {
    fn update(&mut self, ui: &Ui, hit: &egui::Response, vertical: bool) -> Vec2 {
        let now = ui.input(|i| i.time);
        let down = hit.is_pointer_button_down_on();
        if down != self.down {
            self.from = self.lift;
            self.down = down;
            self.start = now;
            if down {
                self.velocity = Vec2::ZERO;
                self.travel = now;
                self.last = hit.interact_pointer_pos().unwrap_or_default();
            }
        }
        if !super::motion_enabled(ui) {
            self.lift = if down { 1. } else { 0. };
            return Vec2::ZERO;
        }
        if down
            && let Some(p) = hit.interact_pointer_pos()
            && p != self.last
        {
            let d = (p - self.last) / (((now - self.travel) * 1000.) as f32).max(7.);
            let target = vec2(d.x.tanh(), if vertical { d.y.tanh() } else { 0. });
            // Smooth the optical stretch, never the position or sampled value.
            let blend = 1. - (-((now - self.travel) as f32) / 0.032).exp();
            self.velocity += (target - self.velocity) * blend;
            self.last = p;
            self.travel = now;
        }
        let t = (((now - self.start) as f32) / if down { 0.118 } else { 0.205 }).clamp(0., 1.);
        self.lift = if down {
            1. - (1. - self.from) * (1. - t).powi(3)
        } else {
            self.from * (1. - smooth(t)) * (1. - 0.23 * (std::f32::consts::TAU * t).sin())
        };
        let drift = 1. - smooth((now - self.travel) as f32 / 0.120);
        if (t < 1. && (down || self.from > 0.))
            || (drift > 0. && self.velocity != Vec2::ZERO && self.lift > 0.)
        {
            ui.ctx().request_repaint();
        }
        self.velocity * drift
    }
}
#[derive(Clone, Copy)]
struct Panel {
    origin: Pos2,
    k: f32,
}
impl Panel {
    fn at(self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y) * self.k
    }
    fn rect(self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.at(x, y), vec2(w, h) * self.k)
    }
    fn label(self, ui: &Ui, r: Rect, text: &str, size: f32, ink: Color32) {
        let mut size = size * self.k;
        let p = ui.painter_at(r);
        let font = FontId::proportional(size);
        let galley = p.layout_no_wrap(text.to_string(), font, ink);
        if galley.size().x <= r.width() - 4. * self.k {
            p.galley(r.center() - galley.size() * 0.5, galley, ink);
            return;
        }
        size *= ((r.width() - 4. * self.k) / galley.size().x).max(0.65);
        p.text(
            r.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(size),
            ink,
        );
    }
    fn button(self, ui: &Ui, r: Rect, name: &str, style: Action, enabled: bool) -> bool {
        let c = colors(ui);
        let primary = matches!(style, Action::Done);
        let hit = ui.interact(
            r,
            ui.id().with(name),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name));
        let active = hit.is_pointer_button_down_on() && enabled;
        let hover = motion(
            ui,
            hit.id.with("hover"),
            enabled && (hit.hovered() || hit.has_focus()),
        );
        let press = motion(ui, hit.id.with("press"), active);
        let r = r.shrink(self.k * press);
        let color = if primary {
            c.heading
        } else {
            c.ink.gamma_multiply(if matches!(style, Action::Reset) {
                0.13 * hover
            } else {
                0.10 + 0.08 * hover
            })
        };
        let ink = if primary {
            c.bg
        } else if matches!(style, Action::Reset) {
            c.muted
        } else {
            c.ink
        };
        let opacity = if enabled { 1. } else { 0.38 };
        let radius = r.height() * 0.5;
        glass::thumb(ui, r, radius, color.gamma_multiply(opacity), press * 0.7);
        if hit.has_focus() && super::keyboard_focus(ui) {
            ui.painter().rect_stroke(
                r.expand(1.),
                radius,
                Stroke::new(2_f32, c.primary),
                egui::StrokeKind::Outside,
            );
        }
        self.label(ui, r, name, 13., ink.gamma_multiply(opacity));
        enabled
            && hit
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
    }
    fn cursor(self, ui: &Ui, p: Pos2, lift: f32, v: Vec2, pad: bool, light: bool) {
        let glass = glass::enabled(ui.ctx());
        let t = if glass { lift } else { 0. };
        let r = if pad { 5.1 } else { 7.6 };
        let base = Vec2::splat(r * 2.);
        let raised = if pad {
            Vec2::splat(32.)
        } else {
            vec2(39., 24.)
        };
        let size = (base + (raised - base + v.abs() * 4.) * t) * self.k;
        let rect = Rect::from_center_size(p, size);
        let radius = size.y * 0.5;
        let painter = ui.painter();
        let shadow = egui::epaint::Shadow {
            offset: [0, (1. + 2. * t) as i8],
            blur: (3. + 7. * t) as u8,
            spread: 0,
            color: Color32::from_black_alpha(60),
        };
        painter.add(shadow.as_shape(rect, radius));
        if t > 0.01 {
            glass::thumb(ui, rect, radius, Color32::WHITE, t);
        }
        // The resting white annulus opens into one clear lens. A second
        // solid ring over the raised thumb hides the hue being inspected.
        let rim = if pad { 1. - t * 0.56 } else { 1. - t };
        if rim > 0.01 {
            painter.circle_stroke(
                p,
                r * self.k,
                Stroke::new(2.1 * self.k, Color32::WHITE.gamma_multiply(rim)),
            );
        }
        if light {
            painter.circle_stroke(
                p,
                (r - 1.5) * self.k,
                Stroke::new(self.k, Color32::from_black_alpha(95).gamma_multiply(rim)),
            );
        }
    }
}
enum Action {
    Reset,
    Secondary,
    Done,
}
const UV: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
fn texture(ctx: &Context, name: &str, data: egui::ColorImage) -> TextureHandle {
    ctx.load_texture(name, data, egui::TextureOptions::LINEAR)
}
fn picture(ui: &Ui, rect: Rect, round: f32, tex: &TextureHandle) {
    ui.painter().add(
        egui::epaint::RectShape::filled(rect, round, Color32::WHITE).with_texture(tex.id(), UV),
    );
}

// Use a colored mesh for the two optical surfaces. The glass pass can sample
// vertex colors but deliberately excludes arbitrary application textures.
#[derive(Default)]
struct Gradient(Option<(Rect, Option<f32>, egui::Shape)>);
impl Gradient {
    fn paint(&mut self, ui: &Ui, rect: Rect, r: f32, hue: Option<f32>) {
        if let Some((area, h, mesh)) = &self.0
            && *area == rect
            && *h == hue
        {
            ui.painter().add(mesh.clone());
            return;
        }
        let (cols, rows) = if hue.is_some() { (16, 18) } else { (60, 1) };
        let mut mesh = egui::Mesh::default();
        let steps = 8;
        let stride = cols + 1;
        let mut index = 0;
        let mut outline = Vec::new();
        let mut right = Vec::new();
        for row in 0..=rows + 2 * steps {
            let (inset, y) = if row < steps || row > rows + steps {
                let top = row < steps;
                let a = std::f32::consts::FRAC_PI_2
                    * if top { row } else { rows + steps * 2 - row } as f32
                    / steps as f32;
                let dy = r * (1. - a.cos());
                (
                    r * (1. - a.sin()),
                    if top { dy } else { rect.height() - dy },
                )
            } else {
                (
                    0.,
                    r + (rect.height() - 2. * r) * (row - steps) as f32 / rows as f32,
                )
            };
            for col in 0..=cols {
                let x = inset + (rect.width() - 2. * inset) * col as f32 / cols as f32;
                let u = x / rect.width();
                let v = y / rect.height();
                let c = rgb(if let Some(h) = hue {
                    hsb(h, u, 1. - v)
                } else {
                    hsb(
                        ((x - r) / (rect.width() - 2. * r)).clamp(0., 1.),
                        0.94,
                        0.99,
                    )
                });
                let p = rect.min + vec2(x, y);
                mesh.colored_vertex(p, c);
                if col == 0 {
                    outline.push(index);
                }
                if col == cols {
                    right.push(index);
                }
                if row > 0 && col > 0 {
                    mesh.add_triangle(index - stride - 1, index - stride, index);
                    mesh.add_triangle(index - stride - 1, index, index - 1);
                }
                index += 1;
            }
        }
        // The thin perimeter follows physical pixels on fractional DPI displays.
        outline.extend((index - cols)..index - 1);
        outline.extend(right.into_iter().rev());
        outline.extend((1..cols).rev());
        for (i, &a) in outline.iter().enumerate() {
            let pos = mesh.vertices[a as usize].pos;
            let dir = pos - rect.shrink(r).clamp(pos);
            mesh.colored_vertex(
                pos + dir.normalized() / ui.ctx().pixels_per_point(),
                Color32::TRANSPARENT,
            );
            let next = (i + 1) % outline.len();
            let b = outline[next];
            mesh.add_triangle(a, b, index + i as u32);
            mesh.add_triangle(index + i as u32, b, index + next as u32);
        }
        let shape = egui::Shape::mesh(mesh);
        ui.painter().add(shape.clone());
        self.0 = Some((rect, hue, shape));
    }
}
#[derive(Default)]
struct Sample {
    file: Option<Selection>,
    decode: Option<oneshot::Receiver<Option<egui::ColorImage>>>,
    image: Option<(egui::ColorImage, TextureHandle)>,
    error: bool,
}
impl Sample {
    fn poll(&mut self, ctx: &Context) {
        if let Some(file) = &mut self.file {
            let result = file.try_recv();
            if matches!(result, Err(TryRecvError::Empty)) {
                return;
            }
            self.file = None;
            match result {
                Ok(None) => return,
                Ok(Some(paths)) if !paths.is_empty() => {
                    let (tx, rx) = oneshot::channel();
                    let wake = ctx.clone();
                    let side = ctx.input(|i| i.max_texture_side);
                    self.decode = Some(rx);
                    self.error = std::thread::Builder::new()
                        .name("sample-picture".into())
                        .spawn(move || {
                            if tx
                                .send(
                                    crate::raster::wallpaper(&paths[0], side)
                                        .map(crate::raster::pixels),
                                )
                                .is_ok()
                            {
                                wake.request_repaint();
                            }
                        })
                        .is_err();
                }
                _ => self.error = true,
            }
        }
        if let Some(rx) = &mut self.decode {
            let result = rx.try_recv();
            if matches!(result, Err(TryRecvError::Empty)) {
                return;
            }
            self.decode = None;
            self.image = result.ok().flatten().map(|data| {
                let tex = texture(ctx, "color-source", data.clone());
                (data, tex)
            });
            self.error = self.image.is_none();
        }
    }
}
pub(crate) struct Picker {
    pub color: Color,
    pub odd: bool,
    pub swatches: [Color; 6],
    anchor: Option<Rect>,
    index: usize,
    h: f32,
    s: f32,
    v: f32,
    text: String,
    pad: Contact,
    hue: Contact,
    wells: Contact,
    prior: usize,
    field: Gradient,
    spectrum: Gradient,
    sample: Sample,
    copied: Option<(&'static str, f64)>,
}
impl Picker {
    pub fn new(
        color: Color,
        odd: bool,
        swatches: Option<[Color; 6]>,
        anchor: Option<Rect>,
    ) -> Self {
        let swatches = swatches.unwrap_or(DEFAULTS);
        let index = swatches.iter().position(|c| *c == color).unwrap_or(1);
        let mut p = Self {
            color,
            odd,
            index,
            swatches,
            anchor,
            h: 0.6,
            s: 0.,
            v: 0.,
            text: String::new(),
            pad: Contact::default(),
            hue: Contact::default(),
            wells: Contact::default(),
            prior: index,
            field: Default::default(),
            spectrum: Default::default(),
            sample: Sample::default(),
            copied: None,
        };
        p.set(color);
        p
    }
    fn read(&mut self, c: Color) {
        let hsv = egui::ecolor::Hsva::from_rgb(c.map(|x| x as f32 / 255.));
        if hsv.s > 0. {
            self.h = hsv.h;
        }
        self.s = hsv.s;
        self.v = hsv.v;
        self.color = c;
        self.swatches[self.index] = c;
    }
    fn set(&mut self, c: Color) {
        self.read(c);
        self.text = hex(c);
    }
    fn update(&mut self) {
        let next = hsb(self.h, self.s, self.v);
        if self.color == next {
            return;
        }
        self.color = next;
        self.swatches[self.index] = self.color;
        self.text = hex(self.color);
    }
    // Resolve the captured pointer before the terminal and the parent settings
    // view paint. egui already has the previous hit rectangles at frame start.
    pub(crate) fn sync_drag(&mut self, ctx: &Context) {
        let pointer = |id: &str| {
            let hit = ctx.read_response(egui::Id::new(id))?;
            Some((hit.rect, hit.interact_pointer_pos()?))
        };
        if let Some((r, p)) = pointer("stripe-swatches") {
            let i = ((p.x - r.left()) * 6. / r.width()).clamp(0., 5.) as usize;
            if i != self.index && self.wells.down {
                self.index = i;
                self.set(self.swatches[i]);
            }
        } else if let Some((r, p)) = pointer("stripe-hue") {
            self.hue_at(r, p);
        } else if self.sample.image.is_none()
            && let Some((r, p)) = pointer("stripe-hsb-plane")
        {
            let at = ((p - r.min) / (r.size() - Vec2::splat(r.width() / 292.)))
                .clamp(Vec2::ZERO, Vec2::splat(1.));
            self.s = at.x;
            self.v = 1. - at.y;
            self.update();
        }
    }
    fn hue_at(&mut self, r: Rect, p: Pos2) {
        let padding = r.width() * (6.5 / 292.);
        let h = ((p.x - r.left() - padding) / (r.width() - 2. * padding)).clamp(0., 1.);
        if self.h != h {
            self.h = h;
            self.update();
        }
    }
    fn strip(&mut self, ui: &Ui, b: Panel) {
        let c = colors(ui);
        b.label(
            ui,
            b.rect(10., 6., 54., 36.),
            l(if self.odd { "单数行" } else { "双数行" }),
            14.,
            c.heading,
        );
        let hit = ui.interact(
            b.rect(66., 5., 192., 38.),
            egui::Id::new("stripe-swatches"),
            Sense::click_and_drag(),
        );
        if !self.wells.down && hit.is_pointer_button_down_on() {
            self.prior = self.index;
        }
        self.wells.update(ui, &hit, false);
        let mut x = 82. + 32. * self.index as f32;
        let mut next = self.index;
        if let Some(p) = hit.interact_pointer_pos() {
            hit.request_focus();
            x = ((p.x - b.origin.x) / b.k).clamp(82., 242.);
            next = ((x - 82.) / 32.).round() as usize;
        } else if hit.has_focus() {
            next = (next as i32 + arrows(ui).x as i32).clamp(0, 5) as usize;
        }
        if next != self.index {
            self.index = next;
            self.set(self.swatches[next]);
        }
        if b.button(
            ui,
            b.rect(260., 10., 54., 28.),
            l("还原"),
            Action::Reset,
            true,
        ) {
            self.set(DEFAULTS[self.index]);
        }
        let check = if self.wells.down {
            self.prior
        } else {
            self.index
        };
        for (i, &color) in self.swatches.iter().enumerate() {
            let pos = b.at(82. + 32. * i as f32, 24.);
            let hot = hit.hover_pos().is_some_and(|p| p.distance(pos) < 15. * b.k);
            let r = if i == check {
                11.
            } else if hot {
                10.
            } else {
                9.
            } * b.k;
            ui.painter()
                .circle(pos, r, rgb(color), Stroke::new(b.k, c.line));
        }
        let t = self.wells.lift;
        if t > 0.01 && glass::enabled(ui.ctx()) {
            let center = if self.wells.down {
                x
            } else {
                x + ((self.wells.last.x - b.origin.x) / b.k - x).clamp(-16., 16.) * t
            };
            glass::thumb(
                ui,
                Rect::from_center_size(b.at(center, 24.), vec2(26. + 10. * t, 25. + 6. * t) * b.k),
                (12.5 + 3. * t) * b.k,
                Color32::WHITE,
                t,
            );
        }
        if (hit.has_focus() && super::keyboard_focus(ui))
            || (self.wells.down && !glass::enabled(ui.ctx()))
        {
            ui.painter()
                .circle_stroke(b.at(x, 24.), 13. * b.k, Stroke::new(1.5 * b.k, c.primary));
        }
        let p = b.at(82. + 32. * check as f32, 24.);
        ui.painter().add(egui::Shape::line(
            vec![
                p + vec2(-4., 0.) * b.k,
                p + vec2(-1., 3.) * b.k,
                p + vec2(5., -3.) * b.k,
            ],
            Stroke::new(2.2 * b.k, contrast(self.swatches[check])),
        ));
        hit.on_hover_cursor(egui::CursorIcon::PointingHand);
    }

    fn plane(&mut self, ui: &Ui, b: Panel) {
        let area = b.rect(16., 50., 292., 190.);
        let hue = b.rect(16., 274., 292., 13.);
        let sample = self.sample.image.as_ref().map(|(data, _)| {
            let size = data.source_size;
            Rect::from_center_size(area.center(), size * (area.size() / size).min_elem())
        });
        let field = sample.unwrap_or(area);
        let pad = ui.interact(
            field,
            egui::Id::new("stripe-hsb-plane"),
            Sense::click_and_drag(),
        );
        let slider = ui.interact(
            hue.expand2(vec2(0., 7.) * b.k),
            egui::Id::new("stripe-hue"),
            Sense::click_and_drag(),
        );
        let dp = self.pad.update(ui, &pad, true);
        let dh = self.hue.update(ui, &slider, false);
        let mut mark = None;
        if let Some(p) = pad.interact_pointer_pos() {
            pad.request_focus();
            let at = ((p - field.min) / (field.size() - Vec2::splat(b.k)).max(Vec2::splat(0.01)))
                .clamp(Vec2::ZERO, Vec2::splat(1.));
            if let Some((image, _)) = &self.sample.image {
                let xy = (image.source_size - Vec2::splat(1.)) * at;
                let color =
                    image[(xy.x.round() as usize, xy.y.round() as usize)].to_srgba_unmultiplied();
                self.set([color[0], color[1], color[2]]);
                mark = Some(field.clamp(p));
                if pad.clicked() || pad.drag_stopped() {
                    self.sample.image = None;
                }
            } else {
                self.s = at.x;
                self.v = 1. - at.y;
                self.update();
            }
        } else if pad.has_focus() && sample.is_none() {
            let step = arrows(ui);
            if step != Vec2::ZERO {
                self.s = (self.s + step.x * 0.01).clamp(0., 1.);
                self.v = (self.v - step.y * 0.01).clamp(0., 1.);
                self.update();
            }
        }
        if let Some(p) = slider.interact_pointer_pos() {
            slider.request_focus();
            self.hue_at(hue, p);
        } else if slider.has_focus() {
            let step = arrows(ui);
            if step != Vec2::ZERO {
                self.h = (self.h + (step.x - step.y) / 360.).clamp(0., 1.);
                self.update();
            }
        }
        let p = ui.painter();
        for (hit, rect, round) in [(&pad, field, 17.), (&slider, hue, 7.)] {
            if hit.has_focus() && super::keyboard_focus(ui) {
                p.rect_stroke(
                    rect.expand(2.),
                    round * b.k,
                    Stroke::new(1.5 * b.k, colors(ui).primary),
                    egui::StrokeKind::Outside,
                );
            }
        }
        pad.on_hover_cursor(egui::CursorIcon::Crosshair);
        slider.on_hover_cursor(egui::CursorIcon::PointingHand);
        self.spectrum.paint(ui, hue, 6.5 * b.k, None);
        if let Some((_, image)) = &self.sample.image {
            p.rect_filled(area, 17. * b.k, colors(ui).segment_bed);
            picture(ui, field, 0., image);
            if let Some(pos) = mark {
                b.cursor(ui, pos, self.pad.lift, dp, true, true);
            }
        } else {
            self.field.paint(ui, area, 17. * b.k, Some(self.h));
            let point = b.at(16. + 291. * self.s, 50. + 189. * (1. - self.v));
            // Batch each row; the renderer can skip untouched rows during
            // lens replay without locking the paint list for every dot.
            let mut rows = Vec::with_capacity(15);
            for j in 0..15 {
                let mut dots = Vec::with_capacity(23);
                for i in 0..23 {
                    let mut q = b.at(24. + 12.5 * i as f32, 57.5 + 12.5 * j as f32);
                    let delta = (point - q) / b.k;
                    let axis = 1. - smooth(delta.abs().min_elem() / 10.5);
                    let pull = self.pad.lift * (1. - delta.length_sq() / 3800.).max(0.).powi(2);
                    q += (delta * 0.24 - dp * 3.) * (b.k * pull);
                    let loc = (q - area.min) / area.size();
                    let lum = brightness(hsb(self.h, loc.x, 1. - loc.y));
                    let tone =
                        Color32::WHITE.lerp_to_gamma(rgb([18, 24, 32]), smooth((lum - 0.6) / 0.22));
                    dots.push(egui::Shape::circle_filled(
                        q,
                        (0.88 + 1.03 * axis + 0.74 * pull) * b.k,
                        tone.gamma_multiply((0.35 + axis * 0.63 + pull * 0.19).min(1.)),
                    ));
                }
                rows.push(egui::Shape::Vec(dots));
            }
            p.extend(rows);
            b.cursor(
                ui,
                point,
                self.pad.lift,
                dp,
                true,
                self.v > 0.77 && brightness(self.color) > 0.64,
            );
        }
        b.cursor(
            ui,
            b.at(22.5 + 279. * self.h, 280.5),
            self.hue.lift,
            dh,
            false,
            false,
        );
        let values = [
            (l("色相"), format!("{:.0}°", self.h * 360.)),
            (l("饱和度"), format!("{:.0}%", self.s * 100.)),
            (l("明度"), format!("{:.0}%", self.v * 100.)),
        ];
        for (i, (label, n)) in values.iter().enumerate() {
            let x = 12. + 100. * i as f32;
            b.label(ui, b.rect(x, 242., 55., 28.), label, 12., colors(ui).muted);
            b.label(
                ui,
                b.rect(x + 52., 242., 43., 28.),
                n,
                13.,
                colors(ui).heading,
            );
        }
    }
    fn controls(&mut self, ui: &mut Ui, b: Panel) -> Option<bool> {
        let r = b.rect(16., 302., 107., 34.);
        let c = colors(ui);
        ui.painter().rect_filled(r, 11. * b.k, rgb(self.color));
        let edit = ui.put(
            r,
            super::line_edit(&mut self.text)
                .font(FontId::monospace(14. * b.k))
                .margin(egui::Margin::ZERO)
                .frame(false)
                .char_limit(8)
                .horizontal_align(Align::Center)
                .text_color(contrast(self.color)),
        );
        if edit.changed()
            && let Some(val) = parse(&self.text)
        {
            self.read(val);
        }
        let valid = parse(&self.text).is_some();
        if edit.lost_focus() && valid {
            self.text = hex(self.color);
        }
        let border = if !valid {
            c.failure
        } else if edit.has_focus() {
            c.primary
        } else {
            c.ink.gamma_multiply(0.38)
        };
        ui.painter().rect_stroke(
            r,
            11. * b.k,
            Stroke::new(b.k, border),
            egui::StrokeKind::Inside,
        );
        let now = ui.input(|i| i.time);
        for (name, x, w) in [("复制 HEX", 128., 85.), ("复制 RGB", 218., 90.)] {
            if b.button(
                ui,
                b.rect(x, 302., w, 34.),
                l(name),
                Action::Secondary,
                valid,
            ) {
                let [r, g, b] = self.color;
                ui.ctx().copy_text(if x < 200. {
                    hex(self.color)
                } else {
                    format!("rgb({r}, {g}, {b})")
                });
                self.copied = Some(("已复制", now + 1.2));
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(1210));
            }
        }
        let status = if !valid {
            Some(("请输入 3 或 6 位十六进制色值", c.failure))
        } else if self.sample.error {
            Some(("无法读取壁纸，请重新选择本地图片。", c.failure))
        } else if self.sample.image.is_some() {
            Some(("点击图片取色", c.ink))
        } else {
            self.copied
                .filter(|(_, until)| now < *until)
                .map(|(name, _)| (name, c.muted))
        };
        if let Some((name, ink)) = status {
            b.label(ui, b.rect(14., 337., 296., 18.), l(name), 11., ink);
        }
        let sampling = self.sample.image.is_some();
        if b.button(
            ui,
            b.rect(16., 356., 103., 32.),
            l(if sampling {
                "返回调色盘"
            } else {
                "从截图取色"
            }),
            Action::Secondary,
            self.sample.file.is_none() && self.sample.decode.is_none(),
        ) {
            if sampling {
                self.sample.image = None;
            } else {
                self.sample.error = false;
                match Pick::Wallpaper.open(ui.ctx().clone()) {
                    Ok(rx) => self.sample.file = Some(rx),
                    Err(_) => self.sample.error = true,
                }
            }
        }
        if b.button(
            ui,
            b.rect(138., 356., 78., 32.),
            l("取消"),
            Action::Secondary,
            true,
        ) {
            return Some(false);
        }
        if b.button(
            ui,
            b.rect(222., 356., 86., 32.),
            l("完成"),
            Action::Done,
            valid,
        ) {
            return Some(true);
        }
        None
    }
    pub(crate) fn show(&mut self, ctx: &Context) -> Option<bool> {
        let before = self.color;
        self.sample.poll(ctx);
        let id = egui::Id::new("sRGB-color-well");
        let screen = ctx.content_rect().shrink(8.);
        let k = (screen.size() / vec2(324., 400.))
            .min_elem()
            .clamp(0.55, 1.);
        let size = vec2(324., 400.) * k;
        let mut frame = super::popup_frame(&ctx.style()).inner_margin(0);
        if glass::enabled(ctx) {
            frame = frame
                .corner_radius(glass::WELL_RADIUS)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 6],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(if ctx.style().visuals.dark_mode {
                        95
                    } else {
                        43
                    }),
                });
        }
        let mut modal = super::dialog(ctx, id)
            .frame(frame)
            .backdrop_color(Color32::TRANSPARENT);
        if let Some(r) = self.anchor {
            let x = if r.left() - screen.left() > size.x + 10. {
                r.left() - size.x - 10.
            } else {
                r.right() + 10.
            };
            let pos = pos2(x, r.center().y - size.y * 0.5)
                .min(screen.max - size)
                .max(screen.min);
            modal = modal.area(
                egui::Area::new(id)
                    .order(egui::Order::Foreground)
                    .fixed_pos(pos)
                    .interactable(true),
            );
        }
        let dialog = modal.show(ctx, |ui| {
            let (area, _) = ui.allocate_exact_size(size, Sense::hover());
            let b = Panel {
                origin: area.min,
                k,
            };
            self.strip(ui, b);
            self.plane(ui, b);
            self.controls(ui, b)
        });
        if before != self.color {
            ctx.request_repaint();
        }
        if dialog.should_close() {
            Some(false)
        } else {
            dialog.inner
        }
    }
}
pub(super) fn arrows(ui: &Ui) -> Vec2 {
    ui.input_mut(|i| {
        let mut take = |key| i.consume_key(egui::Modifiers::NONE, key) as u8 as f32;
        vec2(
            take(egui::Key::ArrowRight) - take(egui::Key::ArrowLeft),
            take(egui::Key::ArrowDown) - take(egui::Key::ArrowUp),
        )
    })
}
#[test]
fn reading_palette_colors_roundtrip() {
    assert_eq!(parse("##AAA"), None);
    assert_eq!(parse(" #09f "), Some([0, 153, 255]));
    assert_eq!(parse("1234567"), None);
    assert_eq!(parse("香蕉"), None);
    for color in DEFAULTS {
        let mut p = Picker::new(color, false, None, None);
        assert_eq!(parse(&hex(color)), Some(color));
        p.update();
        assert_eq!(p.color, color);
    }
    let p = Picker::new([32, 33, 37], false, None, None);
    assert_eq!(
        [
            (p.h * 360.).round(),
            (p.s * 100.).round(),
            (p.v * 100.).round()
        ],
        [228., 14., 15.]
    );
}

#[test]
fn reading_slider_tracks_grab_and_releases() {
    for liquid in [true, false] {
        let ctx = crate::ui::ops_lab::scene();
        glass::set_enabled(&ctx, liquid);
        let mut value = 50;
        let mut render = |events: Vec<egui::Event>| {
            let mut row = Rect::NOTHING;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(346., 132.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let origin = ui.cursor().min;
                    row = Rect::from_min_size(origin, vec2(ui.available_width(), 32.));
                    slider(ui, "Opacity", &mut value);
                });
            });
            (row, value)
        };
        let (row, _) = render(vec![]);
        let start = row.left() + (row.width() * 0.23).clamp(72., 94.) + 10.;
        let end = row.right() - 60.;
        let at = |part: f32, dx: f32| pos2(start + (end - start) * part + dx, row.center().y);
        let event = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let p = at(0.5, 7.);
        render(vec![egui::Event::PointerMoved(p)]);
        assert_eq!(render(vec![event(p, true)]).1, 50);
        assert_eq!(render(vec![egui::Event::PointerMoved(at(0.75, 7.))]).1, 75);
        assert_eq!(render(vec![event(at(0.75, 7.), false)]).1, 75);
        assert_eq!(render(vec![]).1, 75);
        let p = at(0.2, 0.);
        render(vec![egui::Event::PointerMoved(p)]);
        assert_eq!(render(vec![event(p, true)]).1, 20);
        assert_eq!(render(vec![egui::Event::PointerMoved(at(1., 30.))]).1, 100);
        assert_eq!(render(vec![event(at(1., 30.), false)]).1, 100);
    }
}
