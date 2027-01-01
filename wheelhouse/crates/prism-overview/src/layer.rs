//! One window's overview: a worker that draws, and the image on screen.
use crate::{
    host::Host,
    scene::{flat, next_generation, MotionProvider, Scene},
    targets::Targets,
    tiles::{empty_tiles, Batch, FlatTile, Input, Tiles, MAX},
    world::{self, LensState, Snapshot},
};
use glam::vec3 as v;
use prism_world::{Mesh, Renderer, RendererOptions, SceneUpdate, Sun};
use std::{
    error::Error,
    sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError, TrySendError},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
    thread,
};
use wheelhouse_core::overview::{navigation::Departure, spatial::SpatialInputs};

#[cfg(all(feature = "world-pages", target_os = "macos"))]
mod pages;

pub type Wake = extern "C" fn();

/// The host callback is process-wide and never captures a window pointer.
#[derive(Default)]
pub(crate) struct Signal {
    wake: Option<Wake>,
    waiting: AtomicBool,
    // Two queued replies can share one host wake. Count before sending
    // so even a receiver racing the send can account for its reply.
    pending: AtomicUsize,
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

/// Holds an image for the host, past the worker's or the window's end if need
/// be. Keep one until the GPU has read the image for the last time.
// Drop the image reference before announcing that a slot may be writable.
pub struct Lease<T> {
    image: Arc<T>,
    _release: Release,
}
impl<T> Lease<T> {
    pub fn target(&self) -> &T {
        &self.image
    }
}
struct Release(Weak<Signal>);
impl Drop for Release {
    fn drop(&mut self) {
        if let Some(signal) = self.0.upgrade() {
            signal.released()
        }
    }
}

struct Output<T> {
    replies: SyncSender<Delivery<T>>,
    signal: Arc<Signal>,
}
impl<T> Output<T> {
    fn send(&self, event: Delivery<T>) -> Result<(), ()> {
        if self.signal.wake.is_some() {
            self.signal.pending.fetch_add(1, Ordering::Relaxed);
        }
        self.replies.send(event).map_err(|_| ())?;
        self.signal.notify();
        Ok(())
    }
}

pub(crate) enum Delivery<T> {
    Frame(u64, Arc<Lease<T>>, Option<Snapshot>),
    Full(u64),
    Labels(u64, Snapshot),
}

/// What a submission came to. The C client reads the number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(i32)]
pub enum Step {
    /// The worker is gone. The last image stays valid, and no other will come.
    Lost = -3,
    /// The request was not valid, or the host could not show the image.
    Refused = -1,
    /// The image on screen is this submission's.
    Idle = 0,
    /// The worker has yet to draw this submission. Submit again after a wake.
    Waiting = 1,
    /// This submission's image was shown.
    Current = 2,
    /// An earlier image of the same view was shown. Submit again after a wake.
    Earlier = 3,
}

pub struct Layer<H: Host> {
    pub(crate) scene: Scene,
    pub(crate) spare: [Tiles; 3],
    pub(crate) sent: u64,
    pub(crate) shown: u64,
    // A completed request can be obsolete or blocked by a full target pool.
    // Either proves the worker is responding, even without a new shown image.
    answered: u64,
    pub(crate) jobs: SyncSender<Scene>,
    pub(crate) results: Receiver<Delivery<H::Target>>,
    pub(crate) startup_labels: Option<Snapshot>,
    pub(crate) displayed: Option<Snapshot>,
    pub(crate) signal: Arc<Signal>,
    pub(crate) lease: Option<Arc<Lease<H::Target>>>,
}

impl<H: Host> Layer<H> {
    /// The last completed request while another is still outstanding.
    /// Initial labels leave the image pending. A pool-full reply completes
    /// the request until the host releases a slot and submits again.
    pub fn pending_after(&self) -> Option<u64> {
        // A second reply can sit behind startup labels after a coalesced
        // wake. Let the next drawable consume it before declaring silence.
        (self.sent > self.answered && self.signal.pending.load(Ordering::Acquire) == 0).then_some(self.answered)
    }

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

