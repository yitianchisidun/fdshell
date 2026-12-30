//! Fixed gutter and alternating bands for remote text. Everything here is
//! paint-only, outside the buffer, cursor mapping and clipboard selection.
use crate::ui::theme;
use eframe::egui::{self, Color32, Painter, Rect, Shape, Ui, pos2};

const INSET: f32 = 12.;

#[derive(Clone, Copy)]
pub(in crate::ui) struct Gutter {
    pub left: f32,
}

impl Gutter {
    pub fn new(ui: &Ui, total: usize, relative: bool, width: f32) -> Self {
        let digits = (total.max(1).ilog10() + 1).max(2) + u32::from(relative);
        let cell = ui.fonts_mut(|f| f.glyph_width(&egui::FontId::monospace(theme::CAPTION), '0'));
        let left = (cell * digits as f32).ceil() + 3. * INSET;
        Self {
            left: if width >= left + 64. { left } else { INSET },
        }
    }

    fn divider(self) -> f32 {
        self.left - INSET
    }

    pub fn paint(self, painter: &Painter, frame: Rect, color: Color32) {
        if self.divider() > 0. {
            painter.vline(frame.left() + self.divider(), frame.y_range(), (1., color));
        }
    }

    pub fn label(self, painter: &Painter, row: Rect, label: String, ink: Color32) {
        if self.divider() > 0. {
            painter.text(
                pos2(row.left() + self.divider() - INSET, row.center().y),
                egui::Align2::RIGHT_CENTER,
                label,
                egui::FontId::monospace(theme::CAPTION),
                ink,
            );
        }
    }
}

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
        let gutter = Gutter::new(ui, total, relative, frame.width());
        let palette = theme::colors(ui);
        let painter = ui.painter_at(frame);
        gutter.paint(&painter, frame, palette.line);
        Self {
            frame,
            left: gutter.left,
            relative,
            painter,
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
            let gutter = Gutter { left: self.left };
            if self.stripe[i % 2] != Color32::TRANSPARENT {
                let mut band = rect;
                band.min.x += gutter.divider() + 1.;
                bands.push(Shape::rect_filled(band, 0., self.stripe[i % 2]));
            }
            let label = if self.relative {
                format!("+{}", i + 1)
            } else {
                (i + 1).to_string()
            };
            gutter.label(&self.painter, rect, label, self.ink);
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

#[cfg(test)]
#[test]
fn gutter_keeps_equal_padding_and_accounts_for_relative_rows() {
    let ctx = egui::Context::default();
    crate::ui::ops_lab::frame(&ctx, vec![], |ui| {
        let new = |n, relative| Gutter::new(ui, n, relative, 420.);
        assert_eq!(new(1, false).left, new(99, false).left);
        assert_eq!(new(99, true).left, new(100, false).left);
        assert!(new(100, false).left > new(99, false).left);
        assert!(new(999_999_999, false).left > new(65536, false).left);
        assert_eq!(Gutter::new(ui, 120, false, 60.).left, INSET);
    });
}
