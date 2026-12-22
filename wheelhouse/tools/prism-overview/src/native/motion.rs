//! Retain the emitted hierarchy for one structural revision. Occurrence keys
//! survive reordering, dense indices are private to this revision.
use super::{HitBox, LensState};
use glam::Vec3;
use prism_world::{Articulation, Assembly, JointPose, Mesh};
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
    resident: Option<Box<Mesh>>,
    background: (usize, usize),
    coast: Option<Arc<Mesh>>,
    builds: u64,
}

impl Motion {
    pub fn enable_gpu(&mut self) {
        self.resident = Some(Box::default());
    }

    pub fn background(&mut self, mesh: &Mesh) {
        self.background = (mesh.vertices.len(), mesh.indices.len());
    }

    pub fn retain_coast(&mut self, coast: Arc<Mesh>) {
        if self.resident.is_some() {
            self.coast = Some(coast);
        }
    }

    pub fn submission(&self) -> Option<&Mesh> {
        self.resident.as_deref().filter(|m| !m.assemblies.is_empty())
    }

    pub fn log_work(&self) {
        if let Some(mesh) = self.submission() {
            let palette = mesh.assemblies.iter().map(|a| a.palette.len()).sum::<usize>();
            eprintln!("World resident={} palette_bytes={}", self.builds, palette * size_of::<JointPose>());
        }
    }

    pub fn reset(&mut self) {
        if let Some(out) = &mut self.resident {
            out.assemblies.clear();
        }
        self.coast = None;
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
        // Instanced roots still parent later nodes but own no vertex range.
        // An empty span would shadow a child starting at the same offset.
        if vertices.is_empty() {
            return;
        }
        let bind = self.rest.len();
        if self.resident.is_none() {
            self.rest.extend(mesh.vertices[vertices.clone()].iter().map(|v| Vec3::from_slice(&v.position)));
        }
        self.spans.push(Span { node: hit, vertices, start: bind, replaced: false });
    }

    pub fn replace(&mut self, mesh: &Mesh, range: &Range<usize>) {
        if self.resident.is_some() {
            return;
        }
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

    pub fn apply(
        &mut self,
        mesh: &mut Mesh,
        boxes: &Arc<[HitBox]>,
        pose: LensState,
        departure: Option<&[wheelhouse_core::overview::navigation::Contribution]>,
        content_changed: bool,
    ) -> (Arc<[HitBox]>, bool) {
        debug_assert_eq!(self.nodes.len(), boxes.len());
        if let Some(origin) = departure {
            for c in origin {
                self.path(boxes, pose.target, c.branch, c.weight * (1. - pose.blend));
            }
        } else {
            self.path(boxes, pose.target, pose.previous, 1. - pose.blend);
        }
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
        if let Some(out) = &mut self.resident {
            // Keep the initial frame and idle edits on the ordinary path.
            // The first actual displacement pays for compute. Keep the bind
            // mesh across return trips and the coast across foreground edits.
            let keep_coast = self.coast.is_some() && !out.assemblies.is_empty();
            if content_changed {
                out.assemblies.clear();
            }
            if (active || keep_coast) && out.assemblies.is_empty() {
                self.builds += 1;
                assemble(out, mesh, self.background, &self.spans, self.nodes.len(), self.coast.as_ref());
            }
            if content_changed || moved {
                if let Some((_, placement)) = out.assemblies.entries_mut().last() {
                    for (pose, node) in placement.palette.iter_mut().zip(&self.nodes) {
                        pose.transform[3] = node.offset.extend(1.).to_array();
                    }
                }
            }
        } else {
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

// The cast and its background each emit independent indexed triangles. Keep
// the backdrop fixed and assign the foreground to Prism's pose compute pass.
// Chart marks outside attachment spans belong to a final identity joint.
fn assemble(out: &mut Mesh, mesh: &Mesh, (vertices, indices): (usize, usize), spans: &[Span], count: usize, coast: Option<&Arc<Mesh>>) {
    if vertices == 0 {
        return;
    }
    out.assemblies.snapshot_from(&mesh.assemblies);
    let mut joints = vec![count as u32; vertices];
    for span in spans {
        joints[span.vertices.clone()].fill(span.node as u32);
    }
    let joint_count = count + 1;
    let mut source = Mesh::default();
    if let Some(coast) = coast {
        // Stable source identity lets Prism retain the terrain buffers across
        // foreground edits. Keep its draw before the articulated geometry.
        out.assemblies
            .mount("coast", Assembly { source: coast.clone(), translation: Vec3::ZERO, palette: Vec::new(), contacts: Default::default() })
            .expect("reserved coast name");
    } else {
        source.vertices.extend_from_slice(&mesh.vertices[vertices..]);
        source.indices.extend(mesh.indices[indices..].iter().map(|&i| i - vertices as u32));
    }
    source.articulation = Some(Arc::new(Articulation {
        vertices: mesh.vertices[..vertices].to_vec(),
        indices: mesh.indices[..indices].to_vec(),
        joints,
        joint_count,
        ..Default::default()
    }));
    let identity = JointPose { transform: glam::Mat4::IDENTITY.to_cols_array_2d(), lamp: -1., pulse: 0., scale: 1., observed: -1. };
    out.assemblies
        .mount(
            "overview",
            Assembly {
                source: Arc::new(source),
                translation: Vec3::ZERO,
                palette: vec![identity; joint_count],
                contacts: Default::default(),
            },
        )
        .expect("reserved overview name");
}
