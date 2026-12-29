//! Local, seated figure. Wheel and seat determine the reach, the roof limits
//! the helmet, and the host owns the resulting static vertices.
use super::*;
use std::f32::consts::TAU;
use surface::sin_cos;

const CLOTH: Finish = Shading::Plain.finish(v(0.045, 0.064, 0.108), 0.84, 0.);
const BINDING: Finish = Shading::Plain.finish(v(0.011, 0.016, 0.023), 0.66, 0.);
const IVORY: Finish = Shading::Paint.finish(v(0.93, 0.86, 0.71), 0.24, 0.04);
const MIRROR: Finish = Shading::Metal { flat_faces: false }.finish(v(0.045, 0.097, 0.19), 0.12, 0.);

pub(super) struct Cockpit {
    pub seat: Vec3,
    pub helmet_top: f32,
    pub hub: Vec3,
    pub rim: f32,
}

fn pad(m: &mut Model, center: Vec3, radii: Vec3, finish: Finish) {
    m.skin(10, 6, finish, |u, t| {
        let (x, z) = sin_cos(u * TAU);
        let (y, r) = sin_cos((t - 0.5) * 3.12);
        center + radii * v(x * r, y, z * r)
    });
}

// A tapered cuff around the arm. The bend remains covered by the next panel.
fn sleeve(m: &mut Model, from: Vec3, to: Vec3, width: f32, end: f32, finish: Finish) {
    let axis = (to - from).normalize();
    let across = axis.cross(Vec3::X).normalize();
    let side = axis.cross(across);
    m.skin(10, 4, finish, |u, t| {
        let (s, c) = sin_cos(u * TAU);
        let fold = 1. + 0.055 * (t * 15. + 0.8 * c).sin();
        from.lerp(to, t) + (across * c + side * s) * (width + (end - width) * t) * fold
    });
}

fn helmet(m: &mut Model, p: Vec3, scale: f32, stripe: Finish) {
    let shell = |angle: f32, latitude: f32, offset: f32| {
        let (x, z) = sin_cos(angle);
        let (y, r) = sin_cos(latitude);
        let jaw = (-y).max(0.) * z.max(0.) * r;
        p + scale
            * v(
                x * (0.123 + offset) * r,
                y * 0.129,
                z * (0.136 + offset) * r + 0.05 * jaw,
            )
    };
    m.skin(28, 16, IVORY, |u, t| shell(u * TAU, (t - 0.5) * 3.135, 0.));
    // Swept racing stripe and gasket on the lower shell.
    for (low, high, material) in [
        (-0.75, -0.64, BINDING),
        (-0.59, -0.39, stripe),
        (0.53, 0.61, stripe),
    ] {
        m.skin(28, 2, material, |u, t| {
            let a = u * TAU;
            shell(a, low + t * (high - low) - 0.12 * a.cos(), 0.0018)
        });
    }
    // Convex mirrored shield, recessed behind a black seal and sun strip.
    for (width, low, high, offset, material) in [
        (1.39, -0.236, 0.46, 0.0026, BINDING),
        (1.29, -0.187, 0.39, 0.0044, MIRROR),
        (1.25, 0.30, 0.38, 0.0052, stripe),
    ] {
        m.skin(22, 5, material, |u, t| {
            let a = (2. * u - 1.) * width;
            shell(
                a,
                low + (high - low) * t + 0.14 * (1. - a.cos()) * (1. - t),
                offset,
            )
        });
    }
    for sign in [-1., 1.] {
        let pivot = p + v(0.113 * sign, 0.014, 0.032) * scale;
        let axis = Vec3::X * sign;
        m.lathe(
            pivot,
            axis,
            10,
            &[
                (0., 0.023 * scale, BINDING),
                (0.012 * scale, 0.023 * scale, MIRROR),
                (0.012 * scale, 0.015 * scale, METAL),
                (0.014 * scale, 0.012 * scale, METAL),
                (0.014 * scale, 0.001 * scale, BINDING),
            ],
        );
        for k in 0..3 {
            let a = sign * (0.07 + 0.099 * k as f32);
            m.skin(2, 2, BINDING, |u, t| {
                shell(a + 0.049 * u, -0.43 + 0.134 * t, 0.002)
            });
        }
    }
}

