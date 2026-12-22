//! Optional Wheelhouse overview underlay. See prism/README.md.
mod cast;
mod motion;
mod source;
mod targets;
mod terrain;
mod tiles;
mod view;
mod world;
use super::slab;
use glam::{vec3 as v, Vec3};
use prism_world::{Camera, Mesh, Renderer, Sun};
use std::{
    cell::RefCell,
    ffi::c_void,
    io::{stderr, Write},
    ptr, slice,
    sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError, TrySendError},
    sync::{Arc, Weak},
    thread,
    time::Instant,
};
use targets::Targets;
use wgpu::{hal::api::Metal, Extent3d, Instance, PollType, Texture, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages};
pub use world::submit;
use world::{HitBox, LensState, Snapshot};

pub use wheelhouse_core::overview::spatial::{Branch, Tile};
pub const MAX: usize = 512;
pub use tiles::FlatTile;
use tiles::{empty_tiles, Batch, Input, Tiles};

/// Two ways to pose the same hierarchy. The request belongs to one view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MotionProvider {
    Static,
    Cpu,
    Resident,
}

fn next_generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone)]
struct Scene {
    peer: bool,
    generation: u64,
    provider: MotionProvider,
    tiles: Tiles,
    branches: Arc<[Branch]>,
    len: usize,
    width: u32,
    height: u32,
    rev: u64,
    source_revision: u64,
    pose: LensState,
    departure: wheelhouse_core::overview::navigation::Departure,
}
impl Scene {
    fn new() -> Self {
        Self {
            peer: false,
            branches: Arc::default(),
            generation: next_generation(),
            provider: MotionProvider::Static,
            tiles: empty_tiles(),
            len: 0,
            width: 0,
            height: 0,
            rev: 0,
            source_revision: 0,
            pose: LensState::default(),
            departure: None,
        }
    }
    fn spatial(&self) -> &[Tile] {
        let Batch::Spatial(tiles) = self.tiles.view(self.len) else { unreachable!() };
        tiles
    }
    fn flat(&self) -> &[FlatTile] {
        let Batch::Flat(tiles) = self.tiles.view(self.len) else { unreachable!() };
        tiles
    }
    #[cfg(test)]
    fn spatial_mut(&mut self) -> &mut [Tile] {
        let Batch::Spatial(tiles) = Arc::make_mut(&mut self.tiles) else { unreachable!() };
        &mut tiles[..self.len]
    }
    #[cfg(test)]
    fn update(&mut self, tiles: &[Tile], width: u32, height: u32, spare: &mut [Tiles]) {
        self.publish(Batch::Spatial(tiles), width, height, spare)
    }
    fn publish(&mut self, tiles: Input<'_>, width: u32, height: u32, spare: &mut [Tiles]) {
        let content = self.tiles.view(self.len) != tiles;
        if content {
            if Arc::get_mut(&mut self.tiles).is_none() {
                // One queued, one rendering, and briefly a newer frame being
                // coalesced by the worker. Snapshots never retain the input.
                if let Some(slot) = spare.iter_mut().find(|slot| Arc::strong_count(slot) == 1) {
                    std::mem::swap(&mut self.tiles, slot);
                }
            }
            Arc::make_mut(&mut self.tiles).write(tiles);
            self.len = tiles.len();
        }
        if content || self.width != width || self.height != height {
            self.width = width;
            self.height = height;
            self.rev += 1;
        }
    }
}
enum Delivery {
    Frame(u64, Arc<Texture>, Option<Snapshot>),
    Retry(u64),
    Labels(u64, Snapshot),
}
pub struct Layer {
    replay_switch: bool,
    scene: Scene,
    spare: [Tiles; 3],
    sent: u64,
    shown: u64,
    linked: bool,
    pending: Option<Instant>,
    jobs: Arc<SyncSender<Scene>>,
    results: Receiver<Delivery>,
    startup_labels: Option<Snapshot>,
    displayed: Option<Snapshot>,
    lease: Option<Arc<Texture>>,
}

impl Layer {
    /// Use this token when submitting a change after asynchronous preparation.
    pub fn requested_motion(&self) -> (u64, MotionProvider) {
        (self.scene.generation, self.scene.provider)
    }

    /// Reject a stale decision before invalidating anything. The displayed image
    /// is leased until the worker completes a matching replacement.
    pub fn replace_motion(&mut self, expected: u64, next: MotionProvider) -> bool {
        if expected != self.scene.generation {
            return false;
        }
        if self.scene.provider != next {
            self.scene.generation = next_generation();
            self.scene.provider = next;
            self.scene.rev += 1;
        }
        true
    }

    fn new(jobs: SyncSender<Scene>, results: Receiver<Delivery>) -> Self {
        Self {
            replay_switch: false,
            scene: Scene::new(),
            spare: std::array::from_fn(|_| empty_tiles()),
            sent: 0,
            shown: 0,
            linked: false,
            pending: None,
            jobs: Arc::new(jobs),
            results,
            startup_labels: None,
            displayed: None,
            lease: None,
        }
    }
}

// Only the native replay can ask a worker to exit after a successful submission.
fn replay_exit(policy: &str, request: &Scene) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static USED: AtomicBool = AtomicBool::new(false);
    let eligible = policy == "once" || (policy == "zoom" && request.pose.mode != 0 && request.pose.zoom > 1.05);
    policy == "always" || (eligible && !USED.swap(true, Ordering::Relaxed))
}

