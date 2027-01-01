//! Local-space tooling for the two Slipstream cars. Only pose and meter
//! geometry change per tick, including on Causeway's scale model.
mod aero;
use super::*;
use crate::deformation::Deformation;
use std::{f32::consts::TAU, sync::OnceLock};
const X: Vec3 = Vec3::X;
const Y: Vec3 = Vec3::Y;
const Z: Vec3 = Vec3::Z;
// Flat alloy fittings retain their base colour. Curved skins catch highlights.
const ALLOY: Finish = Shading::Metal { flat_faces: false }.finish(v(0.27, 0.32, 0.39), 0.26, 0.);
const ICE: Finish = Shading::Paint.finish(v(0.69, 0.87, 1.), 0.23, 0.1);

const BLACK: Finish = Shading::Plain.finish(v(0.005, 0.008, 0.016), 0.38, 0.);
const LENS: Finish = Shading::Plain.finish(v(0.22, 0.003, 0.008), 0.14, 0.48);
pub(crate) const HALF_TRACK: f32 = 0.77;
pub(crate) const AXLE: f32 = 1.15;
// Elliptical inner surface shared by the housing and clearance checks.
pub(crate) const LINER_BASE: f32 = 0.345;
pub(crate) const LINER_RISE: f32 = 0.425;
pub(crate) const LINER_SPAN: f32 = 0.430;
/// Shell and wheel art. Local +Z points forward. All positions are metres.
#[derive(Clone, Copy, Debug)]
pub enum Coupe {
    Cyan,
    Rose,
}

/// Wheel contacts are rear left, rear right, front left, front right.
/// Body axes include pitch and roll. Wheel heading uses yaw and steering.
#[derive(Clone, Copy, Debug)]
pub struct CoupePose {
    pub origin: Vec3,
    pub axes: Mat3,
    pub yaw: f32,
    pub steer: f32,
    pub spin: [f32; 4],
    pub soles: [Vec3; 4],
}

