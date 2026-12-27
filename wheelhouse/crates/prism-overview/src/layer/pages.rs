//! Optional Wheelhouse world observer. Lend one private atlas to the native draw, then sample
//! it with Prism after a successful Metal completion. See SPATIAL-COMPOSITION.md.
use super::{Signal, Wake};
use crate::surface::{chart::Chart, space::Page, Lens, Surface};
use crate::targets::Targets;
use crate::world_pages::{Globe, Occluders};
use glam::{vec3 as v, Vec3};
use prism_world::Renderer;
use prism_world::{Mesh, RendererOptions, RendererStartup, Sun};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    ffi::c_void,
    ptr, slice,
    sync::{
        mpsc::{sync_channel, Receiver, SyncSender},
        Arc, Weak,
    },
    thread,
};
use std::{path::PathBuf, sync::mpsc};
use wgpu::{hal::api::Metal, Extent3d, PollType, Texture, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages};
use wgpu::{CommandEncoderDescriptor, TextureViewDescriptor};

// C replay diagnostics share stderr. Emit a complete record in one write
// so a host frame cannot split a worker message between format arguments.
fn trace(args: std::fmt::Arguments<'_>) {
    use std::io::{Cursor, Write};
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !TRACE.get_or_init(|| std::env::var_os("WHEELHOUSE_PRISM_TRACE").is_some()) {
        return;
    }
    let mut line = Cursor::new([0u8; 256]);
    if writeln!(line, "{args}").is_ok() {
        let _ = std::io::stderr().write_all(&line.get_ref()[..line.position() as usize]);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Default)]
struct Anchor {
    // One-based page, or zero when the host found no visible anchor.
    page: u32,
    point: [f32; 2],
}

impl Anchor {
    fn pose(self, globe: Globe, panels: &[[f32; 4]]) -> Option<glam::Mat4> {
        let i = self.page.checked_sub(1)? as usize;
        let &[x, y, u, v] = panels.get(i)?;
        let page = Page::globe(i, panels.len(), (u - x) / (v - y))?;
        let [px, py] = self.point;
        globe.mount(page, glam::vec2((px - x) / (u - x), (py - y) / (v - y)))
    }
}

// Copy the host's static geometry once per worker. No native pointer
// crosses the thread boundary or survives the initial capture call.
struct Pin {
    vertices: [[f32; 11]; 6],
    indices: [u32; 24],
}

