//! Spatial arrangements of rectangular patches. No workspace or GPU dependencies.
pub mod chart;
pub mod space;
use glam::{Mat4, Vec2, Vec3, Vec4};
use space::Band;
use std::f32::consts::PI;

#[derive(Clone, Copy)]
pub enum Surface {
    Wall,
    Globe,
}
#[derive(Clone, Copy)]
pub struct Lens {
    pub surface: Surface,
    pub aspect: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
}

fn globe_span(count: usize) -> f32 {
    (2.65 / (count as f32).sqrt()).min(1.65)
}

fn page_width(span: f32, aspect: f32) -> f32 {
    span * aspect.min(1.35) / 1.35
}

impl Lens {
    pub(crate) const GLOBE_DISTANCE: f32 = 3.6;
    pub(crate) const GLOBE_FOCAL: f32 = 2.55;

    pub fn globe_transform(self) -> Mat4 {
        let k = Self::GLOBE_FOCAL * self.zoom;
        Mat4::from_cols(Vec4::X * (k / self.aspect), Vec4::Y * k, Vec4::new(0., 0., -0.9, -1.), Vec4::new(0., 0., -0.025, 0.))
            * Mat4::from_translation(-Vec3::Z * Self::GLOBE_DISTANCE)
            * Mat4::from_rotation_x(self.pitch)
            * Mat4::from_rotation_y(-self.yaw)
    }

    /// A patch maps a centred unit quad (Y up) to homogeneous clip space.
    pub fn patch(self, i: usize, n: usize, aspect: f32) -> Option<Mat4> {
        if i >= n || !(aspect > 0. && self.aspect > 0. && self.zoom > 0.) {
            return None;
        }
        let (p, right, up, span) = match self.surface {
            Surface::Wall => {
                let step = 0.52f32.min(PI * 1.23 / n as f32);
                let limit = step * (n - 1) as f32 * 0.5;
                let theta = step * i as f32 - limit - self.yaw.clamp(-limit, limit);
                let (s, c) = theta.sin_cos();
                if c <= 0.05 {
                    return None;
                }
                (Vec3::new(s, self.pitch, -c), Vec3::new(c, 0., s), Vec3::Y, 1.9 * (0.5 * step).tan())
            }
            Surface::Globe => {
                let basis = Band::GLOBE.slot(i, n).page(Mat4::from_rotation_x(self.pitch), self.yaw);
                let normal = basis.z_axis.truncate();
                let centre = normal - Vec3::Z * Self::GLOBE_DISTANCE;
                if normal.dot(-centre) <= 0.02 {
                    return None;
                }
                (centre, basis.x_axis.truncate(), basis.y_axis.truncate(), globe_span(n))
            }
        };
        let width = page_width(span, aspect);
        let k = self.zoom
            * match self.surface {
                Surface::Wall => 1.32,
                Surface::Globe => Self::GLOBE_FOCAL,
            };
        let clip = |v: Vec3| Vec4::new(v.x * k / self.aspect, v.y * k, -v.z * 0.9, -v.z);
        let mut origin = clip(p);
        origin.z -= 0.025;
        let m = Mat4::from_cols(clip(right * width), clip(up * (width / aspect)), Vec4::Z, origin);
        let extent = (m.x_axis.abs() + m.y_axis.abs()) * 0.5;
        if origin.w <= extent.w + 0.03 || origin.x.abs() > origin.w + extent.x + extent.w || origin.y.abs() > origin.w + extent.y + extent.w
        {
            return None;
        }
        Some(m)
    }
}

/// Invert the same projective transform the vertex shader receives.
pub fn hit(m: Mat4, at: Vec2) -> Option<(Vec2, f32)> {
    let row = |c: Vec4| c.truncate().truncate() - at * c.w;
    let (x, y, b) = (row(m.x_axis), row(m.y_axis), -row(m.w_axis));
    let det = x.perp_dot(y);
    if det.abs() < 1e-8 {
        return None;
    }
    let p = Vec2::new(b.perp_dot(y), x.perp_dot(b)) / det;
    if p.abs().max_element() > 0.5 {
        return None;
    }
    let w = m.x_axis.w * p.x + m.y_axis.w * p.y + m.w_axis.w;
    (w > 0.).then_some((Vec2::new(0.5 + p.x, 0.5 - p.y), w))
}

