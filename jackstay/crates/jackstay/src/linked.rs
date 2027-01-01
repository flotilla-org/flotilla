//! The images Jackstay keeps for a source linked into the viewer's program:
//! who has each one, and when it may be drawn again. See
//! docs/design/linked-handover.md; the session's side is `consumer::linked`.
//!
//! An image is free, with the source, or held by a [`LinkedLease`]. The lease
//! ends at once, or once the viewer's GPU has passed a value on the release
//! timeline, and it alone keeps the image: the pool, the session and the
//! source can all have gone by then.

use std::{
    ffi::c_void,
    fmt,
    sync::{Arc, Condvar, Mutex, MutexGuard},
};

use jackstay_frame::{
    frame::{ColorSpace, Damage, FrameInfo, PixelFormat, Readiness},
    linked::abi::{JS_NATIVE_SYNC_NONE, JsLinkedFrame, JsLinkedImage, JsLinkedSync},
};

use crate::{
    acquisition::arena::{ReleaseNotification, ReleaseTimeline},
    error::Result,
    ffi::*,
};

/// Where a linked source's images come from: the viewer's GPU device.
pub trait Images: Send + Sync {
    /// What [`Image::texture`] is (`JS_NATIVE_HANDLE_*`).
    fn handle_kind(&self) -> u32;

    /// The system's own device handle, given to the source.
    fn device(&self) -> *mut c_void;

    /// The queue the source shares with the viewer; null when the source must
    /// use its own. Fixed for the life of this value.
    fn queue(&self) -> *mut c_void;

    fn allocate(&self, width: u32, height: u32, pixel_format: PixelFormat) -> Result<Box<dyn Image>>;
}

/// One image, freed when dropped.
pub trait Image: Send + Sync {
    /// The system's own texture handle.
    fn texture(&self) -> *mut c_void;

    /// The signal the source raises when it has finished drawing; None on a
    /// shared queue. Each image has its own, so that images finished out of
    /// order never lower it.
    fn ready(&self) -> Option<Signal>;
}

/// A GPU signal's borrowed handles.
#[derive(Debug, Clone, Copy)]
pub struct Signal {
    /// `JS_NATIVE_SYNC_*`.
    pub kind: u32,
    /// The live signal, for the source.
    pub object: *mut c_void,
    /// The form a viewer opens: what a separate source's frame would carry,
    /// so that the viewer waits for both the same way.
    pub viewer: *mut c_void,
}

/// Wakes the one thread that calls the source. A wake between reading
/// [`Bell::rung`] and [`Bell::wait`] is not lost.
#[derive(Debug, Default)]
pub(crate) struct Bell {
    count: Mutex<u64>,
    changed: Condvar,
}

impl Bell {
    pub(crate) fn ring(&self) {
        *lock(&self.count) += 1;
        self.changed.notify_all();
    }

    pub(crate) fn rung(&self) -> u64 {
        *lock(&self.count)
    }

