//! A tessellated map from page coordinates into a perspective view.
//! One mesh serves drawing, placement bounds, preview demand and picking.
use super::space::{cell_triangles, Page};
use super::{patch_region, Mat4, Vec2, Vec3};
use std::ops::Range;

#[derive(Default)]
pub struct Chart {
    // Native mesh format: position (clip x, clip y, -w), normal, atlas UV, RGB.
    pub vertices: Vec<[f32; 11]>,
    pub indices: Vec<u32>,
    faces: Vec<Face>,
    patches: Vec<Patch>,
}

/// One retained surface per observer. The embedding key must cover every
/// input to the map except the atlas and ordered rectangles, checked here.
/// Content inside those rectangles can change without changing the mesh.
#[derive(Default)]
pub struct RetainedChart<K> {
    key: Option<(K, [f32; 4])>,
    chart: Chart,
    revision: u64,
}

impl<K: PartialEq> RetainedChart<K> {
    pub fn prepare(
        &mut self,
        key: K,
        atlas: [f32; 4],
        pages: impl ExactSizeIterator<Item = [f32; 4]> + Clone,
        mut embed: impl FnMut(&mut Chart, &K, usize, [f32; 4], [f32; 4]),
    ) -> u64 {
        let count = pages.len();
        if self.key.as_ref().is_some_and(|(k, a)| *k == key && *a == atlas)
            && self.chart.patches.len() == count
            && self.chart.patches.iter().map(|p| p.page).eq(pages.clone())
        {
            return self.revision;
        }
        self.key = None;
        self.chart.clear();
        for page in pages {
            embed(&mut self.chart, &key, count, page, atlas);
        }
        self.key = Some((key, atlas));
        // Zero denotes a host with no resident buffers. The host may skip
        // intermediate preparations (e.g. demand before a drag is dispatched).
        self.revision = self.revision.wrapping_add(1).max(1);
        self.revision
    }

    pub fn chart(&self) -> &Chart {
        &self.chart
    }

    pub fn visibility(&self) -> impl Iterator<Item = bool> + '_ {
        self.chart.patches.iter().map(|p| !p.faces.is_empty())
    }
}

struct Patch {
    surface: Option<(Page, Mat4)>,
    page: [f32; 4],
    faces: Range<usize>,
    min: Vec2,
    max: Vec2,
}

struct Face {
    uv: [Vec2; 3],
    ndc: [Vec2; 3],
    inverse_w: Vec3,
    lo: Vec2,
    hi: Vec2,
}

pub(crate) fn weights(p: Vec2, [a, b, c]: [Vec2; 3]) -> Option<Vec3> {
    let d = (b - a).perp_dot(c - a);
    if d.abs() < 1e-12 {
        return None;
    }
    let y = (p - a).perp_dot(c - a) / d;
    let z = (b - a).perp_dot(p - a) / d;
    let v = Vec3::new(1. - y - z, y, z);
    (v.min_element() >= -1e-5).then_some(v)
}

// A world-space mount and its atlas triangle reach clip space through
// different matrix products. At a silhouette even a one-ULP roundoff
// can put the projected mount outside the last front-facing triangle.
const CLIP_SLOP: f32 = 2. * f32::EPSILON;

fn on_edge(p: Vec2, tri: [Vec2; 3]) -> Option<Vec3> {
    let mut best = CLIP_SLOP * CLIP_SLOP;
    let mut hit = None;
    for (i, j) in [(0, 1), (1, 2), (2, 0)] {
        let edge = tri[j] - tri[i];
        let t = ((p - tri[i]).dot(edge) / edge.length_squared()).clamp(0., 1.);
        let distance = (tri[i] + edge * t).distance_squared(p);
        if distance <= best {
            best = distance;
            let mut w = Vec3::ZERO;
            w[i] = 1. - t;
            w[j] = t;
            hit = Some(w);
        }
    }
    hit
}

fn mix([a, b, c]: [Vec2; 3], w: Vec3) -> Vec2 {
    (a * w.x + b * w.y + c * w.z) / w.element_sum()
}