impl Pin {
    fn append(&self, mesh: &mut Mesh, pose: glam::Mat4) {
        for &[x, y, z, nx, ny, nz, _, _, r, g, b] in &self.vertices {
            // Host colours are display RGB. Prism lights linear reflectance.
            let linear = |x: f32| if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
            mesh.vertex(
                pose.transform_point3(v(x, y, z)),
                pose.transform_vector3(v(nx, ny, nz)).normalize(),
                v(linear(r), linear(g), linear(b)),
                0.8,
                0.18,
                0.,
            );
        }
        mesh.indices.extend(self.indices);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    revision: u64,
    content: u64,
    group: usize,
    mode: u32,
    extent: [u32; 2],
    anchor: Anchor,
}

// One map can be on screen and another queued while the next camera
// pose is being built. Unchanged poses share a map across all images.
#[derive(Default)]
struct PickMaps {
    slots: [Arc<Chart>; 3],
    current: Option<(u64, [u32; 2], usize)>,
}

impl PickMaps {
    fn get(&mut self, globe: Globe, lens: Lens, view: View, bounds: [f32; 4], panels: &[[f32; 4]]) -> Option<Arc<Chart>> {
        if let Some((revision, extent, i)) = self.current {
            if revision == view.revision && extent == view.extent {
                return Some(self.slots[i].clone());
            }
        }
        let (i, map) = self.slots.iter_mut().enumerate().find_map(|(i, slot)| Arc::get_mut(slot).map(|map| (i, map)))?;
        map.clear();
        let matrix = globe.page_projection(lens, view.extent).to_cols_array();
        for &panel in panels {
            map.globe(matrix, panels.len(), panel, bounds);
        }
        self.current = Some((view.revision, view.extent, i));
        Some(self.slots[i].clone())
    }
}

struct Delivered {
    blockers: Option<Arc<Occluders>>,
    map: Arc<Chart>,
    frame: u32,
    view: View,
    image: Arc<Texture>,
}

struct Shot {
    frame: u32,
    view: View,
    lens: Lens,
    bounds: [f32; 4],
    panels: Vec<[f32; 4]>,
}

struct Request {
    size: [u32; 2],
}

struct Ticket {
    image: Texture,
    complete: SyncSender<Shot>,
    shot: std::sync::Mutex<Option<Shot>>,
}

struct Trial {
    signal: Arc<Signal>,
    requests: SyncSender<Request>,
    ready: Receiver<Arc<Ticket>>,
    pending: Option<[u32; 2]>,
    images: Receiver<Delivered>,
    shown: Option<Delivered>,
}

fn texture(d: &wgpu::Device, [width, height]: [u32; 2], format: TextureFormat, usage: TextureUsages) -> Texture {
    d.create_texture(&TextureDescriptor {
        label: Some("Wheelhouse page trial"),
        size: Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

// Replay-only workload from the race fixture. The ordinary page host
// never guesses what scene comes next. Both clocks share one origin.
struct WarmProbe {
    epoch: std::time::Instant,
    mode: String,
    started: bool,
    permits: Option<SyncSender<()>>,
}

impl WarmProbe {
    fn new() -> Option<Self> {
        std::env::var_os("WHEELHOUSE_PRISM_TRACE")?;
        let mode = std::env::var("WHEELHOUSE_PRISM_WARM_PROBE").ok()?;
        matches!(mode.as_str(), "idle" | "burst" | "paced").then(|| Self {
            epoch: std::time::Instant::now(),
            mode,
            started: false,
            permits: None,
        })
    }

    fn begin(&mut self, renderer: &Renderer, frame: u32) -> std::io::Result<()> {
        use prism_world::Effect;
        if frame >= 145 && !self.started {
            self.started = true;
            let epoch = self.epoch;
            let effects = [Effect::Facing, Effect::Glass, Effect::Water, Effect::ReflectedGlass];
            let jobs: Vec<_> = effects.into_iter().flat_map(|e| renderer.pending_pipelines(e)).collect();
            trace(format_args!("World probe mode={} frame={frame} jobs={} at_us={}", self.mode, jobs.len(), epoch.elapsed().as_micros()));
            if self.mode != "idle" {
                let paced = self.mode == "paced";
                let (permit, next) = mpsc::sync_channel(1);
                self.permits = paced.then_some(permit);
                thread::Builder::new().name("wheelhouse-probe".into()).spawn(move || {
                    for (index, job) in jobs.into_iter().enumerate() {
                        if paced && next.recv().is_err() {
                            break;
                        }
                        let start = epoch.elapsed().as_micros();
                        let ready = job.prepare();
                        trace(format_args!(
                            "World probe job={index} ready={ready} start_us={start} end_us={}",
                            epoch.elapsed().as_micros()
                        ));
                    }
                })?;
            }
        }
        if let Some(tx) = &self.permits {
            let _ = tx.try_send(());
        }
        trace(format_args!("World probe begin frame={frame} at_us={}", self.epoch.elapsed().as_micros()));
        Ok(())
    }
}

fn run(
    readback: Option<PathBuf>,
    pin: Pin,
    requests: Receiver<Request>,
    ready: SyncSender<Arc<Ticket>>,
    images: SyncSender<Delivered>,
    signal: Weak<Signal>,
) -> Result<(), Box<dyn std::error::Error>> {
    let adapter = pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default()))?;
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let foreground = readback.is_none();
    let mut size = [0, 0];
    let mut active: Option<(Texture, Renderer)> = None;
    let mut probe = foreground.then(WarmProbe::new).flatten();
    let format = if foreground { TextureFormat::Rgba8Unorm } else { TextureFormat::Rgba8UnormSrgb };
    let globe = Globe { center: Vec3::Y * 2., radius: 1. };
    let sun = Sun { direction: v(-0.5, 0.9, 0.35).normalize(), time: 0., speed: 0., shaft: [0.; 4], bend: Default::default() };
    // Three host retirement slots plus displayed, queued and drawing.
    let solid = std::env::var_os("WH_GLOBE_FOCUS").is_some_and(|value| value == "solid");
    let mut blockers: Option<(glam::Mat4, Arc<Occluders>)> = None;
    let mut maps = PickMaps::default();
    let mut targets = Targets::<Texture, 6>::default();
    let mut layout = None;
    let mut anchor = Anchor::default();
    let mut mesh = Mesh::default();
    for request in requests {
        if size != request.size {
            size = request.size;
            let image = texture(&d, size, TextureFormat::Rgba16Float, TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING);
            // wgpu must know the entire subresource is initialized before external writes.
            let mut e = d.create_command_encoder(&CommandEncoderDescriptor::default());
            let view = image.create_view(&TextureViewDescriptor::default());
            drop(e.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            }));
            q.submit([e.finish()]);
            d.poll(PollType::wait_indefinitely())?;
            let start = std::time::Instant::now();
            let action = if let Some((atlas, renderer)) = &mut active {
                renderer.replace_display(&d, view);
                *atlas = image;
                "replace"
            } else {
                active = Some((
                    image,
                    RendererStartup {
                        options: RendererOptions { defer_effects: true, ..Default::default() },
                        trace: false,
                        parallel: false,
                    }
                    .build_with_display(&d, format, view),
                ));
                "create"
            };
            trace(format_args!("World atlas {action} extent={}x{} bind_us={}", size[0], size[1], start.elapsed().as_micros()));
        }
        let (image, renderer) = active.as_mut().unwrap();
        let (complete, done) = mpsc::sync_channel(1);
        if ready.send(Arc::new(Ticket { image: image.clone(), complete, shot: Default::default() })).is_err() {
            break;
        }
        // Publish before waking. The host can be asleep even on the first
        // allocation. No window object is reachable from this worker.
        if let Some(signal) = signal.upgrade() {
            signal.released();
        }
        let Ok(shot) = done.recv() else { continue };
        let Shot { frame, view, lens, bounds: [l, t, r, b], panels } = shot;
        if let Some(probe) = &mut probe {
            probe.begin(renderer, frame)?;
        }
        let revision = view.revision;
        let mut e = d.create_command_encoder(&Default::default());
        let count = panels.len();
        let next = ([l, t, r, b], panels);
        let rebuild = layout.as_ref() != Some(&next);
        if rebuild {
            let mut surface = Mesh::default();
            globe.body(&mut surface);
            let panels = &next.1;
            for (i, &[x, y, u, v]) in panels.iter().enumerate() {
                if let Some(page) = Page::globe(i, panels.len(), (u - x) / (v - y)) {
                    globe.append(&mut surface, page, [(x - l) / (r - l), (y - t) / (b - t), (u - l) / (r - l), (v - t) / (b - t)]);
                }
            }
            mesh.assemblies.clear();
            mesh.assemblies
                .mount(
                    "pages",
                    prism_world::Assembly {
                        source: Arc::new(surface),
                        translation: Vec3::ZERO,
                        palette: Vec::new(),
                        contacts: Default::default(),
                    },
                )
                .expect("one page assembly");
        }
        if rebuild || anchor != view.anchor {
            blockers = None;
            mesh.vertices.clear();
            mesh.indices.clear();
            anchor = view.anchor;
            if anchor.page != 0 {
                let pose = anchor.pose(globe, &next.1).ok_or("invalid page anchor")?;
                pin.append(&mut mesh, pose);
            }
            let before = renderer.dynamic_mesh_bytes();
            renderer.prepare(&d, &q, &mut e, &mesh, sun);
            let bytes = renderer.dynamic_mesh_bytes() - before;
            trace(format_args!("World pose frame={frame} page={} rebuild={rebuild} dynamic={bytes}", anchor.page));
            layout = Some(next);
        }
        renderer.set_display_linear_output(foreground);
        renderer.display_changed();
        if foreground {
            let [width, height] = view.extent;
            let Some(target) = targets.take(view.extent, || {
                trace(format_args!("World page allocated frame={frame} extent={width}x{height}"));
                texture(&d, view.extent, format, TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING)
            }) else {
                // Keep the host responsive. A later request can reuse a retired
                // image. The normal view/time check bounds stale presentation.
                trace(format_args!("World page saturated frame={frame}"));
                continue;
            };
            if renderer.redraw(&d, &q, &mut e, &target.create_view(&Default::default()), [width, height], globe.camera(lens), false) {
                q.submit([e.finish()]);
                d.poll(PollType::wait_indefinitely())?;
                if let Some(probe) = &probe {
                    trace(format_args!("World probe rendered frame={frame} at_us={}", probe.epoch.elapsed().as_micros()));
                }
                let (bounds, panels) = layout.as_ref().unwrap();
                let map = maps.get(globe, lens, view, *bounds, panels).ok_or("all pick maps leased")?;
                let mask = if solid && !mesh.indices.is_empty() {
                    let camera = globe.camera(lens).matrix(width as f32 / height as f32);
                    if blockers.as_ref().is_some_and(|(previous, _)| *previous != camera) {
                        blockers = None;
                    }
                    let (_, mask) = blockers.get_or_insert_with(|| (camera, Arc::new(Occluders::project(&mesh, camera))));
                    Some(mask.clone())
                } else {
                    None
                };
                if images.try_send(Delivered { frame, view, image: target, map, blockers: mask }).is_ok() {
                    if let Some(signal) = signal.upgrade() {
                        signal.released();
                    }
                }
            }
            continue;
        }
        let width = 1024;
        let height = (width as f32 / lens.aspect).round().clamp(1., 2048.) as u32;
        let target = texture(&d, [width, height], format, TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC);
        let buffer = d.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(width * height * 4),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        assert!(renderer.redraw(&d, &q, &mut e, &target.create_view(&Default::default()), [width, height], globe.camera(lens), false));
        e.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: None },
            },
            target.size(),
        );
        q.submit([e.finish()]);
        let (tx, rx) = mpsc::sync_channel(1);
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |status| {
            let _ = tx.send(status);
        });
        d.poll(PollType::wait_indefinitely())?;
        rx.recv()??;
        std::fs::write(
            readback.as_ref().unwrap().join(format!("{frame}-{revision}-{width}x{height}.rgba")),
            &*buffer.slice(..).get_mapped_range()?,
        )?;
        trace(format_args!("World page rendered frame={frame} revision={revision} count={count} rebuild={rebuild}"));
        PENDING_CAPTURES.fetch_sub(1, Ordering::Release);
    }
    Ok(())
}

