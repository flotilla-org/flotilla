//! The session: its shared state, the viewer's calls, and the two workers.
//! See docs/design/consumer-session.md.

use std::{
    collections::VecDeque,
    ffi::c_void,
    fmt,
    ptr::NonNull,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use super::{
    link::{self, Link, Want},
    linked::{self, Linked},
    state::{Path, State},
};
use crate::{
    acquisition::{
        arena::{AcquireOutcome, ConfigurationInstall, FrameDescriptor},
        socket::{CpuSetupClient, SocketError},
    },
    affordances::{self, Domain, Event as AffEvent, Presentation, Size, Snapshot, Verb},
    ffi::*,
    ffi_acquisition::{self, JsAcquiredFrame, JsAcquisitionReleaseTimeline},
    ffi_affordances::{NAV, bits},
    ffi_input::{self, JsInputEvent},
    frame::{FrameInfo, PixelFormat},
    input::{self, Event, Status, transport::Client},
    linked::{LinkedLease, Pool},
    local::{ShutdownHandle, Stream},
    model::host_time_ns,
};

const MAX_FRAME: usize = 64 * 1024 * 1024;
const QUEUE: usize = 128;
const EVENT_TEXT: usize = 16384;
const QUEUE_TEXT: usize = 65536;
/// A LOAD url's bound, well past any address a person types or pastes.
const URL_MAX: usize = 65536;
const IN_FLIGHT: usize = 32;
// JS_INPUT_UP, as jackstay_input.h numbers actions.
const INPUT_UP: u32 = 2;
// Outcome codes as jackstay_input.h reports them.
const INPUT_EXECUTED: i32 = 0;
const INPUT_PARTIAL: i32 = 3;
const INPUT_UNCERTAIN: i32 = 4;
// Navigation verbs, JS_AFF_NAVIGATION_BACK ..= JS_AFF_NAVIGATION_LOAD.
const NAVIGATE_BACK: u32 = 1;
const NAVIGATE_LOAD: u32 = 5;

fn pause() {
    thread::sleep(Duration::from_millis(5));
}

/// The publication a media link carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Publication {
    /// Jackstay CPU setup.
    Cpu,
    /// A platform GPU setup, served by the session's [`NativeMedia`].
    Native,
}

/// Why an attach preface did not open; `reason` becomes the path status.
#[derive(Debug)]
pub struct AttachError {
    pub status: JsStatus,
    pub reason: String,
}

/// A host's preface on a fresh session-scoped link: it authorizes the
/// consumer and names the publication whose track handshake follows.
pub trait Attach: Send {
    fn open(&mut self, stream: &mut Stream) -> Result<Publication, AttachError>;
}

// Reconnect for control only where the media link always offers input to ask
// for. An attach route learns its publication only after attaching, and its
// native publications never take input, so a click there must not tear the
// stream down; it takes input when wanted at connect.
pub(super) fn reconnects_for_control(route: &Route) -> bool {
    matches!(route, Route::Link { handshake: true, .. })
}

/// How the media worker reaches the producer.
pub enum Route {
    /// A media link carrying `publication`; `handshake` selects tracks on it
    /// first (a combined source endpoint).
    Link { publication: Publication, handshake: bool },
    /// A session-scoped media link opened by a host's attach preface.
    Attach(Box<dyn Attach>),
    /// Native media served without a media link (a macOS Mach service).
    /// The input address, when set, names a control link for input and
    /// affordance tracks.
    Service,
    /// A source linked into this program. There is no address: the session
    /// starts it, asks it for frames and stops it.
    Linked(Linked),
}

/// A platform GPU acquisition loop for one incarnation. It reports setup with
/// [`Incarnation::setup`], posts frames, and returns once the producer goes
/// or [`Incarnation::stopping`] says so. The session releases whatever the
/// incarnation left behind.
pub trait NativeMedia: Send + Sync {
    fn run(&self, incarnation: &mut Incarnation<'_>, link: Option<Link>) -> JsStatus;
}

pub type Wake = Box<dyn Fn() + Send + Sync>;

pub struct Config {
    /// A Local Endpoint name (optionally `session:`), an absolute socket path
    /// on Unix, or a native service name.
    pub media: String,
    /// A separate input link, or a native service's control link.
    pub input: String,
    pub route: Route,
    pub native: Option<Box<dyn NativeMedia>>,
    /// Called from the workers whenever state changes.
    pub wake: Option<Wake>,
}

/// Packed pixels allocated with `malloc`, so a C viewer can `free` them.
pub struct Pixels {
    data: NonNull<u8>,
    len: usize,
}

// SAFETY: sole owner of a plain heap block.
unsafe impl Send for Pixels {}

impl Pixels {
    fn copy_rows(bytes: &[u8], width: u32, height: u32, stride: usize) -> Option<Self> {
        let row = width as usize * 4;
        let len = row * height as usize;
        // SAFETY: plain allocation; checked for null below.
        let data = NonNull::new(unsafe { libc::malloc(len) }.cast::<u8>())?;
        for y in 0..height as usize {
            // SAFETY: the caller checked `bytes` holds every row; `data` has len bytes.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr().add(y * stride), data.as_ptr().add(y * row), row) };
        }
        Some(Self { data, len })
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: owned block of len initialized bytes.
        unsafe { std::slice::from_raw_parts(self.data.as_ptr(), self.len) }
    }

    /// Give up ownership; the receiver frees the block with `free`.
    pub fn into_raw(self) -> *mut u8 {
        let data = self.data.as_ptr();
        std::mem::forget(self);
        data
    }

    /// Free what `into_raw` gave away, with the allocator that made it, so
    /// a viewer built against another C runtime need not share its heap.
    ///
    /// # Safety
    /// `data` came from `into_raw` and is not used again; null is ignored.
    pub unsafe fn free_raw(data: *mut u8) {
        // SAFETY: the caller's guarantee; free accepts null.
        unsafe { libc::free(data.cast()) };
    }
}

impl Drop for Pixels {
    fn drop(&mut self) {
        // SAFETY: allocated by malloc in copy_rows and still owned.
        unsafe { libc::free(self.data.as_ptr().cast()) };
    }
}

pub struct CpuFrame {
    pub pixels: Pixels,
    pub info: FrameInfo,
    pub version: u64,
    /// The publication's count of its frames.
    pub cursor: u64,
}

/// Names a GPU image within one incarnation, so that a viewer can keep what
/// it imported: the same key is the same image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageKey {
    pub pool: u64,
    pub image: u64,
}

/// A GPU frame, from another process or from a source linked into this one.
/// The texture and readiness handles are borrowed from `frame` until it is
/// released with [`Session::release`].
pub struct NativeFrame {
    pub frame: Box<JsAcquiredFrame>,
    /// What `texture` is (`JS_NATIVE_HANDLE_*`): a surface to import, or a
    /// texture already on the viewer's device.
    pub handle_kind: u32,
    pub image: ImageKey,
    pub texture: *mut c_void,
    /// The signal that reaches `info.readiness`'s value, in the form that
    /// crosses processes. Null when there is none to wait for.
    pub readiness: *mut c_void,
    pub incarnation: u64,
    pub version: u64,
    pub info: FrameInfo,
}

