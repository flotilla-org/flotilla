//! Solid parts: shuttle, pirn, race board and reed rails. The material tag
//! says what moves them, see `place` in works.wgsl.
use glam::{vec3, Vec3};
use std::f32::consts::{PI, TAU};

const WOOD: f32 = 0.;
const METAL: f32 = 1.;
const WOUND: f32 = 2.;
const OAK: f32 = 3.;
const FLOOR: f32 = 4.;
const REED: f32 = 8.;
const SHUTTLE: f32 = 16.;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Corner {
    pub at: [f32; 4],
    pub normal: [f32; 4],
}

#[derive(Default)]
pub struct Timber {
    pub corners: Vec<Corner>,
    pub indices: Vec<u32>,
}

impl Timber {
    fn face(&mut self, [a, b, c, d]: [Vec3; 4], normal: Vec3, kind: f32) {
        let base = self.corners.len() as u32;
        self.corners.extend([a, b, c, d].map(|p| Corner {
            at: p.extend(kind).to_array(),
            normal: normal.extend(0.).to_array(),
        }));
        self.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
    }

    /// A box with chamfered long edges, extruded along X.
    fn rail(&mut self, lo: Vec3, hi: Vec3, bevel: f32, kind: f32) {
        let ring = [
            (lo.y, lo.z + bevel),
            (lo.y + bevel, lo.z),
            (hi.y - bevel, lo.z),
            (hi.y, lo.z + bevel),
            (hi.y, hi.z - bevel),
            (hi.y - bevel, hi.z),
            (lo.y + bevel, hi.z),
            (lo.y, hi.z - bevel),
        ];
        let middle = (lo + hi) * 0.5;
        for i in 0..8 {
            let ((ay, az), (by, bz)) = (ring[i], ring[(i + 1) % 8]);
            let mut n = vec3(0., bz - az, ay - by).normalize();
            if n.dot(vec3(
                0.,
                (ay + by) * 0.5 - middle.y,
                (az + bz) * 0.5 - middle.z,
            )) < 0.
            {
                n = -n;
            }
            let quad = [
                vec3(lo.x, ay, az),
                vec3(hi.x, ay, az),
                vec3(hi.x, by, bz),
                vec3(lo.x, by, bz),
            ];
            self.face(quad, n, kind);
        }
    }

    /// Skin a run of closed sections. Smooth normals, except where
    /// neighbouring facets turn sharply.
    fn skin(&mut self, sections: &[Vec<Vec3>], kind: impl Fn(Vec3) -> f32) {
        let around = sections[0].len();
        let facet = |i: usize, j: usize| {
            let (a, b) = (&sections[i], &sections[i + 1]);
            let k = (j + 1) % around;
            (b[k] - a[j]).cross(a[k] - b[j]).normalize_or_zero()
        };
        for i in 0..sections.len() - 1 {
            for j in 0..around {
                let k = (j + 1) % around;
                let own = facet(i, j);
                if own == Vec3::ZERO {
                    continue;
                }
                let base = self.corners.len() as u32;
                for (si, pj) in [(i, j), (i + 1, j), (i + 1, k), (i, k)] {
                    let mut sum = Vec3::ZERO;
                    for fi in [si.wrapping_sub(1), si] {
                        for fj in [(pj + around - 1) % around, pj] {
                            if fi < sections.len() - 1 {
                                let n = facet(fi, fj);
                                if n.dot(own) > 0.72 {
                                    sum += n;
                                }
                            }
                        }
                    }
                    let p = sections[si][pj];
                    let middle = (sections[i][j] + sections[i + 1][k]) * 0.5;
                    self.corners.push(Corner {
                        at: p.extend(kind(middle)).to_array(),
                        normal: (sum + own * 1e-3).normalize().extend(0.).to_array(),
                    });
                }
                self.indices.extend([0, 1, 2, 0, 2, 3].map(|v| base + v));
            }
        }
    }