// Only scripted capture makes a process-wide promise to write every
// borrowed image before immediate process exit. Include retired charts.
// A dropped submission or failed write deliberately leaves a debt.
static PENDING_CAPTURES: AtomicUsize = AtomicUsize::new(0);

#[no_mangle]
extern "C" fn wh_pages_finish_captures() -> u32 {
    let start = std::time::Instant::now();
    while PENDING_CAPTURES.load(Ordering::Acquire) != 0 {
        if start.elapsed() >= std::time::Duration::from_secs(5) {
            return 0;
        }
        thread::sleep(std::time::Duration::from_millis(1));
    }
    1
}

#[repr(C)]
pub struct Capture {
    size: [u32; 2],
    frame: u32,
    view: View,
    lens: [f32; 4],
    bounds: [f32; 4],
    count: usize,
    panels: *const [f32; 4],
    vertices: *const [[f32; 11]; 6],
    indices: *const [u32; 24],
    foreground: u32,
    wake: Option<Wake>,
    waiting: u32,
}

// Only the isolated benchmark can request readback. A skipped frame never
// lends its metadata to another frame, even when compilation takes seconds.
#[no_mangle]
unsafe extern "C" fn wh_pages_take(slot: &mut *mut Trial, c: &Capture, out: &mut *const c_void) -> *const c_void {
    if slot.is_null() {
        let readback = if c.foreground != 0 {
            None
        } else {
            let Some(dir) = std::env::var_os("WH_BENCH_WORLD_PAGES") else { return ptr::null() };
            Some(PathBuf::from(dir))
        };
        let (requests, input) = sync_channel(1);
        let (output, ready) = sync_channel(1);
        let (published, images) = sync_channel(1);
        let signal = Arc::new(Signal { wake: c.wake, ..Default::default() });
        let worker = Arc::downgrade(&signal);
        let pin = Pin { vertices: *c.vertices, indices: *c.indices };
        if thread::Builder::new()
            .name("wheelhouse-page-trial".into())
            .spawn(move || {
                if let Err(e) = run(readback, pin, input, output, published, worker) {
                    eprintln!("World page trial failed: {e}");
                }
            })
            .is_err()
        {
            return ptr::null();
        }
        *slot = Box::into_raw(Box::new(Trial { signal, requests, ready, pending: None, images, shown: None }));
    }
    let trial = &mut **slot;
    // Register before checking the queue. A ready ticket that predates
    // the registration is consumed below, so its wake cannot be lost.
    trial.signal.waiting.store(c.waiting != 0, Ordering::Release);
    // The previous pose may have left a spare ticket at a different
    // resolution. Retire it during preparation, before admission opens.
    if trial.pending.is_some_and(|size| size != c.size) {
        let Ok(stale) = trial.ready.try_recv() else { return ptr::null() };
        drop(stale);
        trial.pending = None;
    }
    if trial.pending.is_none() {
        trial.pending = trial.requests.try_send(Request { size: c.size }).ok().map(|()| c.size);
        return ptr::null();
    }
    // Null panels request allocation only. Leave a completed ticket queued
    // until the host has a settled view, without holding up moving views.
    if c.panels.is_null() {
        return ptr::null();
    }
    let Ok(ticket) = trial.ready.try_recv() else { return ptr::null() };
    trial.pending = None;
    if [ticket.image.width(), ticket.image.height()] != c.size || c.count == 0 {
        return ptr::null();
    }
    let Some(raw) = ticket.image.as_hal::<Metal>() else { return ptr::null() };
    *out = ptr::from_ref(raw.raw_handle()).cast();
    drop(raw);
    let [aspect, yaw, pitch, zoom] = c.lens;
    // The ticket-ready callback may already have consumed the edge.
    // Re-arm before the host can submit this image to Metal.
    trial.signal.waiting.store(c.waiting != 0, Ordering::Release);
    *ticket.shot.lock().unwrap() = Some(Shot {
        frame: c.frame,
        view: c.view,
        lens: Lens { surface: Surface::Globe, aspect, yaw, pitch, zoom },
        bounds: c.bounds,
        panels: slice::from_raw_parts(c.panels, c.count).to_vec(),
    });
    if c.foreground == 0 {
        PENDING_CAPTURES.fetch_add(1, Ordering::Relaxed);
    }
    Arc::into_raw(ticket).cast()
}

