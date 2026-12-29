//! Live underlay for heonny/egui-glass's MIT optical shader (see glass.wgsl).
//! This port replays only paint jobs below a lens. It never runs the UI twice,
//! reads pixels back to the host or captures a different window.
use super::{MODAL_RADIUS, POPUP_RADIUS, palette};
use crate::egui::{self, Color32, Rect, Shape, TextureId, vec2};
use eframe::egui_wgpu::{Callback, CallbackResources, CallbackTrait, Renderer, ScreenDescriptor};
use egui::epaint::{ClippedShape, PaintCallbackInfo, tessellator::Tessellator};

mod ink;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
type SharedRenderer = egui::epaint::mutex::RwLock<Renderer>;

const ENABLED: &str = "fdshell.glass.enabled";

pub fn enabled(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::new(ENABLED)).unwrap_or(false))
}

pub fn set_enabled(ctx: &egui::Context, active: bool) {
    if active != enabled(ctx) {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(ENABLED), active));
        ctx.request_repaint();
    }
}

/// A quiet subdivision within a sheet, never another refracting layer.
/// Used for sidebars, code samples and segmented tracks.
pub fn inset(ui: &egui::Ui) -> Color32 {
    let p = super::colors(ui);
    if enabled(ui.ctx()) {
        if ui.visuals().dark_mode {
            Color32::from_white_alpha(14)
        } else {
            Color32::from_black_alpha(9)
        }
    } else {
        p.side
    }
}

/// Mark only an active thumb. The second element doubles as its flat fallback.
pub fn thumb(ui: &egui::Ui, r: Rect, radius: f32, color: Color32, strength: f32) {
    ui.painter().add(face(ui, r, radius, color, strength));
}

pub(in crate::ui) fn face(
    ui: &egui::Ui,
    r: Rect,
    radius: f32,
    color: Color32,
    strength: f32,
) -> Shape {
    if strength > 0.01 && enabled(ui.ctx()) {
        let fallback = Shape::rect_filled(r, radius, color.gamma_multiply(1. - strength * 0.86));
        Shape::Vec(vec![Shape::Noop, fallback, Shape::Noop])
    } else {
        Shape::Rect(egui::epaint::RectShape::filled(r, radius, color).with_round_to_pixels(false))
    }
}

/// Preserve the native fallback and the focus outline independently of the
/// GPU pipeline. A field transmits its parent plane, never its own labels.
pub(super) fn field(body: Shape, outline: Shape) -> Shape {
    Shape::Vec(vec![Shape::Noop, body, outline])
}

/// The same plate as the menu selection, with no refraction of the
/// trigger's own label. The empty layer keeps this distinct from both
/// moving text and an editor, even when multiple controls are animating.
pub(super) fn picker(ui: &egui::Ui, r: Rect, lift: f32) -> Shape {
    plate(ui, r, super::choice_radius(r), lift)
}

fn plate(ui: &egui::Ui, r: Rect, radius: f32, lift: f32) -> Shape {
    if lift <= 0.01 {
        return resting(r, radius, ui.visuals().dark_mode, true);
    }
    let mut surface = face(ui, r, radius, super::colors(ui).picked, lift);
    if let Shape::Vec(parts) = &mut surface {
        parts[2] = Shape::Vec(Vec::new());
        parts.push(Shape::Noop);
    }
    surface
}

/// Static items transmit the sheet even beyond the active GPU area budget.
/// Pressed items reuse the picker's lens without sampling their own text.
pub(super) fn item(ui: &egui::Ui, r: Rect, radius: f32, down: bool) -> Shape {
    let lift = if down && r.width() <= 1400. && r.height() <= 96. {
        0.48
    } else {
        0.
    };
    plate(ui, r, radius.min(r.height() * 0.5), lift)
}

/// A dedicated optical profile keeps short buttons and the switch separate.
pub(super) fn switch_face(ui: &egui::Ui, r: Rect, tint: Color32, lift: f32) {
    let mut shape = face(ui, r, r.height() * 0.5, tint, lift);
    if let Shape::Vec(parts) = &mut shape {
        parts.resize(5, Shape::Noop);
    }
    ui.painter().add(shape);
}

/// Translucent track and resting lens. No GPU work while idle. Use the
/// same native background at every stage, even when motion is reduced.
pub(super) fn bed(dark: bool) -> Color32 {
    let reference = palette(dark).segment_bed;
    if dark {
        Color32::from_white_alpha(reference.r() / 2)
    } else {
        Color32::from_black_alpha((255 - reference.r()) * 2 / 3)
    }
}

