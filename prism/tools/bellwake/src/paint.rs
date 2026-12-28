//! A small set of folded and turned forms, shared by the village and its cast.
use glam::{vec3, Affine3A, Quat, Vec3};
use std::f32::consts::TAU;
pub const INK: u32 = 0x292039;
pub const RED: u32 = 0xee3b33;
pub const MILK: u32 = 0xffefc9;
pub const GOLD: u32 = 0xffb632;
pub const WOOD: u32 = 0x954434;
pub const LAMP: u32 = 0x01000000;
pub const LIGHT: u32 = 0x02000000;
pub const CLOUD: u32 = 0x03000000;
pub const FOAM: u32 = 0x04000000;
pub const HILL: u32 = 0x05000000;
pub const HERO: u32 = 0x06000000;
pub const FIRE: u32 = 0x07000000;

pub fn rand(n: u32) -> f32 {
    let n = (n ^ 0x8a5b_4c29).wrapping_mul(0x21f0aaad);
    let n = (n ^ (n >> 16)).wrapping_mul(0x735a2d97);
    (n ^ (n >> 15)) as f32 / u32::MAX as f32
}
#[derive(Default)]
pub struct Paint {
    pub vertices: Vec<[u32; 4]>,
    transform: Affine3A,
}
impl Paint {
    pub fn at(&mut self, p: Vec3, q: Quat, s: f32, draw: impl FnOnce(&mut Self)) {
        let old = self.transform;
        self.transform *= Affine3A::from_scale_rotation_translation(Vec3::splat(s), q, p);
        draw(self);
        self.transform = old;
    }
    pub fn tri(&mut self, a: Vec3, b: Vec3, c: Vec3, col: u32) {
        for v in [a, b, c] {
            let p = self.transform.transform_point3(v);
            self.vertices
                .push([p.x.to_bits(), p.y.to_bits(), p.z.to_bits(), col]);
        }
    }
    pub fn quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, col: u32) {
        self.tri(a, b, c, col);
        self.tri(c, d, a, col);
    }
    pub fn block(&mut self, p: Vec3, size: Vec3, col: u32) {
        let v = |id: u8| {
            p + size
                * vec3(
                    (id & 1) as f32 - 0.5,
                    ((id >> 1) & 1) as f32 - 0.5,
                    ((id >> 2) & 1) as f32 - 0.5,
                )
        };
        for [a, b, c, d] in [
            [0, 1, 3, 2],
            [4, 5, 7, 6],
            [0, 4, 5, 1],
            [2, 6, 7, 3],
            [0, 2, 6, 4],
            [1, 3, 7, 5],
        ] {
            self.quad(v(a), v(b), v(c), v(d), col);
        }
    }
    pub fn tube(&mut self, a: Vec3, b: Vec3, r: f32, col: u32) {
        self.cone(a, b, r, r, col, 6)
    }
    pub fn cone(&mut self, a: Vec3, b: Vec3, r: f32, end: f32, col: u32, n: usize) {
        let axis = (b - a).normalize_or_zero();
        if axis == Vec3::ZERO {
            return;
        }
        let x = axis.any_orthonormal_vector();
        let z = axis.cross(x);
        let mut old = x;
        for i in 1..=n {
            let (s, c) = (i as f32 * TAU / n as f32).sin_cos();
            let v = x * c + z * s;
            self.tri(a + old * r, b + v * end, a + v * r, col);
            self.tri(a, a + v * r, a + old * r, col);
            if end > 0. {
                self.tri(a + old * r, b + old * end, b + v * end, col);
                self.tri(b, b + old * end, b + v * end, col);
            }
            old = v;
        }
    }
    pub fn oval(&mut self, p: Vec3, r: Vec3, col: u32, n: usize) {
        let rows = n / 2;
        let mut prev = Vec3::NEG_Y;
        for i in 1..=rows {
            let a = std::f32::consts::PI * i as f32 / rows as f32;
            let cur = vec3(a.sin(), -a.cos(), a.sin());
            let mut d = vec3(1., 1., 0.);
            for k in 1..=n {
                let (s, c) = (TAU * k as f32 / n as f32).sin_cos();
                let e = vec3(c, 1., s);
                if i > 1 {
                    self.tri(p + r * d * prev, p + r * e * prev, p + r * d * cur, col);
                }
                if i < rows {
                    self.tri(p + r * d * cur, p + r * e * cur, p + r * e * prev, col);
                }
                d = e;
            }
            prev = cur;
        }
    }
    pub fn ball(&mut self, p: Vec3, r: f32, col: u32) {
        self.oval(p, Vec3::splat(r), col, 8)
    }
    pub fn star(&mut self, p: Vec3, r: f32, col: u32) {
        let corner = |i: f32| {
            let (s, c) = (TAU * i / 8.).sin_cos();
            p + vec3(s * 0.78, c, 0.) * r * if i as i32 % 2 == 0 { 1. } else { 0.31 }
        };
        for i in 0..8 {
            for z in [-0.17, 0.17] {
                self.tri(
                    corner(i as f32),
                    corner((i + 1) as f32),
                    p + Vec3::Z * r * z,
                    col,
                );
            }
        }
    }
}
