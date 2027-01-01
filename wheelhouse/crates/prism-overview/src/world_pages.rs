//! Retained curved displays in the same depth pass as Prism geometry.
//! See SPATIAL-COMPOSITION.md for camera and atlas ownership.
use crate::surface::{
    space::{cell_triangles, Page},
    Lens,
};
use glam::{Mat4, Quat, Vec2, Vec3};
use prism_world::{Camera, Mesh};

// Page frames are right handed, Prism cameras look along positive Z.
const MIRROR: Vec3 = Vec3::new(1., 1., -1.);

/// A unit globe positioned in the caller's world, with a Y-up orbit.
#[derive(Clone, Copy)]
pub struct Globe {
    pub center: Vec3,
    pub radius: f32,
}

impl Globe {
    pub fn camera(self, lens: Lens) -> Camera {
        let orbit = Quat::from_rotation_y(lens.yaw) * Quat::from_rotation_x(-lens.pitch);
        Camera {
            eye: self.center + MIRROR * (orbit * Vec3::Z) * (Lens::GLOBE_DISTANCE * self.radius),
            target: self.center,
            fov_y: 2. * (Lens::GLOBE_FOCAL * lens.zoom).recip().atan(),
        }
    }

    /// Clip transform for the page chart that belongs to this world draw.
    /// Use the rounded render target dimensions, as in Renderer::redraw.
    pub fn page_projection(self, lens: Lens, [width, height]: [u32; 2]) -> Mat4 {
        self.camera(lens).matrix(width as f32 / height as f32)
            * Mat4::from_scale_rotation_translation(MIRROR * self.radius, Quat::IDENTITY, self.center)
    }

    /// Maps local child coordinates to the world, preserving local axis
    /// meanings even at the handedness boundary.
    pub fn mount(self, page: Page, uv: Vec2) -> Option<Mat4> {
        let frame = page.mount(uv)?;
        Some(
            Mat4::from_scale_rotation_translation(MIRROR * self.radius, Quat::IDENTITY, self.center)
                * Mat4::from_rotation_translation(frame.rotation, frame.origin),
        )
    }

    /// Opaque body inset below the page chords. Match the native graticule
    /// spacing so page edges meet the same horizon in both observers.
    pub fn body(self, mesh: &mut Mesh) {
        let base = mesh.geometry.vertices.len() as u32;
        let (cols, rows) = (192, 96);
        for y in 0..=rows {
            let (h, r) = ((y as f32 / rows as f32 - 0.5) * std::f32::consts::PI).sin_cos();
            for x in 0..=cols {
                let (s, c) = (x as f32 / cols as f32 * std::f32::consts::TAU).sin_cos();
                let normal = Vec3::new(s * r, h, -c * r);
                let grid = if x % 16 == 0 || y % 16 == 0 { 0.09 } else { 0. };
                let paint = Vec3::new(0.055, 0.19, 0.29) + grid * Vec3::new(0.4, 1., 1.);
                mesh.vertex(self.center + normal * (0.985 * self.radius), normal, paint, 0.89, 0.17, 0.);
                if x < cols && y < rows {
                    let i = base + y * (cols + 1) + x;
                    mesh.geometry.indices.extend([i, i + 1, i + cols + 1, i + 1, i + cols + 2, i + cols + 1]);
                }
            }
        }
    }

    /// Append once per placement change. Source pixels may change independently.
    /// Atlas bounds are normalized and run from top left to bottom right.
    pub fn append(self, mesh: &mut Mesh, page: Page, [l, t, r, b]: [f32; 4]) {
        let first = mesh.geometry.vertices.len() as u32;
        let basis = page.slot.page(Mat4::IDENTITY, 0.);
        let [nx, ny] = page.steps;
        for y in 0..=ny {
            for x in 0..=nx {
                let uv = Vec2::new(x as f32 / nx as f32, y as f32 / ny as f32);
                let normal = MIRROR * basis.transform_vector3(page.vertex(uv));
                mesh.display_vertex(self.center + normal * self.radius, normal, [l + uv.x * (r - l), t + uv.y * (b - t)]);
            }
        }
        for y in 0..ny {
            for x in 0..nx {
                for tri in cell_triangles(y * (nx + 1) + x, nx) {
                    mesh.geometry.indices.extend(tri.map(|i| first + i as u32));
                }
            }
        }
    }
}