pub(super) fn seated(mesh: &mut Mesh, cockpit: Cockpit, accent: Vec3) {
    let Cockpit {
        seat,
        helmet_top,
        hub,
        rim,
    } = cockpit;
    let mut m = Model {
        mesh,
        origin: Vec3::ZERO,
        axes: Mat3::IDENTITY,
    };
    let scale = rim / 0.155;
    let stripe = Shading::Paint.finish(accent, 0.27, 0.26);
    let webbing = Shading::Plain.finish(accent * 0.78, 0.74, 0.05);
    let crown = v(seat.x, helmet_top - 0.129 * scale, seat.z - 0.038 * scale);
    let neck = crown - Vec3::Y * 0.128 * scale;
    let buckle = seat + v(0., 0.132, 0.102) * scale;
    let hip = seat + Vec3::Y * 0.063 * scale;
    let chest = neck - Vec3::Y * 0.055 * scale;
    pad(&mut m, hip, v(0.156, 0.075, 0.099) * scale, CLOTH);
    m.skin(16, 8, CLOTH, |u, t| {
        let (x, z) = sin_cos(u * TAU);
        let width = 0.151 + 0.029 * t - 0.064 * t.powi(8);
        hip.lerp(neck, t) + v(x * width, 0., z * 0.102) * scale
    });
    pad(&mut m, neck, v(0.108, 0.054, 0.083) * scale, BINDING);
    helmet(&mut m, crown, scale, stripe);
    for sign in [-1., 1.] {
        let shoulder = chest + Vec3::X * sign * 0.15 * scale;
        let grip = hub + Vec3::X * sign * rim;
        let elbow = hip + v(sign * 0.191, 0.104, 0.039) * scale;
        // Hand length scales with the wheel, not the seat-to-wheel distance.
        // The launch has a small wheel and a relatively long reach.
        let reach = (grip - elbow).normalize();
        let wrist = grip - reach * (0.066 * scale);
        pad(
            &mut m,
            hip + v(0.073 * sign, 0., 0.104) * scale,
            v(0.072, 0.066, 0.161) * scale,
            CLOTH,
        );
        pad(&mut m, shoulder, v(0.062, 0.066, 0.074) * scale, CLOTH);
        sleeve(&mut m, shoulder, elbow, 0.057 * scale, 0.047 * scale, CLOTH);
        pad(&mut m, elbow, Vec3::splat(0.047 * scale), BINDING);
        sleeve(&mut m, elbow, wrist, 0.047 * scale, 0.031 * scale, CLOTH);
        sleeve(
            &mut m,
            wrist.lerp(elbow, 0.22),
            wrist,
            0.04 * scale,
            0.037 * scale,
            webbing,
        );
        // The glove rolls over the cuff and tapers into the heel of the palm.
        // Keep both ends buried even at the valleys of the cloth folds.
        let across = reach.cross(Vec3::X).normalize();
        let side = reach.cross(across);
        let profile: [(f32, f32); 5] = [
            (-0.012, 0.030),
            (0.001, 0.041),
            (0.008, 0.041),
            (0.017, 0.034),
            (0.055, 0.029),
        ];
        m.skin(12, 4, BINDING, |u, t| {
            let (s, c) = sin_cos(u * TAU);
            let f = t * 4.;
            let i = (f as usize).min(3);
            let (x, r) = profile[i];
            let (next, end) = profile[i + 1];
            let length = x + (next - x) * (f - i as f32);
            let radius = r + (end - r) * (f - i as f32);
            wrist + (reach * length + (across * c + side * s) * radius) * scale
        });
        pad(&mut m, grip, v(0.036, 0.054, 0.037) * scale, BINDING);
        for finger in 0..4 {
            let y = finger as f32 * 0.019 - 0.0285;
            pad(
                &mut m,
                grip + v(0., y, 0.031 - 0.14 * y) * scale,
                v(0.028, 0.009, 0.014) * scale,
                webbing,
            );
        }
        pad(
            &mut m,
            grip + v(-sign * 0.022, 0.018, -0.017) * scale,
            v(0.015, 0.024, 0.021) * scale,
            BINDING,
        );
        let top = neck + v(sign * 0.098, 0., 0.067) * scale;
        let guide = chest + v(sign * 0.082, 0., 0.097) * scale;
        let latch = buckle + Vec3::X * sign * 0.023 * scale;
        for (a, b) in [(top, guide), (guide, latch)] {
            m.blade(
                a,
                b,
                Vec3::X * 0.024 * scale,
                Vec3::Z * 0.004 * scale,
                webbing,
            );
        }
        m.block(
            guide.lerp(latch, 0.29) + Vec3::Z * 0.006 * scale,
            v(0.055, 0.018, 0.009) * scale,
            METAL,
        );
    }
    m.block(buckle, v(0.062, 0.047, 0.021) * scale, METAL);
    m.block(
        buckle + Vec3::Z * 0.012 * scale,
        v(0.036, 0.022, 0.006) * scale,
        TAIL,
    );
}
