//! Shared Scatter and terrain platforms. See SPATIAL-COMPOSITION.md.
use super::{HitBox, Tile};
use crate::{quad, slab};
use glam::{vec3 as v, Vec3};
use prism_world::Mesh;

const HULL: Vec3 = v(0.034, 0.064, 0.114);
const SILVER: Vec3 = v(0.48, 0.63, 0.76);
const MINT: Vec3 = v(0.025, 1., 0.63);
const AMBER: Vec3 = v(1., 0.42, 0.018);

fn tint(id: u64) -> Vec3 {
    let palette = [v(0.04, 0.74, 1.), v(0.52, 0.25, 1.), v(0.12, 0.34, 1.), v(0.06, 0.89, 0.81), v(0.94, 0.19, 0.62)];
    palette[(id % palette.len() as u64) as usize]
}

// A clockwise footprint seen from below. Each successive shoulder can
// change slope and finish independently without seams at the chamfers.
fn shell(mesh: &mut Mesh, p: Vec3, w: f32, d: f32, cut: f32, bands: &[(f32, f32, Vec3, f32)]) {
    let (x, z) = (w * 0.5, d * 0.5);
    let a = x - cut;
    let b = z - cut;
    let ring = [v(-x, 0., -b), v(-x, 0., b), v(-a, 0., z), v(a, 0., z), v(x, 0., b), v(x, 0., -b), v(a, 0., -z), v(-a, 0., -z)];
    let mut lower = ring.map(|r| p + r);
    for &(height, scale, color, light) in bands {
        let upper = ring.map(|r| p + r * scale + Vec3::Y * height);
        for i in 0..8 {
            let j = (i + 1) % 8;
            quad(mesh, [lower[i], lower[j], upper[j], upper[i]], color, light);
        }
        lower = upper;
    }
    let &(_, _, color, light) = bands.last().unwrap();
    let base = mesh.vertices.len() as u32;
    for point in lower {
        mesh.vertex(point, Vec3::Y, color, 0.52, light, 0.);
    }
    for i in 1..7 {
        mesh.indices.extend([base, base + i, base + i + 1]);
    }
}

// Centre an incomplete last row, keeping the same spacing as full rows.
fn cells(n: usize, w: f32, d: f32) -> impl Iterator<Item = (Vec3, f32, f32)> {
    let cols = (((n as f32 * w / d).sqrt().round() as usize).max(1)).min(n);
    let rows = n.div_ceil(cols);
    let (dx, dz) = (w / cols as f32, d / rows as f32);
    (0..n).map(move |i| {
        let row = i / cols;
        let across = cols.min(n - row * cols);
        let x = (i % cols) as f32 - (across - 1) as f32 * 0.5;
        let z = row as f32 - (rows - 1) as f32 * 0.5;
        (v(x * dx, 0., z * dz), dx, dz)
    })
}

fn bounds(p: Vec3, w: f32, d: f32, h: f32, group: u64, cluster: u64, item: u64) -> HitBox {
    let half = v(w, 0., d) * 0.5;
    HitBox { min: p - half, max: p + half + Vec3::Y * h, group, cluster, item }
}

fn beacon(mesh: &mut Mesh, p: Vec3, size: f32, tile: &Tile, hue: Vec3) -> f32 {
    let (signal, height, tip) = match tile.status {
        1 => (MINT, 1.48, 0.27),
        2 => (v(1., 0.037, 0.075), 1.21, 0.9),
        3 => (AMBER, 0.94, 0.68),
        _ => (hue.lerp(SILVER, 0.44), 0.68, 0.46),
    };
    let rim = if tile.current != 0 {
        Vec3::ONE
    } else if tile.attention != 0 {
        AMBER
    } else {
        signal
    };
    let h = size * height;
    shell(
        mesh,
        p,
        size,
        size,
        size * 0.29,
        &[
            (h * 0.16, 0.95, HULL, 0.),
            (h * 0.26, 0.84, rim, 1.2),
            (h * 0.74, 0.73, signal * 0.27 + HULL, 0.06),
            (h, tip, signal, if tile.status == 0 { 0.3 } else { 1.35 }),
        ],
    );
    h
}

