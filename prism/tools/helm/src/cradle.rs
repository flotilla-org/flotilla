//! The fixed launch carries the panel on two bridges over the glazing.
//! Dimensions here are in hull units. The suspension trial supplies its own feet.
use super::*;

pub(super) fn fit(mesh: &mut Mesh, base: Mount) {
    static FRAME: std::sync::LazyLock<Mesh> = std::sync::LazyLock::new(|| {
        let mut mesh = Mesh::default();
        build(&mut mesh);
        mesh
    });
    mesh.place_rigid(&FRAME, base.at, base.axes);
}

fn build(mesh: &mut Mesh) {
    let alloy = vec3(0.41, 0.48, 0.54);
    let rubber = vec3(0.012, 0.015, 0.022);
    let post = vec3(0.041, 0.061, 0.087);

    let underside = -17. * MM;
    for z in [-0.138, 0.138] {
        for side in [-1., 1.] {
            let x = 0.396 * side;
            elbow(mesh, side, z, alloy);
            let mut piece = |p, half, c| block(mesh, p, half, 1., c, 0.);
            // Wide gaskets meet the sloping gunwales on both hull stations.
            piece(vec3(x, -0.401, z), vec3(0.041, 0.015, 0.054), rubber);
            piece(vec3(x, -0.38, z), vec3(0.036, 0.008, 0.05), alloy);
            piece(
                vec3(0.257 * side, -0.055, z),
                vec3(0.024, 0.018, 0.022),
                post,
            );
            piece(
                vec3(0.257 * side, underside - 0.007, z),
                vec3(0.027, 0.007, 0.027),
                rubber,
            );
            for offset in [-0.035, 0.035] {
                piece(vec3(x, -0.37, z + offset), vec3(0.008, 0.004, 0.007), post);
            }
        }
    }
}

// Tangent-continuous quarter bend between a vertical tube and its saddle.
// The ends are buried inside the flange and the clamp respectively.
fn elbow(mesh: &mut Mesh, side: f32, z: f32, alloy: Vec3) {
    const N: u32 = 12;
    const STEPS: u32 = 6;
    let angle = std::f32::consts::FRAC_PI_2;
    for i in 0..=STEPS + 2 {
        let t = i.saturating_sub(1).min(STEPS) as f32 / STEPS as f32;
        let (s, c) = (angle * t).sin_cos();
        let out = vec3(c * side, s, 0.);
        let center = match i {
            0 => vec3(0.396 * side, -0.38, z),
            i if i == STEPS + 2 => vec3(0.26 * side, -0.055, z),
            _ => vec3(0.341 * side, -0.11, z) + out * 0.055,
        };
        let start = mesh.geometry.vertices.len() as u32;
        for j in 0..N {
            let (a, b) = (std::f32::consts::TAU * j as f32 / N as f32).sin_cos();
            let n = b * out + Vec3::Z * (a * side);
            mesh.vertex(center + n * 0.015, n, alloy, 0.19, 0., 0.);
            if i > 0 {
                let p = start + j;
                let q = start + (j + 1) % N;
                mesh.geometry.indices.extend([p - N, p, q, q, q - N, p - N]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mirrored_tubes_face_out_and_saddles_stop_at_plate() {
        let mut mesh = Mesh::default();
        build(&mut mesh);
        for vertex in &mesh.geometry.vertices {
            assert!(vertex.position[1] <= -17. * MM + 1e-6);
        }
        for face in mesh.geometry.indices.chunks_exact(3) {
            let [a, b, c] = [face[0], face[1], face[2]]
                .map(|i| Vec3::from_slice(&mesh.geometry.vertices[i as usize].position));
            let normal = Vec3::from_slice(&mesh.geometry.vertices[face[0] as usize].normal);
            assert!((b - a).cross(c - a).dot(normal) > 0.);
        }
    }
}
