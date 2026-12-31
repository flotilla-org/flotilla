//! The source's view of the host's table.

use std::{
    ffi::{CString, c_void},
    ptr::NonNull,
};

use super::abi::{
    HostBegin, HostDiscard, HostFailed, HostPublish, JS_LINKED_VERSION, JS_NATIVE_SYNC_NONE, JsLinkedFrame, JsLinkedHost, JsLinkedImage,
};
use crate::status::{JS_STATUS_OK, JsStatus};

/// The host, for as long as the source runs. Any thread may call it.
#[derive(Debug, Clone, Copy)]
pub struct Host {
    this: *mut c_void,
    device: *mut c_void,
    queue: *mut c_void,
    begin: HostBegin,
    publish: HostPublish,
    discard: HostDiscard,
    failed: HostFailed,
}

// SAFETY: the table's functions take calls from any thread; the handles are
// the system's own, which the table's contract keeps alive.
unsafe impl Send for Host {}
// SAFETY: as above.
unsafe impl Sync for Host {}

impl Host {
    /// None when the table is of another version, or incomplete.
    ///
    /// # Safety
    /// `table` is null or the table passed to `start`. The host is used only
    /// until the source's `stop` returns.
    pub(super) unsafe fn new(table: *const JsLinkedHost) -> Option<Self> {
        // SAFETY: every version starts with these two fields.
        let table = NonNull::new(table.cast_mut())?;
        let (size, version) = unsafe { ((*table.as_ptr()).struct_size, (*table.as_ptr()).version) };
        if (size as usize) < size_of::<JsLinkedHost>() || version != JS_LINKED_VERSION {
            return None;
        }
        // SAFETY: the table is as large as the one known here.
        let table = unsafe { table.as_ref() };
        Some(Self {
            this: table.this,
            device: table.device,
            queue: table.queue,
            begin: table.begin?,
            publish: table.publish?,
            discard: table.discard?,
            failed: table.failed?,
        })
    }

    /// The system's own device handle, e.g. `id<MTLDevice>`.
    #[must_use]
    pub fn device(&self) -> *mut c_void {
        self.device
    }

    /// The viewer's queue, which the source must use when there is one.
    #[must_use]
    pub fn queue(&self) -> Option<NonNull<c_void>> {
        NonNull::new(self.queue)
    }

    /// An image nobody is still reading, or why there is none:
    /// `JS_STATUS_HOLDING_LIMIT` or `JS_STATUS_STALE`.
    pub fn begin(&self, generation: u64) -> Result<Image, JsStatus> {
        let mut raw = JsLinkedImage::empty();
        // SAFETY: the host is live, and `raw` is writable for the call.
        match unsafe { (self.begin)(self.this, generation, &mut raw) } {
            JS_STATUS_OK => Ok(Image {
                host: *self,
                raw,
                kept: true,
            }),
            status => Err(status),
        }
    }

    /// Tell the viewer the source cannot do what was asked.
    pub fn failed(&self, status: JsStatus, reason: &str) {
        let reason = CString::new(reason.replace('\0', " ")).unwrap_or_default();
        // SAFETY: the host is live and copies the text.
        unsafe { (self.failed)(self.this, status, reason.as_ptr()) };
    }
}

/// An image the source is drawing. Dropping it undrawn gives it back.
#[derive(Debug)]
pub struct Image {
    host: Host,
    raw: JsLinkedImage,
    kept: bool,
}

// SAFETY: the texture and signal are the system's own handles, borrowed until
// the image is published or discarded.
unsafe impl Send for Image {}

impl Image {
    /// What [`Image::texture`] is (`JS_NATIVE_HANDLE_*`).
    #[must_use]
    pub fn handle_kind(&self) -> u32 {
        self.raw.handle_kind
    }

    /// The system's own texture handle, borrowed.
    #[must_use]
    pub fn texture(&self) -> *mut c_void {
        self.raw.texture
    }

    #[must_use]
    pub fn id(&self) -> u64 {
        self.raw.image_id
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.raw.generation
    }

    /// The signal to raise, and the value to raise it to, when drawing has
    /// finished: its kind (`JS_NATIVE_SYNC_*`) and borrowed handle. None on a
    /// shared queue.
    #[must_use]
    pub fn ready(&self) -> Option<(u32, *mut c_void, u64)> {
        (self.raw.ready.sync_kind != JS_NATIVE_SYNC_NONE).then_some((self.raw.ready.sync_kind, self.raw.ready.object, self.raw.ready_value))
    }

    /// Hand the image over. Its drawing, and the signal, must have been
    /// submitted. `JS_STATUS_STALE` means it will never be shown.
    pub fn publish(mut self, sequence: u64, source_time_ns: u64) -> Result<(), JsStatus> {
        let frame = JsLinkedFrame {
            struct_size: size_of::<JsLinkedFrame>() as u32,
            flags: 0,
            image_id: self.raw.image_id,
            generation: self.raw.generation,
            sequence,
            source_time_ns,
        };
        // SAFETY: the host is live and reads the frame during the call.
        let status = unsafe { (self.host.publish)(self.host.this, &frame) };
        // Any other answer left the image with the source: drop returns it.
        self.kept = !matches!(status, JS_STATUS_OK | crate::status::JS_STATUS_STALE);
        if status == JS_STATUS_OK { Ok(()) } else { Err(status) }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        if self.kept {
            // SAFETY: the host is live and the image is still the source's.
            unsafe { (self.host.discard)(self.host.this, self.raw.image_id) };
        }
    }
}
