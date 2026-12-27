//! The real macOS [`NativeFrameBackend`]: IOSurface pools, Metal blit
//! staging, and `MTLSharedEvent` timeline fences (#84, patterns validated by
//! spike #81).
//!
//! Staging and signalling are one GPU submission: `stage_frame` encodes the
//! blit from the captured surface into the pool slot and `signal_fence`
//! encodes the timeline signal on the *same* command buffer, then commits.
//! The producer's publish ordering — submit GPU work, obtain fence value,
//! publish ring slot — is therefore structural: the descriptor can never name
//! a fence value no submitted work will reach.
//!
//! Handles ([`IoSurface`], [`SharedEventHandle`]) are process-local object
//! references. They cross a process boundary only over a live XPC connection
//! (ADR-0007); the XPC transport encodes them as objects, never as bytes.

pub mod linked;
pub mod xpc;

use std::{
    ffi::{CStr, c_char, c_void},
    ptr::NonNull,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    error::{CaptureTransferError, Result},
    model::{PayloadKind, PixelFormat},
    native::{NativeFrameBackend, NativeStreamParams, SlotClaim, SlotReuseCandidate},
};

mod ffi {
    use std::ffi::{c_char, c_void};

    unsafe extern "C" {
        pub fn porthole_native_string_free(message: *mut c_char);

        pub fn porthole_native_metal_create(out_metal: *mut *mut c_void) -> *mut c_char;
        pub fn porthole_native_metal_destroy(metal: *mut c_void);
        pub fn porthole_native_metal_enqueue_wait(metal: *mut c_void, event: *mut c_void, value: u64) -> *mut c_char;

        pub fn porthole_native_surface_create(
            width: u32,
            height: u32,
            fourcc: u32,
            bytes_per_element: u32,
            out_surface: *mut *mut c_void,
        ) -> *mut c_char;
        pub fn porthole_native_surface_retain(surface: *mut c_void);
        pub fn porthole_native_surface_release(surface: *mut c_void);
        pub fn porthole_native_surface_hold(surface: *mut c_void);
        pub fn porthole_native_surface_unhold(surface: *mut c_void);
        pub fn porthole_native_surface_in_use(surface: *mut c_void) -> i32;
        pub fn porthole_native_surface_width(surface: *mut c_void) -> u32;
        pub fn porthole_native_surface_height(surface: *mut c_void) -> u32;
        pub fn porthole_native_surface_allocation_size(surface: *mut c_void) -> u64;
        pub fn porthole_native_surface_write(surface: *mut c_void, pixels: *const u8, len: usize) -> *mut c_char;
        pub fn porthole_native_surface_read(surface: *mut c_void, pixels: *mut u8, len: usize) -> *mut c_char;

        pub fn porthole_native_pool_allocation_bound(
            width: u32,
            height: u32,
            bytes_per_element: u32,
            slot_count: u32,
            out_bytes: *mut u64,
        ) -> *mut c_char;
        pub fn porthole_native_pool_create(
            metal: *mut c_void,
            width: u32,
            height: u32,
            fourcc: u32,
            bytes_per_element: u32,
            mtl_pixel_format: u64,
            slot_count: u32,
            reserved_bytes: u64,
            out_pool: *mut *mut c_void,
        ) -> *mut c_char;
        pub fn porthole_native_pool_destroy(pool: *mut c_void);
        pub fn porthole_native_pool_surface_in_use(pool: *mut c_void, slot_id: u32) -> i32;
        pub fn porthole_native_pool_copy_surface(pool: *mut c_void, slot_id: u32) -> *mut c_void;

        pub fn porthole_native_event_create(metal: *mut c_void, out_event: *mut *mut c_void) -> *mut c_char;
        pub fn porthole_native_event_destroy(event: *mut c_void);
        pub fn porthole_native_event_copy_handle(event: *mut c_void) -> *mut c_void;
        pub fn porthole_native_object_release(object: *mut c_void);
        pub fn porthole_native_event_from_handle(metal: *mut c_void, handle: *mut c_void, out_event: *mut *mut c_void) -> *mut c_char;
        pub fn porthole_native_event_signaled_value(event: *mut c_void) -> u64;
        pub fn porthole_native_render_ready(queue: *mut c_void, event: *mut c_void, value: u64) -> *mut c_char;
        pub fn porthole_native_event_signal_cpu(event: *mut c_void, value: u64);
        pub fn porthole_native_event_notify(
            event: *mut c_void,
            value: u64,
            context: *mut c_void,
            notify: unsafe extern "C" fn(*mut c_void),
            destroy: unsafe extern "C" fn(*mut c_void),
        );
        pub fn porthole_native_event_wait(event: *mut c_void, value: u64, timeout_ms: u64) -> i32;

        pub fn porthole_native_object_retain(object: *mut c_void) -> *mut c_void;
        pub fn porthole_native_queue_device(queue: *mut c_void) -> *mut c_void;
        pub fn porthole_native_linked_texture(
            device: *mut c_void,
            width: u32,
            height: u32,
            mtl_pixel_format: u64,
            out_texture: *mut *mut c_void,
        ) -> *mut c_char;
        pub fn porthole_native_linked_event(device: *mut c_void, out_event: *mut *mut c_void, out_handle: *mut *mut c_void) -> *mut c_char;

        pub fn porthole_native_stage_blit(
            metal: *mut c_void,
            pool: *mut c_void,
            slot_id: u32,
            src_surface: *mut c_void,
            out_stage: *mut *mut c_void,
        ) -> *mut c_char;
        pub fn porthole_native_stage_commit(stage: *mut c_void, event: *mut c_void, value: u64) -> *mut c_char;
        pub fn porthole_native_stage_destroy(stage: *mut c_void);

        pub fn porthole_native_consumer_sample(
            metal: *mut c_void,
            event: *mut c_void,
            fence_value: u64,
            src_surface: *mut c_void,
            width: u32,
            height: u32,
            out_pixels: *mut u8,
            out_len: usize,
        ) -> *mut c_char;
        pub fn porthole_native_consumer_sample_ordered(
            metal: *mut c_void,
            event: *mut c_void,
            value: u64,
            surface: *mut c_void,
            width: u32,
            height: u32,
            pixels: *mut u8,
            len: usize,
            release_event: *mut c_void,
            release_value: u64,
            gate_event: *mut c_void,
            gate_value: u64,
            submitted_event: *mut c_void,
            submitted_value: u64,
        ) -> *mut c_char;
    }
}

