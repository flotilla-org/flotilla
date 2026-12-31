//! A source behind its table: written in Rust on a worker of its own, or
//! brought by a program in C.

use std::{
    any::Any,
    ffi::c_void,
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::JoinHandle,
};

use super::{
    Host, Image,
    abi::{JS_LINKED_VERSION, JsLinkedHost, JsLinkedRequest, JsLinkedSource, SourceCall, SourceDraw, SourceStart},
};
use crate::{
    frame::{ColorSpace, PixelFormat},
    status::{
        JS_STATUS_ERROR, JS_STATUS_HOLDING_LIMIT, JS_STATUS_INVALID_ARGUMENT, JS_STATUS_INVALID_STATE, JS_STATUS_OK, JS_STATUS_STALE,
        JS_STATUS_UNSUPPORTED, JsStatus,
    },
};

/// What the viewer wants drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormat,
    pub color_space: ColorSpace,
    pub generation: u64,
    /// The moment to draw, in host time.
    pub source_time_ns: u64,
    /// Time the source may spend; 0 for no limit.
    pub budget_ns: u64,
}

impl Request {
    fn to_abi(self) -> JsLinkedRequest {
        JsLinkedRequest {
            struct_size: size_of::<JsLinkedRequest>() as u32,
            width: self.width,
            height: self.height,
            pixel_format: self.pixel_format as u32,
            color_space: self.color_space as u32,
            flags: 0,
            generation: self.generation,
            source_time_ns: self.source_time_ns,
            budget_ns: self.budget_ns,
        }
    }

    fn from_abi(raw: &JsLinkedRequest) -> Self {
        Self {
            width: raw.width,
            height: raw.height,
            pixel_format: PixelFormat::from_u32(raw.pixel_format),
            color_space: ColorSpace::from_u32(raw.color_space),
            generation: raw.generation,
            source_time_ns: raw.source_time_ns,
            budget_ns: raw.budget_ns,
        }
    }
}

/// Why a source could not do what was asked; the viewer is told both parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub status: JsStatus,
    pub reason: String,
}

impl Failure {
    #[must_use]
    pub fn new(reason: impl fmt::Display) -> Self {
        Self {
            status: JS_STATUS_ERROR,
            reason: reason.to_string(),
        }
    }
}

/// A source in Rust. It runs on a thread of its own, one call at a time; the
/// thread takes the newest request, an image for it, and hands the image over
/// when `draw` returns.
pub trait Source: Send + 'static {
    /// Draw all of `image` as `request` asks. On return the drawing and the
    /// image's ready signal have been submitted; they need not have finished.
    fn draw(&mut self, request: &Request, image: &Image) -> Result<(), Failure>;

    /// Nobody is watching: nothing is drawn until the next `draw`.
    fn idle(&mut self) {}
}

/// The table is of another version, or incomplete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadTable;

impl fmt::Display for BadTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the linked source's table is of another version, or incomplete")
    }
}

impl std::error::Error for BadTable {}

/// A source as its host holds it. The host makes every call from one thread
/// at a time, which the exclusive borrows state.
pub struct LinkedSource {
    this: *mut c_void,
    start: SourceStart,
    draw: SourceDraw,
    idle: SourceCall,
    stop: SourceCall,
    /// What the host's table points at must outlive the run.
    running: bool,
    _owner: Option<Box<dyn Any + Send>>,
}

// SAFETY: the table's calls may come from any one thread at a time.
unsafe impl Send for LinkedSource {}

impl fmt::Debug for LinkedSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkedSource")
            .field("this", &self.this)
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

impl LinkedSource {
    /// A source in Rust. `open` makes it at every start, so a source that
    /// failed begins afresh; it runs on the thread that starts the source.
    pub fn new<S, F>(open: F) -> Self
    where
        S: Source,
        F: FnMut(Host) -> Result<S, Failure> + Send + 'static,
    {
        let adapter = Box::new(Mutex::new(Adapter { open, worker: None }));
        Self {
            this: std::ptr::from_ref(&*adapter).cast_mut().cast(),
            start: start::<S, F>,
            draw: draw::<F>,
            idle: idle::<F>,
            stop: stop::<F>,
            running: false,
            _owner: Some(adapter),
        }
    }

