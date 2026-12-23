//! Optional Wheelhouse overview underlay. See prism/README.md.
mod cast;
mod motion;
mod targets;
mod terrain;
mod tiles;
mod view;
mod world;
use super::slab;
use glam::{vec3 as v, Vec3};
use prism_world::{Camera, Mesh, Renderer, Sun};
use std::{
    ffi::c_void,
    ptr, slice,
    sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError, TrySendError},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Weak,
    },
    thread,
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
type Wake = extern "C" fn();

/// The host callback is process-wide and never captures a window pointer.
#[derive(Default)]
struct Signal {
    wake: Option<Wake>,
    waiting: AtomicBool,
}
impl Signal {
    fn notify(&self) {
        if let Some(wake) = self.wake {
            wake()
        }
    }
    fn released(&self) {
        if self.waiting.swap(false, Ordering::AcqRel) {
            self.notify()
        }
    }
}

// Drop the texture reference before announcing that a slot may be writable.
struct Lease {
    image: Arc<Texture>,
    _release: Release,
}
struct Release(Weak<Signal>);
impl Drop for Release {
    fn drop(&mut self) {
        if let Some(signal) = self.0.upgrade() {
            signal.released()
        }
    }
}

struct Output {
    replies: SyncSender<Delivery>,
    signal: Arc<Signal>,
}
impl Output {
    fn send(&self, event: Delivery) -> Result<(), ()> {
        self.replies.send(event).map_err(|_| ())?;
        self.signal.notify();
        Ok(())
    }
}

enum Delivery {
    Frame(u64, Arc<Lease>, Option<Snapshot>),
    Full(u64),
    Labels(u64, Snapshot),
}
pub struct Layer {
    scene: Scene,
    spare: [Tiles; 3],
    sent: u64,
    shown: u64,
    jobs: SyncSender<Scene>,
    results: Receiver<Delivery>,
    startup_labels: Option<Snapshot>,
    displayed: Option<Snapshot>,
    signal: Arc<Signal>,
    lease: Option<Arc<Lease>>,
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
            scene: Scene::new(),
            spare: std::array::from_fn(|_| empty_tiles()),
            sent: 0,
            shown: 0,
            jobs,
            results,
            startup_labels: None,
            displayed: None,
            signal: Arc::default(),
            lease: None,
        }
    }
}

