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

// Each voice travels down the paper ribs in invitation order, starting
// on the same beat as its firework. No state to rebuild on a seek.
fn seam(g: &Game, distance: f32, resting: u32) -> (f32, u32) {
    if let Some((tick, _)) = g.answer {
        let elapsed = g.age(tick) - distance * 1.35;
        for (i, &guest) in g.invited.iter().enumerate() {
            let phase = elapsed - i as f32 * 0.34;
            if (0.0..0.33).contains(&phase) {
                let pulse = (phase * TAU / 0.66).sin();
                let channel = |shift: u32| {
                    let start = ((resting >> shift) & 255) as f32;
                    let goal = ((COLORS[guest] >> shift) & 255) as f32;
                    ((start + (goal - start) * pulse).round() as u32) << shift
                };
                return (pulse, channel(16) | channel(8) | channel(0));
            }
        }
    }
    (0., resting)
}

// Folded fan. The body sets the root edge at both ends. The outer
// spars follow the shoulder stroke with increasing delay and twist.
fn fin(m: &mut Paint, t: f32, side: f32, trim: u32) {
    let shoulder = surface(0.37, side * 1.92, t);
    let roots: [Vec3; 7] = std::array::from_fn(|i| {
        let u = i as f32 / 6.;
        surface(0.37 + 0.135 * u, side * (1.92 + 0.08 * u), t) - shoulder
    });
    let section = |s: f32| -> [Vec3; 7] {
        let stroke = 2. * t + 0.95 * (1. - s);
        let span = vec3(
            -2.0 * s - 4.0 * s * s,
            s * (-1.3 + 2.22 * stroke.sin()),
            6. * s * side,
        );
        std::array::from_fn(|i| {
            let u = i as f32 / 6.;
            let fold = if i % 2 == 0 { 0. } else { 0.31 };
            let bow = 4. * s * (1. - s);
            let pleat = vec3(-1.28 * u, fold + 0.65 * u * stroke.cos(), side * u * 0.89);
            shoulder + span + roots[i] * (1. - s) + bow * pleat
        })
    };
    let mut last = section(0.);
    for step in 1..=10 {
        let next = section(step as f32 / 10.);
        for i in 0..6 {
            let colour = [0x65dfdc, 0x2aacbf, 0x54cdd1, 0x2485ac, 0x318aa6, BLUE][i];
            if step == 10 {
                m.tri(last[i], next[i], last[i + 1], SEA | colour);
            } else {
                m.quad(last[i], next[i], next[i + 1], last[i + 1], SEA | colour);
            }
        }
        m.tube(last[0], next[0], 0.074, LIGHT | GOLD);
        m.tube(last[6], next[6], 0.038, LIGHT | trim);
        if (2..9).contains(&step) {
            m.tube(last[3], next[3], 0.034, LIGHT | MILK);
        }
        last = next;
    }
}

fn singer(m: &mut Paint, t: f32, g: &Game) {
    let trim = COLORS[g.invited[0]];
    let bands = 32;
    const STEPS: usize = 38;
    const GAP: usize = 6;
    let ribs: [_; STEPS.div_ceil(GAP)] =
        std::array::from_fn(|i| seam(g, (GAP * i + GAP / 2) as f32 / STEPS as f32, trim));
    for j in 0..bands {
        let a = j as f32 * TAU / bands as f32;
        let b = (j + 1) as f32 * TAU / bands as f32;
        let dip = (a + 0.5 * TAU / bands as f32).cos();
        for k in 0..STEPS {
            let u = k as f32 / STEPS as f32;
            let v = (k + 1) as f32 / STEPS as f32;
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
            if k % GAP == GAP / 2 && dip > -0.38 {
                let (pulse, colour) = ribs[k / GAP];
                m.tube(x, surface(u, b, t), 0.036 + 0.108 * pulse, LIGHT | colour);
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
        fin(m, t, side, trim);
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
    // The striped keeper's tower and its octagonal lantern gallery.
    m.cone(
        p + Vec3::Y * 0.61,
        p + Vec3::Y * 1.18,
        1.10,
        0.98,
        SEA | MILK,
        10,
    );
    m.cone(
        p + Vec3::Y * 2.13,
        p + Vec3::Y * 2.42,
        0.81,
        1.27,
        SEA | RED,
        10,
    );
    m.tube(p + Vec3::Y * 2.42, p + Vec3::Y * 2.66, 1.39, INK);
    let (_, colour) = seam(g, 0., GOLD);
    m.tube(p + Vec3::Y * 2.66, p + Vec3::Y * 4., 0.79, FIRE | colour);
    m.tube(p + Vec3::Y * 3.92, p + Vec3::Y * 4.04, 1.09, INK);
    for i in 0..8 {
        let post = |j: i32, h, r| {
            let (s, c) = (j as f32 * TAU / 8.).sin_cos();
            p + vec3(c * r, h, s * r)
        };
        m.tube(post(i, 2.64, 0.88), post(i, 3.99, 0.88), 0.065, INK);
        m.tube(post(i, 2.55, 1.29), post(i, 2.98, 1.29), 0.037, INK);
        m.tube(
            post(i, 2.98, 1.29),
            post(i + 1, 2.98, 1.29),
            0.032,
            SEA | GOLD,
        );
    }
    m.cone(
        p + Vec3::Y * 4.,
        p + Vec3::Y * 5.5,
        1.39,
        0.01,
        SEA | RED,
        10,
    );
    m.tube(p + Vec3::Y * 5., p + Vec3::Y * 6.93, 0.041, MILK);
    let edge = |s: f32, h: f32| {
        let phase = s * 5.3 - t * 6.;
        p + vec3(
            -2.1 * s,
            6.36 + s * (0.14 + 0.24 * phase.sin()) + h * (1. - s),
            0.48 * s * phase.cos(),
        )
    };
    for i in 0..5 {
        let a = i as f32 / 6.;
        let b = (i + 1) as f32 / 6.;
        m.quad(
            edge(a, 0.57),
            edge(a, -0.56),
            edge(b, -0.56),
            edge(b, 0.57),
            LIGHT | trim,
        );
    }
    m.tri(
        edge(5. / 6., 0.57),
        edge(5. / 6., -0.56),
        edge(1., 0.),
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
        |m| singer(m, a, g),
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
