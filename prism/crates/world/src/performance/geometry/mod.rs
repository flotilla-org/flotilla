//! Procedural road furniture and two low-slung, wide-body coupes. Local +Z is the nose.
#[cfg(feature = "racing")]
pub mod causeway;
#[cfg(feature = "boats")]
pub mod swell;
use super::{CYAN, PINK};
#[cfg(feature = "racing")]
use crate::Ground;
use crate::Mesh;
use glam::{vec3 as v, Mat3, Vec3};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shading {
    Plain,
    Metal { flat_faces: bool },
    Paint,
    Glass,
}

#[derive(Clone, Copy)]
struct Finish {
    color: Vec3,
    roughness: f32,
    emission: f32,
    shading: Shading,
}

impl Shading {
    const fn finish(self, color: Vec3, roughness: f32, emission: f32) -> Finish {
        Finish {
            color,
            roughness,
            emission,
            shading: self,
        }
    }
}

const RUBBER: Finish = Shading::Plain.finish(v(0.012, 0.015, 0.022), 0.84, 0.);
const CARBON: Finish = Shading::Plain.finish(v(0.024, 0.033, 0.063), 0.34, 0.);
const METAL: Finish = Shading::Metal { flat_faces: true }.finish(v(0.42, 0.50, 0.62), 0.22, 0.);
const GLASS: Finish = Shading::Glass.finish(v(0.026, 0.082, 0.16), 0.09, 0.12);
const TAIL: Finish = Shading::Plain.finish(v(1., 0.018, 0.042), 0.18, 5.);
#[cfg(feature = "coupe")]
const WHITE: Finish = Shading::Plain.finish(v(0.74, 0.91, 1.), 0.18, 3.);
#[cfg(feature = "boats")]
const AMBER: Vec3 = v(1., 0.35, 0.012);
struct Model<'a> {
    mesh: &'a mut Mesh,
    origin: Vec3,
    axes: Mat3,
}
impl Model<'_> {
    fn face<const N: usize>(&mut self, points: [Vec3; N], finish: Finish) {
        let kind = if matches!(finish.shading, Shading::Metal { flat_faces: true }) {
            3.
        } else {
            0.
        };
        let (a, b, d) = (points[0], points[1], points[N - 1]);
        let n = self.axes * (b - a).cross(d - a).normalize_or_zero();
        let i = self.mesh.geometry.vertices.len() as u32;
        for p in points {
            self.mesh.vertex(
                self.origin + self.axes * p,
                n,
                finish.color,
                finish.roughness,
                finish.emission,
                kind,
            );
        }
        self.mesh
            .geometry
            .indices
            .extend_from_slice(&[i, i + 1, i + 2]);
        if N == 4 {
            self.mesh
                .geometry
                .indices
                .extend_from_slice(&[i, i + 2, i + 3]);
        }
    }
    // Profiles run counterclockwise in XY, from tail towards nose.
    fn loft<const N: usize>(&mut self, a: [Vec3; N], b: [Vec3; N], materials: [Finish; N]) {
        for i in 0..N {
            let j = (i + 1) % N;
            self.face([a[i], a[j], b[j], b[i]], materials[i]);
        }
    }
    fn block(&mut self, p: Vec3, size: Vec3, m: Finish) {
        let [x, y, z] = (size * 0.5).to_array();
        let a = [v(-x, -y, -z), v(x, -y, -z), v(x, y, -z), v(-x, y, -z)].map(|q| q + p);
        let b = a.map(|q| q + Vec3::Z * 2. * z);
        self.loft(a, b, [m; 4]);
        self.face([a[3], a[2], a[1], a[0]], m);
        self.face(b, m);
    }
}
#[cfg(feature = "coupe")]
pub(crate) mod coupe;
#[cfg(any(feature = "coupe", feature = "boats"))]
mod driver;
mod surface;
#[cfg(feature = "racing")]
mod trackside;
mod transfer;
#[cfg(feature = "racing")]
const LAMP_X: f32 = 1.86;
#[cfg(feature = "racing")]
const LAMP_Y: f32 = 4.71;
#[cfg(feature = "racing")]
const LAMP_WIDTH: f32 = 3.18;
#[cfg(feature = "racing")]
const LAMP_DEPTH: f32 = 0.68;
#[cfg(feature = "racing")]
fn diffuser(light: Finish) -> Finish {
    Shading::Plain.finish(light.color.lerp(WHITE.color, 0.48), 0.27, 8.)
}
// Each half of the gantry carries a translucent luminaire, two outer
// chords and a diagonal web. Build in beam coordinates so the braces
// meet both chords through the changes of slope.
#[cfg(feature = "racing")]
fn gantry(m: &mut Model<'_>, foot: Vec3, s: f32, light: Finish, upper: bool) {
    let points = [
        foot,
        v(5.45 * s, 3.32, foot.z),
        v(3.64 * s, 5.13, foot.z),
        v(0., 5.13, foot.z),
    ];
    for (arm, pair) in points.windows(2).enumerate() {
        if (arm > 0) != upper {
            continue;
        }
        let delta = pair[1] - pair[0];
        let axis = delta.normalize();
        let basis = Mat3::from_cols(axis.cross(Vec3::Z), axis, Vec3::Z);
        let center = (pair[0] + pair[1]) * 0.5;
        let len = delta.length();
        m.axes = basis;
        m.origin = center;
        m.block(Vec3::ZERO, v(0.11, len + 0.06, 0.19), METAL);
        for face in [-1., 1.] {
            for chord in [-1., 1.] {
                m.block(
                    v(chord * 0.218, 0., face * 0.195),
                    v(0.076, len + 0.079, 0.095),
                    CARBON,
                );
            }
            m.block(v(-s * 0.218, 0., face * 0.248), v(0.041, len, 0.016), light);
            let bays = if arm == 1 { 4 } else { 6 };
            let step = len / bays as f32;
            for j in 0..bays {
                let slope = if j % 2 == 0 { 1. } else { -1. };
                m.origin =
                    center + basis * v(0., step * (j as f32 + 0.5) - len * 0.5, face * 0.195);
                m.axes = basis * Mat3::from_rotation_z(slope * 0.436f32.atan2(step));
                m.block(Vec3::ZERO, v(0.047, step.hypot(0.436), 0.054), METAL);
            }
            m.axes = basis;
            m.origin = center;
            m.block(
                v(0., -len * 0.5, face * 0.252),
                v(0.55, 0.22, 0.052),
                CARBON,
            );
            for x in [-0.19, 0.19] {
                m.block(
                    v(x, -len * 0.5, face * 0.288),
                    v(0.056, 0.061, 0.021),
                    METAL,
                );
            }
            if arm < 2 {
                for j in -1..=1 {
                    m.block(
                        v(0., j as f32 * 0.29, face * 0.236),
                        v(0.122, 0.151, 0.029),
                        WHITE,
                    );
                }
            }
        }
    }
    m.axes = Mat3::IDENTITY;
    if !upper {
        return;
    }
    m.origin = v(LAMP_X * s, LAMP_Y, foot.z);
    trackside::fixture(m, light);
    m.block(
        v(0., 0.108, 0.),
        v(LAMP_WIDTH + 0.13, 0.15, LAMP_DEPTH + 0.08),
        CARBON,
    );
    m.block(
        v(0., 0.02, 0.),
        v(LAMP_WIDTH, 0.04, LAMP_DEPTH),
        diffuser(light),
    );
    for face in [-1., 1.] {
        m.block(
            v(0., 0.113, face * (LAMP_DEPTH * 0.5 + 0.043)),
            v(LAMP_WIDTH, 0.049, 0.018),
            light,
        );
    }
}
#[cfg(feature = "racing")]
pub(crate) fn track(input: &crate::Input, _: &crate::Publications, mesh: &mut Mesh) {
    let base = mesh.geometry.vertices.len();
    course(mesh, &input.ground, input.state[0]);
    // Trackside geometry passes the shutter at course speed.
    for vertex in &mut mesh.geometry.vertices[base..] {
        vertex.position[3] = 5.;
    }
}

