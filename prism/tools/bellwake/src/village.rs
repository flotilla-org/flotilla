use crate::{game::*, paint::*};
use glam::{vec3, Quat, Vec3};
use std::f32::consts::TAU;
const EAVES: [u32; 5] = [0x19505d, 0x9c2739, 0x3d325a, 0x284568, 0x1c6b68];
const PLASTER: [u32; 5] = [0xffcd80, 0xf18a5b, 0xffedbd, 0xe66a4e, 0xffb24b];

pub fn shore() -> Paint {
    let mut m = Paint::default();
    for (i, &p) in PORTS.iter().enumerate() {
        m.at(
            point(p, 0.),
            Quat::from_rotation_y((-p.x).atan2(-p.y)),
            1.,
            |m| island(m, i),
        );
    }
    for i in 0..90 {
        let a = TAU * i as f32 / 90.;
        let d = point(dir(a), 0.);
        let r = rand(754 + i);
        let p = d * (145. + r * 90.);
        let gap = (d - vec3(-0.33, 0., -0.93)).length().min(1.);
        let h = 5. + rand(i) * rand(i + 23) * 50. * (0.22 + gap * 0.78);
        m.oval(p, vec3(21. + r * 14., h, 18.), HILL | 0x65548a, 10);
        if h > 26. {
            m.oval(
                p + vec3(3., h * 0.51, 2.),
                vec3(15., 0.72 * h, 13.),
                HILL | 0x87679b,
                7,
            );
        }
        // Put big banks of clouds above the looser ribbons on the horizon.
        if i % 3 == 0 && gap > 0.24 {
            let c = d * 285. + Vec3::Y * (10. + rand(i + 26) * 39.);
            let t = d.cross(Vec3::Y);
            for j in 0..9 {
                let x = j as f32 - 4.;
                let height = (5. - x.abs()) * (1. + rand(i * 33 + j) * 3.);
                m.oval(
                    c + t * x * 10. + Vec3::Y * (height * 0.55),
                    vec3(16., height, 14.),
                    CLOUD | 0xfff4ed,
                    10,
                );
            }
            m.oval(c - Vec3::Y * 2., vec3(56., 3.3, 51.), CLOUD | MILK, 10);
        }
    }
    for i in 0..112 {
        let p = point(dir(TAU * i as f32 / 112.) * (RIM + 2.), 0.);
        m.cone(p, p + Vec3::Y * 0.68, 0.42, 0.22, RED, 7);
        m.ball(p + Vec3::Y * 0.78, 0.18, LAMP | MILK);
    }
    m
}

