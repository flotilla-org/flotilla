//! Placement, camera and displayed hit map for SPATIAL-COMPOSITION.md.
use super::{cast, slab, terrain, view, Branch, Layer, Scene, Tile};
use glam::{vec3 as v, Vec2, Vec3};
use prism_world::{Camera, Mesh};
use std::{ffi::c_void, sync::Arc};

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct LensState {
    pub(super) mode: u32,
    yaw: f32,
    pitch: f32,
    zoom: f32,
    focus: f32,
    target: u64,
    branch: u64,
    previous: u64,
    blend: f32,
}
#[derive(Clone, Copy, Debug)]
pub(super) struct HitBox {
    // Bounds are in world axes before rotation around the bottom centre.
    pub rotation: glam::Quat,
    pub cap_radius: f32,
    pub min: Vec3,
    pub max: Vec3,
    pub group: u64,
    pub cluster: u64,
    pub item: u64,
}
impl HitBox {
    pub fn pivot(&self) -> Vec3 {
        let mut p = (self.min + self.max) * 0.5;
        p.y = self.min.y;
        p
    }
}
pub(super) struct Snapshot {
    source_revision: u64,
    pub mode: u32,
    pub camera: Camera,
    aspect: f32,
    boxes: Arc<[HitBox]>,
}
#[derive(Default)]
pub(super) struct Stage {
    mode: u32,
    sorted: Vec<Tile>,
    branches: Arc<[Branch]>,
    scratch: cast::Scratch,
    tiles: Vec<Tile>,
    boxes: Arc<[HitBox]>,
    anchors: Vec<Vec3>,
    groups: Vec<u64>,
}
impl Stage {
    pub fn reset(&mut self) {
        self.mode = 0;
    }
    pub fn draw(&mut self, mesh: &mut Mesh, s: &Scene) -> (Snapshot, bool) {
        let pose = s.pose;
        let tiles = &s.tiles[..s.len];
        let changed = self.mode != pose.mode || self.tiles != tiles || self.branches != s.branches;
        if changed {
            self.mode = pose.mode;
            self.branches = s.branches.clone();
            self.tiles.clear();
            self.tiles.extend_from_slice(tiles);
            self.sorted.clone_from(&self.tiles);
            self.sorted.sort_unstable_by_key(|t| (t.group, t.cluster, t.item));
            self.anchors.clear();
            self.groups.clear();
            mesh.vertices.clear();
            mesh.indices.clear();
            let mut boxes = Vec::with_capacity(tiles.len() * 3);
            let maxima = tiles.iter().fold(Vec3::splat(1.), |acc, t| acc.max(Vec3::from_array(t.axes)));
            for group in self.sorted.chunk_by(|a, b| a.group == b.group) {
                let t = group[0];
                let a = Vec3::from_array(t.axes).max(Vec3::ZERO) / maxima;
                let measured = v(4.8 - 9.6 * a.x, 2.55 * a.y, 2.8 - 5.6 * a.z);
                let p = if pose.mode == 2 {
                    berth(v(measured.x, 0., 2.8 - 5.6 * a.y), &self.anchors)
                } else {
                    let placed = berth(measured, &self.anchors);
                    marker(mesh, measured, placed);
                    placed
                };
                self.anchors.push(p);
                self.groups.push(t.group);
                cast::build(mesh, p, group, &mut boxes, &self.branches, &mut self.scratch);
            }
            if pose.mode == 2 {
                terrain::build(mesh, &self.anchors);
            } else {
                chart(mesh);
            }
            self.boxes = boxes.into();
        }
        let aspect = s.width as f32 / s.height as f32;
        let target = self.groups.iter().position(|&g| g == pose.target).map(|i| self.anchors[i] + Vec3::Y * 0.45);
        let shot = |branch| {
            let mut center = target.unwrap_or_default();
            let mut scale = 1.;
            if branch != 0 {
                if let Some(base) = self.boxes.iter().find(|b| b.group == pose.target && b.cluster == branch && b.item == 0) {
                    let span = base.max - base.min;
                    scale = (span.x / 1.8).max(span.z / 1.35).clamp(0.035, 1.);
                    center = base.pivot() + base.rotation * Vec3::Y * (span.y * 0.5 + scale * 0.38);
                }
            }
            let mut cam = view::camera(aspect, pose.yaw, pose.pitch, pose.zoom, if target.is_some() { pose.focus } else { 0. }, center);
            cam.eye = cam.target + (cam.eye - cam.target) * (1. + (scale - 1.) * pose.focus);
            cam
        };
        let mut camera = shot(pose.branch);
        if pose.blend < 1. && pose.previous != pose.branch {
            let from = shot(pose.previous);
            camera.eye = from.eye.lerp(camera.eye, pose.blend);
            camera.target = from.target.lerp(camera.target, pose.blend);
        }
        (Snapshot { source_revision: s.source_revision, mode: self.mode, camera, aspect, boxes: self.boxes.clone() }, changed)
    }
}

