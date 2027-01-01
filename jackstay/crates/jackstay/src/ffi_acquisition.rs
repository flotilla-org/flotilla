//! C ownership boundary for the common acquisition arena.
//!
//! Hosts move an admitted Rust consumer into this API. Frames retain the same
//! Rust lease; neither this boundary nor its callers maintain another lease book.

#[cfg(unix)]
use std::os::fd::{FromRawFd, OwnedFd as OwnedObject};
#[cfg(windows)]
use std::os::windows::io::{FromRawHandle, OwnedHandle as OwnedObject};
use std::{ptr, time::Duration};

use crate::{
    acquisition::arena::{
        AcquireOutcome, ArenaConsumer, ArenaError, Cancellation, ConfigurationDescriptor, ConfigurationGrant, ConfigurationInstall,
        ConsumerGrant, ConsumerReleaseTimeline, FrameDescriptor, FrameLease, GrantDescriptor, WaitEvents, WaitInterest, WaitOutcome,
    },
    ffi::*,
    linked::LinkedLease,
};

pub const JS_ACQUIRE_LATEST: u32 = 1;
pub const JS_ACQUIRE_NEXT: u32 = 2;
pub const JS_ACQUIRE_EXACT: u32 = 3;
pub const JS_WAIT_DATA: u32 = 1;
pub const JS_WAIT_CAPACITY: u32 = 2;
pub const JS_WAIT_ALL: u32 = 3;

pub struct JsAcquisitionConsumer(ArenaConsumer);

/// `js_cpu_grant_descriptor` and `js_cpu_configuration_descriptor`.
pub type JsCpuGrantDescriptor = GrantDescriptor;
pub type JsCpuConfigurationDescriptor = ConfigurationDescriptor;

pub mod producer;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod session;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub mod setup_server;

/// An owned setup object crossing the C boundary: a file descriptor on POSIX,
/// a `HANDLE` on Windows (`js_os_object` in the header).
#[cfg(unix)]
pub type JsOsObject = i32;
/// An owned setup object crossing the C boundary: a file descriptor on POSIX,
/// a `HANDLE` on Windows (`js_os_object` in the header).
#[cfg(windows)]
pub type JsOsObject = *mut std::ffi::c_void;

/// The value a consumed object slot is set to: -1, or a null `HANDLE`.
#[cfg(unix)]
pub const JS_OS_OBJECT_NONE: JsOsObject = -1;
/// The value a consumed object slot is set to: -1, or a null `HANDLE`.
#[cfg(windows)]
pub const JS_OS_OBJECT_NONE: JsOsObject = ptr::null_mut();

#[cfg(unix)]
fn invalid_object(object: JsOsObject) -> bool {
    object < 0
}

#[cfg(windows)]
fn invalid_object(object: JsOsObject) -> bool {
    // Null and INVALID_HANDLE_VALUE (also the current-process pseudo handle).
    object.is_null() || object as isize == -1
}

/// # Safety
/// `object` is a live object this process exclusively owns; ownership moves.
unsafe fn own_object(object: JsOsObject) -> OwnedObject {
    // SAFETY: the caller transfers sole ownership of this live object.
    #[cfg(unix)]
    return unsafe { OwnedObject::from_raw_fd(object) };
    // SAFETY: as above, for a HANDLE.
    #[cfg(windows)]
    return unsafe { OwnedObject::from_raw_handle(object) };
}

impl JsAcquisitionConsumer {
    /// Transfer an admitted consumer to C. Destroy with
    /// `js_acquisition_consumer_destroy`; outstanding frames remain valid.
    pub fn into_raw(consumer: ArenaConsumer) -> *mut Self {
        Box::into_raw(Box::new(Self(consumer)))
    }
}

/// A frame its holder must release: a transport's lease on a slot, or a linked
/// source's on an image. C sees one opaque handle for both.
pub struct JsAcquiredFrame(Option<Held>);

enum Held {
    Arena(FrameLease),
    Linked(LinkedLease),
}

impl JsAcquiredFrame {
    pub(crate) fn linked(lease: LinkedLease) -> Self {
        Self(Some(Held::Linked(lease)))
    }

    pub(crate) fn as_linked(&self) -> Option<&LinkedLease> {
        match self.held() {
            Held::Linked(lease) => Some(lease),
            Held::Arena(_) => None,
        }
    }

    fn held(&self) -> &Held {
        self.0.as_ref().expect("live C frame")
    }

    fn arena(&self) -> Option<&FrameLease> {
        match self.held() {
            Held::Arena(lease) => Some(lease),
            Held::Linked(_) => None,
        }
    }

