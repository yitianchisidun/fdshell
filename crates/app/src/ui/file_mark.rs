//! File and transfer icons. A suffix changes presentation only, never permissions.
use eframe::egui::{Rect, Stroke, Ui, vec2};
use std::{collections::HashMap, sync::OnceLock};

#[derive(Clone, Copy)]
struct Format {
    icon: &'static str,
    language: &'static str,
    color: &'static str,
    letter: &'static str,
    brand: Option<usize>,
}
fn format(name: &str) -> Option<Format> {
    static TYPES: OnceLock<HashMap<&str, Format>> = OnceLock::new();
    let types = TYPES.get_or_init(|| {
        let mut map = HashMap::new();
        for row in include_str!("file_types.txt").lines() {
            let mut parts = row.split_ascii_whitespace();
            if let (Some(icon), Some(language), Some(color), Some(letter)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                map.extend(parts.map(|suffix| {
                    (
                        suffix,
                        Format {
                            icon,
                            language,
                            color,
                            letter,
                            brand: letter.strip_prefix('@').and_then(|name| {
                                BRANDS.split_ascii_whitespace().position(|b| b == name)
                            }),
                        },
                    )
                }));
            }
        }
        map
    });
    // Full names take precedence over suffixes (a.out, Cargo.lock).
    // Reuse a stack key so mixed case and unknown files need no allocation.
    let lookup = |s: &str, exact: bool| {
        let mut key = [b'@'; 33];
        let start = usize::from(exact);
        let bytes = key.get_mut(..start + s.len())?;
        bytes[start..].copy_from_slice(s.as_bytes());
        bytes.make_ascii_lowercase();
        types.get(std::str::from_utf8(bytes).ok()?).copied()
    };
    if let Some(hit) = lookup(name, true) {
        return Some(hit);
    }
    let suffix = name.rsplit('.').next()?;
    let hit = lookup(suffix, false);
    if matches!(
        hit,
        Some(Format {
            icon: "archive" | "backup",
            ..
        })
    ) {
        return hit;
    }
    if name.ends_with(|c: char| c.is_ascii_digit()) {
        let mut base = name;
        while let Some((stem, n)) = base.rsplit_once(['.', '-', '_']) {
            if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
                break;
            }
            base = stem;
        }
        if base.len() < name.len() {
            match lookup(base.rsplit('.').next()?, false) {
                Some(f) if f.icon == "log" || f.icon == "library" => return Some(f),
                _ => {}
            }
        }
    }
    let prefix = |s: &str| {
        name.get(..s.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(s))
    };
    if prefix(".env.") || prefix(".envrc.") {
        types.get("env").copied()
    } else if prefix("dockerfile.") {
        types.get("dockerfile").copied()
    } else if prefix("nginx.conf.") {
        types.get("nginxfile").copied()
    } else {
        hit
    }
}
pub(super) fn language(name: &str) -> Option<&'static str> {
    format(name).map(|f| f.language).filter(|lang| *lang != "-")
}
const BRANDS: &str = include_str!("file_icons.txt");
fn brand(ui: &Ui, rect: Rect, index: usize, name: &str) {
    use eframe::egui::{self, Color32, pos2};
    let key = egui::Id::new("fdshell.file.atlas");
    let Some(texture) = ui
        .ctx()
        .data(|d| d.get_temp::<egui::TextureHandle>(key))
        .or_else(|| {
            let raw = image::load_from_memory_with_format(
                include_bytes!("file_icons.png"),
                image::ImageFormat::Png,
            )
            .ok()?
            .into_rgba8();
            let size = [raw.width() as usize, raw.height() as usize];
            let handle = ui.ctx().load_texture(
                "file-icons",
                egui::ColorImage::from_rgba_unmultiplied(size, &raw),
                Default::default(),
            );
            ui.ctx().data_mut(|d| d.insert_temp(key, handle.clone()));
            Some(handle)
        })
    else {
        super::paint_glyph(ui, "file", rect);
        return;
    };
    if ui.visuals().dark_mode
        && matches!(
            name,
            "@rust"
                | "@toml"
                | "@gradle"
                | "@markdown"
                | "@yaml"
                | "@xml"
                | "@lua"
                | "@ssh"
                | "@apachekafka"
                | "@latex"
                | "@composer"
                | "@mysql"
                | "@mariadb"
                | "@ansible"
                | "@perl"
        )
    {
        ui.painter()
            .rect_filled(rect, 3., super::theme::colors(ui).ink);
    }
    let rows = texture.size()[1] as f32 / 48.;
    let x = (index % 8) as f32;
    let y = (index / 8) as f32;
    let uv = Rect::from_min_max(pos2(x / 8., y / rows), pos2((x + 1.) / 8., (y + 1.) / rows));
    ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
}
pub(super) fn paint(ui: &Ui, name: &str, dir: bool, rect: Rect) {
    paint_entry(ui, name, dir, false, rect);
}

fn entry_format(name: &str, executable: bool) -> Option<Format> {
    format(name).or_else(|| executable.then(|| format("exe")).flatten())
}

