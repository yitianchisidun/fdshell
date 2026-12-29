//! Icon atlas, vector glyphs and accessible icon buttons.
use super::*;

pub(crate) fn copy_button(ui: &mut Ui, target: egui::Rect) -> egui::Response {
    let button = ui
        .interact(target, ui.id().with("copy"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(localize("复制"));
    icon_background(ui, &button, target);
    paint_glyph(
        ui,
        "copy-path",
        egui::Rect::from_center_size(target.center(), vec2(16., 16.)),
    );
    button.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), localize("复制"))
    });
    button
}
pub(crate) fn glyph(ui: &mut Ui, id: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), egui::Sense::hover());
    paint_glyph(ui, id, rect);
}
// Protocol trademarks are kept in their original colors. All other marks
// share the same stroke geometry with the offline preview.
const PROTOCOLS: [&str; 4] = ["mysql", "postgres", "redis", "docker"];
#[path = "../symbol_sizes.rs"]
mod symbol_sizes;
use symbol_sizes::{BANDS, COLUMNS};

const SHEETS: [(&str, &[u8]); BANDS.len()] = [
    (
        "symbols-16",
        include_bytes!(concat!(env!("OUT_DIR"), "/symbols-16.png")),
    ),
    (
        "symbols-24",
        include_bytes!(concat!(env!("OUT_DIR"), "/symbols-24.png")),
    ),
    (
        "symbols-40",
        include_bytes!(concat!(env!("OUT_DIR"), "/symbols-40.png")),
    ),
];

fn indices() -> &'static std::collections::HashMap<&'static str, usize> {
    static SYMBOLS: std::sync::OnceLock<std::collections::HashMap<&str, usize>> =
        std::sync::OnceLock::new();
    SYMBOLS.get_or_init(|| {
        include_str!("../../assets/symbols.txt")
            .lines()
            .enumerate()
            .filter_map(|(i, line)| line.split_once(' ').map(|(name, _)| (name, i)))
            .collect()
    })
}

#[derive(Clone, Default)]
pub(crate) struct ProtocolMarks(pub Vec<egui::TextureId>);

fn texture(
    ctx: &egui::Context,
    name: &'static str,
    make: impl FnOnce() -> Option<egui::ColorImage>,
) -> Option<egui::TextureHandle> {
    let id = egui::Id::new(("fdshell.icons", name));
    if let Some(handle) = ctx.data(|d| d.get_temp(id)) {
        return Some(handle);
    }
    let image = make()?;
    let handle = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
    // Only the three bundled protocol sheets are eligible to illuminate
    // a moving tab. Never forward user textures or the full symbol atlas.
    if matches!(name, "protocols" | "dm-official" | "mqtt-official") {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<ProtocolMarks>(egui::Id::new("fdshell.protocol-marks"))
                .0
                .push(handle.id())
        });
    }
    ctx.data_mut(|d| d.insert_temp(id, handle.clone()));
    Some(handle)
}

fn png(data: &[u8]) -> Option<egui::ColorImage> {
    crate::raster::decode(data, image::ImageFormat::Png)
}

fn alias(id: &str) -> &str {
    match id {
        "copy-path" => "copy",
        "cell-save" => "save",
        "directory-menu" => "field-more",
        "parent-dir" => "prev-page",
        _ => id,
    }
}

fn symbol_uv(index: usize, pixels: f32) -> (usize, egui::Rect) {
    let rows = indices().len().div_ceil(COLUMNS);
    let band = BANDS
        .windows(2)
        .position(|b| 2. * pixels <= (b[0][1] + b[1][0]) as f32)
        .unwrap_or(BANDS.len() - 1);
    let [lo, hi] = BANDS[band];
    let (side, top) = if 2. * pixels <= (lo + hi) as f32 {
        (lo, 0)
    } else {
        (hi, rows * lo)
    };
    let w = COLUMNS * hi;
    let h = rows * (lo + hi);
    let x = index % COLUMNS * side;
    let y = top + index / COLUMNS * side;
    (
        band,
        egui::Rect::from_min_size(
            egui::pos2(x as f32 / w as f32, y as f32 / h as f32),
            vec2(side as f32 / w as f32, side as f32 / h as f32),
        ),
    )
}

pub(super) fn action_symbol(ui: &Ui, id: &str, rect: egui::Rect, ink: Color32) -> bool {
    if matches!(id, "mqtt" | "dm") {
        let (key, bytes): (_, &[u8]) = if id == "dm" {
            ("dm-official", include_bytes!("../../assets/dm.png"))
        } else {
            ("mqtt-official", include_bytes!("../../assets/mqtt.png"))
        };
        let Some(mark) = texture(ui.ctx(), key, || png(bytes)) else {
            return false;
        };
        let tint = if ui.is_enabled() {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(110)
        };
        let square = egui::Rect::from_center_size(
            rect.center(),
            egui::Vec2::splat(rect.width().min(rect.height())),
        );
        if id == "dm" && ui.visuals().dark_mode {
            ui.painter().rect_filled(square, 4., tint);
        }
        ui.painter().image(
            mark.id(),
            square,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
            tint,
        );
        return true;
    }
    let Some(&index) = indices().get(alias(id)) else {
        return false;
    };
    if !ui.is_rect_visible(rect) {
        return true;
    }
    let pixels = rect.width().min(rect.height()) * ui.ctx().pixels_per_point();
    let (band, uv) = symbol_uv(index, pixels);
    let (key, data) = SHEETS[band];
    let Some(atlas) = texture(ui.ctx(), key, || png(data)) else {
        return false;
    };
    let square = egui::Rect::from_center_size(
        rect.center(),
        egui::Vec2::splat(rect.width().min(rect.height())),
    );
    ui.painter().image(atlas.id(), square, uv, ink);
    true
}

