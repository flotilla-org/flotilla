//! Offline only. Intersect the opaque triangles of each independently
//! moving rigid assembly. Glass is transparent to incident skylight.
use crate::{Mesh, Vertex};
use glam::Vec3;

struct Triangle {
    a: Vec3,
    u: Vec3,
    v: Vec3,
    color: Vec3,
}

struct Node {
    low: Vec3,
    high: Vec3,
    range: std::ops::Range<usize>,
    end: usize,
}

// Preorder, with a skip link so a ray needs no stack or allocations.
fn build(nodes: &mut Vec<Node>, faces: &mut [Triangle], start: usize) {
    let mut low = Vec3::splat(f32::INFINITY);
    let mut high = -low;
    for f in faces.iter() {
        low = low.min(f.a).min(f.a + f.u).min(f.a + f.v);
        high = high.max(f.a).max(f.a + f.u).max(f.a + f.v);
    }
    let id = nodes.len();
    nodes.push(Node {
        low,
        high,
        range: start..start,
        end: 0,
    });
    if faces.len() <= 6 {
        nodes[id].range.end += faces.len();
    } else {
        let axis = (high - low).max_position();
        let mid = faces.len() / 2;
        let key = |f: &Triangle| 3. * f.a[axis] + f.u[axis] + f.v[axis];
        faces.select_nth_unstable_by(mid, |a, b| key(a).total_cmp(&key(b)));
        let (a, b) = faces.split_at_mut(mid);
        build(nodes, a, start);
        build(nodes, b, start + mid);
    }
    nodes[id].end = nodes.len();
}

fn hit(nodes: &[Node], faces: &[Triangle], p: Vec3, dir: Vec3, radius: f32) -> (f32, Vec3) {
    let inv = dir.recip();
    let mut t = radius;
    let mut color = Vec3::ZERO;
    let mut i = 0;
    while i < nodes.len() {
        let node = &nodes[i];
        let a = (node.low - p) * inv;
        let b = (node.high - p) * inv;
        if a.min(b).max_element().max(0.) > a.max(b).min_element().min(t) {
            i = node.end;
            continue;
        }
        for f in &faces[node.range.clone()] {
            let h = dir.cross(f.v);
            let det = f.u.dot(h);
            if det.abs() < 1e-12 {
                continue;
            }
            let d = p - f.a;
            let u = d.dot(h) / det;
            if !(0.0..=1.).contains(&u) {
                continue;
            }
            let q = d.cross(f.u);
            let v = dir.dot(q) / det;
            if v < 0. || u + v > 1. {
                continue;
            }
            let distance = f.v.dot(q) / det;
            if distance > 0.0004 && distance < t {
                t = distance;
                color = f.color;
            }
        }
        i += 1;
    }
    let strength = (1. - t / radius).powi(2);
    (strength, color * strength)
}

fn pigment(v: &Vertex) -> Vec3 {
    if crate::deformation::Deformation::decode(v.position[3]).1 == 20. {
        let rgb = v.color[2] as u32;
        Vec3::new(
            (rgb & 255) as f32,
            ((rgb >> 8) & 255) as f32,
            (rgb >> 16) as f32,
        ) / 255.
    } else {
        Vec3::from_slice(&v.color).clamp(Vec3::ZERO, Vec3::ONE)
    }
}

fn sample(v: &Vertex, nodes: &[Node], faces: &[Triangle], dirs: &[Vec3], radius: f32) -> u16 {
    let n = Vec3::from_slice(&v.normal);
    let p = Vec3::from_slice(&v.position);
    // Procedural patch winding varies. Select the more exposed hemisphere
    // for the two-sided panel, with a cosine-weighted sphere quadrature.
    let mut sums = [(0., 0., Vec3::ZERO); 2];
    for &d in dirs {
        let cosine = n.dot(d);
        let w = cosine.abs();
        let (total, occlusion, bounce) = &mut sums[usize::from(cosine < 0.)];
        let (blocked, color) = hit(nodes, faces, p + n * (0.00035 * cosine.signum()), d, radius);
        *total += w;
        *occlusion += w * blocked;
        *bounce += color * w;
    }
    let [a, b] = sums.map(|(w, ao, rgb)| (ao / w.max(0.001), rgb / w.max(0.001)));
    let (occlusion, bounce) = if a.0 < b.0 { a } else { b };
    let pack = |f: f32| (f.sqrt() * 7.).round().min(7.) as u16;
    ((occlusion * 127.).round().min(127.) as u16) << 9
        | pack(bounce.x) << 6
        | pack(bounce.y) << 3
        | pack(bounce.z)
}

