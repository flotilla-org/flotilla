//! `wh_js_*`: the native client's C facade over Jackstay's consumer session.
//! Its C declarations are `native/src/jackstay/wheelhouse_jackstay.h`,
//! written by hand because they name Jackstay's C types. Design:
//! jackstay/docs/design/consumer-session.md.

use std::{
    ffi::{c_char, c_void, CStr, CString},
    ptr,
    time::Duration,
};

use jackstay::{
    acquisition::arena::FrameDescriptor,
    consumer::{
        Attach, AttachError, Config, CpuLimits, Incarnation, Link, NativeMedia, Path, Pixels, Publication, Route, Session, State, Taken,
        Text,
    },
    ffi::{JsStatus, JS_STATUS_ERROR, JS_STATUS_INVALID_ARGUMENT, JS_STATUS_TIMEOUT, JS_STATUS_UNTRUSTED_PEER},
    ffi_acquisition::{JsAcquiredFrame, JsAcquisitionReleaseTimeline},
    ffi_input::{JsInputConfig, JsInputEvent},
    ffi_local::{js_local_connection_destroy, JsLocalConnection},
    frame::{FrameInfo, PixelFormat},
    local::Stream,
};
use porthole_protocol::capture_sessions::{exchange_native_attach, NativeAttachError, WindowsNativePublication};

/// `WH_JS_Media`: what an address publishes.
const MEDIA_CPU: u32 = 0;
const MEDIA_D3D11: u32 = 1;
const MEDIA_MACOS: u32 = 2;
const MEDIA_PORTHOLE: u32 = 3;
const MEDIA_AMBIENT_METAL: u32 = 6;
const MEDIA_AMBIENT_LEASED: u32 = 7;
/// `WH_JS_URL_MAX`: a LOAD url's bound.
const URL_MAX: usize = 65536;

