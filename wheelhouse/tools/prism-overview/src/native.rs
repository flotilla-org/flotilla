//! Optional Wheelhouse overview underlay. See prism/README.md.
mod cast;
mod terrain;
mod view;
mod world;
use super::slab;
use glam::{vec3 as v, Vec3};
use prism_world::{Camera, Mesh, Renderer, Sun};
use std::{
    ffi::c_void,
    ptr, slice,
    sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError, TrySendError},
    sync::Arc,
    thread,
};
use wgpu::{hal::api::Metal, Extent3d, Instance, PollType, Texture, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages};
use world::{HitBox, LensState, Snapshot};

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Tile {
    rect: [f32; 4],
    group: u64,
    current: u32,
    attention: u32,
    summary_count: u32,
    label_bottom: f32,
    cluster: u64,
    item: u64,
    status: u32,
    axes: [f32; 3],
}
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Branch {
    id: u64,
    parent: u64,
    group: u64,
    layout: u32,
}
const MAX: usize = 512;
#[derive(Clone)]
struct Scene {
    tiles: [Tile; MAX],
    branches: Arc<[Branch]>,
    len: usize,
    width: u32,
    height: u32,
    rev: u64,
    pose: LensState,
}
impl Scene {
    fn new() -> Self {
        Self { branches: Arc::default(), tiles: [Tile::default(); MAX], len: 0, width: 0, height: 0, rev: 0, pose: LensState::default() }
    }
    fn update(&mut self, tiles: &[Tile], width: u32, height: u32) {
        if self.width != width || self.height != height || self.tiles[..self.len] != *tiles {
            self.width = width;
            self.height = height;
            self.len = tiles.len();
            self.tiles[..tiles.len()].copy_from_slice(tiles);
            self.rev += 1;
        }
    }
}
pub struct Layer {
    scene: Scene,
    sent: u64,
    shown: u64,
    jobs: SyncSender<Scene>,
    results: Receiver<(u64, Texture, Option<Snapshot>)>,
    displayed: Option<Snapshot>,
    lease: Option<Texture>,
}