#[cfg(feature = "racing")]
pub(crate) fn course(mesh: &mut Mesh, g: &Ground, time: f32) {
    let mut m = Model {
        mesh,
        origin: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    };
    let travel = time * crate::RACE.speed;
    trackside::place(m.mesh, g, travel);
    let mut lamps = [crate::StripLight::default(); 6];
    for s in [-1., 1.] {
        let light = Shading::Plain.finish(if s < 0. { CYAN } else { PINK }, 0.25, 2.);
        for i in 0..3 {
            let z = trackside::station(5. + 17. * i as f32, travel);
            let foot = v(5.45 * s, g.height(5.45 * s, z) - 0.18, z);
            // Keep the lower truss bolted to a pier even when the
            // uphill bank falls away underneath the road-facing chord.
            m.origin = foot;
            let bed = Shading::Plain.finish(v(0.15, 0.164, 0.19), 0.8, 0.);
            let depth = (foot.y + 0.24).max(0.1);
            m.block(v(0., -0.5 * depth, 0.), v(0.81, depth, 0.87), bed);
            // The third gantry shares its station with a beacon, so a
            // pair of outriggers flank it. Others land between markers.
            let arms: &[f32] = if i == 2 { &[-0.81, 0.81] } else { &[0.] };
            for &dz in arms {
                if dz != 0. {
                    m.block(v(0., -depth * 0.5, dz * 0.72), v(0.7, depth, 0.65), bed);
                }
                let profile = |z| {
                    let mut points = [
                        v(-s, -depth, z),
                        v(0., -depth, z),
                        v(0., 0., z),
                        v(-s, -depth * 0.42, z),
                    ];
                    if s < 0. {
                        points.reverse();
                    }
                    points
                };
                let a = profile(dz - 0.096);
                let b = profile(dz + 0.096);
                let mut finish = [bed; 4];
                finish[if s < 0. { 0 } else { 2 }] = METAL;
                m.loft(a, b, finish);
                m.face([a[3], a[2], a[1], a[0]], bed);
                m.face(b, bed);
            }
            m.block(v(0., 0.048, 0.), v(0.90, 0.096, 0.94), METAL);
            m.block(v(0., 0.121, 0.), v(0.78, 0.05, 0.74), CARBON);
            gantry(&mut m, foot, s, light, false);
            let slot = i * 2 + usize::from(s > 0.);
            let (center, across) = g.course.station(z);
            let lens = center + across * (s * LAMP_X) + Vec3::Y * LAMP_Y;
            let source = diffuser(light);
            lamps[slot] = crate::StripLight {
                center: lens.extend(LAMP_WIDTH * 0.5).to_array(),
                across: across.extend(LAMP_DEPTH * 0.5).to_array(),
                radiance: (source.color * source.emission).extend(0.).to_array(),
            };
            m.axes = Mat3::IDENTITY;
        }
    }
    m.mesh.lights.extend(lamps);
}
#[cfg(feature = "racing")]
#[test]
fn race_mesh_has_valid_faces() {
    let ground = Ground::road(&[0.5; 256]);
    let mut output = crate::Output::default();
    let input = crate::Input {
        ground,
        state: [0.3; 8],
        fingers: [None; 2],
    };
    crate::COUPES.produce.unwrap()(&input, &mut output);
    let mut mesh = output.mesh;
    crate::COUPES.geometry.unwrap()(&input, &output.published, &mut mesh);
    mesh.bake_rigid();
    assert!(!mesh.geometry.indices.is_empty());
    super::spray(&mut mesh, &[[0., 1., 2., 0.025]]);
    for vertex in &mesh.geometry.vertices {
        let [x, y, z, _] = vertex.normal;
        assert!((v(x, y, z).length_squared() - 1.).abs() < 1e-4);
    }
    for triangle in mesh.geometry.indices.as_chunks::<3>().0 {
        let [a, b, c] = [0, 1, 2].map(|j| {
            let p = mesh.geometry.vertices[triangle[j] as usize].position;
            v(p[0], p[1], p[2])
        });
        assert!((b - a).cross(c - a).length_squared() > 0.);
    }
}
#[cfg(feature = "racing")]
#[test]
fn lights_travel_with_the_diffusers() {
    use crate::Bend;
    for time in [0., 0.453, 1.8, 2.32, 6.59, 21.71] {
        for bend in [
            Bend::default(),
            Bend::race(time, 1.),
            Bend::circuit(time, 1.),
        ] {
            let mut mesh = Mesh::default();
            course(
                &mut mesh,
                &Ground::road(&[0.4; 256]).with_course(bend),
                time,
            );
            mesh.bake_rigid();
            let mut corners = [0; 6];
            for vertex in mesh.geometry.vertices.iter().filter(|v| v.color[3] == 8.) {
                let p = Vec3::from_slice(&vertex.position);
                if (p.y - LAMP_Y).abs() > 0.001 {
                    continue;
                }
                let light = mesh
                    .lights
                    .iter()
                    .enumerate()
                    .find(|(_, lamp)| {
                        let delta = p - bend.inverse(Vec3::from_slice(&lamp.center));
                        (delta.x.abs() - lamp.center[3]).abs() < 0.003
                            && (delta.z.abs() - lamp.across[3]).abs() < 0.003
                            && delta.y.abs() < 0.001
                    })
                    .expect("unlit fixture corner");
                corners[light.0] += 1;
                for c in 0..3 {
                    assert_eq!(light.1.radiance[c], vertex.color[c] * vertex.color[3]);
                }
            }
            assert_eq!(corners, [12; 6]);
        }
    }
}