fn resting(r: Rect, radius: f32, dark: bool, row: bool) -> Shape {
    let fill = match (dark, row) {
        (true, _) => Color32::from_white_alpha(31),
        (_, true) => Color32::from_black_alpha(20),
        // Single neutral resting layer. No additive white in the interior.
        _ => Color32::from_white_alpha(158),
    };
    let mut shape = egui::epaint::RectShape::filled(r, radius, fill).with_round_to_pixels(false);
    shape.stroke_kind = egui::StrokeKind::Inside;
    shape.stroke = egui::Stroke::new(
        0.8_f32,
        Color32::from_white_alpha(if dark {
            22
        } else if row {
            74
        } else {
            148
        }),
    );
    Shape::Rect(shape)
}

/// One travel marker for all selection surfaces. Resting selectors use
/// the same tint as the first frame of the lifted optical pass.
pub(super) fn navigation_face(
    ui: &egui::Ui,
    r: Rect,
    radius: f32,
    color: Color32,
    strength: f32,
) -> Shape {
    if strength <= 0.01 && enabled(ui.ctx()) {
        let dark = ui.visuals().dark_mode;
        return resting(r, radius, dark, color == palette(dark).picked);
    }
    let mut shape = face(ui, r, radius, color, strength);
    if let Shape::Vec(v) = &mut shape {
        // A raised document travels above a track. A menu row runs on
        // the sheet itself and needs a neutral, lower-contrast response.
        v.push(if color == super::colors(ui).picked {
            Shape::Noop
        } else {
            Shape::Vec(Vec::new())
        });
        ui.ctx()
            .data_mut(|d| d.insert_temp(egui::Id::new("fdshell.ink.pass"), true));
    }
    shape
}

/// Limit the incident light to this label run. The native text is drawn once.
pub(super) fn segment_face(
    ui: &egui::Ui,
    r: Rect,
    radius: f32,
    color: Color32,
    strength: f32,
) -> Shape {
    if strength <= 0.01 && enabled(ui.ctx()) && !ui.visuals().dark_mode {
        // Rest has no backdrop pass. Use the same continuous transmission
        // as the lifted strip, with epaint's physical-pixel fringe intact.
        use egui::epaint::{Mesh, RectShape, tessellator::Tessellator};
        let rect = RectShape::filled(r, radius, Color32::WHITE).with_round_to_pixels(false);
        let mut mesh = Mesh::default();
        Tessellator::new(
            ui.ctx().pixels_per_point(),
            Default::default(),
            [1, 1],
            Vec::new(),
        )
        .tessellate_rect(&rect, &mut mesh);
        for v in &mut mesh.vertices {
            let t = ((v.pos.y - r.top()) / r.height()).clamp(0., 1.);
            v.color = v.color.gamma_multiply(0.43 + 0.49 * t);
        }
        return Shape::mesh(mesh);
    }
    let mut shape = navigation_face(ui, r, radius, color, strength);
    if let Shape::Vec(parts) = &mut shape {
        parts.truncate(3);
        parts.resize(6, Shape::Noop);
    }
    shape
}

pub(super) fn segment_end(ui: &egui::Ui) {
    ui.painter().add(Shape::Vec(vec![Shape::Noop; 3]));
}

pub fn install(
    ctx: &egui::Context,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    renderer: &std::sync::Arc<SharedRenderer>,
    background: bool,
) {
    ctx.add_plugin(Glass {
        device: device.clone(),
        queue: queue.clone(),
        format,
        window: std::sync::Arc::downgrade(renderer),
        renderer: None,
        views: Vec::new(),
        background,
        failed: false,
        preparing: None,
        active: false,
        control: None,
        sampler: device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        }),
        pipeline: None,
        targets: Default::default(),
        dark: false,
        pointer: None,
        speed: 0.,
        atlas: None,
        marks: Default::default(),
    });
}

// Sheet, child dialog, menu and flyout. Never allocate a texture for an
// unused layer. Scrolling rows and form fields share the underlying material.
pub(super) const WELL_RADIUS: f32 = 19.;
const PANES: usize = 4;
struct Glass {
    device: wgpu::Device,
    queue: wgpu::Queue,
    format: wgpu::TextureFormat,
    window: std::sync::Weak<SharedRenderer>,
    renderer: Option<Renderer>,
    views: Vec<(TextureId, TextureId)>,
    background: bool,
    failed: bool,
    preparing: Option<std::thread::JoinHandle<Optics>>,
    active: bool,
    control: Option<Crop>,
    sampler: wgpu::Sampler,
    pipeline: Option<wgpu::RenderPipeline>,
    targets: [Option<Crop>; PANES],
    dark: bool,
    pointer: Option<egui::Pos2>,
    speed: f32,
    atlas: Option<[usize; 2]>,
    marks: crate::ui::icons::ProtocolMarks,
}

struct Crop {
    size: [u32; 2],
    view: wgpu::TextureView,
    // None is an uncacheable or uninitialized frame. Some(empty) is a real
    // transparent sample and must clear ink left by the previous frame.
    scene: Option<Vec<ClippedShape>>,
    key: (bool, f32, f32),
    last: Option<[f32; 24]>,
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
}

