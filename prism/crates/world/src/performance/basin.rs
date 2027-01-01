use super::{Ground, Mesh, Vec3};
use std::f32::consts::TAU;
// Continue the terrace beyond the mist so no rectangular cut edge is visible.
pub fn basin(m: &mut Mesh) {
    let glass = Vec3::new(0.065, 0.25, 0.29);
    let jade = Vec3::new(0.09, 0.42, 0.38);
    let brass = Vec3::new(0.66, 0.34, 0.1);
    let stone = Vec3::new(0.028, 0.046, 0.094);
    let light = Vec3::new(0.12, 0.85, 0.93);
    let ground = Ground::basin();
    for i in 0..=192 {
        let (x, z) = (i as f32 * TAU / 192.).sin_cos();
        let radial = Vec3::new(x, 0., z);
        let rings = [
            (0., jade, 0.1),
            (0.76, glass, 0.1),
            (0.8, jade, 0.25),
            (0.84, glass, 0.1),
            (1.56, glass, 0.1),
            (1.6, jade, 0.25),
            (1.64, glass, 0.1),
            (2.36, glass, 0.1),
            (2.4, jade, 0.25),
            (2.44, glass, 0.1),
            (3.16, glass, 0.1),
            (3.2, jade, 0.25),
            (3.24, glass, 0.1),
            (4., jade, 0.1),
            (4.7, glass, 0.1),
            (5.11, glass, 0.1),
            (5.14, light, 0.9),
            (5.18, glass, 0.1),
            (5.25, brass, 0.),
            (5.3, brass, 0.),
            (5.39, brass, 0.),
            (5.42, stone, 0.),
            (5.57, stone, 0.),
            (5.59, brass, 0.25),
            (5.61, stone, 0.),
            (6.27, stone, 0.),
            (6.3, glass, 0.25),
            (6.33, stone, 0.),
            (120., stone, 0.),
        ];
        let stride = rings.len() as u32;
        for (radius, color, emission) in rings {
            let normal = if radius > 4.7 && radius < 5.3 {
                (Vec3::Y - radial * (0.85 / 0.6)).normalize()
            } else {
                Vec3::Y
            };
            let k = m.vertex(
                radial * radius + Vec3::Y * ground.height(radius, 0.),
                normal,
                color,
                0.35,
                emission,
                0.,
            );
            if i > 0 && radius > 0. {
                m.geometry.indices.extend([k - stride - 1, k - stride, k]);
                if radius > rings[1].0 {
                    m.geometry.indices.extend([k - stride - 1, k, k - 1]);
                }
            }
        }
    }
}
