//! The `#[repr(C)]` mirror of jackstay_linked.h, which documents each part.

use std::ffi::{c_char, c_void};

use crate::status::JsStatus;

pub const JS_LINKED_VERSION: u32 = 1;

/// `id<MTLTexture>`, within one process.
pub const JS_NATIVE_HANDLE_MTL_TEXTURE: u32 = 4;

pub const JS_NATIVE_SYNC_NONE: u32 = 0;
pub const JS_NATIVE_SYNC_MTL_SHARED_EVENT: u32 = 1;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JsLinkedRequest {
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub pixel_format: u32,
    pub color_space: u32,
    pub flags: u32,
    pub generation: u64,
    pub source_time_ns: u64,
    pub budget_ns: u64,
}

/// `js_native_sync` as a linked image carries it: always an object.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JsLinkedSync {
    pub struct_size: u32,
    pub sync_kind: u32,
    pub sync_id: u64,
    pub object: *mut c_void,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JsLinkedImage {
    pub struct_size: u32,
    pub handle_kind: u32,
    pub image_id: u64,
    pub generation: u64,
    pub texture: *mut c_void,
    pub ready: JsLinkedSync,
    pub ready_value: u64,
}

impl JsLinkedImage {
    /// The empty image a source passes to `begin`.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            struct_size: size_of::<Self>() as u32,
            handle_kind: 0,
            image_id: 0,
            generation: 0,
            texture: std::ptr::null_mut(),
            ready: JsLinkedSync {
                struct_size: size_of::<JsLinkedSync>() as u32,
                sync_kind: JS_NATIVE_SYNC_NONE,
                sync_id: 0,
                object: std::ptr::null_mut(),
            },
            ready_value: 0,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JsLinkedFrame {
    pub struct_size: u32,
    pub flags: u32,
    pub image_id: u64,
    pub generation: u64,
    pub sequence: u64,
    pub source_time_ns: u64,
}

pub type HostBegin = unsafe extern "C" fn(*mut c_void, u64, *mut JsLinkedImage) -> JsStatus;
pub type HostPublish = unsafe extern "C" fn(*mut c_void, *const JsLinkedFrame) -> JsStatus;
pub type HostDiscard = unsafe extern "C" fn(*mut c_void, u64);
pub type HostFailed = unsafe extern "C" fn(*mut c_void, JsStatus, *const c_char);

// A function a table leaves out is a null pointer, so each is an Option.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JsLinkedHost {
    pub struct_size: u32,
    pub version: u32,
    pub this: *mut c_void,
    pub device: *mut c_void,
    pub queue: *mut c_void,
    pub begin: Option<HostBegin>,
    pub publish: Option<HostPublish>,
    pub discard: Option<HostDiscard>,
    pub failed: Option<HostFailed>,
}

pub type SourceStart = unsafe extern "C" fn(*mut c_void, *const JsLinkedHost) -> JsStatus;
pub type SourceDraw = unsafe extern "C" fn(*mut c_void, *const JsLinkedRequest) -> JsStatus;
pub type SourceCall = unsafe extern "C" fn(*mut c_void);

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JsLinkedSource {
    pub struct_size: u32,
    pub version: u32,
    pub this: *mut c_void,
    pub start: Option<SourceStart>,
    pub draw: Option<SourceDraw>,
    pub idle: Option<SourceCall>,
    pub stop: Option<SourceCall>,
}

// The header's assertions, which the C compiler checks on its side.
#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<JsLinkedRequest>() == 48);
    assert!(offset_of!(JsLinkedRequest, generation) == 24);
    assert!(size_of::<JsLinkedImage>() == 64);
    assert!(offset_of!(JsLinkedImage, texture) == 24);
    assert!(offset_of!(JsLinkedImage, ready) == 32);
    assert!(offset_of!(JsLinkedImage, ready_value) == 56);
    assert!(size_of::<JsLinkedFrame>() == 40);
    assert!(offset_of!(JsLinkedFrame, image_id) == 8);
    assert!(size_of::<JsLinkedHost>() == 64);
    assert!(offset_of!(JsLinkedHost, begin) == 32);
    assert!(size_of::<JsLinkedSource>() == 48);
    assert!(offset_of!(JsLinkedSource, start) == 16);
};