pub(super) fn trace(mesh: &crate::Geometry, radius: f32) -> Vec<u8> {
    let mut faces: Vec<_> = mesh
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|tri| {
            let [a, b, c] =
                [0, 1, 2].map(|j| Vec3::from_slice(&mesh.vertices[tri[j] as usize].position));
            Triangle {
                a,
                u: b - a,
                v: c - a,
                color: pigment(&mesh.vertices[tri[0] as usize]),
            }
        })
        .collect();
    let mut nodes = Vec::new();
    build(&mut nodes, &mut faces, 0);
    const RAYS: usize = 384;
    let dirs: Vec<_> = (0..RAYS)
        .map(|i| {
            let y = (i as f32 + 0.5) * (2. / RAYS as f32) - 1.;
            let r = (1. - y * y).sqrt();
            let (s, c) = crate::geometry::surface::sin_cos(2.3999631 * i as f32 + 0.34);
            Vec3::new(r * s, y, r * c)
        })
        .collect();
    let mut output = vec![0; mesh.vertices.len() * 2];
    let chunk = mesh
        .vertices
        .len()
        .div_ceil(std::thread::available_parallelism().unwrap().get());
    std::thread::scope(|scope| {
        for (src, dst) in mesh
            .vertices
            .chunks(chunk)
            .zip(output.chunks_mut(chunk * 2))
        {
            let (nodes, faces, dirs) = (&nodes, &faces, &dirs);
            scope.spawn(move || {
                for (v, pair) in src.iter().zip(dst.as_chunks_mut::<2>().0.iter_mut()) {
                    pair.copy_from_slice(&sample(v, nodes, faces, dirs, radius).to_le_bytes());
                }
            });
        }
    });
    output
}

/// Compare quantized channels separately. Subtracting the packed words
/// would count a single occlusion step as 512 blue steps.
pub(super) fn difference(stored: &[u8], traced: &[u8]) -> String {
    if stored.len() != traced.len() {
        return format!("{} bytes stored, {} traced", stored.len(), traced.len());
    }
    let decode = |pair: &[u8; 2]| {
        let x = u16::from_le_bytes(*pair);
        [x >> 9, (x >> 6) & 7, (x >> 3) & 7, x & 7]
    };
    let mut changed = 0;
    let mut total = [0u64; 4];
    let mut peak = [0u16; 4];
    let mut first = String::new();
    for (i, (a, b)) in stored
        .as_chunks::<2>()
        .0
        .iter()
        .zip(traced.as_chunks::<2>().0)
        .enumerate()
    {
        if a == b {
            continue;
        }
        let (a, b) = (decode(a), decode(b));
        if changed == 0 {
            first = format!("vertex {i} stored {a:?}, traced {b:?}");
        }
        changed += 1;
        for c in 0..4 {
            let delta = a[c].abs_diff(b[c]);
            total[c] += u64::from(delta);
            peak[c] = peak[c].max(delta);
        }
    }
    format!(
        "{changed}/{} vertices changed [occlusion, R, G, B], sum abs {total:?}, max abs {peak:?}, first {first}",
        stored.len() / 2
    )
}

#[test]
fn transfer_difference_separates_quantized_channels() {
    let stored = [0, 0, 0, 2, 0, 0];
    let traced = [0, 0, 64, 0, 19, 4];
    let report = difference(&stored, &traced);
    assert!(report.contains("2/3 vertices changed"));
    assert!(report.contains("sum abs [3, 1, 2, 3], max abs [2, 1, 2, 3]"));
    assert!(report.contains("vertex 1 stored [1, 0, 0, 0], traced [0, 1, 0, 0]"));
    assert_eq!(
        difference(&stored[..5], &traced),
        "5 bytes stored, 6 traced"
    );
}

#[test]
fn only_nearby_opaque_faces_occlude_and_return_their_colour() {
    let between = |distance: f32, color: Vec3, glass: bool| {
        let mut mesh = Mesh::default();
        mesh.vertex(Vec3::ZERO, Vec3::Y, Vec3::ONE, 0.4, 0., 0.);
        for y in [-distance, distance] {
            let a = mesh.geometry.vertices.len() as u32;
            for (x, z) in [(-1., -1.), (-1., 1.), (1., 1.), (1., -1.)] {
                mesh.vertex(Vec3::new(x, y, z), Vec3::Y, color, 0.4, 0., 0.);
            }
            let dst = if glass {
                &mut mesh.geometry.glazing
            } else {
                &mut mesh.geometry.indices
            };
            dst.extend([a, a + 1, a + 2, a, a + 2, a + 3]);
        }
        let raw = trace(&mesh.geometry, 0.5);
        u16::from_le_bytes([raw[0], raw[1]])
    };
    assert_eq!(between(0.8, Vec3::X, false), 0);
    assert_eq!(between(0.02, Vec3::X, true), 0);
    let red = between(0.02, Vec3::X, false);
    let green = between(0.02, Vec3::Y, false);
    assert!(red >> 9 > 100);
    assert_eq!(red >> 9, green >> 9);
    assert!(red & 448 > 0 && red & 63 == 0);
    assert!(green & 56 > 0 && green & 455 == 0);
}