/// Select the frontmost patch, preserving draw order on depth ties.
/// Handles can be sparse, repeated or unrelated to a workspace.
pub fn nearest<'a, T>(patches: impl IntoIterator<Item = (T, &'a [f32; 16])>, at: [f32; 2]) -> Option<(T, [f32; 2])> {
    let mut best = f32::INFINITY;
    let mut result = None;
    for (id, transform) in patches {
        if let Some((uv, depth)) = hit(Mat4::from_cols_array(transform), Vec2::from_array(at)) {
            if depth < best {
                result = Some((id, uv.to_array()));
                best = depth;
            }
        }
    }
    result
}

fn patch_region(bounds: [f32; 4], rect: [f32; 4]) -> Option<(Vec2, Vec2)> {
    let [x, y, r, b] = bounds;
    let origin = Vec2::new(x, y);
    let span = Vec2::new(r, b) - origin;
    let lo = (Vec2::new(rect[0], rect[1]) - origin) / span;
    let hi = (Vec2::new(rect[2], rect[3]) - origin) / span;
    if !lo.is_finite() || !hi.is_finite() || span.min_element() <= 0. {
        return None;
    }
    let lo = lo.max(Vec2::ZERO);
    let hi = hi.min(Vec2::ONE);
    if !lo.cmplt(hi).all() {
        return None;
    }
    Some((lo, hi))
}

fn corners(m: Mat4, lo: Vec2, hi: Vec2) -> Option<[(Vec2, f32); 4]> {
    let mut points = [(Vec2::ZERO, 0.); 4];
    for (point, (u, v)) in points.iter_mut().zip([(lo.x, lo.y), (hi.x, lo.y), (hi.x, hi.y), (lo.x, hi.y)]) {
        let p = m * Vec4::new(u - 0.5, 0.5 - v, 0., 1.);
        if !p.is_finite() || p.w <= 0. {
            return None;
        }
        *point = (p.truncate().truncate() / p.w, p.w);
    }
    Some(points)
}

/// Keep thin slivers that the keyboard's interior probes may miss. All
/// patches use the same perspective depth convention and opaque quads.
pub fn preview_visible<'a>(clip: &[f32; 16], bounds: [f32; 4], rect: [f32; 4], blockers: impl IntoIterator<Item = &'a [f32; 16]>) -> bool {
    let Some((lo, hi)) = patch_region(bounds, rect) else { return false };
    let Some(points) = corners(Mat4::from_cols_array(clip), lo, hi) else { return true };
    if [Vec2::X, Vec2::NEG_X, Vec2::Y, Vec2::NEG_Y].iter().any(|axis| points.iter().all(|(p, _)| p.dot(*axis) > 1.)) {
        return false;
    }
    // A convex blocker covering every corner covers the whole quad.
    // Reciprocal depth varies affinely, so strict front order at all
    // corners is sufficient. Leave ties and joint coverage live.
    !blockers.into_iter().any(|other| {
        let m = Mat4::from_cols_array(other);
        points.iter().all(|&(at, depth)| {
            hit(m, at).is_some_and(|(uv, w)| uv.min_element() > 1e-5 && uv.max_element() < 1. - 1e-5 && w < depth - 1e-4)
        })
    })
}

