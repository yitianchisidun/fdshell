//! Reading surfaces shared by terminals and native text viewports.
//! One decode at a time. Only the current choice may publish a texture.
use super::{colors, default_stripe};
use crate::{
    egui::{self, Color32, Context, Id, Rect, TextureHandle, TextureId, Ui, Vec2},
    model::Reading,
};
use std::path::PathBuf;
use tokio::sync::oneshot::{self, error::TryRecvError};

#[derive(Clone, Copy, Default, PartialEq)]
struct Surface {
    hidden: bool,
    app: bool,
    dark: bool,
    bands: [(Option<[u8; 3]>, u8); 2],
    focal: [u16; 2],
    zoom: u8,
    image: Option<[TextureId; 4]>,
    blur: u8,
    scrim: f32,
    size: Vec2,
    opacity: u8,
    layout: u8,
    protect: bool,
}
type Source = Option<PathBuf>;
type Pending = (Source, oneshot::Receiver<Option<[egui::ColorImage; 4]>>);
#[derive(Default)]
pub(crate) struct Cache {
    current: Option<Source>,
    pending: Option<Pending>,
    texture: Option<[TextureHandle; 4]>,
    scrim: f32,
    surface: Option<Surface>,
}
fn key() -> Id {
    Id::new("reading-surface")
}
fn surface(ui: &Ui) -> Surface {
    ui.ctx().data(|d| d.get_temp(key())).unwrap_or_default()
}
impl Cache {
    pub(crate) fn invalidate(&mut self) {
        self.current = None;
    }
    pub(crate) fn ready_for(&self, prefs: &Reading) -> bool {
        self.current.as_ref().is_some_and(|s| *s == prefs.wallpaper) && self.texture.is_some()
    }
    pub(crate) fn loading(&self) -> bool {
        self.pending.is_some()
    }
    pub(crate) fn failed(&self) -> bool {
        self.current.is_some() && self.texture.is_none() && !self.loading()
    }
    pub(crate) fn sync(
        &mut self,
        ctx: &Context,
        prefs: &Reading,
        preview: Option<&super::color_well::Picker>,
    ) {
        self.refresh(ctx, prefs, preview, false);
    }

