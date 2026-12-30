//! The lamplighter and the sled, posed from the ride and rebuilt each frame.
//! The articulated mesh stays within the existing 8192-vertex rider buffer.
use crate::{
    course::Frame,
    land::{kind, lantern, Shape},
    ride::{Pose, TAIL},
};
use glam::{vec3, Mat3, Vec3};

/// Round shapes standing in for the rider when a lamp or the wet road asks
/// what is in the way.
pub const CAPSULES: usize = 6;

#[derive(Default)]
pub struct Rider {
    pub shape: Shape,
    pub capsules: [[f32; 8]; CAPSULES],
    /// The lit end of the pole.
    pub ember: Vec3,
    pub lantern: Vec3,
    /// Where each runner's heel meets the road.
    pub heels: [Vec3; 2],
    pub axes: Mat3,
}

/// Elbow or knee between two points, bent towards `out`.
fn bend(a: Vec3, b: Vec3, upper: f32, lower: f32, out: Vec3) -> (Vec3, Vec3) {
    let to = b - a;
    let d = to.length().clamp(0.05, (upper + lower) * 0.998);
    let along = to.normalize_or(-Vec3::Y);
    let end = a + along * d;
    let x = (upper * upper - lower * lower + d * d) / (2. * d);
    let h = (upper * upper - x * x).max(0.).sqrt();
    let out = (out - along * out.dot(along)).normalize_or(Vec3::Z);
    (a + along * x + out * h, end)
}

/// Rings of an oval cross-section, joined into one skin.
struct Ring {
    centre: Vec3,
    x: Vec3,
    z: Vec3,
}

