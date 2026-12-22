//! Placement, camera and displayed hit map for SPATIAL-COMPOSITION.md.
use super::{cast, slab, terrain, view, Branch, Layer, Scene, Tile};
use glam::{vec3 as v, Vec2, Vec3};
use prism_world::{Camera, Mesh};
use std::{
    ffi::c_void,
    io::{stderr, Write},
    sync::Arc,
};
use wheelhouse_core::overview::navigation::Departure;
use wheelhouse_core::overview::spatial::SpatialInputs;

pub use wheelhouse_core::overview::navigation::SpatialPose as LensState;
#[derive(Clone, Copy, Debug, PartialEq)]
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
    pub(super) generation: u64,
    target: u64,
    branch: u64,
    source_revision: u64,
    extent: [u32; 2],
    pub mode: u32,
    pub camera: Camera,
    aspect: f32,
    boxes: Arc<[HitBox]>,
}
impl Snapshot {
    pub(super) fn compatible(&self, scene: &Scene) -> bool {
        self.same_view(scene) && self.source_revision == scene.source_revision && self.extent == [scene.width, scene.height]
    }

    fn same_view(&self, scene: &Scene) -> bool {
        self.generation == scene.generation
            && self.target == scene.pose.target
            && self.branch == scene.pose.branch
            && self.mode == scene.pose.mode
    }
}
#[derive(Default)]
pub(super) struct Stage {
    mode: u32,
    sorted: Vec<Tile>,
    order: Vec<usize>,
    beacons: Vec<cast::Beacon>,
    platforms: Vec<cast::Platform>,
    patches: Vec<std::ops::Range<usize>>,
    rails: u64,
    pub(super) reference_updates: bool,
    patch: Box<Mesh>,
    builds: u64,
    refreshed: u64,
    terrain_builds: u64,
    coast: terrain::Coast,
    branches: Arc<[Branch]>,
    scratch: cast::Scratch,
    tiles: Vec<Tile>,
    boxes: Arc<[HitBox]>,
    anchors: Vec<Vec3>,
    groups: Vec<u64>,
}
impl Stage {
    pub fn set_provider(&mut self, provider: super::MotionProvider) {
        match provider {
            super::MotionProvider::Static => {
                self.scratch.motion = None;
                self.reset();
            }
            super::MotionProvider::Cpu => self.enable_motion(),
            super::MotionProvider::Resident => self.enable_gpu_motion(),
        }
    }

    pub fn enable_models(&mut self) {
        self.scratch.models = Some(Default::default());
        self.reset();
    }
    pub fn enable_motion(&mut self) {
        self.scratch.motion = Some(Default::default());
        self.reset();
    }
    pub fn enable_gpu_motion(&mut self) {
        self.enable_motion();
        self.scratch.motion.as_mut().unwrap().enable_gpu();
    }
    pub fn submission<'a>(&'a self, mesh: &'a Mesh) -> &'a Mesh {
        if self.mode == 0 {
            return mesh;
        }
        self.scratch.motion.as_ref().and_then(|m| m.submission()).unwrap_or(mesh)
    }
    pub fn log_work(&self) {
        if let Some(models) = &self.scratch.models {
            eprintln!("World models={} platforms={}", models.count(), self.platforms.len());
        }
        if let Some(m) = &self.scratch.motion {
            m.log_work();
            eprintln!("World motion={}", m.updates);
        }
        eprintln!("World builds={} terrain={} beacons={} rails={}", self.builds, self.terrain_builds, self.refreshed, self.rails);
    }
    // Ranges are valid only until the next draw. Empty means full preparation.
    pub fn patches(&self) -> &[std::ops::Range<usize>] {
        &self.patches
    }
    pub fn reset(&mut self) {
        self.mode = 0;
    }
    pub fn draw(&mut self, mesh: &mut Mesh, s: &Scene) -> (Snapshot, bool) {
        let frame = self.advance(mesh, s);
        let p = s.pose;
        (frame.observe([s.width, s.height], p.yaw, p.pitch, p.zoom, p.focus), frame.changed)
    }
    fn index_tiles(&mut self, tiles: &[Tile]) {
        self.order.clear();
        self.order.extend(0..tiles.len());
        self.order.sort_unstable_by_key(|&i| {
            let t = tiles[i];
            (t.group, t.cluster, t.item)
        });
    }

    // Input positions belong to the window. Keep the cast in occurrence order,
    // including when the same subject appears on two decks.
    fn align_tiles(&mut self, tiles: &[Tile]) {
        if self.tiles.iter().zip(tiles).any(|(a, b)| (a.group, a.cluster, a.item) != (b.group, b.cluster, b.item)) {
            self.index_tiles(tiles);
            for (&i, old) in self.order.iter().zip(&self.sorted) {
                self.tiles[i] = *old;
            }
        }
    }

