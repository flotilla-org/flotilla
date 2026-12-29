//! Deck service hardware and pilot-facing controls for the static launch kit.
use super::*;
use std::f32::consts::TAU;

const BURNISHED: Finish =
    Shading::Metal { flat_faces: false }.finish(v(0.66, 0.71, 0.75), 0.16, 0.);
const ENAMEL: Finish = Shading::Plain.finish(v(0.86, 0.08, 0.025), 0.41, 0.);
const LCD: Finish = Shading::Plain.finish(v(0.008, 0.038, 0.055), 0.24, 0.);

pub(super) fn install(mesh: &mut Mesh) {
    let mut m = Model {
        mesh,
        origin: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    };
    for side in [-1., 1.] {
        fuel_door(&mut m, filler(side), side);
        gauge_marks(&mut m, gauge(side));
        backing_plate(&mut m, cleat_root(side));
    }
    // Retain a narrow cyan perimeter under the smoked display. One tach strip
    // with an unlit reserve and a distinct warning zone at the right.
    m.block(DISPLAY - Vec3::Z * 0.005, v(0.164, 0.038, 0.002), LCD);
    for i in 0..15 {
        let height = 0.009 + 0.0011 * i as f32;
        let finish = match i {
            0..=8 => Shading::Plain.finish(CYAN, 0.28, 0.9),
            9..=11 => CARBON,
            _ => ENAMEL,
        };
        let p = DISPLAY + v(0.010 * (i as f32 - 7.), 0.5 * height - 0.013, -0.0065);
        m.block(p, v(0.007, height, 0.001), finish);
    }
    // Wheel centre index, set over the rim rather than painted onto the dash.
    m.block(
        HUB + Vec3::Y * ((RIM_INNER + RIM_OUTER) * 0.5),
        v(0.011, RIM_OUTER - RIM_INNER + 0.001, 0.025),
        PORCELAIN,
    );
}

fn gauge_marks(m: &mut Model, center: Vec3) {
    for i in 0..=16 {
        let (s, c) = ((i as f32 - 8.) * TAU * 0.045).sin_cos();
        let tick = if i % 4 == 0 { 0.008 } else { 0.004 };
        let edge = center + v(0.027 * s, 0.027 * c, -0.0083);
        let half = v(c, -s, 0.) * 0.0011;
        let inside = edge - v(s, c, 0.) * tick;
        m.face(
            [inside - half, edge - half, edge + half, inside + half],
            if i >= 14 { ENAMEL } else { PORCELAIN },
        );
    }
    m.lathe(
        center,
        -Vec3::Z,
        10,
        &[
            (0.007, 0.004, METAL),
            (0.012, 0.004, METAL),
            (0.012, 0.0002, CARBON),
        ],
    );
}

fn fuel_door(m: &mut Model, cap: Vec3, side: f32) {
    // Socket heads sit within the stationary annulus outside the gasket.
    for i in 0..6 {
        let (s, c) = ((i as f32 + 0.5) * TAU / 6.).sin_cos();
        let p = cap + v(s * 0.058, 0.0108, c * 0.058);
        m.lathe(
            p,
            Vec3::Y,
            6,
            &[
                (-0.002, 0.004, RUBBER),
                (0.0005, 0.004, METAL),
                (0.0005, 0.002, CARBON),
                (0., 0.0001, CARBON),
            ],
        );
    }
    // The latch wears through its coating at the thumb and pivot.
    for end in [-1., 1.] {
        let p = cap + v(0., 0.0135, end * 0.031);
        m.block(p, v(0.022, 0.0015, 0.009), BURNISHED);
    }
    // Short wear arcs where the folding key sweeps the centre disc.
    for (radius, start, sweep) in [
        (0.036, 0.44, 0.91),
        (0.039, 0.63, 0.45),
        (0.035, 3.52, 0.66),
    ] {
        m.skin(8, 1, BURNISHED, |u, t| {
            let (s, c) = (start - u * sweep + 0.13 * side).sin_cos();
            let r = radius + (t - 0.5) * 0.0016 * (1. - (u - 0.5).abs());
            v(r * s, 0.0084, r * c) + cap
        });
    }
}

fn backing_plate(m: &mut Model, base: Vec3) {
    // Bed the cleat in a rubber isolator. The raised plate bridges both posts.
    m.block(base - Vec3::Y * 0.014, v(0.053, 0.014, 0.135), RUBBER);
    m.block(base - Vec3::Y * 0.005, v(0.048, 0.005, 0.131), METAL);
    for end in [-1., 1.] {
        let p = base + v(0., -0.0025, end * 0.056);
        m.lathe(
            p,
            Vec3::Y,
            6,
            &[
                (-0.001, 0.006, CARBON),
                (0.003, 0.006, BURNISHED),
                (0.003, 0.003, CARBON),
                (0., 0.0001, CARBON),
            ],
        );
    }
}
