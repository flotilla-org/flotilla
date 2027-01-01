//! World geometry for the press and the two Worlds.metal material studies.
use super::Mesh;
use glam::{vec3 as v, Vec3};

fn smooth(x: f32) -> f32 {
    let u = x.clamp(0., 1.);
    u * u * (3. - 2. * u)
}

const N: usize = 112;
const STRIDE: usize = N + 1;
fn coordinate(i: usize, extent: f32) -> f32 {
    (2. * i as f32 / N as f32 - 1.) * extent
}

fn profile(r: f32, w: f32) -> (f32, f32) {
    (
        w * smooth((1.19 - r) / 0.56),
        w * smooth(1. - (r - 1.44).abs() / 0.83),
    )
}

fn shaft_radius(dx: f32, dz: f32) -> f32 {
    (((dx - 0.26).max(0.) / 0.18).powi(2) + (dz.max(0.) / 0.23).powi(2)).sqrt()
}

/// Each cut gives two normalized shaft positions and pressure.
pub fn press(mesh: &mut Mesh, state: [f32; 8], cuts: &[[f32; 3]]) {
    let start = mesh.geometry.vertices.len();
    let mut rim = Vec::with_capacity(4 * N);
    let glow = state[5].clamp(0., 1.);
    let mut envelope = Vec::with_capacity(cuts.len().min(16));
    for j in 0..=N {
        let z = coordinate(j, 1.7);
        // A nearer, equally strong sweep wins at every x. Keep the other
        // candidates because the deepest cut and nearest ridge can differ.
        envelope.clear();
        for &[a, b, w] in cuts {
            let w = w.clamp(0., 1.);
            if w <= 0. {
                continue;
            }
            let gap = (2. * a.min(b) - 1. - z)
                .max(z - (2. * a.max(b) - 1.))
                .max(0.);
            // The bank ends at radius 2.27, or 0.523 along z and 0.669 along x.
            if gap >= 0.53 || envelope.iter().any(|&(d, p)| d <= gap && p >= w) {
                continue;
            }
            envelope.retain(|&(d, p)| d < gap || p > w);
            envelope.push((gap, w));
        }
        for i in 0..=N {
            let x = coordinate(i, 1.65);
            let mut gouge = 0f32;
            let mut radius = f32::INFINITY;
            let mut bank = 0f32;
            if x.abs() < 0.67 {
                for &(gap, w) in &envelope {
                    let r = shaft_radius(x.abs(), gap);
                    if r >= 2.27 {
                        continue;
                    }
                    let (cut, lip) = profile(r, w);
                    gouge = gouge.max(cut);
                    if r < radius || (r == radius && lip > bank) {
                        radius = r;
                        bank = lip;
                    }
                }
            }
            let lip = bank * (1. - gouge);
            let vein = (8. * z + 1.5 * (x * 4.).sin()).sin();
            let grain = (47. * x + 2. * vein + 3. * lip).cos();
            // A centre rib and two fine shoulders leave witness marks in
            // the swept footprint. Reversals reuse the deepest impression.
            let rib = smooth((0.072 - x.abs()) / 0.045) * gouge;
            let score = smooth(1. - (x.abs() - 0.215).abs() / 0.045) * gouge;
            let rise = lip * (0.128 + 0.014 * vein) - gouge * 0.174 - 0.052 * rib - 0.012 * score;
            let y = 1. + rise + (0.004 * vein + 0.0016 * grain) * (1. - gouge);
            let p = v(x, y, z);
            let core = v(x.clamp(-1.42, 1.42), y - 0.23, z.clamp(-1.47, 1.47));
            let delta = p - core;
            let p = core + 0.23 * delta.normalize();
            let grain_tint = 0.038 * grain + 0.063 * vein;
            let wet = (rib + 0.48 * score).min(1.);
            let col = v(1.06, 0.235, 0.094)
                .lerp(v(0.33, 0.023, 0.067), gouge)
                .lerp(v(1.44, 0.48, 0.17), lip)
                .lerp(v(0.028, 0.004, 0.018), wet)
                * (1. + grain_tint);
            let id = mesh.vertex(
                p,
                Vec3::Y,
                col,
                0.49 - 0.17 * gouge - 0.14 * wet,
                0.045 + glow * lip * 0.22,
                0.,
            );
            if i > 0 && j > 0 {
                let k = id - STRIDE as u32;
                mesh.geometry
                    .indices
                    .extend_from_slice(&[k - 1, id - 1, k, k, id - 1, id]);
            }
        }
    }
    let point = |idx: usize| Vec3::from_slice(&mesh.geometry.vertices[start + idx].position);
    let mut normals = Vec::with_capacity(STRIDE * STRIDE);
    for j in 0..=N {
        for i in 0..=N {
            let k = j * STRIDE + i;
            let dx = point(k + usize::from(i < N)) - point(k - usize::from(i > 0));
            let dz =
                point(k + STRIDE * usize::from(j < N)) - point(k - STRIDE * usize::from(j > 0));
            normals.push(dz.cross(dx).normalize());
        }
    }
    for (vert, n) in mesh.geometry.vertices[start..].iter_mut().zip(normals) {
        vert.normal[..3].copy_from_slice(&n.to_array());
    }
    rim.extend(0..N);
    rim.extend((0..N).map(|j| j * STRIDE + N));
    rim.extend((1..=N).rev().map(|i| N * STRIDE + i));
    rim.extend((1..=N).rev().map(|j| j * STRIDE));
    let mut prev = rim
        .into_iter()
        .map(|i| (start + i) as u32)
        .collect::<Vec<_>>();
    let crown = prev.clone();
    for ring in 1..=5 {
        let blend = ring as f32 / 5.;
        let mut next = Vec::with_capacity(prev.len());
        for &idx in &crown {
            let p = Vec3::from_slice(&mesh.geometry.vertices[idx as usize].position);
            let q = v(p.x.clamp(-1.42, 1.42), 0.77, p.z.clamp(-1.47, 1.47));
            // The upper grid already wraps down the shoulder. Continue
            // from its actual normal, including the steeper corners.
            let spoke = p - q;
            let wall = spoke.with_y(0.).normalize();
            let n = spoke.normalize().lerp(wall, blend).normalize();
            next.push(mesh.vertex(q + 0.23 * n, n, v(1.06, 0.235, 0.094), 0.46, 0.04, 0.));
        }
        connect(mesh, &prev, &next);
        prev = next;
    }
    let floor = prev
        .iter()
        .map(|&id| {
            let p = mesh.geometry.vertices[id as usize];
            mesh.vertex(
                Vec3::from_slice(&p.position).with_y(-0.1),
                Vec3::from_slice(&p.normal),
                v(0.28, 0.016, 0.058),
                0.52,
                0.02,
                0.,
            )
        })
        .collect::<Vec<_>>();
    connect(mesh, &prev, &floor);
}