// Reject old content even if the lens returned to the same angle. The
// chart revision is monotonic within one trial. Closing it drops the receiver.
fn matches_view(frame: u32, current: View, source: u32, submitted: View) -> bool {
    current == submitted && frame.checked_sub(source).is_some_and(|age| age <= 6)
}

// The host calls this before polling the next image, only for a draw
// recorded in its preceding frame. Decorative markers pass input through.
// A solid surface consumes a hit only ahead of the displayed page. Never reinterpret a miss or an obsolete page as a native hit.
#[no_mangle]
unsafe extern "C" fn wh_pages_pick(
    trial: &Trial,
    source: u32,
    current: &View,
    x: f32,
    y: f32,
    out: &mut [f32; 2],
    blocked: &mut u32,
) -> usize {
    *blocked = 0;
    let Some(shown) = &trial.shown else { return usize::MAX };
    let expected = View { anchor: shown.view.anchor, ..*current };
    if shown.frame != source || shown.view != expected {
        return usize::MAX;
    }
    let Some((inverse_w, (panel, point))) = shown.map.pick_depth([x, y]) else { return usize::MAX };
    if shown.blockers.as_ref().is_some_and(|mask| mask.blocks([x, y], inverse_w)) {
        *blocked = 1;
        return usize::MAX;
    }
    *out = point;
    panel
}