// The underlying text would produce a second, blurry set of glyphs. Only
// replay vector artwork, even in nested egui frames. The moving strip has a separate coverage pass.
fn background(shape: &Shape, panel: bool) -> Option<Shape> {
    match shape {
        Shape::Noop | Shape::Text(_) | Shape::Callback(_) => None,
        Shape::Mesh(m) if m.texture_id != TextureId::default() => None,
        Shape::Rect(r) if r.brush.is_some() || r.blur_width > 0. => None,
        // A covered control must not look like a second clickable item inside
        // a menu. A thumb, in contrast, needs its own track underneath.
        // Table bands, selected cells, splitters and either scrollbar
        // orientation cannot act as the backdrop of another control.
        // Retain unframed vertical artwork and large surface fills.
        Shape::Rect(r)
            if panel
                && (r.rect.height() <= super::CONTROL * 2.
                    || r.rect.width() <= super::SCROLLBAR + 0.5
                    || r.fill == egui::Color32::TRANSPARENT) =>
        {
            None
        }
        // Panels transmit broad surface colours only. Glyphs can be stroked
        // paths (arrows, checks), filled icon meshes, or groups of curves.
        // Never replay that ink through another control. Moving selectors
        // have their own clipped coverage pass and still refract labels.
        Shape::Circle(c) if panel && (c.radius <= 18. || c.fill == Color32::TRANSPARENT) => None,
        Shape::Ellipse(e)
            if panel && (e.radius.min_elem() <= 18. || e.fill == Color32::TRANSPARENT) =>
        {
            None
        }
        // A panel transmits the group's fill, not its hairline outline.
        Shape::Rect(r) if panel => {
            let mut fill = r.clone();
            fill.stroke = egui::Stroke::NONE;
            Some(Shape::Rect(fill))
        }
        Shape::Circle(_) | Shape::Ellipse(_) if panel => Some(shape.clone()),
        Shape::Vec(parts)
            if panel && matches!(parts.as_slice(), [Shape::Rect(_), .., Shape::Noop]) =>
        {
            None
        }
        Shape::Vec(parts) => {
            let shapes: Vec<_> = parts
                .iter()
                .filter_map(|part| background(part, panel))
                .collect();
            (!shapes.is_empty()).then_some(Shape::Vec(shapes))
        }
        _ if panel => None,
        other => Some(other.clone()),
    }
}

// The crop is cleared to the opaque background before replay. If all
// remaining geometry fills it with exactly that colour, one texel carries
// the same signal. Never compact text, layered colour, or a moving lens.
fn uniform_background(scene: &[ClippedShape], clear: Color32) -> bool {
    !scene.is_empty()
        && clear.is_opaque()
        && scene.iter().all(|shape| {
            matches!(&shape.shape, Shape::Rect(r) if r.fill == clear
                && r.stroke.is_empty() && r.brush.is_none())
        })
}

#[test]
fn only_clear_coloured_geometry_can_share_a_single_texel() {
    let bounds = Rect::from_min_size(egui::Pos2::ZERO, vec2(512., 320.));
    let clipped = |shape| ClippedShape {
        clip_rect: bounds,
        shape,
    };
    for dark in [false, true] {
        let bg = palette(dark).bg;
        let fill = clipped(Shape::rect_filled(bounds, 10., bg));
        assert!(uniform_background(std::slice::from_ref(&fill), bg));
        assert!(!uniform_background(&[], bg));
        for other in [
            Shape::rect_filled(bounds, 0., palette(!dark).bg),
            Shape::rect_stroke(bounds, 0., (1., Color32::RED), egui::StrokeKind::Inside),
            Shape::circle_filled(bounds.center(), 30., Color32::BLUE),
            Shape::rect_filled(bounds, 0., bg.gamma_multiply(0.5)),
        ] {
            assert!(!uniform_background(&[fill.clone(), clipped(other)], bg));
        }
    }
}

// Frames and shadows often arrive as nested pairs. Keep their replay cache
// but count the children against the same hard limit as top-level shapes.
fn cacheable(shape: &Shape, remaining: &mut usize, depth: usize) -> bool {
    if *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    match shape {
        Shape::Rect(_) | Shape::Circle(_) | Shape::LineSegment { .. } => true,
        Shape::Path(p) => p.points.len() <= 32,
        Shape::Vec(parts) if depth < 3 => parts.iter().all(|p| cacheable(p, remaining, depth + 1)),
        _ => false,
    }
}

struct Lens {
    clip: Rect,
    rect: Rect,
    radius: f32,
    tint: Color32,
    panel: bool,
    opacity: f32,
    navigation: bool,
    raised: bool,
    knob: bool,
    field: bool,
    picker: bool,
    end: Option<usize>,
}

// Driver shader compilation can block for hundreds of milliseconds on
// the first use. The worker owns only GPU handles, never the UI context.
type Optics = (wgpu::RenderPipeline, Renderer);