fn skin(b: &mut Shape, rings: &[Ring], kind: f32, color: Vec3, extra: f32, cap: bool) {
    const SIDES: u32 = 18;
    let base = b.vertices.len() as u32;
    let point = |r: &Ring, j: u32| {
        let (s, c) = (j as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
        r.centre + r.x * c + r.z * s
    };
    for (i, r) in rings.iter().enumerate() {
        let a = &rings[i.saturating_sub(1)];
        let e = &rings[(i + 1).min(rings.len() - 1)];
        for j in 0..SIDES {
            let round = point(r, (j + 1) % SIDES) - point(r, (j + SIDES - 1) % SIDES);
            let down = point(e, j) - point(a, j);
            let p = point(r, j);
            let mut n = round.cross(down).normalize_or(Vec3::Y);
            if n.dot(p - r.centre) < 0. {
                n = -n;
            }
            b.vertex(p, kind, n, color, extra);
        }
    }
    for i in 0..rings.len() as u32 - 1 {
        for j in 0..SIDES {
            let k = (j + 1) % SIDES;
            let [p, q, r, s] = [
                i * SIDES + j,
                i * SIDES + k,
                (i + 1) * SIDES + k,
                (i + 1) * SIDES + j,
            ]
            .map(|n| base + n);
            b.indices.extend([p, q, r, p, r, s]);
        }
    }
    if cap {
        for (ring, n) in [
            (0, rings[0].centre - rings[1].centre),
            (
                rings.len() - 1,
                rings[rings.len() - 1].centre - rings[rings.len() - 2].centre,
            ),
        ] {
            let m = b.vertex(
                rings[ring].centre,
                kind,
                n.normalize_or(Vec3::Y),
                color,
                extra,
            );
            for j in 0..SIDES {
                b.indices.extend([
                    m,
                    base + ring as u32 * SIDES + j,
                    base + ring as u32 * SIDES + (j + 1) % SIDES,
                ]);
            }
        }
    }
}

fn ball(b: &mut Shape, c: Vec3, axes: Mat3, r: Vec3, kind: f32, color: Vec3) {
    const RINGS: usize = 9;
    let rings: Vec<Ring> = (0..=RINGS)
        .map(|i| {
            let (s, h) = (i as f32 / RINGS as f32 * std::f32::consts::PI).sin_cos();
            let s = s.max(0.02);
            Ring {
                centre: c + axes.y_axis * h * r.y,
                x: axes.x_axis * s * r.x,
                z: axes.z_axis * s * r.z,
            }
        })
        .collect();
    skin(b, &rings, kind, color, 0., false);
}

/// A tube with round ends and a smooth change of thickness.
fn limb(b: &mut Shape, line: &[(Vec3, f32)], kind: f32, color: Vec3, extra: f32) {
    let last = line.len() - 1;
    let start = (line[1].0 - line[0].0).normalize_or(Vec3::Y);
    let end = (line[last].0 - line[last - 1].0).normalize_or(Vec3::Y);
    let mut out = Vec::new();
    for a in [0.12f32, 0.55, 0.98, 1.3] {
        out.push((line[0].0 - start * line[0].1 * a.cos(), line[0].1 * a.sin()));
    }
    for i in 0..last {
        let ((p, r), (q, s)) = (line[i], line[i + 1]);
        let before = line[i.saturating_sub(1)].0;
        let after = line[(i + 2).min(last)].0;
        for k in 0..5 {
            // Round the corner at a joint without leaving the bones by much.
            let u = k as f32 / 5.;
            let (u2, u3) = (u * u, u * u * u);
            let (m, n) = ((q - before) * 0.32, (after - p) * 0.32);
            let c = p * (2. * u3 - 3. * u2 + 1.)
                + q * (3. * u2 - 2. * u3)
                + m * (u3 - 2. * u2 + u)
                + n * (u3 - u2);
            out.push((c, r + (s - r) * u2 * (3. - 2. * u)));
        }
    }
    out.push(line[last]);
    for a in [1.3f32, 0.98, 0.55, 0.12] {
        out.push((
            line[last].0 + end * line[last].1 * a.cos(),
            line[last].1 * a.sin(),
        ));
    }
    b.tube(&out, 14, kind, color, extra);
}

/// A strip of cloth with some thickness and a fold along its middle.
fn ribbon(
    b: &mut Shape,
    line: &[Vec3],
    flat: impl Fn(usize, Vec3) -> Vec3,
    wide: impl Fn(usize) -> f32,
    color: impl Fn(usize) -> Vec3,
    extra: f32,
) {
    let base = b.vertices.len() as u32;
    let n = line.len();
    const ACROSS: [f32; 5] = [-1., -0.55, 0., 0.55, 1.];
    for i in 0..n {
        let along = (line[(i + 1).min(n - 1)] - line[i.saturating_sub(1)]).normalize_or(Vec3::Z);
        let flat = flat(i, along);
        let flat = (flat - along * flat.dot(along)).normalize_or(along.any_orthonormal_vector());
        let up = flat.cross(along).normalize();
        for m in [1.0f32, -1.] {
            for e in ACROSS {
                let ripple = (e * 4.4 + i as f32 * 0.35).sin() * 0.010;
                let p = line[i] + flat * e * wide(i) + up * (ripple + m * 0.0035);
                let n = up * m - flat * m * (e * 4.4 + i as f32 * 0.35).cos() * 0.40;
                b.vertex(p, kind::CLOTH, n.normalize(), color(i), extra);
            }
        }
    }
    let row = 2 * ACROSS.len() as u32;
    for i in 0..n as u32 - 1 {
        for m in 0..2 {
            for j in 0..ACROSS.len() as u32 - 1 {
                let a = base + i * row + m * ACROSS.len() as u32 + j;
                b.indices
                    .extend([a, a + 1, a + row + 1, a, a + row + 1, a + row]);
            }
        }
    }
}

impl Rider {
    pub fn pose(&mut self, p: &Pose, road: &Frame) {
        let b = &mut self.shape;
        b.clear();
        let forward = vec3(
            p.yaw.sin() * p.pitch.cos(),
            p.pitch.sin(),
            p.yaw.cos() * p.pitch.cos(),
        );
        let level = vec3(p.yaw.cos(), 0., -p.yaw.sin());
        let up = forward.cross(level).normalize();
        // The sled follows the bank of the road. In a slide the outer runner
        // lifts a little.
        let tip = p.bank + p.drift * p.slip * 0.10 + p.stumble * 0.10 * (p.seconds * 19.).sin();
        let right = (level - up * tip).normalize();
        let axes = Mat3::from_cols(right, forward.cross(right), forward);
        self.axes = axes;
        let origin = p.position + Vec3::Y * 0.012;
        let at = |x: f32, y: f32, z: f32| origin + axes * vec3(x, y, z);
        let iron = vec3(0.05, 0.052, 0.058);
        let ash = vec3(0.42, 0.235, 0.105);
        let brass = vec3(0.86, 0.56, 0.22);
        let roll = p.s / 0.115;
        self.heels = [at(-0.27, 0., -0.92), at(0.27, 0., -0.92)];

        // Sled. Ash runners shod with iron, curling up at the front.
        for side in [-1.0f32, 1.] {
            let x = 0.27 * side;
            let curl = [
                (-1.02, 0.10),
                (-0.92, 0.055),
                (0.55, 0.055),
                (0.78, 0.085),
                (0.95, 0.19),
                (1.0, 0.32),
                (0.93, 0.42),
            ];
            let shoe: Vec<_> = curl
                .iter()
                .map(|&(z, y)| (at(x, y - 0.018, z), 0.017))
                .collect();
            b.tube(&shoe, 6, kind::BRASS, vec3(0.55, 0.55, 0.57), 0.);
            let wood: Vec<_> = curl
                .iter()
                .map(|&(z, y)| (at(x, y + 0.022, z), 0.026))
                .collect();
            b.tube(&wood, 8, kind::WOOD, ash, 0.);
            // Foot board, seat posts and the bar.
            b.block(
                at(x, 0.105, -0.70),
                [axes.x_axis * 0.065, axes.y_axis * 0.012, axes.z_axis * 0.27],
                kind::WOOD,
                ash * 0.6,
                0.,
            );
            b.tube(
                &[
                    (at(x, 0.08, 0.45), 0.017),
                    (at(x * 0.93, 0.36, 0.40), 0.017),
                ],
                6,
                kind::WOOD,
                ash,
                0.,
            );
            b.tube(
                &[
                    (at(x, 0.08, -0.12), 0.02),
                    (at(x * 0.95, 0.40, -0.10), 0.02),
                    (at(x * 0.9, 0.97, -0.20), 0.017),
                ],
                7,
                kind::WOOD,
                ash,
                0.,
            );
            // Small wheels let the iron sit a finger above the paving.
            for z in [-0.55, 0.52] {
                let c = at(x + 0.055 * side, 0.115, z);
                let turn = Mat3::from_axis_angle(axes.x_axis, roll);
                b.tube(
                    &[
                        (c - axes.x_axis * 0.016, 0.112),
                        (c + axes.x_axis * 0.016, 0.112),
                    ],
                    16,
                    kind::IRON,
                    iron * 0.6,
                    0.,
                );
                for k in 0..3 {
                    let d = turn
                        * (axes.y_axis * (k as f32 * 1.047).cos()
                            + axes.z_axis * (k as f32 * 1.047).sin());
                    b.block(
                        c + axes.x_axis * side * 0.018,
                        [axes.x_axis * 0.004, d * 0.092, d.cross(axes.x_axis) * 0.010],
                        kind::BRASS,
                        brass,
                        0.,
                    );
                }
            }
        }
        b.tube(
            &[
                (at(-0.31, 0.975, -0.2), 0.017),
                (at(0.31, 0.975, -0.2), 0.017),
            ],
            8,
            kind::WOOD,
            ash * 1.1,
            0.,
        );
        for i in 0..5 {
            b.block(
                at(0., 0.375, -0.06 + i as f32 * 0.115),
                [axes.x_axis * 0.27, axes.y_axis * 0.011, axes.z_axis * 0.045],
                kind::WOOD,
                ash * (0.85 + 0.07 * (i % 3) as f32),
                0.,
            );
        }
        // Two oil cans strapped to the seat.
        for (x, z, h) in [(-0.115, 0.13, 0.30), (0.12, 0.17, 0.25)] {
            b.tube(
                &[
                    (at(x, 0.39, z), 0.108),
                    (at(x, 0.39 + h, z), 0.108),
                    (at(x, 0.43 + h, z), 0.04),
                    (at(x, 0.48 + h, z), 0.032),
                ],
                14,
                kind::BRASS,
                brass * 0.85,
                0.,
            );
        }
        self.lantern = at(0., 0.47, 0.78);
        b.tube(
            &[
                (at(0., 0.38, 0.42), 0.012),
                (at(0., 0.72, 0.62), 0.011),
                (at(0., 0.73, 0.78), 0.010),
                (at(0., 0.63, 0.78), 0.010),
            ],
            5,
            kind::IRON,
            iron,
            0.,
        );
        lantern(b, self.lantern, axes.z_axis, 0.72, -2.);

        // Body. Weight goes over the inside runner and low.
        let c = p.crouch.clamp(-0.1, 1.15);
        let lean = p.lean;
        let bob = p.bob;
        let mut hips = at(
            lean * 0.36,
            0.98 - 0.38 * c - 0.10 * lean.abs() + bob,
            -0.70 - 0.20 * c + 0.05 * p.slip,
        );
        let spine =
            (axes * vec3(lean * 0.66, 1. - 0.45 * c, 0.24 + 0.72 * c - 0.18 * p.brake)).normalize();

        let across = (axes
            * vec3(
                1.,
                -0.34 * lean,
                0.20 * p.pole.x.signum() * p.pole.x.abs().min(1.),
            ))
        .normalize();
        let across = (across - spine * across.dot(spine)).normalize();
        let front = across.cross(spine).normalize();
        let coat = vec3(0.045, 0.075, 0.115);
        let trouser = vec3(0.026, 0.028, 0.032);
        let leather = vec3(0.13, 0.062, 0.030);

        // Each foot is a contact, not the result of shortening an overlong
        // leg. Ease the outside runner release through neutral lean.
        let contacts = [-1.0f32, 1.].map(|side| {
            let outside = (0.5 - side * (lean - 0.035) * 15.).clamp(0., 1.);
            let off = outside * (p.brake + p.slip * 0.8).clamp(0., 1.);
            // Clear the outside edge of the footboard before dipping
            // the boot. The wider toe turns outwards as it passes the edge.
            let clear = ((off - 0.77) / 0.23).clamp(0., 1.);
            let dip = clear * clear * (3. - 2. * clear);
            let foot = at(
                side * (0.265 + 0.16 * off),
                0.227 - 0.10 * dip,
                -0.76 - 0.34 * off,
            );
            (side, dip, foot)
        });

        // A glove can slide along the handle. Project the pelvis against
        // both leg reaches and the grip before solving elbows and knees.
        let arm = spine * 0.505 - across * 0.185;
        let bar = at(
            ((hips + arm - origin).dot(right)).clamp(-0.17, 0.12),
            0.975,
            -0.2,
        );
        for _ in 0..6 {
            for (side, _, foot) in contacts {
                let over = hips + across * side * 0.088 - spine * 0.03 - foot;
                hips += over.clamp_length_max(0.876) - over;
            }
            let over = hips + arm - bar;
            hips += over.clamp_length_max(0.566) - over;
        }
        let chest = hips + spine * 0.42;
        let neck = chest + spine * 0.16;

        for (side, dip, foot) in contacts {
            let hip = hips + across * side * 0.088 - spine * 0.03;
            let (knee, ankle) = bend(
                hip,
                foot,
                0.45,
                0.43,
                axes * vec3(side * 0.30 + lean * 0.4, 0.1, 1.),
            );
            limb(
                b,
                &[(hip, 0.098), (hip.lerp(knee, 0.55), 0.080), (knee, 0.061)],
                kind::CLOTH,
                trouser,
                0.35,
            );
            #[cfg(test)]
            assert!(
                ankle.distance(foot) < 0.001,
                "ankle gap {} at {}",
                ankle.distance(foot),
                p.seconds
            );
            // Trouser continues under the boot so the bent knee stays covered.
            b.tube(
                &[(ankle.lerp(knee, 0.69), 0.052), (knee, 0.056)],
                12,
                kind::CLOTH,
                trouser,
                0.35,
            );
            let shin = ankle.lerp(knee, 0.74);
            limb(
                b,
                &[
                    (ankle, 0.047),
                    (ankle.lerp(knee, 0.42), 0.057),
                    (shin, 0.063),
                ],
                kind::CLOTH,
                leather,
                1.,
            );
            // Turned-down boot top.
            b.tube(
                &[
                    (shin - (knee - ankle) * 0.03, 0.068),
                    (shin + (knee - ankle) * 0.10, 0.070),
                ],
                14,
                kind::CLOTH,
                leather * 1.7,
                1.,
            );
            let toe = (axes * vec3(side * 0.10, -0.08 * dip, 1.)).normalize();
            let wide = axes.y_axis.cross(toe).normalize();
            let high = toe.cross(wide);
            let sole = ankle - high * 0.055;
            let last: Vec<Ring> = [
                (-0.085, 0.010, 0.012, 0.010),
                (-0.075, 0.034, 0.040, 0.006),
                (-0.03, 0.041, 0.056, 0.012),
                (0.04, 0.041, 0.050, 0.006),
                (0.10, 0.047, 0.036, -0.008),
                (0.15, 0.045, 0.030, -0.014),
                (0.185, 0.030, 0.022, -0.020),
                (0.20, 0.008, 0.008, -0.026),
            ]
            .iter()
            .map(|&(z, w, h, y)| Ring {
                centre: sole + toe * z + high * y,
                x: wide * w,
                z: high * h,
            })
            .collect();
            skin(b, &last, kind::CLOTH, leather * 0.75, 1., true);
            // A flat dark welt sits on the ash plank at 0.117 m.
            // Roll the toe up to keep the sole inside the leather upper.
            for (lo, hi, tint) in [(0.110, 0.100, iron * 0.65), (0.100, 0.086, leather * 1.65)] {
                let welt = [
                    (-0.079, 0.024, 0.004),
                    (-0.061, 0.041, 0.),
                    (-0.005, 0.043, 0.),
                    (0.065, 0.040, 0.),
                    (0.114, 0.049, 0.),
                    (0.156, 0.046, 0.),
                    (0.185, 0.032, 0.005),
                    (0.197, 0.012, 0.012),
                ]
                .map(|(z, width, rise)| Ring {
                    centre: ankle + toe * z - high * ((lo + hi) * 0.5 - rise),
                    x: wide * width,
                    z: high * ((lo - hi) * 0.5),
                });
                skin(b, &welt, kind::CLOTH, tint, 0.7, true);
            }
            // Leather ankle strap and its brass buckle stay on the boot shaft.
            let shaft = (knee - ankle).normalize();
            let outer = (wide - shaft * shaft.dot(wide)).normalize_or(wide) * side;
            let strap = ankle.lerp(knee, 0.18);
            b.tube(
                &[
                    (strap - shaft * 0.015, 0.056),
                    (strap + shaft * 0.015, 0.057),
                ],
                14,
                kind::CLOTH,
                leather * 1.85,
                1.,
            );
            b.block(
                strap + outer * 0.057,
                [outer * 0.004, shaft * 0.016, outer.cross(shaft) * 0.019],
                kind::BRASS,
                brass,
                0.,
            );
        }

        // A short oilskin jacket over an arched back.
        let speed = p.velocity.length();
        let arch = hips.lerp(neck, 0.55) - front * (0.045 + 0.055 * c);
        let back = |u: f32| {
            let (a, b) = (hips.lerp(arch, u), arch.lerp(neck, u));
            (a.lerp(b, u), (b - a).normalize())
        };
        let rings: Vec<Ring> = [
            (-0.24f32, 0.176, 0.150),
            (-0.19, 0.183, 0.153),
            (-0.08, 0.172, 0.140),
            (0.07, 0.158, 0.124),
            (0.13, 0.154, 0.119),
            (0.20, 0.160, 0.122),
            (0.38, 0.178, 0.126),
            (0.56, 0.194, 0.127),
            (0.72, 0.200, 0.120),
            (0.84, 0.186, 0.108),
            (0.92, 0.146, 0.095),
            (0.98, 0.092, 0.080),
            (1.04, 0.070, 0.070),
            (1.10, 0.066, 0.068),
        ]
        .iter()
        .map(|&(u, w, d)| {
            let (c, along) = back(u.max(0.));
            let c = if u < 0. { c + along * u * 0.58 } else { c };
            let x = (across - along * across.dot(along)).normalize();
            Ring {
                centre: c,
                x: x * w,
                z: x.cross(along).normalize() * d,
            }
        })
        .rev()
        .collect();
        skin(b, &rings, kind::CLOTH, coat, 1., false);
        let (waist, along) = back(0.10);
        let x = (across - along * across.dot(along)).normalize();
        let z = x.cross(along).normalize();
        b.tube(
            &(0..=20)
                .map(|j| {
                    let (s, c) = (j as f32 / 20. * std::f32::consts::TAU).sin_cos();
                    (waist + x * 0.160 * c + z * 0.125 * s, 0.013)
                })
                .collect::<Vec<_>>(),
            6,
            kind::CLOTH,
            leather * 1.3,
            1.,
        );
        // A tool roll strapped low on the back.
        let roll_at = waist - z * 0.165 + along * 0.075;
        limb(
            b,
            &[
                (roll_at - x * 0.125, 0.045),
                (roll_at, 0.050),
                (roll_at + x * 0.125, 0.045),
            ],
            kind::CLOTH,
            leather * 2.1,
            0.6,
        );
        for e in [-0.07f32, 0.07] {
            b.tube(
                &[
                    (roll_at + x * (e - 0.010), 0.053),
                    (roll_at + x * (e + 0.010), 0.053),
                ],
                14,
                kind::CLOTH,
                leather,
                1.,
            );
        }
        // Two tails hang from the belt until the wind picks them up.
        let lift = (speed * 0.052).min(1.08);
        for side in [-1.0f32, 1.] {
            let mut q = waist - z * 0.112 + x * side * 0.074 - along * 0.02;
            let mut line = vec![q];
            for i in 1..=8 {
                let n = i as f32;
                let beat = (p.seconds * 24. - n * 0.85 + side).sin()
                    * 0.075
                    * (speed * 0.06).min(1.4)
                    * (n / 5.);
                let a = lift * (0.62 + 0.06 * n) + beat;
                let way = -axes.y_axis * a.cos() - axes.z_axis * a.sin()
                    + axes.x_axis * (side * 0.10 - p.drift * 0.7 + beat * 0.4);
                q += way.normalize() * 0.062;
                line.push(q);
            }
            ribbon(
                b,
                &line,
                |_, _| x,
                |i| 0.074 + 0.004 * i as f32,
                |_| coat * 0.9,
                1.,
            );
        }

        // One hand on the bar. The other carries the pole.
        let reach = p.pole;
        let way = (axes * vec3(reach.x, reach.y * 0.62, reach.z * 0.75)).normalize_or(axes.y_axis);
        let grip = 1.0f32;
        let shoulder = |side: f32| neck - spine * 0.075 + across * side * 0.185;

        let offset = axes
            * vec3(
                0.12 + 0.22 * reach.x,
                -0.20 + 0.26 * reach.y,
                0.30 + 0.06 * reach.z,
            );
        let hold = shoulder(grip) + offset.clamp_length_max(0.566);
        for (side, hand) in [(-grip, bar), (grip, hold)] {
            let from = shoulder(side);
            let (elbow, wrist) = bend(
                from,
                hand,
                0.29,
                0.28,
                axes * vec3(side * 0.75, -0.8, -0.35),
            );
            #[cfg(test)]
            assert!(
                hand.distance(wrist) < 0.001,
                "hand gap {} at {}",
                hand.distance(wrist),
                p.seconds
            );
            limb(
                b,
                &[
                    (from - across * side * 0.02, 0.073),
                    (from.lerp(elbow, 0.5), 0.062),
                    (elbow, 0.052),
                    (elbow.lerp(wrist, 0.5), 0.047),
                    (elbow.lerp(wrist, 0.86), 0.044),
                ],
                kind::CLOTH,
                coat,
                1.,
            );
            limb(
                b,
                &[(elbow.lerp(wrist, 0.80), 0.041), (wrist, 0.036)],
                kind::CLOTH,
                leather * 1.4,
                1.,
            );
            // Fingers curl around the actual shaft, independent of the
            // direction of reach. The thumb opposes them on the palm side.
            let shaft = if side < 0. { axes.x_axis } else { way };
            let palm = if side < 0. { axes.y_axis } else { -axes.x_axis };
            let radial = shaft.cross(palm).normalize_or(axes.z_axis);
            let high = radial.cross(shaft);
            let glove = Mat3::from_cols(shaft, high, radial);
            ball(
                b,
                wrist + high * 0.018,
                glove,
                vec3(0.052, 0.029, 0.043),
                kind::CLOTH,
                leather,
            );
            for j in 0..4 {
                let base = wrist + shaft * ((j as f32 - 1.5) * 0.021);
                let knuckle = [
                    (0.038, 0.002),
                    (0.027, 0.029),
                    (0.0, 0.034),
                    (-0.025, 0.021),
                    (-0.029, -0.002),
                ]
                .map(|(y, z)| (base + high * y + radial * z, 0.010));
                b.tube(&knuckle, 7, kind::CLOTH, leather * 1.6, 1.);
            }
            b.tube(
                &[
                    (wrist + high * 0.018 - radial * 0.018, 0.019),
                    (wrist - radial * 0.030 + shaft * 0.022, 0.017),
                    (wrist - radial * 0.019 - high * 0.021 + shaft * 0.036, 0.014),
                ],
                9,
                kind::CLOTH,
                leather * 1.45,
                1.,
            );
        }
        self.ember = hold + way * 1.62;
        b.tube(
            &[(hold - way * 0.72, 0.012), (hold + way * 1.55, 0.010)],
            7,
            kind::WOOD,
            ash * 0.75,
            0.,
        );
        b.tube(
            &[(hold + way * 1.52, 0.017), (hold + way * 1.66, 0.021)],
            8,
            kind::BRASS,
            brass,
            0.,
        );
        ball(
            b,
            self.ember,
            axes,
            Vec3::splat(0.034),
            kind::GLASS,
            vec3(1., 0.45, 0.13),
        );
        let last = b.vertices.len();
        // Glass numbered below zero burns whatever the lamps do.
        for v in &mut b.vertices[last - 180..] {
            v.color[3] = -3.;
        }

        // Head up, looking through the bend.
        let turn = Mat3::from_axis_angle(axes.y_axis, p.look);
        let gaze = (turn * (road.forward * 0.8 + axes.z_axis * 0.2)).normalize();
        let crown = (axes.y_axis + axes.x_axis * lean * 0.30).normalize();
        let ear = crown.cross(gaze).normalize();
        let gaze = ear.cross(crown);
        let face = Mat3::from_cols(ear, crown, gaze);
        let head = neck + spine * 0.10 + crown * 0.075 + gaze * 0.035;
        ball(
            b,
            head,
            face,
            vec3(0.082, 0.112, 0.098),
            kind::SKIN,
            vec3(0.42, 0.235, 0.16),
        );
        // A leather flying cap with ear flaps and a rolled brim.
        let felt = vec3(0.20, 0.085, 0.032);
        let cap: Vec<Ring> = [
            (0.128, 0.012),
            (0.120, 0.052),
            (0.098, 0.080),
            (0.058, 0.0985),
            (0.014, 0.1055),
            (-0.035, 0.107),
            (-0.075, 0.102),
        ]
        .iter()
        .map(|&(h, r)| Ring {
            centre: head + crown * h - gaze * (0.012 + (0.05 - h).max(0.) * 0.16),
            x: ear * r * 0.93,
            z: gaze * r,
        })
        .collect();
        skin(b, &cap, kind::CLOTH, felt, 1., false);
        // Goggle strap, bright enough to show which way the head is turned.
        b.tube(
            &(0..=14)
                .map(|j| {
                    let (s, c) = (j as f32 / 14. * std::f32::consts::TAU).sin_cos();
                    (
                        head + crown * 0.032 - gaze * 0.012 + ear * 0.101 * c + gaze * 0.108 * s,
                        0.011,
                    )
                })
                .collect::<Vec<_>>(),
            5,
            kind::CLOTH,
            vec3(0.52, 0.42, 0.25),
            0.,
        );
        for side in [-1.0f32, 1.] {
            let c = head + crown * 0.026 + gaze * 0.092 + ear * 0.040 * side;
            b.tube(
                &[(c, 0.033), (c + gaze * 0.022, 0.031)],
                12,
                kind::BRASS,
                brass * 0.8,
                0.,
            );
        }

        // Scarf, doubled round the neck, then loose.
        let wool = vec3(0.44, 0.040, 0.020);
        let cream = vec3(0.46, 0.38, 0.25);
        b.tube(
            &(0..=14)
                .map(|j| {
                    let (s, c) = (j as f32 / 14. * std::f32::consts::TAU).sin_cos();
                    (
                        neck + spine * (0.035 + 0.012 * s) + across * 0.082 * c + front * 0.082 * s,
                        0.036,
                    )
                })
                .collect::<Vec<_>>(),
            9,
            kind::CLOTH,
            wool,
            0.,
        );
        // The simulated tail starts at the neck it was given. Join it to this one.
        let root = neck - front * 0.075;
        let shift = root - p.tail[0];
        let line: [Vec3; TAIL] =
            std::array::from_fn(|i| p.tail[i] + shift * (1. - i as f32 / 5.).max(0.));
        // Halve the links so the folds have somewhere to go.
        let fine: Vec<Vec3> = (0..TAIL * 2 - 1)
            .map(|i| {
                let j = i / 2;
                if i % 2 == 0 {
                    return line[j];
                }
                let (a, d) = (line[j.saturating_sub(1)], line[(j + 2).min(TAIL - 1)]);
                (line[j] + line[j + 1]) * 0.5625 - (a + d) * 0.0625
            })
            .collect();
        ribbon(
            b,
            &fine,
            |i, along| {
                Mat3::from_axis_angle(along, (p.seconds * 9. - i as f32 * 0.35).sin() * 0.55 + 0.3)
                    * along.cross(axes.y_axis).normalize_or(axes.x_axis)
            },
            |i| 0.050 + 0.0014 * i as f32,
            |i| {
                if (18..20).contains(&i) || i > 21 {
                    cream
                } else {
                    wool
                }
            },
            0.,
        );

        let cap = |a: Vec3, b: Vec3, r: f32| {
            let (a, b) = (a.extend(r), b.extend(0.));
            [a.x, a.y, a.z, a.w, b.x, b.y, b.z, b.w]
        };
        let knees = at(lean * 0.2, 0.5, -0.62);
        self.capsules = [
            cap(at(0., 0.16, -0.95), at(0., 0.16, 0.75), 0.20),
            cap(at(0., 0.48, 0.05), at(0., 0.55, 0.25), 0.19),
            cap(at(0.0, 0.18, -0.72), knees, 0.17),
            cap(knees, hips, 0.19),
            cap(hips, neck, 0.19),
            cap(head, head + crown * 0.02, 0.125),
        ];
    }
}

#[test]
fn a_posed_rider_is_finite_and_the_boots_stay_near_the_boards() {
    use crate::{course::Course, ride::*};
    let mut ride = Ride::new(std::sync::Arc::new(Course::new()));
    let driver = Driver::default();
    let mut rider = Rider::default();
    for i in 0..HZ * 60 {
        let input = driver.input(&ride);
        ride.step(input);
        if i % 40 == 0 {
            let p = ride.now;
            rider.pose(&p, &ride.course.at(p.s));
            assert!(rider.shape.vertices.len() <= 8192);
            assert!(rider.shape.indices.len() <= 65536);
            for v in &rider.shape.vertices {
                let q = Vec3::from_slice(&v.position);
                assert!(
                    q.is_finite() && (q - p.position).length() < 3.6,
                    "{q} at {}",
                    p.seconds
                );
                assert!((Vec3::from_slice(&v.normal).length() - 1.).abs() < 0.02);
            }
        }
    }
    eprintln!(
        "{} rider vertices, {} triangles",
        rider.shape.vertices.len(),
        rider.shape.indices.len() / 3
    );
}