fn connect(mesh: &mut Mesh, a: &[u32], b: &[u32]) {
    for i in 0..a.len() {
        let j = (i + 1) % a.len();
        mesh.geometry
            .indices
            .extend_from_slice(&[a[i], a[j], b[i], b[i], a[j], b[j]]);
    }
}

use crate::Study;

pub fn camera(state: [f32; 8], lattice: bool) -> crate::Camera {
    StudyDrive::from(state).camera(lattice)
}

pub fn study(mesh: &mut Mesh, state: [f32; 8], lattice: bool) {
    StudyDrive::from(state).study(mesh, lattice);
}

/// A common pose for the camera, proxy geometry and material shader.
/// Beat is continuous. Swell, glow and tension are unit magnitudes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct StudyDrive {
    pub beat: f32,
    pub swell: f32,
    pub glow: f32,
    pub tension: f32,
}

impl From<[f32; 8]> for StudyDrive {
    fn from(state: [f32; 8]) -> Self {
        Self {
            // Preserve the 142 BPM motion rate of the offline reference.
            beat: state[0] * 142. / 60.,
            swell: state[4].clamp(0., 1.),
            glow: state[5].clamp(0., 1.),
            tension: state[3].abs().min(1.),
        }
    }
}

impl StudyDrive {
    pub fn camera(self, lattice: bool) -> crate::Camera {
        let beat = self.beat;
        let t = (beat - 8.).max(0.);
        let radius =
            4.85 - 0.42 * t.min(1.) - 2.7 * t * (-4. * t).exp() + if lattice { 0.37 } else { 0. };
        let (s, c) = (0.32 * (0.31 * beat).cos()).sin_cos();
        let target = Vec3::Y * 1.65;
        crate::Camera {
            target,
            eye: target - radius * v(0., s, c),
            fov_y: 2. * (16f32 / 9. / 3.85).atan(),
        }
    }

