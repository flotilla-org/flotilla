//! A session's producer when it is a source linked into this program: the
//! host's side of jackstay_linked.h. The images are `crate::linked`'s; see
//! docs/design/linked-handover.md.

use std::{
    ffi::{CStr, c_char, c_void},
    num::NonZeroUsize,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex},
};

use jackstay_frame::linked::{
    LinkedSource, Request,
    abi::{JS_LINKED_VERSION, JsLinkedFrame, JsLinkedHost, JsLinkedImage},
};

use super::{
    session::{Incarnation, Shared},
    state::Path,
};
use crate::{
    acquisition::arena::ReleaseTimeline,
    affordances::Presentation,
    ffi::*,
    frame::{ColorSpace, PixelFormat},
    linked::{Bell, Images, Pool},
    model::host_time_ns,
};

/// The largest side, as for CPU frames.
const SIDE_MAX: f64 = 16384.0;

/// A linked source and the images it draws into, for
/// [`Route::Linked`](super::Route::Linked).
pub struct Linked {
    source: LinkedSource,
    pool: Arc<Pool>,
}

impl Linked {
    /// `images` come from the viewer's device, at most `capacity` of each
    /// size. Four let a viewer that holds one frame draw without waiting: one
    /// shown, one in the mailbox, one being drawn, and one whose last reading
    /// the viewer's GPU has not finished. `release` is the viewer's own
    /// timeline: [`Session::release`](super::Session::release) names values on
    /// it. A viewer without one can only release frames it has finished with.
    pub fn new(
        source: LinkedSource,
        images: Box<dyn Images>,
        capacity: NonZeroUsize,
        pixel_format: PixelFormat,
        color_space: ColorSpace,
        release: Option<Arc<dyn ReleaseTimeline>>,
    ) -> Self {
        let pool = Pool::new(
            images,
            pixel_format,
            color_space,
            capacity.get(),
            release,
            Arc::new(Bell::default()),
        );
        Self {
            source,
            pool: Arc::new(pool),
        }
    }

    pub(super) fn pool(&self) -> Arc<Pool> {
        self.pool.clone()
    }

    /// One run of the source: start it, ask it for what the viewer wants, and
    /// stop it when the viewer has finished or the source has failed.
    pub(super) fn run(&mut self, shared: &Arc<Shared>, mut incarnation: Incarnation<'_>) -> JsStatus {
        let path = if self.pool.images().queue().is_null() {
            "Linked source, on a queue of its own"
        } else {
            "Linked source, on the viewer's queue"
        };
        if incarnation.import_refused() {
            let refused = "The viewer cannot use a linked source's images";
            incarnation.setup(JS_STATUS_UNSUPPORTED, Path::Linked, None, Some(refused));
            return JS_STATUS_UNSUPPORTED;
        }
        let bell = self.pool.bell().clone();
        incarnation.set_cancel(Some(Box::new(move || bell.ring())));
        self.pool.open();
        let context = Box::new(Context {
            shared: shared.clone(),
            pool: self.pool.clone(),
            incarnation: incarnation.id(),
            failure: Mutex::default(),
        });
        let host = Box::new(JsLinkedHost {
            struct_size: size_of::<JsLinkedHost>() as u32,
            version: JS_LINKED_VERSION,
            this: std::ptr::from_ref(&*context).cast_mut().cast(),
            device: self.pool.images().device(),
            queue: self.pool.images().queue(),
            begin: Some(begin),
            publish: Some(publish),
            discard: Some(discard),
            failed: Some(failed),
        });
        // SAFETY: both boxes live until after `stop` below.
        let started = unsafe { self.source.start(&*host) };
        let result = if started == JS_STATUS_OK {
            incarnation.setup(JS_STATUS_OK, Path::Linked, None, Some(path));
            self.attend(shared, &incarnation, &context)
        } else {
            started
        };
        self.source.stop();
        self.pool.close();
        let failure = context.failure();
        if result != JS_STATUS_OK {
            let reason = failure.as_ref().map_or("it gave no reason", |failure| failure.reason.as_str());
            let status = format!("Linked source failed ({result}): {reason}");
            if started == JS_STATUS_OK {
                incarnation.set_path_status(format_args!("{status}"));
            } else {
                incarnation.setup(result, Path::Linked, None, Some(&status));
            }
        }
        result
    }

    /// Ask the running source for what the viewer wants, until it has
    /// finished or the source has failed.
    fn attend(&mut self, shared: &Shared, incarnation: &Incarnation<'_>, context: &Context) -> JsStatus {
        let bell = self.pool.bell().clone();
        let (pixel_format, color_space) = self.pool.formats();
        let mut answered = None;
        let mut idle = true;
        loop {
            let rung = bell.rung();
            if let Some(failure) = context.failure() {
                return failure.status;
            }
            if incarnation.stopping(true) {
                return JS_STATUS_OK;
            }
            let (demand, (generation, width, height)) = {
                let inner = shared.lock();
                (inner.demand, self.pool.present())
            };
            if !demand.visible {
                if !idle {
                    self.source.idle();
                    idle = true;
                }
            } else if width != 0 && (self.pool.take_retry() || answered != Some(demand.asked)) {
                answered = Some(demand.asked);
                idle = false;
                let status = self.source.draw(Request {
                    width,
                    height,
                    pixel_format,
                    color_space,
                    generation,
                    source_time_ns: demand.source_time_ns,
                    budget_ns: demand.budget_ns,
                });
                if status != JS_STATUS_OK {
                    return context.failure().map_or(status, |failure| failure.status);
                }
                // The source may have answered inside the call.
                continue;
            }
            bell.wait(rung);
        }
    }
}

