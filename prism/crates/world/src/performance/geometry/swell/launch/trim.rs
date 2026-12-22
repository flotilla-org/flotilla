//! Fittings follow the same fair curves as the laminate and glazing.
use super::*;

fn fastener(m: &mut Model, p: Vec3, axis: Vec3) {
    m.lathe(
        p,
        axis,
        12,
        &[
            (-0.004, 0.009, RUBBER),
            (0.001, 0.009, METAL),
            (0.004, 0.007, METAL),
            (0.004, 0.003, CARBON),
            (0.002, 0.0005, CARBON),
        ],
    );
}

pub(super) fn outfit(m: &mut Model, hull: &[[Vec3; 20]; 13], shell: impl Fn(f32, f32) -> Vec3) {
    let rail = |t: f32, j: usize| {
        let (i, f) = station(t, hull.len());
        fair(
            hull[i.saturating_sub(1)][j],
            hull[i][j],
            hull[i + 1][j],
            hull[(i + 2).min(12)][j],
            f,
        )
    };
    // Replaceable rubber rub rail with a polished insert, returning
    // towards the bow. Keep the widest station inside the camera box.
    for s in [-1., 1.] {
        let x = Vec3::X * s;
        let centre = |t: f32| rail(t, 3) * v(s, 1., 1.) + Vec3::Y * 0.014;
        for (lo, hi, finish) in [
            (-1.5, -0.48, RUBBER),
            (-0.48, 0.48, METAL),
            (0.48, 1.5, RUBBER),
        ] {
            m.skin(6, 144, finish, |u, t| {
                let (a, b) = ((lo + (hi - lo) * u) * s).sin_cos();
                centre(t) + x * (0.0028 * b) + Vec3::Y * (0.014 * a)
            });
        }
        // Access panels flanking the pilot. Curved perimeter, raised lip,
        // centre louvers and captive screws on the end tabs.
        let deck = |u: f32, t: f32| {
            let t = (5.4 + 1.37 * t) / 12.;
            rail(t, 8).lerp(rail(t, 7), u) * v(s, 1., 1.)
        };
        for (inset, y, finish) in [
            (0., 0.003, RUBBER),
            (0.07, 0.005, METAL),
            (0.11, 0.006, CARBON),
        ] {
            m.skin(3, 24, finish, |u, t| {
                let u = if s > 0. { 1. - u } else { u };
                deck(
                    inset + u * (1. - 2. * inset),
                    t * (1. - inset * 0.3) + inset * 0.15,
                ) + Vec3::Y * y
            });
        }
        for j in 0..8 {
            let t = 0.18 + 0.09 * j as f32;
            m.blade(
                deck(0.18, t) + Vec3::Y * 0.012,
                deck(0.82, t) + Vec3::Y * 0.012,
                v(0., 0.005, 0.009),
                v(0., 0.002, -0.001),
                METAL,
            );
        }
        for t in [0.09, 0.91] {
            fastener(m, deck(0.5, t) + Vec3::Y * 0.006, Vec3::Y);
        }
        for i in 0..10 {
            let t = (1.5 + i as f32 * 0.9) / 12.;
            let p = rail(t, 6).lerp(rail(t, 7), 0.46) * v(s, 1., 1.);
            fastener(m, p, v(s, 0.6, 0.).normalize());
        }
    }
    // Compression seals with a proud aluminium bead around each hoop.
    for i in [1., 3., 4., 7., 8., 12.] {
        let t = i / 13.;
        let hoop = |u: f32| shell(0.063 + u * 0.874, t);
        for (lo, hi, finish) in [
            (-1.7, -0.55, RUBBER),
            (-0.55, 0.55, METAL),
            (0.55, 1.7, RUBBER),
        ] {
            m.skin(6, 96, finish, |u, f| {
                let p = hoop(f);
                let normal = (p - v(0., 0.298, p.z)).normalize();
                let (a, b) = (lo + (hi - lo) * u).sin_cos();
                p + normal * (0.004 * b) - Vec3::Z * (0.008 * a)
            });
        }
    }
}
