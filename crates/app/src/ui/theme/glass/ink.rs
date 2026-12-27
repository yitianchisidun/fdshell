//! Project a glyph once. Never sample the desktop or duplicate the font atlas.
//! The glyph's texture coordinates, colour, and logical hit box stay unchanged.
use crate::egui::{Pos2, Rect, Shape, Vec2, epaint::ClippedShape, vec2};
use std::sync::Arc;

/// The offscreen renderer is private to the lens. Never register a user
/// texture with the main renderer or retain text from unrelated workspaces.
pub(super) const SOURCE: crate::egui::TextureId = crate::egui::TextureId::User(1);

/// Avoid replacing the environment or warning colour with the selection tint.
pub(super) fn ordinary(t: &crate::egui::epaint::TextShape, p: &super::super::Palette) -> bool {
    let c = t
        .override_text_color
        .or_else(|| {
            t.galley
                .job
                .sections
                .first()
                .map(|s| s.format.color)
                .filter(|c| *c != crate::egui::Color32::PLACEHOLDER)
        })
        .unwrap_or(t.fallback_color);
    [
        p.primary,
        p.heading,
        p.ink,
        p.segment_label,
        crate::egui::Color32::PLACEHOLDER,
    ]
    .contains(&c)
}

/// Pack a native-resolution RGBA run under the backdrop. A long tab is
/// clipped to this crop, never dropped because it crosses a crop boundary.
pub(super) fn segment_plane(
    scene: &mut Vec<ClippedShape>,
    labels: &[ClippedShape],
    (atlas, ppp): ([usize; 2], f32),
    (region, face): (Rect, Rect),
    height_px: u32,
    marks: &[crate::egui::TextureId],
    palette: &super::super::Palette,
) -> bool {
    use crate::egui::epaint::{Mesh, tessellator::Tessellator};
    let shift = vec2(0., height_px as f32 / ppp) - region.min.to_vec2();
    let mut tess = Tessellator::new(ppp, Default::default(), atlas, Vec::new());
    let start = scene.len();
    let mut remaining = 4096;
    for job in labels {
        let clip = job.clip_rect.intersect(region);
        if !clip.is_positive() || !clip.intersects(job.shape.visual_bounding_rect()) {
            continue;
        }
        let mut mesh = Mesh::default();
        match &job.shape {
            Shape::Text(t)
                if t.angle == 0.
                    && t.galley.rows.len() == 1
                    && t.galley.num_vertices <= remaining =>
            {
                tess.tessellate_text(t, &mut mesh);
                // A trailing shoulder can still overlap a neighbour after
                // release. Give the accent only to a title whose centre is
                // under the lens. Other titles still refract in their own ink.
                let title = if face.contains(job.shape.visual_bounding_rect().center()) {
                    palette.primary
                } else {
                    palette.segment_label
                };
                for v in &mut mesh.vertices {
                    if [
                        palette.primary,
                        palette.segment_label,
                        palette.heading,
                        palette.ink,
                    ]
                    .contains(&v.color)
                    {
                        v.color = title;
                    }
                }
                mesh.texture_id = SOURCE;
            }
            Shape::Mesh(m) if m.vertices.len() == 4 && marks.contains(&m.texture_id) => {
                mesh = (**m).clone()
            }
            Shape::Circle(_) | Shape::Path(_) | Shape::LineSegment { .. } | Shape::Rect(_) => {
                tess.tessellate_shape(job.shape.clone(), &mut mesh);
            }
            Shape::Text(_) => {
                scene.truncate(start);
                return false;
            }
            _ => continue,
        }
        if mesh.vertices.len() > remaining {
            scene.truncate(start);
            return false;
        }
        remaining -= mesh.vertices.len();
        mesh.translate(shift);
        scene.push(ClippedShape {
            clip_rect: clip.translate(shift),
            shape: Shape::mesh(mesh),
        });
    }
    scene.len() > start
}

/// Move complete local runs into a transparent, pixel-aligned layer. The
/// caller suppresses them only if the GPU callback succeeds. Runs clipped
/// by the capture bounds keep their full native foreground.
pub(super) fn light_field(
    scene: &mut Vec<ClippedShape>,
    jobs: &[ClippedShape],
    (size, ppp): ([usize; 2], f32),
    region: Rect,
    face: Rect,
    clip_rect: Rect,
    marks: &[crate::egui::TextureId],
) -> Vec<usize> {
    use crate::egui::epaint::{Mesh, tessellator::Tessellator};
    let mut tess = Tessellator::new(ppp, Default::default(), size, Vec::new());
    let mut taken = Vec::new();
    let bounds = face.expand(6.);
    let flat = face.shrink(14.);
    let mut budget = 1024;
    for (index, job) in jobs.iter().take(256).enumerate() {
        let clip = job.clip_rect.intersect(region);
        if !clip.is_positive() {
            continue;
        }
        let rect = job.shape.visual_bounding_rect();
        if !rect.intersects(clip.intersect(bounds))
            || flat.contains_rect(rect)
            || rect.height() > 32.
        {
            continue;
        }
        let mut mesh = Mesh::default();
        match &job.shape {
            Shape::Text(t)
                if t.angle == 0. && t.galley.rows.len() == 1 && t.galley.num_vertices <= 512 =>
            {
                tess.tessellate_text(t, &mut mesh);
                mesh.texture_id = SOURCE;
            }
            Shape::Mesh(m)
                if m.vertices.len() == 4
                    && rect.width().max(rect.height()) <= 24.
                    && marks.contains(&m.texture_id) =>
            {
                mesh = (**m).clone()
            }
            Shape::Circle(_) | Shape::Path(_) | Shape::LineSegment { .. }
                if rect.width() <= 26. =>
            {
                tess.tessellate_shape(job.shape.clone(), &mut mesh);
            }
            _ => continue,
        }
        if mesh.vertices.len() > budget {
            break;
        }
        let visible = mesh.calc_bounds().intersect(job.clip_rect);
        if !visible.is_positive() || !clip_rect.intersect(region).contains_rect(visible) {
            continue;
        }
        taken.push(index);
        budget -= mesh.vertices.len();
        mesh.translate(-region.min.to_vec2());
        scene.push(ClippedShape {
            clip_rect: clip.translate(-region.min.to_vec2()),
            shape: Shape::mesh(mesh),
        });
    }
    taken
}

