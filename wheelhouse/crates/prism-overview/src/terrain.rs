//! Island foundations for the native chart. See ../SPATIAL-COMPOSITION.md.
use glam::{vec3 as v, Vec3};
use prism_world::Mesh;
use std::{f32::consts::TAU, sync::Arc};

const STEP: f32 = 0.08;
const W: usize = 209;
const H: usize = 161;
const SEA: f32 = -0.29;

fn ramp(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

// Union before displacement keeps channels and headlands independent of tile order.
// Restrict work to the shelf around each base, even for hundreds of anchors.
fn shelf(dist: &mut [[f32; W]; H], anchor: Vec3) {
    let cx = anchor.x / STEP + (W / 2) as f32;
    let cz = anchor.z / STEP + (H / 2) as f32;
    let left = (cx - 40.) as usize;
    let right = ((cx + 41.) as usize).min(W);
    for (j, row) in dist.iter_mut().enumerate().take((cz + 38.) as usize).skip((cz - 37.) as usize) {
        let dz = ((j as f32 - cz).abs() * STEP - 0.55).max(0.);
        for (i, d) in row.iter_mut().enumerate().take(right).skip(left) {
            let dx = ((i as f32 - cx).abs() * STEP - 0.75).max(0.);
            *d = d.min(dx * dx + dz * dz);
        }
    }
}

fn sample(x: f32, z: f32, distance: f32) -> (f32, Vec3) {
    let swell = (3.1 * x + 1.4 * z).sin() * (4.3 * z - x).cos();
    let detail = (8. * x - 3. * z).cos() * (9. * z + 5. * x).sin();
    let fold = 0.16 * swell + 0.09 * detail + 0.045 * (16. * x + 11. * z).sin();
    let d = distance + fold * ramp(0.32, 0.76, distance);
    if d < 0.97 {
        // The diagonal of the rounded corner plus a grid cell stays on the level pad.
        let ridge = ramp(0.32, 0.55, distance) * (1. - ramp(0.55, 0.82, d));
        let y = (0.082 + 0.071 * detail - 0.047 * swell) * ridge + SEA * ramp(0.62, 0.97, d);
        let grass = v(0.039, 0.132, 0.103).lerp(v(0.22, 0.315, 0.131), ridge);
        let stone = v(0.16, 0.185, 0.158).lerp(v(0.48, 0.365, 0.196), ramp(0.78, 0.91, d));
        return (y, grass.lerp(stone, ramp(0.61, 0.75, d)) * (1. + 0.12 * detail));
    }
    // Opaque chart water avoids a second reflection pass. Trace the reef and
    // outer sounding with the same displacement as the beach.
    let deep = v(0.006, 0.029, 0.061);
    let shallows = v(0.013, 0.24, 0.24);
    let edge = 1. - ramp(0.97, 1.07, d);
    let sounding = 1. - ramp(0., 0.077, (d - 1.43).abs());
    let water = shallows.lerp(deep, ramp(0.97, 1.73, d)) + v(0.29, 0.43, 0.37) * edge + v(0.012, 0.061, 0.065) * sounding;
    let wave = (z * 24. + 1.5 * swell + x * 3.).sin();
    (SEA + 0.006 * wave, water * (1. + 0.05 * wave))
}

fn pine(mesh: &mut Mesh, base: Vec3, size: f32) {
    for (offset, radius, tint) in [(0., 0.30, 0.65), (0.34, 0.22, 1.)] {
        let start = mesh.geometry.vertices.len() as u32;
        let color = v(0.021, 0.143, 0.081) * tint;
        mesh.vertex(base + Vec3::Y * (offset + 0.71) * size, Vec3::Y, color * 1.6, 0.85, 0., 0.);
        for k in 0..5 {
            let (s, c) = (k as f32 * TAU / 5.).sin_cos();
            mesh.vertex(base + v(c * radius, offset, s * radius) * size, v(c, 0.36, s).normalize(), color, 0.85, 0., 0.);
            mesh.geometry.indices.extend([start, start + 1 + (k + 1) % 5, start + 1 + k]);
        }
    }
}

// One retained coast per window. Selection, membership and profile changes
// can replace every deck without moving the island foundations.
#[derive(Default)]
pub(super) struct Coast {
    anchors: Vec<Vec3>,
    mesh: Arc<Mesh>,
}
impl Coast {
    pub fn source(&self) -> Arc<Mesh> {
        self.mesh.clone()
    }

    pub fn update(&mut self, anchors: &[Vec3]) -> bool {
        let regenerate = self.mesh.geometry.vertices.is_empty() || self.anchors != anchors;
        if regenerate {
            self.anchors.clear();
            self.anchors.extend_from_slice(anchors);
            // A renderer may still own the previous coast during replacement.
            if Arc::get_mut(&mut self.mesh).is_none() {
                self.mesh = Arc::default();
            }
            let mesh = Arc::get_mut(&mut self.mesh).unwrap();
            mesh.geometry.vertices.clear();
            mesh.geometry.indices.clear();
            build(mesh, anchors);
        }
        regenerate
    }

    pub fn append(&mut self, out: &mut Mesh, anchors: &[Vec3]) -> bool {
        let regenerate = self.update(anchors);
        let base = out.geometry.vertices.len() as u32;
        out.geometry.vertices.extend_from_slice(&self.mesh.geometry.vertices);
        out.geometry.indices.extend(self.mesh.geometry.indices.iter().map(|&i| base + i));
        regenerate
    }
}

fn build(mesh: &mut Mesh, anchors: &[Vec3]) {
    let mut dist = [[4.; W]; H];
    for &anchor in anchors {
        shelf(&mut dist, anchor);
    }
    let first = mesh.geometry.vertices.len();
    mesh.geometry.vertices.reserve(W * H);
    mesh.geometry.indices.reserve(6 * (W - 1) * (H - 1));
    for (j, row) in dist.iter().enumerate() {
        for (i, &squared) in row.iter().enumerate() {
            let x = (i as f32 - (W / 2) as f32) * STEP;
            let z = (j as f32 - (H / 2) as f32) * STEP;
            let (mut y, mut color) = sample(x, z, squared.sqrt());
            let mut p = v(x, y, z);
            if i == 0 || j == 0 || i == W - 1 || j == H - 1 {
                // Stretch only deep water to the horizon.
                y = SEA;
                color = v(0.006, 0.029, 0.061);
                p = v(x * 8., y, z * 8.);
            }
            let k = mesh.vertex(p, Vec3::Y, color, if y < SEA + 0.01 { 0.42 } else { 0.86 }, 0., 0.);
            if i > 0 && j > 0 {
                let a = k - W as u32 - 1;
                mesh.geometry.indices.extend([a, k - 1, k, a, k, a + 1]);
            }
        }
    }
    for (j, row) in dist.iter().enumerate().take(H - 1).skip(1) {
        for (i, &squared) in row.iter().enumerate().take(W - 1).skip(1) {
            let k = first + j * W + i;
            let y = |n: usize| mesh.geometry.vertices[n].position[1];
            let n = v(y(k - 1) - y(k + 1), 2. * STEP, y(k - W) - y(k + W)).normalize();
            mesh.geometry.vertices[k].normal[..3].copy_from_slice(&n.to_array());
            let [x, y, z, _] = mesh.geometry.vertices[k].position;
            let seed = ((j * W + i) as u32).wrapping_mul(0x9e3779b9);
            if (0.19..0.42).contains(&squared) && y > 0.025 && (seed ^ seed.rotate_left(13)) < u32::MAX / 10 {
                pine(mesh, v(x, y - 0.025, z), 0.15 + 0.11 * (x * 13. + z * 8.).cos().abs());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_coast_matches_inline_generation_after_prefix_and_anchor_changes() {
        let mut cache = Coast::default();
        for (x, prefix, dirty) in [(0., 1, true), (0., 3, false), (2., 2, true)] {
            let mut a = Mesh::default();
            let mut b = Mesh::default();
            for _ in 0..prefix {
                pine(&mut a, Vec3::ZERO, 1.);
                pine(&mut b, Vec3::ZERO, 1.);
            }
            let anchors = [v(x, 0., 0.)];
            assert_eq!(cache.append(&mut a, &anchors), dirty);
            build(&mut b, &anchors);
            assert!(a == b);
        }
    }
    #[test]
    fn stable_coast_and_level_foundations() {
        let anchors = [v(-5., 0., -3.3), v(5., 0., 3.3), Vec3::ZERO, v(0.9, 0., 0.31)];
        let mut mesh = Mesh::default();
        build(&mut mesh, &anchors);
        let mut reversed = anchors;
        reversed.reverse();
        let mut other = Mesh::default();
        build(&mut other, &reversed);
        let buffers = (other.geometry.vertices.as_ptr(), other.geometry.indices.as_ptr());
        other.geometry.vertices.clear();
        other.geometry.indices.clear();
        build(&mut other, &reversed);
        assert_eq!(buffers, (other.geometry.vertices.as_ptr(), other.geometry.indices.as_ptr()));
        assert_eq!(mesh.geometry.vertices, other.geometry.vertices);
        assert_eq!(mesh.geometry.indices, other.geometry.indices);
        assert!(mesh.geometry.vertices.len() > W * H);
        let (triangles, trailing) = mesh.geometry.indices.as_chunks::<3>();
        assert!(trailing.is_empty());
        for t in triangles {
            let p = |i: usize| Vec3::from_slice(&mesh.geometry.vertices[t[i] as usize].position);
            assert!((p(1) - p(0)).cross(p(2) - p(0)).y > 0.);
        }
        for vertex in &mesh.geometry.vertices[..W * H] {
            let [x, y, z, _] = vertex.position;
            if anchors.iter().any(|a| (x - a.x).abs() <= 0.98 && (z - a.z).abs() <= 0.755) {
                assert_eq!(y, 0.);
            }
        }
    }
}