/// Converts a shim error string into [`CaptureTransferError::NativeBackend`],
/// freeing the C allocation. `Ok(())` when the shim returned NULL.
fn check(operation: &'static str, error: *mut c_char) -> Result<()> {
    if error.is_null() {
        return Ok(());
    }
    let message = unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned();
    unsafe { ffi::porthole_native_string_free(error) };
    Err(CaptureTransferError::NativeBackend { operation, message })
}

/// (IOSurface fourcc, bytes per element, MTLPixelFormat raw value).
fn format_desc(format: PixelFormat) -> Result<(u32, u32, u64)> {
    match format {
        // 'BGRA' / MTLPixelFormatBGRA8Unorm
        PixelFormat::Bgra8Unorm => Ok((0x4247_5241, 4, 80)),
        // 'RGBA' / MTLPixelFormatRGBA8Unorm
        PixelFormat::Rgba8Unorm => Ok((0x5247_4241, 4, 70)),
        PixelFormat::Unknown => Err(CaptureTransferError::NativeBackend {
            operation: "format-desc",
            message: "unknown pixel format has no IOSurface mapping".to_string(),
        }),
    }
}

/// Ids unique across daemon restarts: pid in the high bits, a process-local
/// counter in the low bits. Pool and fence ids share the scheme.
fn next_unique_id(counter: &AtomicU64) -> u64 {
    let pid = std::process::id() as u64;
    (pid << 32) | counter.fetch_add(1, Ordering::Relaxed)
}

static NEXT_POOL_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_FENCE_ID: AtomicU64 = AtomicU64::new(1);

/// A Metal device + command queue. One per producer or consumer; cheap to
/// create, thread-safe to use.
#[derive(Debug)]
pub struct MetalContext {
    raw: NonNull<c_void>,
}

// Metal devices, queues, and shared events are documented thread-safe.
unsafe impl Send for MetalContext {}
unsafe impl Sync for MetalContext {}

impl MetalContext {
    pub fn new() -> Result<Self> {
        let mut raw: *mut c_void = std::ptr::null_mut();
        check("metal-create", unsafe { ffi::porthole_native_metal_create(&mut raw) })?;
        Ok(Self {
            raw: NonNull::new(raw).expect("shim returned NULL metal context without error"),
        })
    }

    /// Submit a GPU wait ahead of subsequent work on this context's queue.
    /// Returns after submission, without blocking the calling thread. The
    /// event must be compatible with this context's Metal device, and its
    /// signal must not depend on later work on this same queue.
    pub fn enqueue_wait(&self, event: &ConsumerFence, value: u64) -> Result<()> {
        check("metal-enqueue-wait", unsafe {
            ffi::porthole_native_metal_enqueue_wait(self.raw.as_ptr(), event.raw.as_ptr(), value)
        })
    }
}

impl Drop for MetalContext {
    fn drop(&mut self) {
        unsafe { ffi::porthole_native_metal_destroy(self.raw.as_ptr()) };
    }
}

/// A retained IOSurface reference. This is the macOS `SurfaceHandle`: the XPC
/// transport encodes it as an object; in-process consumers use it directly.
#[derive(Debug)]
pub struct IoSurface {
    raw: NonNull<c_void>,
}

// IOSurface is a thread-safe CF type.
unsafe impl Send for IoSurface {}
unsafe impl Sync for IoSurface {}

impl IoSurface {
    /// Allocate a standalone surface (tests and synthetic sources; real
    /// captured surfaces arrive from SCK).
    pub fn allocate(width: u32, height: u32, format: PixelFormat) -> Result<Self> {
        let (fourcc, bytes_per_element, _) = format_desc(format)?;
        let mut raw: *mut c_void = std::ptr::null_mut();
        check("surface-create", unsafe {
            ffi::porthole_native_surface_create(width, height, fourcc, bytes_per_element, &mut raw)
        })?;
        Ok(Self {
            raw: NonNull::new(raw).expect("shim returned NULL surface without error"),
        })
    }

    /// Adopt a +1 retained IOSurfaceRef (e.g. from an XPC decode).
    /// Ownership transfers to the wrapper.
    ///
    /// # Safety
    /// `raw` must be a retained IOSurfaceRef the caller owns.
    #[must_use]
    pub unsafe fn from_retained(raw: NonNull<c_void>) -> Self {
        Self { raw }
    }

    /// Wrap a borrowed IOSurfaceRef, retaining it — e.g. an SCK callback's
    /// surface, which the sample buffer keeps alive only for the callback's
    /// duration.
    ///
    /// # Safety
    /// `raw` must be a valid IOSurfaceRef for the duration of this call.
    #[must_use]
    pub unsafe fn from_borrowed(raw: NonNull<c_void>) -> Self {
        unsafe { ffi::porthole_native_surface_retain(raw.as_ptr()) };
        Self { raw }
    }

    /// The raw IOSurfaceRef, borrowed (e.g. for the XPC transport to encode).
    #[must_use]
    pub fn as_raw(&self) -> *mut c_void {
        self.raw.as_ptr()
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        unsafe { ffi::porthole_native_surface_width(self.raw.as_ptr()) }
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        unsafe { ffi::porthole_native_surface_height(self.raw.as_ptr()) }
    }

    /// Whether any process is using the surface (`IOSurfaceIsInUse`).
    #[must_use]
    pub fn is_in_use(&self) -> bool {
        unsafe { ffi::porthole_native_surface_in_use(self.raw.as_ptr()) != 0 }
    }