pub(super) fn paint_glyph(ui: &Ui, id: &str, rect: egui::Rect) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let palette = theme::colors(ui);
    let ink = if !ui.is_enabled() {
        palette.muted.gamma_multiply(0.55)
    } else {
        match alias(id) {
            "trash" | "empty-table" => palette.failure,
            "publish" | "copy" | "save" | "copy-ddl" | "clone-table" | "new-query" => palette.blue,
            "redis-db" | "key" => palette.rose,
            "rabbitmq" => palette.warn,
            "rocketmq" => palette.sky,
            "queues" => palette.blue,
            "hash" => hash::tones(ui).2,
            "routine" | "function" | "folder" | "folder-plus" => palette.gold,
            "sql" => palette.blue,
            "grid" => palette.literal,
            "view" => palette.word,
            "query" => palette.flag,
            _ => ui.visuals().text_color(),
        }
    };
    if action_symbol(ui, id, rect, ink) {
        return;
    }
    if let Some(index) = PROTOCOLS.iter().position(|name| *name == id)
        && let Some(atlas) = texture(ui.ctx(), "protocols", || {
            Some(egui::ColorImage::from_rgba_premultiplied(
                [256, 64],
                include_bytes!("../../assets/protocols.rgba"),
            ))
        })
    {
        let x = index as f32 * 0.25;
        let uv = egui::Rect::from_min_max(egui::pos2(x + 0.002, 0.), egui::pos2(x + 0.248, 1.));
        let tint = if ui.is_enabled() {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(110)
        };
        ui.painter().image(atlas.id(), rect, uv, tint);
    } else {
        // Never display a product or protocol logo for an unknown action.
        ui.painter().circle_stroke(
            rect.center(),
            rect.width() * 0.31,
            egui::Stroke::new(1_f32, ink),
        );
    }
}

#[test]
fn symbols_cover_menus_and_stay_in_the_atlas() -> Result<(), &'static str> {
    let atlas = png(include_bytes!("../../assets/symbols.png")).ok_or("icon atlas")?;
    assert_eq!(
        png(include_bytes!("../../assets/mqtt.png"))
            .ok_or("MQTT logo")?
            .size,
        [32, 32]
    );
    assert_eq!(alias("dm"), "dm");
    assert_eq!(
        png(include_bytes!("../../assets/dm.png"))
            .ok_or("DM logo")?
            .size,
        [144, 144]
    );
    let [w, h] = atlas.size;
    assert_eq!(w, COLUMNS * 48);
    assert_eq!(
        h,
        indices().len().div_ceil(COLUMNS) * BANDS.iter().flatten().sum::<usize>()
    );
    for id in [
        "redis-db",
        "clock",
        "copy",
        "copy-path",
        "copy-ddl",
        "clone-table",
        "save",
        "cell-save",
        "sync-schema",
        "sync-data",
        "new-query",
        "reload",
        "trash",
        "download",
        "upload",
        "paste",
        "plan",
        "compress",
        "new-table",
        "edit-data",
        "empty-table",
        "view-off",
        "permissions",
        "parent-dir",
        "directory-menu",
        "follow",
        "pause-folder",
        "transfer",
        "row-add",
    ] {
        assert!(indices().contains_key(alias(id)), "{id}");
    }
    let mut top = 0;
    let rows = indices().len().div_ceil(COLUMNS);
    for (band, scales) in BANDS.into_iter().enumerate() {
        let small = png(SHEETS[band].1).ok_or("sheet")?;
        let [sw, sh] = small.size;
        for size in scales {
            for (name, index) in indices() {
                let (actual, uv) = symbol_uv(*index, size as f32);
                assert_eq!(actual, band);
                let x = (uv.min.x * sw as f32).round() as usize;
                let y = (uv.min.y * sh as f32).round() as usize;
                assert!(x + size <= sw && y + size <= sh);
                let original_x = index % COLUMNS * size;
                let original_y = top + index / COLUMNS * size;
                let mut visible = false;
                for r in 0..size {
                    let from = (original_y + r) * w + original_x;
                    let to = (y + r) * sw + x;
                    let pixels = &small.pixels[to..to + size];
                    assert_eq!(pixels, &atlas.pixels[from..from + size], "{name} {size}");
                    visible |= pixels.iter().any(|p| p.a() > 128);
                }
                assert!(visible, "{name} {size}");
            }
            top += rows * size;
        }
    }
    assert!(!indices().contains_key("logo"));
    Ok(())
}
pub(super) fn icon_background(ui: &Ui, hit: &egui::Response, rect: egui::Rect) {
    theme::surface(ui, rect, hit, None, false, theme::RADIUS);
}
pub(crate) fn icon_button(ui: &mut Ui, id: &str, label: &str, size: egui::Vec2) -> egui::Response {
    let (_, hit) = ui.allocate_exact_size(size, egui::Sense::click());
    paint_icon_button(ui, hit, id, label)
}

pub(super) fn paint_icon_button(
    ui: &Ui,
    hit: egui::Response,
    id: &str,
    label: &str,
) -> egui::Response {
    let r = hit.rect;
    icon_background(ui, &hit, r);
    let side = if r.width() >= 30. { 18. } else { theme::ICON };
    paint_glyph(
        ui,
        id,
        egui::Rect::from_center_size(r.center(), vec2(side, side)),
    );
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
    hit.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}
pub(super) fn badge(ui: &mut Ui, id: &str) {
    glyph(ui, id, 24.);
}

pub(super) fn close_button(ui: &mut Ui) -> egui::Response {
    icon_button(
        ui,
        "dismiss",
        localize("关闭"),
        egui::Vec2::splat(theme::ICON_BUTTON),
    )
}