#[repr(C)]
pub struct WhJsEndpoint {
    pub media: *const c_char,
    pub input: *const c_char,
    pub handshake: bool,
    pub kind: u32,
    pub session: *const c_char,
    pub token: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WhJsGpu {
    pub adapter: u64,
    pub device: *mut c_void,
    pub release_fence: *mut c_void,
}

#[repr(C)]
pub struct WhJsState {
    pub connected: bool,
    pub connecting: bool,
    pub control: bool,
    pub resetting: bool,
    pub stopped: bool,
    pub cleanup_confirmed: bool,
    pub input: JsInputConfig,
    pub media_status: [u8; 128],
    pub input_status: [u8; 128],
    pub path_status: [u8; 256],
    pub path: u32,
    pub producer_adapter: u64,
    pub frame_version: u64,
    pub input_epoch: u64,
    pub pointer_epoch: u64,
    pub width: u32,
    pub height: u32,
    pub frame_pending: bool,
    pub affordances: bool,
    pub ready: bool,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub navigation_capabilities: u32,
    pub window_title: [u8; 256],
    pub page_title: [u8; 256],
    pub url: [u8; 2048],
    pub affordance_version: u64,
}

#[repr(C)]
pub struct WhJsFrame {
    pub pixels: *mut u8,
    pub width: u32,
    pub height: u32,
    pub version: u64,
    pub timestamp_ns: u64,
    pub cursor: u64,
    pub native: *mut JsAcquiredFrame,
    pub texture: *mut c_void,
    pub readiness: *mut c_void,
    pub incarnation: u64,
    pub pool_id: u64,
    pub fence_id: u64,
    pub fence_value: u64,
    pub slot_id: u32,
    pub pixel_format: u32,
}

/// The C side's sizes of the shared structs, checked once at creation so a
/// header and this file cannot drift apart unnoticed.
#[repr(C)]
pub struct WhJsLayout {
    pub endpoint: usize,
    pub gpu: usize,
    pub state: usize,
    pub frame: usize,
}

impl WhJsLayout {
    fn matches(&self) -> bool {
        self.endpoint == size_of::<WhJsEndpoint>()
            && self.gpu == size_of::<WhJsGpu>()
            && self.state == size_of::<WhJsState>()
            && self.frame == size_of::<WhJsFrame>()
    }
}

/// One incarnation, as a native media loop in C sees it.
pub struct WhJsRun<'a, 'b>(&'a mut Incarnation<'b>);

/// The platform's native media loop (D3D11 or macOS), in C. It owns `*link`
/// when non-null and nulls it when a setup call consumes it.
pub type WhJsNativeRun = unsafe extern "C" fn(
    run: *mut c_void,
    link: *mut *mut JsLocalConnection,
    gpu: WhJsGpu,
    service: *const c_char,
    token: *const c_char,
) -> JsStatus;

struct CNative {
    live: bool,
    run: WhJsNativeRun,
    gpu: WhJsGpu,
    service: CString,
    token: CString,
}

// SAFETY: the GPU objects are borrowed device handles the caller keeps alive
// until the session is destroyed and uses from any thread (WH_JS_Gpu).
unsafe impl Send for CNative {}
// SAFETY: as above; nothing here is mutated after creation.
unsafe impl Sync for CNative {}

impl NativeMedia for CNative {
    fn run(&self, incarnation: &mut Incarnation<'_>, link: Option<Link>) -> JsStatus {
        if self.live && !incarnation.require_live_presentation() {
            return JS_STATUS_ERROR;
        }
        let mut link = match link.map(Link::into_ffi) {
            None => ptr::null_mut(),
            Some(Some(link)) => link,
            Some(None) => return JS_STATUS_INVALID_ARGUMENT,
        };
        let mut run = WhJsRun(incarnation);
        // SAFETY: the run and link outlive the call; the strings are owned.
        let status = unsafe { (self.run)((&raw mut run).cast(), &mut link, self.gpu, self.service.as_ptr(), self.token.as_ptr()) };
        // SAFETY: still owned when no setup call consumed it.
        unsafe { js_local_connection_destroy(&mut link) };
        status
    }
}

struct CWake {
    wake: unsafe extern "C" fn(*mut c_void),
    context: *mut c_void,
}

impl CWake {
    fn call(&self) {
        // SAFETY: the C caller's callback and context, valid while installed.
        unsafe { (self.wake)(self.context) }
    }
}

// SAFETY: the C caller's wake callback is thread-safe by contract.
unsafe impl Send for CWake {}
// SAFETY: as above.
unsafe impl Sync for CWake {}

/// Porthole's Windows native capture attach: present the session's token,
/// then select the video track of the publication the reply names.
struct PortholeAttach {
    session: String,
    token: String,
}

impl Attach for PortholeAttach {
    fn open(&mut self, stream: &mut Stream) -> Result<Publication, AttachError> {
        match exchange_native_attach(stream, &self.session, &self.token) {
            Ok((WindowsNativePublication::D3d11, _)) => Ok(Publication::Native),
            Ok((WindowsNativePublication::Cpu, _)) => Ok(Publication::Cpu),
            Err(NativeAttachError::Io(error)) => {
                let status = if matches!(error.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) {
                    JS_STATUS_TIMEOUT
                } else {
                    JS_STATUS_ERROR
                };
                Err(AttachError { status, reason: format!("Porthole attach failed ({status})") })
            }
            Err(NativeAttachError::Rejected(message)) => {
                Err(AttachError { status: JS_STATUS_UNTRUSTED_PEER, reason: format!("Porthole refused: {message}") })
            }
            Err(NativeAttachError::Protocol(_)) => {
                Err(AttachError { status: JS_STATUS_UNTRUSTED_PEER, reason: "Porthole refused: unrecognised reply".to_owned() })
            }
        }
    }
}

/// # Safety
/// `text` is null or a NUL-terminated string.
unsafe fn owned(text: *const c_char) -> Option<String> {
    if text.is_null() {
        return Some(String::new());
    }
    // SAFETY: the caller's guarantee.
    unsafe { CStr::from_ptr(text) }.to_str().ok().map(str::to_owned)
}

fn copy_text<const N: usize>(out: &mut [u8; N], text: &Text<N>) {
    out.copy_from_slice(text.as_c_bytes());
}

fn write_state(out: &mut WhJsState, state: &State) {
    out.connected = state.connected;
    out.connecting = state.connecting;
    out.control = state.control;
    out.resetting = state.resetting;
    out.stopped = state.stopped;
    out.cleanup_confirmed = state.cleanup_confirmed;
    out.input = state.input;
    copy_text(&mut out.media_status, &state.media_status);
    copy_text(&mut out.input_status, &state.input_status);
    copy_text(&mut out.path_status, &state.path_status);
    out.path = state.path as u32;
    out.producer_adapter = state.producer_adapter;
    out.frame_version = state.frame_version;
    out.input_epoch = state.input_epoch;
    out.pointer_epoch = state.pointer_epoch;
    out.width = state.width;
    out.height = state.height;
    out.frame_pending = state.frame_pending;
    out.affordances = state.affordances;
    out.ready = state.ready;
    out.loading = state.loading;
    out.can_go_back = state.can_go_back;
    out.can_go_forward = state.can_go_forward;
    out.navigation_capabilities = state.navigation_capabilities;
    copy_text(&mut out.window_title, &state.window_title);
    copy_text(&mut out.page_title, &state.page_title);
    copy_text(&mut out.url, &state.url);
    out.affordance_version = state.affordance_version;
}

/// A CPU image as the session describes it, from a C loop's arguments.
fn image(width: u32, height: u32, pixel_format: u32, source_time_ns: u64) -> FrameInfo {
    FrameInfo { width, height, pixel_format: PixelFormat::from_u32(pixel_format), source_time_ns, ..FrameInfo::default() }
}

fn write_frame(out: &mut WhJsFrame, taken: Taken) {
    // SAFETY: an all-zero WhJsFrame is valid: null pointers and zeros.
    *out = unsafe { std::mem::zeroed() };
    match taken {
        Taken::None => {}
        Taken::Cpu(frame) => {
            out.width = frame.info.width;
            out.height = frame.info.height;
            out.version = frame.version;
            out.pixel_format = frame.info.pixel_format as u32;
            out.timestamp_ns = frame.info.source_time_ns;
            out.cursor = frame.cursor;
            out.pixels = frame.pixels.into_raw();
        }
        Taken::Native(frame) => {
            // The slot and fence are the transport's, for the C viewer's caches.
            let d = frame.frame.descriptor().copied().unwrap_or_default();
            out.width = frame.info.width;
            out.height = frame.info.height;
            out.version = frame.version;
            out.timestamp_ns = frame.info.source_time_ns;
            out.cursor = d.cursor;
            out.texture = frame.texture;
            out.readiness = frame.readiness;
            out.incarnation = frame.incarnation;
            out.pool_id = d.pool_id;
            out.slot_id = d.slot_id;
            out.fence_id = d.fence_id;
            out.fence_value = d.fence_value;
            out.pixel_format = frame.info.pixel_format as u32;
            out.native = Box::into_raw(frame.frame);
        }
    }
}

/// Start a session; null when the layout or endpoint is invalid. Called by
/// `wh_js_create` with this platform's native media loop.
///
/// # Safety
/// The endpoint's strings are null or NUL-terminated; `wake` is thread-safe.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_open(
    endpoint: WhJsEndpoint,
    gpu: WhJsGpu,
    native: Option<WhJsNativeRun>,
    wake: Option<unsafe extern "C" fn(*mut c_void)>,
    context: *mut c_void,
    layout: WhJsLayout,
) -> *mut Session {
    if !layout.matches() || endpoint.media.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: the caller's guarantee for the endpoint strings.
    let (Some(media), Some(input), Some(session), Some(token)) =
        (unsafe { (owned(endpoint.media), owned(endpoint.input), owned(endpoint.session), owned(endpoint.token)) })
    else {
        return ptr::null_mut();
    };
    let route = match endpoint.kind {
        MEDIA_CPU | MEDIA_AMBIENT_LEASED => Route::Link { publication: Publication::Cpu, handshake: endpoint.handshake },
        MEDIA_D3D11 => Route::Link { publication: Publication::Native, handshake: false },
        MEDIA_MACOS | MEDIA_AMBIENT_METAL => Route::Service,
        MEDIA_PORTHOLE if !session.is_empty() && !token.is_empty() => {
            Route::Attach(Box::new(PortholeAttach { session, token: token.clone() }))
        }
        _ => return ptr::null_mut(),
    };
    let (Ok(service), Ok(token)) = (CString::new(media.clone()), CString::new(token)) else {
        return ptr::null_mut();
    };
    let live = endpoint.kind == MEDIA_AMBIENT_METAL;
    let native = native.map(|run| Box::new(CNative { live, run, gpu, service, token }) as Box<dyn NativeMedia>);
    let wake = wake.map(|wake| {
        let wake = CWake { wake, context };
        Box::new(move || wake.call()) as Box<dyn Fn() + Send + Sync>
    });
    let config = Config { media, input, route, native, wake };
    let limits = (endpoint.kind == MEDIA_AMBIENT_LEASED).then_some(CpuLimits {
        max_arena_bytes: 16 * 1024 * 1024,
        max_width: 640,
        max_height: 360,
        min_interval: Duration::from_nanos(1_000_000_000_u64.div_ceil(12)),
    });
    Session::start_with_cpu_limits(config, limits).map_or(ptr::null_mut(), |session| {
        if matches!(endpoint.kind, MEDIA_AMBIENT_LEASED | MEDIA_AMBIENT_METAL) {
            session.stop_on_disconnect();
            session.require_frame_progress(Duration::from_secs(8), Duration::from_millis(1500));
        }
        Box::into_raw(Box::new(session))
    })
}