    /// Consumer-side hold (`IOSurfaceIncrementUseCount`). Per the hold
    /// protocol in jackstay_ring.h, take the hold *before* re-validating the
    /// ring entry's liveness.
    pub fn hold(&self) {
        unsafe { ffi::porthole_native_surface_hold(self.raw.as_ptr()) };
    }

    /// Consumer-side release (`IOSurfaceDecrementUseCount`).
    pub fn release_hold(&self) {
        unsafe { ffi::porthole_native_surface_unhold(self.raw.as_ptr()) };
    }

    /// Write tightly-packed pixels (`width * height * bpe` bytes) into the
    /// surface, handling its row stride.
    pub fn write_pixels(&self, pixels: &[u8]) -> Result<()> {
        check("surface-write", unsafe {
            ffi::porthole_native_surface_write(self.raw.as_ptr(), pixels.as_ptr(), pixels.len())
        })
    }

    /// Read the surface into a tightly-packed buffer.
    pub fn read_pixels(&self, pixels: &mut [u8]) -> Result<()> {
        check("surface-read", unsafe {
            ffi::porthole_native_surface_read(self.raw.as_ptr(), pixels.as_mut_ptr(), pixels.len())
        })
    }
}

impl Clone for IoSurface {
    fn clone(&self) -> Self {
        unsafe { ffi::porthole_native_surface_retain(self.raw.as_ptr()) };
        Self { raw: self.raw }
    }
}

impl Drop for IoSurface {
    fn drop(&mut self) {
        unsafe { ffi::porthole_native_surface_release(self.raw.as_ptr()) };
    }
}

/// A retained `MTLSharedEventHandle`. This is the macOS `SyncHandle`: it
/// refuses byte serialization and crosses a process boundary only inside an
/// NSXPCCoder message (ADR-0007).
#[derive(Debug)]
pub struct SharedEventHandle {
    raw: NonNull<c_void>,
}

unsafe impl Send for SharedEventHandle {}
unsafe impl Sync for SharedEventHandle {}

impl SharedEventHandle {
    /// Adopt a +1 retained MTLSharedEventHandle (e.g. from an XPC decode).
    ///
    /// # Safety
    /// `raw` must be a retained MTLSharedEventHandle the caller owns.
    #[must_use]
    pub unsafe fn from_retained(raw: NonNull<c_void>) -> Self {
        Self { raw }
    }

    /// The raw handle object, borrowed (for the XPC transport to encode).
    #[must_use]
    pub fn as_raw(&self) -> *mut c_void {
        self.raw.as_ptr()
    }
}

impl Drop for SharedEventHandle {
    fn drop(&mut self) {
        unsafe { ffi::porthole_native_object_release(self.raw.as_ptr()) };
    }
}

/// A captured frame on the native path: a retained IOSurface from the
/// platform source (SCK hands these out per frame callback).
#[derive(Debug)]
pub struct MacosCapturedFrame {
    pub surface: IoSurface,
}

/// The producer-side pool: `slot_count` IOSurfaces with pre-wrapped Metal
/// textures, allocated once per stream config generation.
#[derive(Debug)]
pub struct MacosSurfacePool {
    raw: NonNull<c_void>,
    pool_id: u64,
    slot_count: u32,
}

unsafe impl Send for MacosSurfacePool {}

impl Drop for MacosSurfacePool {
    fn drop(&mut self) {
        unsafe { ffi::porthole_native_pool_destroy(self.raw.as_ptr()) };
    }
}

/// The stream's `MTLSharedEvent`.
#[derive(Debug)]
pub struct MacosFence {
    waiter: Option<std::sync::Arc<ConsumerFence>>,
    last_render: Option<u64>,
    raw: NonNull<c_void>,
    fence_id: u64,
}

unsafe impl Send for MacosFence {}

impl Drop for MacosFence {
    fn drop(&mut self) {
        unsafe { ffi::porthole_native_event_destroy(self.raw.as_ptr()) };
    }
}

/// An encoded-but-uncommitted blit, between `stage_frame` and `signal_fence`.
#[derive(Debug)]
struct PendingStage {
    raw: NonNull<c_void>,
}

unsafe impl Send for PendingStage {}

impl Drop for PendingStage {
    fn drop(&mut self) {
        unsafe { ffi::porthole_native_stage_destroy(self.raw.as_ptr()) };
    }
}

/// The real macOS backend. See the module docs for the staging model.
#[derive(Debug)]
pub struct MacosFrameBackend {
    metal: MetalContext,
    pending: Option<PendingStage>,
}

impl MacosFrameBackend {
    pub fn new() -> Result<Self> {
        Ok(Self {
            metal: MetalContext::new()?,
            pending: None,
        })
    }

    #[must_use]
    pub fn metal(&self) -> &MetalContext {
        &self.metal
    }
}

impl super::arena::NativeArenaProducer<MacosFrameBackend> {
    /// Give a renderer exclusive write access to one recyclable IOSurface.
    /// The closure runs at most once, and never when the arena drops the frame.
    /// The queue signals the producer timeline after the submitted writes.
    ///
    /// # Safety
    /// Return a live Metal command queue valid until this call returns. Submit
    /// all writes on it before returning from the closure. Never access the
    /// slot outside that submission, including through cached texture views.
    pub unsafe fn render_into(
        &mut self,
        timestamp_ns: u64,
        render: impl FnOnce(&IoSurface, u32) -> Result<*mut c_void>,
    ) -> std::result::Result<crate::acquisition::arena::PublishOutcome, crate::acquisition::arena::ArenaError> {
        self.publish_with(timestamp_ns, None, |_, pool, slot, fence, value| {
            // SAFETY: the caller satisfies the queue and surface contract.
            unsafe { render_slot(pool, slot, fence, value, render) }
        })
    }