fn prepare(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Optics {
    let pipe = pipeline(device, format, "fs_main");
    let mut renderer = Renderer::new(device, FORMAT, Default::default());
    renderer.update_texture(
        device,
        queue,
        TextureId::default(),
        &egui::epaint::ImageDelta::full(
            egui::ColorImage::filled([1, 1], Color32::WHITE),
            egui::TextureOptions::LINEAR,
        ),
    );
    (pipe, renderer)
}

impl Glass {
    fn ready(&mut self, ctx: &egui::Context) -> bool {
        if self.pipeline.is_some() {
            return true;
        }
        if self.failed {
            return false;
        }
        if self.background && self.preparing.is_none() {
            let (device, queue, format) = (self.device.clone(), self.queue.clone(), self.format);
            self.preparing = std::thread::Builder::new()
                .name("glass-pipeline".into())
                .spawn(move || prepare(&device, &queue, format))
                .ok();
        }
        if self
            .preparing
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
            return false;
        }
        let (pipe, renderer) = match self.preparing.take() {
            Some(task) => match task.join() {
                Ok(pair) => pair,
                Err(_) => {
                    self.failed = true;
                    return false;
                }
            },
            None => prepare(&self.device, &self.queue, self.format),
        };
        self.pipeline = Some(pipe);
        self.renderer = Some(renderer);
        true
    }

    fn find(&self, shapes: &[ClippedShape]) -> [Option<(usize, Lens)>; PANES + 1] {
        let mut found = [const { None }; PANES + 1];
        let mut panels = 0;
        let bg = palette(self.dark).glass;
        for (index, job) in shapes.iter().enumerate().rev() {
            let (face, panel) = match &job.shape {
                Shape::Vec(parts) => match parts.as_slice() {
                    [Shape::Noop, face, Shape::Noop | Shape::Vec(_)]
                    | [Shape::Noop, face, Shape::Vec(_), Shape::Noop]
                    | [Shape::Noop, face, Shape::Noop, Shape::Noop | Shape::Vec(_)]
                    | [Shape::Noop, face, Shape::Noop, Shape::Noop, Shape::Noop]
                    | [
                        Shape::Noop,
                        face,
                        Shape::Noop,
                        Shape::Noop,
                        Shape::Noop,
                        Shape::Noop,
                    ] => (face, false),
                    [_, face] => (face, true),
                    _ => continue,
                },
                single => (single, true),
            };
            let Shape::Rect(s) = face else { continue };
            let r = s.rect;
            let radius = f32::from(s.corner_radius.nw);
            if !r.is_finite() || !r.is_positive() || !job.clip_rect.intersects(r) {
                continue;
            }
            // Area fades scale premultiplied color and alpha together.
            // Retain the lens throughout the fade instead of swapping it in at 100%.
            let opacity = f32::from(s.fill.a()) / 255.;
            if panel
                && (s.fill != bg
                    && (opacity <= 0.
                        || s.fill
                            .to_array()
                            .into_iter()
                            .zip(bg.gamma_multiply(opacity).to_array())
                            .any(|(a, b)| a.abs_diff(b) > 1))
                    || (radius != POPUP_RADIUS && radius != MODAL_RADIUS && radius != WELL_RADIUS)
                    || r.width() < 32.
                    || r.height() < 22.)
            {
                continue;
            }
            let slot = if panel {
                panels += 1;
                PANES - panels
            } else if panels == 0 {
                PANES
            } else {
                continue;
            };
            // Animations can overlap. Prefer the lens being held over a
            // later-painted control returning to rest on the same layer.
            if found[slot].is_none()
                || (!panel
                    && self.pointer.is_some_and(|p| {
                        r.contains(p)
                            && found[slot]
                                .as_ref()
                                .is_some_and(|(_, other): &(usize, Lens)| !other.rect.contains(p))
                    }))
            {
                let picker = matches!(&job.shape, Shape::Vec(v) if matches!(v.as_slice(), [_, _, Shape::Vec(_), Shape::Noop]));
                found[slot] = Some((
                    index,
                    Lens {
                        clip: job.clip_rect,
                        rect: r,
                        end: if matches!(&job.shape,Shape::Vec(v) if v.len()==6) {
                            shapes[index+1..].iter().take(512).position(|s|matches!(&s.shape,Shape::Vec(v) if matches!(v.as_slice(),[Shape::Noop,Shape::Noop,Shape::Noop]))).map(|i|index+1+i)
                        } else {
                            None
                        },
                        field: matches!(&job.shape, Shape::Vec(v) if matches!(v.as_slice(),[Shape::Noop, _, Shape::Vec(_)])),
                        knob: matches!(&job.shape,Shape::Vec(v) if v.len()==5),
                        raised: matches!(&job.shape, Shape::Vec(v) if matches!(v.as_slice(), [_,_,_,Shape::Vec(_)])),
                        picker,
                        navigation: !picker
                            && matches!(&job.shape, Shape::Vec(v) if matches!(v.len(),4|6)),
                        radius,
                        tint: if panel { bg } else { s.fill },
                        opacity: if panel { opacity } else { 1. },
                        panel,
                    },
                ));
            }
            if panels == PANES {
                break;
            }
        }
        found
    }

    // Keep the two passes' dynamic buffers independent. The crop borrows
    // only GPU views of the font sheet and the small protocol marks.
    fn bind_ink(&mut self, delta: &mut egui::TexturesDelta) {
        let (Some(shared), Some(renderer)) = (self.window.upgrade(), self.renderer.as_mut()) else {
            self.atlas = None;
            return;
        };
        let mut window = shared.write();
        delta.set.retain(|(id, patch)| {
            if *id == TextureId::default() || self.marks.0.contains(id) {
                window.update_texture(&self.device, &self.queue, *id, patch);
                false
            } else {
                true
            }
        });
        for src in std::iter::once(TextureId::default()).chain(self.marks.0.iter().copied()) {
            if self.views.iter().any(|(id, _)| *id == src) {
                continue;
            }
            let Some(texture) = window
                .texture(&src)
                .and_then(|entry| entry.texture.as_ref())
            else {
                self.atlas = None;
                return;
            };
            let view = texture.create_view(&Default::default());
            let id =
                renderer.register_native_texture(&self.device, &view, wgpu::FilterMode::Linear);
            self.views.push((src, id));
        }
    }

    fn clear_frame(&mut self) {
        self.active = false;
        self.atlas = None;
        self.marks.0.clear();
        self.targets = Default::default();
        self.control = None;
        self.pointer = None;
        self.speed = 0.;
    }

    fn release(&mut self) {
        self.clear_frame();
        self.renderer = None;
        self.views.clear();
        self.pipeline = None;
        self.failed = false;
        if self
            .preparing
            .as_ref()
            .is_some_and(|task| task.is_finished())
        {
            self.preparing = None;
        }
    }

    fn paint(
        &mut self,
        shapes: &[ClippedShape],
        labels: &[ClippedShape],
        lens: &Lens,
        ppp: f32,
        level: usize,
    ) -> Option<(Shape, bool, Vec<usize>)> {
        let renderer = self.renderer.as_mut()?;
        let r = lens.rect;
        let well = lens.panel && lens.radius == WELL_RADIUS;
        let popup = lens.panel && (lens.radius == POPUP_RADIUS || well);
        // Keep the full sampling area on small lenses, including their AA fringe.
        // Replay at native density. Bound the larger dimension on 4K displays.
        let moving = lens.navigation && lens.end.is_none() && self.atlas.is_some();
        let mut region = r.expand(if moving {
            28.
        } else if lens.panel {
            14.
        } else {
            8.
        });
        if lens.navigation {
            // The sampling grid stays anchored to physical pixels while the
            // capsule moves subpixel distances. Glyphs do not float with it.
            region.min.x = (region.min.x * ppp).floor() / ppp;
            region.min.y = (region.min.y * ppp).floor() / ppp;
        }
        let scale = if lens.navigation {
            ppp
        } else if lens.panel || lens.field || lens.picker {
            ppp.min(2048. / region.width().max(region.height()))
        } else {
            (ppp * 2.).min(4.)
        };
        let size = [
            (region.width() * scale).ceil() as u32,
            (region.height() * scale).ceil() as u32,
        ];
        if size.contains(&0) {
            return None;
        }
        // Padding lives outside the sampled region. Keep one texture while the
        // spring stretches a thumb by a few physical pixels.
        let size = if lens.panel {
            size
        } else {
            size.map(|n| n.next_multiple_of(16))
        };
        let mut scene = Vec::new();
        // The navigation layer is premultiplied ink over a transparent clear.
        // Replay neither underlying form data nor the native glyph a second time.
        if !moving {
            for entry in shapes {
                let clip = entry.clip_rect.intersect(region);
                if !clip.is_positive()
                    || matches!(
                        entry.shape,
                        Shape::Callback(_) | Shape::Noop | Shape::Text(_)
                    )
                {
                    continue;
                }
                // A menu's trigger is outside its bounds. Never project its
                // saturated face into the menu lip, regardless of opening direction.
                let bounds = entry.shape.visual_bounding_rect();
                if !bounds.intersects(clip) || (popup && !bounds.intersect(clip).intersects(r)) {
                    continue;
                }
                // Suppress glyphs at source. Painting a rectangle for each text
                // line leaves grey streaks when the backdrop is clear.
                let Some(mut shape) =
                    background(&entry.shape, lens.panel || lens.field || lens.picker)
                else {
                    continue;
                };
                // A dimming veil separates the sheet from the page. It belongs
                // outside, otherwise every sheet has the same dark grey center.
                if lens.panel
                    && matches!(&shape,Shape::Rect(r) if r.rect.contains_rect(lens.rect)
                && r.fill.r()==0 && r.fill.g()==0 && r.fill.b()==0 && r.fill.a()<128)
                {
                    continue;
                }
                shape.translate(-region.min.to_vec2());
                scene.push(ClippedShape {
                    clip_rect: clip.translate(-region.min.to_vec2()),
                    shape,
                });
            }
        }
        let mut taken = Vec::new();
        // A marked segment has a bounded label run. Pack a coverage plane
        // below the live backdrop in the same crop and render pass. No desktop
        // readback, second atlas, or additional submission per frame.
        let coverage = lens.end.is_some()
            && self.atlas.is_some_and(|atlas| {
                ink::segment_plane(
                    &mut scene,
                    labels,
                    (atlas, ppp),
                    (region, lens.rect),
                    size[1],
                    &self.marks.0,
                    palette(self.dark),
                )
            });
        let mut texture_size = size;
        if coverage {
            let bg = Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(size[0] as f32 / ppp, size[1] as f32 / ppp),
            );
            scene.insert(
                0,
                ClippedShape {
                    clip_rect: bg,
                    shape: Shape::rect_filled(bg, 0., palette(self.dark).bg),
                },
            );
            texture_size[1] *= 2;
        } else if moving && let Some(dim) = self.atlas {
            taken = ink::light_field(
                &mut scene,
                labels,
                (dim, ppp),
                region,
                r,
                lens.clip,
                &self.marks.0,
            );
        }
        if scene.is_empty() && !moving {
            return None;
        }
        let device = &self.device;
        let pipeline = self.pipeline.as_ref()?;
        let target = if lens.panel {
            &mut self.targets[level]
        } else {
            &mut self.control
        };
        let flat = !moving && !coverage && uniform_background(&scene, palette(self.dark).bg);
        let size = if flat { [1, 1] } else { texture_size };
        if flat {
            scene.clear();
        }
        if target.as_ref().is_none_or(|t| t.size != size) {
            let descriptor = wgpu::TextureDescriptor {
                label: Some("fdshell glass crop"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            };
            let view = device
                .create_texture(&descriptor)
                .create_view(&Default::default());
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("glass optics"),
                size: 24 * 4,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("fdshell glass"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });

            *target = Some(Crop {
                size,
                view,
                scene: None,
                last: None,
                key: (self.dark, ppp, scale),
                buffer,
                group,
            });
        }
        let crop = target.as_mut()?;
        let key = (self.dark, ppp, scale);
        let mut prepass = None;
        if crop.key != key || crop.scene.as_ref() != Some(&scene) || crop.last.is_none() {
            crop.key = key;
            // Bound retained geometry even if a plot or table is under the panel.
            let mut remaining = if lens.panel { 1024 } else { 64 };
            crop.scene = (scene.len() <= remaining
                && scene.iter().all(|v| cacheable(&v.shape, &mut remaining, 0)))
            .then(|| scene.clone());
            let mut jobs = if scene.is_empty() {
                Vec::new()
            } else {
                Tessellator::new(scale, Default::default(), [1, 1], Vec::new())
                    .tessellate_shapes(scene)
            };
            if coverage || moving {
                for job in &mut jobs {
                    if let egui::epaint::Primitive::Mesh(mesh) = &mut job.primitive
                        && let Some((_, id)) =
                            self.views.iter().find(|(src, _)| *src == mesh.texture_id)
                    {
                        mesh.texture_id = *id;
                    }
                }
            }
            if jobs.is_empty() && !moving && !flat {
                crop.scene = None;
                return None;
            }
            let screen = ScreenDescriptor {
                size_in_pixels: size,
                pixels_per_point: scale,
            };
            let mut encoder = device.create_command_encoder(&Default::default());
            let commands = if jobs.is_empty() {
                Vec::new()
            } else {
                renderer.update_buffers(device, &self.queue, &mut encoder, &jobs, &screen)
            };
            let [red, green, blue, _] = palette(self.dark).bg.to_array();
            let clear = if moving || coverage {
                wgpu::Color::TRANSPARENT
            } else {
                wgpu::Color {
                    r: f64::from(red) / 255.,
                    g: f64::from(green) / 255.,
                    b: f64::from(blue) / 255.,
                    a: 1.,
                }
            };
            {
                let mut pass = encoder
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &crop.view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(clear),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    })
                    .forget_lifetime();
                if !jobs.is_empty() {
                    renderer.render(&mut pass, &jobs, &screen);
                }
            }
            // A moving lens is redrawn each frame. If this is the last crop,
            // egui can submit its commands with the window, ahead of the UI.
            // Submit cached crops immediately, even if the window skips a
            // frame. Earlier layers must finish recording before buffer reuse.
            let encoded = encoder.finish();
            if level == 0 && !lens.panel && crop.scene.is_none() && commands.is_empty() {
                prepass = Some(encoded);
            } else {
                self.queue.submit(commands.into_iter().chain([encoded]));
            }
        }

        let light = self
            .pointer
            .map(|pos| (pos - r.center()) / (r.size() * 0.5))
            .unwrap_or_default()
            .clamp(vec2(-1., -1.), vec2(1., 1.));
        let light = (vec2(-0.6, -0.8) + light * 0.65).normalized();
        let [rr, gg, bb, alpha] = lens.tint.to_srgba_unmultiplied();
        let [rr, gg, bb] = if coverage {
            let [r, g, b, _] = palette(self.dark).primary.to_array();
            [r, g, b]
        } else {
            [rr, gg, bb]
        };
        let panel = lens.panel;
        let uniforms = [
            r.min.x * ppp,
            r.min.y * ppp,
            r.max.x * ppp,
            r.max.y * ppp,
            region.min.x * ppp,
            region.min.y * ppp,
            (region.min.x + texture_size[0] as f32 / scale) * ppp,
            (region.min.y + texture_size[1] as f32 / scale) * ppp,
            f32::from(rr) / 255.,
            f32::from(gg) / 255.,
            f32::from(bb) / 255.,
            if panel {
                // Large forms sit over data. Give editable content a quieter
                // layer than small anchored popups. One capture serves both.
                if labels
                    .iter()
                    .take(96)
                    .any(|s| matches!(&s.shape, Shape::Text(t) if r.contains(t.pos)))
                {
                    if well {
                        0.36
                    } else if popup {
                        0.61
                    } else {
                        0.74
                    }
                } else {
                    0.38
                }
            } else {
                f32::from(alpha) / 255.
            },
            lens.radius * ppp,
            ppp,
            if well {
                7.
            } else if popup {
                3.5
            } else if panel {
                10.
            } else if lens.navigation {
                5.
            } else if lens.radius * 2. >= r.height() * 0.88 {
                8.
            } else {
                3.
            } * ppp,
            if panel {
                13.
            } else if lens.navigation {
                12.
            } else {
                4.5
            } * ppp,
            if panel { 0.56 } else { 0.90 },
            if self.format.is_srgb() { 1. } else { 0. },
            light.x,
            light.y,
            if well {
                2.
            } else if panel {
                1.
            } else {
                0.
            },
            lens.opacity,
            if coverage {
                if self.dark { 4. } else { 3. }
            } else if moving {
                if lens.raised { 6. } else { 5. }
            } else if lens.field {
                -2.
            } else if lens.navigation && (lens.end.is_some() || lens.raised) {
                2.
            } else if lens.navigation || lens.picker {
                1.
            } else if lens.knob {
                -1.
            } else {
                0.
            },
            self.speed,
        ];
        if crop.last != Some(uniforms) {
            crop.last = Some(uniforms);
            let bytes = uniforms.map(f32::to_le_bytes);
            self.queue
                .write_buffer(&crop.buffer, 0, bytes.as_flattened());
        }
        Some((
            Shape::Callback(Callback::new_paint_callback(
                if moving { region } else { r.expand(1. / ppp) },
                Draw {
                    prepass: egui::epaint::mutex::Mutex::new(prepass),
                    pipeline: pipeline.clone(),
                    group: crop.group.clone(),
                },
            )),
            coverage,
            taken,
        ))
    }
}