/// Visible screen envelope of a patch-local region, in top-left viewport units.
/// Reject a hidden envelope when none of its interior samples hit this patch.
pub fn target(clip: &[f32; 16], bounds: [f32; 4], rect: [f32; 4], mut front: impl FnMut([f32; 2]) -> bool) -> Option<[f32; 4]> {
    let (lo, hi) = patch_region(bounds, rect)?;
    let m = Mat4::from_cols_array(clip);
    let mut min = Vec2::ONE;
    let mut max = Vec2::NEG_ONE;
    for (ndc, _) in corners(m, lo, hi)? {
        min = min.min(ndc);
        max = max.max(ndc);
    }
    min = min.max(Vec2::NEG_ONE);
    max = max.min(Vec2::ONE);
    if !min.cmplt(max).all() {
        return None;
    }
    for y in [0.5, 0.15, 0.85] {
        for x in [0.5, 0.15, 0.85] {
            let at = min + (max - min) * Vec2::new(x, y);
            if let Some((uv, _)) = hit(m, at) {
                if uv.cmpge(lo).all() && uv.cmple(hi).all() && front(at.to_array()) {
                    return Some([(min.x + 1.) * 0.5, (1. - max.y) * 0.5, (max.x + 1.) * 0.5, (1. - min.y) * 0.5]);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn placement_clips_at_viewport_and_rejects_hidden_regions() {
        let matrix = Mat4::from_translation(Vec3::new(0.75, 0., 0.)).to_cols_array();
        let page = [0., 0., 100., 100.];
        assert_eq!(target(&matrix, page, page, |_| true), Some([0.625, 0.25, 1., 0.75]));
        assert_eq!(target(&matrix, page, page, |_| false), None);
        assert_eq!(target(&matrix, page, [80., 0., 100., 50.], |_| true), None);
        assert_eq!(target(&matrix, page, [0., 0., 50., 50.], |_| true), Some([0.625, 0.25, 0.875, 0.5]));
        assert_eq!(target(&matrix, [0.; 4], page, |_| true), None);
    }
    #[test]
    fn overlapping_patches_pick_the_nearest_surface_in_either_order() {
        let near = Mat4::IDENTITY.to_cols_array();
        let far = (Mat4::IDENTITY * 2.0).to_cols_array();
        for panels in [[("back", &far), ("front", &near)], [("front", &near), ("back", &far)]] {
            assert_eq!(nearest(panels, [0.125, -0.25]), Some(("front", [0.625, 0.75])));
            assert_eq!(nearest(panels, [0.8, 0.]), None);
        }
        assert_eq!(nearest([(42, &near), (7, &near)], [0., 0.]).unwrap().0, 42);
    }
    #[test]
    fn preview_culling_keeps_exposed_edges_and_depth_ties() {
        let page = [0., 0., 1., 1.];
        let tile = [0.1, 0.1, 0.9, 0.9];
        let near = Mat4::IDENTITY.to_cols_array();
        let far = (Mat4::IDENTITY * 2.).to_cols_array();
        let partial = Mat4::from_translation(Vec3::X * 0.101).to_cols_array();
        let missed = Mat4::from_translation(Vec3::X * 1.401).to_cols_array();
        assert!(!preview_visible(&far, page, tile, [&near]));
        assert!(!preview_visible(&missed, page, tile, []));
        assert!(preview_visible(&far, page, tile, [&partial]));
        assert!(preview_visible(&near, page, tile, [&far]));
        assert!(preview_visible(&far, page, tile, [&far]));
    }

    #[test]
    fn every_sampled_front_tile_requests_a_preview() {
        let page = [0., 0., 1., 1.];
        for surface in [Surface::Wall, Surface::Globe] {
            for zoom in [0.5, 1., 6.] {
                for step in -5..=5 {
                    let lens = Lens { surface, zoom, aspect: 1.6, yaw: step as f32 * 0.63, pitch: 0.21 };
                    let panels: Vec<_> = (0..24).filter_map(|i| lens.patch(i, 24, 1.2).map(|m| m.to_cols_array())).collect();
                    for y in 0..15 {
                        for x in 0..24 {
                            let at = [(x as f32 + 0.5) / 12. - 1., (y as f32 + 0.5) / 7.5 - 1.];
                            if let Some((index, uv)) = nearest(panels.iter().enumerate(), at) {
                                let [u, v] = uv.map(|s| (s * 8.).floor() / 8.);
                                let others = panels.iter().enumerate().filter(|(j, _)| *j != index).map(|(_, m)| m);
                                assert!(preview_visible(&panels[index], page, [u, v, u + 0.125, v + 0.125], others));
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn projected_picks_follow_motion() {
        for surface in [Surface::Wall, Surface::Globe] {
            for n in [1, 4, 16, 48, 128] {
                let mut seen = vec![false; n];
                for step in -36..=36 {
                    for (i, visible) in seen.iter_mut().enumerate() {
                        for pitch in [-1.2, 0., 1.2] {
                            let lens = Lens { surface, aspect: 1.7, yaw: step as f32 * std::f32::consts::TAU / 72., pitch, zoom: 1. };
                            let Some(m) = lens.patch(i, n, 1.4) else { continue };
                            for (x, y) in [(-0.4, 0.3), (0., 0.), (0.2, -0.4)] {
                                let p = m * Vec4::new(x, y, 0., 1.);
                                let ndc = p.truncate().truncate() / p.w;
                                if ndc.abs().max_element() > 1. {
                                    continue;
                                }
                                let (uv, depth) = hit(m, ndc).unwrap();
                                assert!(uv.distance(Vec2::new(x + 0.5, 0.5 - y)) < 0.001 && (depth - p.w).abs() < 0.001);
                                *visible = true;
                            }
                        }
                    }
                }
                assert!(seen.iter().all(|x| *x));
            }
        }
    }
}