// SAFETY: the handles are process-wide OS handles owned by the lease.
unsafe impl Send for NativeFrame {}

/// What a snapshot took from the mailbox.
pub enum Taken {
    None,
    Cpu(CpuFrame),
    Native(NativeFrame),
}

struct Timeline {
    incarnation: u64,
    timeline: Box<JsAcquisitionReleaseTimeline>,
    /// Frames of this incarnation the viewer still holds.
    outstanding: usize,
    retired: bool,
}

struct Pending {
    action: u32,
    text_len: usize,
    event: Result<Event, input::Error>,
}

struct CpuCancel {
    cancelled: AtomicBool,
    shutdown: ShutdownHandle,
}

impl CpuCancel {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.shutdown.shutdown();
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

enum Cancel {
    Cpu(Arc<CpuCancel>),
    Native(Box<dyn Fn() + Send>),
}

impl Cancel {
    fn cancel(&self) {
        match self {
            Self::Cpu(cancel) => cancel.cancel(),
            Self::Native(cancel) => cancel(),
        }
    }
}

struct FrameTimeout {
    since: Instant,
    allowance: Duration,
    interval: Duration,
}

impl FrameTimeout {
    fn remaining(&self, now: Instant) -> Duration {
        self.allowance.saturating_sub(now.duration_since(self.since))
    }

    fn admitted(&mut self, now: Instant) {
        // A later frame cannot repair a gap, even if the viewer never saw it.
        if !self.remaining(now).is_zero() {
            self.since = now;
            self.allowance = self.interval;
        }
    }
}

#[derive(Default)]
pub(super) struct Inner {
    frame_timeout: Option<FrameTimeout>,
    stop: bool,
    stop_on_disconnect: bool,
    media_done: bool,
    input_done: bool,
    connect: bool,
    want_input: bool,
    focus: bool,
    reset: bool,
    input_close: bool,
    peer_closed: bool,
    import_refused: bool,
    request: u32,
    cancel: Option<Cancel>,
    input: Option<Client>,
    presentation: Presentation,
    presented: bool,
    presentation_dirty: bool,
    /// What the viewer last asked of a linked source.
    pub(super) demand: linked::Demand,
    /// A navigation waiting to be sent on the affordances track (verb 0: none).
    navigate_verb: u32,
    navigate_url: Option<String>,
    state: State,
    pixels: Option<CpuFrame>,
    /// The newest GPU frame the viewer has not taken.
    native: Option<NativeFrame>,
    incarnation: u64,
    timelines: Vec<Timeline>,
    pending: VecDeque<Pending>,
    text_bytes: usize,
}

impl Inner {
    fn frame_admitted(&mut self) {
        if let Some(timeout) = &mut self.frame_timeout {
            timeout.admitted(Instant::now());
        }
    }

    /// Hand the viewer a GPU frame, giving back those it never took.
    #[must_use]
    fn post_native(&mut self, mut frame: NativeFrame) -> (Option<NativeFrame>, Option<CpuFrame>) {
        self.frame_admitted();
        self.state.width = frame.info.width;
        self.state.height = frame.info.height;
        self.state.frame_version += 1;
        frame.version = self.state.frame_version;
        (self.native.replace(frame), self.pixels.take())
    }

    fn clear_pending(&mut self) {
        self.pending.clear();
        self.text_bytes = 0;
    }

    /// Forget what the producer reported, and any navigation not yet sent: it
    /// was meant for that page.
    fn forget_affordances(&mut self) {
        self.presentation_dirty = false;
        self.navigate_url = None;
        self.navigate_verb = 0;
        let state = &mut self.state;
        state.affordances = false;
        state.ready = false;
        state.loading = false;
        state.can_go_back = false;
        state.can_go_forward = false;
        state.navigation_capabilities = 0;
        state.window_title.clear();
        state.page_title.clear();
        state.url.clear();
        state.affordance_version += 1;
    }

    /// One producer snapshot; a withdrawn domain reads as absent.
    fn affordance_snapshot(&mut self, snapshot: &Snapshot) {
        let state = &mut self.state;
        match snapshot {
            Snapshot::Window(window) => {
                state.window_title.set(window.title.as_deref().unwrap_or(""));
                state.ready = window.ready;
            }
            Snapshot::Withdraw(Domain::Window) => {
                state.window_title.clear();
                state.ready = false;
            }
            Snapshot::Navigation(navigation) => {
                state.page_title.set(navigation.title.as_deref().unwrap_or(""));
                state.url.set(navigation.url.as_deref().unwrap_or(""));
                state.can_go_back = navigation.can_go_back;
                state.can_go_forward = navigation.can_go_forward;
                state.loading = navigation.loading;
                state.navigation_capabilities = bits(&navigation.capabilities, NAV);
            }
            Snapshot::Withdraw(Domain::Navigation) => {
                state.page_title.clear();
                state.url.clear();
                state.can_go_back = false;
                state.can_go_forward = false;
                state.loading = false;
                state.navigation_capabilities = 0;
            }
            _ => return,
        }
        state.affordance_version += 1;
    }

    /// Destroy release timelines that neither a live incarnation nor a frame
    /// the viewer holds still needs.
    fn prune_timelines(&mut self) {
        self.timelines.retain(|timeline| !timeline.retired || timeline.outstanding != 0);
    }

    fn input_status(&mut self, args: fmt::Arguments<'_>) {
        self.state.input_status.set_fmt(args);
    }

