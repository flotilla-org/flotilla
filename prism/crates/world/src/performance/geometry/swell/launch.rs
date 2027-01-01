//! Local hull coordinates match the water probes and the Pursuit camera box.
use super::*;
use std::sync::LazyLock;

static FLEET: LazyLock<[Mesh; 2]> = LazyLock::new(|| {
    let mut hulls = [build(AMBER, false), build(PINK, true)];
    transfer::apply(
        &mut hulls[0].geometry,
        include_bytes!("../transfer/launch-0.light"),
    );
    transfer::apply(
        &mut hulls[1].geometry,
        include_bytes!("../transfer/launch-1.light"),
    );
    // The baked hull stays independent of its replaceable instrument kit and crew.
    for (hull, accent) in hulls.iter_mut().zip([AMBER, PINK]) {
        fittings::install(hull);
        driver::seated(
            hull,
            driver::Cockpit {
                seat: SEAT + Vec3::Y * 0.025,
                helmet_top: 0.653,
                hub: HUB,
                rim: (RIM_INNER + RIM_OUTER) * 0.5,
            },
            accent,
        );
    }
    hulls
});

pub(super) fn place(mesh: &mut Mesh, origin: Vec3, axes: Mat3, side: usize) {
    mesh.rigid.push(crate::Rigid {
        source: crate::RigidSource::Static(&FLEET[side]),
        axes,
        origin,
        world_space: false,
    });
}

mod fittings;
mod trim;

const SEAT: Vec3 = v(0., 0.378, -0.17);
const HUB: Vec3 = v(0., 0.454, 0.063);
const RIM_INNER: f32 = 0.067;
const RIM_OUTER: f32 = 0.080;
const DISPLAY: Vec3 = v(0., 0.451, 0.132);

fn filler(side: f32) -> Vec3 {
    v(side * 0.422, 0.323, -0.11)
}

fn cleat_root(side: f32) -> Vec3 {
    v(side * 0.338, 0.353, 0.45)
}

fn gauge(side: f32) -> Vec3 {
    v(side * 0.13, 0.414, 0.135)
}

const PORCELAIN: Finish = Shading::Plain.finish(v(0.83, 0.90, 0.99), 0.22, 0.);

// Sweep hard chines along the hull. The final two points meet at the deck ridge.
fn section((z, w, h, keel): (f32, f32, f32, f32)) -> [Vec3; 20] {
    let half = [
        (0., keel),
        (0.69, keel + (h - keel) * 0.17),
        (0.88, h - 0.19),
        (1., h - 0.119),
        (1., h - 0.09),
        (0.99, h - 0.07),
        (0.96, h - 0.024),
        (0.87, h),
        (0.74, h + 0.014),
        (0.48, h + 0.020),
        (0., h + 0.035),
    ];
    std::array::from_fn(|i| {
        let (x, y) = half[i.min(20 - i)];
        v(if i <= 10 { x * w } else { -x * w }, y, z)
    })
}

const STATIONS: [(f32, f32, f32, f32); 13] = [
    (-1.12, 0.455, 0.24, -0.16),
    (-1.04, 0.506, 0.27, -0.19),
    (-0.8, 0.56, 0.29, -0.21),
    (-0.51, 0.59, 0.30, -0.22),
    (-0.22, 0.595, 0.305, -0.22),
    (0.09, 0.57, 0.31, -0.21),
    (0.32, 0.52, 0.319, -0.175),
    (0.53, 0.46, 0.33, -0.12),
    (0.73, 0.38, 0.34, -0.05),
    (0.92, 0.283, 0.36, 0.025),
    (1.10, 0.17, 0.39, 0.095),
    (1.29, 0.036, 0.43, 0.175),
    (1.33, 0.009, 0.44, 0.19),
];

// Port and starboard panels between the two lowest chines, aft and forward.
pub(super) static PANELS: LazyLock<[[Vec3; 2]; 4]> = LazyLock::new(|| {
    let [aft, bow] = [STATIONS[2], STATIONS[7]].map(section);
    [
        [aft[19], aft[18]],
        [aft[1], aft[2]],
        [bow[19], bow[18]],
        [bow[1], bow[2]],
    ]
});