// Keep point measurements exact. Only displace the representation on overlap.
fn berth(goal: Vec3, taken: &[Vec3]) -> Vec3 {
    let clear = |q: Vec3| taken.iter().all(|p| (p.x - q.x).abs() > 2. || (p.z - q.z).abs() > 1.5);
    if clear(goal) {
        return goal;
    }
    let mut best = goal;
    let mut score = f32::MAX;
    for ix in -10..=10 {
        for iz in -6..=6 {
            let q = v(ix as f32 * 0.5, goal.y, iz as f32 * 0.5);
            let d = q.distance_squared(goal);
            if d < score && clear(q) {
                best = q;
                score = d;
            }
        }
    }
    best
}
fn chart(m: &mut Mesh) {
    slab(m, v(0., -0.32, 0.), 12., 8., 0.12, v(0.012, 0.027, 0.052), 0.);
    let line = v(0.07, 0.26, 0.36);
    for i in -5..=5 {
        let t = i as f32;
        slab(m, v(t, -0.20, 0.), 0.012, 7., 0.005, line, 0.28);
        slab(m, v(0., -0.20, t * 0.65), 11., 0.012, 0.005, line, 0.28);
    }
}

fn marker(m: &mut Mesh, p: Vec3, placed: Vec3) {
    let c = v(0.06, 0.72, 1.);
    slab(m, v(p.x, -0.19, p.z), 0.036, 0.036, p.y + 0.19, c, 0.6);
    slab(m, v(p.x, -0.19, p.z), 0.24, 0.24, 0.02, c, 1.);
    if p != placed {
        slab(m, p, 0.12, 0.12, 0.12, c, 1.);
        slab(m, v((p.x + placed.x) * 0.5, p.y, p.z), (p.x - placed.x).abs() + 0.02, 0.02, 0.02, c, 0.9);
        slab(m, v(placed.x, p.y, (p.z + placed.z) * 0.5), 0.02, (p.z - placed.z).abs() + 0.02, 0.02, c, 0.9);
    }
}

#[no_mangle]
pub unsafe extern "C" fn wh_world_step(
    layer: &mut Layer,
    tiles: *const Tile,
    count: usize,
    width: u32,
    height: u32,
    texture: &mut *const c_void,
    pose: &LensState,
    branches: *const Branch,
    branch_count: usize,
    source_revision: u64,
) -> i32 {
    if branches.is_null() || branch_count == 0 {
        return -1;
    }
    if layer.scene.source_revision != source_revision {
        layer.scene.source_revision = source_revision;
        layer.scene.rev += 1;
    }
    let nodes = std::slice::from_raw_parts(branches, branch_count);
    if layer.scene.branches.as_ref() != nodes {
        layer.scene.branches = Arc::from(nodes);
        layer.scene.rev += 1;
    }
    super::step(layer, tiles, count, width, height, texture, *pose)
}

#[no_mangle]
pub extern "C" fn wh_world_current(layer: &Layer, revision: u64, mode: u32) -> bool {
    layer.displayed.as_ref().is_some_and(|s| s.mode == mode && s.source_revision == revision)
}