    pub fn study(self, mesh: &mut Mesh, lattice: bool) {
        let Self {
            beat: t,
            swell,
            glow,
            tension,
        } = self;
        let first_vertex = mesh.geometry.vertices.len();
        let proxy_start = mesh.geometry.indices.len() as u32;
        if lattice {
            jewels(mesh, t, swell, glow, tension)
        } else {
            porcelain(mesh, t, swell, glow, tension)
        }
        // Mirror the Metal coordinates for the auxiliary passes just as in study.slang.
        for vertex in &mut mesh.geometry.vertices[first_vertex..] {
            vertex.position[2] *= -1.;
            vertex.normal[2] *= -1.;
        }
        mesh.study = Some(Study {
            controls: [t, swell, glow, tension],
            lattice,
            proxy_start,
            proxy_end: mesh.geometry.indices.len() as u32,
        });
    }
}

// Sample the original smooth union before torsion. Each crossed cell owns
// one vertex. Each sign-changing grid edge joins its four neighbouring cells.
fn porcelain(mesh: &mut Mesh, t: f32, swell: f32, glow: f32, tension: f32) {
    const W: usize = 46;
    const H: usize = 68;
    const S: usize = W * W;
    const STEP: f32 = 0.046;
    let axis = [1, W, S];
    let lobes = [-1., 0., 1.].map(|i| {
        let (sn, cs) = (0.87 * t + i * 2.1).sin_cos();
        let (s, c) = (0.62 * sn).sin_cos();
        (i * 0.68, 0.13 * cs, 0.29 + 0.095 * cs, s, c)
    });
    let mut field = vec![0.; S * H];
    let coord =
        |x: usize, y: usize, z: usize| v(x as f32 - 22.5, y as f32 - 33.5, z as f32 - 22.5) * STEP;
    for y in 0..H {
        let h = coord(0, y, 0).y * (1.06 + 0.085 * swell);
        for z in 0..W {
            let pz = coord(0, y, z).z;
            let warp = 0.026 * (6. * pz - 0.5 * t).cos();
            for x in 0..W {
                let px = coord(x, y, z).x;
                let mut d = 10f32;
                for (cy, cz, offset, s, c) in lobes {
                    let a = (px * c - (h - cy) * s).abs() - offset;
                    let b = (px * s + (h - cy) * c) * 0.80;
                    let bdist = (a * a + b * b + (pz - cz) * (pz - cz)).sqrt();
                    d = d.min(bdist) - (0.31 - (d - bdist).abs()).max(0.).powi(2) * (0.25 / 0.31);
                }
                field[x + z * W + y * S] =
                    d - 0.32 - 0.085 * swell + warp * (10. * px + 2. * h).sin();
            }
        }
    }
    let twist = 1.35 + 0.52 * (0.63 * t).sin() + 0.48 * tension;
    let mut ids = vec![u32::MAX; 2 * S];
    for y in 0..H - 1 {
        for z in 0..W - 1 {
            for x in 0..W - 1 {
                let i = x + z * W + y * S;
                if field[i].abs() > 0.12 {
                    continue;
                }
                let offsets = [0, 1, W, 1 + W, S, S + 1, S + W, S + W + 1];
                let d = offsets.map(|off| field[i + off]);
                if d.iter().all(|&a| (a < 0.) == (d[0] < 0.)) {
                    continue;
                }
                let mut q = Vec3::ZERO;
                let mut n = Vec3::ZERO;
                let mut count = 0.;
                for k in 0..8 {
                    let corner = v((k & 1) as f32, (k >> 2) as f32, ((k >> 1) & 1) as f32);
                    for (bit, dir) in [(1, Vec3::X), (2, Vec3::Z), (4, Vec3::Y)] {
                        if k & bit != 0 {
                            continue;
                        }
                        let a = d[k];
                        let b = d[k | bit];
                        n += (b - a) * dir;
                        if (a < 0.) != (b < 0.) {
                            q += corner + dir * (a / (a - b));
                            count += 1.;
                        }
                    }
                }
                let p = coord(x, y, z) + STEP * q / count;
                let (s, c) = (-0.41 * t - p.y * twist).sin_cos();
                let rotate = |a: Vec3| v(c * a.x - s * a.z, a.y, s * a.x + c * a.z);
                n.y += twist * (p.x * n.z - p.z * n.x);
                let p = rotate(p);
                let rings = ((p.x + 0.17).hypot(p.y + 0.12)
                    + p.z * 0.22
                    + 0.044 * (6. * p.y + t * 0.52).sin())
                    * 155.;
                let n = (rotate(n.normalize_or_zero()) + 0.043 * rings.cos() * v(1., 0.38, 0.12))
                    .normalize_or_zero();
                let color = v(0.27, 0.006, 0.137).lerp(
                    v(1.62, 0.52, 0.21),
                    (0.53 + 0.56 * n.dot(v(-0.55, 0.72, 0.46)))
                        .clamp(0., 1.)
                        .powi(2),
                );
                let a = mesh.vertex(p + Vec3::Y * 1.65, n, color, 0.29, 0.12 + glow * 0.2, 0.);
                ids[i % (2 * S)] = a;
                for j in 0..3 {
                    if (d[0] < 0.) == (d[1 << j] < 0.) {
                        continue;
                    }
                    let u = axis[(j + 1) % 3];
                    let w = axis[(j + 2) % 3];
                    let [b, c, e] = [u, u + w, w].map(|off| ids[(i - off) % (2 * S)]);
                    if d[0] < 0. {
                        mesh.geometry.indices.extend_from_slice(&[a, e, c, a, c, b])
                    } else {
                        mesh.geometry.indices.extend_from_slice(&[a, b, c, a, c, e])
                    }
                }
            }
        }
    }
}