    fn adopt_input(&mut self, client: Client) {
        let welcome = client.welcome();
        self.state.input = welcome.config.into();
        self.input = Some(client);
        self.peer_closed = false;
        self.state.control = true;
        self.state.input_epoch += 1;
        self.state.cleanup_confirmed = false;
        self.state.input_status.set("Control ready");
    }
}

pub(super) struct Shared {
    media_changed: Condvar,
    inner: Mutex<Inner>,
    wake: Option<Wake>,
    media: String,
    input: String,
    /// Control is requested on the media link's track handshake rather than a
    /// separate input link.
    control_on_media: bool,
    /// The images of a linked source, on a [`Route::Linked`].
    linked: Option<Arc<Pool>>,
}

impl Shared {
    pub(super) fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn wake(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    /// Put a linked source's frame in the mailbox if `accept` takes it. The
    /// two are one step, so frames published at once stay in order and none
    /// from before a resize follows it in.
    pub(super) fn post_linked(&self, incarnation: u64, accept: impl FnOnce() -> Result<LinkedLease, JsStatus>) -> Result<(), JsStatus> {
        let superseded = {
            let mut inner = self.lock();
            let lease = accept()?;
            let info = *lease.info();
            let (handle_kind, texture, readiness) = (lease.handle_kind(), lease.texture(), lease.readiness());
            inner.post_native(NativeFrame {
                handle_kind,
                image: ImageKey {
                    pool: info.generation,
                    image: lease.image_id(),
                },
                texture,
                readiness,
                incarnation,
                version: 0,
                info,
                frame: Box::new(JsAcquiredFrame::linked(lease)),
            })
        };
        drop(superseded);
        self.wake();
        Ok(())
    }

    // Copy into the latest-frame mailbox, keeping the producer's pixel format.
    fn post_pixels(&self, info: &FrameInfo, bytes: &[u8], stride: usize, cursor: u64) -> bool {
        let (width, height) = (info.width, info.height);
        let row = width as usize * 4;
        let size = row * height as usize;
        let valid = width != 0
            && height != 0
            && width <= 16384
            && height <= 16384
            && size <= MAX_FRAME
            && stride >= row
            && (height as usize - 1) * stride + row <= bytes.len()
            && info.pixel_format != PixelFormat::Unknown;
        let Some(pixels) = valid.then(|| Pixels::copy_rows(bytes, width, height, stride)).flatten() else {
            return false;
        };
        let superseded = {
            let mut inner = self.lock();
            inner.frame_admitted();
            inner.state.width = width;
            inner.state.height = height;
            inner.state.frame_version += 1;
            let version = inner.state.frame_version;
            inner.pixels.replace(CpuFrame {
                pixels,
                info: *info,
                version,
                cursor,
            })
        };
        drop(superseded);
        self.wake();
        true
    }
}

/// A consumer session: two workers keep the producer's newest frame, its
/// state and its affordances, and send the viewer's input, reconnecting
/// whenever the producer goes. Every call is safe from any thread and never
/// blocks on the producer.
pub struct Session {
    shared: Arc<Shared>,
    workers: Option<(JoinHandle<()>, JoinHandle<()>)>,
}

/// Limits on CPU publication frames before copying into a session mailbox.
/// Does not limit producer resources or native imports.
#[derive(Clone, Copy, Debug)]
pub struct CpuLimits {
    /// Per connection, including control, claims and page-rounded CPU pool.
    pub max_arena_bytes: u64,
    pub max_width: u32,
    pub max_height: u32,
    pub min_interval: Duration,
}

impl Session {
    pub fn start(config: Config) -> std::io::Result<Self> {
        Self::start_with_cpu_limits(config, None)
    }

    /// Conflate faster CPU publications at acquisition, without holding a lease
    /// or delaying cancellation and presentation updates for a full interval.
    pub fn start_with_cpu_limits(config: Config, limits: Option<CpuLimits>) -> std::io::Result<Self> {
        let Config {
            media,
            input,
            route,
            native,
            wake,
        } = config;
        let mut inner = Inner {
            pending: VecDeque::with_capacity(QUEUE),
            ..Inner::default()
        };
        inner.state.media_status.set("Not connected");
        inner.state.input_status.set("Observation only");
        let control_on_media = reconnects_for_control(&route);
        let linked = match &route {
            Route::Linked(linked) => Some(linked.pool()),
            _ => None,
        };
        let shared = Arc::new(Shared {
            media_changed: Condvar::new(),
            inner: Mutex::new(inner),
            wake,
            media,
            input,
            control_on_media,
            linked,
        });
        let media_shared = shared.clone();
        let media = thread::Builder::new()
            .name("jackstay-consumer-media".into())
            .spawn(move || media_worker(&media_shared, route, native, limits))?;
        let input_shared = shared.clone();
        let input = thread::Builder::new()
            .name("jackstay-consumer-input".into())
            .spawn(move || input_worker(&input_shared));
        match input {
            Ok(input) => Ok(Self {
                shared,
                workers: Some((media, input)),
            }),
            Err(error) => {
                shared.lock().stop = true;
                let _ = media.join();
                Err(error)
            }
        }
    }

    /// A session with no workers and no producer: frames arrive only through
    /// [`Session::post_pixels`]. For viewer diagnostics and tests.
    pub fn detached() -> Self {
        let inner = Inner {
            media_done: true,
            input_done: true,
            ..Inner::default()
        };
        Self {
            shared: Arc::new(Shared {
                media_changed: Condvar::new(),
                inner: Mutex::new(inner),
                wake: None,
                media: String::new(),
                input: String::new(),
                control_on_media: false,
                linked: None,
            }),
            workers: None,
        }
    }

    /// Before connecting, bound the wait from this call to the first frame
    /// and between consecutive mailbox admissions. A gap at least as long as
    /// the allowance permanently suppresses frame delivery for this session.
    /// The viewer schedules expiry and stops the session using the remaining
    /// time from [`Self::snapshot_with_timeout`].
    pub fn require_frame_progress(&self, first: Duration, interval: Duration) {
        self.shared.lock().frame_timeout.get_or_insert_with(|| FrameTimeout {
            since: Instant::now(),
            allowance: first,
            interval,
        });
    }

    /// Call before connecting when a grant covers one established attachment.
    /// Setup can retry until it succeeds. After that attachment ends, discard
    /// untaken images and finish both workers instead of reopening the name.
    /// A new grant needs a new session.
    pub fn stop_on_disconnect(&self) {
        self.shared.lock().stop_on_disconnect = true;
    }

    /// Connect, or reconnect for control. Recovery after a disconnect never
    /// reacquires control without another request. A linked source that has
    /// failed is started again by this call alone.
    pub fn connect(&self, control: bool) {
        {
            let mut inner = self.shared.lock();
            inner.want_input = control;
            if !inner.state.connected || (self.shared.control_on_media && control && inner.input.is_none()) {
                inner.request = inner.request.wrapping_add(1);
                inner.connect = true;
                self.shared.media_changed.notify_one();
                if let Some(cancel) = &inner.cancel {
                    cancel.cancel();
                }
            }
        }
        self.shared.wake();
    }

    /// Losing focus resets the producer's input: pending events are dropped.
    pub fn focus(&self, focused: bool) {
        let mut inner = self.shared.lock();
        if inner.focus && !focused {
            inner.reset = true;
            inner.state.resetting = true;
            inner.clear_pending();
        }
        inner.focus = focused;
    }

    /// How the viewer shows the producer: its size in logical units, the
    /// display's pixels per unit, whether it is shown and whether it has
    /// focus. Sent to a producer that takes affordances when it changes, and
    /// after reconnecting. A linked source draws at this size in pixels, from
    /// this call on, and nothing while it is not shown.
    pub fn present(&self, width: u32, height: u32, scale: f64, visible: bool, focused: bool) {
        let next = Presentation {
            visible,
            preferred_size: (width != 0 && height != 0).then_some(Size {
                width: f64::from(width),
                height: f64::from(height),
            }),
            scale: if scale > 0.0 { scale } else { 1.0 },
            focused,
        };
        let mut inner = self.shared.lock();
        let changed = !inner.presented || inner.presentation != next;
        inner.presentation = next;
        inner.presented = true;
        if changed && inner.state.affordances {
            inner.presentation_dirty = true;
            self.shared.media_changed.notify_one();
        }
        let passed = self.shared.linked.as_ref().and_then(|pool| {
            let Inner {
                demand,
                presentation,
                native,
                ..
            } = &mut *inner;
            linked::present(pool, demand, presentation).then(|| native.take()).flatten()
        });
        drop(inner);
        // A frame of the old size, which the viewer never took.
        drop(passed);
    }

