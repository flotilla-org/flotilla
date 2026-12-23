use super::*;

const SEAL: Finish = Shading::Plain.finish(v(0.005, 0.007, 0.011), 0.82, 0.);
const SATIN: Finish = Shading::Plain.finish(v(0.045, 0.059, 0.092), 0.34, 0.);

fn ramp(x: f32) -> f32 {
    let t = x.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

pub(super) fn door(m: &mut Model, s: f32, paint: Finish, trim: Finish) {
    // Coordinates follow the beltline. Fade the sculpture at each end
    // so both wings close against their existing quarter-panel profiles.
    let point = |z: f32, t: f32, depth: f32| {
        let belt = shoulder(z) - 0.093;
        let y = belt + (0.25 - belt) * t;
        let original = ((belt - y) / (belt - 0.345)).min(1.);
        let edge = -0.034 * (original * TAU * 0.5).sin();
        // Keep a continuous polished band between the shoulder crease
        // and the duct. A passing wheel should cross it without folding.
        let fold = 0.014 * ramp((t - 0.16) / 0.102) * ramp((0.385 - t) / 0.123);
        let channel = 0.037 * ramp((t - 0.67 - 0.08 * z) / 0.32);
        let hollow =
            0.045 * ramp((-z - 0.12) / 0.38) * ramp((t - 0.56) / 0.21) * ramp((1. - t) / 0.21);
        let sculpt = edge + fold + channel - hollow;
        let x = width(z) + edge + (sculpt - edge) * ramp((0.709 - z.abs()) / 0.14);
        v(s * (x + depth), y, z)
    };
    let back = |t: f32| -0.488 + 0.145 * ramp((t - 0.23) / 0.73) + 0.028 * ramp((t - 0.92) / 0.08);
    let front = |t: f32| 0.551 - 0.065 * t * t - 0.022 * ramp((t - 0.92) / 0.08);
    let panel = |u: f32, t: f32| point(back(t) + (front(t) - back(t)) * u, t, 0.);
    m.skin(32, 48, paint, panel);
    for (seam, dir) in [(back as fn(f32) -> f32, -1.), (front as fn(f32) -> f32, 1.)] {
        // Rolled edges return to a recessed rubber seal.
        for (a, x, b, y, mat) in [
            (0., 0., 0.003, -0.004, paint),
            (0.003, -0.004, 0.009, -0.004, SEAL),
            (0.009, -0.004, 0.012, 0., paint),
        ] {
            m.skin(1, 48, mat, |u, t| {
                point(seam(t) + dir * (a + (b - a) * u), t, x + (y - x) * u)
            });
        }
    }
    m.skin(8, 48, paint, |u, t| {
        let a = front(t) + 0.012;
        point(a + (0.709 - a) * u, t, 0.)
    });
    // A duct cut through the rear quarter with a tapered throat and
    // three turning vanes, set behind the mouth.
    let duct = |u: f32, t: f32| point(-0.709 + (back(t) - 0.012 + 0.709) * u, t, 0.);
    let rect = |u: f32, t: f32| duct(0.17 + 0.71 * u, 0.36 + 0.50 * t);
    for (a, b, c, d) in [
        (0., 1., 0., 0.36),
        (0., 1., 0.86, 1.),
        (0., 0.17, 0.36, 0.86),
        (0.88, 1., 0.36, 0.86),
    ] {
        m.skin(8, 12, paint, |u, t| duct(a + (b - a) * u, c + (d - c) * t));
    }
    let throat = |u: f32, t: f32, k: f32| {
        let p = rect(u, t);
        let q = rect(0.14 + u * 0.73, 0.09 + 0.82 * t) - X * s * 0.094;
        p.lerp(q, k)
    };
    for i in 0..4 {
        let wall = |u: f32, t: f32| match i {
            0 => throat(u, 0., t),
            1 => throat(u, 1., t),
            2 => throat(0., u, t),
            _ => throat(1., u, t),
        };
        m.skin(12, 1, paint, |u, t| wall(u, t * 0.13));
        m.skin(12, 1, CARBON, |u, t| wall(u, 0.13 + 0.87 * t));
    }
    m.skin(8, 8, SEAL, |u, t| throat(u, t, 1.));
    for n in 1..4 {
        let t = n as f32 * 0.25;
        m.skin(8, 6, SATIN, |u, k| throat(u, t + 0.07 * k, 0.12 + 0.75 * k));
        m.skin(8, 1, ALLOY, |u, k| throat(u, t + 0.021 * k, 0.12));
    }
    // Rocker, door bottom and narrow luminous inlay.
    for (a, x, b, y, mat) in [
        (0.250, 0., 0.244, -0.006, SEAL),
        (0.244, -0.006, 0.218, 0.028, paint),
        (0.218, 0.028, 0.203, 0.052, CARBON),
        (0.203, 0.052, 0.188, 0.054, trim),
        (0.188, 0.054, 0.155, 0.063, CARBON),
        (0.155, 0.063, 0.153, -0.30, BLACK),
    ] {
        m.skin(1, 56, mat, |u, t| {
            let z = 1.418 * t - 0.709;
            point(z, 1., (x + (y - x) * u) * ramp((0.78 - z.abs()) / 0.24)).with_y(a + (b - a) * u)
        });
    }
    // Flush oval latch. Project its return edges onto the curved shoulder.
    let latch = |t: f32, r: f32, d: f32| {
        let (a, b) = surface::sin_cos(t * TAU);
        let z = -0.309 + 0.097 * r * b;
        point(z, 0.156 + 0.043 * r * a, d)
    };
    for (a, x, b, y, mat) in [
        (1., 0.001, 0.91, 0.005, ALLOY),
        (0.91, 0.005, 0.68, 0.003, BLACK),
        (0.68, 0.003, 0.55, 0.011, METAL),
        (0.55, 0.011, 0.001, 0.012, SATIN),
    ] {
        m.skin(1, 36, mat, |u, t| {
            latch(t, a + (b - a) * u, x + (y - x) * u)
        });
    }
}

pub(super) fn mirror(m: &mut Model, s: f32, paint: Finish) {
    let base = v(0.851 * s, deck(0.54) + 0.021, 0.54);
    m.lathe(
        base,
        Y,
        24,
        &[
            (-0.052, 0.053, SEAL),
            (0.005, 0.049, CARBON),
            (0.024, 0.039, SATIN),
            (0.032, 0.008, BLACK),
        ],
    );
    m.skin(16, 8, CARBON, |u, t| {
        let (a, b) = surface::sin_cos(u * TAU);
        base + v(s * 0.147 * t, (0.979 - base.y) * t, -0.071 * t)
            + v(0., 0.019 * a, 0.032 * b) * (1.5 - t)
    });
    // Shared elliptical rim keeps the glass inside the lip.
    for (r0, z0, r1, z1, mat) in [
        (0.002, 0.088, 0.49, 0.074, paint),
        (0.49, 0.074, 0.83, 0.041, paint),
        (0.83, 0.041, 0.97, 0.015, paint),
        (0.97, 0.015, 1., -0.016, paint),
        (1., -0.016, 0.98, -0.042, CARBON),
        (0.98, -0.042, 0.91, -0.053, ALLOY),
        (0.91, -0.053, 0.84, -0.047, BLACK),
        (0.84, -0.047, 0.002, -0.052, METAL),
    ] {
        m.skin(1, 40, mat, |u, t| {
            let (a, b) = surface::sin_cos(t * TAU);
            let r = r0 + (r1 - r0) * u;
            v(
                s * (1.005 + 0.134 * b * r),
                0.998 + 0.057 * a * r,
                0.473 + z0 + (z1 - z0) * u + 0.036 * b * r,
            )
        });
    }
}