fn build(color: Vec3, twin: bool) -> Mesh {
    let mut mesh = Mesh::default();
    let mut m = Model {
        mesh: &mut mesh,
        origin: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    };
    let paint = Shading::Paint.finish(color, 0.17, 0.12);
    let strip = Shading::Paint.finish(color, 0.18, 1.5);
    let hull = STATIONS.map(section);
    let chine = [
        CARBON, CARBON, paint, CARBON, strip, paint, paint, PORCELAIN, paint, paint,
    ];
    // Preserve the original probe stations and hard transverse chines,
    // fairing each longitudinal panel through those exact stations.
    for j in 0..20 {
        m.skin(3, 72, chine[j.min(19 - j)], |u, t| {
            let (i, f) = station(t, hull.len());
            let point = |k: usize| hull[k][j].lerp(hull[k][(j + 1) % 20], u);
            fair(
                point(i.saturating_sub(1)),
                point(i),
                point(i + 1),
                point((i + 2).min(hull.len() - 1)),
                f,
            )
        });
    }
    for (end, normal) in [(0, -1.), (hull.len() - 1, 1.)] {
        let ring = hull[end];
        let centre = (ring[0] + ring[10]) * 0.5;
        for i in 0..20 {
            let (a, b) = (ring[i], ring[(i + 1) % 20]);
            m.face(
                if normal < 0. {
                    [centre, b, a]
                } else {
                    [centre, a, b]
                },
                paint,
            );
        }
    }

    // Wrap the windscreen over the roof with a silver surround and centre stripe.
    let cabin = [
        (-0.83, 0.22, 0.36),
        (-0.74, 0.27, 0.44),
        (-0.64, 0.31, 0.52),
        (-0.46, 0.33, 0.625),
        (-0.42, 0.332, 0.64),
        (-0.28, 0.335, 0.68),
        (-0.12, 0.33, 0.694),
        (0.02, 0.32, 0.687),
        (0.06, 0.315, 0.679),
        (0.21, 0.30, 0.625),
        (0.40, 0.276, 0.54),
        (0.56, 0.238, 0.45),
        (0.665, 0.197, 0.389),
        (0.7, 0.165, 0.35),
    ]
    .map(|(z, w, h)| v(w, h, z));
    let shell = |u: f32, t: f32| {
        let (i, f) = station(t, cabin.len());
        let c = fair(
            cabin[i.saturating_sub(1)],
            cabin[i],
            cabin[i + 1],
            cabin[(i + 2).min(cabin.len() - 1)],
            f,
        );
        let (y, x) = (u * std::f32::consts::PI).sin_cos();
        v(x * c.x, 0.298 + (c.y - 0.298) * y, c.z)
    };
    for i in 0..13 {
        for j in 0..16 {
            let finish = match (i, j) {
                (_, 0 | 15) => CARBON,
                (0 | 3 | 7 | 12, _) => PORCELAIN,
                (4..=6, 7 | 8) if twin => CARBON,
                (_, 1 | 14) | (4..=6, 6..=9) => paint,
                (4..=6, 5 | 10) => PORCELAIN,
                _ => GLASS,
            };
            let start = m.mesh.geometry.indices.len();
            m.skin(4, 4, finish, |u, t| {
                shell((j as f32 + u) / 16., (i as f32 + t) / 13.)
            });
            if finish.shading == Shading::Glass {
                m.mesh
                    .geometry
                    .glazing
                    .extend(m.mesh.geometry.indices.drain(start..));
            }
        }
    }
    for j in 0..64 {
        m.face(
            [
                v(0., 0.298, -0.83),
                shell((j + 1) as f32 / 64., 0.),
                shell(j as f32 / 64., 0.),
            ],
            CARBON,
        );
    }
    helm(&mut m, paint, strip);
    trim::outfit(&mut m, &hull, shell);
    // Repeat the roof markings on the foredeck. A single and a split
    // stripe stay distinct even when both paints reflect the same sky.
    for side in [9, 11] {
        let start = if twin { 0.22 } else { 0. };
        m.skin(2, 24, PORCELAIN, |u, t| {
            let (i, f) = station((8. + 4. * t) / 12., hull.len());
            let edge = |k: usize| hull[k][10].lerp(hull[k][side], start + (0.65 - start) * u);
            fair(edge(i - 1), edge(i), edge(i + 1), edge((i + 2).min(12)), f) + Vec3::Y * 0.002
        });
    }
    let stern = v(0., 0.298, -0.947);
    m.block(stern, v(0.47, 0.059, 0.212), RUBBER);
    for i in 0..7 {
        let a = stern + v(0., 0.035, -0.088 + i as f32 * 0.029);
        m.blade(
            a - Vec3::X * 0.224,
            a + Vec3::X * 0.224,
            v(0., -0.01, 0.013),
            v(0., 0.003, -0.002),
            METAL,
        );
    }
    for s in [-1., 1.] {
        nozzle(&mut m, v(s * 0.265, 0.043, -1.12), strip);
        let lamp = v(s * 0.251, 0.207, -1.13);
        m.block(lamp, v(0.35, 0.064, 0.042), CARBON);
        for j in [-1., 1.] {
            m.block(
                lamp + v(0., j * 0.026, -0.021),
                v(0.34, 0.004, 0.004),
                METAL,
            );
        }
        for i in 0..12 {
            let p = lamp + v(s * (i as f32 - 5.5) * 0.026, 0., -0.024);
            m.blade(
                p - v(0.004 * s, 0.016, 0.),
                p + v(0.004 * s, 0.016, 0.),
                Vec3::X * 0.008,
                Vec3::Z * 0.005,
                TAIL,
            );
        }
        m.block(v(s * 0.404, 0.304, -0.46), v(0.126, 0.04, 0.38), RUBBER);
        for i in 0..7 {
            let p = v(s * 0.404, 0.334, -0.625 + i as f32 * 0.055);
            m.blade(
                p - Vec3::X * 0.059,
                p + Vec3::X * 0.059,
                v(0., 0.014, 0.021),
                v(0., 0.006, -0.004),
                CARBON,
            );
        }
        // Flush fuel filler below the side window and a pair of deck cleats.
        let cap = filler(s);
        m.lathe(
            cap,
            Vec3::Y,
            48,
            &[
                (-0.021, 0.072, CARBON),
                (0.004, 0.072, METAL),
                (0.01, 0.064, METAL),
                (0.011, 0.053, RUBBER),
                (0.008, 0.05, METAL),
                (0.008, 0.001, METAL),
            ],
        );
        m.block(cap + Vec3::Y * 0.01, v(0.021, 0.007, 0.078), CARBON);
        let cleat = cleat_root(s);
        for sign in [-1., 1.] {
            m.lathe(
                cleat + Vec3::Z * sign * 0.031,
                Vec3::Y,
                20,
                &[
                    (-0.032, 0.018, METAL),
                    (0.002, 0.018, METAL),
                    (0.008, 0.011, METAL),
                    (0.024, 0.011, METAL),
                ],
            );
        }
        m.lathe(
            cleat + Vec3::Y * 0.024,
            Vec3::Z,
            24,
            &[
                (-0.081, 0.001, METAL),
                (-0.075, 0.012, METAL),
                (0.075, 0.012, METAL),
                (0.081, 0.001, METAL),
            ],
        );
        // Port and starboard navigation lights on the forward shoulders.
        let nav = if s > 0. {
            Shading::Plain.finish(v(0.02, 0.94, 0.44), 0.14, 3.)
        } else {
            TAIL
        };
        let pod = v(s * 0.254, 0.35, 0.754);
        m.lathe(
            pod,
            Vec3::Y,
            32,
            &[
                (-0.025, 0.038, CARBON),
                (0.01, 0.039, METAL),
                (0.015, 0.032, nav),
                (0.032, 0.029, METAL),
                (0.035, 0.001, METAL),
            ],
        );
        // Swept wing pylons rake forward into the rear shoulders.
        let fin = |x: f32| {
            [
                v(x, 0.25, -1.02),
                v(x, 0.25, -0.49),
                v(x, 0.572, -0.91),
                v(x, 0.60, -1.13),
            ]
        };
        let a = fin(s * 0.40);
        let b = fin(s * 0.445);
        m.loft(a, b, [CARBON, paint, strip, CARBON]);
        m.face(a, paint);
        m.face(b, paint);
    }
    // A curved main foil with a separate slotted flap.
    for (z, y, chord, lift) in [(-0.97, 0.526, 0.145, 0.016), (-1.09, 0.551, 0.075, 0.027)] {
        let section = |u: f32, t: f32| {
            let x = 2. * u - 1.;
            let (sin, cos) = (t * std::f32::consts::TAU).sin_cos();
            v(
                x * 0.506,
                y + 0.024 * x * x + lift * cos + chord * 0.086 * sin * (1. - 0.5 * cos),
                z - 0.5 * chord * cos + 0.039 * x * x,
            )
        };
        m.skin(32, 28, CARBON, section);
        m.skin(32, 6, strip, |u, t| {
            section(u, 0.09 * (t - 0.5)) - Vec3::Z * 0.001
        });
        for end in [0., 1.] {
            let centre = (section(end, 0.) + section(end, 0.5)) * 0.5;
            for i in 0..28 {
                m.face(
                    [
                        centre,
                        section(end, i as f32 / 28.),
                        section(end, (i + 1) as f32 / 28.),
                    ],
                    paint,
                );
            }
        }
    }
    mesh
}

