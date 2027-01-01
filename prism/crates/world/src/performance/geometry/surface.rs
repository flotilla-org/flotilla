use super::*;
use crate::deformation::Deformation;
use std::f32::consts::TAU;
const X: Vec3 = Vec3::X;
const Y: Vec3 = Vec3::Y;

impl Shading {
    fn skin_tag(self) -> f32 {
        match self {
            Self::Plain => 0.,
            Self::Metal { .. } => 3.,
            Self::Paint => 20.,
            Self::Glass => 21.,
        }
    }
}

impl Model<'_> {
    // Each patch shares indexed vertices within a panel, keeping the crease
    // where two patches meet. Centre differences also work on closed rings.
    pub(super) fn skin(
        &mut self,
        nu: u32,
        nv: u32,
        finish: Finish,
        point: impl Fn(f32, f32) -> Vec3,
    ) {
        self.skin_with(Deformation::Rigid, nu, nv, finish, point);
    }

    pub(super) fn skin_with(
        &mut self,
        deformation: Deformation,
        nu: u32,
        nv: u32,
        finish: Finish,
        point: impl Fn(f32, f32) -> Vec3,
    ) {
        let Finish {
            color,
            roughness,
            emission,
            shading,
        } = finish;
        let tag = deformation.encode(shading.skin_tag());
        for j in 0..=nv {
            let t = j as f32 / nv as f32;
            for i in 0..=nu {
                let u = i as f32 / nu as f32;
                let h = 0.002;
                let du = point((u + h).min(1.), t) - point((u - h).max(0.), t);
                let dv = point(u, (t + h).min(1.)) - point(u, (t - h).max(0.));
                let n = du.cross(dv).normalize();
                debug_assert!(n.is_finite());
                let p = point(u, t);
                // Paint needs panel coordinates even when a scaled or posed
                // copy is baked into the scene. RGB8 fits exactly in one
                // float and is unpacked before interpolation in projectWorld.
                let pigment = if shading == Shading::Paint {
                    let rgb = (color * 255.).round().as_uvec3();
                    let packed = rgb.x | (rgb.y << 8) | (rgb.z << 16);
                    v(p.x + 0.79 * p.y, p.z - 0.41 * p.y, packed as f32)
                } else {
                    color
                };
                let k = self.mesh.vertex(p, n, pigment, roughness, emission, tag);
                if i > 0 && j > 0 {
                    let a = k - nu - 2;
                    self.mesh
                        .geometry
                        .indices
                        .extend_from_slice(&[a, a + 1, k, a, k, k - 1]);
                }
            }
        }
    }
    pub(super) fn lathe(&mut self, p: Vec3, axis: Vec3, n: u32, profile: &[(f32, f32, Finish)]) {
        self.lathe_with(Deformation::Rigid, p, axis, n, profile);
    }

    pub(super) fn lathe_with(
        &mut self,
        deformation: Deformation,
        p: Vec3,
        axis: Vec3,
        n: u32,
        profile: &[(f32, f32, Finish)],
    ) {
        let radial = if axis == Y { X } else { Y };
        let side = axis.cross(radial);
        for pair in profile.windows(2) {
            let [(x, r, m), (x1, r1, _)] = [pair[0], pair[1]];
            self.skin_with(deformation, n, 1, m, |u, t| {
                let (s, c) = sin_cos(TAU * u);
                p + axis * (x + t * (x1 - x)) + (c * radial + s * side) * (r + t * (r1 - r))
            });
        }
    }
    pub(super) fn blade(&mut self, a: Vec3, b: Vec3, half: Vec3, depth: Vec3, m: Finish) {
        let corners = [half + depth, depth - half, -half - depth, half - depth];
        self.loft(corners.map(|d| a + d), corners.map(|d| b + d), [m; 4]);
        self.face(corners.map(|d| a + d), m);
        self.face(corners.map(|d| b + d), m);
    }
}