fn worker(
    jobs: Receiver<Scene>,
    primary: SyncSender<Delivery>,
    secondary: Option<SyncSender<Delivery>>,
    pooled: bool,
    start: Instant,
) -> Result<(), Box<dyn std::error::Error>> {
    let trace = std::env::var_os("WHEELHOUSE_PRISM_TRACE").is_some();
    let exit = std::env::var("WH_PRISM_WORKER_EXIT")
        .ok()
        .filter(|_| std::env::args_os().any(|a| a.to_string_lossy().starts_with("--overview_benchmark:")));
    // The benchmark may hold its first shrinking branch frame in flight. Keep
    // ordinary workers independent of the replay and its timing.
    let mut delay_return = std::env::var_os("WH_PRISM_HOLD_RETURN").is_some()
        && std::env::args_os().any(|a| a.to_string_lossy().starts_with("--overview_benchmark:"));
    let mut delay_resize = std::env::var_os("WH_PRISM_HOLD_RESIZE").is_some()
        && std::env::args_os().any(|a| a.to_string_lossy().starts_with("--overview_benchmark:"));
    let hold_flat = delay_resize && std::env::var("WH_PRISM_HOLD_RESIZE").as_deref() == Ok("flat");
    let mut previous_size = None;
    let entered = start.elapsed();
    let adapter = pollster::block_on(Instance::default().request_adapter(&Default::default()))?;
    let adapter_ready = start.elapsed();
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let device_ready = start.elapsed();
    let format = TextureFormat::Rgba8UnormSrgb;
    let device = d.clone();
    let delayed = std::env::var_os("WH_PRISM_DELAY_PIPELINES").is_some()
        && std::env::args_os().any(|a| a.to_string_lossy().starts_with("--overview_benchmark:"));
    let compiling = thread::Builder::new().name("wheelhouse-prism-pipelines".into()).spawn(move || {
        if delayed {
            thread::sleep(std::time::Duration::from_millis(1600));
        }
        let renderer = Renderer::new(&device, format);
        (renderer, start.elapsed())
    })?;
    let mut first = true;
    let mut mesh = Mesh::default();
    let sun = Sun { direction: v(-0.5, 0.9, 0.35).normalize(), time: 0., speed: 0., shaft: [0.; 4], bend: Default::default() };
    let mut stage = world::Stage::default();
    if std::env::var("WH_WORLD_MODELS").as_deref() == Ok("1") {
        stage.enable_models();
    }
    let mut active = MotionProvider::Static;
    // Three host retirement slots plus displayed, awaiting collection and drawing.
    let mut targets = Targets::<Texture, 6>::default();
    let stats = std::env::var_os("WH_WORLD_STATS").is_some();
    targets.keep_old_extents = stats
        && std::env::var_os("WH_POOL_REFERENCE").is_some()
        && std::env::args_os().any(|a| a.to_string_lossy().starts_with("--overview_benchmark:"));
    // The replay control uses the previous full preparation policy in this same binary.
    stage.reference_updates = stats
        && std::env::var_os("WH_WORLD_REFERENCE").is_some()
        && std::env::args_os().any(|a| a.to_string_lossy().starts_with("--overview_benchmark:"));
    let mut peer_targets = Targets::<Texture, 6>::default();
    let mut shared = world::SharedPose::default();
    let mut project = |stage: &mut world::Stage, mesh: &mut Mesh, s: &Scene| {
        if s.provider != active {
            shared.clear();
            stage.set_provider(s.provider);
            active = s.provider;
        }
        if s.pose.mode == 0 {
            shared.clear();
            stage.reset();
            (flat(mesh, s), None, true)
        } else {
            let (frame, changed) = if secondary.is_some() { shared.draw(stage, mesh, s, trace) } else { stage.draw(mesh, s) };
            (frame.camera, Some(frame), changed)
        }
    };
    // Geometry and label placement are CPU work. Keep one stage through
    // pipeline compilation and the first upload, including both observers.
    let mut first_job = None;
    while !compiling.is_finished() {
        let Ok(s) = jobs.recv() else { break };
        if compiling.is_finished() {
            first_job = Some(s);
            break;
        }
        let out = if s.peer { secondary.as_ref().unwrap() } else { &primary };
        let response = if s.pose.mode == 0 {
            Delivery::Retry(s.rev)
        } else {
            let (_, Some(snapshot), _) = project(&mut stage, &mut mesh, &s) else { unreachable!() };
            Delivery::Labels(s.rev, snapshot)
        };
        if out.send(response).is_err() && secondary.is_none() {
            break;
        }
    }
    let (mut renderer, ready) = compiling.join().map_err(|_| "pipeline worker failed")?;
    for mut s in first_job.into_iter().chain(jobs.iter()) {
        if secondary.is_none() {
            if let Ok(new) = jobs.try_recv() {
                s = new
            }
        }
        let (out, targets) = if s.peer { (secondary.as_ref().unwrap(), &mut peer_targets) } else { (&primary, &mut targets) };
        if !first && exit.as_deref().is_some_and(|policy| replay_exit(policy, &s)) {
            return Err("replay disconnected the worker".into());
        }
        if delay_return && s.pose.mode != 0 && s.pose.previous != 0 && s.pose.branch == 0 && s.pose.blend < 1. {
            delay_return = false;
            eprintln!("Prism holding return rev={}", s.rev);
            thread::sleep(std::time::Duration::from_millis(65));
        }
        let last = previous_size.replace([s.width, s.height]);
        let flat_resize = hold_flat && s.pose.mode == 0 && last.is_some_and(|size| size != [s.width, s.height]);
        if flat_resize || (delay_resize && s.pose.branch != 0 && last.is_some_and(|size| s.width < size[0])) {
            delay_resize = false;
            let held = Instant::now();
            eprintln!("Prism holding resize rev={}", s.rev);
            match std::env::var("WH_PRISM_HOLD_RESIZE").as_deref() {
                Ok("park") => loop {
                    thread::park();
                },
                Ok("flat") => thread::sleep(std::time::Duration::from_millis(1250)),
                Ok("slow") => thread::sleep(std::time::Duration::from_millis(1600)),
                _ => thread::sleep(std::time::Duration::from_millis(300)),
            }
            eprintln!("Prism released resize rev={} elapsed_us={}", s.rev, held.elapsed().as_micros());
        }
        let received = first.then(|| start.elapsed());
        let size = Extent3d { width: s.width, height: s.height, depth_or_array_layers: 1 };
        let make = || {
            d.create_texture(&TextureDescriptor {
                label: Some("Wheelhouse overview"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let texture = if pooled {
            if stats && targets.retired() != 0 {
                eprintln!("Prism retired before acquisition count={} remaining_bytes={}", targets.retired(), 4 * targets.pixels());
            }
            let Some(image) = targets.acquire([s.width, s.height], make) else {
                if out.send(Delivery::Retry(s.rev)).is_err() && secondary.is_none() {
                    break;
                }
                continue;
            };
            if stats {
                // C input traces share this descriptor. Emit the complete line in one write.
                let line = format!(
                    "Prism targets created={} reused={} busy={} rgba_bytes={} peak_rgba_bytes={} size={}x{}\n",
                    targets.created,
                    targets.reused,
                    targets.busy,
                    4 * targets.pixels(),
                    4 * targets.peak_pixels,
                    s.width,
                    s.height
                );
                let _ = stderr().write_all(line.as_bytes());
            }
            image
        } else {
            Arc::new(make())
        };
        let (cam, snapshot, changed) = project(&mut stage, &mut mesh, &s);
        if stats && s.pose.mode != 0 && (changed || first) {
            stage.log_work();
        }
        let mut e = d.create_command_encoder(&Default::default());
        if first || changed {
            let mesh = stage.submission(&mesh);
            let before = renderer.dynamic_mesh_bytes();
            let patches = stage.patches();
            let patched = !first
                && !stage.reference_updates
                && s.pose.mode != 0
                && !patches.is_empty()
                && patches.iter().all(|range| renderer.refresh_vertices(&q, range.start, &mesh.vertices[range.clone()]));
            if !patched {
                renderer.prepare(&d, &q, &mut e, mesh, sun);
            }
            if stats && s.pose.mode != 0 {
                let vertices = if patched { patches.iter().map(|r| r.len()).sum() } else { mesh.vertices.len() };
                eprintln!("World dynamic_bytes={}", renderer.dynamic_mesh_bytes() - before);
                eprintln!("World upload partial={patched} vertices={vertices} total={}", mesh.vertices.len());
            }
        }
        if !renderer.redraw(&d, &q, &mut e, &texture.create_view(&Default::default()), [s.width, s.height], cam, false) {
            break;
        }
        q.submit([e.finish()]);
        let submitted = first.then(|| start.elapsed());
        // Publish only an immutable, finished image. The UI never waits for the GPU.
        d.poll(PollType::wait_indefinitely())?;
        if let (true, Some(input), Some(encoded)) = (trace, received, submitted) {
            let line = format!(
                "Prism startup_us spawn={} adapter={} device={} pipelines={} demand_wait={} encode={} fence={}\n",
                entered.as_micros(),
                (adapter_ready - entered).as_micros(),
                (device_ready - adapter_ready).as_micros(),
                (ready - device_ready).as_micros(),
                (input - ready).as_micros(),
                (encoded - input).as_micros(),
                (start.elapsed() - encoded).as_micros()
            );
            let _ = stderr().write_all(line.as_bytes());
        }
        first = false;
        if out.send(Delivery::Frame(s.rev, texture, snapshot)).is_err() && secondary.is_none() {
            break;
        }
    }
    Ok(())
}

fn flat(mesh: &mut Mesh, s: &Scene) -> Camera {
    let aspect = s.width as f32 / s.height as f32;
    let h = 9. / aspect.max(1.);
    let w = h * aspect;
    mesh.assemblies.clear();
    mesh.vertices.clear();
    mesh.indices.clear();
    slab(mesh, v(0., -0.16, 0.), w * 1.3, h * 1.3, 0.1, v(0.008, 0.016, 0.032), 0.);
    for t in s.flat() {
        let [x, y, r, b] = t.rect;
        let p = v(((x + r) * 0.5 - 0.5) * w, 0., (0.5 - (y + b) * 0.5) * h);
        let size = [(r - x) * w, (b - y) * h];
        // Tint the actual label cell, so split rows never span unrelated tiles.
        let hue = (t.cluster % 360) as f32 * std::f32::consts::TAU / 360.;
        let colour = v(hue.cos(), (hue - 2.094).cos(), (hue + 2.094).cos()) * 0.5 + Vec3::splat(0.5);
        if t.label_bottom > b {
            let depth = (t.label_bottom - b) * h;
            slab(
                mesh,
                p - Vec3::Y * 0.052 - Vec3::Z * ((size[1] + depth) * 0.5),
                size[0] * 1.035,
                depth,
                0.01,
                colour * 0.055 + Vec3::splat(0.009),
                0.,
            );
        }
        let accent = if t.attention != 0 {
            v(1., 0.27, 0.03)
        } else if t.current != 0 {
            v(0.03, 0.9, 0.68)
        } else if t.label_bottom > b || t.summary_count > 1 {
            colour * 0.48
        } else {
            [v(0.08, 0.28, 0.6), v(0.32, 0.16, 0.55), v(0.02, 0.32, 0.43)][(t.group % 3) as usize]
        };
        // A closed cluster has no child tiles. Expose a bounded stack
        // at its lower edge, leaving exact counts to the native label.
        for k in (1..t.summary_count.min(8)).rev() {
            let z = k as f32 / 8.;
            slab(
                mesh,
                p - Vec3::Y * (0.08 + z * 0.04) - Vec3::Z * (size[1] * (0.5 + z * 0.08)),
                size[0] * (1. - z * 0.14),
                size[1] * 0.035,
                0.01,
                accent * (1. - z * 0.65),
                0.08,
            );
        }
        let active = t.current != 0 || t.attention != 0;
        let edge = size[1] * if active { 0.048 } else { 0.016 };
        slab(
            mesh,
            p - Vec3::Y * 0.06,
            size[0] + edge * 2.,
            size[1] + edge * 2.,
            0.06,
            if active { accent } else { accent * 0.28 },
            if active { 0.55 } else { 0.01 },
        );
        // Native chips and summaries can be translucent. Keep the
        // selection colour on the rim even when no preview covers it.
        slab(mesh, p + Vec3::Y * 0.001, size[0], size[1], 0.004, v(0.019, 0.024, 0.033) + accent * 0.028, 0.);
    }
    let fov_y = 0.45f32;
    Camera { eye: v(0., h / (2. * (fov_y * 0.5).tan()), -0.0001), target: Vec3::ZERO, fov_y }
}

#[no_mangle]
pub extern "C" fn wh_prism_new() -> *mut Layer {
    new_layer(false)
}

#[no_mangle]
pub extern "C" fn wh_prism_new_pooled() -> *mut Layer {
    new_layer(true)
}

// Only the isolated two-window benchmark grants a pair. The waiting
// endpoint must never keep a closed window or its render worker alive.
struct Invitation {
    jobs: Weak<SyncSender<Scene>>,
    results: Receiver<Delivery>,
}
thread_local! {
    static REPLAY_PAIR: RefCell<Option<Invitation>> = const { RefCell::new(None) };
}

fn start_layer(pooled: bool, linked: bool) -> Option<Layer> {
    if linked {
        if let Some(peer) = REPLAY_PAIR.take() {
            if let Some(jobs) = peer.jobs.upgrade() {
                let mut layer = Layer::new((*jobs).clone(), peer.results);
                layer.scene.peer = true;
                layer.linked = true;
                return Some(layer);
            }
        }
    }
    let (jobs, rx) = sync_channel(if linked { 2 } else { 1 });
    let (tx, results) = sync_channel(1);
    let mut layer = Layer::new(jobs, results);
    let peer = linked.then(|| {
        let (send, results) = sync_channel(1);
        REPLAY_PAIR.set(Some(Invitation { jobs: Arc::downgrade(&layer.jobs), results }));
        send
    });
    let start = Instant::now();
    thread::Builder::new()
        .name("wheelhouse-prism".into())
        .spawn(move || {
            if let Err(e) = worker(rx, tx, peer, pooled, start) {
                eprintln!("Prism unavailable: {e}")
            }
        })
        .ok()?;
    layer.linked = linked;
    Some(layer)
}

fn new_layer(pooled: bool) -> *mut Layer {
    let linked = pooled
        && std::env::var("WH_PRISM_LINK").as_deref() == Ok("1")
        && std::env::var_os("WH_PEER_INPUT").is_some()
        && std::env::args_os().any(|a| a.to_string_lossy().starts_with("--overview_benchmark:"));
    let Some(mut layer) = start_layer(pooled, linked) else { return ptr::null_mut() };
    layer.scene.provider = match std::env::var("WH_WORLD_LIFT").as_deref() {
        Ok("1") => MotionProvider::Cpu,
        Ok("gpu") => MotionProvider::Resident,
        Ok("swap") if std::env::args_os().any(|a| a.to_string_lossy().starts_with("--overview_benchmark:")) => {
            layer.replay_switch = true;
            MotionProvider::Cpu
        }
        _ => MotionProvider::Static,
    };
    Box::into_raw(Box::new(layer))
}

/// Caller provides an exclusive live layer and a valid tile slice. A returned
/// texture is borrowed until the next call. Retain before encoding on Metal.
#[no_mangle]
pub unsafe extern "C" fn wh_prism_step(
    layer: &mut Layer,
    tiles: *const FlatTile,
    count: usize,
    width: u32,
    height: u32,
    texture: &mut *const c_void,
) -> i32 {
    if tiles.is_null() || count > MAX {
        return -1;
    }
    submit_flat(layer, slice::from_raw_parts(tiles, count), width, height, texture)
}

pub fn submit_flat(layer: &mut Layer, tiles: &[FlatTile], width: u32, height: u32, texture: &mut *const c_void) -> i32 {
    // The layer owns the Metal resource and retains the returned frame.
    unsafe { step(layer, Batch::Flat(tiles), width, height, texture, LensState::default()) }
}

fn admissible(len: usize, width: u32, height: u32) -> bool {
    (1..=MAX).contains(&len) && (32..=2048).contains(&width) && (32..=2048).contains(&height)
}

unsafe fn step(layer: &mut Layer, tiles: Input<'_>, width: u32, height: u32, texture: &mut *const c_void, pose: LensState) -> i32 {
    if !admissible(tiles.len(), width, height) || matches!(tiles, Batch::Flat(_)) != (pose.mode == 0) {
        return -1;
    }
    let mut pose = pose;
    let due = !layer.linked || pose.mode == 0 || source::sample(layer.scene.peer, &mut pose);
    if layer.replay_switch && pose.mode != 0 {
        let next = if pose.branch != 0 { MotionProvider::Resident } else { MotionProvider::Cpu };
        layer.replace_motion(layer.scene.generation, next);
    }
    if layer.scene.pose != pose {
        layer.scene.pose = pose;
        layer.scene.rev += 1;
    }
    layer.scene.publish(tiles, width, height, &mut layer.spare);
    // One outstanding job per linked observer leaves room for its reply
    // even if the UI stops polling that window indefinitely.
    let ready = if let Some(sent) = layer.pending {
        match layer.results.try_recv() {
            Ok(reply) => {
                layer.pending = None;
                if matches!(reply, Delivery::Frame(..)) {
                    eprintln!("Prism received peer={} rev={} wait_us={}", layer.scene.peer, layer.sent, sent.elapsed().as_micros());
                }
                Some(reply)
            }
            Err(TryRecvError::Disconnected) => return -3,
            Err(TryRecvError::Empty) => return 1,
        }
    } else {
        None
    };
    if due && layer.sent != layer.scene.rev {
        match layer.jobs.try_send(layer.scene.clone()) {
            Ok(()) => {
                layer.sent = layer.scene.rev;
                layer.pending = layer.linked.then(Instant::now);
            }
            Err(TrySendError::Disconnected(_)) => return -3,
            Err(TrySendError::Full(_)) => {}
        }
    }
    if layer.shown == layer.scene.rev {
        // A peer can lose the shared device while this camera is idle.
        // With no outstanding request the reply queue must be empty.
        if layer.linked && matches!(layer.results.try_recv(), Err(TryRecvError::Disconnected)) {
            return -3;
        }
        return 0;
    }
    if layer.linked && ready.is_none() {
        return 1;
    }
    match ready.map_or_else(|| layer.results.try_recv(), Ok) {
        Ok(Delivery::Labels(rev, snapshot)) => {
            // No lease or shown revision changes until the actual image arrives.
            if layer.lease.is_none() && snapshot.compatible(&layer.scene) {
                layer.startup_labels = Some(snapshot);
            }
            if layer.sent == rev {
                layer.sent = layer.shown;
            }
            1
        }
        Ok(Delivery::Retry(rev)) => {
            if layer.linked {
                eprintln!("Prism retry peer={} rev={} shown={}", layer.scene.peer, rev, layer.shown);
            }
            if layer.sent == rev {
                layer.sent = layer.shown;
            }
            1
        }
        Ok(Delivery::Frame(rev, t, snapshot))
            if rev == layer.scene.rev || (rev > layer.shown && snapshot.as_ref().is_some_and(|p| p.compatible(&layer.scene))) =>
        {
            let Some(raw) = t.as_hal::<Metal>() else { return -1 };
            *texture = ptr::from_ref(raw.raw_handle()).cast();
            drop(raw);
            if layer.replay_switch && snapshot.is_some() && layer.displayed.as_ref().is_none_or(|s| s.generation != layer.scene.generation)
            {
                eprintln!("Prism committed {:?} generation={} frame={rev}", layer.scene.provider, layer.scene.generation);
            }
            layer.startup_labels = None;
            layer.displayed = snapshot;
            if layer.linked && !layer.scene.peer {
                source::hold(&t);
            }
            layer.lease = Some(t);
            layer.shown = rev;
            if rev == layer.scene.rev {
                2
            } else {
                3
            }
        }
        Err(TryRecvError::Disconnected) => -3,
        _ => 1,
    }
}
/// A host lease can outlive its worker and window. Each Metal command
/// sampling this image holds another reference until completion.
#[no_mangle]
pub extern "C" fn wh_prism_acquire(layer: &Layer) -> *const c_void {
    layer.lease.as_ref().map_or(ptr::null(), |image| Arc::into_raw(image.clone()).cast())
}

/// # Safety
/// The caller holds a live lease returned by wh_prism_acquire.
#[no_mangle]
pub unsafe extern "C" fn wh_prism_hold(token: *const c_void) {
    Arc::increment_strong_count(token.cast::<Texture>())
}

/// # Safety
/// Consumes one reference from wh_prism_acquire or wh_prism_hold.
#[no_mangle]
pub unsafe extern "C" fn wh_prism_complete(token: *const c_void) {
    Arc::decrement_strong_count(token.cast::<Texture>())
}

#[no_mangle]
pub unsafe extern "C" fn wh_prism_free(p: *mut Layer) {
    if !p.is_null() {
        drop(Box::from_raw(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    struct Counter;
    thread_local! {pub(super) static ALLOCS:Cell<usize>=const{Cell::new(0)};}
    #[global_allocator]
    static ALLOC: Counter = Counter;
    unsafe impl GlobalAlloc for Counter {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCS.with(|n| n.set(n.get() + 1));
            System.alloc(layout)
        }
        unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
            System.dealloc(p, layout)
        }
    }
    #[test]
    #[ignore = "needs two Metal workers and a local GPU"]
    fn late_worker_frame_cannot_displace_a_held_lease_or_reset_a_peer() {
        use std::time::{Duration, Instant};
        fn view() -> Box<Layer> {
            let raw = wh_prism_new_pooled();
            assert!(!raw.is_null());
            let mut layer = unsafe { Box::from_raw(raw) };
            assert!(layer.replace_motion(layer.requested_motion().0, MotionProvider::Cpu));
            layer
        }
        fn tick(layer: &mut Layer, yaw: f32) -> i32 {
            let pose = LensState { mode: 1, zoom: 1., yaw, ..Default::default() };
            let tile = Tile { group: 1, cluster: 2, item: 3, ..Default::default() };
            unsafe { step(layer, Batch::Spatial(&[tile]), 160, 128, &mut ptr::null(), pose) }
        }
        fn present(layer: &mut Layer, yaw: f32) {
            let start = Instant::now();
            loop {
                match tick(layer, yaw) {
                    2 => break,
                    1 if start.elapsed() < Duration::from_secs(10) => thread::sleep(Duration::from_millis(2)),
                    other => panic!("worker failed to deliver, status {other}"),
                }
            }
            assert!(layer.displayed.as_ref().unwrap().compatible(&layer.scene));
        }

        let (mut a, mut b) = (view(), view());
        present(&mut a, 0.);
        present(&mut b, 0.25);
        let peer = b.requested_motion();
        let initial = a.requested_motion().0;
        let lease = a.lease.clone().unwrap();
        let shown = a.shown;
        assert!(a.replace_motion(initial, MotionProvider::Resident));
        assert_eq!(tick(&mut a, 0.), 1);
        let late = a.results.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(&late, Delivery::Frame(rev, _, Some(snapshot)) if *rev == a.scene.rev && snapshot.compatible(&a.scene)));
        present(&mut b, 0.75);
        assert_eq!(b.requested_motion(), peer);
        assert!(!a.replace_motion(peer.0, MotionProvider::Cpu));
        assert!(a.replace_motion(a.requested_motion().0, MotionProvider::Cpu));

        // Deliver the old response first through the normal collection path.
        let (tx, mut staged) = sync_channel(1);
        tx.send(late).unwrap();
        std::mem::swap(&mut a.results, &mut staged);
        assert_eq!(tick(&mut a, 0.), 1);
        assert!(matches!(a.results.try_recv(), Err(TryRecvError::Empty)));
        std::mem::swap(&mut a.results, &mut staged);
        assert_eq!(a.shown, shown);
        assert!(Arc::ptr_eq(a.lease.as_ref().unwrap(), &lease));
        assert_eq!(a.displayed.as_ref().unwrap().generation, initial);
        present(&mut a, 0.);
        assert_ne!(a.displayed.as_ref().unwrap().generation, initial);
        assert!(!Arc::ptr_eq(a.lease.as_ref().unwrap(), &lease));
        assert_eq!(tick(&mut b, 0.75), 0);
    }

    #[test]
    #[ignore = "needs two Metal workers and a local GPU"]
    fn held_frames_survive_exhaustion_resize_and_worker_replacement() {
        use std::time::{Duration, Instant};

        struct Read(*const c_void);
        impl Drop for Read {
            fn drop(&mut self) {
                unsafe { wh_prism_complete(self.0) }
            }
        }
        fn layer() -> Box<Layer> {
            let raw = wh_prism_new_pooled();
            assert!(!raw.is_null());
            unsafe { Box::from_raw(raw) }
        }
        fn draw(l: &mut Layer, id: u64, w: u32) -> (*const c_void, Read) {
            let tile = FlatTile { rect: [0.1, 0.1, 0.9, 0.9], group: id, ..Default::default() };
            let start = Instant::now();
            loop {
                let mut raw = ptr::null();
                let result = unsafe { wh_prism_step(l, &tile, 1, w, 96, &mut raw) };
                if result == 2 {
                    assert!(!raw.is_null());
                    let host = Read(wh_prism_acquire(l));
                    assert!(!host.0.is_null());
                    unsafe { wh_prism_hold(host.0) };
                    let command = Read(host.0);
                    drop(host);
                    return (raw, command);
                }
                assert_eq!(result, 1);
                assert!(start.elapsed() < Duration::from_secs(30));
                thread::sleep(Duration::from_millis(2));
            }
        }
        let mut a = layer();
        let mut b = layer();
        let mut reads = Vec::new();
        for i in 1..=6 {
            let frame = draw(&mut a, i, 128);
            assert!(reads.iter().all(|(raw, _)| *raw != frame.0));
            reads.push(frame);
        }
        let b_frame = draw(&mut b, 19, 160);
        let request = FlatTile { rect: [0.1, 0.1, 0.9, 0.9], group: 7, ..Default::default() };
        // A busy pool may answer inside the submitting step. Poll through
        // the host path until it consumes Retry and makes the revision eligible.
        let held = a.shown;
        let start = Instant::now();
        loop {
            assert_eq!(unsafe { wh_prism_step(&mut a, &request, 1, 128, 96, &mut ptr::null()) }, 1);
            assert_eq!(a.shown, held);
            assert_ne!(a.scene.rev, held);
            if a.sent == held {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(2));
        }
        let (free, token) = reads.remove(0);
        drop(token);
        let resumed = draw(&mut a, 7, 128);
        assert_eq!(resumed.0, free);
        drop(a);
        let mut replacement = layer();
        let fresh = draw(&mut replacement, 8, 192);
        assert!(reads.iter().all(|(raw, _)| *raw != fresh.0));
        assert_ne!(fresh.0, b_frame.0);
        let resized = draw(&mut b, 20, 256);
        assert_ne!(resized.0, b_frame.0);
    }

    #[test]
    fn startup_labels_do_not_commit_a_texture_or_revive_stale_geometry() {
        for linked in [false, true] {
            let (jobs, rx) = sync_channel(1);
            let (tx, results) = sync_channel(1);
            let mut layer = Layer::new(jobs, results);
            layer.linked = linked;
            let tile = Tile { group: 1, cluster: 2, item: 3, ..Default::default() };
            let draw = |layer: &mut Layer| {
                let mut raw = ptr::null();
                let pose = LensState { mode: 1, zoom: 1., ..Default::default() };
                assert_eq!(unsafe { step(layer, Batch::Spatial(&[tile]), 160, 128, &mut raw, pose) }, 1);
                assert!(raw.is_null());
                assert!(wh_prism_acquire(layer).is_null());
                assert_eq!(layer.shown, 0);
            };
            let mut stage = world::Stage::default();
            let mut mesh = Mesh::default();
            draw(&mut layer);
            let job = rx.try_recv().unwrap();
            let (labels, _) = stage.draw(&mut mesh, &job);
            tx.try_send(Delivery::Labels(job.rev, labels)).unwrap();
            ALLOCS.set(0);
            draw(&mut layer);
            assert_eq!(ALLOCS.get(), 0);
            assert_eq!(world::wh_world_pick_generation(&layer, 0, 1), job.generation);
            assert!(layer.displayed.is_none());
            assert!(!world::wh_world_hit(&layer, 0.5, 0.5, &mut world::Target::default()));
            draw(&mut layer);
            let resend = rx.try_recv().unwrap();
            assert_eq!(job.rev, resend.rev);
            assert!(layer.replace_motion(job.generation, MotionProvider::Cpu));
            let (late, _) = stage.draw(&mut mesh, &resend);
            tx.try_send(Delivery::Labels(resend.rev, late)).unwrap();
            draw(&mut layer);
            assert_eq!(world::wh_world_pick_generation(&layer, 0, 1), 0);
            assert_eq!(rx.try_recv().unwrap().generation, layer.scene.generation);
        }
    }

    #[test]
    fn retry_resends_the_latest_revision_without_an_input_change() {
        let (jobs, rx) = sync_channel(1);
        let (out, results) = sync_channel(1);
        let mut layer = Layer::new(jobs, results);
        let tile = FlatTile::default();
        let mut next = || unsafe { wh_prism_step(&mut layer, &tile, 1, 128, 96, &mut ptr::null()) };
        assert_eq!(next(), 1);
        let rev = rx.try_recv().unwrap().rev;
        out.try_send(Delivery::Retry(rev)).unwrap();
        assert_eq!(next(), 1);
        assert_eq!(next(), 1);
        assert_eq!(rx.try_recv().unwrap().rev, rev);
    }

    #[test]
    fn camera_jobs_share_immutable_tiles_through_queue_pressure() {
        let (jobs, rx) = sync_channel(1);
        let (_out, results) = sync_channel(1);
        let mut layer = Layer::new(jobs, results);
        let mut tiles = [Tile::default(); MAX];
        let send = |l: &mut Layer, tiles: &[Tile], yaw: f32| unsafe {
            step(l, Batch::Spatial(tiles), 1024, 768, &mut ptr::null(), LensState { mode: 1, yaw, ..Default::default() })
        };
        assert_eq!(send(&mut layer, &tiles, 0.), 1);
        let original = rx.recv().unwrap();
        ALLOCS.set(0);
        for i in 1..=100 {
            assert_eq!(send(&mut layer, &tiles, i as f32), 1);
            assert!(Arc::ptr_eq(&original.tiles, &rx.recv().unwrap().tiles));
        }
        let change = |l: &mut Layer, tiles: &mut [Tile], id| {
            tiles[MAX - 1].item = id;
            assert_eq!(send(l, tiles, 100.), 1);
        };
        change(&mut layer, &mut tiles, 1);
        let worker = rx.recv().unwrap();
        change(&mut layer, &mut tiles, 2);
        change(&mut layer, &mut tiles, 3);
        assert_eq!(rx.recv().unwrap().spatial()[MAX - 1].item, 2);
        assert_eq!(send(&mut layer, &tiles, 100.), 1);
        assert_eq!(rx.recv().unwrap().spatial()[MAX - 1].item, 3);
        assert_eq!(original.spatial()[MAX - 1].item, 0);
        assert_eq!(worker.spatial()[MAX - 1].item, 1);
        assert_eq!(ALLOCS.get(), 0);
        eprintln!("Scene job {} bytes, tile capacity {} bytes", size_of::<Scene>(), size_of::<[Tile; MAX]>());
    }

    #[test]
    fn rejecting_oversize_input_preserves_the_last_frame_and_queue() {
        let (jobs, rx) = sync_channel(1);
        let (_out, results) = sync_channel(1);
        let mut layer = Layer::new(jobs, results);
        let tiles = [FlatTile::default(); MAX + 1];
        for count in [MAX - 1, MAX] {
            for width in [32, 2047, 2048] {
                assert_eq!(submit_flat(&mut layer, &tiles[..count], width, 100, &mut ptr::null()), 1);
                let job = rx.try_recv().unwrap();
                assert_eq!((job.len, job.width), (count, width));
                layer.shown = job.rev;
                for (n, w, h) in [(0, width, 100), (MAX + 1, width, 100), (count, 2049, 100), (count, width, 31), (count, 100, 2049)] {
                    assert_eq!(submit_flat(&mut layer, &tiles[..n], w, h, &mut ptr::null()), -1);
                    assert_eq!((layer.scene.rev, layer.sent, layer.shown), (job.rev, job.rev, job.rev));
                    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
                }
                assert_eq!(submit_flat(&mut layer, &tiles[..count], width, 100, &mut ptr::null()), 0);
            }
        }
    }

    #[test]
    fn changing_projection_with_an_older_job_in_flight_preserves_both_batches() {
        let (jobs, rx) = sync_channel(1);
        let (_out, results) = sync_channel(1);
        let mut layer = Layer::new(jobs, results);
        let mut raw = ptr::null();
        let rect = [FlatTile { group: 3, rect: [0., 0., 1., 0.5], label_bottom: 0.7, ..Default::default() }];
        let subjects = [Tile { group: 3, item: 17, ..Default::default() }];
        let pose = LensState { mode: 1, ..Default::default() };
        let draw = |layer: &mut Layer, raw: &mut _| unsafe { step(layer, Batch::Spatial(&subjects), 256, 128, raw, pose) };
        assert_eq!(submit_flat(&mut layer, &rect, 256, 128, &mut raw), 1);
        let held = rx.recv().unwrap();
        assert_eq!(draw(&mut layer, &mut raw), 1);
        assert_eq!(submit_flat(&mut layer, &rect, 256, 128, &mut raw), 1);
        let pending = rx.recv().unwrap();
        assert_eq!(submit_flat(&mut layer, &rect, 256, 128, &mut raw), 1);
        let restored = rx.recv().unwrap();
        assert!(held.rev < pending.rev && pending.rev < restored.rev);
        assert_eq!(held.flat(), rect);
        assert_eq!(pending.spatial(), subjects);
        assert_eq!(restored.flat(), rect);
        drop((held, pending, restored));
        ALLOCS.set(0);
        for _ in 0..50 {
            assert_eq!(draw(&mut layer, &mut raw), 1);
            assert_eq!(rx.try_recv().unwrap().spatial(), subjects);
            assert_eq!(submit_flat(&mut layer, &rect, 256, 128, &mut raw), 1);
            assert_eq!(rx.try_recv().unwrap().flat(), rect);
        }
        assert_eq!(ALLOCS.get(), 0);
        assert_eq!(std::mem::size_of::<FlatTile>(), 72);
        assert_eq!(std::mem::offset_of!(FlatTile, label_bottom), 36);
        assert_eq!(std::mem::offset_of!(FlatTile, cluster), 40);
        assert!(std::mem::size_of::<Tile>() < std::mem::size_of::<FlatTile>());
    }

    #[test]
    fn overview_ui_path() {
        let (jobs, rx) = sync_channel(1);
        let (_out, results) = sync_channel(1);
        let mut layer = Layer::new(jobs, results);
        let mut parts = [FlatTile::default(); 48];
        let step =
            |l: &mut Layer, tiles: &[FlatTile]| unsafe { wh_prism_step(l, tiles.as_ptr(), tiles.len(), 1024, 768, &mut ptr::null()) };
        assert_eq!(step(&mut layer, &parts), 1);
        layer.shown = rx.recv().unwrap().rev;
        ALLOCS.set(0);
        for _ in 0..1000 {
            assert_eq!(step(&mut layer, &parts), 0);
        }
        let idle = ALLOCS.get();
        ALLOCS.set(0);
        for i in 1..1001 {
            parts[0].group = i;
            assert_eq!(step(&mut layer, &parts), 1);
        }
        let busy = ALLOCS.get();
        assert_eq!(rx.recv().unwrap().flat()[0].group, 1);
        assert_eq!(step(&mut layer, &parts), 1);
        assert_eq!(rx.recv().unwrap().flat()[0].group, 1000);
        eprintln!("1000 UI calls: idle {idle} busy {busy}");
        assert_eq!((idle, busy), (0, 0));
    }
}