    pub(crate) fn wait(&self, seen: u64) {
        let mut count = lock(&self.count);
        while *count == seen {
            count = self.changed.wait(count).unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Free,
    Source,
    Viewer,
}

struct Slot {
    id: u64,
    image: Arc<dyn Image>,
    used: Use,
    /// What the ready signal reaches when this drawing has finished.
    ready_value: u64,
    /// Orders the free images, the one longest free first.
    freed: u64,
}

#[derive(Default)]
struct Inner {
    /// A source is running and may draw this generation.
    open: bool,
    generation: u64,
    width: u32,
    height: u32,
    /// The present generation's images. One whose generation has passed stays
    /// alive in its lease alone, or in `lent`.
    slots: Vec<Slot>,
    /// Images of passed generations that the source is still drawing: theirs
    /// until published, discarded or the source has stopped.
    lent: Vec<Slot>,
    next_id: u64,
    frees: u64,
    published: Option<u64>,
    /// The source was refused an image, and none has been freed since.
    starved: bool,
    /// One has: the source should be asked again.
    retry: bool,
}

pub(crate) struct Pool {
    images: Box<dyn Images>,
    pixel_format: PixelFormat,
    color_space: ColorSpace,
    capacity: usize,
    release: Option<Arc<dyn ReleaseTimeline>>,
    bell: Arc<Bell>,
    inner: Mutex<Inner>,
}

impl Pool {
    pub(crate) fn new(
        images: Box<dyn Images>,
        pixel_format: PixelFormat,
        color_space: ColorSpace,
        capacity: usize,
        release: Option<Arc<dyn ReleaseTimeline>>,
        bell: Arc<Bell>,
    ) -> Self {
        Self {
            images,
            pixel_format,
            color_space,
            capacity,
            release,
            bell,
            inner: Mutex::default(),
        }
    }

    pub(crate) fn images(&self) -> &dyn Images {
        &*self.images
    }

    pub(crate) fn bell(&self) -> &Arc<Bell> {
        &self.bell
    }

    pub(crate) fn formats(&self) -> (PixelFormat, ColorSpace) {
        (self.pixel_format, self.color_space)
    }

    /// Images are for this size from now on. True when that changed the
    /// generation, after which no earlier frame is accepted.
    pub(crate) fn resize(&self, width: u32, height: u32) -> bool {
        let retired = {
            let mut inner = lock(&self.inner);
            if (inner.width, inner.height) == (width, height) {
                return false;
            }
            (inner.width, inner.height) = (width, height);
            inner.pass_generation()
        };
        drop(retired);
        true
    }

    /// The present generation and size.
    pub(crate) fn present(&self) -> (u64, u32, u32) {
        let inner = lock(&self.inner);
        (inner.generation, inner.width, inner.height)
    }

    /// A source starts. Its images are its own: none the last one drew.
    pub(crate) fn open(&self) {
        let retired = {
            let mut inner = lock(&self.inner);
            inner.open = true;
            inner.pass_generation()
        };
        drop(retired);
    }

    /// The source has gone: whatever it still calls with is stale.
    pub(crate) fn close(&self) {
        let retired = {
            let mut inner = lock(&self.inner);
            inner.open = false;
            // It has stopped, so what it was drawing is the host's again.
            (inner.pass_generation(), std::mem::take(&mut inner.lent))
        };
        drop(retired);
    }

    /// Whether an image has been freed since the source was refused one.
    pub(crate) fn take_retry(&self) -> bool {
        std::mem::take(&mut lock(&self.inner).retry)
    }

    /// `begin` in jackstay_linked.h.
    pub(crate) fn begin(&self, generation: u64) -> std::result::Result<JsLinkedImage, JsStatus> {
        let mut inner = lock(&self.inner);
        if !inner.open || generation != inner.generation || inner.width == 0 {
            return Err(JS_STATUS_STALE);
        }
        let free = inner
            .slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.used == Use::Free)
            .min_by_key(|(_, slot)| slot.freed)
            .map(|(index, _)| index);
        let index = match free {
            Some(index) => index,
            None if inner.slots.len() < self.capacity => {
                let image = self
                    .images
                    .allocate(inner.width, inner.height, self.pixel_format)
                    .map_err(|_| JS_STATUS_ERROR)?;
                inner.next_id += 1;
                let id = inner.next_id;
                inner.slots.push(Slot {
                    id,
                    image: image.into(),
                    used: Use::Free,
                    ready_value: 0,
                    freed: 0,
                });
                inner.slots.len() - 1
            }
            None => {
                inner.starved = true;
                return Err(JS_STATUS_HOLDING_LIMIT);
            }
        };
        let slot = &mut inner.slots[index];
        slot.used = Use::Source;
        let signal = slot.image.ready();
        // A discarded drawing never raises its value; the next one passes it.
        slot.ready_value += u64::from(signal.is_some());
        Ok(JsLinkedImage {
            struct_size: size_of::<JsLinkedImage>() as u32,
            handle_kind: self.images.handle_kind(),
            image_id: slot.id,
            generation,
            texture: slot.image.texture(),
            ready: JsLinkedSync {
                struct_size: size_of::<JsLinkedSync>() as u32,
                sync_kind: signal.map_or(JS_NATIVE_SYNC_NONE, |signal| signal.kind),
                sync_id: signal.map_or(0, |_| slot.id),
                object: signal.map_or(std::ptr::null_mut(), |signal| signal.object),
            },
            ready_value: slot.ready_value,
        })
    }

    /// `publish` in jackstay_linked.h: the lease the viewer gets.
    pub(crate) fn publish(self: &Arc<Self>, frame: &JsLinkedFrame) -> std::result::Result<LinkedLease, JsStatus> {
        if frame.flags != 0 {
            return Err(JS_STATUS_INVALID_ARGUMENT);
        }
        let mut inner = lock(&self.inner);
        if !inner.open || frame.generation != inner.generation {
            drop(inner);
            self.free(frame.image_id, Use::Source);
            return Err(JS_STATUS_STALE);
        }
        let late = inner.published.is_some_and(|last| frame.sequence <= last);
        let (width, height) = (inner.width, inner.height);
        let Some(slot) = inner
            .slots
            .iter_mut()
            .find(|slot| slot.id == frame.image_id && slot.used == Use::Source)
        else {
            return Err(JS_STATUS_INVALID_ARGUMENT);
        };
        if late {
            drop(inner);
            self.free(frame.image_id, Use::Source);
            return Err(JS_STATUS_STALE);
        }
        slot.used = Use::Viewer;
        let signal = slot.image.ready();
        let lease = LinkedLease {
            pool: self.clone(),
            id: slot.id,
            image: slot.image.clone(),
            info: FrameInfo {
                width,
                height,
                pixel_format: self.pixel_format,
                color_space: self.color_space,
                generation: frame.generation,
                sequence: frame.sequence,
                source_time_ns: frame.source_time_ns,
                readiness: signal.map_or(Readiness::QueueOrder, |_| Readiness::Signal(slot.ready_value)),
                damage: Damage::default(),
            },
        };
        inner.published = Some(frame.sequence);
        Ok(lease)
    }

    /// `discard` in jackstay_linked.h.
    pub(crate) fn discard(&self, id: u64) {
        self.free(id, Use::Source);
    }

    /// The `user` of this image has finished with it. One whose generation has
    /// passed is not used again.
    fn free(&self, id: u64, user: Use) {
        let retry = {
            let mut inner = lock(&self.inner);
            if user == Use::Source
                && let Some(index) = inner.lent.iter().position(|slot| slot.id == id)
            {
                let retired = inner.lent.swap_remove(index);
                drop(inner);
                drop(retired);
                return;
            }
            inner.frees += 1;
            let freed = inner.frees;
            let Some(slot) = inner.slots.iter_mut().find(|slot| slot.id == id && slot.used == user) else {
                return;
            };
            slot.used = Use::Free;
            slot.freed = freed;
            let retry = std::mem::take(&mut inner.starved);
            inner.retry |= retry;
            retry
        };
        if retry {
            self.bell.ring();
        }
    }
}

impl Inner {
    /// The images of the generation that passed, but for those the source is
    /// drawing. The caller drops them outside the lock.
    fn pass_generation(&mut self) -> Vec<Slot> {
        self.generation += 1;
        self.published = None;
        self.starved = false;
        self.retry = false;
        let (lent, retired) = std::mem::take(&mut self.slots)
            .into_iter()
            .partition::<Vec<_>, _>(|slot| slot.used == Use::Source);
        self.lent.extend(lent);
        retired
    }
}

/// A linked frame the viewer holds. Dropping it says every use has finished.
pub struct LinkedLease {
    pool: Arc<Pool>,
    id: u64,
    image: Arc<dyn Image>,
    info: FrameInfo,
}

impl fmt::Debug for LinkedLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkedLease")
            .field("id", &self.id)
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

impl LinkedLease {
    #[must_use]
    pub fn info(&self) -> &FrameInfo {
        &self.info
    }