fn split([x, y, r, b]: [f32; 4]) -> (Vec2, Vec2) {
    (Vec2::new(x, y), Vec2::new(r - x, b - y))
}

impl Chart {
    pub fn clear(&mut self) {
        self.vertices.clear();
        self.indices.clear();
        self.faces.clear();
        self.patches.clear();
    }

    /// The embedding supplies a clip-space map. Its front faces wind clockwise
    /// on the screen in Y-up coordinates. Back-facing cells never participate.
    pub fn append(&mut self, page: [f32; 4], atlas: [f32; 4], [nx, ny]: [usize; 2], mut place: impl FnMut(Vec2) -> glam::Vec4) -> bool {
        let first = self.faces.len();
        let (origin, size) = split(page);
        let (base, total) = split(atlas);
        let mut min = Vec2::ONE;
        let mut max = Vec2::NEG_ONE;
        if size.min_element() > 0. && total.min_element() > 0. && nx > 0 && ny > 0 {
            let start = self.vertices.len();
            let uv = |i: usize| Vec2::new((i % (nx + 1)) as f32 / nx as f32, (i / (nx + 1)) as f32 / ny as f32);
            for i in 0..(nx + 1) * (ny + 1) {
                let q = uv(i);
                let p = place(q);
                let t = (origin + q * size - base) / total;
                self.vertices.push([p.x, p.y, -p.w, 0., 0., 1., t.x, t.y, 1., 1., 1.]);
            }
            for y in 0..ny {
                for x in 0..nx {
                    let i = y * (nx + 1) + x;
                    for ids in cell_triangles(i, nx) {
                        let v = ids.map(|j| &self.vertices[start + j]);
                        if v.iter().any(|p| p[2] >= 0.) {
                            continue;
                        }
                        let ndc = v.map(|p| Vec2::new(p[0], p[1]) / -p[2]);
                        let [a, b, c] = ndc;
                        if (b - a).perp_dot(c - a) >= -1e-12 {
                            continue;
                        }
                        let lo = a.min(b).min(c);
                        let hi = a.max(b).max(c);
                        if lo.max_element() > 1. || hi.min_element() < -1. {
                            continue;
                        }
                        min = min.min(lo);
                        max = max.max(hi);
                        self.indices.extend(ids.map(|j| (start + j) as u32));
                        self.faces.push(Face { uv: ids.map(uv), ndc, inverse_w: Vec3::from_array(v.map(|p| -1. / p[2])), lo, hi });
                    }
                }
            }
            if first == self.faces.len() {
                self.vertices.truncate(start);
            }
        }
        self.patches.push(Patch { surface: None, page, faces: first..self.faces.len(), min, max });
        first != self.faces.len()
    }

    pub fn globe(&mut self, transform: [f32; 16], count: usize, page: [f32; 4], atlas: [f32; 4]) -> bool {
        let size = split(page).1;
        let Some(surface) = Page::globe(self.patches.len(), count, size.x / size.y) else {
            // Keep the sparse placement index even for an empty page.
            return self.append(page, atlas, [0, 0], |_| unreachable!());
        };
        let view = Mat4::from_cols_array(&transform);
        let basis = surface.slot.page(view, 0.);
        let visible = self.append(page, atlas, surface.steps, |uv| basis * surface.vertex(uv).extend(1.));
        self.patches.last_mut().unwrap().surface = Some((surface, view));
        visible
    }

    /// Clip transform for a rigid child attached to a visible source point.
    /// The placement index distinguishes multiple occurrences of one item.
    pub fn mount(&self, index: usize, point: [f32; 2]) -> Option<[f32; 16]> {
        let patch = self.patches.get(index)?;
        let (surface, view) = patch.surface?;
        let at = self.project(index, point)?;
        if self.pick(at)?.0 != index {
            return None;
        }
        let (origin, size) = split(patch.page);
        let frame = surface.mount((Vec2::from_array(point) - origin) / size)?;
        Some((view * Mat4::from_rotation_translation(frame.rotation, frame.origin)).to_cols_array())
    }

