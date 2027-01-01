//! Barriers, gantry heads and verge lights share resident geometry.
//! The feet of the gantries and markers follow the changing bank heights.
use super::*;
use std::sync::OnceLock;

const STEEL: Finish = Shading::Plain.finish(v(0.15, 0.20, 0.29), 0.28, 0.);
const DARK: Finish = Shading::Plain.finish(v(0.006, 0.01, 0.022), 0.44, 0.);

fn kit(sides: &[f32], build: impl Fn(&mut Model, f32, Finish)) -> Mesh {
    let mut mesh = Mesh::default();
    for &side in sides {
        let light = Shading::Plain.finish(if side < 0. { CYAN } else { PINK }, 0.25, 2.);
        build(
            &mut Model {
                mesh: &mut mesh,
                origin: Vec3::ZERO,
                axes: Mat3::IDENTITY,
            },
            side,
            light,
        );
    }
    for vertex in &mut mesh.geometry.vertices {
        vertex.position[3] = 5.;
    }
    mesh
}

pub(super) fn station(distance: f32, travel: f32) -> f32 {
    -12. + (distance - travel).rem_euclid(51.)
}

pub(super) fn place(mesh: &mut Mesh, g: &Ground, travel: f32) {
    static RAIL: OnceLock<Mesh> = OnceLock::new();
    static MARK: OnceLock<Mesh> = OnceLock::new();
    static BRIDGE: OnceLock<Mesh> = OnceLock::new();
    static POSTS: [OnceLock<Mesh>; 2] = [OnceLock::new(), OnceLock::new()];
    let mut stamp = |source: &'static Mesh, origin: Vec3| {
        mesh.trackside.push(crate::Rigid {
            source: crate::RigidSource::Static(source),
            origin,
            axes: Mat3::IDENTITY,
            world_space: false,
        });
    };
    for mark in [false, true] {
        let rail = if mark { &MARK } else { &RAIL };
        let source = rail.get_or_init(|| kit(&[-1., 1.], |m, s, light| barrier(m, s, light, mark)));
        for i in 0..17 {
            if (i % 4 == 0) == mark {
                stamp(source, Vec3::Z * station(3. * i as f32, travel));
            }
        }
    }
    let bridge = BRIDGE.get_or_init(|| {
        kit(&[-1., 1.], |m, s, light| {
            gantry(m, Vec3::ZERO, s, light, true)
        })
    });
    for i in 0..3 {
        stamp(bridge, Vec3::Z * station(5. + 17. * i as f32, travel));
    }
    for (slot, s) in POSTS.iter().zip([-1., 1.]) {
        let source = slot.get_or_init(|| kit(&[s], marker));
        let x = 4.92 * s;
        for i in 0..17 {
            let z = station(3. * i as f32, travel);
            stamp(source, v(x, g.height(x, z), z));
        }
    }
}

// Flanged fasteners. The local XY plane is the bearing face.
fn fastener(m: &mut Model, p: Vec3) {
    let ring = |r: f32, z: f32| -> [Vec3; 6] {
        std::array::from_fn(|i| {
            let (a, b) = (std::f32::consts::TAU * i as f32 / 6.).sin_cos();
            p + v(r * b, r * a, z)
        })
    };
    let bevel = ring(0.018, 0.012);
    let head = ring(0.014, 0.016);
    m.loft(ring(0.018, 0.), bevel, [STEEL; 6]);
    m.loft(bevel, head, [METAL; 6]);
    for i in 0..6 {
        m.face([p + Vec3::Z * 0.016, head[i], head[(i + 1) % 6]], STEEL);
    }
}

// The road varies from -190 to +40 mm underneath a fixed crash beam.
// Roll the kerb up under the lower lip, with a continuous buried toe.
fn kerb(m: &mut Model, s: f32, z: f32, pale: bool) {
    let section = |dz: f32| {
        let mut points = [
            v(-0.404 * s, -0.22, z + dz),
            v(0.085 * s, -0.22, z + dz),
            v(0.085 * s, 0.119, z + dz),
            v(-0.208 * s, 0.119, z + dz),
            v(-0.404 * s, 0.048, z + dz),
        ];
        if s < 0. {
            points.reverse();
        }
        points
    };
    let stone = Shading::Plain.finish(v(0.072, 0.087, 0.102), 0.88, 0.);
    let paint = Shading::Plain.finish(v(0.45, 0.42, 0.37), 0.67, 0.);
    let top = if pale { paint } else { stone };
    let a = section(-0.25);
    let b = section(0.25);
    // Adjacent stations share the same end profile, even through a bend.
    let mut finishes = [stone; 5];
    if s > 0. {
        finishes[2..4].fill(top);
    } else {
        finishes[0..2].fill(top);
    }
    m.loft(a, b, finishes);
}

