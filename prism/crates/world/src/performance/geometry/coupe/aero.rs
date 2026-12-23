//! Twin-element rear wings. The light bar follows the swept flap.
use super::*;

fn datum(h: f32, x: f32) -> Vec3 {
    v(x, h + 0.033 * x * x, -1.805 - 0.08 * x * x)
}

fn foil(h: f32, flap: bool, x: f32, angle: f32) -> Vec3 {
    let (s, c) = surface::sin_cos(angle);
    let t = 0.5 - 0.5 * c;
    // Round leading edge, narrowing trailing edge and upward exit ramp.
    let (z, y, depth) = if flap {
        (-0.112 - 0.103 * t, 0.052 + 0.047 * t * t, 0.015)
    } else {
        (0.173 - 0.309 * t, -0.011 + 0.025 * t * t, 0.037)
    };
    datum(h, x) + v(0., y + s * depth * (1.20 - 0.85 * t), z)
}

// Rounded rectangular rings run from the inboard vent lip, around the
// painted perimeter and back down the bore. Keep the slot above both foils.
fn endplate(m: &mut Model, h: f32, s: f32, paint: Finish) {
    let profile = [
        (-0.011, 0.118, 0.012, 0.129, -0.073, BLACK),
        (-0.011, 0.246, 0.120, 0.045, -0.025, CARBON),
        (-0.006, 0.251, 0.125, 0.045, -0.025, paint),
        (0.007, 0.251, 0.125, 0.045, -0.025, paint),
        (0.012, 0.246, 0.120, 0.045, -0.025, paint),
        (0.012, 0.122, 0.016, 0.129, -0.073, ALLOY),
        (0.008, 0.118, 0.012, 0.129, -0.073, BLACK),
        (-0.011, 0.118, 0.012, 0.129, -0.073, BLACK),
    ];
    for pair in profile.windows(2) {
        m.skin(64, 1, pair[0].5, |u, t| {
            let (sin, cos) = surface::sin_cos(-s * TAU * u);
            let k = (sin.powi(8) + cos.powi(8)).powf(-0.125);
            let ring =
                |(x, w, r, y, z, _)| datum(h, s) + v(s * x, y + r * sin * k, z + w * cos * k);
            ring(pair[0]).lerp(ring(pair[1]), t)
        });
    }
}

pub(super) fn assembly(m: &mut Model, side: usize, paint: Finish, trim: Finish) {
    let h = wing(side);
    for flap in [false, true] {
        m.skin(48, 40, CARBON, |u, t| foil(h, flap, 2. * u - 1., TAU * t));
    }
    // The rear faces stay exposed even from below the trailing edge.
    for i in 0..8 {
        for s in [-1., 1.] {
            let lens = meter(side, i, s);
            m.block(lens + 0.018 * Z, v(0.113, 0.049, 0.033), BLACK);
            m.block(lens - 0.023 * Y, v(0.110, 0.004, 0.019), trim);
        }
    }
    for s in [-1., 1.] {
        endplate(m, h, s, paint);
        let foot = v(s * 0.52, 0.844, -1.65);
        let head = datum(h, s * 0.585);
        m.block(foot, v(0.104, 0.026, 0.218), BLACK);
        for sign in [-1., 1.] {
            m.blade(
                foot + Z * sign * 0.073,
                head + Z * sign * 0.085 - 0.019 * Y,
                X * 0.014,
                Z * 0.019,
                ALLOY,
            );
            m.lathe(
                foot + sign * Z * 0.073 + s * X * 0.033,
                Y,
                12,
                &[
                    (0.012, 0.012, ALLOY),
                    (0.017, 0.010, BLACK),
                    (0.017, 0.002, BLACK),
                ],
            );
        }
        m.blade(
            foot + 0.072 * Z,
            head - 0.085 * Z - 0.019 * Y,
            X * 0.008,
            Z * 0.011,
            CARBON,
        );
        m.block(head - 0.034 * Y, v(0.064, 0.031, 0.216), BLACK);
        for x in [0.31, 0.82] {
            let p = datum(h, s * x);
            m.blade(
                p - 0.099 * Z,
                p - 0.158 * Z + 0.069 * Y,
                X * 0.009,
                Z * 0.027,
                ALLOY,
            );
        }
        for (y, z) in [(-0.013, 0.095), (0.003, -0.08), (0.061, -0.162)] {
            m.lathe(
                datum(h, s) + y * Y + z * Z,
                s * X,
                16,
                &[
                    (0.011, 0.016, ALLOY),
                    (0.015, 0.014, METAL),
                    (0.018, 0.009, BLACK),
                    (0.018, 0.001, BLACK),
                ],
            );
        }
    }
}

pub(super) fn meter(side: usize, i: usize, s: f32) -> Vec3 {
    datum(wing(side), s * (i as f32 + 0.5) * 0.114) + v(0., 0.084, -0.217)
}