fn house(m: &mut Paint, seed: usize, floors: usize) {
    let wall = PLASTER[seed % 5];
    let roof = EAVES[seed % 5];
    let h = floors as f32 * 2.4;
    m.block(vec3(0., h / 2., 0.), vec3(3.5, h, 3.), wall);
    for i in 0..floors {
        let y = 1.28 + i as f32 * 2.4;
        m.block(vec3(0., y - 1.15, 0.), vec3(3.68, 0.19, 3.16), WOOD);
        for j in 0..4 {
            m.at(
                Vec3::ZERO,
                Quat::from_rotation_y(j as f32 * TAU / 4.),
                1.,
                |m| {
                    let z = if j % 2 == 0 { 1.52 } else { 1.77 };
                    for x in [-0.74, 0.74] {
                        let v = vec3(x, y, z);
                        m.block(v, vec3(0.87, 1.3, 0.11), INK);
                        m.block(v + Vec3::Z * 0.07, vec3(0.64, 0.96, 0.04), LAMP | 0xffb750);
                        m.block(v + Vec3::Z * 0.12, vec3(0.07, 1., 0.06), WOOD);
                        m.block(v + vec3(0., 0.08, 0.13), vec3(0.7, 0.08, 0.05), WOOD);
                    }
                },
            );
        }
    }
    m.block(vec3(0., h, 0.), vec3(4.3, 0.28, 3.68), INK);
    for side in [-1., 1.] {
        let ridge = vec3(0., h + 1.84, 0.);
        let eave = vec3(2.23 * side, h, 0.);
        let z = Vec3::Z * 1.9;
        m.quad(eave - z, eave + z, ridge + z, ridge - z, roof);
        for j in 0..9 {
            let t = z * (j as f32 / 4. - 1.);
            m.tube(
                eave + t,
                ridge + t,
                0.05,
                if j % 8 == 0 { GOLD } else { roof },
            );
        }
        m.tri(
            ridge + z * side,
            vec3(-2.22, h, 0.) + z * side,
            vec3(2.22, h, 0.) + z * side,
            wall,
        );
        m.ball(vec3(0., h + 0.69, 1.89 * side), 0.38, INK);
        m.ball(vec3(0., h + 0.69, 1.99 * side), 0.29, LAMP | GOLD);
    }
    m.block(vec3(1.1, h + 1.4, -0.65), vec3(0.56, 1.65, 0.6), WOOD);
    m.block(vec3(1.1, h + 2.21, -0.65), vec3(0.67, 0.21, 0.71), INK);
}
fn tree(m: &mut Paint, p: Vec3, r: f32, i: u32) {
    let leaf = [0x297976, 0x156263, 0x90ab53, 0xe75135, 0xff9638][i as usize % 5];
    m.tube(p, p + Vec3::Y * r * 0.6, 0.15 * r, WOOD);
    for j in 1..4 {
        let x = point(dir(j as f32 * 2.1 + i as f32), 0.) * r;
        m.oval(
            p + x * 0.37 + Vec3::Y * r * (0.34 + j as f32 * 0.24),
            vec3(0.64, 0.72, 0.64) * r,
            leaf,
            8,
        );
    }
}
fn island(m: &mut Paint, i: usize) {
    m.cone(Vec3::NEG_Y, Vec3::Y * 1.5, 10.7, 9.7, 0x564058, 20);
    m.cone(Vec3::Y * 1.4, Vec3::Y * 1.72, 9.95, 9.86, 0x789342, 20);
    for j in 0..21 {
        let v = point(dir(j as f32 * TAU / 21.), 0.);
        let r = rand(j + 22 * i as u32);
        m.oval(
            v * 9.5,
            vec3(1.6, 1.2 + r, 1.6),
            if j % 2 == 0 { 0x493856 } else { 0x855257 },
            7,
        );
        if v.z < 0.92 {
            tree(m, v * 8.7 + Vec3::Y * 1.37, 1. + r * 2.5, j + i as u32);
        }
    }
    for j in 0..8 {
        let a = j as f32 * TAU / 8.;
        let p = point(dir(a) * 6.33, 1.72);
        if j == 4 {
            continue;
        }
        m.at(p, Quat::from_rotation_y(-a), 0.93, |m| {
            house(m, i * 7 + j, 1 + (j * 7 + i) % 3)
        });
    }
    // Each harbour has its own silhouette, including from behind.
    let h = [14., 18., 12., 16.][i];
    let accent = COLORS[i];
    m.cone(Vec3::Y, Vec3::Y * h, 3.45, 1.92, PLASTER[i], 12);
    for k in 1..=4 {
        let y = h * k as f32 / 4.;
        let w = 3.45 - 0.39 * k as f32;
        m.cone(
            Vec3::Y * (y - 1.),
            Vec3::Y * y,
            w + 0.4,
            w + 0.34,
            if i == 3 { RED } else { EAVES[i] },
            12,
        );
        m.cone(
            Vec3::Y * y,
            Vec3::Y * (y + 0.3),
            w + 0.55,
            w + 0.55,
            INK,
            12,
        );
        for j in 0..8 {
            let a = j as f32 * TAU / 8.;
            m.at(
                point(dir(a) * (w + 0.24), y - 1.85),
                Quat::from_rotation_y(-a),
                1.,
                |m| {
                    m.block(Vec3::ZERO, vec3(0.7, 1.28, 0.45), WOOD);
                    m.block(Vec3::NEG_Z * 0.25, vec3(0.46, 1., 0.08), LAMP | GOLD);
                },
            );
        }
    }
    m.cone(
        Vec3::Y * h,
        Vec3::Y * (h + 2.45),
        1.64,
        1.64,
        LAMP | accent,
        12,
    );
    for j in 0..8 {
        let p = point(dir(j as f32 * TAU / 8.) * 1.68, h);
        m.tube(p, p + Vec3::Y * 2.45, 0.115, INK);
    }
    m.cone(
        Vec3::Y * (h + 2.45),
        Vec3::Y * (h + [7., 9., 5., 5.][i]),
        2.94,
        0.16,
        EAVES[i],
        16,
    );
    m.ball(Vec3::Y * (h + [7., 9., 5., 5.][i]), 0.56, LIGHT | accent);
    for j in 0..7 {
        m.block(
            vec3(0., 1.62 - j as f32 * 0.18, 7.8 + j as f32 * 0.57),
            vec3(4.3, 0.4, 0.59),
            WOOD,
        );
    }
    for x in [-1., 1.] {
        let top = vec3(x * 3.77, 6.7, 10.2);
        m.tube(top, top - Vec3::Y * 7., 0.14, INK);
        m.ball(top, 0.27, GOLD);
        bunting(m, top, vec3(0., h + 1., 1.), accent);
    }
    bunting(m, vec3(-3.77, 6.65, 10.2), vec3(3.77, 6.65, 10.2), accent);
}
fn bunting(m: &mut Paint, a: Vec3, b: Vec3, color: u32) {
    let mut prev = a;
    for i in 1..=12 {
        let u = i as f32 / 12.;
        let p = a.lerp(b, u) - Vec3::Y * (u * (1. - u) * 5.);
        m.tube(p, prev, 0.025, INK);
        let mid = (p + prev) / 2.;
        if i % 3 == 1 {
            m.oval(
                mid - Vec3::Y * 0.33,
                vec3(0.21, 0.33, 0.21),
                LIGHT | 0xff9037,
                8,
            );
        } else {
            m.tri(
                prev,
                p,
                mid - Vec3::Y * 0.61,
                if i % 2 == 0 { color } else { MILK },
            );
        }
        prev = p;
    }
}
pub fn mill(m: &mut Paint, t: f32) {
    let p = PORTS[2];
    let h = 12.;
    m.at(
        point(p, 0.),
        Quat::from_rotation_y((-p.x).atan2(-p.y)),
        1.,
        |m| {
            for j in 0..4 {
                m.at(
                    vec3(0., h, 2.91),
                    Quat::from_rotation_z(j as f32 * TAU / 4. + 0.45 + t * 0.34),
                    1.,
                    |m| {
                        m.block(vec3(0., 3.6, 0.), vec3(0.19, 7.2, 0.23), WOOD);
                        for k in 0..6 {
                            m.block(
                                vec3(0.57, 2.3 + k as f32 * 0.86, 0.),
                                vec3(1.03, 0.82, 0.11),
                                if k == 5 { RED } else { MILK },
                            );
                        }
                    },
                );
            }
            m.ball(vec3(0., h, 3.07), 0.49, GOLD);
        },
    );
}
