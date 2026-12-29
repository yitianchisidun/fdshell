//! Preserve every byte for lookups, clipboard and accessibility. Only presentation
//! distinguishes colon-separated components at stable depths, even after clipping.
use super::{Ui, egui};
use crate::ui::theme;
use std::sync::Arc;

fn identifier(part: &str) -> bool {
    let s = part
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(part);
    !s.is_empty()
        && (s.bytes().all(|b| b.is_ascii_digit())
            || (s.len() >= 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            || (s.len() == 36
                && s.bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })))
}

fn spans(key: &str) -> (&str, &str, &str) {
    let mut end = key.len();
    for part in key.rsplit(':') {
        let start = end - part.len();
        if !part.is_empty() && !identifier(part) {
            return (&key[..start], part, &key[end..]);
        }
        end = start.saturating_sub(1);
    }
    ("", "", key)
}

pub(super) fn segment_color(ui: &Ui, depth: usize) -> egui::Color32 {
    let p = theme::colors(ui);
    let colors = [
        p.word, p.literal, p.blue, p.gold, p.flag, p.sky, p.rose, p.dev, p.test,
    ];
    colors[depth % colors.len()]
}

pub(super) fn depth(prefix: &str) -> usize {
    prefix.bytes().filter(|&b| b == b':').count()
}

fn append_segments(
    ui: &Ui,
    job: &mut egui::text::LayoutJob,
    font: &egui::FontId,
    mut layer: usize,
    text: &str,
) {
    let mut it = text.split(':').peekable();
    let divider = theme::colors(ui).muted;
    while let Some(part) = it.next() {
        if !part.is_empty() {
            job.append(
                part,
                0.,
                egui::TextFormat::simple(font.clone(), segment_color(ui, layer)),
            );
        }
        if it.peek().is_some() {
            job.append(":", 0., egui::TextFormat::simple(font.clone(), divider));
            layer += 1;
        }
    }
}

pub(in crate::ui) fn key_label(
    ui: &Ui,
    key: &str,
    width: f32,
    size: f32,
    layer: usize,
) -> (Arc<egui::Galley>, bool) {
    let p = theme::colors(ui);
    let (namespace, label, id) = spans(key);
    let font = egui::FontId::monospace(size);
    let make = |skip: usize, shortened: Option<&str>| {
        let mut job = egui::text::LayoutJob {
            text: String::with_capacity(key.len() - skip + 3),
            sections: Vec::with_capacity(9),
            ..Default::default()
        };
        if skip != 0 {
            job.append("…", 0., egui::TextFormat::simple(font.clone(), p.muted));
        }
        let base = layer + depth(&key[..skip]);
        if let Some(id) = shortened {
            let lead = &key[skip..namespace.len() + label.len()];
            append_segments(ui, &mut job, &font, base, lead);
            append_segments(ui, &mut job, &font, base + depth(lead), id);
        } else {
            append_segments(ui, &mut job, &font, base, &key[skip..]);
        }
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let full = make(0, None);
    if full.size().x <= width {
        return (full, false);
    }
    // A long UUID or digest must not push the business name out of view.
    if id.len() > 16 && id.is_ascii() && !label.is_empty() {
        let short = format!("{}…{}", &id[..7], &id[id.len() - 6..]);
        for skip in [0, namespace.len()] {
            let abbreviated = make(skip, Some(&short));
            if abbreviated.size().x <= width {
                return (abbreviated, true);
            }
        }
    }
    // Use actual glyph positions so mixed CJK and ASCII fit the same column.
    // Keep the distinguishing tail visible even when many keys share a long prefix.
    let ellipsis = ui.fonts_mut(|f| f.glyph_width(&font, '…'));
    let threshold = full.size().x - width + ellipsis + 1.;
    let skip = full
        .rows
        .first()
        .map_or(0, |r| r.glyphs.partition_point(|g| g.pos.x < threshold));
    let offset = key
        .char_indices()
        .nth(skip)
        .map_or(key.len(), |(pos, _)| pos);
    // Avoid starting with a dangling fragment of a namespace segment.
    let skip = namespace
        .get(offset..)
        .and_then(|s| s.find(':'))
        .filter(|n| *n <= 10)
        .map_or(offset, |n| offset + n);
    (make(skip, None), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn depth_is_stable_when_clipped_or_shown_in_the_tree() {
        let ctx = egui::Context::default();
        for mode in [egui::Theme::Light, egui::Theme::Dark] {
            ctx.set_theme(mode);
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut job = egui::text::LayoutJob::default();
                    let font = egui::FontId::monospace(13.);
                    let raw = "edge:station:devices:0128:中文:one:two:three:four";
                    append_segments(ui, &mut job, &font, 0, raw);
                    assert_eq!(job.text, raw);
                    let set: std::collections::HashSet<_> = job
                        .sections
                        .iter()
                        .step_by(2)
                        .map(|s| s.format.color)
                        .collect();
                    assert_eq!(set.len(), 9);
                    let mut short = egui::text::LayoutJob::default();
                    append_segments(
                        ui,
                        &mut short,
                        &font,
                        depth("edge:station:"),
                        "devices:0128",
                    );
                    assert_eq!(short.sections[0].format.color, job.sections[4].format.color);
                    assert_eq!(short.sections[2].format.color, job.sections[6].format.color);
                    assert_eq!(short.sections[1].format.color, theme::colors(ui).muted);
                });
            });
        }
    }
    #[test]
    fn complete_key_keeps_all_delimiters() {
        for (key, parts) in [
            ("app::users:007", ("app::", "users", ":007")),
            ("k:", ("", "k", ":")),
            ("{42}:任务:005:3", ("{42}:", "任务", ":005:3")),
            (
                "a:session:143c9d08-2783-4c6d-afb4-141c0037a365",
                ("a:", "session", ":143c9d08-2783-4c6d-afb4-141c0037a365"),
            ),
            ("::", ("", "", "::")),
            ("startup", ("", "startup", "")),
            ("0089", ("", "", "0089")),
        ] {
            assert_eq!(spans(key), parts);
        }
    }
}