    fn advance(&mut self, mesh: &mut Mesh, s: &Scene) -> PosedFrame {
        self.patches.clear();
        let pose = s.pose;
        let tiles = s.spatial();
        let same_structure = self.mode == pose.mode && self.branches == s.branches && self.tiles.len() == tiles.len();
        let mut changed = !same_structure || self.tiles != tiles;
        if changed && same_structure && !self.reference_updates {
            self.align_tiles(tiles);
            changed = self.tiles != tiles;
        }
        let appearance_only = changed
            && same_structure
            && self.tiles.iter().zip(tiles).all(|(old, new)| {
                // Counts stay fixed so a closed stack keeps its footprint and topology.
                if self.reference_updates {
                    return old == new || (new.summary_count == 0 && *old == Tile { status: old.status, attention: old.attention, ..*new });
                }
                *old == Tile { status: old.status, attention: old.attention, current: old.current, ..*new }
            });
        if appearance_only {
            for (sorted, &i) in self.sorted.iter_mut().zip(&self.order) {
                *sorted = tiles[i];
            }
            let mut moved = false;
            let mut placements = mesh.assemblies.entries_mut();
            for platform in &mut self.platforms {
                let model = self.scratch.models.as_mut().map(|models| (models, placements.next().unwrap().1));
                if platform.refresh(&self.sorted, &mut mesh.vertices, &mut self.patch, model) {
                    if self.scratch.models.is_some() {
                        moved = true;
                    } else {
                        self.patches.push(platform.vertices.clone());
                    }
                    self.rails += 1;
                }
            }
            drop(placements);
            for beacon in &self.beacons {
                let i = self.order[beacon.tile];
                if self.tiles[i] != tiles[i] {
                    if let Some((hit, top)) = beacon.refresh(&tiles[i], mesh, &mut self.patch) {
                        if self.tiles[i].status != tiles[i].status {
                            Arc::make_mut(&mut self.boxes)[hit].max.y = top;
                            moved = true;
                        }
                    }
                    if let Some(m) = &mut self.scratch.motion {
                        m.replace(mesh, &beacon.vertices);
                    }
                    self.patches.push(beacon.vertices.clone());
                    self.refreshed += 1;
                }
            }
            // Status also changes height and shadow bounds.
            if moved {
                self.patches.clear();
            }
            self.tiles.copy_from_slice(tiles);
        } else if changed {
            if let Some(m) = &mut self.scratch.motion {
                m.reset();
            }
            if self.mode != pose.mode || self.scratch.models.is_none() {
                mesh.assemblies.clear();
            }
            self.builds += 1;
            self.mode = pose.mode;
            self.branches = s.branches.clone();
            self.tiles.clear();
            self.tiles.extend_from_slice(tiles);
            self.index_tiles(tiles);
            self.sorted.clear();
            self.sorted.extend(self.order.iter().map(|&i| tiles[i]));
            self.beacons.clear();
            self.platforms.clear();
            let mut base = 0;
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
                if let Some(mut platform) = self.scratch.platform.take() {
                    platform.tiles = base..base + group.len();
                    self.platforms.push(platform);
                }
                for mut b in self.scratch.beacons.drain(..) {
                    b.tile += base;
                    self.beacons.push(b);
                }
                base += group.len();
            }
            if let Some(models) = &mut self.scratch.models {
                models.finish(&mut mesh.assemblies);
            }
            if let Some(m) = &mut self.scratch.motion {
                m.background(mesh);
            }
            if pose.mode == 2 {
                self.terrain_builds += u64::from(self.coast.append(mesh, &self.anchors));
                if let Some(m) = &mut self.scratch.motion {
                    m.retain_coast(self.coast.source());
                }
            } else {
                chart(mesh);
            }
            self.boxes = boxes.into();
        }
        let was_resident = self.scratch.motion.as_ref().is_some_and(|m| m.submission().is_some());
        let (boxes, moved) = if let Some(m) = &mut self.scratch.motion {
            m.apply(mesh, &self.boxes, pose, s.departure.as_deref(), changed)
        } else {
            (self.boxes.clone(), false)
        };
        if moved || was_resident || self.scratch.motion.as_ref().is_some_and(|m| m.submission().is_some()) {
            self.patches.clear();
        }
        let target = self.groups.iter().position(|&g| g == pose.target).map(|i| self.anchors[i] + Vec3::Y * 0.45);
        PosedFrame {
            generation: s.generation,
            source_revision: s.source_revision,
            pose,
            departure: s.departure.clone(),
            target,
            boxes,
            changed: changed || moved,
        }
    }
}

// A second observer can vary the lens but cannot change the branch animation
// or step it again. Each displayed snapshot retains the corresponding pick map.
struct PosedFrame {
    generation: u64,
    source_revision: u64,
    pose: LensState,
    departure: Departure,
    target: Option<Vec3>,
    boxes: Arc<[HitBox]>,
    changed: bool,
}

#[derive(Default)]
pub(super) struct SharedPose {
    last: Option<PosedFrame>,
    advances: u64,
}
impl SharedPose {
    pub(super) fn clear(&mut self) {
        self.last = None;
    }
    pub(super) fn draw(&mut self, stage: &mut Stage, mesh: &mut Mesh, s: &Scene, trace: bool) -> (Snapshot, bool) {
        let p = s.pose;
        // Revision and generation belong to a window. Verify actual
        // content and all simulation inputs before reusing a pose.
        let reuse = self.last.as_ref().is_some_and(|f| {
            let old = f.pose;
            old.mode == p.mode
                && old.target == p.target
                && old.branch == p.branch
                && old.previous == p.previous
                && old.blend == p.blend
                && f.departure == s.departure
                && stage.tiles == s.spatial()
                && stage.branches == s.branches
        });
        if !reuse {
            self.last = Some(stage.advance(mesh, s));
            self.advances += 1;
        }
        let posed = self.last.as_ref().unwrap();
        let mut snapshot = posed.observe([s.width, s.height], p.yaw, p.pitch, p.zoom, p.focus);
        snapshot.generation = s.generation;
        snapshot.source_revision = s.source_revision;
        if trace {
            // Native input traces write to this descriptor concurrently.
            let line = format!(
                "Prism linked peer={} rev={} generation={} step={} reuse={} branch={} blend={} yaw={}\n",
                s.peer, s.rev, s.generation, self.advances, reuse, p.branch, p.blend, p.yaw
            );
            let _ = stderr().write_all(line.as_bytes());
        }
        (snapshot, !reuse && posed.changed)
    }
}