    /// A source behind a C table, which is copied.
    ///
    /// # Safety
    /// `table` is null or readable for its `struct_size`. Its functions follow
    /// jackstay_linked.h, and they and its `self` outlive this value.
    pub unsafe fn from_table(table: *const JsLinkedSource) -> Result<Self, BadTable> {
        if table.is_null() {
            return Err(BadTable);
        }
        // SAFETY: every version starts with these two fields.
        let (size, version) = unsafe { ((*table).struct_size, (*table).version) };
        if (size as usize) < size_of::<JsLinkedSource>() || version != JS_LINKED_VERSION {
            return Err(BadTable);
        }
        // SAFETY: the table is as large as the one known here.
        let table = unsafe { *table };
        Ok(Self {
            this: table.this,
            start: table.start.ok_or(BadTable)?,
            draw: table.draw.ok_or(BadTable)?,
            idle: table.idle.ok_or(BadTable)?,
            stop: table.stop.ok_or(BadTable)?,
            running: false,
            _owner: None,
        })
    }

    /// The table, for a host in C. This value must outlive its use.
    #[must_use]
    pub fn table(&self) -> JsLinkedSource {
        JsLinkedSource {
            struct_size: size_of::<JsLinkedSource>() as u32,
            version: JS_LINKED_VERSION,
            this: self.this,
            start: Some(self.start),
            draw: Some(self.draw),
            idle: Some(self.idle),
            stop: Some(self.stop),
        }
    }

    /// # Safety
    /// `host` and all it points to stay valid until [`Self::stop`] returns, or
    /// until this returns anything but `JS_STATUS_OK`.
    pub unsafe fn start(&mut self, host: *const JsLinkedHost) -> JsStatus {
        if self.running {
            return JS_STATUS_INVALID_STATE;
        }
        // SAFETY: the table's contract and the caller's for `host`.
        let status = unsafe { (self.start)(self.this, host) };
        self.running = status == JS_STATUS_OK;
        status
    }

    pub fn draw(&mut self, request: Request) -> JsStatus {
        if !self.running {
            return JS_STATUS_INVALID_STATE;
        }
        // SAFETY: the source runs; the request is read during the call.
        unsafe { (self.draw)(self.this, &request.to_abi()) }
    }

    pub fn idle(&mut self) {
        if self.running {
            // SAFETY: the source runs.
            unsafe { (self.idle)(self.this) };
        }
    }

    /// Returns once the source will make no more calls.
    pub fn stop(&mut self) {
        if std::mem::take(&mut self.running) {
            // SAFETY: the source runs, and is stopped once.
            unsafe { (self.stop)(self.this) };
        }
    }
}

impl Drop for LinkedSource {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What a [`Source`]'s table points at.
struct Adapter<F> {
    open: F,
    worker: Option<Worker>,
}

struct Worker {
    orders: Arc<Orders>,
    thread: JoinHandle<()>,
}

#[derive(Default)]
struct Orders {
    next: Mutex<Next>,
    changed: Condvar,
}

#[derive(Default)]
struct Next {
    draw: Option<Request>,
    idle: bool,
    stop: bool,
}

impl Orders {
    fn give(&self, order: impl FnOnce(&mut Next)) {
        order(&mut lock(&self.next));
        self.changed.notify_one();
    }

