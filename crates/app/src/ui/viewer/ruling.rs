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
        ui.visuals_mut().selection.bg_fill = theme::text_selection(ui);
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
    /// The native text selection stops at each line's last glyph, leaving a
    /// tiny opaque block on blank rows. Draw selected line breaks to the edge
    /// in a separate translucent layer between the stripes and the glyphs.
    pub fn edit(
        &self,
        ui: &mut Ui,
        edit: egui::TextEdit<'_>,
        base: usize,
        count: usize,
    ) -> egui::text_edit::TextEditOutput {
        let bands = self.reserve();
        let selection = self.reserve();
        let ink = theme::text_selection(ui);
        let previous = std::mem::replace(
            &mut ui.visuals_mut().selection.bg_fill,
            Color32::TRANSPARENT,
        );
        let out = crate::ui::caret::code_edit(ui, edit);
        ui.visuals_mut().selection.bg_fill = previous;
        self.text(bands, &out, base, count);
        if out.response.has_focus()
            && let Some(range) = out.cursor_range.filter(|r| !r.is_empty())
        {
            let [a, b] = range
                .sorted_cursors()
                .map(|c| out.galley.layout_from_cursor(c));
            let mut visible = self.frame.intersect(out.text_clip_rect);
            visible.min.x = visible.min.x.max(out.galley_pos.x);
            let rows = &out.galley.rows[..count.min(out.galley.rows.len())];
            let top = visible.top() - out.galley_pos.y;
            let first = a
                .row
                .max(rows.partition_point(|r| r.rect().bottom() <= top));
            let mut fills = Vec::new();
            for (i, row) in rows.iter().enumerate().take(b.row + 1).skip(first) {
                if i == b.row && b.column == 0 {
                    break;
                }
                let mut rect = row.rect().translate(out.galley_pos.to_vec2());
                if rect.top() >= visible.bottom() {
                    break;
                }
                let x = rect.left();
                rect.min.x = if i == a.row {
                    x + row.x_offset(a.column)
                } else {
                    visible.left()
                };
                rect.max.x = if i == b.row {
                    x + row.x_offset(b.column)
                } else {
                    visible.right()
                };
                let clipped = rect.intersect(visible);
                if clipped.is_positive() {
                    fills.push(Shape::rect_filled(clipped, 0., ink));
                }
            }
            self.painter.set(selection, Shape::Vec(fills));
        }
        out
    }

    fn text(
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

#[test]
fn multiline_drag_preserves_stripes_and_empty_rows() -> crate::ui::ops_lab::TestResult {
    use crate::files::text::Draft;
    let root = std::env::var_os("FDSHELL_PICKER_PREVIEW").map(std::path::PathBuf::from);
    for (theme, name) in [(egui::Theme::Light, "light"), (egui::Theme::Dark, "dark")] {
        let ctx = crate::ui::ops_lab::scene();
        ctx.set_theme(theme);
        let rt = tokio::runtime::Runtime::new()?;
        let mut cap = root
            .as_ref()
            .map(|_| crate::ui::test_frame::Capture::new(&rt, &ctx))
            .transpose()?;
        let mut doc = Draft::new(
            "server {\n    listen 8889;\n    server_name localhost;\n\n    location / {\n        try_files $uri /index.html;\n    }\n}\n",
        )?;
        let mut ends = [egui::Pos2::ZERO; 2];
        let mut expected = Color32::TRANSPARENT;
        for i in 0..6 {
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640., 215.),
                )),
                time: Some(i as f64 * 0.1),
                ..Default::default()
            };
            if i >= 2 {
                let pos = ends[usize::from(i > 2)];
                raw.events.push(egui::Event::PointerMoved(pos));
                if i == 2 || i == 4 {
                    raw.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: i == 2,
                        modifiers: Default::default(),
                    });
                }
            }
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    expected = theme::text_selection(ui);
                    let r = super::editor(ui, egui::Id::new("drag"), &mut doc, "nginx").inner;
                    ends = [(1, 9), (5, 16)].map(|(row, col)| {
                        let l = &r.galley.rows[row];
                        r.galley_pos
                            + l.pos.to_vec2()
                            + egui::vec2(l.x_offset(col), l.height() * 0.5)
                    });
                });
            });
            if i == 5 {
                let mut rects = vec![];
                for shape in &out.shapes {
                    if let Shape::Vec(items) = &shape.shape {
                        for part in items {
                            if let Shape::Rect(r) = part
                                && r.fill == expected
                            {
                                rects.push(r.rect);
                            }
                        }
                    }
                }
                assert_eq!(rects.len(), 5, "{rects:?}");
                assert!(expected.a() < 110 && rects[0].left() > rects[1].left());
                assert!(rects[2].width() > 530. && rects[4].width() < 180.);
                assert!(
                    rects
                        .windows(2)
                        .all(|s| (s[0].bottom() - s[1].top()).abs() < 0.51)
                );
                assert!(!doc.dirty());
            }
            if let (Some(root), Some(cap)) = (&root, &mut cap) {
                let path = root.join(format!("selection-{name}.png"));
                cap.push(&ctx, &out, (i == 5).then_some(path.as_path()))?;
            }
        }
    }
    Ok(())
}