// +0 through the next poll. Before then the host acquires an image lease
// for each new wrapper. Metal retains a further lease per submitted read.
#[no_mangle]
unsafe extern "C" fn wh_pages_poll(trial: *mut Trial, frame: u32, view: &View, source: &mut u32) -> *const c_void {
    let Some(trial) = trial.as_mut() else { return ptr::null() };
    if let Ok(next) = trial.images.try_recv() {
        trial.shown = Some(next);
    }
    let Some(shown) = &trial.shown else { return ptr::null() };
    if !matches_view(frame, *view, shown.frame, shown.view) {
        trace(format_args!(
            "World page rejected frame={frame} source={} current={} submitted={}",
            shown.frame, view.revision, shown.view.revision
        ));
        trial.shown = None;
        return ptr::null();
    }
    *source = shown.frame;
    let Some(raw) = shown.image.as_hal::<Metal>() else { return ptr::null() };
    ptr::from_ref(raw.raw_handle()).cast()
}

#[no_mangle]
unsafe extern "C" fn wh_pages_acquire_image(trial: &Trial) -> *const Texture {
    trial.shown.as_ref().map_or(ptr::null(), |shown| Arc::into_raw(shown.image.clone()))
}

#[no_mangle]
unsafe extern "C" fn wh_pages_hold_image(image: *const Texture) {
    Arc::increment_strong_count(image)
}