/// # Safety
/// `session` is a live session from this library.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_connect(session: *mut Session, request_control: bool) {
    // SAFETY: the caller's guarantee.
    unsafe { &*session }.connect(request_control);
}

/// # Safety
/// `session` is a live session from this library.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_focus(session: *mut Session, focused: bool) {
    // SAFETY: the caller's guarantee.
    unsafe { &*session }.focus(focused);
}

/// # Safety
/// `session` is a live session from this library.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_present(session: *mut Session, width: u32, height: u32, scale: f64, visible: bool, focused: bool) {
    // SAFETY: the caller's guarantee.
    unsafe { &*session }.present(width, height, scale, visible, focused);
}

/// # Safety
/// `session` is live; `url` is null or NUL-terminated within `URL_MAX` bytes
/// or readable that far.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_navigate(session: *mut Session, verb: u32, url: *const c_char) -> bool {
    let url = if url.is_null() {
        None
    } else {
        // Bounded like strnlen: a longer address is refused, not read past.
        // SAFETY: readable up to its NUL or URL_MAX bytes, whichever is first.
        let length = (0..URL_MAX).find(|&i| unsafe { *url.add(i) } == 0);
        let Some(length) = length else {
            return false;
        };
        // SAFETY: `length` bytes before the NUL were just read.
        match std::str::from_utf8(unsafe { std::slice::from_raw_parts(url.cast::<u8>(), length) }) {
            Ok(url) => Some(url),
            Err(_) => return false,
        }
    };
    // SAFETY: the caller's guarantee.
    unsafe { &*session }.navigate(verb, url)
}