    pub(crate) fn refresh(
        &mut self,
        ctx: &Context,
        prefs: &Reading,
        preview: Option<&super::color_well::Picker>,
        editing: bool,
    ) {
        // A disabled wallpaper has no decode, GPU allocation or wakeups
        // outside its settings page. The editor reuses the one texture.
        let wanted = editing || prefs.use_wallpaper();
        let matches = |s: &Source| wanted && *s == prefs.wallpaper;
        if let Some((_, rx)) = &mut self.pending {
            let result = rx.try_recv();
            if !matches!(result, Err(TryRecvError::Empty))
                && let Some((source, _)) = self.pending.take()
                && matches(&source)
            {
                self.current = Some(source);
                self.texture = result.ok().flatten().map(|data| {
                    self.scrim = reading_scrim(&data[0]);
                    data.map(|image| {
                        ctx.load_texture("terminal-background", image, egui::TextureOptions::LINEAR)
                    })
                });
            }
        }
        if !wanted {
            self.current = None;
            self.texture = None;
        } else if self.pending.is_none() && !self.current.as_ref().is_some_and(matches) {
            let file = prefs.wallpaper.clone();
            let max_side = ctx.input(|i| i.max_texture_side);
            let (tx, rx) = oneshot::channel();
            let wake = ctx.clone();
            let source = file.clone();
            if std::thread::Builder::new()
                .name("terminal-background".into())
                .spawn(move || {
                    let result = crate::raster::wallpaper_layers(file.as_deref(), max_side);
                    if tx.send(result).is_ok() {
                        wake.request_repaint();
                    }
                })
                .is_ok()
            {
                self.pending = Some((source, rx));
            } else {
                self.current = Some(source);
                self.texture = None;
            }
        }
        let tex = self
            .texture
            .as_ref()
            .filter(|_| self.current.as_ref().is_some_and(|s| *s == prefs.wallpaper));
        let active = Surface {
            hidden: prefs.hide_stripes,
            app: prefs.app_wallpaper,
            dark: ctx.style().visuals.dark_mode,
            bands: [
                (
                    preview
                        .filter(|p| p.odd)
                        .map(|p| p.color)
                        .or(prefs.odd_color),
                    prefs.odd_tint.min(100),
                ),
                (
                    preview.filter(|p| !p.odd).map(|p| p.color).or(prefs.color),
                    prefs.tint.min(100),
                ),
            ],
            focal: prefs.focal,
            zoom: prefs.zoom,
            image: tex.map(|items| items.each_ref().map(TextureHandle::id)),
            blur: prefs.blur_level(),
            scrim: self.scrim,
            size: tex.map_or(Vec2::ZERO, |t| t[0].size_vec2()),
            opacity: if prefs.use_wallpaper() {
                prefs.opacity.min(100)
            } else {
                0
            },
            layout: prefs.layout,
            protect: prefs.protect,
        };
        if self.surface != Some(active) {
            ctx.data_mut(|d| d.insert_temp(key(), active));
            // Each native file window has its own repaint schedule. Do not
            // wait for typing or scrolling to invalidate a stationary viewer.
            if self.surface.is_none_or(|old| {
                old.app
                    || active.app
                    || old.bands != active.bands
                    || old.protect != active.protect
                    || old.hidden != active.hidden
                    || old.dark != active.dark
            }) {
                let children = ctx.input(|i| {
                    i.raw
                        .viewports
                        .keys()
                        .copied()
                        .filter(|id| *id != egui::ViewportId::ROOT)
                        .collect::<Vec<_>>()
                });
                for id in children {
                    ctx.request_repaint_of(id);
                }
            }
            self.surface = Some(active);
            ctx.request_repaint();
        }
    }
}
pub(crate) fn stripes(ui: &Ui, photo: bool) -> [Color32; 2] {
    let s = surface(ui);
    [stripe(ui, s, photo, 0), stripe(ui, s, photo, 1)]
}
pub(crate) fn prompt_band(
    painter: &egui::Painter,
    area: Rect,
    y: f32,
    height: f32,
    ink: Color32,
    striped: bool,
) {
    painter.rect_filled(
        Rect::from_min_size(
            egui::pos2(area.left() + 3., y + 2.),
            Vec2::new(2.5, height - 4.),
        ),
        1.,
        ink,
    );
    if striped {
        painter.rect_filled(
            Rect::from_min_size(
                egui::pos2(area.left() + 7., y),
                Vec2::new((area.width() - 8.).max(1.), height),
            ),
            2.,
            ink.gamma_multiply(0.055),
        );
    }
}
fn stripe(ui: &Ui, s: Surface, photo: bool, row: usize) -> Color32 {
    let (color, tint) = s.bands[row];
    if s.hidden {
        return Color32::TRANSPARENT;
    }
    let p = colors(ui);
    if let Some([r, g, b]) = color {
        let mut alpha = tint as f32 / 100.;
        let tint = super::srgb([r, g, b]);
        if s.protect || photo {
            // Limit the combined luminance excursion of the picture and the
            // band. A saved black/white tint must survive switching themes.
            let distance = (0.2126 * f32::from(r.abs_diff(p.bg.r()))
                + 0.7152 * f32::from(g.abs_diff(p.bg.g()))
                + 0.0722 * f32::from(b.abs_diff(p.bg.b())))
            .max(1.);
            alpha = alpha.min(
                if photo && s.protect {
                    18.
                } else if photo {
                    29.
                } else {
                    48.
                } / distance,
            );
        }
        if photo {
            tint.gamma_multiply(alpha)
        } else {
            p.bg.lerp_to_gamma(tint, alpha)
        }
    } else if row == 0 {
        Color32::TRANSPARENT
    } else if photo {
        p.ink
            .gamma_multiply(if ui.visuals().dark_mode { 0.075 } else { 0.055 })
    } else {
        default_stripe(ui)
    }
}
fn fit(mut rect: Rect, size: Vec2, layout: u8) -> (Rect, Rect) {
    let mut uv = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.));
    let scale = rect.size() / size;
    match layout {
        1 => rect = Rect::from_center_size(rect.center(), size * scale.min_elem()),
        2 => {}
        _ => uv = Rect::from_center_size(uv.center(), scale / scale.max_elem()),
    }
    (rect, uv)
}
fn crop(rect: Rect, size: Vec2, layout: u8, focal: [u16; 2], zoom: u8) -> (Rect, Rect) {
    let (area, uv) = fit(rect, size, layout);
    if layout == 1 || layout == 2 {
        return (area, uv);
    }
    let span = uv.size() / (1. + 3. * zoom.min(100) as f32 / 100.);
    let center = Vec2::new(focal[0] as f32, focal[1] as f32) / 10000.;
    let min = (center - span * 0.5).clamp(Vec2::ZERO, (Vec2::splat(1.) - span).max(Vec2::ZERO));
    (area, Rect::from_min_size(min.to_pos2(), span))
}
pub(crate) fn crop_size(target: Vec2, available: Vec2) -> Vec2 {
    let size = target.max(Vec2::splat(1.));
    let limit = (available - egui::vec2(64., 205.)).clamp(Vec2::splat(1.), egui::vec2(558., 410.));
    size * (limit / size).min_elem()
}
pub(crate) fn crop_editor(ui: &mut Ui, prefs: &mut Reading, size: Vec2) {
    let s = surface(ui);
    let Some(tex) = s.image else { return };
    let (rect, hit) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let guides = adjust(ui, prefs, s.size, hit);
    let (_, uv) = crop(rect, s.size, 0, prefs.focal, prefs.zoom);
    let p = ui.painter_at(rect);
    p.add(egui::epaint::RectShape::filled(rect, 12., Color32::WHITE).with_texture(tex[0], uv));
    grid(&p, rect, guides);
}

