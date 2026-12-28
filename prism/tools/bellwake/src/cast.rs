use crate::{game::*, paint::*};
use glam::{vec3, Quat, Vec3};
use std::f32::consts::TAU;

// Everyone faces local +Z. The sailor sits facing the bow (-Z).
fn animal(m: &mut Paint, i: usize, t: f32, wave: f32) {
    let fur = [0xed6432, MILK, 0x6bc069, INK][i];
    let blink = if (t * 0.33 + i as f32 * 0.47).fract() < 0.045 {
        0.1
    } else {
        1.
    };
    let coat = [0x265264, 0xe54940, 0x224481, GOLD][i];
    m.oval(vec3(0., 0.46, 0.), vec3(0.43, 0.48, 0.39), coat, 12);
    m.oval(
        vec3(0., 0.8, 0.),
        vec3(0.44, 0.135, 0.42),
        if i == 3 { RED } else { COLORS[i] },
        12,
    );
    for s in [-1., 1.] {
        let reach = if s > 0. { wave } else { 0. };
        let v = vec3(s * (0.4 + 0.28 * reach), 0.37 + 0.78 * reach, 0.16);
        m.tube(vec3(s * 0.2, 0.64, 0.), v, 0.14, coat);
        m.ball(v, 0.152, fur);
        m.oval(vec3(0.24 * s, 0.1, 0.2), vec3(0.18, 0.11, 0.23), INK, 8);
    }
    m.at(
        vec3(0., 1.17, 0.),
        Quat::from_rotation_z(0.065 * (t * 3.).sin() + wave * 0.09),
        1.,
        |m| {
            m.oval(Vec3::ZERO, vec3(0.58, 0.47, 0.49), fur, 16);
            for s in [-1., 1.] {
                let mut eye = vec3(s * 0.235, 0.02, 0.456);
                match i {
                    1 => m.at(
                        vec3(0.24 * s, 0.62, 0.),
                        Quat::from_rotation_z(-s * (0.22 + 0.16 * wave)),
                        1.,
                        |m| {
                            m.oval(Vec3::ZERO, vec3(0.16, 0.51, 0.18), fur, 10);
                            m.oval(Vec3::Z * 0.08, vec3(0.102, 0.38, 0.13), 0xff9179, 10);
                        },
                    ),
                    2 => {
                        m.ball(vec3(s * 0.32, 0.27, 0.17), 0.28, fur);
                        m.ball(vec3(s * 0.32, 0.31, 0.26), 0.205, MILK);
                        eye = vec3(s * 0.32, 0.32, 0.44);
                    }
                    _ => {
                        m.cone(
                            vec3(s * 0.3, 0.21, 0.),
                            vec3(s * 0.46, 0.73, 0.),
                            0.26,
                            0.03,
                            fur,
                            6,
                        );
                        m.tri(
                            vec3(s * 0.18, 0.33, 0.22),
                            vec3(s * 0.44, 0.63, 0.058),
                            vec3(s * 0.5, 0.3, 0.16),
                            0xe06b69,
                        );
                    }
                }
                if i == 0 {
                    m.oval(
                        vec3(s * 0.24, -0.16, 0.32),
                        vec3(0.31, 0.17, 0.14),
                        MILK,
                        10,
                    );
                }
                m.oval(
                    eye,
                    vec3(0.062, 0.097 * blink, 0.057),
                    if i == 3 { GOLD } else { INK },
                    10,
                );
                m.ball(
                    eye + vec3(-0.018, 0.037 * blink, 0.041),
                    0.019 * blink,
                    MILK | LIGHT,
                );
                m.oval(
                    vec3(s * 0.354, -0.107, 0.38),
                    vec3(0.084, 0.038, 0.042),
                    0xff6b56,
                    8,
                );
            }
            if i == 2 {
                m.oval(
                    vec3(0., -0.084, 0.478),
                    vec3(0.22, 0.047 + 0.065 * wave, 0.028),
                    INK,
                    10,
                );
            } else {
                m.ball(
                    vec3(0., -0.095, 0.48),
                    0.058,
                    if i == 3 { 0xff9490 } else { INK },
                );
            }
            if i == 3 {
                m.oval(Vec3::Y * 0.38, vec3(0.31, 0.091, 0.32), RED, 12);
                m.ball(Vec3::Y * 0.48, 0.058, GOLD);
            }
        },
    );
}
fn skiff(m: &mut Paint, g: &Game) {
    let t = g.time();
    let speed = g.velocity.length();
    let heel = 0.062 * (3.6 * t).sin() - g.turn * speed * 0.014;
    let rise = 0.11 + 0.06 * (3. * t).sin() + g.height;
    let pitch = 0.03 * (5. * t).sin() + 0.026 * g.lift + 0.1 * (-7. * g.landed).exp();
    let start = m.vertices.len();
    m.at(
        point(g.pos, rise),
        Quat::from_rotation_y(-g.yaw) * Quat::from_rotation_z(heel) * Quat::from_rotation_x(pitch),
        1.,
        |m| {
            // Two folded gunwales and a contrasting lining.
            for s in [-1., 1.] {
                let stern = vec3(0., 0.87, 1.5);
                let bow = vec3(0., 0.99, -1.96);
                let a = vec3(0.73 * s, 0.31, 0.44);
                let b = vec3(0.73 * s, 0.31, -0.49);
                let keel = vec3(0., -0.42, -0.08);
                for (u, v) in [(bow, b), (b, a), (a, stern)] {
                    m.tri(u, v, keel, if u == b { 0xff9940 } else { MILK });
                    m.quad(u, v, v.lerp(keel, 0.108), u.lerp(keel, 0.108), RED);
                    m.tube(u, v, 0.026, 0xffb349);
                }
                m.tri(stern, a, vec3(0., 0.16, 0.13), 0xffc786);
                m.tri(bow, b, vec3(0., 0.12, -0.29), 0xffd579);
                let hand = vec3(s * 0.49, 0.69, 0.01);
                let end = vec3(
                    s * 1.43,
                    0.12 + 0.35 * g.stroke.cos(),
                    0.85 * g.stroke.sin(),
                );
                m.tube(hand, end, 0.037, WOOD);
                m.cone(end.lerp(hand, 0.23), end, 0.085, 0.136, RED, 6);
                m.tube(end, end.lerp(hand, 0.04), 0.14, MILK);
            }
            m.at(
                vec3(0., 0.28, 0.),
                Quat::from_rotation_y(std::f32::consts::PI + 0.26 * g.turn)
                    * Quat::from_rotation_x(0.088 * g.stroke.sin()),
                0.94,
                |m| animal(m, 3, t, 0.),
            );
            let mut prev = vec3(-0.36, 1.03, 0.);
            for j in 1..=16 {
                let u = j as f32 / 16.;
                let next = vec3(
                    -0.36 - u * 0.43 + (0.7 * g.turn + 0.19 * (10. * u - 7. * t).sin()) * u,
                    1.01 + u * (0.19 * (10. * u - t * 9.).cos() + speed * 0.02 - 0.33),
                    u * (0.94 + 0.053 * speed),
                );
                let w = vec3(0.08, 0.19, 0.);
                m.quad(
                    prev,
                    next,
                    next + w,
                    prev + w,
                    if j == 13 { MILK } else { RED },
                );
                prev = next;
            }
            m.tube(vec3(0., 0.89, -1.86), vec3(0., 1.42, -1.86), 0.028, INK);
            m.ball(vec3(0., 1.42, -1.86), 0.132, LIGHT | GOLD);
            if g.height > 0. {
                let open = (g.height * 1.6).min(1.);
                for s in [-1., 1.] {
                    let root = vec3(0.59 * s, 0.28, 0.);
                    let tip =
                        root + vec3(s * 2.1 * open, open * (0.42 + (t * 7.).sin() * 0.19), -0.64);
                    for j in 0..6 {
                        let u = j as f32 / 6.;
                        let a = root.lerp(tip, u);
                        let b = root.lerp(tip, u + 1. / 6.);
                        let tail = vec3(s * 0.18, 0.15, 1.58) * (1. - u) * open;
                        m.tri(a, b, a + tail, MILK);
                        m.tri(
                            b,
                            b + tail * 0.75,
                            a + tail,
                            if j % 2 == 0 { GOLD } else { 0xff7950 },
                        );
                    }
                }
            }
        },
    );
    for v in &mut m.vertices[start..] {
        if v[3] >> 24 == 0 {
            v[3] |= HERO;
        }
    }
}
fn ripples(m: &mut Paint, g: &Game) {
    let t = g.time();
    let mut last: [Option<Vec3>; 2] = [None, None];
    for (i, &(p, h, yaw)) in g.history.iter().take(68).enumerate() {
        let u = i as f32 / 68.;
        let forward = dir(yaw);
        let side = forward.perp();
        for (j, s) in [-1., 1.].into_iter().enumerate() {
            let a = point(p + side * s * (0.58 + 3.1 * u) - forward * 0.27, 0.032);
            if h < 0.32 {
                let w = point(side * s * (0.33 - u * 0.3), 0.);
                if let Some(b) = last[j] {
                    if b.distance(a) > 0.06 && (u < 0.46 || i % 5 != 0) {
                        m.quad(b, a, a + w, b + w, FOAM | 0xc8fffa);
                        let q = a + w * 2.15;
                        m.tri(q, q + w * 0.51, b + w * 2.22, FOAM | MILK);
                    }
                }
                last[j] = Some(a);
            } else {
                last[j] = None;
            }
        }
    }
    for k in 0..64 {
        let r = rand(k * 117 + 4);
        let u = (t * 1.85 + r).fract();
        if let Some(&(p, h, yaw)) = g.history.get((20. * u) as usize) {
            if h > 0.36 {
                continue;
            }
            let s = if k % 2 == 0 { 1. } else { -1. };
            let size = (1. - u) * 0.056 * g.velocity.length().min(13.) / 13.;
            if size < 0.003 {
                continue;
            }
            let v = p + dir(yaw).perp() * s * (0.69 + u * 1.12);
            m.ball(
                point(v, 0.02 + u * (1. - u) * rand(k) * 2.42),
                size,
                FOAM | MILK,
            );
        }
    }
    if let Some((tick, p, bearing)) = g.echo {
        let age = g.age(tick);
        if age < 2.4 && g.song.is_none() && g.near().is_none() {
            // A bell on open water rouses a shoal. Its arc stays where you rang.
            for j in 0..12 {
                let phase = (age - j as f32 * 0.105) / 1.15;
                if !(0.0..1.).contains(&phase) {
                    continue;
                }
                let arc = (phase - 0.5) * 2.;
                let d = dir(bearing);
                let v = p + d * (8. + rand(j) * 8.) + d.perp() * (arc * 6.2 + 2.3 * rand(j));
                let h = 1.9 + rand(j + 23) * 2.7;
                let q = Quat::from_rotation_y(-bearing)
                    * Quat::from_rotation_z((-arc * h * 2.).atan2(6.2));
                m.at(point(v, (1. - arc * arc) * h - 0.38), q, 1., |m| {
                    let col = if j % 2 == 0 { 0xf66032 } else { 0xffb335 };
                    m.oval(Vec3::ZERO, vec3(0.68, 0.25, 0.2), col, 10);
                    m.oval(vec3(0.12, 0., 0.), vec3(0.16, 0.26, 0.21), MILK, 8);
                    m.ball(vec3(0.44, 0.08, 0.12), 0.061, INK);
                    m.tri(
                        vec3(-0.5, 0., 0.),
                        vec3(-0.92, 0.33, 0.),
                        vec3(-0.92, -0.3, 0.),
                        col,
                    );
                });
            }
        }
        if age < 1.25 {
            for k in 0..96 {
                let a = dir(k as f32 * TAU / 96.);
                let b = dir((k + 1) as f32 * TAU / 96.);
                let r = 0.5 + age * 10.;
                let d = r + 0.21 * (1.25 - age);
                m.quad(
                    point(p + a * r, 0.08),
                    point(p + b * r, 0.08),
                    point(p + b * d, 0.08),
                    point(p + a * d, 0.08),
                    LIGHT | GOLD,
                );
            }
        }
    }
}
pub fn moving(m: &mut Paint, g: &Game) {
    m.vertices.clear();
    let t = g.time();
    crate::village::mill(m, t);
    for i in 0..22 {
        let a = i as f32 * 0.075 + 0.072 * t;
        let p = point(
            dir(a) * (67. + rand(i) * 18.),
            9. + rand(i + 33) * 13. + (a * 9.).sin() * 3.,
        );
        let flap = (t * 4.6 + i as f32 * 2.6).sin();
        m.at(p, Quat::from_rotation_y(-a - TAU / 4.), 1., |m| {
            m.oval(Vec3::ZERO, vec3(0.1, 0.12, 0.42), MILK, 6);
            for s in [-1., 1.] {
                let joint = vec3(s * 0.57, 0.095 + 0.32 * flap, 0.);
                let tip = vec3(s * 1.18, flap * 0.64, 0.29);
                m.tri(vec3(0., 0., -0.22), joint, Vec3::Z * 0.28, MILK);
                m.tri(joint, tip, Vec3::Z * 0.28, INK);
            }
        });
    }
    skiff(m, g);
    crate::whale::parade(m, g);
    ripples(m, g);
    for i in 0..4 {
        let center = PORTS[i];
        let p = pier(i);
        let near = g.pos.distance(p) < 21.;
        let on = g.invited.contains(&i) || i == HOME && g.invited.len() == 3;
        let c = COLORS[i];
        let turn = Quat::from_rotation_y((-center.x).atan2(-center.y));
        m.at(point(p, 0.14 + 0.05 * (t * 3.).sin()), turn, 1., |m| {
            m.oval(Vec3::ZERO, vec3(2.16, 0.28, 1.74), WOOD, 12);
            for k in -3..4 {
                m.block(
                    vec3(k as f32 * 0.5, 0.22, 0.),
                    vec3(0.48, 0.16, 3.1 - 0.15 * (k * k) as f32),
                    0xc07140,
                );
            }
            let wave = if near { 1. + 0.16 * (9. * t).sin() } else { 0. };
            if i == HOME {
                m.cone(Vec3::Y * 0.32, Vec3::Y * 2., 1.11, 0.41, GOLD, 16);
                m.tube(Vec3::Y * 0.39, Vec3::Y * 0.54, 1.19, INK);
                m.ball(Vec3::Y * 2.24, 0.41, LIGHT | GOLD);
            } else {
                let d = g.pos - p;
                let facing = if near {
                    Quat::from_rotation_y(d.x.atan2(d.y)) * turn.inverse()
                } else {
                    Quat::IDENTITY
                };
                m.at(vec3(0., 0.28, -0.22), facing, 1.65, |m| {
                    animal(m, i, t, wave)
                });
            }
            m.tube(vec3(-1.55, 0., 0.), vec3(-1.55, 3., 0.), 0.066, INK);
            m.oval(vec3(-1.55, 3., 0.), vec3(0.31, 0.48, 0.31), LIGHT | c, 10);
            if on {
                m.star(vec3(-1.55, 3.71, 0.), 0.36, LIGHT | MILK);
            }
        });
    }
    for (i, &(x, z, h)) in NOTES.iter().enumerate() {
        if g.notes & (1 << i) != 0 {
            continue;
        }
        let y = h + 0.16 * (t * 3.4 + i as f32).sin();
        m.at(
            vec3(x, y, z),
            Quat::from_rotation_y(-g.pan + 0.59 * (2. * t).sin()) * Quat::from_rotation_z(t * 0.62),
            1.,
            |m| {
                m.star(Vec3::ZERO, 0.83, LIGHT | 0xffac24);
                m.star(Vec3::Z * 0.11, 0.51, LIGHT | 0xfff8bc);
                for j in 0..24 {
                    let v = |k: f32| vec3((TAU * k / 24.).cos(), (TAU * k / 24.).sin(), 0.) * 0.98;
                    if j % 6 != 0 {
                        m.tube(v(j as f32), v((j + 1) as f32), 0.034, LIGHT | GOLD);
                    }
                }
            },
        );
        if h > 2. {
            for j in 0..4 {
                m.ball(vec3(x, 0.2 + j as f32 * 0.43, z), 0.052, LIGHT | MILK);
            }
        }
    }
    let companions = m.vertices.len();
    for (n, &i) in g.invited.iter().enumerate() {
        let (p, h, a) = g
            .history
            .get(12 + n * 10)
            .copied()
            .unwrap_or((g.pos, g.height, g.yaw));
        let v = t * 4. + n as f32 * 2.;
        let s = if n % 2 == 0 { 1. } else { -1. };
        // On the outside of a harbour the offset from an old wake sample
        // can put a lantern inside the rock. Let it skim the bank.
        let mut fish = p + dir(a).perp() * s * (1.95 + (n / 2) as f32 * 0.91 + v.sin() * 0.38);
        for island in PORTS {
            let offset = fish - island;
            if offset.length() < 12.15 {
                fish = island + offset.normalize_or_zero() * 12.15;
            }
        }
        let x = point(fish, h + 1.31 + v.cos() * 0.37);
        m.at(x, Quat::from_rotation_y(-a + 0.27 * v.sin()), 1., |m| {
            m.oval(Vec3::ZERO, vec3(0.22, 0.29, 0.45), LIGHT | COLORS[i], 10);
            m.tri(
                Vec3::Z * 0.29,
                vec3(0.04, 0.31, 0.78),
                vec3(-0.04, -0.31, 0.78),
                LIGHT | GOLD,
            );
            for side in [-1., 1.] {
                m.ball(vec3(side * 0.18, 0.04, -0.18), 0.057, INK);
            }
        });
    }
    for v in &mut m.vertices[companions..] {
        v[3] |= 0x80000000;
    }
    if g.answer.is_some() || g.notes == u16::MAX {
        for (i, &(p, h, a)) in g.history.iter().enumerate() {
            let u = i as f32 / 100.;
            let tail = point(p, h + 0.22);
            let b = dir(a).perp();
            let color = if g.notes == u16::MAX {
                GOLD
            } else {
                COLORS[g.invited[i / 5 % 3]]
            };
            for s in [-1., 1.] {
                let v = tail
                    + point(
                        b * (1.4 + u * 1.8) * s,
                        0.42 * (i as f32 * 0.41 + t * 4.).sin() + u,
                    );
                let size = 0.078 * (1. - u) * (p.distance(g.pos) * 0.45).min(1.);
                if size > 0.01 {
                    m.ball(v, size, LIGHT | color);
                }
            }
        }
    }
    if let Some((tick, p)) = g.sparkle {
        let age = g.age(tick);
        if age < 0.88 {
            for j in 0..26 {
                let v = point(
                    dir(j as f32 * 2.4) * (2. + rand(j) * 3.),
                    rand(j + 91) * 5. - age * 4.,
                );
                m.at(p + v * age, Quat::from_rotation_y(-g.pan), 1., |m| {
                    m.star(Vec3::ZERO, (0.9 - age) * 0.23, LIGHT | GOLD)
                });
            }
        }
    }
}