pub(super) fn build(mesh: &mut Mesh, origin: Vec3, tiles: &[Tile], boxes: &mut Vec<HitBox>) {
    let Some(first) = tiles.first() else { return };
    let group = first.group;
    let hue = tint(group);
    let rail = if tiles.iter().any(|t| t.current != 0) { MINT } else { hue };
    shell(
        mesh,
        origin,
        1.64,
        1.19,
        0.14,
        &[(0.064, 1.08, HULL, 0.), (0.091, 1.08, rail, 1.2), (0.155, 1.09, HULL + 0.06 * hue, 0.), (0.19, 1.04, HULL + 0.13 * hue, 0.)],
    );
    for side in [-1., 1.] {
        for i in 0..3 {
            let p = origin + v(side * (0.46 + i as f32 * 0.082), 0.19, 0.56);
            slab(mesh, p, 0.052, 0.045, 0.014, rail, 1.3);
        }
    }
    boxes.push(bounds(origin, 1.79, 1.3, 0.204, group, 0, 0));

    let clusters = tiles.chunk_by(|a, b| a.cluster == b.cluster);
    let count = clusters.clone().count();
    for (members, (offset, w, d)) in clusters.zip(cells(count, 1.57, 1.03)) {
        let cluster = members[0].cluster;
        let color = tint(cluster);
        let p = origin + offset + Vec3::Y * 0.19;
        let (w, d) = (w * 0.94, d * 0.91);
        let h = 0.11f32.min(w.min(d) * 0.36);
        shell(mesh, p, w, d, w.min(d) * 0.12, &[(h * 0.7, 1., color, 0.61), (h, 0.94, HULL + 0.23 * color, 0.)]);
        let parent = boxes.len();
        boxes.push(bounds(p, w, d, h, group, cluster, 0));
        for (tile, (offset, width, depth)) in members.iter().zip(cells(members.len(), w * 0.85, d * 0.82)) {
            let center = p + offset + Vec3::Y * h;
            let size = width.min(depth).min(0.67) * 0.79;
            if tile.summary_count != 0 {
                // Keep closed stacks pickable as a single cluster.
                let levels = tile.summary_count.min(8);
                let signal = if tile.attention != 0 {
                    AMBER
                } else if tile.current != 0 {
                    MINT
                } else {
                    color
                };
                for k in 0..levels {
                    let bottom = center + Vec3::Y * (k as f32 * size * 0.13);
                    let s = size * (1. - 0.043 * k as f32);
                    shell(mesh, bottom, s, s, s * 0.2, &[(size * 0.045, 1., signal, 1.), (size * 0.13, 0.92, HULL + signal * 0.35, 0.)]);
                }
                boxes[parent].max.y = center.y + levels as f32 * size * 0.13;
            } else {
                let height = beacon(mesh, center, size, tile, color);
                boxes.push(bounds(center, size, size, height, group, cluster, tile.item));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::tests::ALLOCS;

    #[test]
    fn warmed_geometry_reuses_buffers() {
        let mut mesh = Mesh::default();
        let mut boxes = Vec::new();
        let mut tiles = [Tile::default(); 64];
        for (i, tile) in tiles.iter_mut().enumerate() {
            tile.group = 1;
            tile.cluster = 1 + i as u64 / 8;
            tile.item = 1 + i as u64;
        }
        build(&mut mesh, Vec3::ZERO, &tiles, &mut boxes);
        for changed in [false, true] {
            ALLOCS.set(0);
            for i in 0..64 {
                mesh.vertices.clear();
                mesh.indices.clear();
                boxes.clear();
                if changed {
                    tiles[i].status = (i % 3 + 1) as u32;
                }
                build(&mut mesh, Vec3::ZERO, &tiles, &mut boxes);
            }
            assert_eq!(ALLOCS.get(), 0);
        }
    }

    #[test]
    fn nested_picks_and_closed_stack() {
        let mut mesh = Mesh::default();
        let mut boxes = Vec::new();
        let p = v(-3., 2., 4.);
        let a = Tile { group: 9, cluster: 6, item: 12, status: 1, ..Tile::default() };
        let b = Tile { item: 19, status: 2, ..a };
        let c = Tile { cluster: 7, item: 0, summary_count: 8, ..a };
        build(&mut mesh, p, &[a, b, c], &mut boxes);
        assert_eq!(boxes.len(), 5);
        for (hit, (cluster, item)) in boxes.iter().zip([(0, 0), (6, 0), (6, 12), (6, 19), (7, 0)]) {
            assert_eq!((hit.group, hit.cluster, hit.item), (9, cluster, item));
            assert!(hit.min.cmplt(hit.max).all());
        }
        assert!(boxes[2].max.x < boxes[3].min.x || boxes[2].max.z < boxes[3].min.z);
        for vertex in &mesh.vertices {
            let q = Vec3::from_slice(&vertex.position);
            let local = q - p;
            assert!(local.abs().cmple(v(0.9, 1.1, 0.675)).all() && local.y >= 0.);
            assert!(Vec3::from_slice(&vertex.normal).is_normalized());
            let eps = Vec3::splat(0.00001);
            assert!(boxes.iter().any(|hit| q.cmpge(hit.min - eps).all() && q.cmple(hit.max + eps).all()));
        }
    }
}