fn adjust(ui: &Ui, prefs: &mut Reading, image: Vec2, hit: egui::Response) -> f32 {
    let rect = hit.rect;
    let (_, uv) = crop(rect, image, 0, prefs.focal, prefs.zoom);
    let mut d = hit.drag_delta();
    let old_zoom = prefs.zoom;
    if hit.hovered() {
        // Consume the same motion that zooms the photo. Let the outer
        // scroll view handle wheel input elsewhere on the settings page.
        let wheel = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
        if wheel != 0. {
            let key = hit.id.with("wheel");
            let delta = ui.data_mut(|data| {
                let pending = data.get_temp_mut_or_default::<f32>(key);
                *pending += wheel * 0.12;
                let whole = pending.round();
                *pending -= whole;
                whole
            });
            prefs.zoom = (prefs.zoom as f32 + delta).clamp(0., 100.) as u8;
        }
    }
    if hit.clicked() || hit.dragged() {
        hit.request_focus();
    }
    if hit.has_focus() {
        d -= super::color_well::arrows(ui) * 6.;
    }
    if hit.double_clicked() {
        prefs.zoom = 0;
        prefs.focal = [5000; 2];
        prefs.layout = 0;
    } else if d != Vec2::ZERO || prefs.zoom != old_zoom {
        prefs.layout = 0;
        let anchor = hit.hover_pos().unwrap_or(rect.center());
        let offset = (anchor - rect.center()) / rect.size();
        let span = crop(rect, image, 0, prefs.focal, prefs.zoom).1.size();
        let center = uv.center() + offset * (uv.size() - span) - d / rect.size() * span;
        let center = center.clamp(
            (span * 0.5).to_pos2(),
            (Vec2::splat(1.) - span * 0.5).to_pos2(),
        );
        prefs.focal = [
            (center.x * 10000.).round() as u16,
            (center.y * 10000.).round() as u16,
        ];
    }
    let guides = super::motion(
        ui,
        hit.id.with("guides"),
        hit.dragged() || d != Vec2::ZERO || prefs.zoom != old_zoom,
    );
    let cursor = if hit.dragged() {
        egui::CursorIcon::Grabbing
    } else {
        egui::CursorIcon::Grab
    };
    hit.on_hover_and_drag_cursor(cursor);
    guides
}