impl CoupePose {
    pub fn level(origin: Vec3, yaw: f32, travel: f32) -> Self {
        let axes = Mat3::from_rotation_y(yaw);
        Self {
            origin,
            axes,
            yaw,
            steer: 0.,
            spin: [travel / crate::tyre::RADIUS; 4],
            soles: std::array::from_fn(|k| {
                origin
                    + axes
                        * v(
                            if k % 2 == 0 { -HALF_TRACK } else { HALF_TRACK },
                            0.,
                            if k >= 2 { AXLE } else { -AXLE },
                        )
            }),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Space {
    #[cfg(any(feature = "racing", test))]
    Course,
    World,
}

impl Coupe {
    /// Build the immutable shell and wheel on the caller's thread. A scene
    /// can do this on its loading worker before the car becomes visible.
    /// No GPU, renderer or simulated pose is required. Concurrent first
    /// use waits for the same kit. Later calls reuse it for the process.
    pub fn prepare(self) {
        kit(self as usize);
    }

    /// Append in world coordinates, leaving any surrounding course unchanged.
    pub fn place(self, mesh: &mut Mesh, pose: &CoupePose, meter: Option<f32>) {
        Self::road_vehicle(mesh, pose);
        self.append_in(mesh, pose, meter, Space::World);
    }

    fn road_vehicle(mesh: &mut Mesh, car: &CoupePose) -> [f32; 4] {
        let center = (car.origin + Vec3::Y * 0.68).extend(1.).to_array();
        mesh.road_vehicles.push(crate::RoadVehicle {
            center,
            axle: [car.yaw.cos(), -car.yaw.sin(), HALF_TRACK, AXLE],
        });
        center
    }

    /// Two side-by-side cars with their own facing reflections. Supply
    /// left then right in the local frame of the pair.
    pub fn place_pair(mesh: &mut Mesh, poses: &[CoupePose; 2], meters: Option<[f32; 2]>) {
        Self::append_pair(mesh, poses, meters, Space::World);
    }

    pub(crate) fn append_pair(
        mesh: &mut Mesh,
        poses: &[CoupePose; 2],
        meters: Option<[f32; 2]>,
        space: Space,
    ) {
        let mut pair = crate::FacingPair::default();
        pair.rigid[0] = mesh.rigid.len();
        pair.spans[0][0] = mesh.geometry.indices.len() as u32;
        let mut lateral = Vec3::ZERO;
        for (index, car) in poses.iter().enumerate() {
            lateral += car.axes.x_axis;
            pair.centers[index] = Self::road_vehicle(mesh, car);
            [Self::Cyan, Self::Rose][index].append_in(mesh, car, meters.map(|f| f[index]), space);
        }
        pair.lateral = lateral
            .with_y(0.)
            .try_normalize()
            .unwrap_or(X)
            .extend(1.)
            .to_array();
        pair.rigid[1] = mesh.rigid.len();
        pair.spans[0][1] = mesh.geometry.indices.len() as u32;
        mesh.pairs.push(pair);
    }

    pub(crate) fn append_in(
        self,
        mesh: &mut Mesh,
        pose: &CoupePose,
        meter: Option<f32>,
        space: Space,
    ) {
        let base = mesh.geometry.vertices.len();
        car(mesh, pose, self as usize, meter, space);
        if space == Space::World {
            for vertex in &mut mesh.geometry.vertices[base..] {
                vertex.position[3] += 32.;
            }
        }
    }
}

struct Kit {
    shell: Mesh,
    wheel: Mesh,
}
static KITS: [OnceLock<Kit>; 2] = [const { OnceLock::new() }; 2];

fn local(build: impl FnOnce(&mut Model<'_>)) -> Mesh {
    let mut mesh = Mesh::default();
    build(&mut Model {
        mesh: &mut mesh,
        origin: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    });
    mesh
}

impl Model<'_> {
    fn stamp(&mut self, source: &'static Mesh, space: Space) {
        self.mesh.rigid.push(crate::Rigid {
            source: crate::RigidSource::Static(source),
            origin: self.origin,
            axes: self.axes,
            world_space: space == Space::World,
        });
    }

    fn canopy(&mut self, nu: u32, finish: Finish, side: f32, point: impl Fn(f32, f32) -> Vec3) {
        let start = self.mesh.geometry.indices.len();
        let base = self.mesh.geometry.vertices.len();
        self.skin(nu, 10, finish, point);
        if finish.shading == Shading::Glass {
            for vert in &mut self.mesh.geometry.vertices[base..] {
                for c in &mut vert.normal[..3] {
                    *c *= -side;
                }
            }
            self.mesh
                .geometry
                .glazing
                .extend(self.mesh.geometry.indices.drain(start..));
        }
    }
}

fn wheel(m: &mut Model, side: usize, trim: Finish) {
    // Origin on the axle. Separate tyre shoulders, rain channels, stepped
    // forged rim, brake rotor, swept twin spokes and five recessed studs.
    let tread = Deformation::LoadedTyre;
    let flank = Shading::Plain.finish(v(0.024, 0.029, 0.038), 0.56, 0.);
    let ridge = Shading::Plain.finish(v(0.053, 0.059, 0.072), 0.40, 0.);
    m.lathe_with(
        tread,
        Vec3::ZERO,
        X,
        96,
        &[
            (-0.143, 0.015, RUBBER),
            (-0.143, 0.304, RUBBER),
            (-0.134, 0.337, flank),
            (-0.114, 0.351, flank),
        ],
    );
    // Shared radial profile across the three ribs, both drains and
    // shoulder returns. Each swept cut descends into the same channel
    // floor, so the groove walls meet even in the loaded footprint.
    let sections = [
        (-0.114, 0.351, 0.),
        (-0.103, 0.354, 0.007),
        (-0.056, 0.355, 0.008),
        (-0.052, 0.345, 0.),
        (-0.047, 0.345, 0.),
        (-0.043, 0.355, 0.008),
        (0., 0.355, 0.008),
        (0.043, 0.355, 0.008),
        (0.047, 0.345, 0.),
        (0.052, 0.345, 0.),
        (0.056, 0.355, 0.008),
        (0.103, 0.354, 0.007),
        (0.114, 0.351, 0.),
    ];
    let slot = [
        (0., 1., BLACK),
        (0.08, 1., flank),
        (0.14, 0.14, ridge),
        (0.18, 0., RUBBER),
        (0.90, 0., flank),
        (0.95, 0.14, BLACK),
        (1., 1., BLACK),
    ];
    for i in 0..48 {
        for across in sections.windows(2) {
            let [(x0, r0, d0), (x1, r1, d1)] = [across[0], across[1]];
            for pair in slot.windows(2) {
                let [(a, h, material), (b, k, _)] = [pair[0], pair[1]];
                let finish = if d0 == 0. && d1 == 0. {
                    BLACK
                } else {
                    material
                };
                m.skin_with(tread, if b - a > 0.5 { 3 } else { 1 }, 1, finish, |u, t| {
                    let x: f32 = x0 + (x1 - x0) * t;
                    let phase = i as f32 + a + u * (b - a) + 5. * (0.114 - x.abs());
                    let r = r0 + t * (r1 - r0) - (d0 + t * (d1 - d0)) * (h + u * (k - h));
                    let (s, c) = surface::sin_cos(TAU * phase / 48.);
                    v(x, r * c, r * s)
                });
            }
        }
    }
    m.lathe_with(
        tread,
        Vec3::ZERO,
        X,
        96,
        &[
            (0.114, 0.351, RUBBER),
            (0.138, 0.343, flank),
            (0.149, 0.330, flank),
            (0.152, 0.324, ridge),
            (0.151, 0.322, RUBBER),
            (0.157, 0.298, flank),
            (0.159, 0.295, ridge),
            (0.159, 0.293, RUBBER),
            (0.157, 0.269, RUBBER),
        ],
    );
    m.lathe(
        Vec3::ZERO,
        X,
        96,
        &[
            (0.157, 0.269, METAL),
            (0.164, 0.264, trim),
            (0.164, 0.258, ALLOY),
            (0.153, 0.249, CARBON),
            (0.034, 0.249, BLACK),
            (0.034, 0.215, ALLOY),
            (0.083, 0.215, ALLOY),
            (0.083, 0.201, METAL),
            (0.084, 0.122, CARBON),
            (0.092, 0.092, ALLOY),
            (0.134, 0.073, METAL),
            (0.149, 0.059, BLACK),
            (0.152, 0.031, trim),
            (0.153, 0.003, BLACK),
        ],
    );
    for i in 0..5 {
        let a = TAU * i as f32 / 5.;
        let r = v(0., a.cos(), a.sin());
        let t = X.cross(r);
        for s in [-1., 1.] {
            let tip = 0.235 * r + t * (0.075 * s + 0.021);
            let root = 0.054 * r + 0.013 * t * s;
            let finish = if side == 0 { METAL } else { ALLOY };
            m.blade(
                root + 0.125 * X,
                tip + 0.142 * X,
                0.012 * t,
                0.013 * X,
                finish,
            );
            m.blade(
                root + 0.139 * X,
                tip + 0.156 * X,
                0.004 * t,
                0.002 * X,
                CARBON,
            );
        }
        m.lathe(
            r * 0.045,
            X,
            6,
            &[
                (0.14, 0.01, BLACK),
                (0.155, 0.01, METAL),
                (0.157, 0.002, METAL),
            ],
        );
    }
    // Chamfered vent recesses and concentric swept brake tracks.
    let steel = Shading::Plain.finish(v(0.29, 0.32, 0.36), 0.44, 0.);
    m.lathe(
        Vec3::ZERO,
        X,
        96,
        &[
            (0.084, 0.123, BLACK),
            (0.085, 0.132, steel),
            (0.085, 0.143, ALLOY),
            (0.085, 0.147, steel),
            (0.085, 0.174, ALLOY),
            (0.085, 0.176, steel),
            (0.085, 0.199, METAL),
            (0.083, 0.202, BLACK),
        ],
    );
    for i in 0..24 {
        for j in 0..3 {
            let a = TAU * i as f32 / 24. + j as f32 * 0.056;
            let r = 0.153 + j as f32 * 0.018;
            m.lathe(
                v(0.085, r * a.cos(), r * a.sin()),
                X,
                8,
                &[
                    (0., 0.0058, ALLOY),
                    (0.001, 0.0046, BLACK),
                    (0.001, 0.0001, BLACK),
                ],
            );
        }
    }
    m.lathe(
        v(0.15, 0.209, -0.124),
        X,
        10,
        &[
            (0., 0.008, BLACK),
            (0.015, 0.006, METAL),
            (0.019, 0.006, BLACK),
            (0.024, 0.005, BLACK),
            (0.024, 0.0001, BLACK),
        ],
    );
}

fn arch(z: f32) -> f32 {
    let d = (z.abs() - 1.15).abs();
    0.345 + (0.441 * 0.441 - d * d).max(0.).sqrt()
}
fn width(z: f32) -> f32 {
    0.91 + 0.112 * (-((z.abs() - 1.17) / 0.53).powi(2)).exp() - 0.065 * (z / 2.).powi(8)
}
fn deck(z: f32) -> f32 {
    0.837 - 0.058 * z - 0.022 * z * z
}
fn shoulder(z: f32) -> f32 {
    deck(z) + 0.15 * (-((z.abs() - 1.22) / 0.56).powi(2)).exp()
}
fn roof(side: usize) -> f32 {
    if side == 0 {
        1.325
    } else {
        1.265
    }
}
fn wing(side: usize) -> f32 {
    if side == 0 {
        1.19
    } else {
        1.085
    }
}

fn top(u: f32, z: f32) -> Vec3 {
    let y =
        deck(z) + (shoulder(z) - deck(z)) * (u * u * (3. - 2. * u)).powi(3) + 0.025 * (1. - u * u);
    v(u * (width(z) - 0.112), y, z)
}
fn corner(u: f32, z: f32) -> Vec3 {
    let a = u * TAU / 4.;
    v(
        width(z) - 0.112 + 0.112 * a.sin(),
        shoulder(z) - 0.093 * (1. - a.cos()),
        z,
    )
}

mod archwork;
mod coachwork;

fn shell(m: &mut Model, side: usize, paint: Finish, trim: Finish) {
    let h = roof(side);
    let z_at = |t: f32| 3.94 * t - 1.99;
    for s in [-1., 1.] {
        // Broad raised haunches blend into the low centre section of the bonnet.
        for (a, b, material) in [(0., 0.038, paint), (0.038, 0.166, ICE), (0.166, 1., paint)] {
            for (rear, front, steps) in [(-1.99, -1.39, 12), (0.91, 1.95, 22)] {
                m.skin(if a > 0.1 { 14 } else { 2 }, steps, material, |u, t| {
                    top(a + (b - a) * u, rear + (front - rear) * t) * v(s, 1., 1.)
                });
            }
        }
        m.skin(4, 42, paint, |u, t| {
            top(0.84 + 0.16 * u, -1.39 + 2.30 * t) * v(s, 1., 1.)
        });
        m.skin(1, 42, CARBON, |u, t| {
            let z = -1.39 + 2.30 * t;
            let crest = top(0.84, z) * v(s, 1., 1.);
            crest.with_y(crest.y - u * (crest.y - arch(z)).clamp(0., 0.43))
        });
        m.skin(10, 80, paint, |u, t| corner(u, z_at(t)) * v(s, 1., 1.));
        let flank = |u: f32, z: f32| {
            let y = shoulder(z) - 0.093;
            v(
                s * (width(z) - 0.034 * (u * std::f32::consts::PI).sin()),
                y + (arch(z) - y) * u,
                z,
            )
        };
        for (a, b) in [(-1.99, -0.709), (0.709, 1.95)] {
            let end = |u, t| flank(u, a + (b - a) * t);
            m.skin(8, 48, paint, end);
            m.skin(1, 48, BLACK, |u, t| end(1., t) - s * X * 0.33 * u);
        }
        for axle in [-1.15, 1.15] {
            archwork::housing(m, s, axle, paint);
        }
        coachwork::door(m, s, paint, trim);
        let crown = |z: f32| {
            let t = ((z + 1.47) / 0.97).min(1.);
            let f = ((1.12 - z) / 0.91).min(1.);
            let rise = t.min(f);
            let lift = rise * (1.55 - 0.55 * rise);
            (0.785 - 0.167 * lift, deck(z) + (h - deck(z)) * lift)
        };
        for (a, b, roof, stripe, sideglass) in [
            (-1.47, -0.59, GLASS, GLASS, paint),
            (-0.59, -0.48, paint, ICE, BLACK),
            (-0.48, 0.21, paint, ICE, GLASS),
            (0.21, 1.06, GLASS, GLASS, GLASS),
            (1.06, 1.12, paint, ICE, paint),
        ] {
            let z = |t: f32| a + t * (b - a);
            for (i, j, mat) in [
                (0., 0.055, roof),
                (0.055, 0.209, stripe),
                (0.209, 0.92, roof),
                (0.92, 1., paint),
            ] {
                m.canopy(6, mat, s, |u, t| {
                    let (w, y) = crown(z(t));
                    let x = i + u * (j - i);
                    v(s * w * x, y + 0.045 * (1. - x * x), z(t))
                });
            }
            m.canopy(7, sideglass, s, |u, t| {
                let (w, y) = crown(z(t));
                v(
                    s * (w + (0.818 - w) * u + 0.024 * (u * std::f32::consts::PI).sin()),
                    y + (deck(z(t)) - 0.05 - y) * u,
                    z(t),
                )
            });
            m.skin(1, 10, BLACK, |u, t| {
                let (w, y) = crown(z(t));
                v(s * (w + u * 0.012), y + 0.004 - u * 0.016, z(t))
            });
        }
        // Rubber weatherstrip follows the bottom edge of the window.
        for (a, b, mat) in [(0., 0.011, BLACK), (0.011, 0.016, ALLOY)] {
            m.skin(1, 36, mat, |u, t| {
                let z = -0.58 + 1.29 * t;
                v(
                    s * (0.827 - 0.44 * (a + (b - a) * u)),
                    deck(z) + a + (b - a) * u,
                    z,
                )
            });
        }
        coachwork::mirror(m, s, paint);
    }
    m.block(v(0., 0.297, 0.), v(1.195, 0.27, 3.88), BLACK);
    cockpit(m, side, trim);
    fascia(m, side, paint, trim);
}

mod valance;
use valance::{exhaust, rear_aero};

fn fascia(m: &mut Model, side: usize, paint: Finish, trim: Finish) {
    // Tail and nose close against the same curves as the clamshell.
    for (z, dir) in [(-1.99, -1.), (1.95, 1.)] {
        m.block(v(0., 0.29, z - dir * 0.173), v(1.7, 0.206, 0.37), paint);
        for s in [-1., 1.] {
            // Sample the same seams as the hood, including the stripe boundaries.
            let close = |q: Vec3, x: f32, t: f32| {
                let base = v(x, 0.345, z);
                base.lerp(q, t) * v(s, 1., 1.)
                    + Z * dir * 0.036 * (1. - (q.x / width(z)).powi(2)) * (1. - t.powi(8))
            };
            for (a, b) in [(0., 0.038), (0.038, 0.166), (0.166, 1.)] {
                m.skin(if a > 0.1 { 14 } else { 2 }, 12, paint, |u, t| {
                    let q = top(a + (b - a) * u, z);
                    close(q, q.x, t)
                });
            }
            m.skin(10, 12, paint, |u, t| {
                close(corner(u, z), width(z) - 0.112 * (1. - u), t)
            });
            // Wrap the valance around the front and rear wheel openings.
            let end = 1.594 * dir;
            m.skin(8, 16, paint, |u, t| {
                let zz = z + (end - z) * t;
                v(
                    s * (width(zz) - 0.046 * (1. - u).powi(2)),
                    0.188 + 0.159 * u,
                    zz,
                )
            });
            m.skin(6, 8, paint, |u, t| {
                let zz = z + (end - z) * t;
                v(s * (0.843 + (width(zz) - 0.889) * u), 0.194, zz)
            });
            for j in 0..3 {
                let zz = z - dir * 0.12;
                m.blade(
                    v(s * (width(zz) - 0.009), 0.38 + 0.047 * j as f32, zz),
                    v(
                        s * (width(end) - 0.005),
                        0.404 + 0.047 * j as f32,
                        end + 0.036 * dir,
                    ),
                    Y * 0.013,
                    X * 0.012,
                    CARBON,
                );
            }
        }
        // Leave the middle of the rear splitter open for the diffuser.
        let gap = if dir < 0. { 0.478 } else { 0. };
        for s in [-1., 1.] {
            let span = 0.9205 - gap;
            let x = s * (gap + span * 0.5);
            let reach = (z.abs() - 1.60 + 0.13) * 0.5;
            let centre = dir * (1.60 + reach);
            m.block(v(x, 0.181, centre), v(span, 0.061, 2. * reach), CARBON);
            m.block(v(x, 0.157, z + dir * 0.128), v(span, 0.012, 0.016), trim);
        }
    }
    for s in [-1., 1.] {
        m.blade(
            v(0.842 * s, 0.45, -2.026),
            v(0.849 * s, 0.752, -2.018),
            X * 0.015,
            Z * 0.04,
            paint,
        );
        m.blade(
            v(0.842 * s, 0.4, 1.973),
            v(0.845 * s, 0.54, 1.968),
            X * 0.018,
            Z * 0.038,
            paint,
        );
    }
    m.block(v(0., 0.607, -2.012), v(1.714, 0.307, 0.064), BLACK);
    m.block(v(0., 0.767, -2.038), v(1.728, 0.014, 0.02), trim);
    m.block(v(0., 0.341, -2.011), v(1.649, 0.181, 0.114), CARBON);
    rear_aero(m, side, trim);
    aero::assembly(m, side, paint, trim);
    for s in [-1., 1.] {
        for i in 0..2 {
            let p = v(s * (0.571 + 0.16 * i as f32), 0.346, -2.069);
            exhaust(m, p, i);
        }
        if side == 0 {
            for x in [0.427, 0.705] {
                let p = v(s * x, 0.609, -2.044);
                m.lathe(
                    p,
                    -Z,
                    48,
                    &[
                        (0., 0.14, ALLOY),
                        (0.026, 0.135, LENS),
                        (0.029, 0.119, TAIL),
                        (0.043, 0.106, TAIL),
                        (0.038, 0.084, LENS),
                        (0.02, 0.073, BLACK),
                        (0.026, 0.042, LENS),
                        (0.038, 0.034, LENS),
                        (0.038, 0.002, LENS),
                    ],
                );
                for i in 0..32 {
                    let (sn, cs) = surface::sin_cos(TAU * i as f32 / 32.);
                    let radial = v(sn, cs, 0.);
                    m.blade(
                        p + radial * 0.047 - Z * 0.024,
                        p + radial * 0.07 - Z * 0.023,
                        v(cs, -sn, 0.) * 0.002,
                        Z * 0.003,
                        LENS,
                    );
                }
                for i in 0..16 {
                    let a = TAU * i as f32 / 16.;
                    m.block(
                        p + v(0.1 * a.cos(), 0.1 * a.sin(), -0.043),
                        v(0.011, 0.011, 0.005),
                        WHITE,
                    );
                }
            }
        } else {
            for i in 0..6 {
                let x = s * (0.309 + 0.086 * i as f32);
                let root = v(x, 0.5, -2.062);
                let end = v(x + 0.085 * s, 0.678 + i as f32 * 0.011, -2.062);
                m.blade(root, end, X * 0.039, Z * 0.019, LENS);
                for j in 0..13 {
                    let a = root.lerp(end, (j as f32 + 0.5) / 13.) - Z * 0.020;
                    m.blade(a - X * 0.032, a + X * 0.032, Y * 0.002, Z * 0.002, LENS);
                }
                m.blade(
                    root - Z * 0.021,
                    end - Z * 0.021,
                    X * 0.016,
                    Z * 0.008,
                    TAIL,
                );
            }
        }
        m.block(v(s * 0.568, 0.474, 1.981), v(0.528, 0.144, 0.052), BLACK);
        for j in 0..3 {
            m.lathe(
                v(s * (0.418 + j as f32 * 0.142), 0.47, 2.01),
                Z,
                24,
                &[
                    (0., 0.059, METAL),
                    (0.017, 0.05, GLASS),
                    (0.02, 0.038, WHITE),
                    (0.025, 0.003, WHITE),
                ],
            );
        }
        m.block(v(s * 0.568, 0.542, 2.014), v(0.527, 0.013, 0.018), WHITE);
        m.block(v(s * 0.445, 0.311, 1.993), v(0.778, 0.165, 0.042), BLACK);
        for i in 0..14 {
            m.blade(
                v(s * (0.09 + 0.052 * i as f32), 0.236, 2.016),
                v(s * (0.123 + 0.052 * i as f32), 0.382, 2.016),
                X * 0.007,
                Z * 0.01,
                ALLOY,
            );
        }
        for i in 0..6 {
            let z = 1.24 + i as f32 * 0.06;
            m.block(
                v(s * 0.388, deck(z) + 0.044, z),
                v(0.26, 0.021, 0.031),
                CARBON,
            );
        }
    }
}

fn model(side: usize) -> Kit {
    let color = if side == 0 { CYAN } else { PINK };
    let paint = Shading::Paint.finish(color, 0.23, 0.045);
    let trim = Shading::Paint.finish(color, 0.16, 1.45);
    Kit {
        shell: local(|m| shell(m, side, paint, trim)),
        wheel: local(|m| wheel(m, side, trim)),
    }
}

fn kit(side: usize) -> &'static Kit {
    let color = if side == 0 { CYAN } else { PINK };
    KITS[side].get_or_init(|| {
        let Kit {
            mut shell,
            mut wheel,
        } = model(side);
        if side == 0 {
            transfer::apply(
                &mut shell.geometry,
                include_bytes!("transfer/shell-0.light"),
            );
            transfer::apply(
                &mut wheel.geometry,
                include_bytes!("transfer/wheel-0.light"),
            );
        } else {
            transfer::apply(
                &mut shell.geometry,
                include_bytes!("transfer/shell-1.light"),
            );
            transfer::apply(
                &mut wheel.geometry,
                include_bytes!("transfer/wheel-1.light"),
            );
        }
        // Keep the unoccupied shell bake valid for both seats.
        driver::seated(
            &mut shell,
            driver::Cockpit {
                seat: v(steering_hub(side).x, 0.5825, -0.139),
                helmet_top: roof(side) - 0.081,
                hub: steering_hub(side),
                rim: WHEEL_RIM,
            },
            color,
        );
        Kit { shell, wheel }
    })
}

fn car(mesh: &mut Mesh, car: &CoupePose, side: usize, fader: Option<f32>, space: Space) {
    let color = if side == 0 { CYAN } else { PINK };
    let kit = kit(side);
    let mut m = Model {
        mesh,
        origin: car.origin,
        axes: car.axes,
    };
    m.stamp(&kit.shell, space);
    // Four quarter-throw louvers, plus eighths on the rear wing.
    for row in 1..=4 {
        let t = row as f32 * 0.2;
        let z = -1.47 + 0.97 * t;
        let y = deck(z) + (roof(side) - deck(z)) * t * (1.55 - 0.55 * t);
        for s in [-1., 1.] {
            m.block(
                v(s * (0.671 - 0.115 * t), y + 0.019, z),
                v(0.03, 0.081, 0.076),
                CARBON,
            );
        }
        m.block(
            v(0., y + 0.059, z),
            v(1.38 - 0.23 * t, 0.019, 0.081),
            fader.map_or(CARBON, |level| {
                let fill = (4. * level - (row - 1) as f32).clamp(0., 1.);
                Shading::Plain.finish(CARBON.color.lerp(color, fill), 0.24, 4. * fill)
            }),
        );
    }
    if let Some(level) = fader {
        for i in 0..8 {
            let fill = (8. * level - i as f32).clamp(0., 1.);
            for s in [-1., 1.] {
                m.block(
                    aero::meter(side, i, s),
                    v(0.103, 0.036, 0.018),
                    Shading::Plain.finish(CARBON.color.lerp(color, fill), 0.22, 5. * fill),
                );
            }
        }
    }
    for (i, sole) in car.soles.iter().enumerate() {
        let s = if i % 2 == 0 { -1. } else { 1. };
        m.origin = *sole + crate::tyre::LOADED * Y;
        m.axes = Mat3::from_rotation_y(car.yaw + if i >= 2 { car.steer } else { 0. });
        // The caliper stays with the knuckle while the rotor spins.
        archwork::caliper(&mut m, s);
        m.axes = m.axes * Mat3::from_rotation_x(car.spin[i]) * Mat3::from_diagonal(v(s, 1., 1.));
        m.stamp(&kit.wheel, space);
    }
}

// Local axes match the suspension model. Both cars share the tub and
// controls while the headrests and cage follow the individual roof.
const WHEEL_RIM: f32 = 0.155;
fn steering_hub(side: usize) -> Vec3 {
    v(if side == 0 { -0.336 } else { 0.336 }, 0.905, 0.033)
}

fn cockpit(m: &mut Model, side: usize, trim: Finish) {
    let h = roof(side);
    let suede = Shading::Plain.finish(v(0.081, 0.091, 0.142), 0.86, 0.);
    let belt = Shading::Paint.finish(trim.color, 0.56, 0.52);
    let stitch = Shading::Paint.finish(trim.color, 0.34, 0.94);
    // Keep the seat bulkhead and dashboard inboard of the wheel tubs.
    m.block(v(0., 0.66, -1.06), v(1.186, 0.44, 0.71), CARBON);
    m.block(v(0., 0.57, 0.), v(0.156, 0.23, 1.6), BLACK);
    m.block(v(0., 0.706, 0.53), v(1.186, 0.29, 0.76), CARBON);
    m.block(v(0., 0.82, 0.149), v(1.24, 0.011, 0.009), stitch);
    for s in [-1., 1.] {
        let x = s * 0.334;
        // Molded bucket shell, bolsters, shoulder straps and harness guides.
        let back = |u: f32, t: f32| {
            let a = 2. * u - 1.;
            let width = 0.228 - 0.096 * t.powi(4);
            v(
                x + a * width,
                0.55 + t * (h - 0.62),
                -0.182 - 0.175 * t + 0.125 * a.powi(4),
            )
        };
        m.skin(24, 20, suede, back);
        m.skin(24, 20, CARBON, |u, t| back(u, t) - Z * 0.047);
        m.skin(24, 2, BLACK, |u, t| back(u, 1.) - Z * t * 0.047);
        m.block(v(x, 0.52, 0.002), v(0.435, 0.125, 0.395), suede);
        for a in [0., 1.] {
            let sign = 2. * a - 1.;
            m.skin(4, 20, belt, |u, t| back(a, t) - Z * u * 0.047);
            m.skin(2, 16, stitch, |u, t| {
                back(a - sign * u * 0.026, t) + Z * 0.002
            });
            m.skin(3, 16, belt, |u, t| {
                back(0.5 + sign * (0.114 + 0.122 * u + 0.047 * t), 0.75 * t) + Z * 0.006
            });
            m.block(
                v(x + sign * 0.076, h - 0.231, -0.295),
                v(0.077, 0.043, 0.014),
                BLACK,
            );
        }
        const STITCH_Z: f32 = -318.0 / 1000.0;
        m.block(v(x, h - 0.159, STITCH_Z), v(0.088, 0.014, 0.01), stitch);
        m.blade(
            v(0.55 * s, 0.825, -1.12),
            v(0.52 * s, h - 0.043, -0.448),
            X * 0.018,
            Y * 0.019,
            ALLOY,
        );
        m.blade(
            v(0.535 * s, 0.84, -0.69),
            v(-0.525 * s, h - 0.062, -0.47),
            Y * 0.014,
            Z * 0.014,
            belt,
        );
        m.blade(
            v(s * 0.594, h - 0.012, 0.182),
            v(s * 0.717, 0.817, 1.01),
            X * 0.019,
            Y * 0.023,
            BLACK,
        );
    }
    // Roof liner, sun strip and rear-view mirror with pivot stalk.
    m.block(v(0., h - 0.018, -0.166), v(1.215, 0.038, 0.708), BLACK);
    m.block(v(0., h - 0.036, 0.203), v(1.17, 0.048, 0.035), CARBON);
    m.blade(
        v(0., h - 0.016, 0.16),
        v(0., h - 0.10, 0.124),
        X * 0.009,
        Z * 0.009,
        BLACK,
    );
    m.block(v(0., h - 0.109, 0.12), v(0.23, 0.06, 0.027), BLACK);
    m.block(v(0., h - 0.109, 0.105), v(0.215, 0.046, 0.005), ALLOY);
    // Recessed defroster vents along the scuttle.
    for s in [-1., 1.] {
        m.block(v(s * 0.334, 0.853, 0.68), v(0.443, 0.008, 0.098), BLACK);
        for i in 0..5 {
            m.block(
                v(s * 0.334, 0.86, 0.644 + 0.018 * i as f32),
                v(0.421, 0.006, 0.006),
                CARBON,
            );
        }
    }
    // Instrument binnacle and shift lights behind a stitched steering rim.
    let hub = steering_hub(side);
    let x = hub.x;
    m.block(v(x, 0.873, 0.227), v(0.397, 0.103, 0.183), BLACK);
    for i in -6..=6 {
        m.block(
            v(x + 0.022 * i as f32, 0.901, 0.134),
            v(0.015, 0.008, 0.006),
            stitch,
        );
    }
    let ring = |a: f32, r: f32| {
        let (s, c) = surface::sin_cos(a);
        X * c * r + (Y - Z * 0.25) * s * r
    };
    for (i, material) in [(0, BLACK), (1, stitch), (2, BLACK)] {
        let cuts = [0., 0.242, 0.258, 1.];
        m.skin([20, 3, 60][i], 12, material, |u, t| {
            let a = TAU * (cuts[i] + u * (cuts[i + 1] - cuts[i]));
            let (s, c) = surface::sin_cos(t * TAU);
            hub + ring(a, WHEEL_RIM + 0.016 * c) + Z * 0.016 * s
        });
    }
    for a in [0., 0.5, 0.75] {
        m.blade(
            hub,
            hub + ring(a * TAU, 0.153),
            ring((a + 0.25) * TAU, 0.015),
            Z * 0.009,
            ALLOY,
        );
    }
    m.lathe(
        hub,
        Z,
        24,
        &[
            (-0.033, 0.036, belt),
            (-0.025, 0.051, BLACK),
            (0.14, 0.042, BLACK),
        ],
    );
}

#[cfg(feature = "racing")]
#[test]
fn panes_remain_separate_through_repeated_extraction() {
    use crate::{Ground, Input, World, RACE};
    let mut world = World::default();
    let wave = [0.4; 256];
    let input = Input {
        ground: Ground::road(&wave),
        state: [0.; 8],
        fingers: [None; 2],
    };
    let mut counts = vec![];
    for _ in 0..2 {
        world.extract(&RACE, &input);
        let mesh = &mut world.output.mesh;
        assert_eq!(mesh.rigid.len(), 10);
        let count = mesh.triangle_count();
        mesh.bake_rigid();
        assert_eq!(mesh.triangle_count(), count);
        counts.push(mesh.geometry.glazing.len());
        let mut clear = vec![false; mesh.geometry.vertices.len()];
        for &index in &mesh.geometry.glazing {
            let v = mesh.geometry.vertices[index as usize];
            assert_eq!(v.position[3], 21.);
            assert!(Vec3::from_slice(&v.normal).is_normalized());
            clear[index as usize] = true;
        }
        assert!(mesh.geometry.indices.iter().all(|&i| !clear[i as usize]));
    }
    assert!(counts[0] > 0);
    assert_eq!(counts[0], counts[1]);
}

#[test]
#[ignore = "offline light transport bake"]
fn bake_transport_coupes() {
    for side in 0..2 {
        let kit = model(side);
        transfer::check(&format!("shell-{side}"), &kit.shell.geometry, 0.5);
        transfer::check(&format!("wheel-{side}"), &kit.wheel.geometry, 0.18);
    }
}

#[test]
fn independent_pose_keeps_wheels_and_glass_in_world_space() {
    let center = v(11., 1., -7.);
    let pose = CoupePose::level(center, 0.65, 1.7);
    let mut mesh = Mesh::default();
    Coupe::Cyan.place(&mut mesh, &pose, Some(0.75));
    assert_eq!(mesh.rigid.len(), 5);
    let count = mesh.triangle_count();
    mesh.bake_rigid();
    assert_eq!(mesh.triangle_count(), count);
    assert!(!mesh.geometry.glazing.is_empty());
    assert!(mesh.geometry.vertices.iter().all(|p| p.position[3] >= 32.));
    for sole in pose.soles {
        assert!(mesh
            .geometry
            .vertices
            .iter()
            .any(|p| p.position[3] == crate::tyre::RUBBER + 32.
                && (Vec3::from_slice(&p.position) - sole).length() < 0.04));
    }
}

#[test]
fn rubber_finish_only_flexes_on_a_loaded_tyre_in_either_space() {
    static SOURCE: OnceLock<Mesh> = OnceLock::new();
    let source = SOURCE.get_or_init(|| {
        local(|m| {
            for deformation in [Deformation::Rigid, Deformation::LoadedTyre] {
                m.skin_with(deformation, 1, 1, RUBBER, |u, t| {
                    v(u * 0.01, -crate::tyre::RADIUS, t * 0.01)
                });
            }
        })
    });
    for (space, offset) in [(Space::Course, 0.), (Space::World, 32.)] {
        let mut mesh = local(|m| m.stamp(source, space));
        assert_eq!(mesh.rigid[0].world_space, offset != 0.);
        mesh.bake_rigid();
        let control = &mesh.geometry.vertices[0];
        let tyre = &mesh.geometry.vertices[4];
        assert_eq!(control.color, tyre.color);
        assert_eq!(control.normal, tyre.normal);
        assert_eq!(control.position, [0., -crate::tyre::RADIUS, 0., offset]);
        assert_eq!(tyre.position, [0., -crate::tyre::LOADED, 0., 22. + offset]);
    }
}

#[test]
fn course_and_world_coupes_differ_only_by_placement_before_bending() {
    let pose = CoupePose::level(v(2., 0.1, 6.), 0.35, 1.4);
    let bake = |space| {
        let mut mesh = Mesh::default();
        Coupe::Rose.append_in(&mut mesh, &pose, Some(0.625), space);
        assert_eq!(mesh.rigid.len(), 5);
        assert!(mesh
            .rigid
            .iter()
            .all(|part| part.world_space == (space == Space::World)));
        mesh.bake_rigid();
        mesh
    };
    let course = bake(Space::Course);
    let world = bake(Space::World);
    assert_eq!(course.geometry.indices, world.geometry.indices);
    assert_eq!(course.geometry.glazing, world.geometry.glazing);
    assert_eq!(
        course.geometry.vertices.len(),
        world.geometry.vertices.len()
    );
    for (local, fixed) in course
        .geometry
        .vertices
        .iter()
        .zip(&world.geometry.vertices)
    {
        let mut position = local.position;
        position[3] += 32.;
        assert_eq!(position, fixed.position);
        assert_eq!(local.color, fixed.color);
        assert_eq!(local.normal, fixed.normal);
    }
}

#[test]
fn prepared_coupe_supplies_the_placed_shell() {
    for car in [Coupe::Cyan, Coupe::Rose] {
        car.prepare();
        let shell = &KITS[car as usize].get().unwrap().shell;
        car.prepare();
        let mut mesh = Mesh::default();
        car.place(&mut mesh, &CoupePose::level(Vec3::ZERO, 0., 0.), None);
        assert!(mesh
            .rigid
            .iter()
            .any(|part| std::ptr::eq(&*part.source, shell)));
    }
}