    /// Hold one retired slot private until the ordered Metal signal. Control
    /// traffic and shutdown can take the producer lock during the wait.
    /// A competing write or reconfiguration is rejected until publication.
    ///
    /// # Safety
    /// The same queue and surface restrictions as [Self::render_into] apply.
    pub unsafe fn render_completed(
        owner: &std::sync::Mutex<Self>,
        timestamp_ns: u64,
        render: impl FnOnce(&IoSurface, u32) -> Result<*mut c_void>,
    ) -> std::result::Result<crate::acquisition::arena::PublishOutcome, crate::acquisition::arena::ArenaError> {
        // SAFETY: caller owns the queue and submission.
        match unsafe { begin_render(owner, None, timestamp_ns, render) }? {
            Some(ticket) => {
                let (_, ready) = completion(&ticket);
                finish_render(owner, ticket, ready)
            }
            None => Ok(PublishOutcome::Dropped),
        }
    }
}

use crate::acquisition::arena::{ArenaError, PublishOutcome};
use std::sync::{Arc, Mutex, mpsc};
type SharedWriter = Mutex<super::arena::NativeArenaProducer<MacosFrameBackend>>;
type Ticket = (Arc<ConsumerFence>, u64, u64);

unsafe fn begin_render(
    owner: &SharedWriter,
    predecessor: Option<(u64, u64)>,
    timestamp_ns: u64,
    render: impl FnOnce(&IoSurface, u32) -> Result<*mut c_void>,
) -> std::result::Result<Option<Ticket>, ArenaError> {
    let lock = || owner.lock().map_err(|_| ArenaError::Closed);
    let mut wait = None;
    let prepared = lock()?.prepare_with(timestamp_ns, None, predecessor, |backend, pool, slot, fence, value| {
        if fence.waiter.is_none() {
            let handle = backend.export_sync_handle(fence)?;
            fence.waiter = Some(std::sync::Arc::new(ConsumerFence::from_handle(&backend.metal, &handle)?));
        }
        // SAFETY: the caller satisfies the queue and surface contract.
        unsafe { render_slot(pool, slot, fence, value, render) }?;
        wait = Some((fence.waiter.as_ref().unwrap().clone(), value, fence.fence_id));
        Ok(())
    })?;
    if !prepared {
        return Ok(None);
    }
    Ok(wait)
}
// A separate one-shot per ticket keeps publication FIFO even when Metal
// delivers the callbacks in reverse order. A late callback after cancellation
// owns only its sender, never the event, arena or device.
fn completion((event, value, _): &Ticket) -> (mpsc::SyncSender<bool>, mpsc::Receiver<bool>) {
    let (cancel, ready) = mpsc::sync_channel(1);
    let signal = cancel.clone();
    event.on_signal(*value, move || {
        let _ = signal.try_send(true);
    });
    (cancel, ready)
}

fn finish_render(
    owner: &SharedWriter,
    (event, value, id): Ticket,
    ready: mpsc::Receiver<bool>,
) -> std::result::Result<PublishOutcome, ArenaError> {
    let signaled = ready.recv().unwrap_or(false);
    drop(event);
    owner.lock().map_err(|_| ArenaError::Closed)?.finish_render(id, value, signaled)
}

/// Serial Metal queue, two private writes at most, one ordered completion
/// worker. Drain before changing queues or retiring the producing device.
pub struct RenderPipeline {
    owner: Arc<SharedWriter>,
    tickets: Option<mpsc::SyncSender<(Ticket, mpsc::Receiver<bool>)>>,
    replies: mpsc::Receiver<std::result::Result<PublishOutcome, ArenaError>>,
    worker: Option<std::thread::JoinHandle<()>>,
    last: Option<(u64, u64)>,
    pending: std::collections::VecDeque<mpsc::SyncSender<bool>>,
}

impl RenderPipeline {
    pub fn new(owner: Arc<SharedWriter>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(2);
        let (reply, replies) = mpsc::sync_channel(2);
        let renderer = owner.clone();
        let worker = std::thread::Builder::new().name("jackstay-metal-ready".into()).spawn(move || {
            while let Ok((ticket, ready)) = rx.recv() {
                let result = finish_render(&renderer, ticket, ready);
                let failed = result.is_err();
                if reply.send(result).is_err() || failed {
                    break;
                }
            }
        })?;
        Ok(Self {
            owner,
            tickets: Some(tx),
            replies,
            worker: Some(worker),
            last: None,
            pending: std::collections::VecDeque::with_capacity(2),
        })
    }

    fn retire(&mut self) -> std::result::Result<(), ArenaError> {
        let result = self.replies.recv().map_err(|_| ArenaError::Closed)?;
        self.pending.pop_front();
        result.map(|_| ())
    }

    pub fn drain(&mut self) -> std::result::Result<(), ArenaError> {
        while !self.pending.is_empty() {
            self.retire()?;
        }
        self.last = None;
        Ok(())
    }