    pub fn pick(&self, at: [f32; 2]) -> Option<(usize, [f32; 2])> {
        self.pick_depth(at).map(|(_, hit)| hit)
    }

    /// Reciprocal clip W at the winning triangle, including silhouette hits.
    pub(crate) fn pick_depth(&self, at: [f32; 2]) -> Option<(f32, (usize, [f32; 2]))> {
        let p = Vec2::from_array(at);
        if !p.is_finite() || p.abs().max_element() > 1. {
            return None;
        }
        let mut best = 0.;
        let mut hit = None;
        let mut edge_hit = None;
        let slack = Vec2::splat(CLIP_SLOP);
        for (i, patch) in self.patches.iter().enumerate() {
            if p.cmplt(patch.min - slack).any() || p.cmpgt(patch.max + slack).any() {
                continue;
            }
            for f in &self.faces[patch.faces.clone()] {
                if p.cmplt(f.lo - slack).any() || p.cmpgt(f.hi + slack).any() {
                    continue;
                }
                let inside = p.cmpge(f.lo).all() && p.cmple(f.hi).all();
                if let Some(w) = inside.then(|| weights(p, f.ndc)).flatten() {
                    let v = w * f.inverse_w;
                    if v.element_sum() > best {
                        best = v.element_sum();
                        let (origin, size) = split(patch.page);
                        hit = Some((i, (origin + size * mix(f.uv, v)).to_array()));
                    }
                } else if hit.is_none() {
                    if let Some(w) = on_edge(p, f.ndc) {
                        let v = w * f.inverse_w;
                        if edge_hit.is_none_or(|(depth, _)| v.element_sum() > depth) {
                            let (origin, size) = split(patch.page);
                            edge_hit = Some((v.element_sum(), (i, (origin + size * mix(f.uv, v)).to_array())));
                        }
                    }
                }
            }
        }
        hit.map(|result| (best, result)).or(edge_hit)
    }

    pub fn project(&self, index: usize, point: [f32; 2]) -> Option<[f32; 2]> {
        let patch = self.patches.get(index)?;
        let (origin, size) = split(patch.page);
        let uv = (Vec2::from_array(point) - origin) / size;
        self.faces[patch.faces.clone()].iter().find_map(|f| {
            let w = weights(uv, f.uv)?;
            Some(mix(f.ndc, w / f.inverse_w).to_array())
        })
    }
}