#[test]
fn shading_is_independent_of_finish_values() {
    for (shading, flat, skin) in [
        (Shading::Plain, 0., 0.),
        (Shading::Metal { flat_faces: true }, 3., 3.),
        (Shading::Metal { flat_faces: false }, 0., 3.),
        (Shading::Paint, 0., 20.),
        (Shading::Glass, 0., 21.),
    ] {
        for (color, rgb) in [(CYAN, 0xfac204), (v(0.2, 0.4, 0.6), 0x996633)] {
            let finish = shading.finish(color, 0.5, 0.25);
            let mut mesh = Mesh::default();
            let mut model = Model {
                mesh: &mut mesh,
                origin: Vec3::ZERO,
                axes: Mat3::IDENTITY,
            };
            model.face([Vec3::ZERO, X, Y], finish);
            model.skin(1, 1, finish, |u, t| v(u, t, 0.));
            for vertex in &mesh.geometry.vertices[..3] {
                assert_eq!(vertex.position[3], flat);
                assert_eq!(vertex.color, color.extend(0.25).to_array());
            }
            for vertex in &mesh.geometry.vertices[3..] {
                assert_eq!(vertex.position[3], skin);
                assert_eq!(vertex.normal[3], 0.5);
                assert_eq!(vertex.color[3], 0.25);
                if shading == Shading::Paint {
                    let [x, y, _, _] = vertex.position;
                    assert_eq!(vertex.color[..2], [x + 0.79 * y, -0.41 * y]);
                    assert_eq!(vertex.color[2], rgb as f32);
                } else {
                    assert_eq!(vertex.color[..3], color.to_array());
                }
            }
        }
    }
}

#[cfg(feature = "coupe")]
#[test]
fn loaded_skins_restore_each_material_before_course_or_world_placement() {
    use crate::tyre::{LOADED, RADIUS, RUBBER};
    use std::sync::OnceLock;

    static SOURCE: OnceLock<Mesh> = OnceLock::new();
    let source = SOURCE.get_or_init(|| {
        let mut mesh = Mesh::default();
        let mut model = Model {
            mesh: &mut mesh,
            origin: Vec3::ZERO,
            axes: Mat3::IDENTITY,
        };
        for shading in [
            Shading::Plain,
            Shading::Metal { flat_faces: true },
            Shading::Metal { flat_faces: false },
            Shading::Paint,
            Shading::Glass,
        ] {
            for mode in [Deformation::Rigid, Deformation::LoadedTyre] {
                model.skin_with(mode, 1, 1, shading.finish(CYAN, 0.5, 0.25), |u, t| {
                    v(u * 0.01, -RADIUS, t * 0.01)
                });
            }
        }
        mesh
    });
    for world_space in [false, true] {
        let mut mesh = Mesh::default();
        mesh.rigid.push(crate::Rigid {
            source: crate::RigidSource::Static(source),
            axes: Mat3::IDENTITY,
            origin: Vec3::ZERO,
            world_space,
        });
        mesh.bake_rigid();
        let offset = if world_space { 32. } else { 0. };
        for (pair, tag) in mesh
            .geometry
            .vertices
            .as_chunks::<8>()
            .0
            .iter()
            .zip([0., 3., 3., 20., 21.])
        {
            let (rigid, loaded) = pair.split_at(4);
            let expected = if tag == 0. { RUBBER } else { tag };
            assert_eq!(rigid[0].position, [0., -RADIUS, 0., tag + offset]);
            assert_eq!(loaded[0].position, [0., -LOADED, 0., expected + offset]);
            assert!(loaded[1].position[0] > rigid[1].position[0]);
            for (a, b) in rigid.iter().zip(loaded) {
                assert_eq!(a.color, b.color);
                assert_eq!(a.normal[3], b.normal[3]);
            }
        }
    }
}

// Evaluate both components at higher precision before rounding to the mesh
// format. On Apple silicon, separate sinf/cosf and fused sincosf can differ
// by one ulp. Centre differences amplify that into different baked normals.
pub(super) fn sin_cos(angle: f32) -> (f32, f32) {
    let (s, c) = f64::from(angle).sin_cos();
    (s as f32, c as f32)
}