// Invert the sector fold in Worlds.metal to emit nine twisted struts per
// course. Facets keep individual normals so the same lights pick them out.
fn jewels(mesh: &mut Mesh, t: f32, swell: f32, glow: f32, tension: f32) {
    let twist = 0.72 + 0.28 * (t * 0.52).cos() + 0.5 * tension;
    let step = std::f32::consts::TAU / 9.;
    let tint = |p: Vec3| {
        let gold = smooth(((6. * p.y - t * 1.57 + 2. * p.z).sin() - 0.36) / 0.48);
        v(0.012, 0.69, 0.84).lerp(v(1.6, 0.34, 0.044), gold)
    };
    let center = Vec3::Y * 1.65;
    for sector in 0..9 {
        let angle = step * sector as f32;
        let (s, c) = angle.sin_cos();
        let warp = |d: Vec3| {
            let radius = 0.47 + 0.066 * (d.y / 0.38 * 1.6 - 1.35 * t).cos() + 0.099 * swell;
            let x = (radius + d.x) * c - d.z * s;
            let z = (radius + d.x) * s + d.z * c;
            let y = d.y * (1. - 0.12 * swell) - 0.09 * (5. * z + std::f32::consts::PI * t).sin();
            let (sn, cs) = (-0.32 * t - y * twist).sin_cos();
            v(x * cs - z * sn, y, x * sn + z * cs)
        };
        for row in -3..=3 {
            let h = row as f32 * 0.38;
            let o = Vec3::Y * h;
            let r = 0.106 + 0.045 * swell + 0.037 * (2. * row as f32 + t).cos();
            let points = [Vec3::X, Vec3::Z, -Vec3::X, -Vec3::Z].map(|u| warp(o + r * u));
            for sign in [-1., 1.] {
                let top = warp(o + sign * r * Vec3::Y);
                for j in 0..4 {
                    let a = points[j];
                    let b = points[(j + 1) % 4];
                    let n = sign * (b - top).cross(a - top).normalize();
                    let index = mesh.geometry.vertices.len() as u32;
                    for p in [top, a, b] {
                        mesh.vertex(center + p, n, tint(p), 0.19, 0.21 + 0.8 * glow, 0.);
                    }
                    mesh.geometry
                        .indices
                        .extend_from_slice(&[index, index + 1, index + 2]);
                }
            }
            let mut brace = |from: Vec3, to: Vec3| {
                let mut prev = [0; 4];
                let dir = (warp(to) - warp(from)).normalize();
                let u = dir.any_orthonormal_vector();
                let w = dir.cross(u);
                for i in 0..=4 {
                    let p = warp(from.lerp(to, i as f32 * 0.25));

                    let ids = [u, w, -u, -w].map(|n| {
                        mesh.vertex(center + p + n * 0.011, n, tint(p), 0.26, 0.5 + glow, 0.)
                    });
                    if i > 0 {
                        connect(mesh, &prev, &ids);
                    }
                    prev = ids;
                }
            };
            let radius = 0.47 + 0.066 * (row as f32 * 1.6 - 1.35 * t).cos() + 0.099 * swell;
            let edge = radius * (step * 0.5).tan();
            brace(o - Vec3::Z * edge, o + Vec3::Z * edge);
            if row < 3 {
                brace(o, o + 0.38 * Vec3::Y);
                for side in [-1., 1.] {
                    let joint = o + v(0., 0.19, 0.19 * side);
                    brace(o, joint);
                    brace(joint, o + 0.38 * Vec3::Y);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(mesh: &Mesh) {
        assert!(mesh.geometry.indices.len() > 300);
        assert!(mesh
            .geometry
            .indices
            .iter()
            .all(|&index| (index as usize) < mesh.geometry.vertices.len()));
        for vert in &mesh.geometry.vertices {
            assert!(Vec3::from_slice(&vert.normal).is_normalized());
            assert!(Vec3::from_slice(&vert.position).is_finite());
        }
    }

    #[test]
    fn study_controls_preserve_tempo_and_limit_levels() {
        let state = [3.75, 9., -2., -0.625, 1.25, 0.375, 4., 5.];
        for lattice in [false, true] {
            let mut mesh = Mesh::default();
            study(&mut mesh, state, lattice);
            assert_eq!(mesh.study.unwrap().controls, [8.875, 1., 0.375, 0.625]);
        }
    }

    #[test]
    fn touch_during_emergence_preserves_each_deeper_cut() {
        let partial = [0.1, 0.9, 0.10896197];
        let touch = [0.9, 0.51, 1.];
        let render = |cuts: &[[f32; 3]]| {
            let mut mesh = Mesh::default();
            press(&mut mesh, [0.; 8], cuts);
            mesh
        };
        let shallow = render(&[partial]);
        let deep = render(&[touch]);
        let mixed = render(&[partial, touch]);
        let centre = |mesh: &Mesh| {
            mesh.geometry
                .vertices
                .iter()
                .find(|v| v.position[0] == 0. && v.position[2] == 0.)
                .unwrap()
                .position[1]
        };
        assert!(centre(&deep) < centre(&shallow));
        assert_eq!(centre(&mixed), centre(&deep));
        assert!(mixed == render(&[touch, partial]));
        assert!(mixed == render(&[partial, touch, touch]));
        assert!(deep == render(&[touch, [0.51, 0.9, 1.]]));
        check(&mixed);
    }

    #[test]
    fn press_shoulder_faces_outwards_on_every_side_and_corner() {
        let mut mesh = Mesh::default();
        press(&mut mesh, [0.; 8], &[]);
        for tri in mesh.geometry.indices[6 * N * N..].chunks_exact(3) {
            let point = |id: u32| Vec3::from_slice(&mesh.geometry.vertices[id as usize].position);
            let a = point(tri[0]);
            let face = (point(tri[1]) - a).cross(point(tri[2]) - a);
            assert!(face.dot(a.with_y(0.)) > 0., "{a:?} {face:?}");
        }
    }

    #[test]
    fn ribs_are_confined_to_the_swept_path() {
        let mut mesh = Mesh::default();
        press(&mut mesh, [0.; 8], &[[0.25, 0.75, 1.]]);
        let height = |i: usize, j: usize| mesh.geometry.vertices[j * STRIDE + i].position[1];
        let m = N / 2;
        assert!(height(m, m) + 0.05 < height(m + 4, m));
        assert!(height(m + 4, m) < 0.83);
        assert!(height(m, m + 35) > 0.99);
    }

    #[test]
    fn across_draws_and_reversal() {
        let mut original = Mesh::default();
        press(&mut original, [0.; 8], &[]);
        let mut motion = Mesh::default();
        press(&mut motion, [0.; 8], &[[0.1, 0.9, 1.]]);
        check(&motion);
        let mut reverse = Mesh::default();
        press(&mut reverse, [0.; 8], &[[0.9, 0.1, 1.]]);
        assert_eq!(motion, reverse);
        let mut raised = false;
        let mut carved = false;
        for (before, after) in original
            .geometry
            .vertices
            .iter()
            .zip(motion.geometry.vertices.iter())
        {
            let [x, y, z, _] = after.position;
            if x.abs() < 0.34 && z.abs() < 0.8 {
                carved = true;
                assert!(y < 0.83);
            }
            if y > 1.08 {
                raised = true;
            }
            if x.abs() > 0.84 {
                assert_eq!(before, after);
            }
        }
        assert!(raised && carved);
    }

    #[test]
    fn moving_studies_stay_closed_in_bounds() {
        for lattice in [false, true] {
            for i in 0..36 {
                let mut mesh = Mesh::default();
                let mut state = [0.; 8];
                state[0] = i as f32 * 0.38;
                state[3] = (i % 2) as f32;
                state[4] = ((i / 2) % 2) as f32;
                study(&mut mesh, state, lattice);
                check(&mesh);
                if !lattice {
                    let mut edges = std::collections::HashMap::new();
                    for tri in mesh.geometry.indices.as_chunks::<3>().0 {
                        for j in 0..3 {
                            let a = tri[j];
                            let b = tri[(j + 1) % 3];
                            *edges.entry((a.min(b), a.max(b))).or_insert(0) +=
                                if a < b { 1 } else { -1 };
                        }
                    }
                    assert!(edges.values().all(|&n| n == 0));
                }
            }
        }
    }
}