    pub(crate) fn new(jobs: SyncSender<Scene>, results: Receiver<Delivery<H::Target>>) -> Self {
        Self {
            scene: Scene::new(),
            spare: std::array::from_fn(|_| empty_tiles()),
            sent: 0,
            shown: 0,
            answered: 0,
            jobs,
            results,
            startup_labels: None,
            displayed: None,
            signal: Arc::default(),
            lease: None,
        }
    }
}

// The chart sea is opaque. No overview mode needs stock water, glass,
// capture, guides or study passes. A future layer can still use them on demand.
pub(crate) fn overview_renderer(device: &wgpu::Device, format: wgpu::TextureFormat) -> Renderer {
    Renderer::with_options(device, format, RendererOptions { defer_effects: true, ..Default::default() })
}

/// CPU geometry for observers of one presentation. A group has one cached
/// pose. Keep unrelated performances in separate groups. No device, image,
/// window callback or lease is shared.
#[derive(Default)]
pub struct ObserverGroup {
    prepared: Mutex<Preparation>,
}

#[derive(Default)]
struct Preparation {
    stage: world::Stage,
    mesh: Mesh,
    pose: world::SharedPose,
    recipe: Option<(bool, MotionProvider)>,
    recipe_id: u64,
    version: u64,
}

impl Preparation {
    fn project(&mut self, s: &Scene, models: bool) -> Snapshot {
        if self.recipe != Some((models, s.provider)) {
            self.stage = world::Stage::default();
            self.mesh = Mesh::default();
            if std::env::var("WH_WORLD_BACKDROP").as_deref() == Ok("1") {
                self.stage.enable_resident_backdrop();
            } else if models {
                self.stage.enable_models();
            }
            self.stage.set_provider(s.provider);
            self.stage.start_rehearsal();
            self.recipe = Some((models, s.provider));
            self.recipe_id = next_generation();
            self.pose = world::SharedPose::default();
        }
        let (snapshot, changed) = self.pose.draw(&mut self.stage, &mut self.mesh, s);
        if changed {
            self.version += 1;
        }
        snapshot
    }
}

fn worker<H: Host>(
    mut host: H,
    jobs: Receiver<Scene>,
    out: Output<H::Target>,
    options: LayerOptions,
    group: Option<Arc<ObserverGroup>>,
) -> Result<(), Box<dyn Error>> {
    let (d, q) = host.open()?;
    let format = host.format();
    let device = d.clone();
    let compiling = thread::Builder::new().name("wheelhouse-prism-pipelines".into()).spawn(move || overview_renderer(&device, format))?;
    let trace = std::env::var_os("WHEELHOUSE_PRISM_TRACE").is_some();
    let group = group.unwrap_or_default();
    let mut uploaded = None;
    let mut flat_mesh = Mesh::default();
    let sun = Sun { direction: v(-0.5, 0.9, 0.35).normalize(), time: 0., speed: 0., shaft: [0.; 4], bend: Default::default() };
    // Three host retirement slots plus displayed, awaiting collection and drawing.
    let mut targets = Targets::<H::Target, 6>::default();
    // Geometry and label placement are CPU work. Keep one stage through
    // pipeline compilation and the first upload.
    // Keep the first job while pipelines compile. A label snapshot is an
    // intermediate result, never an instruction to resubmit that revision.
    let first_job = jobs.recv().ok();
    if let Some(s) = first_job.as_ref().filter(|s| s.pose.mode != 0 && !compiling.is_finished()) {
        let snapshot = group.prepared.lock().map_err(|_| "pose worker failed")?.project(s, options.models);
        let _ = out.send(Delivery::Labels(s.rev, snapshot));
    }
    let mut renderer = compiling.join().map_err(|_| "pipeline worker failed")?;
    for mut s in first_job.into_iter().chain(jobs.iter()) {
        if let Ok(new) = jobs.try_recv() {
            s = new;
        }
        let size = [s.width, s.height];
        let target = if options.pooled {
            // Arm first so a release racing the scan cannot be lost.
            out.signal.waiting.store(true, Ordering::Release);
            let Some(image) = targets.acquire(size, || host.target(&d, size))? else {
                if out.send(Delivery::Full(s.rev)).is_err() {
                    break;
                }
                continue;
            };
            out.signal.waiting.store(false, Ordering::Release);
            image
        } else {
            Arc::new(host.target(&d, size)?)
        };
        let mut e = d.create_command_encoder(&Default::default());
        let (cam, snapshot) = if s.pose.mode == 0 {
            let camera = flat(&mut flat_mesh, &s);
            renderer.prepare(&d, &q, &mut e, &flat_mesh, sun);
            uploaded = None;
            (camera, None)
        } else {
            // Serialize CPU edits and recording the upload only. Never wait
            // for another observer's drawable, submission or GPU completion.
            let mut scene = group.prepared.lock().map_err(|_| "pose worker failed")?;
            let frame = scene.project(&s, options.models);
            if trace {
                if let Some(at) = scene.stage.accent_pose {
                    eprintln!(
                        "Prism accent worker={:?} recipe={} pose={} adopted={at}",
                        thread::current().id(),
                        scene.recipe_id,
                        scene.pose.advances
                    );
                }
                eprintln!(
                    "Prism pose worker={:?} recipe={} pose={} version={} revision={} yaw={} upload={}",
                    thread::current().id(),
                    scene.recipe_id,
                    scene.pose.advances,
                    scene.version,
                    s.rev,
                    s.pose.yaw,
                    uploaded != Some(scene.version)
                );
            }
            if uploaded != Some(scene.version) {
                let mesh = scene.stage.submission(&scene.mesh);
                // Each worker owns a different GPU cache. The shared edit is
                // relative to exactly one revision, even for lamp-only changes.
                let edit = if uploaded.is_some() && uploaded == scene.version.checked_sub(1) {
                    scene.stage.update()
                } else {
                    SceneUpdate::Rebuild
                };
                if trace {
                    let backdrop = mesh.assemblies.resolve("background").is_some();
                    #[cfg(feature = "control-study")]
                    let panel = scene.stage.panel_mounted();
                    #[cfg(not(feature = "control-study"))]
                    let panel = false;
                    eprintln!("Prism scenery mode={} backdrop={backdrop} panel={panel}", s.pose.mode);
                }
                renderer.update(&d, &q, &mut e, mesh, sun, edit);
                uploaded = Some(scene.version);
            }
            (frame.camera, Some(frame))
        };
        if !renderer.redraw(&d, &q, &mut e, &host.view(&target), size, cam, false) {
            break;
        }
        // Publish only an immutable, finished image. The UI never waits for the GPU.
        host.finish(&d, &q, e, &target)?;
        let lease = Arc::new(Lease { image: target, _release: Release(Arc::downgrade(&out.signal)) });
        if out.send(Delivery::Frame(s.rev, lease, snapshot)).is_err() {
            break;
        }
    }
    Ok(())
}

/// Immutable per-window choices. Motion can change independently via Layer::replace_motion.
#[derive(Clone, Copy, Default)]
pub struct LayerOptions {
    pub pooled: bool,
    pub models: bool,
}

impl<H: Host> Layer<H> {
    /// Start an independent worker. It calls `wake`, from any thread, whenever
    /// submitting again may have a new result.
    pub fn open(host: H, options: LayerOptions, wake: Option<Wake>) -> Option<Self> {
        Self::start(host, options, wake, None)
    }

