//! Images on the viewer's Metal device for a source linked into its program.

use std::{ffi::c_void, ptr::NonNull};

use jackstay_frame::linked::abi::{JS_NATIVE_HANDLE_MTL_TEXTURE, JS_NATIVE_SYNC_MTL_SHARED_EVENT};

use super::{check, ffi, format_desc};
use crate::{
    error::Result,
    frame::PixelFormat,
    linked::{Image, Images, Signal},
};

/// A retained Objective-C object.
struct Object(NonNull<c_void>);

// SAFETY: devices, queues, textures and shared events, whose documented thread
// safety covers what is done here: retaining, releasing and creating.
unsafe impl Send for Object {}
// SAFETY: as above.
unsafe impl Sync for Object {}

impl Object {
    /// # Safety
    /// `object` is a live Objective-C object.
    unsafe fn retain(object: NonNull<c_void>) -> Self {
        // SAFETY: the caller's guarantee.
        Self(unsafe { NonNull::new_unchecked(ffi::porthole_native_object_retain(object.as_ptr())) })
    }

    /// Adopt what the shim created; it reports a failure instead of null.
    fn created(raw: *mut c_void) -> Self {
        Self(NonNull::new(raw).expect("the shim created an object"))
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: this value owns one reference.
        unsafe { ffi::porthole_native_object_release(self.0.as_ptr()) };
    }
}

/// Textures on the viewer's device (`JS_NATIVE_HANDLE_MTL_TEXTURE`).
pub struct MetalImages {
    device: Object,
    queue: Option<Object>,
}

impl MetalImages {
    /// The source draws on a queue of its own, and each image has a shared
    /// event for the viewer's GPU to wait on.
    ///
    /// # Safety
    /// `device` is a live `id<MTLDevice>`.
    #[must_use]
    pub unsafe fn on_device(device: NonNull<c_void>) -> Self {
        Self {
            // SAFETY: the caller's guarantee.
            device: unsafe { Object::retain(device) },
            queue: None,
        }
    }

    /// The source draws on the viewer's queue, whose order takes the place of
    /// a signal. The viewer submits its use of a frame after it has taken it.
    ///
    /// # Safety
    /// `queue` is a live `id<MTLCommandQueue>`.
    #[must_use]
    pub unsafe fn on_queue(queue: NonNull<c_void>) -> Self {
        Self {
            // SAFETY: the caller's guarantee.
            device: Object::created(unsafe { ffi::porthole_native_queue_device(queue.as_ptr()) }),
            // SAFETY: the caller's guarantee.
            queue: Some(unsafe { Object::retain(queue) }),
        }
    }
}

impl Images for MetalImages {
    fn handle_kind(&self) -> u32 {
        JS_NATIVE_HANDLE_MTL_TEXTURE
    }

    fn device(&self) -> *mut c_void {
        self.device.0.as_ptr()
    }

    fn queue(&self) -> *mut c_void {
        self.queue.as_ref().map_or(std::ptr::null_mut(), |queue| queue.0.as_ptr())
    }

    fn allocate(&self, width: u32, height: u32, pixel_format: PixelFormat) -> Result<Box<dyn Image>> {
        let (_, _, format) = format_desc(pixel_format)?;
        let mut texture = std::ptr::null_mut();
        // SAFETY: a live device and a writable output.
        check("linked-texture", unsafe {
            ffi::porthole_native_linked_texture(self.device(), width, height, format, &mut texture)
        })?;
        let texture = Object::created(texture);
        let ready = if self.queue.is_some() {
            None
        } else {
            let (mut event, mut handle) = (std::ptr::null_mut(), std::ptr::null_mut());
            // SAFETY: a live device and writable outputs.
            check("linked-event", unsafe {
                ffi::porthole_native_linked_event(self.device(), &mut event, &mut handle)
            })?;
            Some((Object::created(event), Object::created(handle)))
        };
        Ok(Box::new(MetalImage { texture, ready }))
    }
}

struct MetalImage {
    texture: Object,
    /// The event, and the handle that opens it on another device or process.
    ready: Option<(Object, Object)>,
}

impl Image for MetalImage {
    fn texture(&self) -> *mut c_void {
        self.texture.0.as_ptr()
    }

    fn ready(&self) -> Option<Signal> {
        self.ready.as_ref().map(|(event, handle)| Signal {
            kind: JS_NATIVE_SYNC_MTL_SHARED_EVENT,
            object: event.0.as_ptr(),
            viewer: handle.0.as_ptr(),
        })
    }
}