pub(super) fn paint_entry(ui: &Ui, name: &str, dir: bool, executable: bool, rect: Rect) {
    let Some(format) = (!dir).then(|| entry_format(name, executable)).flatten() else {
        super::paint_glyph(ui, if dir { "folder" } else { "file" }, rect);
        return;
    };
    if let Some(index) = format.brand {
        brand(ui, rect, index, format.letter);
        return;
    }
    let kind = format.icon;
    let painter = ui.painter();
    let colors = super::theme::colors(ui);
    let fill = match format.color {
        "dev" => colors.dev,
        "gold" => colors.gold,
        "blue" => colors.blue,
        "muted" => colors.muted,
        "sky" => colors.sky,
        "test" => colors.test,
        "rose" => colors.rose,
        "success" => colors.success,
        "prod" => colors.prod,
        "flag" => colors.flag,
        "word" => colors.word,
        "warn" => colors.warn,
        _ => colors.focus,
    };
    let k = rect.width() / 24.;
    let pos = |x: f32, y: f32| rect.min + vec2(x * k, y * k);
    let pen = Stroke::new((k * 1.65).max(1.), fill);
    let tint = fill.gamma_multiply(0.105);
    let line = |points: &[(u8, u8)]| {
        for pair in points.windows(2) {
            let at = |(x, y): (u8, u8)| pos(x as f32, y as f32);
            painter.line_segment([at(pair[0]), at(pair[1])], pen);
        }
    };
    // Standalone silhouettes stay distinct even with color filters enabled.
    match kind {
        "app" | "script" | "batch" => {
            let frame = Rect::from_min_max(pos(1., 3.), pos(23., 21.));
            painter.rect(
                frame,
                (3. * k).round() as u8,
                tint,
                pen,
                eframe::egui::StrokeKind::Inside,
            );
            line(&[(2, 8), (22, 8)]);
            if kind == "app" {
                painter.add(eframe::egui::Shape::convex_polygon(
                    vec![pos(10., 10.), pos(16., 14.), pos(10., 18.)],
                    fill,
                    Stroke::NONE,
                ));
            } else {
                line(&[(6, 11), (9, 14), (6, 17)]);
                line(&[(12, 17), (17, 17)]);
            }
            return;
        }
        "history" => {
            painter.circle_stroke(rect.center(), 9. * k, pen);
            line(&[(12, 6), (12, 12), (16, 15)]);
            return;
        }
        "archive" => {
            let frame = Rect::from_min_max(pos(4., 1.), pos(20., 23.));
            painter.rect(
                frame,
                (3. * k).round() as u8,
                tint,
                pen,
                eframe::egui::StrokeKind::Inside,
            );
            for (x, y) in [(9, 4), (12, 7), (9, 10), (12, 13)] {
                line(&[(x, y), (x + 3, y)]);
            }
            line(&[(10, 16), (14, 16), (14, 19), (10, 19), (10, 16)]);
            return;
        }
        _ => {}
    }
    let sheet = [(4, 2), (14, 2), (20, 8), (20, 22), (4, 22)];
    painter.add(eframe::egui::Shape::convex_polygon(
        sheet.map(|(x, y)| pos(x as f32, y as f32)).to_vec(),
        tint,
        pen,
    ));
    line(&[(14, 2), (14, 8), (20, 8)]);
    if kind == "log" {
        for y in [11, 15, 19] {
            painter.circle_filled(pos(7.5, y as f32), k, fill);
            line(&[(10, y), (17, y)]);
        }
        return;
    }
    let pos = |x: f32, y: f32| pos(12. + (x - 12.) * 0.78, 14. + (y - 12.) * 0.72);
    if format.letter != "-" {
        let size = if format.letter.len() > 1 { 12. } else { 16. };
        painter.text(
            pos(12., 12.),
            eframe::egui::Align2::CENTER_CENTER,
            format.letter,
            eframe::egui::FontId::proportional(size * k * 0.78),
            pen.color,
        );
        return;
    }
    let line = |points: &[(u8, u8)]| {
        for pair in points.windows(2) {
            let at = |(x, y): (u8, u8)| pos(x.into(), y.into());
            painter.line_segment([at(pair[0]), at(pair[1])], pen);
        }
    };
    match kind {
        "env" => {
            line(&[(6, 12), (9, 9), (12, 12), (9, 15), (6, 12)]);
            line(&[(12, 12), (19, 12)]);
            line(&[(17, 12), (17, 15)]);
        }
        "csv" => {
            line(&[(6, 6), (18, 6), (18, 18), (6, 18), (6, 6)]);
            line(&[(6, 10), (18, 10)]);
            line(&[(6, 14), (18, 14)]);
            line(&[(10, 6), (10, 18)]);
        }
        "lock" => {
            line(&[(6, 10), (18, 10), (18, 18), (6, 18), (6, 10)]);
            line(&[(9, 10), (9, 7), (11, 5), (13, 5), (15, 7), (15, 10)]);
            line(&[(12, 13), (12, 15)]);
        }
        "sql" => {
            line(&[
                (6, 7),
                (12, 5),
                (18, 7),
                (18, 17),
                (12, 19),
                (6, 17),
                (6, 7),
                (12, 9),
                (18, 7),
            ]);
            line(&[(6, 12), (12, 14), (18, 12)]);
        }
        "package" => {
            line(&[
                (5, 8),
                (12, 5),
                (19, 8),
                (19, 16),
                (12, 19),
                (5, 16),
                (5, 8),
                (12, 11),
                (19, 8),
            ]);
            line(&[(12, 11), (12, 19)]);
        }
        "image" => {
            line(&[(5, 17), (10, 11), (13, 14), (16, 11), (19, 16)]);
            painter.circle_filled(pos(15., 7.), 1.5 * k, pen.color);
        }
        "code" => {
            line(&[(8, 9), (5, 12), (8, 15)]);
            line(&[(16, 9), (19, 12), (16, 15)]);
            line(&[(13, 6), (11, 18)]);
        }
        "config" => {
            line(&[(6, 9), (18, 9)]);
            line(&[(6, 15), (18, 15)]);
            line(&[(10, 7), (10, 11)]);
            line(&[(14, 13), (14, 17)]);
        }
        "library" | "sheet" | "slides" => {
            line(&[(6, 7), (18, 7), (18, 16), (6, 16), (6, 7)]);
            match kind {
                "library" => line(&[(6, 10), (18, 10)]),
                "sheet" => {
                    line(&[(6, 12), (18, 12)]);
                    line(&[(12, 7), (12, 16)]);
                }
                _ => line(&[(9, 19), (15, 19)]),
            }
        }
        "pdf" => line(&[(7, 17), (12, 6), (14, 13), (18, 15), (8, 14)]),
        "audio" => {
            line(&[(7, 16), (10, 16), (10, 8), (16, 6), (16, 14), (13, 14)]);
        }
        "video" => line(&[(9, 7), (17, 12), (9, 17), (9, 7)]),
        "data" => {
            line(&[
                (6, 7),
                (12, 5),
                (18, 7),
                (18, 17),
                (12, 19),
                (6, 17),
                (6, 7),
                (12, 9),
                (18, 7),
            ]);
            line(&[(6, 12), (12, 14), (18, 12)]);
        }
        "key" => {
            painter.circle_stroke(pos(14., 10.), 3.5 * k, pen);
            line(&[(12, 12), (6, 18)]);
            line(&[(8, 16), (10, 18)]);
        }
        _ => {
            line(&[(7, 8), (17, 8)]);
            line(&[(7, 12), (17, 12)]);
            line(&[(7, 16), (13, 16)]);
        }
    }
}
#[test]
fn common_types_are_case_insensitive() -> Result<(), Box<dyn std::error::Error>> {
    let kind = |name: &str| format(name).map(|f| f.icon);
    let atlas = image::load_from_memory(include_bytes!("file_icons.png"))?;
    assert_eq!(atlas.width(), 384);
    assert_eq!(
        atlas.height() as usize,
        BRANDS.split_ascii_whitespace().count().div_ceil(8) * 48
    );
    let mut seen = std::collections::HashSet::new();
    for row in include_str!("file_types.txt").lines() {
        let mut parts = row.split_ascii_whitespace();
        let group = parts.next();
        for ext in parts.skip(3) {
            assert!(seen.insert(ext), "{ext}");
            let test_name = ext
                .strip_prefix('@')
                .map_or_else(|| format!("file.{ext}"), str::to_string);
            assert_eq!(kind(&test_name), group);
            let mapped = format(&test_name).ok_or("unknown file type")?;
            assert_eq!(mapped.letter.starts_with('@'), mapped.brand.is_some());
        }
    }
    for (name, expected) in [
        ("app.EXE", "app"),
        ("x.tar.gz", "archive"),
        ("a.PnG", "image"),
        (".env", "env"),
        (".env.production", "env"),
        ("dockerfile.dev", "docker"),
        ("Cargo.toml", "cargo"),
        ("Jenkinsfile", "jenkins"),
        ("a.out", "app"),
        (".viminfo", "vim"),
        (".mysql_history", "mysql_history"),
        (".lesshst", "history"),
        ("app.LOG-2026-12-31", "log"),
        ("messages-20261231", "log"),
        ("app.log.202612300000", "log"),
        ("app.log.202612300000.gz", "archive"),
        ("libicu.so.2.3", "library"),
        ("nginx.conf.bak", "backup"),
        ("app.log.1", "log"),
        ("app.yaml", "yaml"),
        ("Makefile", "build"),
        ("test.SQL", "sql"),
        ("project.rs", "rust"),
    ] {
        assert_eq!(kind(name), Some(expected));
    }
    assert_eq!(
        entry_format("service-agent", true).map(|f| f.icon),
        Some("app")
    );
    assert_eq!(entry_format("run.sh", true).map(|f| f.icon), Some("script"));
    assert_eq!(kind("no_suffix"), None);
    assert_eq!(kind("file.unknown"), None);
    Ok(())
}