fn worker(jobs: Receiver<Scene>, out: SyncSender<(u64, Texture, Option<Snapshot>)>) -> Result<(), Box<dyn std::error::Error>> {
    let adapter = pollster::block_on(Instance::default().request_adapter(&Default::default()))?;
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let format = TextureFormat::Rgba8UnormSrgb;
    let mut renderer = Renderer::new(&d, format);
    let mut mesh = Mesh::default();
    let sun = Sun { direction: v(-0.5, 0.9, 0.35).normalize(), time: 0., speed: 0., shaft: [0.; 4], bend: Default::default() };
    let mut stage = world::Stage::default();
    while let Ok(mut s) = jobs.recv() {
        if let Ok(new) = jobs.try_recv() {
            s = new
        }
        let (cam, snapshot, changed) = if s.pose.mode == 0 {
            stage.reset();
            (flat(&mut mesh, &s), None, true)
        } else {
            let (frame, changed) = stage.draw(&mut mesh, &s);
            (frame.camera, Some(frame), changed)
        };
        let size = Extent3d { width: s.width, height: s.height, depth_or_array_layers: 1 };
        let texture = d.create_texture(&TextureDescriptor {
            label: Some("Wheelhouse overview"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let mut e = d.create_command_encoder(&Default::default());
        if changed {
            renderer.prepare(&d, &q, &mut e, &mesh, sun);
        }
        if !renderer.redraw(&d, &q, &mut e, &texture.create_view(&Default::default()), [s.width, s.height], cam, false) {
            break;
        }
        q.submit([e.finish()]);
        // Publish only an immutable, finished image. The UI never waits for the GPU.
        d.poll(PollType::wait_indefinitely())?;
        if out.send((s.rev, texture, snapshot)).is_err() {
            break;
        }
    }
    Ok(())
}

fn flat(mesh: &mut Mesh, s: &Scene) -> Camera {
    let aspect = s.width as f32 / s.height as f32;
    let h = 9. / aspect.max(1.);
    let w = h * aspect;
    mesh.vertices.clear();
    mesh.indices.clear();
    slab(mesh, v(0., -0.16, 0.), w * 1.3, h * 1.3, 0.1, v(0.008, 0.016, 0.032), 0.);
    for t in &s.tiles[..s.len] {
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
    let (jobs, rx) = sync_channel(1);
    let (tx, results) = sync_channel(1);
    if thread::Builder::new()
        .name("wheelhouse-prism".into())
        .spawn(move || {
            if let Err(e) = worker(rx, tx) {
                eprintln!("Prism unavailable: {e}")
            }
        })
        .is_err()
    {
        return ptr::null_mut();
    }
    Box::into_raw(Box::new(Layer { scene: Scene::new(), sent: 0, shown: 0, jobs, results, displayed: None, lease: None }))
}

/// Caller provides an exclusive live layer and a valid tile slice. A returned
/// texture is borrowed until the next call. Retain before encoding on Metal.
#[no_mangle]
pub unsafe extern "C" fn wh_prism_step(
    layer: &mut Layer,
    tiles: *const Tile,
    count: usize,
    width: u32,
    height: u32,
    texture: &mut *const c_void,
) -> i32 {
    step(layer, tiles, count, width, height, texture, LensState::default())
}

unsafe fn step(
    layer: &mut Layer,
    tiles: *const Tile,
    count: usize,
    width: u32,
    height: u32,
    texture: &mut *const c_void,
    pose: LensState,
) -> i32 {
    if count == 0 || count > MAX || tiles.is_null() || !(32..=2048).contains(&width) || !(32..=2048).contains(&height) {
        return -1;
    }
    if layer.scene.pose != pose {
        layer.scene.pose = pose;
        layer.scene.rev += 1;
    }
    layer.scene.update(slice::from_raw_parts(tiles, count), width, height);
    if layer.sent != layer.scene.rev {
        match layer.jobs.try_send(layer.scene.clone()) {
            Ok(()) => layer.sent = layer.scene.rev,
            Err(TrySendError::Disconnected(_)) => return -1,
            Err(TrySendError::Full(_)) => {}
        }
    }
    if layer.shown == layer.scene.rev {
        return 0;
    }
    match layer.results.try_recv() {
        Ok((rev, t, snapshot))
            if rev == layer.scene.rev || (rev > layer.shown && snapshot.as_ref().is_some_and(|p| p.mode == pose.mode)) =>
        {
            layer.displayed = snapshot;
            layer.lease = Some(t);
            let Some(raw) = layer.lease.as_ref().and_then(|x| x.as_hal::<Metal>()) else { return -1 };
            *texture = ptr::from_ref(raw.raw_handle()).cast();
            layer.shown = rev;
            if rev == layer.scene.rev {
                2
            } else {
                3
            }
        }
        Err(TryRecvError::Disconnected) => -1,
        _ => 1,
    }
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
    fn overview_ui_path() {
        let (jobs, rx) = sync_channel(1);
        let (_out, results) = sync_channel(1);
        let mut layer = Layer { scene: Scene::new(), sent: 0, shown: 0, jobs, results, displayed: None, lease: None };
        let mut parts = [Tile::default(); 48];
        let step = |l: &mut Layer, tiles: &[Tile]| unsafe { wh_prism_step(l, tiles.as_ptr(), tiles.len(), 1024, 768, &mut ptr::null()) };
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
        assert_eq!(rx.recv().unwrap().tiles[0].group, 1);
        assert_eq!(step(&mut layer, &parts), 1);
        assert_eq!(rx.recv().unwrap().tiles[0].group, 1000);
        eprintln!("1000 UI calls: idle {idle} busy {busy}");
        assert_eq!((idle, busy), (0, 0));
    }
}

use super::surface::{hit, Lens, Surface};
use glam::{Mat4, Vec2};

#[no_mangle]
pub extern "C" fn wh_surface_patch(
    mode: u32,
    i: usize,
    n: usize,
    ratio: f32,
    aspect: f32,
    yaw: f32,
    pitch: f32,
    zoom: f32,
    out: &mut [f32; 16],
) -> i32 {
    let lens = Lens { surface: if mode == 1 { Surface::Wall } else { Surface::Globe }, aspect, yaw, pitch, zoom };
    let Some(m) = lens.patch(i, n, ratio) else { return 0 };
    *out = m.to_cols_array();
    1
}

#[no_mangle]
pub extern "C" fn wh_surface_hit(matrix: &[f32; 16], x: f32, y: f32, out: &mut [f32; 3]) -> i32 {
    let Some((uv, z)) = hit(Mat4::from_cols_array(matrix), Vec2::new(x, y)) else { return 0 };
    *out = [uv.x, uv.y, z];
    1
}

#[no_mangle]
pub extern "C" fn wh_globe_transform(aspect: f32, yaw: f32, pitch: f32, zoom: f32, out: &mut [f32; 16]) {
    *out = Lens { surface: Surface::Globe, aspect, yaw, pitch, zoom }.globe_transform().to_cols_array();
}