/// # Safety
/// `session` is live; `event` is a live event whose text is readable for
/// `text_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_send(session: *mut Session, event: *const JsInputEvent) -> bool {
    // SAFETY: the caller's guarantee.
    unsafe { (*session).send(&*event) }
}

/// Take the newest frame once (`frame` non-null) and read the state. Never
/// allocates.
///
/// # Safety
/// `session` is live; `state` is writable; `frame` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_snapshot(session: *mut Session, state: *mut WhJsState, frame: *mut WhJsFrame, after: u64) {
    // SAFETY: identical pointer contract.
    unsafe { wh_js_snapshot_remaining_us(session, state, frame, after) };
}

/// Like `wh_js_snapshot`, returning the remaining frame allowance rounded
/// up to microseconds, or UINT64_MAX for a session with no timeout.
///
/// # Safety
/// `session` is live; `state` is writable; `frame` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_snapshot_remaining_us(
    session: *mut Session,
    state: *mut WhJsState,
    frame: *mut WhJsFrame,
    after: u64,
) -> u64 {
    let mut read = State::default();
    // SAFETY: the caller's guarantee.
    let (session, out, frame) = unsafe { (&*session, &mut *state, frame.as_mut()) };
    let (taken, remaining) = session.snapshot_with_timeout(&mut read, frame.is_some(), after);
    write_state(out, &read);
    if let Some(frame) = frame {
        write_frame(frame, taken);
    }
    remaining.map_or(u64::MAX, |left| left.as_nanos().div_ceil(1000).min(u64::MAX as u128) as u64)
}