    /// Share CPU preparation with other observers of the same source.
    pub fn observe(host: H, options: LayerOptions, wake: Option<Wake>, group: Arc<ObserverGroup>) -> Option<Self> {
        Self::start(host, options, wake, Some(group))
    }

    fn start(host: H, options: LayerOptions, wake: Option<Wake>, group: Option<Arc<ObserverGroup>>) -> Option<Self> {
        let (jobs, rx) = sync_channel(1);
        // An idle observer may hold both the initial labels and the final image.
        let (tx, results) = sync_channel(2);
        let mut layer = Self::new(jobs, results);
        layer.signal = Arc::new(Signal { wake, ..Default::default() });
        let tx = Output { replies: tx, signal: layer.signal.clone() };
        thread::Builder::new()
            .name("wheelhouse-prism".into())
            .spawn(move || {
                struct Exit(Arc<Signal>);
                impl Drop for Exit {
                    fn drop(&mut self) {
                        if self.0.wake.is_some() {
                            // Disconnection may also share the last image's wake.
                            self.0.pending.fetch_add(1, Ordering::Relaxed);
                            self.0.notify()
                        }
                    }
                }
                // The worker drops its reply sender before this guard wakes the host.
                let _exit = Exit(tx.signal.clone());
                if let Err(e) = worker(host, rx, tx, options, group) {
                    eprintln!("Prism unavailable: {e}")
                }
            })
            .ok()?;
        Some(layer)
    }
}

fn admissible(len: usize, width: u32, height: u32) -> bool {
    (1..=MAX).contains(&len) && (32..=2048).contains(&width) && (32..=2048).contains(&height)
}

impl<H: Host> Layer<H> {
    /// The image on screen, to hold for as long as the GPU reads it.
    pub fn lease(&self) -> Option<Arc<Lease<H::Target>>> {
        self.lease.clone()
    }

    pub fn submit_flat(&mut self, tiles: &[FlatTile], width: u32, height: u32, window: &mut H::Window) -> Step {
        self.step(Batch::Flat(tiles), width, height, window, LensState::default())
    }

    /// Submit the window's retained projection. Only owned scene data goes to
    /// the worker. The image is leased until the next accepted result.
    pub fn submit(
        &mut self,
        inputs: &SpatialInputs,
        size: [u32; 2],
        window: &mut H::Window,
        camera: (LensState, Departure),
        source_revision: u64,
    ) -> Step {
        self.submit_to(inputs, size, Some(window), camera, source_revision)
    }

    /// Without a drawable, update scene identity to reject obsolete picks.
    /// Keep the displayed lease and any queued replies until admission.
    pub fn submit_to(
        &mut self,
        inputs: &SpatialInputs,
        [width, height]: [u32; 2],
        window: Option<&mut H::Window>,
        (pose, departure): (LensState, Departure),
        source_revision: u64,
    ) -> Step {
        // A rejected request must not change the active branch table or
        // invalidate picks on a presentation that is still on screen.
        if pose.mode == 0
            || inputs.revision() != Some(source_revision)
            || inputs.branches().is_empty()
            || !admissible(inputs.tiles().len(), width, height)
        {
            return Step::Refused;
        }
        if self.scene.departure != departure {
            self.scene.departure = departure;
            self.scene.rev += 1;
        }
        if self.scene.source_revision != source_revision {
            self.scene.source_revision = source_revision;
            self.scene.rev += 1;
        }
        let nodes = inputs.branches();
        if self.scene.branches.as_ref() != nodes {
            self.scene.branches = Arc::from(nodes);
            self.scene.rev += 1;
        }
        self.step_to(Batch::Spatial(inputs.tiles()), width, height, window, pose)
    }

    /// Requested revision, retained revision and branch available for picking.
    /// Startup labels alone do not establish a displayed image.
    pub fn spatial_progress(&self) -> (u64, u64, u64) {
        let (shown, branch) = self.displayed.as_ref().map_or((0, 0), |view| (self.shown, view.branch));
        (self.scene.rev, shown, branch)
    }

    fn step(&mut self, tiles: Input<'_>, width: u32, height: u32, window: &mut H::Window, pose: LensState) -> Step {
        self.step_to(tiles, width, height, Some(window), pose)
    }