#[repr(C)]
#[derive(Default)]
pub struct Target {
    group: u64,
    cluster: u64,
    item: u64,
    x: f32,
    y: f32,
}
#[no_mangle]
pub extern "C" fn wh_world_hit(layer: &Layer, x: f32, y: f32, out: &mut Target) -> bool {
    let Some(f) = &layer.displayed else { return false };
    let Some(i) = view::pick(&f.camera, f.aspect, Vec2::new(x, y), &f.boxes) else { return false };
    let b = &f.boxes[i];
    *out = Target { group: b.group, cluster: b.cluster, item: b.item, x, y };
    true
}
#[no_mangle]
pub extern "C" fn wh_world_label(layer: &Layer, i: usize, out: &mut Target) -> i32 {
    let Some(f) = &layer.displayed else { return -1 };
    let Some(b) = f.boxes.get(i) else { return -1 };
    let p = b.pivot() + b.rotation * Vec3::Y * (b.max.y - b.min.y + 0.05);
    let Some(q) = view::project(&f.camera, f.aspect, p) else { return 0 };
    *out = Target { group: b.group, cluster: b.cluster, item: b.item, x: q.x, y: q.y };
    1
}

// Called only after the shell resolves the inspected branch. Do not
// trace a ray per hidden label, or rebuild geometry on camera movement.
#[no_mangle]
pub extern "C" fn wh_world_visible(layer: &Layer, i: usize) -> bool {
    let Some(f) = &layer.displayed else { return false };
    let Some(b) = f.boxes.get(i) else { return false };
    if b.rotation == glam::Quat::IDENTITY && b.cap_radius == 0. {
        return true;
    }
    let tip = b.pivot() + b.rotation * Vec3::Y * (b.max.y - b.min.y + b.cap_radius);
    !f.boxes.iter().enumerate().any(|(j, other)| {
        j != i && (b.item != 0 || other.group != b.group) && view::entry(f.camera.eye, tip - f.camera.eye, other).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::tests::ALLOCS;

    #[test]
    fn changing_placement_keeps_identity_and_camera_motion_keeps_geometry() {
        let mut stage = Stage::default();
        let mut mesh = Mesh::default();
        let mut scene = Scene::new();
        let tiles = [
            Tile { group: 123, cluster: 10, item: 12, axes: [4., 12., 2.], ..Tile::default() },
            Tile { group: 123, cluster: 10, item: 11, axes: [4., 12., 2.], ..Tile::default() },
            Tile { group: 1, cluster: 54, item: 13, axes: [1., 3., 1.], ..Tile::default() },
        ];
        scene.update(&tiles, 1200, 900);
        scene.branches = Arc::from([
            Branch { id: 123, parent: 0, group: 123, layout: 0 },
            Branch { id: 1, parent: 0, group: 1, layout: 0 },
            Branch { id: 10, parent: 123, group: 123, layout: 0 },
            Branch { id: 54, parent: 1, group: 1, layout: 0 },
        ]);
        scene.pose = LensState { mode: 1, yaw: 0., pitch: 0.61, zoom: 1., focus: 0., target: 123, ..Default::default() };
        let (chart, changed) = stage.draw(&mut mesh, &scene);
        assert!(changed);
        scene.pose.mode = 2;
        let (land, changed) = stage.draw(&mut mesh, &scene);
        assert!(changed);
        assert_eq!(chart.boxes.len(), 7);
        assert!(chart.boxes.iter().map(|b| (b.group, b.cluster, b.item)).eq(land.boxes.iter().map(|b| (b.group, b.cluster, b.item))));
        assert_ne!(chart.boxes[0].min, land.boxes[0].min);
        ALLOCS.set(0);
        for step in 0..100 {
            scene.pose.yaw = step as f32 / 100.;
            scene.pose.focus = scene.pose.yaw;
            let (new, changed) = stage.draw(&mut mesh, &scene);
            assert!(!changed);
            assert!(Arc::ptr_eq(&land.boxes, &new.boxes));
        }
        assert_eq!(ALLOCS.get(), 0);
        scene.tiles[0].status = 2;
        assert!(stage.draw(&mut mesh, &scene).1);
    }
}
