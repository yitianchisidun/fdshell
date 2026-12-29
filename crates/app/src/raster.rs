//! Bounded decoding for local artwork and remote file previews.
use crate::egui::{Color32, ColorImage};
use image::{ColorType, ImageDecoder, ImageFormat, ImageReader, Limits};

pub(crate) fn decode(bytes: &[u8], format: ImageFormat) -> Option<ColorImage> {
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp
    ) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(48 * 1024 * 1024);
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), format);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || w.saturating_mul(h) > 4_194_304 {
        return None;
    }
    let size = [w as usize, h as usize];
    let n = size[0] * size[1];
    let len = decoder.total_bytes();
    limits.reserve(len.max(n as u64 * 4)).ok()?;
    decoder.set_limits(limits).ok()?;
    let kind = decoder.color_type();
    if !matches!(
        kind,
        ColorType::Rgb8 | ColorType::Rgba8 | ColorType::L8 | ColorType::La8
    ) {
        // Preserve the decoder's conversion rules for high bit depths.
        let raw = image::DynamicImage::from_decoder(decoder)
            .ok()?
            .into_rgba8();
        return Some(ColorImage::from_rgba_unmultiplied(size, &raw));
    }
    let mut out = ColorImage::filled(size, Color32::TRANSPARENT);
    let buf = out.as_raw_mut();
    decoder
        .read_image(buf.get_mut(..usize::try_from(len).ok()?)?)
        .ok()?;
    // Expand the packed prefix backwards so no unread pixel gets overwritten.
    // ColorImage uses premultiplied color, including zero RGB for zero alpha.
    match kind {
        ColorType::Rgba8 => {
            for pixel in &mut out.pixels {
                let [r, g, b, a] = pixel.to_array();
                if a != 255 {
                    *pixel = Color32::from_rgba_unmultiplied(r, g, b, a);
                }
            }
        }
        ColorType::Rgb8 => {
            for i in (0..n).rev() {
                let j = 3 * i;
                let rgba = [buf[j], buf[j + 1], buf[j + 2], 255];
                buf[4 * i..4 * i + 4].copy_from_slice(&rgba);
            }
        }
        ColorType::L8 | ColorType::La8 => {
            let stride = usize::from(kind.bytes_per_pixel());
            for i in (0..n).rev() {
                let j = stride * i;
                let l = buf[j];
                let a = if stride == 2 { buf[j + 1] } else { 255 };
                let rgba = Color32::from_rgba_unmultiplied(l, l, l, a).to_array();
                buf[4 * i..4 * i + 4].copy_from_slice(&rgba);
            }
        }
        _ => return None,
    }
    Some(out)
}

/// Local wallpaper decoder. Reject network/device paths and bound input as well
/// as decoded pixels. Read via a buffer instead of retaining the encoded file.
pub(crate) fn wallpaper(path: &std::path::Path, side: usize) -> Option<image::DynamicImage> {
    use std::io::BufReader;
    if !path.is_absolute() {
        return None;
    }
    #[cfg(windows)]
    if !matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    const MAX: u64 = 32 * 1024 * 1024;
    if !meta.is_file() || meta.len() > MAX {
        return None;
    }
    read_wallpaper(BufReader::new(file), side)
}

pub(crate) fn alpine(side: usize) -> Option<image::DynamicImage> {
    read_wallpaper(
        std::io::Cursor::new(&include_bytes!("../assets/alpine.jpg")[..]),
        side,
    )
}

fn read_wallpaper(
    input: impl std::io::BufRead + std::io::Seek,
    side: usize,
) -> Option<image::DynamicImage> {
    let mut reader = ImageReader::new(input).with_guessed_format().ok()?;
    if !matches!(
        reader.format()?,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::Bmp
    ) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || w.saturating_mul(h) > 16_777_216
        || decoder.total_bytes() > 64 * 1024 * 1024
    {
        return None;
    }
    let rotation = decoder.orientation().ok()?;
    let image = image::DynamicImage::from_decoder(decoder).ok()?;
    let limit = side.clamp(1, 1920) as u32;
    let mut image = if w.max(h) > limit || w * h > 2_304_000 {
        let scale = (limit as f64 / w.max(h) as f64).min((2_304_000. / f64::from(w * h)).sqrt());
        image.thumbnail(
            (w as f64 * scale).max(1.) as u32,
            (h as f64 * scale).max(1.) as u32,
        )
    } else {
        image
    };
    image.apply_orientation(rotation);
    Some(image)
}

pub(crate) fn pixels(image: image::DynamicImage) -> ColorImage {
    let rgba = image.into_rgba8();
    ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    )
}

/// Precompute progressively softer, smaller textures once on the decode
/// worker. Dragging only changes the mix of two adjacent levels.
pub(crate) fn wallpaper_layers(
    file: Option<&std::path::Path>,
    side: usize,
) -> Option<[ColorImage; 4]> {
    let source = match file {
        Some(path) => wallpaper(path, side)?,
        None => alpine(side)?,
    };
    let layer = |side, sigma| {
        let small = source.thumbnail(side, side);
        pixels(small.fast_blur(sigma))
    };
    let soft = layer(720, 1.6);
    let medium = layer(480, 4.);
    let strong = layer(240, 7.);
    Some([pixels(source), soft, medium, strong])
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageBuffer};
    #[test]
    fn every_pixel_matches_original_converter() -> Result<(), Box<dyn std::error::Error>> {
        let rgba = DynamicImage::ImageRgba8(ImageBuffer::from_fn(257, 23, |x, y| {
            image::Rgba([x as u8, (x + y) as u8, (y * 7) as u8, (x * 3 + y) as u8])
        }));
        for (format, source) in [
            (ImageFormat::Png, DynamicImage::ImageLuma8(rgba.to_luma8())),
            (
                ImageFormat::Png,
                DynamicImage::ImageLumaA8(rgba.to_luma_alpha8()),
            ),
            (ImageFormat::Png, DynamicImage::ImageRgb8(rgba.to_rgb8())),
            (
                ImageFormat::Png,
                DynamicImage::ImageRgba16(rgba.to_rgba16()),
            ),
            (ImageFormat::Jpeg, DynamicImage::ImageRgb8(rgba.to_rgb8())),
            (ImageFormat::Bmp, DynamicImage::ImageRgb8(rgba.to_rgb8())),
            (ImageFormat::Png, rgba),
        ] {
            let mut cursor = std::io::Cursor::new(Vec::new());
            source.write_to(&mut cursor, format)?;
            let bytes = cursor.get_ref();
            let expected = image::load_from_memory_with_format(bytes, format)?.into_rgba8();
            let actual = decode(bytes, format).ok_or("bounded decoder failed")?;
            assert_eq!(
                actual,
                ColorImage::from_rgba_unmultiplied([257, 23], &expected)
            );
            assert!(
                decode(&bytes[..bytes.len() / 2], format).is_none() || format == ImageFormat::Jpeg
            );
        }
        Ok(())
    }
}