#[no_mangle]
unsafe extern "C" fn wh_pages_release_image(image: *const Texture) {
    Arc::decrement_strong_count(image)
}

#[no_mangle]
unsafe extern "C" fn wh_pages_hold(ticket: *const Ticket) {
    Arc::increment_strong_count(ticket)
}
#[no_mangle]
unsafe extern "C" fn wh_pages_release(ticket: *const Ticket) {
    Arc::decrement_strong_count(ticket)
}
#[no_mangle]
unsafe extern "C" fn wh_pages_result(ticket: &Ticket, ok: u32) {
    if let Some(shot) = ticket.shot.lock().unwrap().take() {
        if ok != 0 {
            let _ = ticket.complete.try_send(shot);
        }
    }
}
#[no_mangle]
unsafe extern "C" fn wh_pages_free(trial: *mut Trial) {
    if !trial.is_null() {
        drop(Box::from_raw(trial))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires local Metal"]
    fn idle_page_wakes_on_ticket_and_image_then_stops() {
        use std::sync::Mutex;
        use std::time::Duration;
        static HOST: Mutex<Option<mpsc::Sender<()>>> = Mutex::new(None);
        extern "C" fn wake() {
            if let Some(host) = HOST.lock().unwrap().as_ref() {
                let _ = host.send(());
            }
        }
        let (tx, events) = mpsc::channel();
        *HOST.lock().unwrap() = Some(tx);
        let wait = || events.recv_timeout(Duration::from_secs(20)).expect("idle page was not woken");
        let vertices = [[0.; 11]; 6];
        let indices = [0; 24];
        let panels = [[0., 0., 100., 100.]];
        let mut c = Capture {
            size: [64, 64],
            frame: 1,
            view: View { revision: 1, content: 1, group: 0, mode: 1, extent: [96, 96], anchor: Anchor::default() },
            lens: [1., 0., 0., 1.],
            bounds: panels[0],
            count: panels.len(),
            panels: panels.as_ptr(),
            vertices: &vertices,
            indices: &indices,
            foreground: 1,
            wake: Some(wake),
            waiting: 1,
        };
        let mut slot = ptr::null_mut();
        let mut raw = ptr::null();
        let mut source = 0;
        unsafe {
            for size in [64, 80, 64] {
                c.size = [size, size];
                assert!(wh_pages_take(&mut slot, &c, &mut raw).is_null());
                wait();
                c.frame += 1;
                let ticket = wh_pages_take(&mut slot, &c, &mut raw).cast::<Ticket>();
                assert!(!ticket.is_null() && !raw.is_null());
                // The idle host never polls. No completed Metal write yet.
                assert!(events.recv_timeout(Duration::from_millis(150)).is_err());
                wh_pages_result(&*ticket, 1);
                wh_pages_release(ticket.cast());
                wait();
                c.frame += 1;
                assert!(!wh_pages_poll(slot, c.frame, &c.view, &mut source).is_null());
                assert_eq!(source, c.frame - 1);
            }
            // The host may stage a spare ready ticket without asking for a
            // frame. Wait for that ticket itself to rule out a slow producer.
            c.waiting = 0;
            assert!(wh_pages_take(&mut slot, &c, &mut raw).is_null());
            let spare = (*slot).ready.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(events.recv_timeout(Duration::from_millis(100)).is_err());
            wh_pages_free(slot);
            drop(spare);
        }
        *HOST.lock().unwrap() = None;
    }

    #[test]
    fn presentation_is_scoped_to_the_submitted_view_and_time() {
        let view = View { revision: 3, content: 71, group: 0, mode: 1, extent: [800, 600], anchor: Anchor::default() };
        assert!(matches_view(36, view, 30, view));
        assert!(!matches_view(37, view, 30, view));
        assert!(!matches_view(29, view, 30, view));
        for changed in [
            View { revision: 4, ..view },
            View { content: 72, ..view },
            View { group: 1, ..view },
            View { mode: 2, ..view },
            View { anchor: Anchor { page: 1, point: [0., 0.] }, ..view },
            View { extent: [600, 800], ..view },
        ] {
            assert!(!matches_view(31, changed, 30, view));
        }
    }

    #[test]
    fn pick_maps_keep_in_flight_poses_and_reuse_slots() {
        use crate::testing::ALLOCS;
        let globe = Globe { center: Vec3::Y * 2., radius: 1. };
        let mut maps = PickMaps::default();
        let view = View { revision: 1, content: 1, group: 0, mode: 1, extent: [800, 600], anchor: Anchor::default() };
        let lens = Lens { surface: Surface::Globe, aspect: 4. / 3., yaw: 0., pitch: 0., zoom: 1. };
        let bounds = [0., 0., 100., 100.];
        let mut get = |revision, yaw| maps.get(globe, Lens { yaw, ..lens }, View { revision, ..view }, bounds, &[bounds]);
        let first = get(1, 0.).unwrap();
        assert!(Arc::ptr_eq(&first, &get(1, 0.).unwrap()));
        let second = get(2, 0.1).unwrap();
        let third = get(3, 0.2).unwrap();
        assert!(get(4, 0.).is_none());
        let (_, at) = first.pick([0., 0.]).unwrap();
        assert!((at[0] - 50.).abs() < 0.01);
        assert_ne!(second.pick([0., 0.]), first.pick([0., 0.]));
        drop(first);
        let start = ALLOCS.get();
        for revision in 4..104 {
            let map = get(revision, 0.).unwrap();
            assert_eq!(map.pick([0., 0.]), Some((0, at)));
        }
        assert_eq!(ALLOCS.get() - start, 0);
        drop((second, third));
    }

    #[test]
    #[ignore = "requires local Metal"]
    fn host_and_command_leases_survive_replacement_resize_and_close() {
        use crate::testing::ALLOCS;
        let adapter = pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default())).unwrap();
        let (device, _) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let view = View { revision: 3, content: 71, group: 0, mode: 1, extent: [8, 8], anchor: Anchor::default() };
        let make = || texture(&device, view.extent, TextureFormat::Rgba8Unorm, TextureUsages::TEXTURE_BINDING);
        let mut pool = Targets::<Texture, 2>::default();
        let (requests, _receiver) = sync_channel(1);
        let (_tickets, ready) = sync_channel(1);
        let (output, images) = sync_channel(1);
        let mut trial = Trial { signal: Arc::default(), requests, ready, pending: None, images, shown: None };
        let mut source = 0;
        let mut previous = ptr::null();
        let mut counts = [0; 2];
        let mut chart = Chart::default();
        let rect = [0., 0., 100., 100.];
        chart.append(rect, rect, [1, 1], |p| glam::vec4(p.x * 2. - 1., 1. - p.y * 2., 0., 1.));
        let map = Arc::new(chart);
        for frame in 1..=1001 {
            let image = pool.take(view.extent, make).unwrap();
            output.try_send(Delivered { frame, view, image, map: map.clone(), blockers: None }).unwrap();
            let start = ALLOCS.get();
            unsafe {
                assert!(!wh_pages_poll(&mut trial, frame + 1, &view, &mut source).is_null());
                assert_eq!(frame, source);
                let mut at = [0.; 2];
                assert_eq!(wh_pages_pick(&trial, source, &view, 0., 0., &mut at, &mut 0), 0);
                assert_eq!(at, [50., 50.]);
                assert_eq!(wh_pages_pick(&trial, source - 1, &view, 0., 0., &mut at, &mut 0), usize::MAX);
                for changed in
                    [View { revision: 4, ..view }, View { content: 72, ..view }, View { group: 1, ..view }, View { extent: [9, 9], ..view }]
                {
                    assert_eq!(wh_pages_pick(&trial, source, &changed, 0., 0., &mut at, &mut 0), usize::MAX);
                }
                let wrapper = wh_pages_acquire_image(&trial);
                assert!(!wrapper.is_null() && previous != wrapper);
                wh_pages_hold_image(wrapper);
                wh_pages_release_image(wrapper);
                if frame > 1 {
                    assert!(pool.take(view.extent, make).is_none());
                    wh_pages_release_image(previous);
                    counts[1] += ALLOCS.get() - start;
                }
                previous = wrapper;
                let start = ALLOCS.get();
                assert!(!wh_pages_poll(&mut trial, frame + 1, &view, &mut source).is_null());
                if frame > 1 {
                    counts[0] += ALLOCS.get() - start;
                }
            }
        }
        eprintln!("1000 page polls, idle and busy allocations {counts:?}");
        assert_eq!(counts, [0, 0]);
        let newer = pool.take(view.extent, make).unwrap();
        drop(trial);
        assert!(pool.take([16, 16], make).is_none());
        unsafe { wh_pages_release_image(previous) };
        assert!(pool.take([16, 16], || texture(&device, [16, 16], TextureFormat::Rgba8Unorm, TextureUsages::TEXTURE_BINDING)).is_some());
        drop(newer);
    }

    #[test]
    #[ignore = "requires local Metal"]
    fn native_ticket_retirement_is_not_a_successful_read() {
        let adapter = pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default())).unwrap();
        let (d, _) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let image = texture(&d, [8, 8], TextureFormat::Rgba16Float, TextureUsages::RENDER_ATTACHMENT);
        for (frame, results) in [vec![], vec![0, 1], vec![1, 1], vec![1, 0]].into_iter().enumerate() {
            let (complete, done) = sync_channel(1);
            let shot = Shot {
                frame: frame as u32,
                view: View { revision: 17, content: 1, group: 0, mode: 0, extent: [8, 8], anchor: Anchor::default() },
                lens: Lens { surface: Surface::Globe, aspect: 1., yaw: 0., pitch: 0., zoom: 1. },
                bounds: [0., 0., 1., 1.],
                panels: Vec::new(),
            };
            let raw = Arc::into_raw(Arc::new(Ticket { image: image.clone(), complete, shot: std::sync::Mutex::new(Some(shot)) }));
            unsafe {
                // Handle retirement can precede the command buffer callbacks.
                for _ in &results {
                    wh_pages_hold(raw);
                }
                wh_pages_release(raw);
                for &ok in &results {
                    wh_pages_result(&*raw, ok);
                    wh_pages_release(raw);
                }
            }
            if results.first() == Some(&1) {
                let sent = done.try_recv().unwrap();
                assert_eq!((sent.frame, sent.view.revision), (frame as u32, 17));
            }
            assert!(matches!(done.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
        }
    }
}