    /// The next order, waiting for one. A stop comes before anything else.
    fn take(&self) -> Option<Order> {
        let mut next = lock(&self.next);
        loop {
            if next.stop {
                return None;
            }
            if std::mem::take(&mut next.idle) {
                return Some(Order::Idle);
            }
            if let Some(request) = next.draw.take() {
                return Some(Order::Draw(request));
            }
            next = self.changed.wait(next).unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

enum Order {
    Draw(Request),
    Idle,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn panic_text(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message")
}

fn run<S: Source>(mut source: S, host: Host, orders: &Orders) {
    let mut sequence = 0;
    while let Some(order) = orders.take() {
        let done = catch_unwind(AssertUnwindSafe(|| match order {
            Order::Idle => {
                source.idle();
                Ok(())
            }
            Order::Draw(request) => {
                let image = match host.begin(request.generation) {
                    Ok(image) => image,
                    // The host asks again when an image is free, or has asked
                    // for the new generation.
                    Err(JS_STATUS_HOLDING_LIMIT | JS_STATUS_STALE) => return Ok(()),
                    Err(status) => {
                        return Err(Failure {
                            status,
                            reason: "the host gave no image".to_owned(),
                        });
                    }
                };
                source.draw(&request, &image)?;
                sequence += 1;
                match image.publish(sequence, request.source_time_ns) {
                    Ok(()) | Err(JS_STATUS_STALE) => Ok(()),
                    Err(status) => Err(Failure {
                        status,
                        reason: "the host refused the frame".to_owned(),
                    }),
                }
            }
        }));
        match done {
            Ok(Ok(())) => {}
            Ok(Err(failure)) => host.failed(failure.status, &failure.reason),
            // What a panic interrupted may not hold together: draw no more.
            Err(panic) => {
                host.failed(JS_STATUS_ERROR, &format!("the source panicked: {}", panic_text(&*panic)));
                break;
            }
        }
    }
    // A source that panics as it goes has nobody left to tell.
    let _ = catch_unwind(AssertUnwindSafe(|| drop(source)));
}

/// # Safety
/// `this` is the `Mutex<Adapter<F>>` its [`LinkedSource`] owns.
unsafe fn adapter<'a, F>(this: *mut c_void) -> MutexGuard<'a, Adapter<F>> {
    // SAFETY: the caller's guarantee.
    lock(unsafe { &*this.cast::<Mutex<Adapter<F>>>() })
}

unsafe extern "C" fn start<S, F>(this: *mut c_void, host: *const JsLinkedHost) -> JsStatus
where
    S: Source,
    F: FnMut(Host) -> Result<S, Failure> + Send + 'static,
{
    // SAFETY: the host passes its table, used here until stop returns.
    let Some(host) = (unsafe { Host::new(host) }) else {
        return JS_STATUS_UNSUPPORTED;
    };
    let started = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: called through this source's own table.
        let mut adapter = unsafe { adapter::<F>(this) };
        if adapter.worker.is_some() {
            return Err(Failure {
                status: JS_STATUS_INVALID_STATE,
                reason: "the source is already running".to_owned(),
            });
        }
        let source = (adapter.open)(host)?;
        let orders = Arc::new(Orders::default());
        let taken = orders.clone();
        let thread = std::thread::Builder::new()
            .name("jackstay-linked-source".into())
            .spawn(move || run(source, host, &taken))
            .map_err(Failure::new)?;
        adapter.worker = Some(Worker { orders, thread });
        Ok(())
    }));
    let failure = match started {
        Ok(Ok(())) => return JS_STATUS_OK,
        Ok(Err(failure)) => failure,
        Err(panic) => Failure::new(format_args!("the source panicked: {}", panic_text(&*panic))),
    };
    host.failed(failure.status, &failure.reason);
    // A start that failed never answers OK, whatever status it was given.
    if failure.status == JS_STATUS_OK {
        JS_STATUS_ERROR
    } else {
        failure.status
    }
}

unsafe extern "C" fn draw<F>(this: *mut c_void, request: *const JsLinkedRequest) -> JsStatus {
    // SAFETY: the host passes null or a readable request.
    let Some(request) = (unsafe { request.as_ref() }) else {
        return JS_STATUS_INVALID_ARGUMENT;
    };
    if (request.struct_size as usize) < size_of::<JsLinkedRequest>() || request.flags != 0 {
        return JS_STATUS_INVALID_ARGUMENT;
    }
    let request = Request::from_abi(request);
    // SAFETY: called through this source's own table.
    let adapter = unsafe { adapter::<F>(this) };
    let Some(worker) = &adapter.worker else {
        return JS_STATUS_INVALID_STATE;
    };
    worker.orders.give(|next| next.draw = Some(request));
    JS_STATUS_OK
}

unsafe extern "C" fn idle<F>(this: *mut c_void) {
    // SAFETY: called through this source's own table.
    let adapter = unsafe { adapter::<F>(this) };
    if let Some(worker) = &adapter.worker {
        worker.orders.give(|next| {
            next.draw = None;
            next.idle = true;
        });
    }
}

unsafe extern "C" fn stop<F>(this: *mut c_void) {
    // SAFETY: called through this source's own table.
    let worker = unsafe { adapter::<F>(this) }.worker.take();
    if let Some(worker) = worker {
        worker.orders.give(|next| next.stop = true);
        // The worker catches its panics, so this only waits.
        let _ = worker.thread.join();
    }
}
