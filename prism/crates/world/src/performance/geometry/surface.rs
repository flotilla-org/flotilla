use super::*;
use std::f32::consts::TAU;
const X: Vec3 = Vec3::X;
const Y: Vec3 = Vec3::Y;
pub(super) const ALLOY: Finish = Finish(v(0.27, 0.32, 0.39), 0.26, 0.);
pub(super) const ICE: Finish = Finish(v(0.69, 0.87, 1.), 0.23, 0.1);

impl Model<'_> {
    // Each patch shares indexed vertices within a panel, keeping the crease
    // where two patches meet. Centre differences also work on closed rings.
    pub(super) fn skin(
        &mut self,
        nu: u32,
        nv: u32,
        finish: Finish,
        point: impl Fn(f32, f32) -> Vec3,
    ) {
        let Finish(color, r, e) = finish;
        let tag = if finish == METAL || finish == ALLOY {
            3.
        } else if finish == GLASS {
            21.
        } else if finish == ICE || color == CYAN || color == PINK || color == AMBER {
            20.
        } else {
            0.
        };
        for j in 0..=nv {
            let t = j as f32 / nv as f32;
            for i in 0..=nu {
                let u = i as f32 / nu as f32;
                let h = 0.002;
                let du = point((u + h).min(1.), t) - point((u - h).max(0.), t);
                let dv = point(u, (t + h).min(1.)) - point(u, (t - h).max(0.));
                let n = du.cross(dv).normalize();
                debug_assert!(n.is_finite());
                let p = point(u, t);
                // Paint needs panel coordinates even when a scaled or posed
                // copy is baked into the scene. RGB8 fits exactly in one
                // float and is unpacked before interpolation in projectWorld.
                let pigment = if tag == 20. {
                    let rgb = (color * 255.).round().as_uvec3();
                    let packed = rgb.x | (rgb.y << 8) | (rgb.z << 16);
                    v(p.x + 0.79 * p.y, p.z - 0.41 * p.y, packed as f32)
                } else {
                    color
                };
                let k = self.mesh.vertex(p, n, pigment, r, e, tag);
                if i > 0 && j > 0 {
                    let a = k - nu - 2;
                    self.mesh
                        .indices
                        .extend_from_slice(&[a, a + 1, k, a, k, k - 1]);
                }
            }
        }
    }
    pub(super) fn lathe(&mut self, p: Vec3, axis: Vec3, n: u32, profile: &[(f32, f32, Finish)]) {
        let radial = if axis == Y { X } else { Y };
        let side = axis.cross(radial);
        for pair in profile.windows(2) {
            let [(x, r, m), (x1, r1, _)] = [pair[0], pair[1]];
            self.skin(n, 1, m, |u, t| {
                let (s, c) = (TAU * u).sin_cos();
                p + axis * (x + t * (x1 - x)) + (c * radial + s * side) * (r + t * (r1 - r))
            });
        }
    }
    pub(super) fn blade(&mut self, a: Vec3, b: Vec3, half: Vec3, depth: Vec3, m: Finish) {
        let corners = [half + depth, depth - half, -half - depth, half - depth];
        self.loft(corners.map(|d| a + d), corners.map(|d| b + d), [m; 4]);
        self.face(corners.map(|d| a + d), m);
        self.face(corners.map(|d| b + d), m);
    }
}