fn nozzle(m: &mut Model, centre: Vec3, light: Finish) {
    let axis = -Vec3::Z;
    m.lathe(
        centre,
        axis,
        64,
        &[
            (0., 0.124, CARBON),
            (0.047, 0.13, METAL),
            (0.054, 0.138, METAL),
            (0.072, 0.138, METAL),
            (0.076, 0.122, light),
            (0.087, 0.12, CARBON),
            (0.135, 0.106, METAL),
            (0.139, 0.109, METAL),
            (0.153, 0.109, CARBON),
            (0.159, 0.102, METAL),
            (0.171, 0.099, METAL),
            (0.175, 0.081, RUBBER),
            (0.145, 0.075, CARBON),
            (0.105, 0.073, RUBBER),
            (0.104, 0.001, RUBBER),
        ],
    );
    m.lathe(
        centre,
        axis,
        32,
        &[
            (0.101, 0.027, METAL),
            (0.143, 0.024, METAL),
            (0.16, 0.01, CARBON),
            (0.161, 0.001, CARBON),
        ],
    );
    for i in 0..12 {
        let angle = i as f32 * std::f32::consts::TAU / 12.;
        let (sin, cos) = angle.sin_cos();
        let r = v(cos, sin, 0.);
        let stud = centre + r * 0.125 + axis * 0.073;
        m.lathe(
            stud,
            axis,
            6,
            &[
                (-0.003, 0.006, CARBON),
                (0.005, 0.006, METAL),
                (0.005, 0.0005, METAL),
            ],
        );
        m.skin(6, 4, METAL, |u, t| {
            let (sin, cos) = (angle + 0.48 * u + 0.31 * t).sin_cos();
            centre + axis * (0.113 + 0.023 * t) + v(cos, sin, 0.) * (0.02 + u * 0.055)
        });
    }
}