const BAND: f32 = 10.5;
const BEND: f32 = 1.86;

fn project(p: Pos2, r: Rect, radius: f32) -> Vec2 {
    let v = p - r.center();
    let q = v.abs() - r.size() * 0.5 + Vec2::splat(radius);
    let corner = q.max(Vec2::ZERO);
    let length = corner.length();
    let d = length + q.x.max(q.y).min(0.) - radius;
    let w = (1. - (d + 1.25).abs() / BAND).max(0.);
    if w <= 0. {
        return Vec2::ZERO;
    }
    let normal = if length > 0. {
        corner / length
    } else if q.x > q.y {
        Vec2::X
    } else {
        Vec2::Y
    };
    let normal = normal * vec2(v.x.signum(), v.y.signum());
    normal * (-BEND * w * w * (3. - 2. * w))
}

pub(super) fn refract(jobs: &mut [ClippedShape], r: Rect, radius: f32, clip: Rect, strength: f32) {
    let area = r.expand(BAND).intersect(clip);
    let flat = r.shrink(BAND + 2.);
    // Bounded by the visible navigation strip, independent of log/table size.
    for job in jobs.iter_mut().take(256) {
        if !job.clip_rect.intersects(area) {
            continue;
        }
        // Atlas icons move as a single textured quad. Keep the source UVs;
        // projecting separate colour copies would make a blurry icon.
        if let Shape::Mesh(m) = &mut job.shape
            && m.vertices.len() == 4
            && m.texture_id != crate::egui::TextureId::default()
        {
            let bounds = m.calc_bounds();
            if area.intersects(bounds) && bounds.width().max(bounds.height()) <= 24. {
                let center = bounds.center();
                let scale = (r.shrink(1.).signed_distance_to_pos(center) / -5.).clamp(0., 1.);
                for v in &mut Arc::make_mut(m).vertices {
                    v.pos +=
                        (project(v.pos, r, radius) + (v.pos - center) * (scale * 0.085)) * strength;
                }
            }
        }
        let Shape::Text(t) = &mut job.shape else {
            continue;
        };
        if t.angle != 0. || t.galley.rows.len() != 1 || t.galley.num_vertices > 512 {
            continue;
        }
        let bounds = t.visual_bounding_rect();
        if !bounds.intersects(area)
            || !job.clip_rect.intersect(area).intersects(bounds)
            || flat.contains_rect(bounds)
        {
            continue;
        }
        let row = &t.galley.rows[0];
        let origin = t.pos + row.pos.to_vec2();
        let glyphs = row.visuals.glyph_vertex_range.clone();
        if !row.visuals.mesh.vertices[glyphs.clone()]
            .iter()
            .any(|v| project(origin + v.pos.to_vec2(), r, radius) != Vec2::ZERO)
        {
            continue;
        }
        let row = &mut Arc::make_mut(&mut t.galley).rows[0];
        let mesh = &mut Arc::make_mut(&mut row.row).visuals.mesh;
        for v in &mut mesh.vertices[glyphs] {
            v.pos += project(origin + v.pos.to_vec2(), r, radius) * strength;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::egui::pos2;
    #[test]
    fn edge_moves_without_folding_or_shifting_center() {
        let r = Rect::from_min_size(pos2(0., 0.), vec2(104., 32.));
        assert_eq!(project(r.center(), r, 9.), Vec2::ZERO);
        assert_eq!(project(pos2(120., 16.), r, 9.), Vec2::ZERO);
        for (axis, h) in [(Vec2::X, 52.), (Vec2::Y, 16.)] {
            let mut last = f32::NEG_INFINITY;
            for i in -800..800 {
                let offset = i as f32 / 10.;
                let shift = project(r.center() + axis * offset, r, 9.);
                assert!(shift.length() <= BEND + 0.001);
                if offset == h {
                    assert!(shift.dot(axis) < -1.);
                }
                let x = offset + shift.dot(axis);
                assert!(x > last);
                last = x;
            }
        }
    }
}
