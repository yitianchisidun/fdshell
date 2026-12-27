//! The application mark and custom lettering have a common baseline and scale.
use super::{chrome, theme};
use eframe::egui::{self, Color32, Context, Painter, Rect, TextureHandle, Ui, vec2};

const WORD_RATIO: f32 = 172. / 41.;
// The f and d overlap horizontally, as do the two curved l terminals.
const STOPS: [f32; 6] = [0., 51., 80., 111., 143., 172.];

#[derive(Clone)]
pub(super) struct Brand {
    pub(super) mark: TextureHandle,
    pub(super) word: TextureHandle,
}
impl Brand {
    pub(super) fn load(ctx: &Context, side: f32) -> Option<Self> {
        // Bilinear filtering alone drops whole strokes when reducing 82 px to 17.
        // Resample only when the physical target changes, never on animation frames.
        let px = (side * ctx.pixels_per_point()).round().clamp(16., 128.) as u32;
        let key = egui::Id::new(("fdshell.brand", px));
        if let Some(pair) = ctx.data(|d| d.get_temp(key)) {
            return Some(pair);
        }
        let mark = chrome::icon();
        let raw = image::RgbaImage::from_raw(mark.width, mark.height, mark.rgba)?;
        let mark = image::imageops::resize(&raw, px, px, image::imageops::FilterType::Triangle);
        let mark = egui::ColorImage::from_rgba_unmultiplied([px as usize; 2], &mark);
        let word = image::load_from_memory_with_format(
            include_bytes!("../../assets/wordmark.png"),
            image::ImageFormat::Png,
        )
        .ok()?
        .into_rgba8();
        let alpha = image::GrayImage::from_fn(word.width(), word.height(), |x, y| {
            image::Luma([word[(x, y)][3]])
        });
        let h = (px as f32 * 0.565).round() as u32;
        let w = Self::width(h as f32).round() as u32;
        let mask = image::imageops::resize(&alpha, w, h, image::imageops::FilterType::Triangle);
        let word = egui::ColorImage::new(
            [w as usize, h as usize],
            mask.into_raw()
                .into_iter()
                .map(Color32::from_white_alpha)
                .collect(),
        );
        let pair = Self {
            mark: ctx.load_texture("app-icon", mark, egui::TextureOptions::LINEAR),
            word: ctx.load_texture("wordmark", word, egui::TextureOptions::LINEAR),
        };
        ctx.data_mut(|d| d.insert_temp(key, pair.clone()));
        Some(pair)
    }

    pub(super) fn width(height: f32) -> f32 {
        height * WORD_RATIO
    }

    pub(super) fn paint_mark(&self, painter: &Painter, rect: Rect, opacity: f32) {
        painter.image(
            self.mark.id(),
            rect,
            Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
            Color32::WHITE.gamma_multiply(opacity),
        );
    }

    pub(super) fn paint_word(
        &self,
        painter: &Painter,
        left: egui::Pos2,
        height: f32,
        color: Color32,
        progress: f32,
    ) -> f32 {
        let index = (progress.clamp(0., 1.) * (STOPS.len() - 1) as f32).round() as usize;
        let fraction = STOPS[index] / 172.;
        let width = Self::width(height) * fraction;
        if width > 0. {
            let rect = Rect::from_min_size(left - vec2(0., height / 2.), vec2(width, height));
            painter.image(
                self.word.id(),
                rect,
                Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(fraction, 1.)),
                color,
            );
        }
        width
    }
}

pub(super) fn identity(ui: &mut Ui, left: egui::Pos2, side: f32, show_word: bool) {
    if let Some(brand) = Brand::load(ui.ctx(), side) {
        let mark = Rect::from_center_size(left + vec2(side / 2., 0.), vec2(side, side));
        brand.paint_mark(ui.painter(), mark, 1.);
        if show_word {
            brand.paint_word(
                ui.painter(),
                left + vec2(side * 1.3, 0.),
                side * 0.565,
                theme::colors(ui).heading,
                1.,
            );
        }
    }
}

#[test]
fn brand_is_cached_at_display_scale_and_remains_legible() -> Result<(), &'static str> {
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let ctx = Context::default();
        ctx.set_pixels_per_point(scale);
        let _ = ctx.run(Default::default(), |_| {});
        let brand = Brand::load(&ctx, 30.).ok_or("brand")?;
        let again = Brand::load(&ctx, 30.).ok_or("cache")?;
        assert_eq!(brand.mark.id(), again.mark.id());
        assert_eq!(brand.word.id(), again.word.id());
        assert_eq!(brand.mark.size()[0], (30. * scale).round() as usize);
        assert!((brand.word.size()[1] as f32 - 17. * scale).abs() <= 1.);
        assert!(STOPS.windows(2).all(|w| w[0] < w[1]));
    }
    Ok(())
}
