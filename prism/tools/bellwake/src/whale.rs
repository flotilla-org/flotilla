//! A procession of paper lanterns, led by a much larger lantern.
//! The skin, throat pleats and seams all use the same swimming spine.
use crate::{game::*, paint::*};
use glam::{vec3, Quat, Vec3};
use std::f32::consts::TAU;

fn spine(u: f32, a: f32) -> Vec3 {
    vec3(
        11. - 26. * u,
        (5. * u - 2.5 * a).sin() * (0.78 + 2.6 * u * u),
        1.4 * (6. * u - a * 1.3).sin() * u,
    )
}
fn surface(u: f32, theta: f32, t: f32) -> Vec3 {
    let v = 1. - u;
    let w = (1. - (1. - u * 2.).powi(2)).max(0.).sqrt() * (1.74 + 8. * v * v);
    let (s, c) = theta.sin_cos();
    spine(u, t) + vec3(0., w * c * 0.88, w * s)
}
const SEA: u32 = 0x08000000;
const BLUE: u32 = 0x174f82;
const BELLY: u32 = 0xffdd9e;

fn singer(m: &mut Paint, t: f32, trim: u32) {
    let bands = 32;
    let steps = 38;
    for j in 0..bands {
        let a = j as f32 * TAU / bands as f32;
        let b = (j + 1) as f32 * TAU / bands as f32;
        let dip = (a + 0.5 * TAU / bands as f32).cos();
        for k in 0..steps {
            let u = k as f32 / steps as f32;
            let v = (k + 1) as f32 / steps as f32;
            let x = surface(u, a, t);
            let y = surface(v, a, t);
            let col = if dip < -0.38 && u < 0.81 {
                if j % 2 == 0 {
                    BELLY
                } else {
                    0xf2b276
                }
            } else if dip < -0.23 {
                0x3dc4c9
            } else if dip > 0.66 {
                0x243b77
            } else {
                BLUE
            };
            m.quad(x, y, surface(v, b, t), surface(u, b, t), SEA | col);
            if (j == 10 || j == 22) && k < 23 {
                m.tube(x, y, 0.081, LIGHT | GOLD);
            }
            if k % 6 == 3 && dip > -0.38 {
                m.tube(x, surface(u, b, t), 0.036, LIGHT | trim);
            }
        }
    }
    for side in [-1., 1.] {
        let eye = surface(0.22, side * 1.61, t);
        m.ball(eye, 0.61, LIGHT | 0xffb949);
        m.ball(eye + Vec3::Z * side * 0.18, 0.53, INK);
        m.ball(eye + vec3(0.11, 0.18, 0.62 * side), 0.14, LIGHT | MILK);
        for i in 0..56 {
            let u = 0.12 + 0.72 * rand(i + 90);
            let a = side * (0.34 + 1.05 * rand(i + 243));
            let p = surface(u, a, t);
            if i % 5 == 0 {
                m.at(p, Quat::from_rotation_x(side * (1.57 - a.abs())), 1., |m| {
                    m.star(Vec3::ZERO, 0.39, LIGHT | MILK)
                });
            } else {
                m.ball(p, 0.056 + 0.08 * rand(i + 33), LIGHT | GOLD);
            }
        }
        // Hinged pectoral fins, swept towards the tail.
        let shoulder = surface(0.37, side * 1.92, t);
        let tip = shoulder + vec3(-6., -1.3 + 2.22 * (2. * t).sin(), side * 6.);
        let wrist = shoulder + vec3(-1.1, -0.72, side * 3.6);
        let back = shoulder + vec3(-4.9, 0.4, side * 1.4);
        m.quad(shoulder, wrist, tip, back, SEA | 0x3395b0);
        m.tri(shoulder, back, shoulder - Vec3::X * 4., SEA | BLUE);
        m.tube(shoulder, wrist, 0.08, LIGHT | trim);
        m.tube(wrist, tip, 0.068, LIGHT | GOLD);
        // Twin flukes.
        let root = spine(0.91, t);
        let tail = spine(1., t);
        let joint = tail + vec3(0., 0.9, 3.55 * side);
        let far = tail + vec3(-3.8, 1.45, 6.25 * side);
        let end = tail + vec3(-1.6, -0.44, 0.18 * side);
        m.tri(joint, root, tail, SEA | 0x51c5cc);
        m.tri(joint, tail, end, SEA | BLUE);
        m.tri(joint, end, far, SEA | 0x3ba4c4);
        m.tube(far, joint, 0.088, LIGHT | trim);
        m.tube(joint, root, 0.088, LIGHT | GOLD);
        for i in 0..21 {
            let u = i as f32 * 0.38;
            let p = far + vec3(-u, -0.24 * u + 0.39 * (u - t * 4.).sin(), side * u * 0.26);
            m.ball(p, 0.13 - 0.011 * u, LIGHT | trim);
        }
    }
    // The lighthouse the whale carries on her back.
    let p = surface(0.34, 0., t);
    m.cone(
        p - Vec3::Y * 0.3,
        p + Vec3::Y * 2.4,
        1.27,
        0.72,
        SEA | 0xf78444,
        10,
    );
    m.tube(p + Vec3::Y * 2.42, p + Vec3::Y * 2.66, 1.39, INK);
    m.tube(p + Vec3::Y * 2.67, p + Vec3::Y * 4., 0.83, FIRE | GOLD);
    m.cone(
        p + Vec3::Y * 4.,
        p + Vec3::Y * 5.5,
        1.39,
        0.01,
        SEA | RED,
        10,
    );
    m.tube(p + Vec3::Y * 5., p + Vec3::Y * 6.93, 0.041, MILK);
    m.tri(
        p + Vec3::Y * 6.93,
        p + Vec3::Y * 5.8,
        p + vec3(-2.1, 6.5, 0.),
        LIGHT | trim,
    );
}