fn worker(jobs: Receiver<Scene>, out: Output, options: LayerOptions) -> Result<(), Box<dyn std::error::Error>> {
    let adapter = pollster::block_on(Instance::default().request_adapter(&Default::default()))?;
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let device = d.clone();
    let compiling = thread::Builder::new().name("wheelhouse-prism-pipelines".into()).spawn(move || Renderer::new(&device, format))?;
    let mut first = true;
    let mut mesh = Mesh::default();
    let sun = Sun { direction: v(-0.5, 0.9, 0.35).normalize(), time: 0., speed: 0., shaft: [0.; 4], bend: Default::default() };
    let mut stage = world::Stage::default();
    if options.models {
        stage.enable_models();
    }
    let mut active = MotionProvider::Static;
    // Three host retirement slots plus displayed, awaiting collection and drawing.
    let mut targets = Targets::<Texture, 6>::default();
    let mut project = |stage: &mut world::Stage, mesh: &mut Mesh, s: &Scene| {
        if s.provider != active {
            stage.set_provider(s.provider);
            active = s.provider;
        }
        if s.pose.mode == 0 {
            stage.reset();
            (flat(mesh, s), None, true)
        } else {
            let (frame, changed) = stage.draw(mesh, s);
            (frame.camera, Some(frame), changed)
        }
    };
    // Geometry and label placement are CPU work. Keep one stage through
    // pipeline compilation and the first upload.
    // Keep the first job while pipelines compile. A label snapshot is an
    // intermediate result, never an instruction to resubmit that revision.
    let first_job = jobs.recv().ok();
    if let Some(s) = first_job.as_ref().filter(|s| s.pose.mode != 0 && !compiling.is_finished()) {
        let (_, Some(snapshot), _) = project(&mut stage, &mut mesh, s) else { unreachable!() };
        let _ = out.send(Delivery::Labels(s.rev, snapshot));
    }
    let mut renderer = compiling.join().map_err(|_| "pipeline worker failed")?;
    for mut s in first_job.into_iter().chain(jobs.iter()) {
        if let Ok(new) = jobs.try_recv() {
            s = new;
        }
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
        let texture = if options.pooled {
            // Arm first so a release racing the scan cannot be lost.
            out.signal.waiting.store(true, Ordering::Release);
            let Some(image) = targets.acquire([s.width, s.height], make) else {
                if out.send(Delivery::Full(s.rev)).is_err() {
                    break;
                }
                continue;
            };
            out.signal.waiting.store(false, Ordering::Release);
            image
        } else {
            Arc::new(make())
        };
        let (cam, snapshot, changed) = project(&mut stage, &mut mesh, &s);
        let mut e = d.create_command_encoder(&Default::default());
        if first || changed {
            let mesh = stage.submission(&mesh);
            let patches = stage.patches();
            let patched = !first
                && s.pose.mode != 0
                && !patches.is_empty()
                && patches.iter().all(|range| renderer.refresh_vertices(&q, range.start, &mesh.vertices[range.clone()]));
            if !patched {
                renderer.prepare(&d, &q, &mut e, mesh, sun);
            }
        }
        if !renderer.redraw(&d, &q, &mut e, &texture.create_view(&Default::default()), [s.width, s.height], cam, false) {
            break;
        }
        q.submit([e.finish()]);
        // Publish only an immutable, finished image. The UI never waits for the GPU.
        d.poll(PollType::wait_indefinitely())?;
        first = false;
        let lease = Arc::new(Lease { image: texture, _release: Release(Arc::downgrade(&out.signal)) });
        if out.send(Delivery::Frame(s.rev, lease, snapshot)).is_err() {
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

/// Immutable per-window choices. Motion can change independently via Layer::replace_motion.
#[derive(Clone, Copy, Default)]
pub struct LayerOptions {
    pub pooled: bool,
    pub models: bool,
}

impl Layer {
    /// Start an independent worker. The optional callback may run on another thread.
    pub fn open(options: LayerOptions, wake: Option<extern "C" fn()>) -> Option<Layer> {
        let (jobs, rx) = sync_channel(1);
        // An idle observer may hold both the initial labels and the final image.
        let (tx, results) = sync_channel(2);
        let mut layer = Layer::new(jobs, results);
        layer.signal = Arc::new(Signal { wake, ..Default::default() });
        let tx = Output { replies: tx, signal: layer.signal.clone() };
        thread::Builder::new()
            .name("wheelhouse-prism".into())
            .spawn(move || {
                struct Exit(Option<Wake>);
                impl Drop for Exit {
                    fn drop(&mut self) {
                        if let Some(wake) = self.0 {
                            wake()
                        }
                    }
                }
                // The worker drops its reply sender before this guard wakes the host.
                let _exit = Exit(wake);
                if let Err(e) = worker(rx, tx, options) {
                    eprintln!("Prism unavailable: {e}")
                }
            })
            .ok()?;
        Some(layer)
    }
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
    if layer.scene.pose != pose {
        layer.scene.pose = pose;
        layer.scene.rev += 1;
    }
    layer.scene.publish(tiles, width, height, &mut layer.spare);
    if layer.sent != layer.scene.rev && !layer.signal.waiting.load(Ordering::Acquire) {
        match layer.jobs.try_send(layer.scene.clone()) {
            Ok(()) => {
                layer.sent = layer.scene.rev;
            }
            Err(TrySendError::Disconnected(_)) => return -3,
            Err(TrySendError::Full(_)) => {}
        }
    }
    if layer.shown == layer.scene.rev {
        // A worker can disconnect while the displayed revision is still current.
        // With no outstanding request the reply queue must be empty.
        if matches!(layer.results.try_recv(), Err(TryRecvError::Disconnected)) {
            return -3;
        }
        return 0;
    }
    match layer.results.try_recv() {
        Ok(Delivery::Labels(_rev, snapshot)) => {
            // No lease or shown revision changes until the actual image arrives.
            if layer.lease.is_none() && snapshot.compatible(&layer.scene) {
                layer.startup_labels = Some(snapshot);
            }
            // The frame may already have arrived in the same wakeup.
            layer.signal.notify();
            1
        }
        Ok(Delivery::Full(rev)) => {
            if layer.sent == rev {
                layer.sent = layer.shown;
            }
            if !layer.signal.waiting.load(Ordering::Acquire) {
                layer.signal.notify();
            }
            1
        }
        Ok(Delivery::Frame(rev, t, snapshot))
            if rev == layer.scene.rev || (rev > layer.shown && snapshot.as_ref().is_some_and(|p| p.compatible(&layer.scene))) =>
        {
            let Some(raw) = t.image.as_hal::<Metal>() else { return -1 };
            *texture = ptr::from_ref(raw.raw_handle()).cast();
            drop(raw);
            layer.startup_labels = None;
            layer.displayed = snapshot;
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
    Arc::increment_strong_count(token.cast::<Lease>())
}

/// # Safety
/// Consumes one reference from wh_prism_acquire or wh_prism_hold.
#[no_mangle]
pub unsafe extern "C" fn wh_prism_complete(token: *const c_void) {
    Arc::decrement_strong_count(token.cast::<Lease>())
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
    #[ignore = "requires Metal"]
    fn a_sleeping_host_only_steps_on_delivery_release_or_disconnect() {
        use std::{sync::Mutex, time::Duration};
        static HOST: Mutex<Option<SyncSender<()>>> = Mutex::new(None);
        extern "C" fn wake() {
            if let Some(host) = HOST.lock().unwrap().as_ref() {
                let _ = host.try_send(());
            }
        }
        let (tx, events) = sync_channel(1);
        *HOST.lock().unwrap() = Some(tx);
        let wait = || events.recv_timeout(Duration::from_secs(10)).expect("host was never woken");
        let mut layer = Box::new(Layer::open(LayerOptions { pooled: true, models: false }, Some(wake)).unwrap());
        let step = |layer: &mut Layer, group| {
            let tile = FlatTile { group, ..Default::default() };
            unsafe { wh_prism_step(layer, &tile, 1, 128, 96, &mut ptr::null()) }
        };
        let mut held = Vec::new();
        for group in 1..=6 {
            while step(&mut layer, group) == 1 {
                wait();
            }
            assert_eq!(layer.shown, layer.scene.rev);
            held.push(wh_prism_acquire(&layer));
        }
        while events.try_recv().is_ok() {}
        assert_eq!(step(&mut layer, 7), 1);
        wait();
        assert_eq!(step(&mut layer, 7), 1);
        assert!(layer.signal.waiting.load(Ordering::Acquire));
        let token = held.remove(0);
        unsafe {
            wh_prism_hold(token);
            wh_prism_complete(token);
            assert!(events.try_recv().is_err());
            wh_prism_complete(token);
        }
        wait();
        while step(&mut layer, 7) == 1 {
            wait();
        }
        assert_eq!(layer.shown, layer.scene.rev);
        for token in held {
            unsafe {
                wh_prism_complete(token);
            }
        }
        // Close the producer input while leaving the last image on screen.
        let (closed, _) = sync_channel(1);
        layer.jobs = closed;
        for _ in 0..2 {
            wait();
            if step(&mut layer, 7) == -3 {
                *HOST.lock().unwrap() = None;
                return;
            }
        }
        panic!("disconnect did not wake the idle host");
    }

    #[test]
    #[ignore = "needs two Metal workers and a local GPU"]
    fn late_worker_frame_cannot_displace_a_held_lease_or_reset_a_peer() {
        use std::time::{Duration, Instant};
        fn view() -> Box<Layer> {
            let mut layer = Box::new(Layer::open(LayerOptions { pooled: true, models: false }, None).unwrap());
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
            Box::new(Layer::open(LayerOptions { pooled: true, models: false }, None).unwrap())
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
        // the host path until it consumes Full and makes the revision eligible.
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
        let (jobs, rx) = sync_channel(1);
        let (tx, results) = sync_channel(1);
        let mut layer = Layer::new(jobs, results);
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
        assert!(rx.try_recv().is_err());
        assert!(layer.replace_motion(job.generation, MotionProvider::Cpu));
        let (late, _) = stage.draw(&mut mesh, &job);
        tx.try_send(Delivery::Labels(job.rev, late)).unwrap();
        draw(&mut layer);
        assert_eq!(world::wh_world_pick_generation(&layer, 0, 1), 0);
        assert_eq!(rx.try_recv().unwrap().generation, layer.scene.generation);
    }

    #[test]
    fn pool_pressure_blocks_submission_until_a_reader_releases() {
        let (jobs, rx) = sync_channel(1);
        let (out, results) = sync_channel(1);
        let mut layer = Layer::new(jobs, results);
        let tile = FlatTile::default();
        let signal = layer.signal.clone();
        let mut next = || unsafe { wh_prism_step(&mut layer, &tile, 1, 128, 96, &mut ptr::null()) };
        assert_eq!(next(), 1);
        let rev = rx.try_recv().unwrap().rev;
        signal.waiting.store(true, Ordering::Release);
        out.try_send(Delivery::Full(rev)).unwrap();
        for _ in 0..100 {
            assert_eq!(next(), 1);
        }
        assert!(rx.try_recv().is_err());
        signal.released();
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