    /// The transport's own record of the frame: its slot, fence and cursor.
    /// None for a linked source's, which has no transport.
    #[must_use]
    pub fn descriptor(&self) -> Option<&FrameDescriptor> {
        self.arena().map(FrameLease::descriptor)
    }

    /// Release a linked frame once the session's release timeline reaches
    /// `value`. On failure the frame comes back, still held.
    pub(crate) fn release_linked_at(mut self: Box<Self>, value: u64) -> Result<(), Box<Self>> {
        match self.0.take().expect("live C frame") {
            Held::Linked(lease) => lease.release_at(value).map_err(|lease| {
                self.0 = Some(Held::Linked(lease));
                self
            }),
            held => {
                self.0 = Some(held);
                Err(self)
            }
        }
    }
}

pub struct JsAcquisitionCancellation(pub(crate) Cancellation);
pub struct JsAcquisitionReleaseTimeline(ConsumerReleaseTimeline);

impl JsAcquisitionReleaseTimeline {
    /// Transfer an already registered, consumer-bound completion observer to C.
    pub fn into_raw(timeline: ConsumerReleaseTimeline) -> *mut Self {
        Box::into_raw(Box::new(Self(timeline)))
    }
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct JsAcquisitionRange {
    pub first: u64,
    pub last: u64,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct JsAcquisitionEvents {
    pub data_cursor: u64,
    pub capacity_epoch: u64,
    pub reconfiguration_epoch: u64,
    pub closed: u32,
    pub reserved: u32,
}

impl From<WaitEvents> for JsAcquisitionEvents {
    fn from(value: WaitEvents) -> Self {
        Self {
            data_cursor: value.data_cursor,
            capacity_epoch: value.capacity_epoch,
            reconfiguration_epoch: value.reconfiguration_epoch,
            closed: u32::from(value.closed),
            reserved: 0,
        }
    }
}

pub(crate) fn status(error: ArenaError) -> JsStatus {
    match error {
        ArenaError::Closed => JS_STATUS_CLOSED,
        ArenaError::Configuration(_) => JS_STATUS_INVALID_ARGUMENT,
        _ => JS_STATUS_ERROR,
    }
}

/// Import a single-use CPU grant described by `descriptor`, with its
/// six owned setup objects (FDs, or Windows handles with the access listed in
/// docs/design/acquisition-process-cleanup.md). After argument validation they
/// are consumed on success OR failure, and their entries become
/// [`JS_OS_OBJECT_NONE`]. No extra transport copies may remain.
///
/// # Safety
/// The producer must obey ConsumerGrant::from_parts' shared-memory protocol.
/// This process must be the sole intended recipient; never replay, forward or
/// fork its grant/mappings. `descriptor` must be live and readable. `fds`
/// must reference six distinct, exclusively owned live objects; `out` must
/// point to null. All arguments must be non-aliasing and valid throughout.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquisition_import_cpu(
    descriptor: *const JsCpuGrantDescriptor,
    fds: *mut JsOsObject,
    out: *mut *mut JsAcquisitionConsumer,
) -> JsStatus {
    // SAFETY: caller supplies a live descriptor when non-null.
    let Some(descriptor) = (unsafe { descriptor.as_ref() }).cloned() else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if fds.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    // SAFETY: caller supplies a valid output and a writable array of six FDs.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if !out.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    // SAFETY: checked non-null; array size/alignment/lifetime are caller obligations.
    let fds = unsafe { &mut *fds.cast::<[JsOsObject; 6]>() };
    if fds
        .iter()
        .enumerate()
        .any(|(index, fd)| invalid_object(*fd) || fds[..index].contains(fd))
    {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    let owned = std::mem::replace(fds, [JS_OS_OBJECT_NONE; 6]).map(|fd| {
        // SAFETY: each live object is distinct and its sole ownership moves.
        unsafe { own_object(fd) }
    });
    let is_cpu = descriptor.payload_capacity != 0;
    // SAFETY: these are the intended process's single-use mappings from the
    // conforming producer required by this function's caller contract.
    let result = unsafe { ConsumerGrant::from_parts(descriptor, owned) }.and_then(|grant| {
        if !is_cpu {
            return Err(ArenaError::Configuration("CPU import requires inline storage"));
        }
        ArenaConsumer::from_grant(grant)
    });
    match result {
        Ok(consumer) => {
            *out = JsAcquisitionConsumer::into_raw(consumer);
            JS_STATUS_OK
        }
        Err(error) => status(error),
    }
}

/// Install a single-use CPU replacement offer without changing incarnation or
/// holding credit. Stale offers are disposed and return JS_STATUS_STALE.
///
/// # Safety
/// The producer, recipient and mapping lifetime must obey
/// ConfigurationGrant::from_parts. No replay, forwarding, fork or other FD
/// copies are allowed. `consumer` must be live and exclusively accessed;
/// `descriptor` must be live and `fd` must point to two distinct exclusively
/// owned live object. All arguments must be non-aliasing. After basic validation
/// it is consumed on every outcome and its slot becomes [`JS_OS_OBJECT_NONE`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquisition_install_cpu_configuration(
    consumer: *mut JsAcquisitionConsumer,
    descriptor: *const JsCpuConfigurationDescriptor,
    fd: *mut JsOsObject,
) -> JsStatus {
    // SAFETY: caller supplies a live descriptor when non-null.
    let Some(descriptor) = (unsafe { descriptor.as_ref() }).cloned() else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    // SAFETY: validity, exclusivity and non-aliasing are caller obligations.
    let (Some(consumer), Some(fd)) = (unsafe { consumer.as_mut() }, unsafe { fd.cast::<[JsOsObject; 2]>().as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if fd.iter().any(|object| invalid_object(*object)) || fd[0] == fd[1] {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    // SAFETY: sole ownership of this live object is transferred exactly once.
    let owned = std::mem::replace(fd, [JS_OS_OBJECT_NONE; 2]).map(|object| unsafe { own_object(object) });
    let is_cpu = descriptor.payload_capacity != 0;
    // SAFETY: this consumer is the intended recipient of the conforming
    // producer's single-use replacement as required by the caller contract.
    let result = unsafe { ConfigurationGrant::from_parts(&consumer.0, descriptor, owned) }.and_then(|grant| {
        if !is_cpu {
            return Err(ArenaError::Configuration("CPU replacement requires inline storage"));
        }
        consumer.0.install_configuration(grant)
    });
    match result {
        Ok(ConfigurationInstall::Installed) => JS_STATUS_OK,
        Ok(ConfigurationInstall::Stale) => JS_STATUS_STALE,
        Err(error) => status(error),
    }
}

/// Relinquish unleased configuration storage, preserving leases and admission.
///
/// # Safety
/// `consumer` must be null or a live handle with exclusive access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquisition_relinquish_configuration(consumer: *mut JsAcquisitionConsumer) -> JsStatus {
    // SAFETY: caller guarantees live handle and exclusive access.
    let Some(consumer) = (unsafe { consumer.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    consumer.0.relinquish_configuration();
    JS_STATUS_OK
}

/// Acquire latest/next after `cursor`, or exactly `cursor`. Miss and gap ranges
/// are inclusive. A successful call transfers one independently owned frame.
///
/// # Safety
/// All non-null pointers must be live and correctly aligned. `out` must point
/// to a null handle. Outputs must not alias inputs or each other. Serialize all
/// calls using the same consumer, including destruction.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquisition_acquire(
    consumer: *const JsAcquisitionConsumer,
    mode: u32,
    cursor: u64,
    out: *mut *mut JsAcquiredFrame,
    range: *mut JsAcquisitionRange,
) -> JsStatus {
    // SAFETY: caller supplies valid, non-aliasing pointers as documented above.
    let (Some(consumer), Some(out), Some(range)) = (unsafe { consumer.as_ref() }, unsafe { out.as_mut() }, unsafe { range.as_mut() })
    else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if !out.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    *range = JsAcquisitionRange::default();
    let result = match mode {
        JS_ACQUIRE_LATEST => consumer.0.acquire_latest(cursor),
        JS_ACQUIRE_NEXT => consumer.0.acquire_next(cursor),
        JS_ACQUIRE_EXACT => consumer.0.acquire_exact(cursor),
        _ => return JS_STATUS_INVALID_ARGUMENT,
    };
    match result {
        Ok(AcquireOutcome::Frame(frame)) => {
            *out = Box::into_raw(Box::new(JsAcquiredFrame(Some(Held::Arena(frame)))));
            JS_STATUS_OK
        }
        Ok(AcquireOutcome::Empty) => JS_STATUS_EMPTY,
        Ok(AcquireOutcome::Miss { cursor }) => {
            *range = JsAcquisitionRange {
                first: cursor,
                last: cursor,
            };
            JS_STATUS_MISS
        }
        Ok(AcquireOutcome::Gap { first, last }) => {
            *range = JsAcquisitionRange { first, last };
            JS_STATUS_GAP
        }
        Ok(AcquireOutcome::HoldingLimit) => JS_STATUS_HOLDING_LIMIT,
        Ok(AcquireOutcome::Reconfiguration) => JS_STATUS_RECONFIGURATION,
        Ok(AcquireOutcome::Closed) => JS_STATUS_CLOSED,
        Err(error) => status(error),
    }
}

/// Copy the full immutable descriptor, including producer readiness. A linked
/// source's frame has none (`JS_STATUS_UNSUPPORTED`).
///
/// # Safety
/// `frame` must be live and not concurrently released. `out` must be a writable,
/// non-aliasing descriptor or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquired_frame_describe(frame: *const JsAcquiredFrame, out: *mut FrameDescriptor) -> JsStatus {
    // SAFETY: pointer validity and exclusive output are caller obligations.
    let (Some(frame), Some(out)) = (unsafe { frame.as_ref() }, unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let Some(descriptor) = frame.descriptor() else {
        return JS_STATUS_UNSUPPORTED;
    };
    *out = *descriptor;
    JS_STATUS_OK
}

/// Borrow CPU bytes until immediate release or the declared deferred completion.
/// Native frames have no inline bytes and return null with length zero.
///
/// # Safety
/// `frame` must be live and not concurrently released; outputs must be writable,
/// non-aliasing pointers or null. Satisfy descriptor readiness before reading.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquired_frame_bytes(frame: *const JsAcquiredFrame, data: *mut *const u8, len: *mut usize) -> JsStatus {
    // SAFETY: caller guarantees validity and non-aliasing of these pointers.
    let (Some(frame), Some(data), Some(len)) = (unsafe { frame.as_ref() }, unsafe { data.as_mut() }, unsafe { len.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let bytes = frame.arena().map_or(&[][..], FrameLease::bytes);
    *data = if bytes.is_empty() { ptr::null() } else { bytes.as_ptr() };
    *len = bytes.len();
    JS_STATUS_OK
}

/// Release completed use and null the handle. Consumer liveness is irrelevant.
///
/// # Safety
/// `frame` must point to an exclusively owned live handle or null. All use of its
/// storage, including GPU work, must have finished before immediate release.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquired_frame_release(frame: *mut *mut JsAcquiredFrame) -> JsStatus {
    // SAFETY: caller guarantees pointer validity and sole ownership.
    let Some(frame) = (unsafe { frame.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if frame.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    // SAFETY: this pointer was returned by acquire and is consumed exactly once.
    drop(unsafe { Box::from_raw(std::mem::replace(frame, ptr::null_mut())) });
    JS_STATUS_OK
}

/// Defer release to actual completion. Success nulls the handle; rejection
/// preserves its address, descriptor, storage and holding credit.
///
/// # Safety
/// Pointers must refer to live, non-aliasing handles with exclusive frame access.
/// `value` must cover all outstanding use on the bound completion timeline.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquired_frame_defer_release(
    frame: *mut *mut JsAcquiredFrame,
    timeline: *const JsAcquisitionReleaseTimeline,
    value: u64,
) -> JsStatus {
    // SAFETY: pointer validity and exclusive frame access are caller obligations.
    let (Some(frame), Some(timeline)) = (unsafe { frame.as_mut() }, unsafe { timeline.as_ref() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    // SAFETY: the caller owns this live frame exclusively.
    let Some(owner) = (unsafe { frame.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    let lease = match owner.0.take().expect("live C frame") {
        Held::Arena(lease) => lease,
        // Its session holds the timeline a linked frame is released on.
        held @ Held::Linked(_) => {
            owner.0 = Some(held);
            return JS_STATUS_INVALID_ARGUMENT;
        }
    };
    match lease.defer_release(&timeline.0, value) {
        Ok(()) => {
            // SAFETY: the retirement owner now retains storage. Consume only
            // the empty C box, once, and invalidate the caller's handle.
            drop(unsafe { Box::from_raw(std::mem::replace(frame, ptr::null_mut())) });
            JS_STATUS_OK
        }
        Err(rejected) => {
            owner.0 = Some(Held::Arena(*rejected.frame));
            status(rejected.error)
        }
    }
}

/// Snapshot before checking acquisition, then wait on that snapshot if needed.
///
/// # Safety
/// Consumer must be live with serialized calls; `out` writable and non-aliasing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquisition_snapshot(consumer: *const JsAcquisitionConsumer, out: *mut JsAcquisitionEvents) -> JsStatus {
    // SAFETY: caller guarantees pointer validity and non-aliasing.
    let (Some(consumer), Some(out)) = (unsafe { consumer.as_ref() }, unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    *out = consumer.0.events().into();
    JS_STATUS_OK
}

/// Efficient wait. Reconfiguration and closure always wake; cancellation takes
/// precedence. `u64::MAX` means infinite; zero checks without sleeping.
///
/// # Safety
/// All pointers must be live and non-aliasing, with exclusive consumer access.
/// Cancellation may run concurrently; its handle must outlive this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquisition_wait(
    consumer: *mut JsAcquisitionConsumer,
    observed: *const JsAcquisitionEvents,
    interest: u32,
    cancel: *const JsAcquisitionCancellation,
    timeout_ns: u64,
    out: *mut JsAcquisitionEvents,
) -> JsStatus {
    // SAFETY: caller guarantees valid non-aliasing pointers and exclusive consumer.
    let (Some(consumer), Some(observed), Some(cancel), Some(out)) = (
        unsafe { consumer.as_mut() },
        unsafe { observed.as_ref() },
        unsafe { cancel.as_ref() },
        unsafe { out.as_mut() },
    ) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    *out = JsAcquisitionEvents::default();
    if observed.closed > 1 || observed.reserved != 0 {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    let interest = match interest {
        JS_WAIT_DATA => WaitInterest::DATA,
        JS_WAIT_CAPACITY => WaitInterest::CAPACITY,
        JS_WAIT_ALL => WaitInterest::ALL,
        _ => return JS_STATUS_INVALID_ARGUMENT,
    };
    let observed = WaitEvents {
        data_cursor: observed.data_cursor,
        capacity_epoch: observed.capacity_epoch,
        reconfiguration_epoch: observed.reconfiguration_epoch,
        closed: observed.closed != 0,
    };
    let timeout = (timeout_ns != u64::MAX).then(|| Duration::from_nanos(timeout_ns));
    match consumer.0.wait(observed, interest, &cancel.0, timeout) {
        Ok(WaitOutcome::Changed(events)) => {
            *out = events.into();
            if events.closed { JS_STATUS_CLOSED } else { JS_STATUS_OK }
        }
        Ok(WaitOutcome::Cancelled) => JS_STATUS_CANCELLED,
        Ok(WaitOutcome::TimedOut) => JS_STATUS_TIMEOUT,
        Err(error) => status(error),
    }
}

/// Create a one-way cancellation token; cancellation never releases frames.
///
/// # Safety
/// `out` must be writable and contain a null handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquisition_cancellation_create(out: *mut *mut JsAcquisitionCancellation) -> JsStatus {
    // SAFETY: caller guarantees a writable output pointer.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if !out.is_null() {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    match Cancellation::new() {
        Ok(cancel) => {
            *out = Box::into_raw(Box::new(JsAcquisitionCancellation(cancel)));
            JS_STATUS_OK
        }
        Err(_) => JS_STATUS_ERROR,
    }
}

/// Cancel from any thread. Cancellation is permanent and idempotent.
///
/// # Safety
/// `cancel` must remain live throughout this call and all concurrent waits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_acquisition_cancellation_cancel(cancel: *const JsAcquisitionCancellation) -> JsStatus {
    // SAFETY: caller guarantees the token's lifetime; Cancellation is Sync.
    let Some(cancel) = (unsafe { cancel.as_ref() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    cancel.0.cancel().map_or(JS_STATUS_ERROR, |()| JS_STATUS_OK)
}

macro_rules! destroy {
    ($name:ident, $kind:ty, $description:literal) => {
        #[doc = $description]
        /// Null input/handle is harmless. The handle is nulled after destruction.
        ///
        /// # Safety
        /// Pointer must be writable, with sole ownership of the live handle.
        /// No concurrent operation may still be using this handle.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(handle: *mut *mut $kind) {
            // SAFETY: validity and exclusive ownership are caller obligations.
            if let Some(handle) = unsafe { handle.as_mut() } {
                if !handle.is_null() {
                    // SAFETY: this exact box is consumed once, after clearing it.
                    drop(unsafe { Box::from_raw(std::mem::replace(handle, ptr::null_mut())) });
                }
            }
        }
    };
}

destroy!(
    js_acquisition_consumer_destroy,
    JsAcquisitionConsumer,
    "Close acquisitions without invalidating existing frames."
);
destroy!(
    js_acquisition_cancellation_destroy,
    JsAcquisitionCancellation,
    "Destroy a cancellation token after all waits return."
);
destroy!(
    js_acquisition_release_timeline_destroy,
    JsAcquisitionReleaseTimeline,
    "Destroy a binding handle; pending use keeps its own completion observer."
);

#[cfg(all(target_os = "macos", feature = "backend-macos"))]
pub mod macos;

#[cfg(all(windows, feature = "backend-windows"))]
pub mod d3d11;