// Record this before CentralPanel consumes the available rect. Recomputing
// it from the settings scroll area would give a different crop on resize.
pub(crate) fn remember_workspace(ctx: &Context) {
    let size = ctx.available_rect().size();
    ctx.data_mut(|d| d.insert_temp(key().with("workspace"), size));
}
pub(crate) fn target(ctx: &Context, whole: bool) -> Vec2 {
    if !whole
        && let Some(size) = ctx.data(|d| d.get_temp::<Vec2>(key().with("workspace")))
        && size.x > 0.
        && size.y > 0.
    {
        return size;
    }
    ctx.content_rect().size().max(Vec2::splat(1.))
}

pub(crate) fn preview(ui: &mut Ui, prefs: &mut Reading, bounds: Rect, ready: bool) {
    let mut s = surface(ui);
    let target = target(ui.ctx(), prefs.app_wallpaper);
    let size = target * (bounds.size() / target).min_elem();
    let rect = Rect::from_min_size(
        egui::pos2(bounds.left(), bounds.center().y - size.y * 0.5),
        size,
    );
    let c = colors(ui);
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 11., c.bg);
    let guides = if ready && s.image.is_some() {
        let hit = ui.interact(
            rect,
            ui.id().with("wallpaper-preview"),
            egui::Sense::click_and_drag(),
        );
        hit.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Image,
                true,
                crate::locale::localize("裁切壁纸"),
            )
        });
        adjust(ui, prefs, s.size, hit)
    } else {
        0.
    };
    s.zoom = prefs.zoom;
    s.focal = prefs.focal;
    s.layout = prefs.layout;
    s.app = prefs.app_wallpaper;
    s.blur = prefs.blur_level();
    s.opacity = prefs.opacity.min(100);
    s.protect = prefs.protect;
    s.hidden = prefs.hide_stripes;
    let paper = ready && paint_image(&p, s, rect, 11);
    // While positioning, expose the photograph. Release to see the
    // exact opacity and readability of the working surface again.
    if guides > 0.
        && let Some(ids) = s.image
    {
        let (area, uv) = crop(rect, s.size, s.layout, s.focal, s.zoom);
        p.add(
            egui::epaint::RectShape::filled(area, 11., Color32::WHITE.gamma_multiply(guides))
                .with_texture(ids[0], uv),
        );
    }
    let shades = [stripe(ui, s, paper, 0), stripe(ui, s, paper, 1)];
    let mut text = ui.painter_at(rect.shrink(6.));
    text.set_opacity((1. - guides) * ui.opacity());
    let lines = [
        "$ pwd",
        "/workspace/project",
        "$ git status --short",
        " M  src/main.rs",
        "$ ",
    ];
    for i in 0..((rect.height() - 12.) / 19.) as usize {
        let row = Rect::from_min_size(
            rect.min + egui::vec2(6., 6. + 19. * i as f32),
            egui::vec2((rect.width() - 12.).max(0.), 19.),
        );
        text.rect_filled(row, 0., shades[i % 2]);
        if let Some(line) = lines.get(i) {
            text.text(
                row.left_center() + egui::vec2(5., 0.),
                egui::Align2::LEFT_CENTER,
                line,
                egui::FontId::monospace(12.),
                if i % 2 == 0 { c.primary } else { c.ink },
            );
        }
    }
    grid(&p, rect, guides);
    p.rect_stroke(
        rect,
        11.,
        egui::Stroke::new(1_f32, c.ink.gamma_multiply(0.14)),
        egui::StrokeKind::Inside,
    );
}
fn grid(p: &egui::Painter, rect: Rect, guides: f32) {
    if guides <= 0. {
        return;
    }
    for t in [1. / 3., 2. / 3.] {
        let at = rect.min + rect.size() * t;
        for [a, b] in [
            [
                egui::pos2(rect.left(), at.y),
                egui::pos2(rect.right(), at.y),
            ],
            [
                egui::pos2(at.x, rect.top()),
                egui::pos2(at.x, rect.bottom()),
            ],
        ] {
            p.line_segment(
                [a, b],
                egui::Stroke::new(2_f32, Color32::from_black_alpha(60).gamma_multiply(guides)),
            );
            p.line_segment(
                [a, b],
                egui::Stroke::new(1_f32, Color32::from_white_alpha(160).gamma_multiply(guides)),
            );
        }
    }
}
// A bounded sample at upload time distinguishes photographs with soft tones
// from high-contrast patterns. Panning and typing never read texture pixels.
fn reading_scrim(data: &egui::ColorImage) -> f32 {
    let mut sum = 0.;
    let mut squares = 0.;
    let mut count = 0_f32;
    for pixel in data
        .pixels
        .iter()
        .step_by((data.pixels.len() / 4096).max(1))
    {
        let l = pixel.intensity();
        sum += l;
        squares += l * l;
        count += 1.;
    }
    let sigma = (squares / count - (sum / count).powi(2)).max(0.).sqrt();
    0.79 + 0.12 * ((sigma - 0.18) / 0.25).clamp(0., 1.)
}
/// Worst-case channel bounds for the actual layers. Only default-background
/// terminal cells use this. Explicit ANSI backgrounds and selections win.
pub(crate) fn protected_background(ui: &Ui, photo: bool, bands: [Color32; 2]) -> Option<Color32> {
    let s = surface(ui);
    if !photo && (!s.protect || s.hidden || s.bands.iter().all(|(c, _)| c.is_none())) {
        return None;
    }
    let dark = ui.visuals().dark_mode;
    let bg = colors(ui).bg;
    let under = if photo {
        let extreme = if dark { Color32::WHITE } else { Color32::BLACK };
        bg.lerp_to_gamma(extreme, f32::from(s.image_alpha()) / 255.)
    } else {
        bg
    };
    let mut bound = [under.r(), under.g(), under.b()];
    for layer in bands {
        let mixed = under.blend(layer);
        for (x, n) in bound.iter_mut().zip([mixed.r(), mixed.g(), mixed.b()]) {
            *x = if dark { n.max(*x) } else { n.min(*x) };
        }
    }
    Some(super::srgb(bound))
}
impl Surface {
    fn image_alpha(self) -> u8 {
        // Keep text and controls opaque. Only attenuate the underlying photo.
        let strength = self.opacity.min(100) as f32 / 100.;
        let amount = if self.protect {
            strength * (1. - self.scrim.max(0.82))
        } else {
            strength * 0.32
        };
        (255. * amount).round() as u8
    }
    fn visible(self) -> bool {
        self.image.is_some() && self.image_alpha() != 0
    }
}
/// The navigation rail, folded side panes and child title bars share one
/// tint. Only the background is translucent. Labels never inherit opacity.
pub(crate) fn rail(fill: Color32, paper: bool) -> Color32 {
    if paper {
        fill.gamma_multiply(0.28)
    } else {
        fill
    }
}
pub(crate) fn window_paper(ctx: &Context) -> bool {
    let s = ctx
        .data(|d| d.get_temp::<Surface>(key()))
        .unwrap_or_default();
    s.app && s.visible()
}
pub(crate) fn file_paper(ui: &Ui) -> bool {
    let s = surface(ui);
    s.app && s.visible()
}
/// Apply to the content UI only, never to floating menus, dialogs or ANSI
/// backgrounds. Every table and nested inspector inherits the same material.
pub(crate) fn style_content(ui: &mut Ui) {
    let ink = colors(ui).ink;
    let accent = colors(ui).primary;
    let v = ui.visuals_mut();
    v.faint_bg_color = ink.gamma_multiply(if v.dark_mode { 0.09 } else { 0.055 });
    v.widgets.noninteractive.bg_stroke.color = ink.gamma_multiply(0.14);
    v.selection.bg_fill = accent.gamma_multiply(if v.dark_mode { 0.30 } else { 0.16 });
}
pub(crate) fn workspace_paper(ui: &Ui) -> bool {
    surface(ui).visible()
}
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Layer {
    Window,
    Workspace,
}
/// Window backgrounds precede the panels. Workspace backgrounds are painted
/// after navigation has claimed its space, before the central panel is built.
pub(crate) fn backdrop(ctx: &Context, layer: Layer) -> bool {
    let s = ctx
        .data(|d| d.get_temp::<Surface>(key()))
        .unwrap_or_default();
    if s.app != (layer == Layer::Window) || !s.visible() {
        return false;
    }
    let rect = if layer == Layer::Workspace {
        ctx.available_rect()
    } else {
        ctx.content_rect()
    };
    let painter = ctx
        .layer_painter(egui::LayerId::background())
        .with_clip_rect(rect);
    painter.rect_filled(rect, 0., super::palette(ctx.style().visuals.dark_mode).bg);
    paint_image(&painter, s, rect, 0)
}
#[cfg(test)]
pub(crate) fn paint(ui: &Ui, rect: Rect, radius: u8) -> bool {
    paint_image(&ui.painter_at(rect), surface(ui), rect, radius)
}
fn paint_image(painter: &egui::Painter, s: Surface, rect: Rect, radius: u8) -> bool {
    let Some(id) = s.image else { return false };
    let alpha = s.image_alpha();
    if alpha == 0 || !rect.is_positive() {
        return false;
    }
    let (area, uv) = crop(rect, s.size, s.layout, s.focal, s.zoom);
    // Fit keeps every pixel of the original. Continue behind the empty
    // margins with the softest cover layer, without tinting the image twice.
    if s.layout == 1 && s.app && (area.size() - rect.size()).abs().max_elem() > 0.5 {
        let cover = fit(rect, s.size, 0).1;
        let soft = egui::epaint::RectShape::filled(rect, radius, Color32::from_white_alpha(alpha))
            .with_texture(id[3], cover);
        let (axis, lo, hi) = if area.width() < rect.width() - 0.5 {
            (0, area.left(), area.right())
        } else {
            (1, area.top(), area.bottom())
        };
        let mut leading = rect;
        leading.max[axis] = lo;
        let mut trailing = rect;
        trailing.min[axis] = hi;
        for clip in [leading, trailing] {
            painter.with_clip_rect(clip).add(soft.clone());
        }
    }
    let level = f32::from(s.blur.min(100)) * 0.03;
    let base = (level as usize).min(2);
    // Account for source-over compositing so a change of blur doesn't
    // brighten or darken an opaque photograph.
    let upper = (f32::from(alpha) * (level - base as f32)).round() as u8;
    let lower = (255. * f32::from(alpha - upper) / f32::from(255 - upper)).round() as u8;
    for (texture, weight) in [(id[base], lower), (id[base + 1], upper)] {
        if weight != 0 {
            let tint = Color32::from_white_alpha(weight);
            painter
                .add(egui::epaint::RectShape::filled(area, radius, tint).with_texture(texture, uv));
        }
    }
    true
}