/// Free a taken CPU frame's pixels.
///
/// # Safety
/// `pixels` came from `wh_js_snapshot` and is not used again; null is ignored.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_pixels_free(pixels: *mut u8) {
    // SAFETY: the caller's guarantee.
    unsafe { Pixels::free_raw(pixels) };
}

/// # Safety
/// `session` is live; `frame` is writable and holds a frame this session gave.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_frame_release(session: *mut Session, frame: *mut WhJsFrame, release_value: u64) {
    // SAFETY: the caller's guarantee.
    let (session, frame) = unsafe { (&*session, &mut *frame) };
    if frame.native.is_null() {
        return;
    }
    // SAFETY: this library boxed it in wh_js_snapshot; ownership returns once.
    let native = unsafe { Box::from_raw(std::mem::replace(&mut frame.native, ptr::null_mut())) };
    session.release(native, frame.incarnation, release_value);
}

/// # Safety
/// `session` is live; `reason` is NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_refuse_import(session: *mut Session, reason: *const c_char) {
    // SAFETY: the caller's guarantee.
    let reason = unsafe { CStr::from_ptr(reason) }.to_string_lossy();
    // SAFETY: the caller's guarantee.
    unsafe { &*session }.refuse_import(&reason);
}

/// # Safety
/// `session` is a live session from this library.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_stop(session: *mut Session) {
    // SAFETY: the caller's guarantee.
    unsafe { &*session }.stop();
}

/// Free the session once both workers finish; never blocks.
///
/// # Safety
/// `owner` is writable and holds null or a live session from this library.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_destroy(owner: *mut *mut Session) -> bool {
    // SAFETY: the caller's guarantee.
    let owner = unsafe { &mut *owner };
    if owner.is_null() {
        return true;
    }
    // SAFETY: live and exclusively the caller's.
    if !unsafe { &mut **owner }.try_finish() {
        return false;
    }
    // SAFETY: this library boxed it; ownership returns once.
    drop(unsafe { Box::from_raw(std::mem::replace(owner, ptr::null_mut())) });
    true
}

/// A session with no producer, for the viewer's own diagnostics: frames come
/// only from `wh_js_test_post`.
#[unsafe(no_mangle)]
pub extern "C" fn wh_js_test_session() -> *mut Session {
    Box::into_raw(Box::new(Session::detached()))
}