    /// Returns whether a slot was submitted. Publication is asynchronous.
    /// # Safety
    /// Follow NativeArenaProducer::render_into and use one ordered Metal
    /// queue for every write until drain returns successfully.
    pub unsafe fn submit(
        &mut self,
        timestamp_ns: u64,
        render: impl FnOnce(&IoSurface, u32) -> Result<*mut c_void>,
    ) -> std::result::Result<bool, ArenaError> {
        if self.pending.len() == 2 {
            self.retire()?;
        }
        // SAFETY: the caller maintains exclusive ordered queue access.
        let Some(ticket) = (unsafe { begin_render(&self.owner, self.last, timestamp_ns, render) })? else {
            return Ok(false);
        };
        self.last = Some((ticket.2, ticket.1));
        let (cancel, ready) = completion(&ticket);
        self.tickets
            .as_ref()
            .unwrap()
            .send((ticket, ready))
            .map_err(|_| ArenaError::Closed)?;
        self.pending.push_back(cancel);
        Ok(true)
    }
}
impl Drop for RenderPipeline {
    fn drop(&mut self) {
        self.tickets.take();
        // Drain is the explicit publication barrier. Abandoning unsignalled
        // writes instead closes the producer, preserving the GPU holds.
        for cancel in self.pending.drain(..) {
            let _ = cancel.try_send(false);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

unsafe fn render_slot(
    pool: &mut MacosSurfacePool,
    slot: u32,
    fence: &mut MacosFence,
    value: u64,
    render: impl FnOnce(&IoSurface, u32) -> Result<*mut c_void>,
) -> Result<()> {
    // SAFETY: the common arena just claimed this index in the active pool.
    let raw = unsafe { ffi::porthole_native_pool_copy_surface(pool.raw.as_ptr(), slot) };
    // SAFETY: copy_surface transfers one retain.
    let surface = unsafe { IoSurface::from_retained(NonNull::new(raw).expect("live pool slot")) };
    let queue = render(&surface, slot)?;
    fence.last_render = Some(value);
    // SAFETY: queue lifetime is guaranteed by the caller, fence by the arena.
    check("render-ready", unsafe {
        ffi::porthole_native_render_ready(queue, fence.raw.as_ptr(), value)
    })
}

impl NativeFrameBackend for MacosFrameBackend {
    type CapturedFrame = MacosCapturedFrame;
    type SurfacePool = MacosSurfacePool;
    type Fence = MacosFence;
    type SurfaceHandle = IoSurface;
    type SyncHandle = SharedEventHandle;

    fn payload_kind(&self) -> PayloadKind {
        PayloadKind::IoSurface
    }

    fn allocate_surface_pool(&mut self, params: &NativeStreamParams, slot_count: u32) -> Result<MacosSurfacePool> {
        super::arena::ArenaNativeBackend::allocate_surface_pool_bounded(self, params, slot_count, u64::MAX)
    }

    fn pool_id(&self, pool: &MacosSurfacePool) -> u64 {
        pool.pool_id
    }

    fn claim_reusable_slot(&mut self, pool: &mut MacosSurfacePool, candidates: &[SlotReuseCandidate]) -> Result<SlotClaim> {
        for candidate in candidates {
            // IOSurfaceIsInUse is the cross-process signal (a global bool,
            // not a count): any consumer hold, and any still-in-flight GPU
            // work that references the surface, keeps it true — both
            // correctly block reuse.
            let in_use = unsafe { ffi::porthole_native_pool_surface_in_use(pool.raw.as_ptr(), candidate.slot_id) } != 0;
            if !in_use {
                return Ok(SlotClaim::Ready {
                    slot_id: candidate.slot_id,
                });
            }
        }
        Ok(SlotClaim::WouldBlock)
    }

    fn stage_frame(&mut self, pool: &mut MacosSurfacePool, slot_id: u32, frame: &MacosCapturedFrame) -> Result<()> {
        if self.pending.is_some() {
            return Err(CaptureTransferError::NativeBackend {
                operation: "stage-frame",
                message: "previous staged frame was never signalled".to_string(),
            });
        }
        let mut raw: *mut c_void = std::ptr::null_mut();
        check("stage-frame", unsafe {
            ffi::porthole_native_stage_blit(
                self.metal.raw.as_ptr(),
                pool.raw.as_ptr(),
                slot_id,
                frame.surface.as_raw(),
                &mut raw,
            )
        })?;
        self.pending = Some(PendingStage {
            raw: NonNull::new(raw).expect("shim returned NULL stage without error"),
        });
        Ok(())
    }

    fn export_surface_handles(&self, pool: &MacosSurfacePool) -> Result<Vec<IoSurface>> {
        Ok((0..pool.slot_count)
            .map(|slot_id| {
                let raw = unsafe { ffi::porthole_native_pool_copy_surface(pool.raw.as_ptr(), slot_id) };
                unsafe { IoSurface::from_retained(NonNull::new(raw).expect("pool slot surface is never NULL")) }
            })
            .collect())
    }

    fn create_fence(&mut self) -> Result<MacosFence> {
        let mut raw: *mut c_void = std::ptr::null_mut();
        check("create-fence", unsafe {
            ffi::porthole_native_event_create(self.metal.raw.as_ptr(), &mut raw)
        })?;
        Ok(MacosFence {
            waiter: None,
            last_render: None,
            raw: NonNull::new(raw).expect("shim returned NULL event without error"),
            fence_id: next_unique_id(&NEXT_FENCE_ID),
        })
    }

    fn fence_id(&self, fence: &MacosFence) -> u64 {
        fence.fence_id
    }

    fn signal_fence(&mut self, fence: &mut MacosFence, value: u64) -> Result<()> {
        let Some(stage) = self.pending.take() else {
            return Err(CaptureTransferError::NativeBackend {
                operation: "signal-fence",
                message: "no staged frame to signal".to_string(),
            });
        };
        // A previous direct writer may have used a different queue.
        if let Some(previous) = fence.last_render.take() {
            check("wait-for-render", unsafe {
                ffi::porthole_native_metal_enqueue_wait(self.metal.raw.as_ptr(), fence.raw.as_ptr(), previous)
            })?;
        }
        // porthole_native_stage_commit takes ownership via __bridge_transfer;
        // forget the PendingStage so its Drop does not also call
        // porthole_native_stage_destroy (which would double-free).
        let raw = stage.raw;
        std::mem::forget(stage);
        check("signal-fence", unsafe {
            ffi::porthole_native_stage_commit(raw.as_ptr(), fence.raw.as_ptr(), value)
        })
    }

    fn export_sync_handle(&self, fence: &MacosFence) -> Result<SharedEventHandle> {
        let raw = unsafe { ffi::porthole_native_event_copy_handle(fence.raw.as_ptr()) };
        Ok(unsafe { SharedEventHandle::from_retained(NonNull::new(raw).expect("newSharedEventHandle is never NULL")) })
    }
}

/// The consumer's side of the fence: resolve the transferred handle against
/// a local Metal device and wait on per-frame timeline values.
#[derive(Debug)]
pub struct ConsumerFence {
    raw: NonNull<c_void>,
}

/// GPU completion and optional synchronization for the offscreen diagnostic
/// sampler. Submission notification is CPU-side and deliberately separate from
/// the GPU-encoded release event.
pub struct SampleCompletion<'a> {
    pub release: (&'a ConsumerFence, u64),
    pub before_sample: Option<(&'a ConsumerFence, u64)>,
    pub submitted: Option<(&'a ConsumerFence, u64)>,
}

impl crate::acquisition::arena::ReleaseTimeline for ConsumerFence {
    fn completed_value(&self) -> Result<u64> {
        Ok(self.signaled_value())
    }

    fn notify_at(&self, value: u64, notification: crate::acquisition::arena::ReleaseNotification) -> Result<()> {
        self.on_signal(value, move || {
            let _ = notification.notify();
        });
        Ok(())
    }
}

impl ConsumerFence {
    fn on_signal<F: Fn() + Send + Sync + 'static>(&self, value: u64, callback: F) {
        unsafe extern "C" fn notify<F: Fn()>(context: *mut c_void) {
            // SAFETY: the callback token owns this box throughout the call.
            let callback = unsafe { &*context.cast::<F>() };
            callback();
        }
        unsafe extern "C" fn destroy<F>(context: *mut c_void) {
            // SAFETY: called once from the callback token's dealloc.
            drop(unsafe { Box::from_raw(context.cast::<F>()) });
        }
        // SAFETY: the shim takes ownership even if already signalled. Both
        // callbacks above only issue non-blocking notifications.
        unsafe {
            ffi::porthole_native_event_notify(
                self.raw.as_ptr(),
                value,
                Box::into_raw(Box::new(callback)).cast(),
                notify::<F>,
                destroy::<F>,
            );
        }
    }
}

impl super::arena::ArenaNativeBackend for MacosFrameBackend {
    fn pool_allocation_upper_bound(&self, params: &NativeStreamParams, slot_count: u32) -> Result<u64> {
        let (_, bytes_per_element, _) = format_desc(params.pixel_format)?;
        let mut bytes = 0;
        check("native-pool-preflight", unsafe {
            ffi::porthole_native_pool_allocation_bound(params.width, params.height, bytes_per_element, slot_count, &mut bytes)
        })?;
        Ok(bytes)
    }

    fn allocate_surface_pool_bounded(
        &mut self,
        params: &NativeStreamParams,
        slot_count: u32,
        reserved_bytes: u64,
    ) -> Result<MacosSurfacePool> {
        let (fourcc, bytes_per_element, mtl_format) = format_desc(params.pixel_format)?;
        let mut raw: *mut c_void = std::ptr::null_mut();
        check("allocate-surface-pool", unsafe {
            ffi::porthole_native_pool_create(
                self.metal.raw.as_ptr(),
                params.width,
                params.height,
                fourcc,
                bytes_per_element,
                mtl_format,
                slot_count,
                reserved_bytes,
                &mut raw,
            )
        })?;
        Ok(MacosSurfacePool {
            raw: NonNull::new(raw).expect("shim returned NULL pool without error"),
            pool_id: next_unique_id(&NEXT_POOL_ID),
            slot_count,
        })
    }

    fn allocated_pool_bytes(&self, pool: &MacosSurfacePool) -> Result<u64> {
        self.export_surface_handles(pool)?.iter().try_fold(0_u64, |total, surface| {
            // SAFETY: each handle is a retained IOSurface exported by this pool.
            let bytes = unsafe { ffi::porthole_native_surface_allocation_size(surface.as_raw()) };
            total.checked_add(bytes).ok_or_else(|| CaptureTransferError::NativeBackend {
                operation: "native-pool-footprint",
                message: "IOSurface allocation total overflow".to_owned(),
            })
        })
    }

    fn completed_producer_value(&self, fence: &MacosFence) -> Result<u64> {
        // SAFETY: the backend owns the live event created for this fence.
        Ok(unsafe { ffi::porthole_native_event_signaled_value(fence.raw.as_ptr()) })
    }

    fn producer_completion_timeline(&self, fence: &MacosFence) -> Result<std::sync::Arc<dyn crate::acquisition::arena::ReleaseTimeline>> {
        let handle = self.export_sync_handle(fence)?;
        Ok(std::sync::Arc::new(ConsumerFence::from_handle(&self.metal, &handle)?))
    }
}

unsafe impl Send for ConsumerFence {}
unsafe impl Sync for ConsumerFence {}

impl ConsumerFence {
    pub fn new(metal: &MetalContext) -> Result<Self> {
        let mut raw = std::ptr::null_mut();
        check("create-consumer-event", unsafe {
            ffi::porthole_native_event_create(metal.raw.as_ptr(), &mut raw)
        })?;
        Ok(Self {
            raw: NonNull::new(raw).expect("successful event creation returned null"),
        })
    }

    pub fn export_handle(&self) -> Result<SharedEventHandle> {
        let raw = unsafe { ffi::porthole_native_event_copy_handle(self.raw.as_ptr()) };
        let raw = NonNull::new(raw).ok_or_else(|| CaptureTransferError::NativeBackend {
            operation: "export-consumer-event",
            message: "shared event handle creation failed".to_owned(),
        })?;
        Ok(unsafe { SharedEventHandle::from_retained(raw) })
    }

    /// Signal CPU completion or open a CPU-controlled gate. For a release
    /// timeline, all work covered by `value` must have finished before calling.
    pub fn signal_cpu(&self, value: u64) {
        unsafe { ffi::porthole_native_event_signal_cpu(self.raw.as_ptr(), value) };
    }

    pub fn from_handle(metal: &MetalContext, handle: &SharedEventHandle) -> Result<Self> {
        // SAFETY: the owning handle remains live throughout the import.
        unsafe { Self::from_borrowed_handle(metal, handle.raw) }
    }

    /// Import a borrowed MTLSharedEventHandle into an independently owned event.
    /// The caller may dispose its handle after this call returns.
    ///
    /// # Safety
    /// `handle` must be a valid MTLSharedEventHandle for this call's duration.
    pub unsafe fn from_borrowed_handle(metal: &MetalContext, handle: NonNull<c_void>) -> Result<Self> {
        let mut raw: *mut c_void = std::ptr::null_mut();
        check("fence-from-handle", unsafe {
            ffi::porthole_native_event_from_handle(metal.raw.as_ptr(), handle.as_ptr(), &mut raw)
        })?;
        Ok(Self {
            raw: NonNull::new(raw).expect("shim returned NULL event without error"),
        })
    }

    /// Observe a live `id<MTLSharedEvent>` of this process, e.g. the one a
    /// viewer signals after its last use of a frame. The event is retained.
    ///
    /// # Safety
    /// `event` must be a valid `id<MTLSharedEvent>` for this call's duration.
    #[must_use]
    pub unsafe fn from_event(event: NonNull<c_void>) -> Self {
        // SAFETY: the caller's guarantee; retaining never returns null for it.
        Self {
            raw: unsafe { NonNull::new_unchecked(ffi::porthole_native_object_retain(event.as_ptr())) },
        }
    }

    /// Block until the timeline reaches `value`; false on timeout. This is a
    /// CPU wait, for tests and diagnostics — a real viewer GPU-waits on the
    /// fence by encoding the wait on its present command buffer (see
    /// [`Self::sample_offscreen`] and the C viewer's Metal path) so sampling
    /// is gated GPU-side without blocking a thread.
    #[must_use]
    pub fn wait(&self, value: u64, timeout_ms: u64) -> bool {
        unsafe { ffi::porthole_native_event_wait(self.raw.as_ptr(), value, timeout_ms) != 0 }
    }

    #[must_use]
    pub fn signaled_value(&self) -> u64 {
        unsafe { ffi::porthole_native_event_signaled_value(self.raw.as_ptr()) }
    }

    /// The consumer present path, rendered to an offscreen readback buffer so
    /// it is testable without a display: latch `surface` into a texture on
    /// `metal`, GPU-wait for `fence_value` on this fence, blit, and read back
    /// `width * height * 4` BGRA8 bytes. No CPU fence wait — the GPU-encoded
    /// wait is what orders the sample after the producer's staging blit.
    ///
    /// `metal` must be the same device this fence was resolved against in
    /// [`Self::from_handle`]; the event belongs to that device.
    pub fn sample_offscreen(
        &self,
        metal: &MetalContext,
        surface: &IoSurface,
        fence_value: u64,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>> {
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        check("consumer-sample", unsafe {
            ffi::porthole_native_consumer_sample(
                metal.raw.as_ptr(),
                self.raw.as_ptr(),
                fence_value,
                surface.as_raw(),
                width,
                height,
                pixels.as_mut_ptr(),
                pixels.len(),
            )
        })?;
        Ok(pixels)
    }

    pub fn sample_offscreen_with_completion(
        &self,
        metal: &MetalContext,
        surface: &IoSurface,
        fence_value: u64,
        dimensions: (u32, u32),
        completion: SampleCompletion<'_>,
    ) -> Result<Vec<u8>> {
        let (width, height) = dimensions;
        let mut pixels = vec![0; width as usize * height as usize * 4];
        let (gate, gate_value) = completion
            .before_sample
            .map_or((std::ptr::null_mut(), 0), |(event, value)| (event.raw.as_ptr(), value));
        let (submitted, submitted_value) = completion
            .submitted
            .map_or((std::ptr::null_mut(), 0), |(event, value)| (event.raw.as_ptr(), value));
        check("consumer-sample-completion", unsafe {
            ffi::porthole_native_consumer_sample_ordered(
                metal.raw.as_ptr(),
                self.raw.as_ptr(),
                fence_value,
                surface.as_raw(),
                width,
                height,
                pixels.as_mut_ptr(),
                pixels.len(),
                completion.release.0.raw.as_ptr(),
                completion.release.1,
                gate,
                gate_value,
                submitted,
                submitted_value,
            )
        })?;
        Ok(pixels)
    }
}

impl Drop for ConsumerFence {
    fn drop(&mut self) {
        unsafe { ffi::porthole_native_event_destroy(self.raw.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::{ConsumerFence, IoSurface, MacosCapturedFrame, MacosFrameBackend, MetalContext};
    use crate::{
        model::{ColorSpace, PixelFormat},
        native::{NativeStreamParams, NativeTrackProducer, PoolExhaustionPolicy},
    };

    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 48;

    fn params() -> NativeStreamParams {
        NativeStreamParams {
            width: WIDTH,
            height: HEIGHT,
            pixel_format: PixelFormat::Bgra8Unorm,
            color_space: ColorSpace::Srgb,
            modifier: 0,
        }
    }

    fn producer() -> NativeTrackProducer<MacosFrameBackend> {
        let backend = MacosFrameBackend::new().expect("Metal device required for backend tests");
        NativeTrackProducer::new(backend, params(), 2, 3, PoolExhaustionPolicy::Fail).unwrap()
    }

    fn gradient(seed: u8) -> Vec<u8> {
        (0..WIDTH as usize * HEIGHT as usize * 4)
            .map(|i| (i as u8).wrapping_add(seed))
            .collect()
    }

    fn captured(seed: u8) -> MacosCapturedFrame {
        let surface = IoSurface::allocate(WIDTH, HEIGHT, PixelFormat::Bgra8Unorm).unwrap();
        surface.write_pixels(&gradient(seed)).unwrap();
        MacosCapturedFrame { surface }
    }

    #[test]
    fn render_notifications_wait_for_the_event_and_allow_cancellation() {
        use std::{
            sync::{Arc, mpsc::RecvTimeoutError},
            time::Duration,
        };
        let metal = MetalContext::new().unwrap();
        let fence = Arc::new(ConsumerFence::new(&metal).unwrap());
        let (_cancel, ready) = super::completion(&(fence.clone(), 1, 1));
        assert_eq!(ready.recv_timeout(Duration::from_millis(1100)), Err(RecvTimeoutError::Timeout));
        fence.signal_cpu(1);
        assert!(ready.recv_timeout(Duration::from_secs(5)).unwrap());

        let (cancel, ready) = super::completion(&(fence.clone(), 2, 1));
        cancel.try_send(false).unwrap();
        assert!(!ready.recv().unwrap());
        drop(ready);
        fence.signal_cpu(2);
        // Registration after completion must also work.
        let (_, ready) = super::completion(&(fence, 2, 1));
        assert!(ready.recv_timeout(Duration::from_secs(5)).unwrap());
    }

    #[test]
    fn blit_round_trip_publishes_pixels_and_signals_fence() {
        let mut producer = producer();
        let grant = producer.grant_attach(1).unwrap();

        let cursor = producer.publish(&captured(7), 1).unwrap().cursor().unwrap();
        let entry = producer.control_page().read_latest_lossy_entry().unwrap().unwrap();
        assert_eq!(entry.cursor, cursor);
        assert_eq!(entry.pool_id, grant.pool_id);

        // Consumer side: resolve the fence handle, wait for the frame's
        // value, then read the slot surface the grant transferred.
        let metal = MetalContext::new().unwrap();
        let fence = ConsumerFence::from_handle(&metal, &grant.sync_handle).unwrap();
        assert!(fence.wait(entry.fence_value, 5_000), "fence not signalled within 5s");

        let surface = &grant.surface_handles[entry.slot_id as usize];
        let mut pixels = vec![0u8; WIDTH as usize * HEIGHT as usize * 4];
        surface.read_pixels(&mut pixels).unwrap();
        assert_eq!(pixels, gradient(7), "blitted pixels do not match the captured frame");
    }

    #[test]
    fn consumer_gpu_sample_is_zero_copy_and_fence_ordered() {
        let mut producer = producer();
        let grant = producer.grant_attach(1).unwrap();

        // The producer signals the fence on the same command buffer as its
        // staging blit (#84), so the timeline only reaches fence_value once
        // the pool surface actually holds these pixels.
        producer.publish(&captured(9), 1).unwrap();
        let entry = producer.control_page().read_latest_lossy_entry().unwrap().unwrap();

        // A consumer with its OWN device, as a real viewer has. Resolve the
        // transferred handle and GPU-sample the slot surface with NO CPU
        // fence wait: the GPU-encoded encodeWaitForEvent is the only thing
        // ordering the sample after the producer's blit. Correct pixels prove
        // both the zero-copy IOSurface latch and the GPU ordering.
        let metal = MetalContext::new().unwrap();
        let fence = ConsumerFence::from_handle(&metal, &grant.sync_handle).unwrap();
        let surface = &grant.surface_handles[entry.slot_id as usize];
        let sampled = fence
            .sample_offscreen(&metal, surface, entry.fence_value, entry.width, entry.height)
            .unwrap();
        assert_eq!(sampled, gradient(9), "GPU-sampled pixels do not match the published frame");
    }

    #[test]
    fn frames_rotate_pool_slots_and_advance_the_timeline() {
        let mut producer = producer();
        let grant = producer.grant_attach(1).unwrap();
        let metal = MetalContext::new().unwrap();
        let fence = ConsumerFence::from_handle(&metal, &grant.sync_handle).unwrap();

        for sequence in 1..=4u64 {
            producer.publish(&captured(sequence as u8), sequence).unwrap();
            let entry = producer.control_page().read_latest_lossy_entry().unwrap().unwrap();
            assert_eq!(entry.sequence, sequence);
            assert!(fence.wait(entry.fence_value, 5_000), "frame {sequence} fence not signalled");
            let surface = &grant.surface_handles[entry.slot_id as usize];
            let mut pixels = vec![0u8; WIDTH as usize * HEIGHT as usize * 4];
            surface.read_pixels(&mut pixels).unwrap();
            assert_eq!(pixels, gradient(sequence as u8), "frame {sequence} pixels wrong");
        }
    }

    #[test]
    fn consumer_hold_is_visible_through_the_os_use_count() {
        let mut producer = producer();
        let grant = producer.grant_attach(1).unwrap();
        producer.publish(&captured(1), 1).unwrap();
        let entry = producer.control_page().read_latest_lossy_entry().unwrap().unwrap();

        let surface = &grant.surface_handles[entry.slot_id as usize];
        surface.hold();
        assert!(surface.is_in_use(), "hold not visible via IOSurfaceIsInUse");
        surface.release_hold();
    }

    #[test]
    fn mismatched_capture_dimensions_fail_staging() {
        let mut producer = producer();
        let small = IoSurface::allocate(16, 16, PixelFormat::Bgra8Unorm).unwrap();
        let error = producer.publish(&MacosCapturedFrame { surface: small }, 1).unwrap_err();
        assert!(error.to_string().contains("a resize is a new pool"), "unexpected error: {error}");
    }

    #[test]
    fn mismatched_capture_pixel_format_fails_staging() {
        let mut producer = producer();
        let rgba = IoSurface::allocate(WIDTH, HEIGHT, PixelFormat::Rgba8Unorm).unwrap();
        let error = producer.publish(&MacosCapturedFrame { surface: rgba }, 1).unwrap_err();
        assert!(error.to_string().contains("pixel format"), "unexpected error: {error}");
    }

    #[test]
    fn sync_handle_round_trips_in_process() {
        let mut backend = MacosFrameBackend::new().unwrap();
        let fence = {
            use crate::native::NativeFrameBackend;
            backend.create_fence().unwrap()
        };
        use crate::native::NativeFrameBackend;
        let handle = backend.export_sync_handle(&fence).unwrap();
        let metal = MetalContext::new().unwrap();
        let consumer = ConsumerFence::from_handle(&metal, &handle).unwrap();
        assert_eq!(consumer.signaled_value(), 0);
    }
}