#[test]
fn reading_layout_and_defaults() -> Result<(), Box<dyn std::error::Error>> {
    use crate::model::Book;
    for (legacy, expected) in [(false, 0), (true, 50)] {
        let prefs: Reading =
            serde_json::from_value(serde_json::json!({"wallpaper":"image.jpg","blur":legacy}))?;
        assert!(prefs.use_wallpaper());
        assert_eq!(prefs.blur_level(), expected);
        let new = Reading {
            wallpaper_enabled: Some(false),
            blur_amount: Some(82),
            ..prefs
        };
        let loaded: Reading = serde_json::from_slice(&serde_json::to_vec(&new)?)?;
        assert!(!loaded.use_wallpaper());
        assert_eq!(loaded.blur_level(), 82);
    }
    let sharp = egui::ColorImage::new([2, 1], vec![Color32::WHITE, Color32::BLACK]);
    let calm = egui::ColorImage::new([2, 1], vec![Color32::WHITE; 2]);
    assert!(reading_scrim(&sharp) > 0.90);
    assert!(reading_scrim(&calm) < 0.80);
    let old = serde_json::to_value(Book::default())?;
    assert!(old.get("reading").is_none());
    let mut book: Book = serde_json::from_value(old)?;
    assert!(book.reading == Reading::default());
    let frame = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400., 100.));
    let square = Vec2::splat(200.);
    let (area, uv) = fit(frame, square, 0);
    assert_eq!(area, frame);
    assert_eq!(uv.height(), 0.25);
    assert_eq!(uv.center().y, 0.5);
    let (area, uv) = fit(frame, square, 1);
    assert_eq!(area.width(), 100.);
    assert_eq!(area.center(), frame.center());
    assert_eq!(uv.width(), 1.);
    let (area, uv) = fit(frame, square, 2);
    assert_eq!(area, frame);
    assert_eq!(uv.height(), 1.);
    let (_, uv) = crop(frame, square, 0, [0, 10000], 100);
    assert_eq!(uv.left(), 0.);
    assert_eq!(uv.bottom(), 1.);
    assert_eq!(uv.width(), 0.25);
    assert_eq!(crop(frame, square, 0, [5000; 2], 0), fit(frame, square, 0));
    let mut cache = Cache::default();
    let ctx = Context::default();
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            cache.sync(ctx, &book.reading, None);
            assert_eq!(stripes(ui, false)[1], default_stripe(ui));
            book.reading.color = Some([20, 170, 255]);
            book.reading.tint = 100;
            book.reading.protect = false;
            cache.sync(ctx, &book.reading, None);
            assert_eq!(stripes(ui, false)[1], super::srgb([20, 170, 255]));
            book.reading.odd_color = Some([255, 0, 0]);
            book.reading.odd_tint = 100;
            cache.sync(ctx, &book.reading, None);
            assert_eq!(
                stripes(ui, false),
                [super::srgb([255, 0, 0]), super::srgb([20, 170, 255])]
            );
            book.reading.hide_stripes = true;
            cache.sync(ctx, &book.reading, None);
            assert_eq!(stripes(ui, false), [Color32::TRANSPARENT; 2]);
        });
    });
    let saved: Book = serde_json::from_slice(&serde_json::to_vec(&book)?)?;
    assert!(saved.reading == book.reading);
    Ok(())
}

#[test]
fn reading_crop_stays_inside_source_when_switching_screens() {
    for (w, h) in [(400., 100.), (160., 700.), (1920., 1080.), (1., 1.)] {
        let rect = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(w, h));
        let preview = crop_size(rect.size(), egui::vec2(810., 540.));
        assert!(preview.x <= 558.01 && preview.y <= 335.01);
        assert!((preview.x / preview.y - w / h).abs() < 0.0001);
        for size in [
            Vec2::new(1920., 1200.),
            Vec2::new(900., 1600.),
            Vec2::new(1., 1920.),
        ] {
            for focal in [[0, 0], [4900, 1000], [10000; 2], [u16::MAX; 2]] {
                for zoom in [0, 37, 100, 255] {
                    let (area, uv) = crop(rect, size, 0, focal, zoom);
                    assert_eq!(area, rect);
                    assert!(uv.is_positive());
                    assert!(
                        uv.left() >= 0.
                            && uv.top() >= 0.
                            && uv.bottom() <= 1.00001
                            && uv.right() <= 1.00001
                    );
                }
            }
        }
    }
}