/// Post pixels as a producer would.
///
/// # Safety
/// `session` is live; `bytes` holds `height` rows of `stride` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_test_post(
    session: *mut Session,
    width: u32,
    height: u32,
    bytes: *const u8,
    stride: usize,
    pixel_format: u32,
    timestamp_ns: u64,
    cursor: u64,
) -> bool {
    // SAFETY: the caller's guarantee.
    let (session, bytes) = unsafe { (&*session, rows(bytes, width, height, stride)) };
    session.post_pixels(&image(width, height, pixel_format, timestamp_ns), bytes, stride, cursor)
}

/// Report a producer's navigation affordances.
///
/// # Safety
/// `session` is live; `url` is NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_test_report(session: *mut Session, navigation_capabilities: u32, url: *const c_char) {
    // SAFETY: the caller's guarantee.
    let url = unsafe { CStr::from_ptr(url) }.to_string_lossy();
    // SAFETY: the caller's guarantee.
    unsafe { &*session }.report_affordances(navigation_capabilities, &url);
}

/// The navigation verb waiting to be sent (0: none), and its url.
///
/// # Safety
/// `session` is live; `url` is writable for `size` bytes, `size` > 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_test_pending(session: *mut Session, url: *mut c_char, size: usize) -> u32 {
    let mut pending = String::new();
    // SAFETY: the caller's guarantee.
    let verb = unsafe { &*session }.pending_navigation(&mut pending);
    let length = pending.len().min(size - 1);
    // SAFETY: `url` holds `size` bytes.
    unsafe {
        ptr::copy_nonoverlapping(pending.as_ptr(), url.cast::<u8>(), length);
        *url.add(length) = 0;
    }
    verb
}

/// # Safety
/// `bytes` holds `height` rows of `stride` bytes, the last at least a row.
unsafe fn rows<'a>(bytes: *const u8, width: u32, height: u32, stride: usize) -> &'a [u8] {
    if bytes.is_null() || height == 0 {
        return &[];
    }
    let length = (height as usize - 1) * stride + width as usize * 4;
    // SAFETY: the caller's guarantee.
    unsafe { std::slice::from_raw_parts(bytes, length) }
}

/// # Safety
/// `run` is the pointer a native media loop was given, during that call.
unsafe fn run<'a>(run: *mut c_void) -> &'a mut Incarnation<'a> {
    // SAFETY: the caller's guarantee; CNative::run passed a live WhJsRun.
    unsafe { &mut *(*run.cast::<WhJsRun<'a, 'a>>()).0 }
}

/// Whether the loop should end; `import` also ends it once imports were refused.
///
/// # Safety
/// `r` is the run a native media loop was given, during that call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_stopping(r: *mut c_void, import: bool) -> bool {
    // SAFETY: the caller's guarantee.
    unsafe { run(r) }.stopping(import)
}

/// Whether the viewer refused imported frames from this producer.
///
/// # Safety
/// `r` is the run a native media loop was given, during that call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_import_refused(r: *mut c_void) -> bool {
    // SAFETY: the caller's guarantee.
    unsafe { run(r) }.import_refused()
}

/// # Safety
/// `r` is live; `bytes` holds `height` rows of `stride` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_post_pixels(
    r: *mut c_void,
    width: u32,
    height: u32,
    bytes: *const u8,
    stride: usize,
    pixel_format: u32,
    timestamp_ns: u64,
    cursor: u64,
) -> bool {
    // SAFETY: the caller's guarantee.
    let (incarnation, bytes) = unsafe { (run(r), rows(bytes, width, height, stride)) };
    incarnation.post_pixels(&image(width, height, pixel_format, timestamp_ns), bytes, stride, cursor)
}

