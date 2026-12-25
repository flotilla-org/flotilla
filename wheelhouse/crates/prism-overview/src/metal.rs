//! The Mac's host: images on wgpu's Metal device, and the C ABI the native
//! client calls (wheelhouse/native/src/uishell/uishell_prism.c, uishell_world.c).
use crate::{
    host::{texture, Host},
    layer::Lease,
    picks::Mark,
    tiles::{FlatTile, MAX},
};
use std::{error::Error, ffi::c_void, ptr, slice, sync::Arc};
use wgpu::{hal::api::Metal as Api, Device, Instance, Queue, Texture, TextureView};

pub struct Metal;

impl Host for Metal {
    type Target = Texture;
    /// Where the client wants the `id<MTLTexture>`. It retains the texture before its next call.
    type Window = *const c_void;

    fn open(&mut self) -> Result<(Device, Queue), Box<dyn Error>> {
        let adapter = pollster::block_on(Instance::default().request_adapter(&Default::default()))?;
        Ok(pollster::block_on(adapter.request_device(&Default::default()))?)
    }

    fn target(&mut self, device: &Device, size: [u32; 2]) -> Result<Texture, Box<dyn Error>> {
        Ok(texture(device, size, self.format()))
    }

    fn view(&self, target: &Texture) -> TextureView {
        target.create_view(&Default::default())
    }

    fn show(target: &Texture, window: &mut *const c_void) -> bool {
        // SAFETY: the handle is only read. The layer's lease keeps the texture alive.
        let Some(raw) = (unsafe { target.as_hal::<Api>() }) else { return false };
        *window = ptr::from_ref(raw.raw_handle()).cast();
        true
    }
}

pub type Layer = crate::Layer<Metal>;

/// A returned texture is borrowed until the next call. Retain before encoding on Metal.
///
/// # Safety
/// Caller provides an exclusive live layer and a valid tile slice.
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
    layer.submit_flat(slice::from_raw_parts(tiles, count), width, height, texture) as i32
}

/// Return the worker progress token only while an image is outstanding.
#[no_mangle]
pub extern "C" fn wh_prism_pending(layer: &Layer, after: &mut u64) -> bool {
    let Some(rev) = layer.pending_after() else { return false };
    *after = rev;
    true
}

/// The native host could not retain the texture just returned by show.
/// Discard its picks and lease before any further input. Keep the revision
/// floor so older in-flight replies cannot replace it. A fresh revision
/// requests the same camera again on the next admitted frame.
#[no_mangle]
pub extern "C" fn wh_prism_reject_image(layer: &mut Layer) {
    layer.displayed = None;
    layer.startup_labels = None;
    layer.lease = None;
    layer.scene.rev += 1;
}

/// A host lease can outlive its worker and window. Each Metal command
/// sampling this image holds another reference until completion.
#[no_mangle]
pub extern "C" fn wh_prism_acquire(layer: &Layer) -> *const c_void {
    token(layer.lease())
}

fn token(lease: Option<Arc<Lease<Texture>>>) -> *const c_void {
    lease.map_or(ptr::null(), |image| Arc::into_raw(image).cast())
}

/// # Safety
/// The caller holds a live lease returned by wh_prism_acquire.
#[no_mangle]
pub unsafe extern "C" fn wh_prism_hold(token: *const c_void) {
    Arc::increment_strong_count(token.cast::<Lease<Texture>>())
}

/// # Safety
/// Consumes one reference from wh_prism_acquire or wh_prism_hold.
#[no_mangle]
pub unsafe extern "C" fn wh_prism_complete(token: *const c_void) {
    Arc::decrement_strong_count(token.cast::<Lease<Texture>>())
}

/// # Safety
/// Takes a layer from wheelhouse_spatial_open, or null, and nothing uses it afterwards.
#[no_mangle]
pub unsafe extern "C" fn wh_prism_free(p: *mut Layer) {
    if !p.is_null() {
        drop(Box::from_raw(p))
    }
}

#[no_mangle]
pub extern "C" fn wh_world_pending_focus(layer: &Layer, group: u64, cluster: u64, item: u64) -> bool {
    layer.pending_focus(group, cluster, item)
}

#[no_mangle]
pub extern "C" fn wh_world_pick_generation(layer: &Layer, revision: u64, mode: u32) -> u64 {
    layer.pick_generation(revision, mode)
}

/// Write a found mark. `out` keeps its value otherwise.
fn write(mark: Option<Mark>, out: &mut Mark) -> bool {
    mark.map(|mark| *out = mark).is_some()
}

#[no_mangle]
pub extern "C" fn wh_world_hit(layer: &Layer, x: f32, y: f32, out: &mut Mark) -> bool {
    write(layer.hit(x, y), out)
}

/// -1 without this label, 0 when it is clipped, 1 when it is on screen.
#[no_mangle]
pub extern "C" fn wh_world_label(layer: &Layer, i: usize, out: &mut Mark) -> i32 {
    let Some((mark, visible)) = layer.label(i) else { return -1 };
    *out = mark;
    i32::from(visible)
}

#[no_mangle]
pub extern "C" fn wh_world_item_anchor(layer: &Layer, i: usize, top: f32, bottom: f32, out: &mut Mark) -> bool {
    write(layer.item_anchor(i, top, bottom), out)
}

#[no_mangle]
pub extern "C" fn wh_world_visible(layer: &Layer, i: usize) -> bool {
    layer.visible(i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{layer::Step, testing::Headless};
    use std::{thread, time::Duration};

    // The noop device's texture stands in for a Metal one, so this needs no card.
    #[test]
    fn a_token_keeps_its_image_until_every_read_completes() {
        let mut layer = crate::Layer::open(Headless, Default::default(), None).unwrap();
        while layer.submit_flat(&[FlatTile::default()], 64, 64, &mut 0) != Step::Current {
            thread::sleep(Duration::from_millis(2));
        }
        let lease = layer.lease().unwrap();
        let held = Arc::downgrade(&lease);
        let token = token(Some(lease));
        drop(layer);
        unsafe {
            wh_prism_hold(token);
            wh_prism_complete(token);
            assert_eq!(held.strong_count(), 1);
            wh_prism_complete(token);
        }
        assert_eq!(held.strong_count(), 0);
        assert!(super::token(None).is_null());
    }
}