fn barrier(m: &mut Model, s: f32, light: Finish, mark: bool) {
    m.origin = v(s * 4.42, 0., 0.);
    // Divide the beam along the curve so the face, lips and inset signals
    // follow the same stations even at the inside of a tight bend.
    for k in 0..6 {
        let z = -1.25 + 0.5 * k as f32;
        kerb(m, s, z, k < 3);
        m.block(v(0., 0.29, z), v(0.162, 0.315, 0.5), CARBON);
        for sign in [-1., 1.] {
            let y = 0.29 + sign * 0.158;
            m.block(v(0., y, z), v(0.21, 0.044, 0.499), STEEL);
            m.block(
                v(-0.108 * s, y, z),
                v(0.012, 0.022, 0.474),
                if sign > 0. { light } else { METAL },
            );
        }
    }
    m.block(v(0., 0.015, 0.), v(0.15, 0.27, 0.185), STEEL);
    m.block(v(0., 0.073, 0.), v(0.192, 0.046, 0.248), CARBON);
    // Local +Z faces the road, local X runs along it.
    m.axes = Mat3::from_cols(Vec3::Z * s, Vec3::Y, -Vec3::X * s);
    for j in -1..=1 {
        for half in [-1., 1.] {
            let a = v(0.435 * j as f32, 0.29, 0.086);
            let b = a + v(-0.15 * s, 0.124 * half, 0.);
            let dx = Vec3::X * 0.074;
            let mut face = [a - dx, a + dx, b + dx, b - dx];
            if half < 0. {
                face.reverse();
            }
            let lens = face.map(|p| p + Vec3::Z * 0.014);
            m.loft(face, lens, [STEEL; 4]);
            m.face(lens, if mark { WHITE } else { light });
        }
    }
    for side in [-1., 1.] {
        m.block(v(side * 1.415, 0.29, 0.086), v(0.14, 0.263, 0.014), STEEL);
        for y in [0.206, 0.374] {
            fastener(m, v(side * 1.415, y, 0.093));
        }
        for j in 0..6 {
            let x = side * (0.744 + j as f32 * 0.100);
            m.block(v(x, 0.29, 0.085), v(0.078, 0.216, 0.012), DARK);
            m.block(v(x, 0.29, 0.094), v(0.022, 0.212, 0.019), STEEL);
            m.block(v(x, 0.37, 0.105), v(0.022, 0.048, 0.005), light);
        }
    }
}

pub(super) fn fixture(m: &mut Model, light: Finish) {
    // Transverse glare baffles under the diffuser, and longitudinal
    // retaining strips. Keep the analytical emitter at the lens plane.
    for j in -8..=8 {
        let x = j as f32 * LAMP_WIDTH / 16.;
        m.block(v(x, -0.019, 0.), v(0.019, 0.044, LAMP_DEPTH + 0.022), STEEL);
    }
    for j in -2..=2 {
        m.block(
            v(0., -0.014, j as f32 * LAMP_DEPTH / 4.),
            v(LAMP_WIDTH, 0.038, 0.018),
            CARBON,
        );
    }
    for s in [-1., 1.] {
        for sign in [-1., 1.] {
            let x = s * 1.613;
            m.block(v(x, 0.08, 0.37 * sign), v(0.099, 0.209, 0.069), STEEL);
            m.block(v(x, 0.165, 0.276 * sign), v(0.075, 0.39, 0.078), CARBON);
        }
        for i in -6..=6 {
            let x = i as f32 * 0.222;
            m.block(v(x, 0.047, s * 0.384), v(0.181, 0.048, 0.018), DARK);
            m.block(v(x, 0.047, s * 0.395), v(0.121, 0.018, 0.009), light);
        }
        m.axes = Mat3::from_cols(Vec3::X * s, Vec3::Y, Vec3::Z * s);
        for x in [-1.613, 1.613] {
            for y in [0.037, 0.132] {
                fastener(m, v(x, y, 0.402));
            }
        }
        m.axes = Mat3::IDENTITY;
    }
}