pub fn parade(m: &mut Paint, g: &Game) {
    let a = g.finale();
    if a < 0. {
        return;
    }
    let (p, yaw) = g.whale();
    if let Some((tick, from)) = g.answer {
        for (index, &i) in g.invited.iter().enumerate() {
            let age = g.age(tick) - index as f32 * 0.34;
            if !(0.0..2.8).contains(&age) {
                continue;
            }
            let center = from + vec3((index as f32 - 1.) * 12., 4., -6.);
            for j in 0..88 {
                let angle = TAU * j as f32 / 88.;
                let v = vec3(angle.cos(), angle.sin(), rand(j * 4) - 0.5) * (5. + rand(j) * 8.);
                let spark = |t: f32| center + v * (1. - (-2.3 * t).exp()) - Vec3::Y * t * t * 2.6;
                let size = 0.127 * (1. - age / 2.8);
                m.tube(
                    spark(age),
                    spark((age - 0.12).max(0.)),
                    size,
                    FIRE | COLORS[i],
                );
            }
        }
    }
    m.at(
        p,
        Quat::from_rotation_y(yaw) * Quat::from_rotation_z(0.13 * (1.5 * a).sin()),
        1.,
        |m| singer(m, a, COLORS[g.invited[0]]),
    );
    for j in 0..156 {
        let cycle = (a * 0.091 + rand(24 + j) * 0.94).fract();
        let at = point(
            dir(j as f32 * 2.4) * (12. + rand(j + 924) * 49.),
            cycle * 36. - 1.,
        );
        let size =
            (0.16 + rand(53 + j) * 0.39) * ((point(g.pos, g.height) - at).length() / 22.).min(1.);
        if size < 0.065 {
            continue;
        }
        let c = COLORS[g.invited[j as usize % 3]];
        m.oval(at, vec3(size, 1.45 * size, size), LIGHT | c, 6);
        m.ball(at - Vec3::Y * size, size * 0.59, FIRE | 0xffb347);
    }
}