    /// Names the image within its pool, across generations.
    #[must_use]
    pub fn image_id(&self) -> u64 {
        self.id
    }

    #[must_use]
    pub fn handle_kind(&self) -> u32 {
        self.pool.images.handle_kind()
    }

    #[must_use]
    pub fn texture(&self) -> *mut c_void {
        self.image.texture()
    }

    /// The readiness signal in the form a viewer opens; null when there is
    /// none to wait for.
    #[must_use]
    pub fn readiness(&self) -> *mut c_void {
        self.image.ready().map_or(std::ptr::null_mut(), |signal| signal.viewer)
    }

    /// End the lease once the viewer's release timeline reaches `value`. If it
    /// cannot be observed, the lease comes back, still held.
    pub(crate) fn release_at(self, value: u64) -> std::result::Result<(), Self> {
        let Some(timeline) = self.pool.release.clone() else {
            return Err(self);
        };
        let held = Arc::new(Mutex::new(Some(Reading {
            lease: std::mem::ManuallyDrop::new(self),
        })));
        arm(held.clone(), timeline, value).map_err(|_| {
            let reading = lock(&held).take().expect("no notification was registered");
            std::mem::ManuallyDrop::into_inner(reading.lease)
        })
    }
}

impl Drop for LinkedLease {
    fn drop(&mut self) {
        self.pool.free(self.id, Use::Viewer);
    }
}

/// A lease the GPU may still be reading. If the notification is lost, so is
/// the image: only the signal proves the reading finished.
struct Reading {
    lease: std::mem::ManuallyDrop<LinkedLease>,
}

fn arm(held: Arc<Mutex<Option<Reading>>>, timeline: Arc<dyn ReleaseTimeline>, value: u64) -> Result<()> {
    // The notification keeps the timeline, which the viewer may drop first.
    let observed = timeline.clone();
    timeline.notify_at(
        value,
        ReleaseNotification::call(move || {
            // An early wake proves nothing.
            if observed.completed_value().is_ok_and(|completed| completed >= value) {
                let reading = lock(&held).take();
                if let Some(reading) = reading {
                    drop(std::mem::ManuallyDrop::into_inner(reading.lease));
                }
            } else {
                let _ = arm(held, observed, value);
            }
        }),
    )
}