    fn shuttle(&mut self) {
        const LONG: f32 = 8.4;
        const WELL: f32 = 4.7;
        let section = |x: f32, open: bool| -> Vec<Vec3> {
            let u = (x / LONG).abs().min(1.);
            let taper = (1. - u.powf(2.7)).max(0.).powf(0.72);
            let (w, h) = (1.42 * taper + 0.015, 0.98 * taper + 0.015);
            let round = |a: f32| {
                let (s, c) = a.sin_cos();
                let e = |v: f32| v.signum() * v.abs().powf(0.62);
                vec3(x, h * e(s), w * e(c))
            };
            // From the right rim, under the hull, to the left rim.
            let rim = 0.30 * PI;
            let under = PI + 2. * rim;
            let mut ring: Vec<_> = (0..=40)
                .map(|i| round(rim - under * i as f32 / 40.))
                .collect();
            let (left, right) = (ring[40], ring[0]);
            // Back across the top, dipping into the well where it is open.
            let floor = -0.42 * h;
            for i in 1..16 {
                let t = i as f32 / 16.;
                let flat = round(PI - rim + (2. * rim - PI) * t);
                let inner = 0.80;
                ring.push(if open {
                    let (z, y) = match i {
                        1..=5 => (
                            left.z * inner,
                            left.y + (floor - left.y) * (i - 1) as f32 / 4.,
                        ),
                        6..=10 => (left.z * inner * (1. - (i - 5) as f32 / 3.), floor),
                        _ => (
                            right.z * inner,
                            floor + (right.y - floor) * (i - 11) as f32 / 4.,
                        ),
                    };
                    vec3(x, y, z)
                } else {
                    flat
                });
            }
            ring
        };
        let mut sections = Vec::new();
        let ends = |from: f32, to: f32, n: usize| {
            (0..=n).map(move |i| from + (to - from) * i as f32 / n as f32)
        };
        sections.extend(ends(-LONG, -WELL, 26).map(|x| section(x, false)));
        sections.extend(ends(-WELL, WELL, 24).map(|x| section(x, true)));
        sections.extend(ends(WELL, LONG, 26).map(|x| section(x, false)));
        self.skin(&sections, |p| {
            SHUTTLE + if p.x.abs() > 7.05 { METAL } else { WOOD }
        });
        // The pirn, fat with weft, on a bare spindle.
        let turned = |x: f32, r: f32| -> Vec<Vec3> {
            (0..28)
                .map(|i| {
                    let (s, c) = (TAU * i as f32 / 28.).sin_cos();
                    vec3(x, 0.20 + r * s, r * c)
                })
                .collect()
        };
        let wound: Vec<_> = ends(-3.5, 3.6, 40)
            .map(|x| {
                let shoulder =
                    ((x + 3.5) / 2.6).clamp(0., 1.).sqrt() * ((3.6 - x) / 0.5).clamp(0., 1.).sqrt();
                turned(x, 0.13 + 0.50 * shoulder)
            })
            .collect();
        self.skin(&wound, |_| SHUTTLE + WOUND);
        let spindle: Vec<_> = ends(-4.55, 4.65, 8).map(|x| turned(x, 0.10)).collect();
        self.skin(&spindle, |_| SHUTTLE + METAL);
        // The eye that pays out the weft, on the side facing the cloth.
        let eye: Vec<_> = [(-1.2, 0.09), (-1.2, 0.2), (-0.85, 0.24)]
            .map(|(z, r)| {
                (0..20)
                    .map(|i| {
                        let (s, c) = (TAU * i as f32 / 20.).sin_cos();
                        vec3(-5.6 + r * c, 0.02 + r * s, z)
                    })
                    .collect()
            })
            .to_vec();
        self.skin(&eye, |_| SHUTTLE + METAL);
    }

    pub fn build() -> Self {
        let mut t = Self::default();
        t.shuttle();
        // The race follows the lower sheet and swings with the reed.
        let slope = 9. / 20.;
        let base = t.corners.len();
        t.rail(
            vec3(-98., -1.9, -7.4),
            vec3(98., -0.55, 0.1),
            0.12,
            REED + OAK,
        );
        for c in &mut t.corners[base..] {
            // Shear a level board, measured from the reed at z = 13.
            c.at[1] -= slope * (c.at[2] + 13.);
            let n = vec3(0., c.normal[1], c.normal[2] + slope * c.normal[1]).normalize();
            c.normal = n.extend(0.).to_array();
        }
        t.rail(vec3(-98., 7.2, -0.8), vec3(98., 9.4, 0.8), 0.25, REED + OAK);
        t.rail(
            vec3(-98., -10.4, -0.5),
            vec3(98., -7.4, 1.4),
            0.2,
            REED + OAK,
        );
        // Fixed frame: cloth rest in front, warp rest behind, side posts.
        t.rail(vec3(-98., -4., -114.), vec3(98., -0.05, -110.), 0.4, OAK);
        t.rail(vec3(-98., -4., 94.), vec3(98., -0.1, 98.), 0.4, OAK);
        for x in [-105., 99.] {
            t.rail(vec3(x, -70., 24.), vec3(x + 6., 60., 31.), 0.5, OAK);
            t.rail(vec3(x, -14., -114.), vec3(x + 6., -8., 98.), 0.5, OAK);
        }
        t.rail(vec3(-420., -72., -420.), vec3(420., -70., 420.), 0.5, FLOOR);
        t.rail(vec3(-101., 52., 24.), vec3(101., 60., 31.), 0.5, OAK);
        t
    }
}

#[test]
fn solid_parts_have_unit_normals_and_valid_indices() {
    let t = Timber::build();
    assert!(t.corners.iter().all(|c| {
        let n = Vec3::from_slice(&c.normal);
        c.at.iter().all(|v| v.is_finite()) && (n.length() - 1.).abs() < 1e-3
    }));
    assert!(t.indices.iter().all(|&i| (i as usize) < t.corners.len()));
}
