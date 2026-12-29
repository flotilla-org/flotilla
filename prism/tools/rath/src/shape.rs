//! Plain solids as flat triangles: X, Y, Z and a colour word.
use glam::{vec3, Vec3};
use std::f32::consts::{PI, TAU};

pub const SOOT: u32 = 0x1b1720;
pub const CHALK: u32 = 0xf4ead2;
pub const SAFFRON: u32 = 0xf5a416;
pub const WOAD: u32 = 0x3f8fd8;
pub const STONE: u32 = 0x8d8578;
// The top byte of a colour word names a material the shader draws itself.
pub const MASONRY: u32 = 0x0200_0000;
pub const EARTH: u32 = 0x0300_0000;
pub const MAGMA: u32 = 0x0400_0000;
pub const IRON: u32 = 0x0529_2524;
pub const SIDES: [u32; 2] = [SAFFRON, WOAD];

#[derive(Default)]
pub struct Shape(pub Vec<[u32; 4]>);
impl Shape {
    pub fn tri(&mut self, a: Vec3, b: Vec3, c: Vec3, col: u32) {
        for p in [a, b, c] {
            self.0
                .push([p.x.to_bits(), p.y.to_bits(), p.z.to_bits(), col]);
        }
    }
    pub fn quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, col: u32) {
        self.tri(a, b, c, col);
        self.tri(c, d, a, col);
    }
    pub fn cone(&mut self, a: Vec3, b: Vec3, r: f32, end: f32, col: u32, n: usize) {
        let axis = (b - a).normalize_or_zero();
        if axis == Vec3::ZERO {
            return;
        }
        let x = axis.any_orthonormal_vector();
        let z = axis.cross(x);
        let at = |i: usize| {
            let (s, c) = (i as f32 * TAU / n as f32).sin_cos();
            x * c + z * s
        };
        for i in 0..n {
            let (u, v) = (at(i), at(i + 1));
            self.quad(a + u * r, b + u * end, b + v * end, a + v * r, col);
            self.tri(a, a + v * r, a + u * r, col);
            self.tri(b, b + u * end, b + v * end, col);
        }
    }
    pub fn oval(&mut self, p: Vec3, r: Vec3, col: u32, n: usize) {
        let rows = n / 2;
        let at = |i: usize, k: usize| {
            let a = PI * i as f32 / rows as f32;
            let (s, c) = (TAU * k as f32 / n as f32).sin_cos();
            p + r * vec3(a.sin() * c, -a.cos(), a.sin() * s)
        };
        for i in 0..rows {
            for k in 0..n {
                self.quad(at(i, k), at(i + 1, k), at(i + 1, k + 1), at(i, k + 1), col);
            }
        }
    }
    /// A flat or sloped band between two circles about Y.
    pub fn band(&mut self, c: Vec3, a: [f32; 2], b: [f32; 2], col: u32, n: usize) {
        let at = |[r, y]: [f32; 2], i: usize| {
            let (s, k) = (i as f32 * TAU / n as f32).sin_cos();
            c + vec3(r * s, y, r * k)
        };
        for i in 0..n {
            self.quad(at(a, i), at(b, i), at(b, i + 1), at(a, i + 1), col);
        }
    }
}
