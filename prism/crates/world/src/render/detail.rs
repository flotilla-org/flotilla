//! Build an alternate triangle list at upload. The vertex stream, skinning
//! palette and draw order stay unchanged.
use crate::Vertex;
use std::collections::HashMap;

fn compatible(a: &Vertex, b: &Vertex) -> bool {
    a.position[3] == b.position[3]
        && a.color == b.color
        && a.normal[3] == b.normal[3]
        && (0..3)
            .map(|i| (a.normal[i] - b.normal[i]).powi(2))
            .sum::<f32>()
            <= 0.04
}

/// Limit is the maximum rest-space displacement of any source point.
/// At zero only drop collapsed triangles. Group split normals at each
/// position so a collapse cannot leave one side of a seam behind.
pub(super) fn reduce_with_limit(
    vertices: &[Vertex],
    indices: &[u32],
    joints: Option<&[u32]>,
    limit: f32,
) -> Vec<u32> {
    let owner = |i: usize| joints.map_or(0, |j| j[i]);
    let mut output = Vec::with_capacity(indices.len());
    let mut remap: Vec<_> = (0..vertices.len() as u32).collect();
    if limit > 0. && limit.is_finite() {
        let mut groups = HashMap::with_capacity(vertices.len());
        let mut group = Vec::with_capacity(vertices.len());
        let mut next = Vec::with_capacity(vertices.len());
        for (i, v) in vertices.iter().enumerate() {
            let [x, y, z, _] = v.position;
            let key = (
                owner(i),
                [x, y, z].map(|n| if n == 0. { 0 } else { n.to_bits() }),
            );
            let first = *groups.entry(key).or_insert(i);
            group.push(first);
            let link = if first == i {
                i
            } else {
                std::mem::replace(&mut next[first], i)
            };
            next.push(link);
        }
        let next = &next;
        let seam = |start: usize| {
            std::iter::successors(Some(start), move |&i| (next[i] != start).then_some(next[i]))
        };
        let mut locked = vec![false; vertices.len()];
        for face in indices.as_chunks::<3>().0 {
            for k in 0..3 {
                let a = group[face[k] as usize];
                let b = group[face[(k + 1) % 3] as usize];
                if a == b || locked[a] || locked[b] || owner(a) != owner(b) {
                    continue;
                }
                let d2 = (0..3)
                    .map(|i| (vertices[a].position[i] - vertices[b].position[i]).powi(2))
                    .sum::<f32>();
                if d2 > limit * limit {
                    continue;
                }
                let target = |i: usize| seam(b).find(|&j| compatible(&vertices[i], &vertices[j]));
                if seam(a).all(|i| target(i).is_some()) {
                    for i in seam(a) {
                        remap[i] = target(i).unwrap() as u32;
                    }
                    locked[a] = true;
                    locked[b] = true;
                }
            }
        }
    }
    for face in indices.as_chunks::<3>().0 {
        let [a, b, c] = [0, 1, 2].map(|i| remap[face[i] as usize]);
        let same = |i: u32, j: u32| {
            i == j
                || (owner(i as usize) == owner(j as usize)
                    && vertices[i as usize].position[..3] == vertices[j as usize].position[..3])
        };
        if !same(a, b) && !same(b, c) && !same(c, a) {
            output.extend([a, b, c]);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex(x: f32, y: f32) -> Vertex {
        Vertex {
            position: [x, y, 0., 10.],
            normal: [0., 0., 1., 0.5],
            color: [1.; 4],
        }
    }

    #[test]
    fn coincident_controls_can_separate() {
        let v = [vertex(0., 0.), vertex(0., 0.), vertex(0., 1.)];
        let face = [0, 1, 2];
        for limit in [0., 0.001] {
            assert!(reduce_with_limit(&v, &face, None, limit).is_empty());
            assert_eq!(reduce_with_limit(&v, &face, Some(&[0, 1, 0]), limit), face);
        }
    }

    #[test]
    fn split_materials_move_together_or_stay_put() {
        let mut v = [
            vertex(0., 0.),
            vertex(0.0009, 0.),
            vertex(0., 1.),
            vertex(0., 0.),
            vertex(0.0009, 0.),
            vertex(-1., 0.),
        ];
        v[3].color = [0.; 4];
        let faces = [0, 1, 2, 3, 2, 5];
        assert_eq!(reduce_with_limit(&v, &faces, None, 0.001), faces);
        v[4].color = [0.; 4];
        assert_eq!(reduce_with_limit(&v, &faces, None, 0.0008), faces);
        assert_eq!(reduce_with_limit(&v, &faces, None, 0.001), [4, 2, 5]);
    }

    #[test]
    fn a_chain_of_short_edges_cannot_accumulate_error() {
        let v = [
            vertex(0., 0.),
            vertex(0.0009, 0.),
            vertex(0.0018, 0.),
            vertex(0., 1.),
            vertex(-1., 0.),
        ];
        assert_eq!(
            reduce_with_limit(&v, &[0, 1, 3, 1, 2, 3, 0, 3, 4], None, 0.001),
            [1, 2, 3, 1, 3, 4]
        );
    }
}