/// Hand a held frame to the viewer; `*frame` moves and is nulled.
///
/// # Safety
/// `r` is live; `*frame` is an owned frame; `d` describes it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_post_frame(
    r: *mut c_void,
    frame: *mut *mut JsAcquiredFrame,
    d: *const FrameDescriptor,
    texture: *mut c_void,
    readiness: *mut c_void,
) {
    // SAFETY: the caller's guarantee; Jackstay boxed the frame.
    let (incarnation, frame, d) = unsafe { (run(r), Box::from_raw(std::mem::replace(&mut *frame, ptr::null_mut())), &*d) };
    incarnation.post_native(frame, d, texture, readiness);
}

/// Keep this incarnation's release timeline; `*timeline` moves and is nulled.
///
/// # Safety
/// `r` is live; `*timeline` is an owned timeline.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_timeline(r: *mut c_void, timeline: *mut *mut JsAcquisitionReleaseTimeline) {
    // SAFETY: the caller's guarantee; Jackstay boxed the timeline.
    let (incarnation, timeline) = unsafe { (run(r), Box::from_raw(std::mem::replace(&mut *timeline, ptr::null_mut()))) };
    incarnation.register_timeline(timeline);
}

/// Install how the viewer cancels the loop's blocking calls; null removes
/// it, which the loop does before destroying what `context` names.
///
/// # Safety
/// `r` is live; `cancel(context)` is safe from any thread until removed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_cancel(r: *mut c_void, cancel: Option<unsafe extern "C" fn(*mut c_void)>, context: *mut c_void) {
    let cancel = cancel.map(|cancel| {
        let wake = CWake { wake: cancel, context };
        Box::new(move || wake.call()) as Box<dyn Fn() + Send>
    });
    // SAFETY: the caller's guarantee.
    unsafe { run(r) }.set_cancel(cancel);
}

/// Report setup. `path_status` null leaves the path status as it is.
///
/// # Safety
/// `r` is live; `path_status` is null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_setup(r: *mut c_void, result: JsStatus, path: u32, producer_adapter: u64, path_status: *const c_char) {
    let path = match path {
        1 => Path::Cpu,
        2 => Path::Import,
        3 => Path::Readback,
        _ => Path::None,
    };
    // SAFETY: the caller's guarantee.
    let status = (!path_status.is_null()).then(|| unsafe { CStr::from_ptr(path_status) }.to_string_lossy());
    // SAFETY: the caller's guarantee.
    unsafe { run(r) }.setup(result, path, Some(producer_adapter), status.as_deref());
}

/// # Safety
/// `r` is live; `status` is NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_path_status(r: *mut c_void, status: *const c_char) {
    // SAFETY: the caller's guarantee.
    let status = unsafe { CStr::from_ptr(status) }.to_string_lossy();
    // SAFETY: the caller's guarantee.
    unsafe { run(r) }.set_path_status(format_args!("{status}"));
}

/// This connection cannot import: the next one reads frames back.
///
/// # Safety
/// `r` is live; `status` is NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_refuse_import(r: *mut c_void, status: *const c_char) {
    // SAFETY: the caller's guarantee.
    let status = unsafe { CStr::from_ptr(status) }.to_string_lossy();
    // SAFETY: the caller's guarantee.
    unsafe { run(r) }.refuse_import(format_args!("{status}"));
}

/// Wait until `read(context)` reaches `value`: OK, TIMEOUT, or CLOSED when
/// the loop should end first.
///
/// # Safety
/// `r` is live; `read(context)` is callable on this thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_wait_ready(
    r: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void) -> u64,
    context: *mut c_void,
    value: u64,
    timeout_us: u64,
) -> JsStatus {
    // SAFETY: the caller's guarantee.
    let mut read = || unsafe { read(context) };
    // SAFETY: the caller's guarantee.
    unsafe { run(r) }.wait_ready(&mut read, value, Duration::from_micros(timeout_us))
}

/// Exchange affordances: read the producer's, send the viewer's.
///
/// # Safety
/// `r` is the run a native media loop was given, during that call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wh_js_run_tick(r: *mut c_void) {
    // SAFETY: the caller's guarantee.
    unsafe { run(r) }.tick();
}