    /// Ask for a frame of the moment `source_time_ns`, in host time, on which
    /// the source may spend `budget_ns` (0 for no limit). A linked source
    /// draws when asked, so its viewer calls this for each frame it wants; a
    /// source in another process keeps its own time and is not told.
    pub fn request_frame(&self, source_time_ns: u64, budget_ns: u64) {
        if let Some(pool) = &self.shared.linked {
            self.shared.lock().demand.ask(source_time_ns, budget_ns);
            pool.bell().ring();
        }
    }

    /// Ask the producer to navigate (verbs 1 back ..= 5 load). False when it
    /// doesn't advertise that verb. The latest request wins if one is still
    /// waiting to be sent.
    pub fn navigate(&self, verb: u32, url: Option<&str>) -> bool {
        if !(NAVIGATE_BACK..=NAVIGATE_LOAD).contains(&verb) {
            return false;
        }
        let url = if verb == NAVIGATE_LOAD {
            match url {
                Some(url) if !url.is_empty() && url.len() < URL_MAX => Some(url.to_owned()),
                _ => return false,
            }
        } else {
            None
        };
        let mut inner = self.shared.lock();
        let ok = inner.state.affordances && inner.state.navigation_capabilities & (1 << (verb - 1)) != 0;
        if ok {
            inner.navigate_verb = verb;
            inner.navigate_url = url;
            self.shared.media_changed.notify_one();
        }
        ok
    }

    /// Queue one input event. Only a focused session with control takes it;
    /// overflowing the queue gives control up.
    ///
    /// # Safety
    /// `event.text` is readable for `event.text_len` bytes when non-null.
    pub unsafe fn send(&self, event: &JsInputEvent) -> bool {
        let mut inner = self.shared.lock();
        let ok = inner.input.is_some() && inner.state.control && !inner.state.resetting && !inner.input_close && inner.focus && !inner.stop;
        if !ok {
            return false;
        }
        if inner.pending.len() == QUEUE || event.text_len > EVENT_TEXT || inner.text_bytes + event.text_len > QUEUE_TEXT {
            inner.input_close = true;
            return false;
        }
        // SAFETY: the caller's guarantee for event.text.
        let converted = unsafe { ffi_input::event(event) };
        inner.pending.push_back(Pending {
            action: event.action,
            text_len: event.text_len,
            event: converted,
        });
        inner.text_bytes += event.text_len;
        true
    }

    /// Copy the state into `state` and, when `take` is set, take the newest
    /// frame once: a GPU frame whenever one waits, a CPU frame only when its
    /// version is not `after`. Never allocates.
    pub fn snapshot(&self, state: &mut State, take: bool, after: u64) -> Taken {
        self.snapshot_with_timeout(state, take, after).0
    }

    /// Like [`Self::snapshot`], returning the remaining frame allowance
    /// under the same lock. None means no timeout was requested. Zero means
    /// expired, in which case no frame can be taken.
    pub fn snapshot_with_timeout(&self, state: &mut State, take: bool, after: u64) -> (Taken, Option<Duration>) {
        let mut inner = self.shared.lock();
        let remaining = inner.frame_timeout.as_ref().map(|timer| timer.remaining(Instant::now()));
        let mut taken = Taken::None;
        if take && remaining != Some(Duration::ZERO) {
            if let Some(frame) = inner.native.take() {
                if let Some(timeline) = inner.timelines.iter_mut().find(|t| t.incarnation == frame.incarnation) {
                    timeline.outstanding += 1;
                }
                taken = Taken::Native(frame);
            } else if inner.pixels.as_ref().is_some_and(|frame| frame.version != after) {
                taken = inner.pixels.take().map_or(Taken::None, Taken::Cpu);
            }
        }
        *state = inner.state;
        state.stopped = inner.media_done && inner.input_done;
        state.frame_pending = inner.pixels.is_some() || inner.native.is_some();
        (taken, remaining)
    }

    /// Return a GPU frame. `release_value` names the viewer's release fence
    /// value signalled after every GPU use of it; 0 means no GPU work used it.
    pub fn release(&self, frame: Box<JsAcquiredFrame>, incarnation: u64, release_value: u64) {
        if frame.as_linked().is_some() {
            self.release_linked(frame, release_value);
            return;
        }
        let mut inner = self.shared.lock();
        let owner = inner.timelines.iter().position(|t| t.incarnation == incarnation);
        let mut raw = Box::into_raw(frame);
        let result = if release_value == 0 {
            // SAFETY: raw came from a live box this call owns.
            unsafe { ffi_acquisition::js_acquired_frame_release(&mut raw) }
        } else if let Some(owner) = owner {
            let timeline: *const JsAcquisitionReleaseTimeline = &*inner.timelines[owner].timeline;
            // SAFETY: raw is an owned live frame; the timeline lives in inner.
            unsafe { ffi_acquisition::js_acquired_frame_defer_release(&mut raw, timeline, release_value) }
        } else {
            JS_STATUS_INVALID_STATE
        };
        if result != JS_STATUS_OK {
            // Without a deferral nothing proves the GPU finished with it: keep
            // the lease rather than let the producer reuse the slot. Process
            // exit (or the producer's cleanup) reclaims it.
            inner
                .state
                .path_status
                .set_fmt(format_args!("Frame release failed ({result}); its slot stays held"));
        }
        if let Some(owner) = owner {
            let timeline = &mut inner.timelines[owner];
            timeline.outstanding = timeline.outstanding.saturating_sub(1);
        }
        inner.prune_timelines();
    }

    // A linked frame is released on the timeline its route named.
    fn release_linked(&self, frame: Box<JsAcquiredFrame>, release_value: u64) {
        let result = if release_value == 0 {
            drop(frame);
            Ok(())
        } else {
            frame.release_linked_at(release_value)
        };
        if let Err(frame) = result {
            // As above: nothing proves the GPU has finished with it.
            std::mem::forget(frame);
            self.shared
                .lock()
                .state
                .path_status
                .set("Frame release failed; its image stays held");
        }
    }

    /// The viewer could not import this producer's frames: reconnect and
    /// read them back instead.
    pub fn refuse_import(&self, reason: &str) {
        let mut inner = self.shared.lock();
        if !inner.import_refused {
            inner.import_refused = true;
            inner
                .state
                .path_status
                .set_fmt(format_args!("Import failed ({reason}); reading frames back"));
            if let Some(cancel @ Cancel::Native(_)) = &inner.cancel {
                cancel.cancel();
            }
        }
    }

    pub fn stop(&self) {
        let mut inner = self.shared.lock();
        inner.stop = true;
        inner.state.control = false;
        self.shared.media_changed.notify_one();
        inner.clear_pending();
        if let Some(cancel) = &inner.cancel {
            cancel.cancel();
        }
    }

    /// Join the workers once both have finished. Never blocks on them.
    pub fn try_finish(&mut self) -> bool {
        let done = {
            let inner = self.shared.lock();
            inner.media_done && inner.input_done
        };
        if done && let Some((media, input)) = self.workers.take() {
            let _ = media.join();
            let _ = input.join();
        }
        done
    }