fn station(t: f32, count: usize) -> (usize, f32) {
    let pos = t * (count - 1) as f32;
    let i = (pos as usize).min(count - 2);
    (i, pos - i as f32)
}

fn fair(a: Vec3, b: Vec3, c: Vec3, d: Vec3, t: f32) -> Vec3 {
    let delta = c - b;
    let left = (c - a) * 0.5;
    let right = (d - b) * 0.5;
    b + t * (left + t * (3. * delta - 2. * left - right + t * (left + right - 2. * delta)))
}

fn helm(m: &mut Model, paint: Finish, strip: Finish) {
    let pad = Shading::Plain.finish(v(0.046, 0.058, 0.079), 0.72, 0.);
    m.block(v(0., 0.343, -0.075), v(0.48, 0.018, 0.79), CARBON);
    m.block(SEAT, v(0.23, 0.05, 0.31), pad);
    m.blade(
        v(0., 0.36, -0.295),
        v(0., 0.548, -0.355),
        Vec3::X * 0.128,
        Vec3::Z * 0.035,
        pad,
    );
    m.block(v(0., 0.57, -0.36), v(0.166, 0.088, 0.078), RUBBER);
    for s in [-1., 1.] {
        let x = s * 0.073;
        m.blade(
            v(x, 0.538, -0.313),
            v(x, 0.40, -0.261),
            Vec3::X * 0.023,
            Vec3::Z * 0.006,
            strip,
        );
        m.block(v(x, 0.485, -0.286), v(0.054, 0.025, 0.021), METAL);
        m.blade(
            v(s * 0.132, 0.38, -0.28),
            v(s * 0.132, 0.41, -0.06),
            Vec3::X * 0.023,
            Vec3::Y * 0.036,
            paint,
        );
        m.blade(
            v(s * 0.21, 0.36, -0.53),
            v(s * 0.21, 0.505, -0.24),
            Vec3::X * 0.012,
            Vec3::Z * 0.016,
            METAL,
        );
        m.blade(
            v(s * 0.21, 0.505, -0.24),
            v(s * 0.21, 0.36, 0.26),
            Vec3::X * 0.012,
            Vec3::Z * 0.016,
            CARBON,
        );
    }
    // Curved instrument shroud with a raised lip shielding the display.
    let dash = |u: f32, t: f32| {
        let (sin, cos) = (u * std::f32::consts::PI).sin_cos();
        v(
            cos * (0.223 - 0.018 * t),
            0.355 + sin * (0.152 - 0.068 * t * t),
            0.133 + 0.215 * t,
        )
    };
    m.skin(36, 12, CARBON, dash);
    m.skin(36, 2, paint, |u, t| dash(u, t * 0.05) + Vec3::Y * 0.001);
    for i in 0..36 {
        m.face(
            [
                v(0., 0.355, 0.348),
                dash((i + 1) as f32 / 36., 1.),
                dash(i as f32 / 36., 1.),
            ],
            CARBON,
        );
        m.face(
            [
                v(0., 0.355, 0.144),
                dash(i as f32 / 36., 0.),
                dash((i + 1) as f32 / 36., 0.),
            ],
            pad,
        );
    }
    for s in [-1., 1.] {
        let dial = gauge(s);
        m.lathe(
            dial,
            -Vec3::Z,
            32,
            &[
                (-0.012, 0.033, METAL),
                (0.008, 0.033, METAL),
                (0.008, 0.029, RUBBER),
                (0.007, 0.001, RUBBER),
            ],
        );
        m.blade(
            dial - Vec3::Z * 0.01,
            dial + v(s * 0.016, 0.018, -0.01),
            Vec3::X * 0.002,
            Vec3::Z * 0.001,
            TAIL,
        );
    }
    m.block(
        DISPLAY,
        v(0.167, 0.041, 0.009),
        Shading::Paint.finish(CYAN, 0.21, 1.6),
    );
    let hub = HUB;
    m.lathe(
        hub,
        Vec3::Z,
        48,
        &[
            (-0.012, RIM_INNER, RUBBER),
            (0.012, RIM_INNER, RUBBER),
            (0.012, RIM_OUTER, RUBBER),
            (-0.012, RIM_OUTER, RUBBER),
            (-0.012, RIM_INNER, RUBBER),
        ],
    );
    m.lathe(
        hub,
        Vec3::Z,
        32,
        &[
            (-0.018, 0.001, strip),
            (-0.018, 0.021, METAL),
            (0.12, 0.021, METAL),
        ],
    );
    for axis in [Vec3::X, -Vec3::X, -Vec3::Y] {
        m.blade(
            hub,
            hub + 0.07 * axis,
            axis.cross(Vec3::Z) * 0.009,
            Vec3::Z * 0.005,
            METAL,
        );
    }
}

#[test]
#[ignore = "offline light transport bake"]
fn bake_transport_launches() {
    for (i, color) in [AMBER, PINK].into_iter().enumerate() {
        transfer::check(&format!("launch-{i}"), &build(color, i == 1).geometry, 0.35);
    }
}