impl PosedFrame {
    fn observe(&self, extent: [u32; 2], yaw: f32, pitch: f32, zoom: f32, focus: f32) -> Snapshot {
        let aspect = extent[0] as f32 / extent[1] as f32;
        let pose = self.pose;
        let target = self.target;
        let boxes = &self.boxes;
        let shot = |branch| {
            let mut center = target.unwrap_or_default();
            let mut scale = 1.;
            if branch != 0 {
                if let Some(base) = boxes.iter().find(|b| b.group == pose.target && b.cluster == branch && b.item == 0) {
                    let span = base.max - base.min;
                    scale = (span.x / 1.8).max(span.z / 1.35).clamp(0.035, 1.);
                    center = base.pivot() + base.rotation * Vec3::Y * (span.y * 0.5 + scale * 0.38);
                }
            }
            // Scaling an already interpolated distance can push a visible
            // target out of frame midway. Blend the two fitted eyes instead.
            if target.is_some() && scale != 1. && focus > 0. && focus < 1. {
                let wide = view::camera(aspect, yaw, pitch, zoom, 0., center);
                let mut close = view::camera(aspect, yaw, pitch, zoom, 1., center);
                close.eye = wide.eye.lerp(close.target + (close.eye - close.target) * scale, focus);
                close.target = wide.target.lerp(close.target, focus);
                return close;
            }
            let mut cam = view::camera(aspect, yaw, pitch, zoom, if target.is_some() { focus } else { 0. }, center);
            cam.eye = cam.target + (cam.eye - cam.target) * (1. + (scale - 1.) * focus);
            cam
        };
        let mut camera = shot(pose.branch);
        if pose.blend < 1. && pose.previous != pose.branch {
            let mut from = shot(pose.previous);
            if let Some(origin) = &self.departure {
                from.eye = Vec3::ZERO;
                from.target = Vec3::ZERO;
                for c in origin.iter() {
                    let start = shot(c.branch);
                    from.eye += start.eye * c.weight;
                    from.target += start.target * c.weight;
                }
            }
            camera.eye = from.eye.lerp(camera.eye, pose.blend);
            camera.target = from.target.lerp(camera.target, pose.blend);
        }
        Snapshot {
            generation: self.generation,
            target: pose.target,
            branch: pose.branch,
            source_revision: self.source_revision,
            extent,
            mode: pose.mode,
            camera,
            aspect,
            boxes: boxes.clone(),
        }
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

/// Submit the window's retained projection. Only owned scene data goes to
/// the worker. The texture lease lasts until the next accepted result.
pub fn submit(
    layer: &mut Layer,
    inputs: &SpatialInputs,
    width: u32,
    height: u32,
    texture: &mut *const c_void,
    (pose, departure): (LensState, Departure),
    source_revision: u64,
) -> i32 {
    // A rejected request must not change the active branch table or
    // invalidate picks on a presentation that is still on screen.
    if pose.mode == 0
        || inputs.revision() != Some(source_revision)
        || inputs.branches().is_empty()
        || !super::admissible(inputs.tiles().len(), width, height)
    {
        return -1;
    }
    if layer.scene.departure != departure {
        layer.scene.departure = departure;
        layer.scene.rev += 1;
    }
    if layer.scene.source_revision != source_revision {
        layer.scene.source_revision = source_revision;
        layer.scene.rev += 1;
    }
    let nodes = inputs.branches();
    if layer.scene.branches.as_ref() != nodes {
        layer.scene.branches = Arc::from(nodes);
        layer.scene.rev += 1;
    }
    unsafe { super::step(layer, super::Batch::Spatial(inputs.tiles()), width, height, texture, pose) }
}

impl Layer {
    // Labels can arrive during pipeline compilation. Ray picks and provider
    // commits require an actual leased image and only consult displayed.
    fn labels(&self) -> Option<&Snapshot> {
        self.displayed.as_ref().or(self.startup_labels.as_ref())
    }
}

/// Record the texture retained by the signed replay host. This receipt
/// identifies a layer image, not a desktop presentation timestamp.
#[no_mangle]
pub extern "C" fn wh_world_receipt(layer: &Layer, frame: u32, result: i32) {
    let s = &layer.scene;
    let p = s.pose;
    let (shown, branch, eye, target) = match &layer.displayed {
        Some(view) => (layer.shown, view.branch, view.camera.eye, view.camera.target),
        None => (0, 0, Vec3::ZERO, Vec3::ZERO),
    };
    eprintln!(
        "World receipt frame={frame} generation={} request={} sent={} shown={shown} result={result} branch={} previous={} blend={:08x} image={branch} eye={:08x},{:08x},{:08x} aim={:08x},{:08x},{:08x}",
        s.generation, s.rev, layer.sent, p.branch, p.previous, p.blend.to_bits(),
        eye.x.to_bits(), eye.y.to_bits(), eye.z.to_bits(), target.x.to_bits(), target.y.to_bits(), target.z.to_bits(),
    );
}

// Resize can also change the layout revision. Retain only an exact
// occurrence while waiting for the new projection. No hit rights transfer.
#[no_mangle]
pub extern "C" fn wh_world_pending_focus(layer: &Layer, group: u64, cluster: u64, item: u64) -> bool {
    let scene = &layer.scene;
    layer.labels().is_some_and(|s| s.same_view(scene) && !s.compatible(scene)) && scene.contains_mark(group, cluster, item)
}

impl Scene {
    fn contains_mark(&self, group: u64, cluster: u64, item: u64) -> bool {
        if self.pose.mode == 0 {
            return false;
        }
        let parent = if self.pose.branch != 0 { self.pose.branch } else { self.pose.target };
        if item != 0 {
            return group == self.pose.target
                && cluster == parent
                && self.spatial().iter().any(|t| (t.group, t.cluster, t.item) == (group, cluster, item));
        }
        let id = if cluster == 0 { group } else { cluster };
        self.branches.iter().any(|b| (b.group, b.id, b.parent) == (group, id, parent))
    }
}

#[no_mangle]
pub extern "C" fn wh_world_pick_generation(layer: &Layer, revision: u64, mode: u32) -> u64 {
    if layer.labels().is_some_and(|s| s.mode == mode && s.source_revision == revision && s.compatible(&layer.scene)) {
        layer.scene.generation
    } else {
        0
    }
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
    let Some(f) = layer.labels() else { return -1 };
    let Some(b) = f.boxes.get(i) else { return -1 };
    // Preserve identity on a clipped projection so the host can filter
    // inactive branches before requesting a more expensive anchor.
    *out = Target { group: b.group, cluster: b.cluster, item: b.item, ..Default::default() };
    let p = b.pivot() + b.rotation * Vec3::Y * (b.max.y - b.min.y + 0.05);
    let Some(q) = view::project(&f.camera, f.aspect, p) else { return 0 };
    out.x = q.x;
    out.y = q.y;
    1
}

// Called only after the shell resolves the inspected branch. Do not
// trace a ray per hidden label, or rebuild geometry on camera movement.
#[no_mangle]
pub extern "C" fn wh_world_item_anchor(layer: &Layer, i: usize, top: f32, bottom: f32, out: &mut Target) -> bool {
    let Some(f) = layer.labels() else { return false };
    let Some(p) = view::item_anchor(&f.camera, f.aspect, &f.boxes, i, top..=bottom) else { return false };
    let b = &f.boxes[i];
    *out = Target { group: b.group, cluster: b.cluster, item: b.item, x: p.x, y: p.y };
    true
}

#[no_mangle]
pub extern "C" fn wh_world_visible(layer: &Layer, i: usize) -> bool {
    let Some(f) = layer.labels() else { return false };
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
    fn cargo() -> (wheelhouse_core::overview::OverviewWindow, SpatialInputs) {
        use crate::{OverviewEntry, Presented, WorkspaceId};
        use wheelhouse_core::overview::{OverviewWindow, ViewMode};
        let mut window = OverviewWindow::default();
        window.set_view_mode(ViewMode::Grid, 0.);
        window.set_motion(false);
        let doc = wheelhouse_core::overview::document::Document::parse(
            r#"{
            "name":"Two observers", "profiles":{"panel":"grid"},
            "levels":[{"by":"project","profile":"panel"},{"by":"convoy","profile":"panel"}],
            "members":"panel"
        }"#,
        )
        .unwrap();
        window.set_document(Some(doc), 0.);
        let id = WorkspaceId::from_bytes([1; 16]);
        let entries = vec![OverviewEntry {
            section: "Cargo".into(),
            path: vec![crate::step("project", "alpha"), crate::step("convoy", "mesh")],
            unplaced: false,
            workspace_id: id,
            presented: Presented::default(),
        }];
        window.update(entries, Some(id), 1.6, 0.);
        window.open(0.);
        window.update_unchanged(Some(id), 1.6, 5000.);
        let mut source = SpatialInputs::default();
        assert!(source.refresh(&window, true));
        (window, source)
    }

    #[test]
    fn reversing_mid_flight_preserves_camera_and_all_lifted_hits() {
        use wheelhouse_core::overview::{navigation::Navigation, spatial::Destination};
        let (_, source) = cargo();
        let t = source.tiles()[0];
        let revision = source.revision().unwrap();
        let mut scene = Scene::new();
        scene.update(source.tiles(), 1200, 900, &mut []);
        scene.branches = Arc::from(source.branches());
        let mut nav = Navigation::default();
        nav.advance(&source, revision, 1, Some(t.group), 0., false);
        let mut stage = Stage::default();
        stage.enable_motion();
        let mut mesh = Mesh::default();
        let mut shared = SharedPose::default();
        for i in 0..32 {
            (scene.pose, scene.departure) = nav.sample();
            let before = shared.draw(&mut stage, &mut mesh, &scene, false).0;
            if i % 2 == 0 {
                assert!(matches!(nav.activate(&source, t.group, t.cluster, t.item, false), Some(Destination::Branch(_))));
            } else {
                assert!(nav.up());
            }
            (scene.pose, scene.departure) = nav.sample();
            assert!(scene.departure.as_ref().is_none_or(|d| d.len() <= 2));
            let after = shared.draw(&mut stage, &mut mesh, &scene, false).0;
            assert!(before.camera.eye.abs_diff_eq(after.camera.eye, 2e-6));
            assert!(before.camera.target.abs_diff_eq(after.camera.target, 2e-6));
            assert!(!before.boxes.is_empty());
            assert_eq!(before.boxes.len(), after.boxes.len());
            for (a, b) in before.boxes.iter().zip(after.boxes.iter()) {
                assert!(a.pivot().abs_diff_eq(b.pivot(), 2e-6));
            }
            nav.advance(&source, revision, 1, Some(t.group), (i + 1) as f64 * 40., true);
        }
    }

    #[test]
    #[ignore = "needs two Metal workers and a local GPU"]
    fn one_projection_survives_pressure_resize_and_held_input() {
        use super::super::{wh_prism_new_pooled, MotionProvider};
        use std::time::{Duration, Instant};
        use wheelhouse_core::overview::navigation::{Navigation, SpatialPick};

        fn view() -> Box<Layer> {
            let raw = wh_prism_new_pooled();
            assert!(!raw.is_null());
            let mut layer = unsafe { Box::from_raw(raw) };
            assert!(layer.replace_motion(layer.requested_motion().0, MotionProvider::Cpu));
            layer
        }
        fn present(layer: &mut Layer, source: &SpatialInputs, width: u32, yaw: f32) {
            let start = Instant::now();
            let pose = LensState { mode: 1, zoom: 1., pitch: 0.7, yaw, ..Default::default() };
            loop {
                match submit(layer, source, width, 160, &mut std::ptr::null(), (pose, None), source.revision().unwrap()) {
                    2 => return,
                    1 if start.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(2)),
                    other => panic!("failed presentation {other}"),
                }
            }
        }
        fn pick(layer: &Layer, source: &SpatialInputs) -> SpatialPick {
            let generation = wh_world_pick_generation(layer, source.revision().unwrap(), 1);
            assert_ne!(generation, 0);
            let snapshot = layer.displayed.as_ref().unwrap();
            let i = snapshot.boxes.iter().position(|b| b.item != 0).expect("workspace missing from hit map");
            let mut t = Target::default();
            assert_eq!(wh_world_label(layer, i, &mut t), 1);
            SpatialPick { generation, group: t.group, cluster: t.cluster, item: t.item }
        }

        let (mut window, mut source) = cargo();
        let id = window.current().unwrap();
        let (mut a, mut b) = (view(), view());
        let mut held = Vec::new();
        for i in 0..6 {
            present(&mut a, &source, 256, i as f32 * 0.01);
            held.push(a.lease.clone().unwrap());
        }
        present(&mut b, &source, 256, 0.3);
        let before = pick(&a, &source);
        let peer = pick(&b, &source);
        assert_eq!(before.item, peer.item);
        assert_ne!(before.generation, peer.generation);
        let mut nav = Navigation::default();
        nav.press(Some(before));
        let previous = a.shown;
        let state = (a.scene.rev, a.scene.source_revision, a.requested_motion());
        let revision = source.revision().unwrap();
        for (width, requested) in [(31, revision), (2049, revision), (256, revision + 1)] {
            assert_eq!(submit(&mut a, &source, width, 160, &mut std::ptr::null(), (LensState::default(), None), requested), -1);
            assert_eq!((a.scene.rev, a.scene.source_revision, a.requested_motion()), state);
            assert_eq!(pick(&a, &source), before);
        }
        assert!(a.replace_motion(before.generation, MotionProvider::Resident));
        let pose = LensState { mode: 1, zoom: 1., pitch: 0.7, yaw: 0.05, ..Default::default() };
        let start = Instant::now();
        // All six attachments have outstanding readers. Observe a real
        // worker retry without withdrawing the previously shown frame.
        loop {
            assert_eq!(submit(&mut a, &source, 320, 160, &mut std::ptr::null(), (pose, None), revision), 1);
            if a.sent == previous {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(Arc::ptr_eq(a.lease.as_ref().unwrap(), &held[5]));
        assert_eq!(wh_world_pick_generation(&a, revision, 1), 0);
        assert_eq!(a.shown, previous);
        present(&mut b, &source, 256, 0.45);
        assert_eq!(pick(&b, &source), peer);
        held.remove(0);
        present(&mut a, &source, 320, 0.05);
        let after = pick(&a, &source);
        assert_eq!(after, SpatialPick { generation: after.generation, ..before });
        assert_ne!(before.generation, after.generation);
        assert!(!nav.release(Some(after)));
        nav.press(Some(after));
        assert!(nav.release(Some(after)));
        assert!(!nav.release(Some(after)));
        assert_eq!(a.displayed.as_ref().unwrap().boxes, b.displayed.as_ref().unwrap().boxes);
        assert_ne!(a.displayed.as_ref().unwrap().camera.eye, b.displayed.as_ref().unwrap().camera.eye);
        assert!(!source.refresh(&window, true));
        drop(held);
        for (i, width) in [32, 2048, 160, 512, 160].into_iter().enumerate() {
            present(&mut a, &source, width, i as f32 * 0.05);
            assert_eq!(pick(&a, &source), after);
        }
        // Revoke the profile. Plain grouping still owns the same visible
        // occurrence, although it no longer has a document caption.
        window.set_document(None, 6000.);
        window.update_unchanged(Some(id), 1.6, 6100.);
        assert!(source.refresh(&window, true));
        assert!(window.captions().is_empty());
        present(&mut a, &source, 256, 0.);
        present(&mut b, &source, 256, 0.3);
        let ordinary = pick(&a, &source);
        assert_eq!(ordinary.item, pick(&b, &source).item);
        let revision = source.revision().unwrap();
        assert_eq!(
            source.destination(revision, ordinary.cluster, ordinary.group, ordinary.cluster, ordinary.item),
            Some(wheelhouse_core::overview::spatial::Destination::Item(ordinary.item))
        );
    }

    #[test]
    fn replacement_rejects_late_results_even_after_switching_back() {
        use super::super::MotionProvider::{Cpu, Resident};
        use std::sync::mpsc::sync_channel;
        let make = || Layer::new(sync_channel(1).0, sync_channel(1).1);
        let mut a = make();
        let b = make();
        let other = b.requested_motion();
        a.scene.pose.mode = 1;
        a.scene.update(&[Tile::default()], 800, 600, &mut []);
        assert!(a.replace_motion(a.requested_motion().0, Cpu));
        let (mut stage, mut mesh) = (Stage::default(), Mesh::default());
        stage.set_provider(Cpu);
        let held = stage.draw(&mut mesh, &a.scene).0;
        let original = a.requested_motion().0;
        assert!(a.replace_motion(original, Cpu));
        assert!(held.compatible(&a.scene));
        assert!(!a.replace_motion(other.0, Resident));
        assert_eq!(a.requested_motion(), (original, Cpu));
        assert!(a.replace_motion(original, Resident));
        stage.set_provider(Resident);
        let delayed = stage.draw(&mut mesh, &a.scene).0;
        assert!(!held.compatible(&a.scene));
        assert!(a.replace_motion(a.requested_motion().0, Cpu));
        stage.set_provider(Cpu);
        let restored = stage.draw(&mut mesh, &a.scene).0;
        assert!(!held.compatible(&a.scene));
        assert!(!delayed.compatible(&a.scene));
        assert!(restored.compatible(&a.scene));
        assert_eq!(held.boxes, restored.boxes);
        assert_eq!(other, b.requested_motion());
    }

    #[test]
    fn resident_poses_match_cpu_across_content_edits_and_held_frames() {
        let mut scene = Scene::new();
        scene.pose.mode = 2;
        scene.pose.target = 1;
        scene.update(
            &[Tile { group: 1, cluster: 4, item: 5, ..Default::default() }, Tile { group: 1, cluster: 3, item: 5, ..Default::default() }],
            1200,
            900,
            &mut [],
        );
        scene.branches = Arc::from([
            Branch { group: 1, id: 1, parent: 0, layout: 3 },
            Branch { group: 1, id: 2, parent: 1, layout: 3 },
            Branch { group: 1, id: 3, parent: 1, layout: 0 },
            Branch { group: 1, id: 4, parent: 2, layout: 0 },
        ]);
        for shared in [false, true] {
            let (mut cpu, mut gpu) = (Stage::default(), Stage::default());
            if shared {
                cpu.enable_models();
                gpu.enable_models();
            }
            cpu.enable_motion();
            gpu.enable_gpu_motion();
            let (mut reference, mut bind) = (Mesh::default(), Mesh::default());
            let mut held = None;
            let mut previous = None;
            let mut terrain = None;
            for (branch, blend, status) in
                [(0, 0., 0), (2, 0.35, 0), (2, 1., 0), (4, 0.7, 0), (4, 0.9, 1), (4, 1., 1), (0, 1., 1), (0, 1., 2)]
            {
                scene.pose.previous = if branch == 4 { 2 } else { 0 };
                scene.pose.branch = branch;
                scene.pose.blend = blend;
                scene.spatial_mut()[0].status = status;
                let (a, changed) = cpu.draw(&mut reference, &scene);
                let (b, prepared) = gpu.draw(&mut bind, &scene);
                assert_eq!(changed, prepared);
                assert_eq!(a.boxes, b.boxes);
                assert_eq!(a.camera.target, b.camera.target);
                let out = gpu.submission(&bind);
                if branch == 0 && status == 0 {
                    assert!(std::ptr::eq(out, &bind));
                    assert_eq!(bind.vertices, reference.vertices);
                    assert_eq!(bind.indices, reference.indices);
                    assert!(bind.assemblies.iter().eq(reference.assemblies.iter()));
                    continue;
                }
                let mounted = out.assemblies.iter().last().unwrap();
                if let Some((last, old)) = previous.take() {
                    assert_eq!(Arc::ptr_eq(&last, &mounted.source), old == status);
                }
                previous = Some((mounted.source.clone(), status));
                let body = mounted.source.articulation.as_ref().unwrap();
                for ((vertex, &slot), expected) in body.vertices.iter().zip(&body.joints).zip(&reference.vertices) {
                    let mut v = *vertex;
                    let delta = Vec3::from_slice(&mounted.palette[slot as usize].transform[3]);
                    let point = Vec3::from_slice(&v.position) + delta;
                    v.position[..3].copy_from_slice(&point.to_array());
                    assert_eq!(v, *expected);
                }
                let coast = &out.assemblies.get(out.assemblies.resolve("coast").unwrap()).unwrap().source;
                assert!(Arc::ptr_eq(coast, &gpu.coast.source()));
                let original = terrain.get_or_insert_with(|| coast.clone());
                assert!(Arc::ptr_eq(coast, original));
                assert_eq!(gpu.terrain_builds, 1);
                assert!(mounted.source.vertices.is_empty() && mounted.source.indices.is_empty());
                assert_eq!(coast.vertices, reference.vertices[body.vertices.len()..]);
                assert_eq!(body.indices, reference.indices[..body.indices.len()]);
                assert!(coast
                    .indices
                    .iter()
                    .map(|&i| i + body.vertices.len() as u32)
                    .eq(reference.indices[body.indices.len()..].iter().copied()));
                assert!(gpu.patches().is_empty());
                if held.is_none() {
                    held = Some((a, b));
                }
            }
            let (a, b) = held.unwrap();
            assert_eq!(a.boxes, b.boxes);
        }
    }
    #[test]
    fn platform_instances_share_models_but_retire_old_handles() {
        let mut scene = Scene::new();
        scene.pose.mode = 1;
        scene.update(
            &[Tile { group: 1, cluster: 1, item: 8, ..Default::default() }, Tile { group: 6, cluster: 6, item: 8, ..Default::default() }],
            1200,
            900,
            &mut [],
        );
        scene.branches = Arc::from([Branch { group: 1, id: 1, parent: 0, layout: 0 }, Branch { group: 6, id: 6, parent: 0, layout: 0 }]);
        let mut mesh = Mesh::default();
        let mut stage = Stage::default();
        stage.enable_models();
        let first = stage.draw(&mut mesh, &scene).0;
        let a = mesh.assemblies.resolve("platform/1").unwrap();
        let b = mesh.assemblies.resolve("platform/6").unwrap();
        let original = mesh.assemblies.get(a).unwrap().source.clone();
        assert!(Arc::ptr_eq(&original, &mesh.assemblies.get(b).unwrap().source));
        assert_ne!(mesh.assemblies.get(a).unwrap().translation, mesh.assemblies.get(b).unwrap().translation);
        scene.spatial_mut()[0].current = 1;
        let updated = stage.draw(&mut mesh, &scene).0;
        assert!(Arc::ptr_eq(&first.boxes, &updated.boxes));
        assert!(stage.patches().is_empty());
        assert!(!Arc::ptr_eq(&original, &mesh.assemblies.get(a).unwrap().source));
        assert!(Arc::ptr_eq(&original, &mesh.assemblies.get(b).unwrap().source));
        scene.spatial_mut()[0].current = 0;
        stage.draw(&mut mesh, &scene);
        assert!(Arc::ptr_eq(&original, &mesh.assemblies.get(a).unwrap().source));
        scene.pose.mode = 2;
        stage.draw(&mut mesh, &scene);
        assert!(mesh.assemblies.get(a).is_none());
        let new = mesh.assemblies.resolve("platform/1").unwrap();
        assert!(Arc::ptr_eq(&original, &mesh.assemblies.get(new).unwrap().source));
        scene.pose = LensState::default();
        scene.publish(super::super::Batch::Flat(&[crate::FlatTile::default()]), 1200, 900, &mut []);
        super::super::flat(&mut mesh, &scene);
        assert!(mesh.assemblies.is_empty());
    }
    #[test]
    fn nested_motion_carries_displayed_picks_and_restores_edited_geometry() {
        let mut scene = Scene::new();
        scene.pose.mode = 2;
        scene.pose.target = 1;
        scene.pose.focus = 1.;
        scene.pose.zoom = 1.;
        scene.pose.pitch = 0.7;
        scene.update(
            &[Tile { group: 1, cluster: 4, item: 5, ..Default::default() }, Tile { group: 1, cluster: 3, item: 5, ..Default::default() }],
            1200,
            900,
            &mut [],
        );
        scene.branches = Arc::from([
            Branch { group: 1, id: 1, parent: 0, layout: 0 },
            Branch { group: 1, id: 2, parent: 1, layout: 0 },
            Branch { group: 1, id: 3, parent: 1, layout: 0 },
            Branch { group: 1, id: 4, parent: 2, layout: 0 },
        ]);
        let mut stage = Stage::default();
        stage.enable_motion();
        let mut mesh = Mesh::default();
        let rest = stage.draw(&mut mesh, &scene).0;
        scene.pose.branch = 2;
        scene.pose.blend = 0.7;
        let mid = stage.draw(&mut mesh, &scene).0;
        let find = |s: &Snapshot, cluster, item| *s.boxes.iter().find(|b| b.cluster == cluster && b.item == item).unwrap();
        let delta = |cluster, item| find(&mid, cluster, item).pivot() - find(&rest, cluster, item).pivot();
        assert!(delta(2, 0).y > 0.01);
        assert!(delta(4, 5).abs_diff_eq(delta(2, 0), 1e-6));
        assert_eq!(delta(3, 5), Vec3::ZERO);
        let check = |s: &Snapshot| {
            let b = find(s, 4, 5);
            let xy = view::project(&s.camera, s.aspect, (b.min + b.max) * 0.5).unwrap().truncate();
            assert_eq!(s.boxes[view::pick(&s.camera, s.aspect, xy, &s.boxes).unwrap()], b);
        };
        check(&mid);
        scene.pose.previous = 2;
        scene.pose.branch = 4;
        scene.pose.blend = 1.;
        let deep = stage.draw(&mut mesh, &scene).0;
        check(&deep);
        let parent = find(&deep, 2, 0);
        assert!(find(&deep, 4, 5).min.y - find(&mid, 4, 5).min.y > parent.min.y - find(&mid, 2, 0).min.y);
        scene.spatial_mut()[0].status = 1;
        let edited = stage.draw(&mut mesh, &scene).0;
        check(&mid);
        check(&edited);
        let mut rebuilt = Stage::default();
        rebuilt.enable_motion();
        let mut full = Mesh::default();
        assert_eq!(rebuilt.draw(&mut full, &scene).0.boxes, edited.boxes);
        assert!(full == mesh);
        drop(deep);
        ALLOCS.set(0);
        for i in 0..100 {
            scene.pose.blend = (i % 10) as f32 * 0.1;
            let (frame, _) = stage.draw(&mut mesh, &scene);
            assert_eq!(find(&frame, 2, 0), parent);
        }
        assert_eq!(ALLOCS.get(), 0);
        scene.pose.previous = 0;
        scene.pose.branch = 0;
        let restored = stage.draw(&mut mesh, &scene).0;
        assert_eq!(Stage::default().draw(&mut full, &scene).0.boxes, restored.boxes);
        assert!(full == mesh);
        assert_eq!((stage.builds, stage.terrain_builds), (1, 1));
    }

    #[test]
    fn waiting_for_a_projection_keeps_only_the_current_occurrence() {
        let mut scene = Scene::new();
        scene.pose.mode = 1;
        scene.branches = Arc::from([
            Branch { id: 1, group: 1, ..Default::default() },
            Branch { id: 2, parent: 1, group: 1, ..Default::default() },
            Branch { id: 3, parent: 1, group: 1, ..Default::default() },
        ]);
        let copy = |cluster| Tile { group: 1, cluster, item: 42, ..Default::default() };
        scene.update(&[copy(2), copy(3)], 800, 600, &mut []);
        assert!(scene.contains_mark(1, 0, 0));
        assert!(!scene.contains_mark(1, 2, 0));
        scene.pose.target = 1;
        assert!(scene.contains_mark(1, 2, 0));
        assert!(!scene.contains_mark(1, 2, 42));
        scene.pose.branch = 2;
        assert!(scene.contains_mark(1, 2, 42));
        assert!(!scene.contains_mark(1, 3, 42));
        scene.update(&[copy(3)], 600, 400, &mut []);
        assert!(!scene.contains_mark(1, 2, 42));
    }

    #[test]
    fn pending_camera_frames_are_usable_only_with_matching_viewport_and_content() {
        let mut scene = Scene::new();
        scene.update(&[Tile::default()], 1200, 800, &mut []);
        scene.pose.mode = 1;
        let (shown, _) = Stage::default().draw(&mut Mesh::default(), &scene);
        scene.pose.yaw += 0.2;
        assert!(shown.compatible(&scene));
        scene.pose.target = 35;
        assert!(!shown.compatible(&scene));
        assert!(!shown.same_view(&scene));
        scene.pose.target = 0;
        scene.pose.branch = 7;
        assert!(!shown.compatible(&scene));
        assert!(!shown.same_view(&scene));
        scene.pose.branch = 0;
        scene.width = 600;
        assert!(!shown.compatible(&scene));
        assert!(shown.same_view(&scene));
        scene.generation += 1;
        assert!(!shown.same_view(&scene));
        scene.generation -= 1;
        scene.width = 1200;
        scene.pose.mode = 2;
        assert!(!shown.compatible(&scene));
        assert!(!shown.same_view(&scene));
        scene.pose.mode = 1;
        scene.source_revision += 1;
        assert!(!shown.compatible(&scene));
        assert!(shown.same_view(&scene));
    }

    #[test]
    fn repeated_subjects_patch_only_their_own_slot_on_rotated_decks() {
        let mut stage = Stage::default();
        let mut mesh = Mesh::default();
        let mut scene = Scene::new();
        scene.pose.mode = 2;
        scene.update(
            &[
                Tile { group: 1, cluster: 3, item: 5, ..Default::default() },
                Tile { group: 1, cluster: 2, item: 5, ..Default::default() },
                Tile { group: 1, cluster: 3, item: 7, ..Default::default() },
            ],
            1200,
            900,
            &mut [],
        );
        scene.branches = Arc::from([
            Branch { group: 1, id: 1, parent: 0, layout: 3 },
            Branch { group: 1, id: 2, parent: 1, layout: 3 },
            Branch { group: 1, id: 3, parent: 1, layout: 3 },
        ]);
        let original = stage.draw(&mut mesh, &scene).0;
        let find = |s: &Snapshot, cluster| *s.boxes.iter().find(|b| b.item == 5 && b.cluster == cluster).unwrap();
        scene.spatial_mut()[0].status = 1;
        scene.spatial_mut()[2].attention = 1;
        let updated = stage.draw(&mut mesh, &scene).0;
        assert_eq!(find(&original, 2), find(&updated, 2));
        assert_ne!(find(&original, 3), find(&updated, 3));
        let mut full = Mesh::default();
        let clean = Stage::default().draw(&mut full, &scene).0;
        assert_eq!(updated.boxes, clean.boxes);
        assert!(mesh == full);
        assert_eq!((stage.builds, stage.terrain_builds, stage.refreshed), (1, 1, 2));
        drop(updated);
        ALLOCS.set(0);
        for i in 0..100 {
            scene.spatial_mut()[0].status = i % 3;
            stage.draw(&mut mesh, &scene);
        }
        assert_eq!(ALLOCS.get(), 0);
        assert_eq!((stage.terrain_builds, stage.refreshed), (1, 102));
        let snapshot = stage.draw(&mut mesh, &scene).0;
        ALLOCS.set(0);
        for _ in 0..101 {
            scene.spatial_mut().swap(0, 1);
            assert!(!stage.draw(&mut mesh, &scene).1);
        }
        assert_eq!(ALLOCS.get(), 0);
        assert_eq!((stage.builds, stage.refreshed), (1, 102));
        // Update the other occurrence after the permutation.
        scene.spatial_mut()[0].status = 1;
        let edited = stage.draw(&mut mesh, &scene).0;
        assert_ne!(find(&snapshot, 2), find(&edited, 2));
        assert_eq!(find(&snapshot, 3), find(&edited, 3));
        assert_eq!(stage.builds, 1);
        assert_eq!(edited.boxes, Stage::default().draw(&mut full, &scene).0.boxes);
        assert!(mesh == full);
    }

    #[test]
    fn applying_only_published_ranges_matches_full_preparation() {
        for mode in [1, 2] {
            let mut stage = Stage::default();
            let mut mesh = Mesh::default();
            let mut scene = Scene::new();
            scene.pose.mode = mode;
            scene.update(
                &[
                    Tile { group: 2, cluster: 21, item: 5, ..Default::default() },
                    Tile { group: 1, cluster: 11, item: 5, ..Default::default() },
                    Tile { group: 1, cluster: 11, summary_count: 5, ..Default::default() },
                ],
                1200,
                900,
                &mut [],
            );
            scene.branches = Arc::from([
                Branch { group: 1, id: 1, parent: 0, layout: 4 },
                Branch { group: 1, id: 11, parent: 1, layout: 3 },
                Branch { group: 2, id: 2, parent: 0, layout: 3 },
                Branch { group: 2, id: 21, parent: 2, layout: 4 },
            ]);
            let original = stage.draw(&mut mesh, &scene).0;
            assert!(stage.patches().is_empty());
            let mut uploaded = mesh.vertices.clone();
            for (selected, expected) in [(1, 2), (2, 2), (0, 4)] {
                for (i, tile) in scene.spatial_mut()[..3].iter_mut().enumerate() {
                    tile.current = u32::from(selected == i);
                }
                let frame = stage.draw(&mut mesh, &scene).0;
                assert_eq!(frame.boxes, original.boxes);
                assert_eq!(stage.patches().len(), expected);
                for range in stage.patches() {
                    for (dst, src) in uploaded[range.clone()].iter_mut().zip(&mesh.vertices[range.clone()]) {
                        assert_eq!(dst.position, src.position);
                        *dst = *src;
                    }
                }
                let mut reference = Mesh::default();
                Stage::default().draw(&mut reference, &scene);
                assert_eq!(uploaded, reference.vertices);
                assert!(mesh == reference);
            }
            assert_eq!(stage.builds, 1);
            scene.spatial_mut()[1].status = 1;
            scene.spatial_mut()[0].attention = 1;
            assert!(stage.draw(&mut mesh, &scene).1);
            assert!(stage.patches().is_empty());
        }
    }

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
        scene.update(&tiles, 1200, 900, &mut []);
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
        let before = land.boxes.to_vec();
        for (i, status) in [(0, 2), (1, 1), (2, 3), (1, 0)] {
            scene.spatial_mut()[i].status = status;
            let (snapshot, changed) = stage.draw(&mut mesh, &scene);
            assert!(changed);
            let mut full = Mesh::default();
            let (reference, _) = Stage::default().draw(&mut full, &scene);
            assert_eq!(snapshot.boxes, reference.boxes);
            assert!(mesh == full);
            assert_eq!(&*land.boxes, before);
        }
        assert_eq!((stage.builds, stage.terrain_builds, stage.refreshed), (2, 1, 4));
        scene.spatial_mut()[0].current = 1;
        assert!(stage.draw(&mut mesh, &scene).1);
        assert_eq!((stage.builds, stage.terrain_builds, stage.rails), (2, 1, 1));
        assert_eq!(stage.patches().len(), 2);
        let mut full = Mesh::default();
        Stage::default().draw(&mut full, &scene);
        assert!(mesh == full);
    }
}

#[cfg(test)]
mod observers;

#[cfg(test)]
mod placements;
