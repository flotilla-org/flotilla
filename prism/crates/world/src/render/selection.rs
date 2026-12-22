//! Keep original draw order, vertex IDs and pose compute. Only skip triangle
//! runs whose entire joint lies outside a common frustum plane.
use super::Bounds;
use crate::{Articulation, JointPose};
use glam::{Mat4, Vec3};
use std::ops::Range;
use wgpu::RenderPass;

pub(super) struct Selection {
    gap: u32,
    shared: Option<Bounds>,
    rest: Vec<Bounds>,
    posed: Vec<Bounds>,
    runs: Vec<(Option<u32>, u32)>,
}

impl Selection {
    pub(super) fn new(mesh: &Articulation) -> Self {
        let mut rest = vec![Self::empty(); mesh.joint_count];
        for (i, v) in mesh.vertices.iter().enumerate() {
            let b = &mut rest[mesh.joints[i] as usize];
            let p = Vec3::from_slice(&v.position);
            b.lo = b.lo.min(p);
            b.hi = b.hi.max(p);
            // pose.wgsl can fetch either the baked vertex above or a bound
            // catalogue vertex, depending on the device storage limit.
            if let Some(source) = &mesh.source {
                let raw = &source.geometry[mesh.source_vertices[i] as usize];
                let p = source.bind[raw.id as usize].transform_point3(raw.pos.into())
                    * source.scale
                    + source.origin;
                b.lo = b.lo.min(p);
                b.hi = b.hi.max(p);
            }
        }
        let mut runs: Vec<(Option<u32>, u32)> = Vec::new();
        for tri in mesh.indices.as_chunks::<3>().0 {
            let joint = mesh.joints[tri[0] as usize];
            let owner = tri
                .iter()
                .all(|&i| mesh.joints[i as usize] == joint)
                .then_some(joint);
            match runs.last_mut() {
                Some((prior, end)) if *prior == owner => *end += 3,
                _ => runs.push((owner, runs.last().map_or(3, |r| r.1 + 3))),
            }
        }
        Self {
            gap: 1024,
            shared: None,
            posed: rest.clone(),
            rest,
            runs,
        }
    }

    pub(super) fn coalesce(mut self) -> Self {
        self.gap = 8192;
        self
    }

    pub(super) fn shared(mut self) -> Self {
        self.shared = Some(Self::empty());
        self.coalesce()
    }

    fn empty() -> Bounds {
        Bounds {
            lo: Vec3::splat(f32::INFINITY),
            hi: Vec3::splat(f32::NEG_INFINITY),
        }
    }

    pub(super) fn prepare(&mut self, poses: &[JointPose]) -> Option<Bounds> {
        if let Some(b) = &mut self.shared {
            *b = Self::empty();
        }
        assert_eq!(self.rest.len(), poses.len());
        for ((out, b), pose) in self.posed.iter_mut().zip(&self.rest).zip(poses) {
            if !b.lo.is_finite() {
                continue;
            }
            let t = Mat4::from_cols_array_2d(&pose.transform);
            let center = t.transform_point3((b.lo + b.hi) * 0.5);
            let radius = t.abs().transform_vector3((b.hi - b.lo) * 0.5)
                + (center.abs() + Vec3::ONE) * 0.0001;
            out.lo = center - radius;
            out.hi = center + radius;
            if let Some(b) = &mut self.shared {
                b.lo = b.lo.min(out.lo);
                b.hi = b.hi.max(out.hi);
            }
        }
        self.shared
    }

    // A fully contained pose needs no per-run tests, even when joints repeat.
    // Keep the ordinary conservative culler for all intersecting boxes.
    fn contained(&self, offset: Vec3, clip: Mat4) -> bool {
        let Some(b) = self.shared else { return false };
        let lo = b.lo + offset;
        let hi = b.hi + offset;
        let center = ((lo + hi) * 0.5).extend(1.);
        let radius = (hi - lo) * 0.5;
        let [x, y, z, w] = [clip.row(0), clip.row(1), clip.row(2), clip.row(3)];
        [w + x, w - x, w + y, w - y, z, w - z]
            .into_iter()
            .all(|p| p.dot(center) - p.truncate().abs().dot(radius) >= 0.)
    }

    fn select(&self, offset: Vec3, clip: Mat4, mut emit: impl FnMut(Range<u32>)) -> u32 {
        if self.contained(offset, clip) {
            if let Some(&(_, end)) = self.runs.last() {
                emit(0..end);
                return end;
            }
        }
        let mut first = 0;
        let mut end = 0;
        let mut next = 0;
        let mut drawn = 0;
        for &(owner, limit) in &self.runs {
            let visible = owner.is_none_or(|i| {
                let b = self.posed[i as usize];
                !b.lo.is_finite()
                    || !b.hi.is_finite()
                    || b.visible(offset, Some(clip), super::WaterPass::Direct)
            });
            if visible {
                if first == end {
                    first = next;
                } else if next - end >= self.gap {
                    // Let the hardware clip small gaps rather than splitting a draw.
                    emit(first..end);
                    drawn += end - first;
                    first = next;
                }
                end = limit;
            }
            next = limit;
        }
        if first < end {
            emit(first..end);
            drawn += end - first;
        }
        drawn
    }