impl egui::Plugin for Glass {
    fn debug_name(&self) -> &'static str {
        "fdshell/egui-glass"
    }
    fn on_end_pass(&mut self, ctx: &egui::Context) {
        if !enabled(ctx) {
            self.release();
            if self.preparing.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            return;
        }
        if ctx.input(|i| i.viewport().minimized == Some(true)) {
            // A hidden viewport is not a device loss. Release the backing
            // surfaces, but keep compiled shaders and the renderer. Otherwise
            // the first restored frame uses flat controls until recompilation.
            self.clear_frame();
            ctx.data_mut(|d| d.remove::<bool>(egui::Id::new("fdshell.ink.pass")));
            return;
        }
        // Until ready, the original opaque egui widget remains operable.
        if !self.ready(ctx) {
            self.active = false;
            ctx.data_mut(|d| d.remove::<bool>(egui::Id::new("fdshell.ink.pass")));
            return;
        }
        // Only request a font texture for a moving navigation lens.
        // All sheets, popups, switches and idle frames skip this path.
        let ink = ctx
            .data_mut(|d| d.remove_temp::<bool>(egui::Id::new("fdshell.ink.pass")))
            .unwrap_or(false);
        // The window owns the atlas. Keep only dimensions and the three
        // public icon IDs, never a CPU snapshot or an extra GPU copy.
        self.atlas = None;
        if ink {
            self.atlas = ctx.fonts(|fonts| {
                let [w, h] = fonts.font_image_size();
                (w.saturating_mul(h) <= 4_194_304).then_some([w, h])
            });
            self.marks = ctx
                .data(|d| d.get_temp(egui::Id::new("fdshell.protocol-marks")))
                .unwrap_or_default();
        }
        self.active = true;
        self.dark = ctx.style().visuals.dark_mode;
        self.speed = if ctx.style().animation_time > 0. {
            ctx.input(|i| {
                if i.pointer.primary_down() {
                    (i.pointer.velocity().length() / 1250.).min(1.)
                } else {
                    0.
                }
            })
        } else {
            0.
        };
        self.pointer = (ctx.style().animation_time > 0.)
            .then(|| ctx.pointer_hover_pos())
            .flatten();
    }
    fn output_hook(&mut self, output: &mut egui::FullOutput) {
        // A full upload replaces the allocation. Drop its view even on an idle frame.
        if let Some(renderer) = &mut self.renderer {
            let delta = &output.textures_delta;
            self.views.retain(|(src, view)| {
                if delta.free.contains(src)
                    || delta.set.iter().any(|(id, d)| src == id && d.pos.is_none())
                {
                    renderer.free_texture(view);
                    false
                } else {
                    true
                }
            });
        }
        if !self.active {
            return;
        };
        let lenses = self.find(&output.shapes);
        if lenses.iter().all(Option::is_none) {
            self.targets = Default::default();
            self.control = None;
            return;
        }
        if self.atlas.is_some()
            && lenses[PANES]
                .as_ref()
                .is_some_and(|(_, lens)| lens.navigation)
        {
            self.bind_ink(&mut output.textures_delta);
        }
        // Compose front to back so opening a menu never replaces the sheet below.
        let panel_count = lenses[..PANES].iter().flatten().count();
        let mut level = 0usize;
        if lenses[PANES].is_none() {
            self.control = None;
        }
        for (index, lens) in lenses.into_iter().rev().flatten() {
            // An oversized or unavailable font atlas only suppresses the
            // incident glyph pass. Never extend a segment past its end mark.
            let end = lens.end.unwrap_or(output.shapes.len());
            if lens.panel {
                level += 1;
            }
            if let Some((glass, coverage, taken)) = self.paint(
                &output.shapes[..index],
                &output.shapes[index + 1..end],
                &lens,
                output.pixels_per_point,
                panel_count - level,
            ) {
                for offset in taken {
                    output.shapes[index + 1 + offset].shape = Shape::Noop;
                }
                if lens.navigation {
                    let strength = ((255. - f32::from(lens.tint.a())) / 170.).clamp(0., 1.);
                    let clip = output.shapes[index].clip_rect;
                    ink::refract(
                        &mut output.shapes[index + 1..end],
                        lens.rect,
                        lens.radius,
                        clip,
                        strength,
                    );
                }
                if coverage {
                    // The displaced foreground replaces the native run only
                    // within the capsule. Outside it, retain the actual text.
                    let palette = palette(self.dark);
                    for label in &mut output.shapes[index + 1..end] {
                        if let Shape::Text(t) = &mut label.shape
                            && ink::ordinary(t, palette)
                        {
                            t.override_text_color = Some(palette.segment_label);
                        }
                    }
                    let mut face = output.shapes[index].clone();
                    face.shape = Shape::Vec(vec![Shape::Noop, glass]);
                    output.shapes[end] = face;
                    // Preserve unregistered UI artwork (e.g. the close glyph)
                    // above the capsule without copying the full symbol sheet.
                    let mut front = end;
                    for i in (index + 1..end).rev() {
                        if matches!(&output.shapes[i].shape,Shape::Mesh(m) if !self.marks.0.contains(&m.texture_id))
                        {
                            output.shapes[i..=front].rotate_left(1);
                            front -= 1;
                        }
                    }
                    output.shapes[index].shape = Shape::Noop;
                    continue;
                }
                match &mut output.shapes[index].shape {
                    Shape::Vec(parts) => parts[1] = glass,
                    face => *face = glass,
                }
            }
        }
        for slot in &mut self.targets[level..] {
            *slot = None;
        }
    }
}

struct Draw {
    prepass: egui::epaint::mutex::Mutex<Option<wgpu::CommandBuffer>>,
    pipeline: wgpu::RenderPipeline,
    group: wgpu::BindGroup,
}
impl CallbackTrait for Draw {
    fn prepare(
        &self,
        _: &wgpu::Device,
        _: &wgpu::Queue,
        _: &ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        _: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        self.prepass.lock().take().into_iter().collect()
    }

    fn paint(
        &self,
        _: PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        _: &CallbackResources,
    ) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    entry: &str,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("egui-glass"),
        source: wgpu::ShaderSource::Wgsl(include_str!("glass.wgsl").into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("fdshell/egui-glass"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some(entry),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview: None,
        cache: None,
    })
}
