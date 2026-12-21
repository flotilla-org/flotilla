//! Retain the emitted hierarchy for one structural revision. Occurrence keys
//! survive reordering, dense indices are private to this revision.
use super::{HitBox, LensState};
use glam::Vec3;
use prism_world::Mesh;
use std::{ops::Range, sync::Arc};

struct Node {
    parent: Option<usize>,
    weight: f32,
    offset: Vec3,
    dirty: bool,
}

struct Span {
    node: usize,
    vertices: Range<usize>,
    start: usize,
    replaced: bool,
}

#[derive(Default)]
pub(super) struct Motion {
    nodes: Vec<Node>,
    spans: Vec<Span>,
    rest: Vec<Vec3>,
    displayed: Arc<[HitBox]>,
    spare: Vec<Arc<[HitBox]>>,
    pub updates: u64,
}

impl Motion {
    pub fn reset(&mut self) {
        self.nodes.clear();
        self.spans.clear();
        self.rest.clear();
        self.displayed = Arc::default();
        self.spare.clear();
    }

    // The cast emits each parent before any dependants. Caps and closed
    // stacks can share a pick target with previously emitted geometry.
    pub fn attach(&mut self, hit: usize, parent: Option<usize>, mesh: &Mesh, start: usize) {
        if hit == self.nodes.len() {
            debug_assert!(parent.is_none_or(|p| p < hit));
            self.nodes.push(Node { parent, weight: 0., offset: Vec3::ZERO, dirty: false });
        }
        let vertices = start..mesh.vertices.len();
        let bind = self.rest.len();
        self.rest.extend(mesh.vertices[vertices.clone()].iter().map(|v| Vec3::from_slice(&v.position)));
        self.spans.push(Span { node: hit, vertices, start: bind, replaced: false });
    }

    pub fn replace(&mut self, mesh: &Mesh, range: &Range<usize>) {
        let i = self.spans.partition_point(|s| s.vertices.start < range.start);
        let span = &mut self.spans[i];
        debug_assert_eq!(&span.vertices, range);
        for (p, v) in self.rest[span.start..].iter_mut().zip(&mesh.vertices[range.clone()]) {
            *p = Vec3::from_slice(&v.position);
        }
        span.replaced = true;
    }

    fn path(&mut self, boxes: &[HitBox], group: u64, branch: u64, amount: f32) {
        if branch == 0 || amount == 0. {
            return;
        }
        let Some(mut i) = boxes.iter().position(|b| b.group == group && b.cluster == branch && b.item == 0) else { return };
        while let Some(parent) = self.nodes[i].parent {
            self.nodes[i].weight += amount;
            i = parent;
        }
    }

    pub fn apply(&mut self, mesh: &mut Mesh, boxes: &Arc<[HitBox]>, pose: LensState, content_changed: bool) -> (Arc<[HitBox]>, bool) {
        debug_assert_eq!(self.nodes.len(), boxes.len());
        self.path(boxes, pose.target, pose.previous, 1. - pose.blend);
        self.path(boxes, pose.target, pose.branch, pose.blend);
        let mut moved = false;
        let mut active = false;
        for (i, b) in boxes.iter().enumerate() {
            let inherited = self.nodes[i].parent.map_or(Vec3::ZERO, |p| self.nodes[p].offset);
            let node = &mut self.nodes[i];
            let span = b.max - b.min;
            let offset = inherited + b.rotation * Vec3::Y * (0.24 * span.x.min(span.z) * node.weight);
            node.weight = 0.;
            node.dirty = offset != node.offset;
            node.offset = offset;
            moved |= node.dirty;
            active |= offset != Vec3::ZERO;
        }
        for span in &mut self.spans {
            let node = &self.nodes[span.node];
            if !node.dirty && !span.replaced {
                continue;
            }
            span.replaced = false;
            for (v, p) in mesh.vertices[span.vertices.clone()].iter_mut().zip(&self.rest[span.start..]) {
                v.position[..3].copy_from_slice(&(*p + node.offset).to_array());
            }
        }
        self.updates += u64::from(moved);
        if !active {
            return (boxes.clone(), moved);
        }
        if moved || content_changed {
            // Keep already submitted picks immutable while the worker advances.
            if Arc::get_mut(&mut self.displayed).is_none() || self.displayed.len() != boxes.len() {
                let next = self
                    .spare
                    .iter()
                    .position(|a| Arc::strong_count(a) == 1)
                    .map(|i| self.spare.swap_remove(i))
                    .unwrap_or_else(|| Arc::from(&boxes[..]));
                let old = std::mem::replace(&mut self.displayed, next);
                if !old.is_empty() && self.spare.len() < 4 {
                    self.spare.push(old);
                }
            }
            for ((dst, src), node) in Arc::get_mut(&mut self.displayed).unwrap().iter_mut().zip(boxes.iter()).zip(&self.nodes) {
                *dst = HitBox { min: src.min + node.offset, max: src.max + node.offset, ..*src };
            }
        }
        (self.displayed.clone(), moved)
    }
}