// A ribbed lens under a rolled rim, with two protective uprights.
fn marker(m: &mut Model, s: f32, light: Finish) {
    // The downhill half of each marker projects clear of the slope.
    // Seat both light arms on a steel sill and a stepped concrete plinth.
    let bed = Shading::Plain.finish(v(0.16, 0.18, 0.206), 0.82, 0.);
    // Tie the uphill sill into the beam at x=4.46, inside the rail's
    // outer face at 4.501. The toe stays buried at peak bank height.
    m.block(v(-0.136 * s, -0.605, 0.), v(0.624, 1.17, 1.30), bed);
    m.block(v(-0.139 * s, -0.004, 0.), v(0.676, 0.056, 1.35), STEEL);
    for sign in [-1., 1.] {
        m.block(
            v(-0.454 * s, -0.539, sign * 0.509),
            v(0.082, 1.10, 0.12),
            CARBON,
        );
        m.block(
            v(-0.496 * s, -0.083, sign * 0.509),
            v(0.012, 0.10, 0.081),
            METAL,
        );
    }
    let profile = [
        (-0.12, 0.113, STEEL),
        (0.09, 0.113, CARBON),
        (0.125, 0.086, STEEL),
        (0.144, 0.074, CARBON),
        (0.51, 0.066, METAL),
        (0.528, 0.089, DARK),
        (0.575, 0.089, STEEL),
        (0.597, 0.108, DARK),
        (0.626, 0.108, light),
        (0.656, 0.091, light),
        (0.674, 0.099, light),
        (0.704, 0.092, light),
        (0.72, 0.099, light),
        (0.751, 0.091, light),
        (0.766, 0.117, STEEL),
        (0.786, 0.117, CARBON),
        (0.81, 0.084, DARK),
    ];
    let ring = |y: f32, r: f32| -> [Vec3; 12] {
        std::array::from_fn(|i| {
            let (a, b) = (std::f32::consts::TAU * i as f32 / 12.).sin_cos();
            v(r * b, y, -r * a)
        })
    };
    for w in profile.windows(2) {
        m.loft(ring(w[0].0, w[0].1), ring(w[1].0, w[1].1), [w[0].2; 12]);
    }
    let lid = ring(0.81, 0.084);
    for i in 0..12 {
        m.face([lid[i], lid[(i + 1) % 12], Vec3::Y * 0.826], CARBON);
    }
    for sign in [-1., 1.] {
        m.block(v(0., 0.695, sign * 0.104), v(0.018, 0.165, 0.013), STEEL);
        m.block(v(0., 0.061, sign * 0.36), v(0.161, 0.066, 0.52), CARBON);
        m.block(
            v(-s * 0.083, 0.062, sign * 0.36),
            v(0.012, 0.033, 0.488),
            light,
        );
    }
    const LIGHT_HEIGHT: f32 = 318.0 / 1000.0;
    m.block(
        v(-s * 0.071, LIGHT_HEIGHT, 0.),
        v(0.024, 0.306, 0.078),
        STEEL,
    );
    m.block(
        v(-s * 0.085, LIGHT_HEIGHT, 0.),
        v(0.009, 0.258, 0.031),
        light,
    );
}

#[test]
fn trackside_placements_follow_the_banks_and_stay_out_of_car_reflections() {
    use crate::{Ground, Input, World, RACE, STUDIO_POOL};
    let wave = std::array::from_fn(|i| (i % 23) as f32 / 23.);
    let mut world = World::default();
    for seconds in [0., 0.57, 2.318, 2.319, 0.] {
        let input = Input {
            ground: Ground::road(&wave),
            state: [seconds, 0., 0., 0., 0., 0., 6., 0.],
            fingers: [None; 2],
        };
        world.extract(&RACE, &input);
        let mesh = &mut world.output.mesh;
        let mut heights = 0;
        for marker in mesh.trackside.iter().filter(|p| p.origin.x != 0.) {
            let p = marker.origin;
            assert_eq!(p.y, input.ground.height(p.x, p.z));
            assert!((-12. ..39.).contains(&p.z));
            assert!(mesh
                .trackside
                .iter()
                .any(|rail| rail.origin.x == 0. && rail.origin.z == p.z));
            heights += 1;
        }
        assert_eq!(heights, 34);
        let count = mesh.triangle_count();
        mesh.bake_rigid();
        assert_eq!(count, mesh.triangle_count());
        for [start, end] in mesh.pairs[0].spans {
            assert!(end > start);
            for &i in &mesh.geometry.indices[start as usize..end as usize] {
                assert_ne!(mesh.geometry.vertices[i as usize].position[3], 5.);
            }
        }
        world.extract(&RACE, &input);
        world.extract(&STUDIO_POOL, &input);
        assert!(world.output.mesh.trackside.is_empty());
    }
}
