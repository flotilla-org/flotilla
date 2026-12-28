//! Local attachments on spherical surfaces. See SPATIAL-COMPOSITION.md.
use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use std::f32::consts::PI;

/// Heights on a unit sphere. A uniform height step gives equal area per slot.
/// Offset is in steps. Half a step avoids both poles on a closed globe.
#[derive(Clone, Copy)]
pub struct Band {
    span: f32,
    offset: f32,
}

impl Band {
    pub const GLOBE: Self = Self { span: 2., offset: 0.5 };

    pub fn cap(rim: f32) -> Self {
        assert!((-1.0..=1.0).contains(&rim));
        Self { span: 1. - rim, offset: 0. }
    }

    pub fn slot(self, index: usize, count: usize) -> Slot {
        assert!(index < count);
        let height = 1. - self.span * (index as f32 + self.offset) / count as f32;
        Slot { height: height.clamp(-1., 1.), azimuth: index as f32 * PI * (3. - 5_f32.sqrt()) }
    }
}

#[derive(Clone, Copy)]
pub struct Slot {
    height: f32,
    azimuth: f32,
}

impl Slot {
    /// Upright page, local +Z out. Keep yaw in the longitude rotation for the tangent lens.
    pub fn page(self, view: Mat4, yaw: f32) -> Mat4 {
        view * Mat4::from_rotation_y(self.azimuth - yaw) * Mat4::from_rotation_x(-self.height.asin())
    }

    /// Support a rigid object with its local +Y pointing out and minimum twist.
    pub fn mount(self, radius: f32) -> Frame {
        let (s, c) = self.azimuth.sin_cos();
        let normal = Vec3::new(s, 0., c) * (1. - self.height * self.height).sqrt() + Vec3::Y * self.height;
        Frame { origin: normal * radius, rotation: Quat::from_rotation_arc(Vec3::Y, normal) }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub origin: Vec3,
    pub rotation: Quat,
}

impl Frame {
    pub fn child(self, local: Self) -> Self {
        Self { origin: self.origin + self.rotation * local.origin, rotation: (self.rotation * local.rotation).normalize() }
    }
}

/// A page in unit-sphere coordinates. UV starts at the upper left.
/// The triangles use the same top-left to bottom-right diagonal as Chart.
#[derive(Clone, Copy)]
pub struct Page {
    pub(crate) slot: Slot,
    extent: Vec2,
    pub(crate) steps: [usize; 2],
}

impl Page {
    pub fn globe(index: usize, count: usize, aspect: f32) -> Option<Self> {
        if index >= count || !(aspect > 0. && aspect.is_finite()) {
            return None;
        }
        let slot = Band::GLOBE.slot(index, count);
        let width = super::page_width(super::globe_span(count), aspect);
        let extent = Vec2::new(width, width / aspect);
        // Keep chords outside the 0.985 radius graticule even on wide panels.
        let steps = extent.to_array().map(|s| (s * 10.).ceil().clamp(2., 20.) as usize);
        Some(Self { slot, extent, steps })
    }

    pub(crate) fn vertex(self, uv: Vec2) -> Vec3 {
        let p = (uv - Vec2::splat(0.5)) * self.extent;
        Vec3::new(p.x, -p.y, 1.).normalize()
    }

    /// Attach a rigid child to the actual triangle, independently of the camera.
    /// Local X follows page U, Y points outward and Z runs down the page.
    pub fn mount(self, uv: Vec2) -> Option<Frame> {
        if !uv.cmpge(Vec2::ZERO).all() || !uv.cmple(Vec2::ONE).all() {
            return None;
        }
        let [x, y] = self.steps;
        let grid = Vec2::new(x as f32, y as f32);
        let cell = (uv * grid).floor().min(grid - Vec2::ONE);
        let f = uv * grid - cell;
        let point = |offset| self.vertex((cell + offset) / grid);
        let a = point(Vec2::ZERO);
        let c = point(Vec2::ONE);
        let (du, dv) = if f.x >= f.y {
            let b = point(Vec2::X);
            (b - a, c - b)
        } else {
            let b = point(Vec2::Y);
            (c - b, b - a)
        };
        let basis = self.slot.page(Mat4::IDENTITY, 0.);
        let right = basis.transform_vector3(du).try_normalize()?;
        let normal = basis.transform_vector3(dv.cross(du)).try_normalize()?;
        let axes = Mat3::from_cols(right, normal, right.cross(normal));
        Some(Frame { origin: basis.transform_vector3(a + du * f.x + dv * f.y), rotation: Quat::from_mat3(&axes).normalize() })
    }
}

/// Shared diagonal and winding for the atlas picker and world mesh.
pub(crate) fn cell_triangles(i: usize, nx: usize) -> [[usize; 3]; 2] {
    [[i, i + 1, i + nx + 2], [i, i + nx + 2, i + nx + 1]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::{chart::Chart, Lens, Surface};

    #[test]
    fn rigid_mount_hits_the_same_curved_page_between_vertices() {
        let rect = [0., 0., 1., 1.];
        let mut chart = Chart::default();
        let mut hits = 0;
        let mut picked = 0;
        for count in [1, 7, 21] {
            for yaw in [-1.3, 0., 0.51] {
                let view = Lens { surface: Surface::Globe, aspect: 1.6, pitch: 0.2, zoom: 1., yaw }.globe_transform();
                chart.clear();
                for _ in 0..count {
                    chart.globe(view.to_cols_array(), count, rect, rect);
                }
                for index in 0..count {
                    let page = Page::globe(index, count, 1.).unwrap();
                    assert!(page.mount(Vec2::NAN).is_none());
                    assert!(page.mount(-Vec2::X).is_none());
                    for uv in [Vec2::ZERO, Vec2::ONE, Vec2::new(0.36, 0.71), Vec2::new(0.63, 0.22), Vec2::splat(0.5)] {
                        let mount = page.mount(uv).unwrap();
                        assert!((mount.rotation * Vec3::Y).dot(mount.origin) > 0.98);
                        let Some(at) = chart.project(index, uv.to_array()) else { continue };
                        let expected = view.project_point3(mount.origin).truncate();
                        assert!(expected.distance(Vec2::from_array(at)) < 2e-5);
                        if uv.min_element() > 0. && uv.max_element() < 1. && expected.abs().max_element() < 1. {
                            let (owner, point) = chart.pick(expected.to_array()).unwrap_or_else(|| {
                                panic!("slot={index} n={count} uv={uv} yaw={yaw} expected={expected} at={at:?} exact={:?}", chart.pick(at))
                            });
                            if owner == index {
                                assert!(Vec2::from_array(point).distance(uv) < 2e-4);
                                picked += 1;
                            }
                        }
                        hits += 1;
                    }
                }
            }
        }
        assert!(hits > 100);
        assert!(picked > 40);
    }

    #[test]
    fn cap_and_page_agree_on_centres_and_outward_axes() {
        for band in [Band::GLOBE, Band::cap(0.23)] {
            for i in 0..113 {
                let slot = band.slot(i, 113);
                let outward = slot.page(Mat4::IDENTITY, 0.).transform_vector3(Vec3::Z);
                let frame = slot.mount(1.);
                assert!(outward.distance(frame.origin) < 1e-5);
                assert!(outward.distance(frame.rotation * Vec3::Y) < 1e-5);
                let parent = Page::globe(0, 1, 1.5).unwrap().mount(Vec2::new(0.82, 0.15)).unwrap();
                let child = parent.child(frame);
                assert!((child.origin - parent.origin).distance(child.rotation * Vec3::Y) < 1e-5);
            }
        }
    }
}