impl Chart {
    /// Intersect each face with the source rectangle before projection.
    /// Demand is conservative at occluders. Navigation requires a real hit.
    pub fn region(&self, index: usize, rect: [f32; 4], require_hit: bool) -> Option<[f32; 4]> {
        let patch = self.patches.get(index)?;
        let (lo, hi) = patch_region(patch.page, rect)?;
        let mut min = Vec2::ONE;
        let mut max = Vec2::NEG_ONE;
        let mut visible = false;
        for f in &self.faces[patch.faces.clone()] {
            let [a, b, c] = f.uv;
            if a.max(b).max(c).cmple(lo).any() || a.min(b).min(c).cmpge(hi).any() {
                continue;
            }
            let mut poly = [Vec2::ZERO; 8];
            poly[..3].copy_from_slice(&f.uv);
            let mut n = 3;
            for (axis, limit) in [(Vec2::X, lo.x), (Vec2::Y, lo.y), (Vec2::NEG_X, -hi.x), (Vec2::NEG_Y, -hi.y)] {
                if n < 3 {
                    break;
                }
                let input = poly;
                let mut prev = input[n - 1];
                let len = n;
                n = 0;
                for &v in &input[..len] {
                    let x = axis.dot(prev) - limit;
                    let y = axis.dot(v) - limit;
                    if (x < 0. && y > 0.) || (x > 0. && y < 0.) {
                        poly[n] = prev.lerp(v, x / (x - y));
                        n += 1;
                    }
                    if y >= 0. {
                        poly[n] = v;
                        n += 1;
                    }
                    prev = v;
                }
            }
            if n < 3 {
                continue;
            }
            let mut low = Vec2::ONE;
            let mut high = Vec2::NEG_ONE;
            let mut sum = Vec2::ZERO;
            for &v in &poly[..n] {
                let Some(w) = weights(v, f.uv) else { continue };
                let p = mix(f.ndc, w / f.inverse_w);
                low = low.min(p);
                high = high.max(p);
                sum += p;
            }
            low = low.max(Vec2::NEG_ONE);
            high = high.min(Vec2::ONE);
            if !low.cmplt(high).all() {
                continue;
            }
            if !require_hit {
                return Some(rect);
            }
            min = min.min(low);
            max = max.max(high);
            if !visible {
                let (start, size) = split(rect);
                for p in [sum / n as f32, (low + high) * 0.5] {
                    if self.pick(p.to_array()).is_some_and(|(i, q)| {
                        let q = Vec2::from_array(q);
                        i == index && q.cmpge(start).all() && q.cmple(start + size).all()
                    }) {
                        visible = true;
                        break;
                    }
                }
            }
        }
        visible.then_some([(min.x + 1.) * 0.5, (1. - max.y) * 0.5, (max.x + 1.) * 0.5, (1. - min.y) * 0.5])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::{Lens, Surface};

    #[test]
    fn a_silhouette_rounding_error_cannot_steal_a_direct_hit() {
        let page = [0., 0., 1., 1.];
        let mut chart = Chart::default();
        chart.append(page, page, [1, 1], |uv| Vec3::new(-uv.x, uv.y, 0.).extend(1.));
        assert_eq!(chart.pick([CLIP_SLOP * 0.5, 0.6]).unwrap().0, 0);
        assert!(chart.pick([CLIP_SLOP * 2., 0.6]).is_none());
        chart.append(page, page, [1, 1], |uv| Vec3::new(uv.x, -uv.y + 1., 0.).extend(2.));
        assert_eq!(chart.pick([CLIP_SLOP * 0.5, 0.25]).unwrap().0, 1);
    }

    #[test]
    fn attachment_follows_view_and_rejects_hidden_occurrences() {
        let mut chart = Chart::default();
        let rect = [12., 30., 112., 90.];
        let point = [56., 63.];
        for yaw in [0., 0.7, std::f32::consts::PI] {
            let view = Lens { surface: Surface::Globe, aspect: 1.6, pitch: 0., zoom: 1., yaw }.globe_transform();
            chart.clear();
            chart.globe(view.to_cols_array(), 1, rect, rect);
            assert!(chart.mount(1, point).is_none());
            assert!(chart.mount(0, [0., 0.]).is_none());
            if yaw > 3. {
                assert!(chart.mount(0, point).is_none());
                continue;
            }
            let mount = Mat4::from_cols_array(&chart.mount(0, point).unwrap());
            let tip = mount.project_point3(Vec3::ZERO).truncate();
            let (index, picked) = chart.pick(tip.to_array()).unwrap();
            assert_eq!(index, 0);
            assert!(Vec2::from_array(picked).distance(Vec2::from_array(point)) < 0.001);
            chart.append(rect, rect, [1, 1], |uv| Vec3::new(uv.x - 0.5, 0.5 - uv.y, 0.).extend(0.5));
            assert_eq!(chart.pick(tip.to_array()).unwrap().0, 1);
            assert!(chart.mount(0, point).is_none());
        }
    }

    #[test]
    fn reuse_requires_the_same_projection_and_ordered_pages() {
        let mut retained = RetainedChart::default();
        let a = [0., 0., 80., 120.];
        let b = [80., 0., 160., 120.];
        let atlas = [0., 0., 160., 120.];
        let wider = [0., 0., 180., 120.];
        let mut run = |yaw, bounds, pages: &[[f32; 4]], revision| {
            let pose = Lens { surface: Surface::Globe, aspect: 1.6, yaw, pitch: 0.16, zoom: 1. }.globe_transform().to_cols_array();
            let actual = retained.prepare(pose, bounds, pages.iter().copied(), |mesh, transform, count, page, atlas| {
                mesh.globe(*transform, count, page, atlas);
            });
            assert_eq!(actual, revision);
            let mut fresh = Chart::default();
            let visible = pages.iter().map(|p| fresh.globe(pose, pages.len(), *p, bounds));
            assert!(retained.visibility().eq(visible));
            assert_eq!(retained.chart().vertices, fresh.vertices);
            assert_eq!(retained.chart().indices, fresh.indices);
        };
        run(0., atlas, &[a, b], 1);
        run(0., atlas, &[a, b], 1);
        run(0.3, atlas, &[a, b], 2);
        run(0.3, wider, &[a, b], 3);
        run(0.3, wider, &[b, a], 4);
        run(0.3, wider, &[b], 5);
        run(0.3, wider, &[], 6);
        run(0.3, wider, &[], 6);
        run(0.3, wider, &[a], 7);
    }

    #[test]
    fn curved_page_round_trips_visible_descendants_in_oblique_views() {
        let page = [10., 20., 170., 120.];
        let mut chart = Chart::default();
        for yaw in [-1.1, 0., 0.75] {
            chart.clear();
            let lens = Lens { surface: Surface::Globe, aspect: 1.6, yaw, pitch: 0.16, zoom: 1. };
            assert!(chart.globe(lens.globe_transform().to_cols_array(), 1, page, page));
            let mut tested = 0;
            for i in 0..12 {
                for j in 0..7 {
                    let point = [14.5 + 13. * i as f32, 25.5 + 14. * j as f32];
                    let Some(at) = chart.project(0, point) else { continue };
                    let (index, p) = chart.pick(at).unwrap();
                    assert_eq!(index, 0);
                    assert!((Vec2::from_array(p) - Vec2::from_array(point)).length() < 0.025);
                    let [x, y] = point;
                    let area = [x - 0.2, y - 0.2, x + 0.2, y + 0.2];
                    let [l, t, r, b] = chart.region(0, area, true).unwrap();
                    let [u, v] = [(at[0] + 1.) * 0.5, (1. - at[1]) * 0.5];
                    assert!(l <= u && u <= r && t <= v && v <= b);
                    tested += 1;
                }
            }
            assert!(tested > 35);
            assert!(chart.indices.iter().all(|&i| (i as usize) < chart.vertices.len()));
        }
    }

    #[test]
    fn an_offscreen_subregion_of_a_visible_page_requests_nothing() {
        let mut chart = Chart::default();
        let page = [0., 0., 1., 1.];
        chart.append(page, page, [10, 8], |p| glam::Vec4::new(4. * p.x - 2., 0.5 - p.y, 0., 1.));
        for check_hit in [false, true] {
            assert!(chart.region(0, [0., 0., 0.24, 1.], check_hit).is_none());
            assert!(chart.region(0, [0., 0., 0.251, 1.], check_hit).is_some());
        }
    }

    #[test]
    fn an_overlapping_folded_sheet_uses_mesh_depth_and_keeps_occurrence_identity() {
        let mut chart = Chart::default();
        let atlas = [0., 0., 2., 1.];
        for (i, w) in [3., 1.].into_iter().enumerate() {
            let x = i as f32;
            chart.append([x, 0., x + 1., 1.], atlas, [12, 4], |p| {
                let depth = w + 0.3 * (p.x * 6.).cos();
                glam::Vec4::new(p.x - 0.5, 0.5 - p.y, 0., depth)
            });
        }
        assert_eq!(chart.pick([0., 0.]), Some((1, [1.5, 0.5])));
        assert!(chart.region(0, [0.1, 0.1, 0.9, 0.9], true).is_none());
        assert!(chart.region(1, [1.1, 0.1, 1.9, 0.9], true).is_some());
        assert!(chart.region(1, [0., 0., 0.99, 1.], false).is_none());
        chart.clear();
        assert!(chart.pick([0., 0.]).is_none());
    }
}