    fn step_to(&mut self, tiles: Input<'_>, width: u32, height: u32, window: Option<&mut H::Window>, pose: LensState) -> Step {
        if !admissible(tiles.len(), width, height) || matches!(tiles, Batch::Flat(_)) != (pose.mode == 0) {
            return Step::Refused;
        }
        if self.scene.pose != pose {
            self.scene.pose = pose;
            self.scene.rev += 1;
        }
        self.scene.publish(tiles, width, height, &mut self.spare);
        let Some(window) = window else { return Step::Waiting };
        if self.sent != self.scene.rev && !self.signal.waiting.load(Ordering::Acquire) {
            match self.jobs.try_send(self.scene.clone()) {
                Ok(()) => {
                    // The same revision can be resubmitted after backpressure.
                    if self.answered >= self.scene.rev {
                        self.answered = self.shown;
                    }
                    self.sent = self.scene.rev;
                }
                Err(TrySendError::Disconnected(_)) => return Step::Lost,
                Err(TrySendError::Full(_)) => {}
            }
        }
        let reply = self.results.try_recv();
        if let Ok(Delivery::Full(rev) | Delivery::Frame(rev, ..)) = &reply {
            self.answered = *rev;
        }
        // Consume at most one image per drawable. If another is queued
        // (or the worker has exited), guarantee another opportunity to poll.
        if reply.is_ok() && self.signal.wake.is_some() && self.signal.pending.fetch_sub(1, Ordering::Relaxed) > 1 {
            self.signal.notify();
        }
        match reply {
            Err(TryRecvError::Empty) if self.shown == self.scene.rev => Step::Idle,
            Ok(Delivery::Labels(_rev, snapshot)) => {
                // No lease or shown revision changes until the actual image arrives.
                if self.lease.is_none() && snapshot.compatible(&self.scene) {
                    self.startup_labels = Some(snapshot);
                }
                Step::Waiting
            }
            Ok(Delivery::Full(rev)) => {
                if self.sent == rev {
                    self.sent = self.shown;
                }
                if !self.signal.waiting.load(Ordering::Acquire) {
                    self.signal.notify();
                }
                Step::Waiting
            }
            Ok(Delivery::Frame(rev, t, snapshot))
                if rev == self.scene.rev || (rev > self.shown && snapshot.as_ref().is_some_and(|p| p.compatible(&self.scene))) =>
            {
                if !H::show(t.target(), window) {
                    // Let the next submission ask for this revision again.
                    self.sent = self.shown;
                    return Step::Refused;
                }
                self.startup_labels = None;
                self.displayed = snapshot;
                self.lease = Some(t);
                self.shown = rev;
                if rev == self.scene.rev {
                    Step::Current
                } else {
                    Step::Earlier
                }
            }
            Err(TryRecvError::Disconnected) => Step::Lost,
            _ => Step::Waiting,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{on_each_host, Headless, TestHost, PATIENCE};
    use rigging_alloc::allocations;
    use wheelhouse_core::overview::spatial::{Branch, Tile};
    on_each_host!(observers_share_only_the_pose_and_keep_independent_images);
    fn observers_share_only_the_pose_and_keep_independent_images<H: TestHost>() {
        use std::time::{Duration, Instant};
        let group = Arc::new(ObserverGroup::default());
        let open = || {
            let mut layer = Layer::observe(H::host(), LayerOptions { pooled: true, models: false }, None, group.clone()).unwrap();
            assert!(layer.replace_motion(layer.requested_motion().0, MotionProvider::Cpu));
            layer.scene.branches =
                Arc::from([Branch { group: 1, id: 1, parent: 0, layout: 0 }, Branch { group: 1, id: 2, parent: 1, layout: 0 }]);
            layer
        };
        let mut a = open();
        let show = |layer: &mut Layer<H>, yaw, width, item, blend| {
            let tile = Tile { group: 1, cluster: 2, item, ..Default::default() };
            let pose = LensState { mode: 1, zoom: 1., pitch: 0.7, yaw, target: 1, branch: 2, blend, ..Default::default() };
            let start = Instant::now();
            let mut window = H::window();
            loop {
                match layer.step(Batch::Spatial(&[tile]), width, 128, &mut window, pose) {
                    Step::Waiting if start.elapsed() < PATIENCE => thread::sleep(Duration::from_millis(2)),
                    Step::Current => break,
                    other => panic!("observer failed {other:?}"),
                }
            }
            assert_ne!(window, H::window());
            let frame = layer.displayed.as_ref().unwrap();
            assert!(frame.compatible(&layer.scene));
            assert!(frame.boxes.iter().any(|b| b.item == item));
            (window, frame.camera.eye, frame.boxes.clone())
        };
        let start = show(&mut a, 0., 160, 3, 0.);
        let first = show(&mut a, 0., 160, 3, 0.5);
        assert_ne!(start.2, first.2);
        let mut b = open();
        let second = show(&mut b, 0.5, 192, 3, 0.5);
        assert_ne!(first.0, second.0);
        assert_ne!(first.1, second.1);
        assert!(Arc::ptr_eq(&first.2, &second.2));
        {
            let prepared = group.prepared.lock().unwrap();
            assert_eq!((prepared.pose.advances, prepared.version), (2, 2));
        }
        // One prepared mesh, two window-local revisions. Skip two versions.
        show(&mut a, 0., 160, 4, 0.8);
        show(&mut a, 0., 160, 5, 1.);
        assert!(Arc::ptr_eq(&second.2, &b.displayed.as_ref().unwrap().boxes));
        drop(a);
        show(&mut b, 0.6, 192, 5, 1.);
        {
            let prepared = group.prepared.lock().unwrap();
            assert_eq!((prepared.pose.advances, prepared.version), (4, 4));
        }
        let allocated = allocations(|| {
            let tile = Tile { group: 1, cluster: 2, item: 5, ..Default::default() };
            let pose = b.scene.pose;
            let idle = b.step(Batch::Spatial(&[tile]), 192, 128, &mut H::window(), pose);
            assert_eq!(idle, Step::Idle);
        });
        assert_eq!(allocated, 0);
        // A host can hold the final image without keeping either worker or the pose alive.
        let retired = Arc::downgrade(&group);
        let image = b.lease().unwrap();
        drop(b);
        drop(group);
        let start = Instant::now();
        while retired.upgrade().is_some() {
            assert!(start.elapsed() < PATIENCE, "observer group still retained");
            thread::sleep(Duration::from_millis(2));
        }
        drop(image);
    }

    on_each_host!(a_coalesced_wake_cannot_strand_the_final_image);
    fn a_coalesced_wake_cannot_strand_the_final_image<H: TestHost>() {
        use std::sync::Mutex;
        static HOST: Mutex<Option<SyncSender<()>>> = Mutex::new(None);
        extern "C" fn wake() {
            if let Some(host) = HOST.lock().unwrap().as_ref() {
                let _ = host.try_send(());
            }
        }
        static SERIAL: Mutex<()> = Mutex::new(());
        let _serial = SERIAL.lock().unwrap();
        let (tx, events) = sync_channel(2);
        *HOST.lock().unwrap() = Some(tx);
        let mut layer = Layer::open(H::host(), LayerOptions { pooled: true, models: false }, Some(wake)).unwrap();
        let step = |layer: &mut Layer<H>, group| {
            let tile = FlatTile { group, ..Default::default() };
            layer.submit_flat(&[tile], 128, 96, &mut H::window())
        };
        // The host services both notifications in one UI pass. Neither
        // input nor a running animation will wake it after this point.
        for group in [1, 2] {
            assert_eq!(layer.without_replies(|l| step(l, group)), Step::Waiting);
            events.recv_timeout(PATIENCE).unwrap();
        }
        assert_eq!(step(&mut layer, 2), Step::Waiting);
        events.try_recv().expect("second reply stranded behind a stale frame");
        assert_eq!(step(&mut layer, 2), Step::Current);
        assert_eq!(layer.shown, layer.scene.rev);
        assert!(events.try_recv().is_err(), "idle host kept awake");
        // Finish the process-wide callback before installing the next host.
        drop(layer);
        events.recv_timeout(PATIENCE).unwrap();
        *HOST.lock().unwrap() = None;
    }

    on_each_host!(a_sleeping_host_only_steps_on_delivery_release_or_disconnect);
    fn a_sleeping_host_only_steps_on_delivery_release_or_disconnect<H: TestHost>() {
        use std::sync::Mutex;
        static HOST: Mutex<Option<SyncSender<()>>> = Mutex::new(None);
        extern "C" fn wake() {
            if let Some(host) = HOST.lock().unwrap().as_ref() {
                let _ = host.try_send(());
            }
        }
        let (tx, events) = sync_channel(1);
        *HOST.lock().unwrap() = Some(tx);
        let wait = || events.recv_timeout(PATIENCE).expect("host was never woken");
        let mut layer = Layer::open(H::host(), LayerOptions { pooled: true, models: false }, Some(wake)).unwrap();
        let step = |layer: &mut Layer<H>, group| {
            let tile = FlatTile { group, ..Default::default() };
            layer.submit_flat(&[tile], 128, 96, &mut H::window())
        };
        let mut held = Vec::new();
        for group in 1..=6 {
            while step(&mut layer, group) == Step::Waiting {
                wait();
            }
            assert_eq!(layer.shown, layer.scene.rev);
            held.push(layer.lease().unwrap());
        }
        while events.try_recv().is_ok() {}
        assert_eq!(step(&mut layer, 7), Step::Waiting);
        wait();
        assert_eq!(step(&mut layer, 7), Step::Waiting);
        assert!(layer.signal.waiting.load(Ordering::Acquire));
        let lease = held.remove(0);
        drop(lease.clone());
        assert!(events.try_recv().is_err());
        drop(lease);
        wait();
        while step(&mut layer, 7) == Step::Waiting {
            wait();
        }
        assert_eq!(layer.shown, layer.scene.rev);
        drop(held);
        // Close the producer input while leaving the last image on screen.
        let (closed, _) = sync_channel(1);
        layer.jobs = closed;
        for _ in 0..2 {
            wait();
            if step(&mut layer, 7) == Step::Lost {
                *HOST.lock().unwrap() = None;
                return;
            }
        }
        panic!("disconnect did not wake the idle host");
    }

    on_each_host!(late_worker_frame_cannot_displace_a_held_lease_or_reset_a_peer);
    fn late_worker_frame_cannot_displace_a_held_lease_or_reset_a_peer<H: TestHost>() {
        use std::time::{Duration, Instant};
        fn view<H: TestHost>() -> Layer<H> {
            let mut layer = Layer::open(H::host(), LayerOptions { pooled: true, models: false }, None).unwrap();
            assert!(layer.replace_motion(layer.requested_motion().0, MotionProvider::Cpu));
            layer
        }
        fn tick<H: TestHost>(layer: &mut Layer<H>, yaw: f32) -> Step {
            let pose = LensState { mode: 1, zoom: 1., yaw, ..Default::default() };
            let tile = Tile { group: 1, cluster: 2, item: 3, ..Default::default() };
            layer.step(Batch::Spatial(&[tile]), 160, 128, &mut H::window(), pose)
        }
        fn present<H: TestHost>(layer: &mut Layer<H>, yaw: f32) {
            let start = Instant::now();
            loop {
                match tick(layer, yaw) {
                    Step::Current => break,
                    Step::Waiting if start.elapsed() < PATIENCE => thread::sleep(Duration::from_millis(2)),
                    other => panic!("worker failed to deliver, status {other:?}"),
                }
            }
            assert!(layer.displayed.as_ref().unwrap().compatible(&layer.scene));
        }

        let (mut a, mut b) = (view::<H>(), view::<H>());
        present(&mut a, 0.);
        present(&mut b, 0.25);
        let peer = b.requested_motion();
        let initial = a.requested_motion().0;
        let lease = a.lease.clone().unwrap();
        let shown = a.shown;
        assert!(a.replace_motion(initial, MotionProvider::Resident));
        assert_eq!(a.without_replies(|a| tick(a, 0.)), Step::Waiting);
        let late = a.results.recv_timeout(PATIENCE).unwrap();
        assert!(matches!(&late, Delivery::Frame(rev, _, Some(snapshot)) if *rev == a.scene.rev && snapshot.compatible(&a.scene)));
        let (tx, mut staged) = sync_channel(1);
        tx.send(late).unwrap();
        std::mem::swap(&mut a.results, &mut staged);
        let pose = LensState { mode: 1, zoom: 1., ..Default::default() };
        let tile = Tile { group: 1, cluster: 2, item: 3, ..Default::default() };
        assert_eq!(a.step_to(Batch::Spatial(&[tile]), 160, 128, None, pose), Step::Waiting);
        present(&mut b, 0.75);
        assert_eq!(a.shown, shown);
        assert!(Arc::ptr_eq(a.lease.as_ref().unwrap(), &lease));
        assert_eq!(a.pick_generation(0, 1), 0);
        assert!(matches!(tx.try_send(Delivery::Full(0)), Err(TrySendError::Full(_))));
        assert_eq!(b.requested_motion(), peer);
        assert!(!a.replace_motion(peer.0, MotionProvider::Cpu));
        assert!(a.replace_motion(a.requested_motion().0, MotionProvider::Cpu));

        // The queued response predates the second replacement.
        assert_eq!(tick(&mut a, 0.), Step::Waiting);
        assert!(matches!(a.results.try_recv(), Err(TryRecvError::Empty)));
        std::mem::swap(&mut a.results, &mut staged);
        assert_eq!(a.shown, shown);
        assert!(Arc::ptr_eq(a.lease.as_ref().unwrap(), &lease));
        assert_eq!(a.displayed.as_ref().unwrap().generation, initial);
        present(&mut a, 0.);
        assert_ne!(a.displayed.as_ref().unwrap().generation, initial);
        assert!(!Arc::ptr_eq(a.lease.as_ref().unwrap(), &lease));
        assert_eq!(tick(&mut b, 0.75), Step::Idle);
    }

    on_each_host!(held_frames_survive_exhaustion_resize_and_worker_replacement);
    fn held_frames_survive_exhaustion_resize_and_worker_replacement<H: TestHost>() {
        use std::time::{Duration, Instant};

        type Read<H> = Arc<Lease<<H as Host>::Target>>;
        fn layer<H: TestHost>() -> Layer<H> {
            Layer::open(H::host(), LayerOptions { pooled: true, models: false }, None).unwrap()
        }
        fn draw<H: TestHost>(l: &mut Layer<H>, id: u64, w: u32) -> (H::Window, Read<H>) {
            let tile = FlatTile { rect: [0.1, 0.1, 0.9, 0.9], group: id, ..Default::default() };
            let start = Instant::now();
            loop {
                let mut shown = H::window();
                let result = l.submit_flat(&[tile], w, 96, &mut shown);
                if result == Step::Current {
                    assert_ne!(shown, H::window());
                    return (shown, l.lease().unwrap());
                }
                assert_eq!(result, Step::Waiting);
                assert!(start.elapsed() < PATIENCE);
                thread::sleep(Duration::from_millis(2));
            }
        }
        let mut a = layer::<H>();
        let mut b = layer::<H>();
        let mut reads = Vec::new();
        for i in 1..=6 {
            let frame = draw(&mut a, i, 128);
            assert!(reads.iter().all(|(shown, _)| *shown != frame.0));
            reads.push(frame);
        }
        let b_frame = draw(&mut b, 19, 160);
        let request = FlatTile { rect: [0.1, 0.1, 0.9, 0.9], group: 7, ..Default::default() };
        // A busy pool may answer inside the submitting step. Poll through
        // the host path until it consumes Full and makes the revision eligible.
        let held = a.shown;
        let start = Instant::now();
        loop {
            assert_eq!(a.submit_flat(&[request], 128, 96, &mut H::window()), Step::Waiting);
            assert_eq!(a.shown, held);
            assert_ne!(a.scene.rev, held);
            if a.sent == held {
                break;
            }
            assert!(start.elapsed() < PATIENCE);
            thread::sleep(Duration::from_millis(2));
        }
        let (free, lease) = reads.remove(0);
        drop(lease);
        let resumed = draw(&mut a, 7, 128);
        assert_eq!(resumed.0, free);
        drop(a);
        let mut replacement = layer::<H>();
        let fresh = draw(&mut replacement, 8, 192);
        assert!(reads.iter().all(|(shown, _)| *shown != fresh.0));
        assert_ne!(fresh.0, b_frame.0);
        let resized = draw(&mut b, 20, 256);
        assert_ne!(resized.0, b_frame.0);
    }

    #[test]
    fn an_image_the_host_could_not_show_commits_nothing_and_is_drawn_again() {
        use std::time::{Duration, Instant};
        let mut layer = Layer::open(Headless, LayerOptions { pooled: true, models: false }, None).unwrap();
        let tile = Tile { group: 1, cluster: 1, item: 3, ..Default::default() };
        layer.scene.branches = Arc::from([Branch { group: 1, id: 1, parent: 0, layout: 0 }]);
        let pose = LensState { mode: 1, zoom: 1., pitch: 0.7, ..Default::default() };
        let mut present = |window: &mut usize| {
            let start = Instant::now();
            loop {
                let step = layer.step(Batch::Spatial(&[tile]), 160, 128, window, pose);
                if step != Step::Waiting {
                    let picks = (0..=20).any(|x| (0..=20).any(|y| layer.hit(x as f32 / 20., y as f32 / 20.).is_some()));
                    return (step, layer.lease().is_some(), layer.spatial_progress().1, picks);
                }
                assert!(start.elapsed() < PATIENCE);
                thread::sleep(Duration::from_millis(2));
            }
        };
        assert_eq!(present(&mut Headless::CLOSED.clone()), (Step::Refused, false, 0, false));
        let mut window = 0;
        let (step, leased, shown, picks) = present(&mut window);
        assert_eq!((step, leased, picks), (Step::Current, true, true));
        assert!(shown > 0 && window != 0);
    }

    #[test]
    fn startup_labels_do_not_commit_a_texture_or_revive_stale_geometry() {
        let (jobs, rx) = sync_channel(1);
        let (tx, results) = sync_channel(1);
        let mut layer = Layer::<Headless>::new(jobs, results);
        let tile = Tile { group: 1, cluster: 2, item: 3, ..Default::default() };
        let draw = |layer: &mut Layer<Headless>| {
            let mut window = 0;
            let pose = LensState { mode: 1, zoom: 1., ..Default::default() };
            assert_eq!(layer.step(Batch::Spatial(&[tile]), 160, 128, &mut window, pose), Step::Waiting);
            assert_eq!(window, 0);
            assert!(layer.lease().is_none());
            assert_eq!(layer.shown, 0);
        };
        let mut stage = world::Stage::default();
        let mut mesh = Mesh::default();
        draw(&mut layer);
        let job = rx.try_recv().unwrap();
        let (labels, _) = stage.draw(&mut mesh, &job);
        tx.try_send(Delivery::Labels(job.rev, labels)).unwrap();
        assert_eq!(allocations(|| draw(&mut layer)), 0);
        assert_eq!(layer.pending_after(), Some(0));
        assert_eq!(layer.pick_generation(0, 1), job.generation);
        assert!(layer.displayed.is_none());
        assert!(layer.hit(0.5, 0.5).is_none());
        draw(&mut layer);
        assert!(rx.try_recv().is_err());
        assert!(layer.replace_motion(job.generation, MotionProvider::Cpu));
        let (late, _) = stage.draw(&mut mesh, &job);
        tx.try_send(Delivery::Labels(job.rev, late)).unwrap();
        draw(&mut layer);
        assert_eq!(layer.pick_generation(0, 1), 0);
        assert_eq!(rx.try_recv().unwrap().generation, layer.scene.generation);
    }

    #[test]
    fn silence_tracks_replies_across_coalescing_and_pool_retries() {
        extern "C" fn wake() {}
        let (jobs, rx) = sync_channel(1);
        let (tx, results) = sync_channel(2);
        let mut layer = Layer::<Headless>::new(jobs, results);
        layer.signal = Arc::new(Signal { wake: Some(wake), ..Default::default() });
        let out = Output { replies: tx, signal: layer.signal.clone() };
        let tile = Tile { group: 1, cluster: 2, item: 3, ..Default::default() };
        let draw = |l: &mut Layer<Headless>, yaw| {
            let pose = LensState { mode: 1, zoom: 1., yaw, ..Default::default() };
            assert_eq!(l.step(Batch::Spatial(&[tile]), 160, 128, &mut 0, pose), Step::Waiting);
        };
        draw(&mut layer, 0.);
        let job = rx.recv().unwrap();
        draw(&mut layer, 1.);
        let next = rx.recv().unwrap();
        assert_eq!(layer.pending_after(), Some(0));
        let (labels, _) = world::Stage::default().draw(&mut Mesh::default(), &job);
        out.send(Delivery::Labels(job.rev, labels)).unwrap();
        out.send(Delivery::Full(job.rev)).unwrap();
        draw(&mut layer, 1.);
        assert_eq!(layer.pending_after(), None);
        draw(&mut layer, 1.);
        assert_eq!(layer.pending_after(), Some(job.rev));
        layer.signal.waiting.store(true, Ordering::Release);
        out.send(Delivery::Full(next.rev)).unwrap();
        draw(&mut layer, 1.);
        assert_eq!(layer.pending_after(), None);
        layer.signal.released();
        draw(&mut layer, 1.);
        assert_eq!(rx.recv().unwrap().rev, next.rev);
        assert!(layer.pending_after().is_some());
    }

    #[test]
    fn pool_pressure_blocks_submission_until_a_reader_releases() {
        let (jobs, rx) = sync_channel(1);
        let (out, results) = sync_channel(1);
        let mut layer = Layer::<Headless>::new(jobs, results);
        let tile = FlatTile::default();
        let signal = layer.signal.clone();
        let mut next = || layer.submit_flat(&[tile], 128, 96, &mut 0);
        assert_eq!(next(), Step::Waiting);
        let rev = rx.try_recv().unwrap().rev;
        signal.waiting.store(true, Ordering::Release);
        out.try_send(Delivery::Full(rev)).unwrap();
        for _ in 0..100 {
            assert_eq!(next(), Step::Waiting);
        }
        assert!(rx.try_recv().is_err());
        signal.released();
        assert_eq!(next(), Step::Waiting);
        assert_eq!(next(), Step::Waiting);
        assert_eq!(rx.try_recv().unwrap().rev, rev);
    }

    #[test]
    fn camera_jobs_share_immutable_tiles_through_queue_pressure() {
        let (jobs, rx) = sync_channel(1);
        let (_out, results) = sync_channel(1);
        let mut layer = Layer::<Headless>::new(jobs, results);
        let mut tiles = [Tile::default(); MAX];
        let send = |l: &mut Layer<Headless>, tiles: &[Tile], yaw: f32| {
            l.step(Batch::Spatial(tiles), 1024, 768, &mut 0, LensState { mode: 1, yaw, ..Default::default() })
        };
        assert_eq!(send(&mut layer, &tiles, 0.), Step::Waiting);
        let original = rx.recv().unwrap();
        let allocated = allocations(|| {
            for i in 1..=100 {
                assert_eq!(send(&mut layer, &tiles, i as f32), Step::Waiting);
                assert!(Arc::ptr_eq(&original.tiles, &rx.recv().unwrap().tiles));
            }
            let change = |l: &mut Layer<Headless>, tiles: &mut [Tile], id| {
                tiles[MAX - 1].item = id;
                assert_eq!(send(l, tiles, 100.), Step::Waiting);
            };
            change(&mut layer, &mut tiles, 1);
            let worker = rx.recv().unwrap();
            change(&mut layer, &mut tiles, 2);
            change(&mut layer, &mut tiles, 3);
            assert_eq!(rx.recv().unwrap().spatial()[MAX - 1].item, 2);
            assert_eq!(send(&mut layer, &tiles, 100.), Step::Waiting);
            assert_eq!(rx.recv().unwrap().spatial()[MAX - 1].item, 3);
            assert_eq!(original.spatial()[MAX - 1].item, 0);
            assert_eq!(worker.spatial()[MAX - 1].item, 1);
        });
        assert_eq!(allocated, 0);
        eprintln!("Scene job {} bytes, tile capacity {} bytes", size_of::<Scene>(), size_of::<[Tile; MAX]>());
    }

    #[test]
    fn rejecting_oversize_input_preserves_the_last_frame_and_queue() {
        let (jobs, rx) = sync_channel(1);
        let (_out, results) = sync_channel(1);
        let mut layer = Layer::<Headless>::new(jobs, results);
        let tiles = [FlatTile::default(); MAX + 1];
        for count in [MAX - 1, MAX] {
            for width in [32, 2047, 2048] {
                assert_eq!(layer.submit_flat(&tiles[..count], width, 100, &mut 0), Step::Waiting);
                let job = rx.try_recv().unwrap();
                assert_eq!((job.len, job.width), (count, width));
                layer.shown = job.rev;
                for (n, w, h) in [(0, width, 100), (MAX + 1, width, 100), (count, 2049, 100), (count, width, 31), (count, 100, 2049)] {
                    assert_eq!(layer.submit_flat(&tiles[..n], w, h, &mut 0), Step::Refused);
                    assert_eq!((layer.scene.rev, layer.sent, layer.shown), (job.rev, job.rev, job.rev));
                    assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
                }
                assert_eq!(layer.submit_flat(&tiles[..count], width, 100, &mut 0), Step::Idle);
            }
        }
    }

    #[test]
    fn changing_projection_with_an_older_job_in_flight_preserves_both_batches() {
        let (jobs, rx) = sync_channel(1);
        let (_out, results) = sync_channel(1);
        let mut layer = Layer::<Headless>::new(jobs, results);
        let rect = [FlatTile { group: 3, rect: [0., 0., 1., 0.5], label_bottom: 0.7, ..Default::default() }];
        let subjects = [Tile { group: 3, item: 17, ..Default::default() }];
        let pose = LensState { mode: 1, ..Default::default() };
        let draw = |layer: &mut Layer<Headless>| layer.step(Batch::Spatial(&subjects), 256, 128, &mut 0, pose);
        assert_eq!(layer.submit_flat(&rect, 256, 128, &mut 0), Step::Waiting);
        let held = rx.recv().unwrap();
        assert_eq!(draw(&mut layer), Step::Waiting);
        assert_eq!(layer.submit_flat(&rect, 256, 128, &mut 0), Step::Waiting);
        let pending = rx.recv().unwrap();
        assert_eq!(layer.submit_flat(&rect, 256, 128, &mut 0), Step::Waiting);
        let restored = rx.recv().unwrap();
        assert!(held.rev < pending.rev && pending.rev < restored.rev);
        assert_eq!(held.flat(), rect);
        assert_eq!(pending.spatial(), subjects);
        assert_eq!(restored.flat(), rect);
        drop((held, pending, restored));
        let allocated = allocations(|| {
            for _ in 0..50 {
                assert_eq!(draw(&mut layer), Step::Waiting);
                assert_eq!(rx.try_recv().unwrap().spatial(), subjects);
                assert_eq!(layer.submit_flat(&rect, 256, 128, &mut 0), Step::Waiting);
                assert_eq!(rx.try_recv().unwrap().flat(), rect);
            }
        });
        assert_eq!(allocated, 0);
        assert_eq!(std::mem::size_of::<FlatTile>(), 72);
        assert_eq!(std::mem::offset_of!(FlatTile, label_bottom), 36);
        assert_eq!(std::mem::offset_of!(FlatTile, cluster), 40);
        assert!(std::mem::size_of::<Tile>() < std::mem::size_of::<FlatTile>());
    }

    #[test]
    fn overview_ui_path() {
        let (jobs, rx) = sync_channel(1);
        let (_out, results) = sync_channel(1);
        let mut layer = Layer::<Headless>::new(jobs, results);
        let mut parts = [FlatTile::default(); 48];
        let step = |l: &mut Layer<Headless>, tiles: &[FlatTile]| l.submit_flat(tiles, 1024, 768, &mut 0);
        assert_eq!(step(&mut layer, &parts), Step::Waiting);
        layer.shown = rx.recv().unwrap().rev;
        let idle = allocations(|| {
            for _ in 0..1000 {
                assert_eq!(step(&mut layer, &parts), Step::Idle);
            }
        });
        let busy = allocations(|| {
            for i in 1..1001 {
                parts[0].group = i;
                assert_eq!(step(&mut layer, &parts), Step::Waiting);
            }
        });
        assert_eq!(rx.recv().unwrap().flat()[0].group, 1);
        assert_eq!(step(&mut layer, &parts), Step::Waiting);
        assert_eq!(rx.recv().unwrap().flat()[0].group, 1000);
        eprintln!("1000 UI calls: idle {idle} busy {busy}");
        assert_eq!((idle, busy), (0, 0));
    }
}