/// Opaque, two-sided triangles submitted alongside a display. Retain their
/// clip coordinates with the image, independently of the reusable page map.
pub(crate) struct Occluders(Vec<[glam::Vec4; 3]>);

impl Occluders {
    pub(crate) fn project(mesh: &Mesh, camera: Mat4) -> Self {
        Self(
            mesh.geometry
                .indices
                .as_chunks::<3>()
                .0
                .iter()
                .map(|indices| {
                    std::array::from_fn(|i| {
                        let [x, y, z, _] = mesh.geometry.vertices[indices[i] as usize].position;
                        camera * glam::vec4(x, y, z, 1.)
                    })
                })
                .collect(),
        )
    }

    pub(crate) fn blocks(&self, at: [f32; 2], page_inverse_w: f32) -> bool {
        let p = Vec2::from_array(at);
        self.0.iter().any(|tri| {
            // Intersect in homogeneous space before dividing by W. This
            // also works for triangles straddling the camera or near plane.
            let projected = tri.map(|v| Vec2::new(v.x, v.y) - p * v.w);
            let Some(b) = crate::surface::chart::weights(Vec2::ZERO, projected) else { return false };
            let hit = tri[0] * b.x + tri[1] * b.y + tri[2] * b.z;
            hit.w > 0. && hit.z >= 0. && hit.z <= hit.w && hit.w * page_inverse_w < 1.
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::{chart::Chart, Surface};

    #[test]
    fn foreground_coverage_is_per_triangle_and_clipped_before_division() {
        let triangle = |w, z| Occluders(vec![[glam::vec4(-1., -1., z, w), glam::vec4(1., -1., z, w), glam::vec4(0., 1., z, w)]]);
        let front = triangle(2., 1.);
        assert!(front.blocks([0., 0.], 0.25));
        assert!(!front.blocks([0.45, 0.45], 0.25));
        assert!(!front.blocks([0., 0.], 0.75));
        assert!(!triangle(2., -0.1).blocks([0., 0.], 0.25));
        assert!(!triangle(2., 2.1).blocks([0., 0.], 0.25));
        let mut crossing = triangle(2., 1.);
        crossing.0[0][2] = glam::vec4(0., 1., -1., -0.5);
        assert!(crossing.blocks([0., -0.4], 0.25));
        assert!(!crossing.blocks([0., 0.4], 0.25));
    }

    #[test]
    fn world_page_camera_agrees_with_native_picks() {
        let globe = Globe { center: Vec3::new(5., 2., -1.), radius: 2.3 };
        let rect = [0., 0., 1., 1.];
        let mut chart = Chart::default();
        let mut hits = 0;
        for (yaw, pitch, aspect, zoom) in [(0., 0., 1., 1.), (0.7, -0.24, 1.6, 1.15), (-1.3, 0.36, 0.75, 0.87)] {
            let lens = Lens { surface: Surface::Globe, aspect, yaw, pitch, zoom };
            let matrix = globe.camera(lens).matrix(aspect);
            chart.clear();
            for _ in 0..9 {
                chart.globe(lens.globe_transform().to_cols_array(), 9, rect, rect);
            }
            for i in 0..9 {
                let page = Page::globe(i, 9, 1.).unwrap();
                for uv in [Vec2::splat(0.5), Vec2::new(0.21, 0.72), Vec2::new(0.87, 0.37)] {
                    let Some(native) = chart.mount(i, uv.to_array()) else { continue };
                    let world = matrix * globe.mount(page, uv).unwrap();
                    let expected = Mat4::from_cols_array(&native);
                    for local in [Vec3::ZERO, Vec3::Y * 0.04, Vec3::X * 0.02, Vec3::Z * 0.02] {
                        assert!(world.project_point3(local).truncate().distance(expected.project_point3(local).truncate()) < 1e-5);
                    }
                    hits += 1;
                }
            }
        }
        assert!(hits > 12);
    }
}