    /// Post pixels as a producer would. For a [`Session::detached`] session.
    pub fn post_pixels(&self, info: &FrameInfo, bytes: &[u8], stride: usize, cursor: u64) -> bool {
        self.shared.post_pixels(info, bytes, stride, cursor)
    }

    /// Report affordances as a producer would. For viewer diagnostics.
    pub fn report_affordances(&self, navigation_capabilities: u32, url: &str) {
        let mut inner = self.shared.lock();
        inner.state.affordances = true;
        inner.state.ready = true;
        inner.state.navigation_capabilities = navigation_capabilities;
        inner.state.url.set(url);
    }

    /// The navigation waiting to be sent. For viewer diagnostics.
    pub fn pending_navigation(&self, url: &mut String) -> u32 {
        let inner = self.shared.lock();
        url.clear();
        url.push_str(inner.navigate_url.as_deref().unwrap_or(""));
        inner.navigate_verb
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some((media, input)) = self.workers.take() {
            self.stop();
            let _ = media.join();
            let _ = input.join();
        }
    }
}

/// One connection to the producer, from setup until it goes. Native media
/// loops drive it; the session releases what it leaves behind.
pub struct Incarnation<'a> {
    shared: &'a Shared,
    request: u32,
    id: u64,
    want_input: bool,
    offered: Option<Client>,
    input_status: JsStatus,
    /// Control was asked for on the media link's handshake.
    report_unavailable: bool,
    affordances: Option<affordances::Host>,
    live_since_ns: Option<u64>,
}

impl<'a> Incarnation<'a> {
    fn new(shared: &'a Shared, request: u32, want_input: bool) -> Self {
        let id = {
            let mut inner = shared.lock();
            inner.incarnation += 1;
            inner.incarnation
        };
        Self {
            shared,
            request,
            id,
            want_input,
            offered: None,
            input_status: JS_STATUS_EMPTY,
            report_unavailable: false,
            affordances: None,
            live_since_ns: None,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Call before native setup for a live producer driven by presentation
    /// demand. Without the track, return a setup failure so the session
    /// reconnects. Only opt in when native frame timestamps use the same
    /// host monotonic clock as [`crate::model::host_time_ns`]. The session
    /// discards frames timestamped before this call. Remote or stream-relative
    /// clocks need conversion to this clock domain before using this policy.
    #[must_use]
    pub fn require_live_presentation(&mut self) -> bool {
        self.live_since_ns = Some(host_time_ns());
        self.affordances.is_some()
    }

    /// Whether this incarnation should end: the session stops, the viewer
    /// asked to reconnect, it lost a required presentation track, or
    /// (`import`) it refused imported frames.
    pub fn stopping(&self, import: bool) -> bool {
        let inner = self.shared.lock();
        inner.stop
            || inner.request != self.request
            || (import && inner.import_refused)
            || (self.live_since_ns.is_some() && self.affordances.is_none())
    }

    pub(super) fn track_finished(&self) -> bool {
        self.affordances.as_ref().is_none_or(affordances::Host::finished)
    }

    pub fn import_refused(&self) -> bool {
        self.shared.lock().import_refused
    }

    /// Install how the viewer cancels this incarnation's blocking calls, or
    /// remove it before the connection it names goes. A session already
    /// stopping cancels at once.
    pub fn set_cancel(&self, cancel: Option<Box<dyn Fn() + Send>>) {
        let mut inner = self.shared.lock();
        inner.cancel = cancel.map(Cancel::Native);
        if inner.stop
            && let Some(cancel) = &inner.cancel
        {
            cancel.cancel();
        }
    }

    /// Copy a CPU image into the mailbox. False when it is not a valid image.
    pub fn post_pixels(&self, info: &FrameInfo, bytes: &[u8], stride: usize, cursor: u64) -> bool {
        self.shared.post_pixels(info, bytes, stride, cursor)
    }

    /// Hand a held GPU frame to the viewer, replacing one it has not taken.
    /// That one was never sampled, so it is released at once.
    pub fn post_native(&self, frame: Box<JsAcquiredFrame>, descriptor: &FrameDescriptor, texture: *mut c_void, readiness: *mut c_void) {
        let (superseded, pixels) = {
            let mut inner = self.shared.lock();
            // Readiness can finish after the channel worker queued Closed,
            // before tick consumes it. Check at admission under the mailbox lock.
            if self
                .live_since_ns
                .is_some_and(|start| descriptor.timestamp_ns < start || self.track_finished())
            {
                return;
            }
            inner.post_native(NativeFrame {
                frame,
                // The transports' payload kinds are numbered as the handles.
                handle_kind: descriptor.payload_kind,
                image: ImageKey {
                    pool: descriptor.pool_id,
                    image: u64::from(descriptor.slot_id),
                },
                texture,
                readiness,
                incarnation: self.id,
                version: 0,
                info: descriptor.info(),
            })
        };
        drop((superseded, pixels));
        self.shared.wake();
    }

    /// Keep this incarnation's release timeline until no frame of it is
    /// still held by the viewer.
    pub fn register_timeline(&self, timeline: Box<JsAcquisitionReleaseTimeline>) {
        self.shared.lock().timelines.push(Timeline {
            incarnation: self.id,
            timeline,
            outstanding: 0,
            retired: false,
        });
    }

    /// Report setup: connected and how frames arrive, or the failure.
    /// Adopts the control and affordance tracks the handshake admitted.
    pub fn setup(&mut self, result: JsStatus, path: Path, producer_adapter: Option<u64>, path_status: Option<&str>) {
        let ok = result == JS_STATUS_OK;
        let leftover = {
            let mut inner = self.shared.lock();
            let state = &mut inner.state;
            state.connecting = false;
            state.connected = ok;
            if let Some(adapter) = producer_adapter {
                state.producer_adapter = adapter;
            }
            if ok {
                state.media_status.set("Live");
            } else {
                state.media_status.set_fmt(format_args!("Disconnected (setup {result})"));
            }
            if let Some(status) = path_status {
                state.path_status.set(status);
            }
            if ok {
                state.path = path;
                // A new incarnation hears the viewer's presentation again.
                state.affordances = self.affordances.is_some();
                state.affordance_version += 1;
                inner.presentation_dirty = self.affordances.is_some() && inner.presented;
            }
            let adopt = ok && inner.input.is_none() && !inner.stop;
            match self.offered.take() {
                Some(client) if adopt => {
                    inner.adopt_input(client);
                    None
                }
                offered => {
                    if self.want_input && self.report_unavailable && inner.input.is_none() {
                        let status = self.input_status;
                        inner.input_status(format_args!("Control unavailable ({status}); retry explicitly"));
                    }
                    offered
                }
            }
        };
        if let Some(client) = leftover {
            close_input(client);
        }
        self.shared.wake();
    }

    pub fn set_path_status(&self, status: fmt::Arguments<'_>) {
        self.shared.lock().state.path_status.set_fmt(status);
    }

    /// This connection cannot import: the next one reads frames back.
    pub fn refuse_import(&self, status: fmt::Arguments<'_>) {
        let mut inner = self.shared.lock();
        inner.import_refused = true;
        inner.state.path_status.set_fmt(status);
    }

    /// Wait until `read` reaches `value`: OK, TIMEOUT after `timeout`, or
    /// CLOSED when the incarnation should end first. Backend readiness is
    /// the only outside input, so this runs without a GPU.
    pub fn wait_ready(&self, read: &mut dyn FnMut() -> u64, value: u64, timeout: Duration) -> JsStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if self.stopping(true) {
                return JS_STATUS_CLOSED;
            }
            if read() >= value {
                return JS_STATUS_OK;
            }
            if Instant::now() >= deadline {
                return JS_STATUS_TIMEOUT;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Read what the producer reported, then send the viewer's presentation
    /// when it changed and any navigation waiting. A failed or closed track
    /// ends; media carries on without it.
    pub fn tick(&mut self) {
        let Some(host) = &self.affordances else {
            return;
        };
        let mut closed = false;
        while !closed && let Some(event) = host.poll() {
            closed = matches!(event, AffEvent::Closed);
            if let AffEvent::Snapshot(snapshot) = &event {
                self.shared.lock().affordance_snapshot(snapshot);
            }
            self.shared.wake();
        }
        let (presentation, verb) = {
            let mut inner = self.shared.lock();
            let presentation = (!closed && inner.presentation_dirty).then(|| inner.presentation.clone());
            if presentation.is_some() {
                inner.presentation_dirty = false;
            }
            let verb = (!closed && inner.navigate_verb != 0).then(|| (inner.navigate_verb, inner.navigate_url.take()));
            if verb.is_some() {
                inner.navigate_verb = 0;
            }
            (presentation, verb)
        };
        if let Some(presentation) = presentation
            && host.publish(presentation).is_err()
        {
            closed = true;
        }
        if !closed && let Some((verb, url)) = verb {
            let body = match url {
                Some(url) => serde_json::json!({ "url": url }),
                None => serde_json::json!({}),
            };
            let verb = Verb {
                domain: Domain::Navigation,
                name: NAV[verb as usize - 1].to_owned(),
                body,
            };
            if host.send(verb).is_err() {
                closed = true;
            }
        }
        if closed && let Some(host) = self.affordances.take() {
            host.close();
            drop(host);
            self.shared.lock().forget_affordances();
            self.shared.wake();
        }
    }
}

impl Drop for Incarnation<'_> {
    fn drop(&mut self) {
        let untaken = {
            let mut inner = self.shared.lock();
            inner.cancel = None;
            let untaken = if inner.native.as_ref().is_some_and(|frame| frame.incarnation == self.id) {
                inner.native.take()
            } else {
                None
            };
            for timeline in inner.timelines.iter_mut().filter(|t| t.incarnation == self.id) {
                timeline.retired = true;
            }
            inner.prune_timelines();
            inner.forget_affordances();
            untaken
        };
        drop(untaken);
        if let Some(host) = self.affordances.take() {
            host.close();
        }
        if let Some(client) = self.offered.take() {
            close_input(client);
        }
    }
}

/// Ask the producer to release control and wait (bounded) for its answer:
/// whether its cleanup was confirmed.
fn close_input(client: Client) -> bool {
    client.close();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut confirmed = false;
    while Instant::now() < deadline {
        match client.poll() {
            Some(Status::Closed { clean, .. }) => {
                confirmed = clean;
                break;
            }
            Some(_) => continue,
            None => pause(),
        }
    }
    confirmed
}

fn cancelled_or(cancel: &CpuCancel, status: JsStatus) -> JsStatus {
    if cancel.cancelled() { JS_STATUS_CANCELLED } else { status }
}

// One CPU incarnation on an open link: attach, then copy leases into the
// latest-frame mailbox until the producer goes or the request changes.
fn cpu_run(shared: &Shared, link: Link, want_input: bool, request: u32, handshake: bool, limits: Option<CpuLimits>) -> JsStatus {
    let mut incarnation = Incarnation::new(shared, request, want_input);
    let mut media = Some(link);
    let mut result = JS_STATUS_OK;
    if handshake {
        incarnation.report_unavailable = true;
        let want = Want {
            video: true,
            input: want_input,
            affordances: true,
        };
        match link::select_tracks(media.take().expect("link"), want) {
            Ok(tracks) => {
                media = tracks.media;
                incarnation.offered = tracks.input;
                incarnation.input_status = tracks.input_status;
                incarnation.affordances = tracks.affordances;
            }
            Err(error) => result = link::handshake_status(error),
        }
    }
    // SAFETY: the link's server was verified (or is the caller's own
    // path-bound publication) and this process is its sole recipient.
    let mut client = media
        .filter(|_| result == JS_STATUS_OK)
        .map(|link| unsafe { CpuSetupClient::from_stream(link.stream) });
    let cancel = match client.as_ref().map(CpuSetupClient::shutdown_handle) {
        Some(Ok(shutdown)) => Some(Arc::new(CpuCancel {
            cancelled: AtomicBool::new(false),
            shutdown,
        })),
        Some(Err(_)) => {
            result = JS_STATUS_ERROR;
            None
        }
        None => None,
    };
    if let Some(cancel) = &cancel {
        let mut inner = shared.lock();
        inner.cancel = Some(Cancel::Cpu(cancel.clone()));
        if inner.stop {
            cancel.cancel();
        }
    }
    let mut consumer = None;
    if result == JS_STATUS_OK
        && let (Some(client), Some(cancel)) = (client.as_mut(), &cancel)
    {
        result = if cancel.cancelled() {
            JS_STATUS_CANCELLED
        } else {
            match client.attach_bounded(1, limits.map(|l| l.max_arena_bytes)) {
                Ok(attached) => {
                    consumer = Some(attached);
                    JS_STATUS_OK
                }
                Err(_) => cancelled_or(cancel, JS_STATUS_ERROR),
            }
        };
    }
    incarnation.setup(result, Path::Cpu, None, (result == JS_STATUS_OK).then_some("CPU frames"));
    let mut cursor = 0;
    let mut last_copy: Option<Instant> = None;
    while result == JS_STATUS_OK {
        let (Some(client), Some(consumer), Some(cancel)) = (client.as_mut(), consumer.as_mut(), &cancel) else {
            break;
        };
        if incarnation.stopping(false) {
            break;
        }
        incarnation.tick();
        // A vanished producer closes setup; Jackstay reports that without
        // consuming setup bytes, grants or frame storage.
        if cancel.cancelled() || !client.is_alive() {
            result = JS_STATUS_CLOSED;
            break;
        }
        if consumer.events().closed {
            break;
        }
        if let (Some(limit), Some(last)) = (limits, last_copy) {
            let remaining = limit.min_interval.saturating_sub(last.elapsed());
            if !remaining.is_zero() {
                // Check and park under the same lock as the control updates.
                // Recompute from last_copy after a wake so control traffic
                // neither advances nor resets the next acquisition.
                drop(shared.media_changed.wait_timeout_while(shared.lock(), remaining, |inner| {
                    !inner.stop && inner.request == request && !inner.presentation_dirty && inner.navigate_verb == 0
                }));
                continue;
            }
        }
        match consumer.acquire_latest(cursor) {
            Ok(AcquireOutcome::Frame(lease)) => {
                let d = *lease.descriptor();
                let allowed = limits.is_none_or(|limit| d.width <= limit.max_width && d.height <= limit.max_height);
                if limits.is_some() {
                    last_copy = Some(Instant::now());
                }
                let posted = allowed && d.height != 0 && incarnation.post_pixels(&d.info(), lease.bytes(), d.stride as usize, d.cursor);
                cursor = d.cursor;
                drop(lease);
                if !posted {
                    result = JS_STATUS_ERROR;
                }
            }
            Ok(AcquireOutcome::Reconfiguration) => {
                if limits.is_some() {
                    // This worker drops each frame lease before polling again.
                    // Release the old pool before admitting its successor.
                    consumer.relinquish_configuration();
                }
                result = if cancel.cancelled() {
                    JS_STATUS_CANCELLED
                } else {
                    match client.install_configuration(consumer) {
                        Ok(Some(ConfigurationInstall::Installed)) => JS_STATUS_OK,
                        Ok(Some(ConfigurationInstall::Stale)) => JS_STATUS_STALE,
                        Ok(None) => JS_STATUS_EMPTY,
                        Err(SocketError::Arena(error)) => cancelled_or(cancel, ffi_acquisition::status(error)),
                        Err(_) => cancelled_or(cancel, JS_STATUS_ERROR),
                    }
                };
            }
            Ok(AcquireOutcome::Empty | AcquireOutcome::Miss { .. } | AcquireOutcome::Gap { .. }) => pause(),
            Ok(AcquireOutcome::HoldingLimit) => result = JS_STATUS_HOLDING_LIMIT,
            Ok(AcquireOutcome::Closed) => result = JS_STATUS_CLOSED,
            Err(error) => result = ffi_acquisition::status(error),
        }
    }
    drop(incarnation);
    drop(consumer);
    drop(client);
    result
}

fn native_run(shared: &Shared, native: Option<&dyn NativeMedia>, link: Option<Link>, want_input: bool, request: u32) -> JsStatus {
    let Some(native) = native else {
        return JS_STATUS_UNSUPPORTED;
    };
    let mut incarnation = Incarnation::new(shared, request, want_input);
    // Control and affordance tracks are optional. Their link can fail while
    // the independent native media service stays healthy.
    if link.is_none() && !shared.input.is_empty() {
        let want = Want {
            video: false,
            input: want_input,
            affordances: true,
        };
        let control =
            link::open(&shared.input, false).and_then(|control| link::select_tracks(control, want).map_err(link::handshake_status));
        match control {
            Ok(tracks) => {
                incarnation.offered = tracks.input;
                incarnation.input_status = tracks.input_status;
                incarnation.affordances = tracks.affordances;
            }
            Err(status) => shared.lock().input_status(format_args!("Control unavailable (setup {status})")),
        }
    }
    native.run(&mut incarnation, link)
}

// The host's attach preface runs under the setup bound the C consumer used.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(5);

fn attach(shared: &Shared, attach: &mut dyn Attach, link: &mut Link) -> Result<Publication, JsStatus> {
    link.stream.set_read_timeout(Some(ATTACH_TIMEOUT)).map_err(|_| JS_STATUS_ERROR)?;
    link.stream.set_write_timeout(Some(ATTACH_TIMEOUT)).map_err(|_| JS_STATUS_ERROR)?;
    let publication = attach.open(&mut link.stream).map_err(|error| {
        shared.lock().state.path_status.set(&error.reason);
        error.status
    })?;
    link.stream.set_read_timeout(None).map_err(|_| JS_STATUS_ERROR)?;
    link.stream.set_write_timeout(None).map_err(|_| JS_STATUS_ERROR)?;
    Ok(publication)
}

fn media_worker(shared: &Arc<Shared>, mut route: Route, native: Option<Box<dyn NativeMedia>>, limits: Option<CpuLimits>) {
    // A separate source is reconnected to. A linked one that failed would fail
    // inside this program again, so it waits for `connect`.
    let linked = matches!(route, Route::Linked(_));
    loop {
        let (stop, start, want_input, request) = {
            let mut inner = shared.lock();
            let start = inner.connect;
            if start {
                inner.connect = false;
                inner.state.connecting = true;
                inner.state.media_status.set("Connecting");
            }
            (inner.stop, start, inner.want_input, inner.request)
        };
        if stop {
            break;
        }
        if !start {
            pause();
            continue;
        }
        shared.wake();
        let result = match &mut route {
            Route::Service => native_run(shared, native.as_deref(), None, want_input, request),
            Route::Linked(linked) => linked.run(shared, Incarnation::new(shared, request, want_input)),
            route => {
                let session = matches!(route, Route::Attach(_));
                link::open(&shared.media, session)
                    .and_then(|mut link| {
                        let (publication, handshake) = match route {
                            Route::Link { publication, handshake } => (*publication, *handshake),
                            Route::Attach(preface) => (attach(shared, preface.as_mut(), &mut link)?, true),
                            Route::Service | Route::Linked(_) => unreachable!(),
                        };
                        Ok((link, publication, handshake))
                    })
                    .map_or_else(
                        |status| status,
                        |(link, publication, handshake)| match publication {
                            Publication::Cpu => cpu_run(shared, link, want_input, request, handshake, limits),
                            Publication::Native => native_link(shared, native.as_deref(), link, handshake, want_input, request),
                        },
                    )
            }
        };
        {
            let mut inner = shared.lock();
            let setup_failed = !inner.state.connected;
            inner.state.connecting = false;
            inner.state.connected = false;
            if !inner.stop && inner.stop_on_disconnect && !setup_failed {
                inner.stop = true;
                inner.state.control = false;
                inner.clear_pending();
                inner.pixels = None;
                inner.state.media_status.set("Disconnected");
            } else if !inner.stop && linked {
                // A request made meanwhile has set `connect` itself.
                let stage = if setup_failed { "setup" } else { "video" };
                inner.state.media_status.set_fmt(format_args!("Stopped ({stage} {result})"));
            } else if !inner.stop {
                if result != JS_STATUS_OK && result != JS_STATUS_CLOSED {
                    let stage = if setup_failed { "setup" } else { "video" };
                    inner
                        .state
                        .media_status
                        .set_fmt(format_args!("Disconnected ({stage} {result}); reconnecting"));
                } else {
                    inner.state.media_status.set("Disconnected; reconnecting video");
                }
                if inner.input.is_some() {
                    inner.input_close = true;
                }
                // Recovery never reacquires control without a new explicit request.
                if inner.request == request {
                    inner.want_input = false;
                    inner.connect = true;
                }
            }
        }
        shared.wake();
        if linked {
            continue;
        }
        for _ in 0..200 {
            if shared.lock().stop {
                break;
            }
            pause();
        }
    }
    shared.lock().media_done = true;
    shared.wake();
}

// A native publication on a media link; a host-routed link selects its video
// track first.
fn native_link(shared: &Shared, native: Option<&dyn NativeMedia>, link: Link, handshake: bool, want_input: bool, request: u32) -> JsStatus {
    let link = if handshake {
        let want = Want {
            video: true,
            input: false,
            affordances: false,
        };
        match link::select_tracks(link, want) {
            Ok(tracks) => tracks.media.expect("video selected"),
            Err(error) => return link::handshake_status(error),
        }
    } else {
        link
    };
    native_run(shared, native, Some(link), want_input, request)
}

fn input_worker(shared: &Shared) {
    let mut in_flight: [(u64, u32); IN_FLIGHT] = [(0, 0); IN_FLIGHT];
    let mut outstanding = 0;
    loop {
        let mut inner = shared.lock();
        if !shared.control_on_media && inner.want_input && inner.input.is_none() && !inner.stop && !shared.input.is_empty() {
            inner.want_input = false;
            drop(inner);
            let client = link::open(&shared.input, false).and_then(link::connect_input);
            inner = shared.lock();
            inner.peer_closed = false;
            inner.state.cleanup_confirmed = false;
            match client {
                Ok(client) => inner.adopt_input(client),
                Err(status) => {
                    inner.input = None;
                    inner.state.control = false;
                    inner.state.input_epoch += 1;
                    inner.input_status(format_args!("Control unavailable ({status}); retry explicitly"));
                }
            }
            shared.wake();
        }
        if inner.stop && inner.media_done && inner.input.is_none() {
            inner.input_done = true;
            break;
        }
        if (inner.stop && inner.input.is_some()) || inner.input_close {
            inner.input_close = false;
            inner.want_input = false;
            inner.state.control = false;
            inner.clear_pending();
            let client = inner.input.take();
            outstanding = 0;
            let mut confirmed = inner.state.cleanup_confirmed;
            let peer_closed = std::mem::take(&mut inner.peer_closed);
            drop(inner);
            if let Some(client) = client
                && !peer_closed
            {
                confirmed = close_input(client);
            }
            inner = shared.lock();
            inner.state.cleanup_confirmed = confirmed;
            inner.state.resetting = false;
            inner.state.input_epoch += 1;
            inner.state.input_status.set(if confirmed {
                "Control released; click to resume"
            } else {
                "Control disconnected; cleanup unconfirmed"
            });
            shared.wake();
            if inner.stop && inner.media_done {
                inner.input_done = true;
                break;
            }
        }
        if inner.input.is_some() && inner.reset {
            inner.reset = false;
            inner.clear_pending();
            inner.state.resetting = true;
            if inner.input.as_ref().is_some_and(|client| client.reset().is_err()) {
                inner.input_close = true;
            }
        }
        if inner.input.is_some() {
            pump_input(shared, &mut inner, &mut in_flight, &mut outstanding);
        }
        drop(inner);
        pause();
    }
    shared.wake();
}

fn pump_input(shared: &Shared, inner: &mut Inner, in_flight: &mut [(u64, u32); IN_FLIGHT], outstanding: &mut usize) {
    while let Some(status) = inner.input.as_ref().and_then(Client::poll) {
        match status {
            Status::Reset { geometry, .. } => {
                inner.state.input.geometry = geometry.into();
                inner.state.input_epoch += 1;
                inner.clear_pending();
                *outstanding = 0;
                inner.state.resetting = false;
            }
            Status::Closed { clean, .. } => {
                inner.peer_closed = true;
                inner.state.cleanup_confirmed = clean;
                inner.input_close = true;
                shared.wake();
                break;
            }
            Status::Completed { sequence, outcome } => settle(inner, in_flight, outstanding, sequence, outcome_code(outcome)),
            Status::Rejected { sequence, error } => settle(inner, in_flight, outstanding, sequence, ffi_input::status(error)),
            Status::Coalesced { .. } => {}
        }
        shared.wake();
    }
    if inner.input_close || inner.state.resetting || !inner.focus || *outstanding >= IN_FLIGHT {
        return;
    }
    let Some(pending) = inner.pending.pop_front() else {
        return;
    };
    inner.text_bytes -= pending.text_len;
    let client = inner.input.as_ref().expect("input client");
    match pending
        .event
        .map_err(ffi_input::status)
        .and_then(|event| client.send(event).map_err(ffi_input::status))
    {
        Ok(sequence) => {
            in_flight[*outstanding] = (sequence, pending.action);
            *outstanding += 1;
        }
        Err(status) => {
            inner.input_close = true;
            inner.input_status(format_args!("Input send failed ({status})"));
        }
    }
}

fn outcome_code(outcome: input::Outcome) -> i32 {
    match outcome {
        input::Outcome::Executed => 0,
        input::Outcome::Rejected => 1,
        input::Outcome::Unsupported => 2,
        input::Outcome::Partial => 3,
        input::Outcome::Uncertain => 4,
    }
}

// A finished event: a partial or uncertain result, or a failed release,
// leaves the producer's state unknown, so control is given up.
fn settle(inner: &mut Inner, in_flight: &mut [(u64, u32); IN_FLIGHT], outstanding: &mut usize, sequence: u64, result: i32) {
    let Some(index) = in_flight[..*outstanding].iter().position(|(s, _)| *s == sequence) else {
        return;
    };
    let action = in_flight[index].1;
    if result == INPUT_PARTIAL || result == INPUT_UNCERTAIN || (result != INPUT_EXECUTED && action == INPUT_UP) {
        inner.input_close = true;
    }
    if result != INPUT_EXECUTED {
        inner.input_status(format_args!("Input rejected ({result})"));
    }
    *outstanding -= 1;
    in_flight[index] = in_flight[*outstanding];
}

#[cfg(test)]
pub(super) fn wait_ready_for_test(read: &mut dyn FnMut() -> u64, value: u64, request_changes: bool) -> JsStatus {
    let session = Session::detached();
    let incarnation = Incarnation::new(&session.shared, 0, false);
    if request_changes {
        session.shared.lock().request = 1;
    }
    incarnation.wait_ready(read, value, Duration::ZERO)
}

#[test]
fn progress_uses_every_admission_including_superseded_images() {
    let start = Instant::now();
    let ms = Duration::from_millis;
    let mut timer = FrameTimeout {
        since: start,
        allowance: ms(8000),
        interval: ms(1500),
    };
    // The first two images are replaced before a delayed viewer wakes.
    for arrival in [7999, 9400, 10800] {
        timer.admitted(start + ms(arrival));
    }
    assert_eq!(timer.remaining(start + ms(12100)), ms(200));
    timer.admitted(start + ms(12300));
    timer.admitted(start + ms(12301));
    assert!(timer.remaining(start + ms(12302)).is_zero());
    let mut missed = FrameTimeout {
        since: start,
        allowance: ms(8000),
        interval: ms(1500),
    };
    missed.admitted(start + ms(8001));
    assert!(missed.remaining(start + ms(8002)).is_zero());
}