    pub(super) fn draw(
        &self,
        pass: &mut RenderPass<'_>,
        instances: Range<u32>,
        offset: Vec3,
        clip: Mat4,
    ) -> (u32, u32) {
        let mut calls = 0;
        let count = self.select(offset, clip, |indices| {
            calls += 1;
            pass.draw_indexed(indices, 0, instances.clone())
        });
        (count, calls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(x: f32) -> JointPose {
        JointPose {
            transform: Mat4::from_translation(Vec3::X * x).to_cols_array_2d(),
            lamp: -1.,
            pulse: 0.,
            scale: 1.,
            observed: -1.,
        }
    }

    fn mesh() -> Articulation {
        let mut mesh = Articulation {
            joint_count: 2,
            ..Default::default()
        };
        for i in 0..3 {
            for x in [0., 0.25, -0.25] {
                mesh.joints.push(i % 2);
                mesh.vertices.push(crate::Vertex {
                    position: [x, x.abs(), 0.5, 10.],
                    normal: [0., 1., 0., 0.],
                    color: [0.; 4],
                });
            }
            for _ in 0..350 {
                mesh.indices.extend(i * 3..i * 3 + 3);
            }
        }
        mesh
    }

    #[test]
    fn moving_joint_reenters_without_rebuilding_or_reordering() {
        let mut a = Selection::new(&mesh());
        let ranges = |a: &Selection, offset| {
            let mut actual = Vec::new();
            let count = a.select(offset, Mat4::IDENTITY, |r| actual.push(r));
            (count, actual)
        };
        a.prepare(&[pose(0.), pose(3.)]);
        assert_eq!(ranges(&a, Vec3::ZERO), (2100, vec![0..1050, 2100..3150]));
        assert_eq!(
            ranges(&a, Vec3::X * -3.),
            (1050, std::iter::once(1050..2100).collect())
        );
        assert_eq!(ranges(&a, Vec3::Z), (0, vec![]));
        a.prepare(&[pose(0.), pose(1.25)]);
        assert_eq!(
            ranges(&a, Vec3::ZERO),
            (3150, std::iter::once(0..3150).collect())
        );
    }

    #[test]
    fn shared_bounds_match_coalesced_through_motion_and_camera_cuts() {
        let mesh = mesh();
        let mut baseline = Selection::new(&mesh).coalesce();
        let mut shared = Selection::new(&mesh).shared();
        let ranges = |selection: &Selection, offset, lens| {
            let mut submitted = Vec::new();
            selection.select(offset, lens, |r| submitted.push(r));
            submitted
        };
        for tick in -40..=40 {
            let x = tick as f32 * 0.1;
            let poses = [pose(x), pose(-x)];
            baseline.prepare(&poses);
            let b = shared.prepare(&poses).unwrap();
            assert!(b.lo.x <= -x.abs() - 0.25 && b.hi.x >= x.abs() + 0.25);
            assert_eq!(shared.contained(Vec3::ZERO, Mat4::IDENTITY), x.abs() < 0.75);
            for shift in [-3., 0., 3.] {
                let offset = Vec3::X * shift;
                for lens in [Mat4::IDENTITY, Mat4::from_rotation_z(0.4)] {
                    assert_eq!(
                        ranges(&baseline, offset, lens),
                        ranges(&shared, offset, lens)
                    );
                }
            }
        }
    }

    #[test]
    fn mixed_owner_triangles_and_bound_source_survive() {
        let mut mesh = mesh();
        mesh.indices = vec![0, 1, 2, 3, 4, 5, 0, 3, 4];
        let mut geometry = prism_core::resident::Geometry::default();
        geometry.push(prism_core::resident::Vertex {
            pos: [1., 0., 0.5],
            normal: [0.; 3],
            base: [0.; 4],
            id: 0,
            print: 0,
        });
        mesh.source = Some(crate::PartSource {
            geometry,
            bind: vec![Mat4::from_translation(Vec3::X)],
            scale: Vec3::ONE,
            origin: Vec3::X,
        });
        mesh.source_vertices = vec![0; mesh.vertices.len()];
        let mut a = Selection::new(&mesh);
        a.prepare(&[pose(-3.), pose(-3.)]);
        assert_eq!(a.select(Vec3::ZERO, Mat4::IDENTITY, |_| {}), 9);
        a.prepare(&[pose(3.), pose(-7.)]);
        assert_eq!(
            a.select(Vec3::ZERO, Mat4::IDENTITY, |r| assert_eq!(r, 6..9)),
            3
        );
    }
}