/// What the viewer wants of a linked source.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Demand {
    visible: bool,
    /// Counts what was asked for.
    asked: u64,
    source_time_ns: u64,
    budget_ns: u64,
}

impl Demand {
    pub(super) fn ask(&mut self, source_time_ns: u64, budget_ns: u64) {
        self.asked += 1;
        self.source_time_ns = source_time_ns;
        self.budget_ns = budget_ns;
    }
}

/// The viewer shows the source this way now. A new size, or being shown
/// again, asks for a frame of this moment. True when the size changed, and
/// with it the generation.
pub(super) fn present(pool: &Pool, demand: &mut Demand, presentation: &Presentation) -> bool {
    let pixels = |side: f64| (side * presentation.scale).round().clamp(1.0, SIDE_MAX) as u32;
    let resized = presentation
        .preferred_size
        .as_ref()
        .is_some_and(|size| pool.resize(pixels(size.width), pixels(size.height)));
    let shown = presentation.visible && !demand.visible;
    let hidden = !presentation.visible && demand.visible;
    demand.visible = presentation.visible;
    if resized || shown {
        demand.ask(host_time_ns(), demand.budget_ns);
    }
    if resized || shown || hidden {
        pool.bell().ring();
    }
    resized
}

#[derive(Debug, Clone)]
struct Failed {
    status: JsStatus,
    reason: String,
}

/// What the host's table points at, for one run.
struct Context {
    shared: Arc<Shared>,
    pool: Arc<Pool>,
    incarnation: u64,
    /// The first failure, which ends the run.
    failure: Mutex<Option<Failed>>,
}

impl Context {
    fn failure(&self) -> Option<Failed> {
        self.failure.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }
}

/// Run a source's call. Whatever goes wrong here stays on this side.
fn guard(call: impl FnOnce() -> Result<(), JsStatus>) -> JsStatus {
    match catch_unwind(AssertUnwindSafe(call)) {
        Ok(Ok(())) => JS_STATUS_OK,
        Ok(Err(status)) => status,
        Err(_) => JS_STATUS_ERROR,
    }
}

unsafe extern "C" fn begin(this: *mut c_void, generation: u64, out: *mut JsLinkedImage) -> JsStatus {
    guard(|| {
        // SAFETY: the source passes the table's own `self`, which outlives its run.
        let context = unsafe { &*this.cast::<Context>() };
        // SAFETY: the source passes null or a writable image, its size set.
        if out.is_null() || (unsafe { (*out).struct_size } as usize) < size_of::<JsLinkedImage>() {
            return Err(JS_STATUS_INVALID_ARGUMENT);
        }
        let mut image = context.pool.begin(generation)?;
        // SAFETY: as above. The size stays what the source said it is.
        unsafe {
            image.struct_size = (*out).struct_size;
            out.write(image);
        }
        Ok(())
    })
}

unsafe extern "C" fn publish(this: *mut c_void, frame: *const JsLinkedFrame) -> JsStatus {
    guard(|| {
        // SAFETY: the source passes the table's own `self`, which outlives its run.
        let context = unsafe { &*this.cast::<Context>() };
        // SAFETY: the source passes null or a readable frame, its size set.
        if frame.is_null() || (unsafe { (*frame).struct_size } as usize) < size_of::<JsLinkedFrame>() {
            return Err(JS_STATUS_INVALID_ARGUMENT);
        }
        // SAFETY: checked above.
        let frame = unsafe { &*frame };
        context.shared.post_linked(context.incarnation, || context.pool.publish(frame))
    })
}

unsafe extern "C" fn discard(this: *mut c_void, image_id: u64) {
    guard(|| {
        // SAFETY: the source passes the table's own `self`, which outlives its run.
        unsafe { &*this.cast::<Context>() }.pool.discard(image_id);
        Ok(())
    });
}

unsafe extern "C" fn failed(this: *mut c_void, status: JsStatus, reason: *const c_char) {
    guard(|| {
        // SAFETY: the source passes the table's own `self`, which outlives its run.
        let context = unsafe { &*this.cast::<Context>() };
        let reason = if reason.is_null() {
            "it gave no reason".to_owned()
        } else {
            // SAFETY: a non-null reason is NUL-terminated, and copied here.
            unsafe { CStr::from_ptr(reason) }.to_string_lossy().into_owned()
        };
        context
            .failure
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_or_insert(Failed {
                // A failure is never reported as success.
                status: if status == JS_STATUS_OK { JS_STATUS_ERROR } else { status },
                reason,
            });
        context.pool.bell().ring();
        Ok(())
    });
}
