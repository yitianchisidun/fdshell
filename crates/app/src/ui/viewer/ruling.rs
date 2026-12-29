//! Fixed gutter and alternating bands for remote text. Everything here is
//! paint-only, outside the buffer, cursor mapping and clipboard selection.
use crate::ui::theme;
use eframe::egui::{self, Color32, Painter, Rect, Shape, Ui, pos2};

pub(in crate::ui) struct Ruling {
    frame: Rect,
    pub left: f32,
    relative: bool,
    painter: Painter,
    stripe: [Color32; 2],
    ink: Color32,
}
impl Ruling {
    pub fn new(ui: &Ui, total: usize, relative: bool) -> Self {
        let frame = ui.available_rect_before_wrap().intersect(ui.clip_rect());
        let digits = total.max(1).ilog10() as usize + 1 + usize::from(relative);
        let left = (digits.max(3) as f32 * 8. + 23.).min(116.);
        let palette = theme::colors(ui);
        Self {
            frame,
            left: if frame.width() >= left + 80. {
                left
            } else {
                10.
            },
            relative,
            painter: ui.painter_at(frame),
            stripe: theme::reading_stripes(ui),
            ink: palette.muted,
        }
    }

    // Reserve space in the scrolled child but keep the gutter in viewport
    // coordinates, even when viewing the far end of a long line.
    pub fn clip(&self, ui: &mut Ui) {
        let mut clip = ui.clip_rect();
        clip.min.x = clip.min.x.max(self.frame.left() + self.left - 5.);
        ui.set_clip_rect(clip);
    }

    pub fn reserve(&self) -> egui::layers::ShapeIdx {
        self.painter.add(Shape::Noop)
    }
    pub fn draw(
        &self,
        slot: egui::layers::ShapeIdx,
        lines: impl Iterator<Item = (usize, f32, f32)>,
    ) {
        let mut bands = Vec::new();
        for (i, top, bottom) in lines {
            if top >= self.frame.bottom() {
                break;
            }
            if bottom <= self.frame.top() {
                continue;
            }
            let rect = Rect::from_min_max(
                pos2(self.frame.left(), top),
                pos2(self.frame.right(), bottom),
            );
            if self.stripe[i % 2] != Color32::TRANSPARENT {
                bands.push(Shape::rect_filled(rect, 0., self.stripe[i % 2]));
            }
            if self.left > 10. {
                let label = if self.relative {
                    format!("+{}", i + 1)
                } else {
                    (i + 1).to_string()
                };
                self.painter.text(
                    pos2(rect.left() + self.left - 13., rect.center().y),
                    egui::Align2::RIGHT_CENTER,
                    label,
                    egui::FontId::monospace(theme::CAPTION),
                    self.ink,
                );
            }
        }
        self.painter.set(slot, Shape::Vec(bands));
    }
    pub fn text(
        &self,
        slot: egui::layers::ShapeIdx,
        out: &egui::text_edit::TextEditOutput,
        base: usize,
        count: usize,
    ) {
        let origin = out.galley_pos.y;
        let rows = &out.galley.rows[..count.min(out.galley.rows.len())];
        let start = rows.partition_point(|r| origin + r.rect().bottom() <= self.frame.top());
        self.draw(
            slot,
            rows[start..].iter().enumerate().map(|(i, row)| {
                let r = row.rect();
                (base + start + i, origin + r.top(), origin + r.bottom())
            }),
        );
    }
}
