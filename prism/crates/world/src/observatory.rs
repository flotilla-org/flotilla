//! Four concentric shutters. Their planes share the light axis so a real
//! opening through all four leaves a lit path to the centre of the booth.
use super::{Camera, Mesh};
use glam::{vec3 as v, Vec3};
use std::f32::consts::TAU;

pub const SOURCE: Vec3 = v(0., 1., 0.);
pub fn axis() -> Vec3 {
    v(-0.28, 0.82, 0.53).normalize()
}

struct Ring {
    radius: f32,
    tangent: Vec3,
    normal: Vec3,
}

impl Ring {
    fn panel(
        &self,
        m: &mut Mesh,
        arc: [f32; 2],
        radial: [f32; 2],
        depth: [f32; 2],
        tint: Vec3,
        emission: f32,
    ) {
        let points = arc.map(|angle| {
            let (s, c) = angle.sin_cos();
            let r = axis() * c + self.tangent * s;
            let p = |i: usize, j: usize| {
                SOURCE + r * (self.radius + radial[i]) + self.normal * depth[j]
            };
            [p(0, 0), p(1, 0), p(1, 1), p(0, 1)]
        });
        let [a, b] = points;
        let mut face = |quad: [Vec3; 4]| {
            let n = (quad[1] - quad[0]).cross(quad[3] - quad[0]).normalize();
            let k = m.geometry.vertices.len() as u32;
            for p in quad {
                m.vertex(p, n, tint, 0.22, emission, 3.);
            }
            m.geometry
                .indices
                .extend([k, k + 1, k + 2, k, k + 2, k + 3]);
        };
        face(a);
        face(b);
        for j in 0..4 {
            let k = (j + 1) % 4;
            face([a[j], a[k], b[k], b[j]]);
        }
    }
}

pub fn shutters(m: &mut Mesh, turns: [f32; 4], bands: [f32; 3]) {
    let brass = v(0.87, 0.43, 0.12);
    let dark = v(0.042, 0.074, 0.13);
    let meridian = Vec3::X.cross(axis()).normalize();
    let east = axis().cross(meridian);
    for (i, turn) in turns.into_iter().enumerate() {
        let (s, c) = (-0.93 + 0.56 * i as f32).sin_cos();
        let tangent = east * c + meridian * s;
        let ring = Ring {
            radius: 8.1 + i as f32 * 0.73,
            tangent,
            normal: axis().cross(tangent),
        };
        let tint = [
            v(1., 0.27, 0.065),
            v(0.04, 0.78, 1.),
            v(1., 0.66, 0.18),
            v(0.33, 0.18, 1.),
        ][i];
        let step = TAU / 96.;
        for j in 0..96 {
            let center = turn + step * j as f32;
            let segment = [center - step * 0.498, center + step * 0.498];
            // A cutout every quarter turn, flanked by two continuous rails.
            for side in [-1., 1.] {
                let d = side * 0.98;
                ring.panel(
                    m,
                    segment,
                    [-0.14, 0.14],
                    [d - 0.046, d + 0.046],
                    brass,
                    0.035,
                );
            }
            if (3..=21).contains(&(j % 24)) {
                ring.panel(m, segment, [-0.078, 0.078], [-0.94, 0.94], dark, 0.02);
            }
            let len = if j % 6 == 0 {
                0.9
            } else if j % 3 == 0 {
                0.46
            } else {
                0.19
            };
            let tick = [center - 0.005, center + 0.005];
            ring.panel(
                m,
                tick,
                [0.08, 0.12],
                [-0.98, -0.98 + len],
                tint,
                1.6 + bands[i % 3] * 3.,
            );
            ring.panel(
                m,
                tick,
                [-0.16, -0.08],
                [0.98 - len, 0.98],
                tint,
                1.6 + bands[i % 3] * 3.,
            );
            if j % 3 == 0 {
                ring.panel(
                    m,
                    [center - 0.025, center + 0.025],
                    [0.12, 0.33],
                    [-1.05, -0.78],
                    brass,
                    0.,
                );
            }
        }
    }
}

// Deck A's playhead sample sits at the near edge of the groove. The ribbon
// occupies the same depth and shadow passes as the cartridge and the spindle.
pub fn groove(m: &mut Mesh, record: Vec3, bands: &[[f32; 3]; 256]) {
    let start = m.geometry.vertices.len() as u32;
    for (i, &[lo, mid, hi]) in bands.iter().enumerate() {
        let (s, c) = ((i as f32 - 60.) * TAU / 256.).sin_cos();
        let ray = v(s, 0., -c);
        let spectrum = v(lo, mid * 1.3, hi * 2.35);
        let tint = spectrum / spectrum.max_element().max(0.001);
        let energy = spectrum.length().min(1.);
        let center = record + ray * 1.16 + Vec3::Y * (0.065 + 0.13 * energy);
        for j in 0..8 {
            let (y, r) = (TAU * j as f32 / 8.).sin_cos();
            let n = ray * r + Vec3::Y * y;
            let p = center + ray * (r * 0.034) + Vec3::Y * (y * (0.025 + 0.12 * energy));
            m.vertex(
                p,
                n,
                if i == 60 {
                    Vec3::ONE
                } else {
                    v(0.025, 0.09, 0.28) + tint * tint
                },
                0.23,
                1. + energy * 2.,
                4.,
            );
            if i > 0 {
                let k = start + i as u32 * 8;
                let (u, w) = (k + j, k + (j + 1) % 8);
                m.geometry.indices.extend([u - 8, w - 8, u, u, w - 8, w]);
            }
        }
    }
}

pub fn cameras(record: Vec3) -> [Camera; 3] {
    let lens = |eye, target, fov_y| Camera { eye, target, fov_y };
    [
        lens(v(-3., 7.1, -18.5), v(0., 2.9, 0.), 0.94),
        lens(
            record + v(-0.9, 1.6, -2.9),
            record + v(0.42, 0.13, 0.),
            0.89,
        ),
        lens(v(3.5, 2.6, -4.), SOURCE + axis() * 8., 1.12),
    ]
}
