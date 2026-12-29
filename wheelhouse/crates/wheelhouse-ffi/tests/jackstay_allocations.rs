//! The Jackstay session's per-frame calls (AGENTS.md, "Allocation"): the
//! viewer's snapshot, present, focus and release, idle or taking a frame, and
//! a native media loop's per-frame hooks on its worker allocate nothing.
//! Counted by this test binary's global allocator, on the measuring thread.
//! Pixels are copied into `malloc` blocks the viewer frees with
//! `wh_js_pixels_free`; that copy is the producer's, on the worker, and is not
//! a Rust allocation.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ffi::{c_char, c_void},
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use jackstay::{
    acquisition::arena::{ArenaConfig, ArenaConsumer, ArenaProducer, FrameDescriptor},
    ffi::{FtStatus, FT_PIXEL_FORMAT_RGBA8_UNORM, FT_STATUS_OK, FT_STATUS_UNSUPPORTED},
    ffi_acquisition::{
        ft_acquired_frame_describe, ft_acquisition_acquire, FtAcquiredFrame, FtAcquisitionConsumer, FtAcquisitionRange, FT_ACQUIRE_NEXT,
    },
    ffi_local::FtLocalConnection,
};
use wheelhouse_ffi::jackstay::*;

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, size) }
    }
}

fn count() {
    let _ = COUNTING.try_with(|on| {
        if on.get() {
            let _ = COUNT.try_with(|n| n.set(n.get() + 1));
        }
    });
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations(f: impl FnOnce()) -> u64 {
    COUNT.with(|n| n.set(0));
    COUNTING.with(|on| on.set(true));
    f();
    COUNTING.with(|on| on.set(false));
    COUNT.with(Cell::get)
}

fn layout() -> WhJsLayout {
    WhJsLayout {
        endpoint: size_of::<WhJsEndpoint>(),
        gpu: size_of::<WhJsGpu>(),
        state: size_of::<WhJsState>(),
        frame: size_of::<WhJsFrame>(),
    }
}

fn zeroed<T>() -> T {
    // SAFETY: the facade's C structs are valid all-zero.
    unsafe { std::mem::zeroed() }
}

#[test]
fn viewer_calls_allocate_nothing_idle_or_taking_a_frame() {
    let mut session = wh_js_test_session();
    let pixel = [1_u8, 2, 3, 255];
    let mut state: Box<WhJsState> = Box::new(zeroed());
    let mut frame: WhJsFrame = zeroed();
    // SAFETY: a live session; borrowed buffers outlive each call.
    unsafe {
        assert!(wh_js_test_post(session, 1, 1, pixel.as_ptr(), 4, FT_PIXEL_FORMAT_RGBA8_UNORM, 0, 0));
        let idle = allocations(|| {
            wh_js_snapshot(session, &mut *state, ptr::null_mut(), 0);
            wh_js_snapshot(session, &mut *state, &mut frame, 1);
            wh_js_present(session, 640, 480, 2.0, true, true);
            wh_js_focus(session, true);
        });
        assert_eq!(idle, 0, "an idle frame allocated");
        assert!(frame.pixels.is_null(), "version 1 was filtered");
        assert!(state.frame_pending);
        let busy = allocations(|| wh_js_snapshot(session, &mut *state, &mut frame, 0));
        assert_eq!(busy, 0, "taking a frame allocated");
        assert!(!frame.pixels.is_null() && !state.frame_pending);
        assert_eq!(std::ffi::CStr::from_ptr(state.media_status.as_ptr().cast()).to_bytes(), b"");
        wh_js_pixels_free(frame.pixels);
        assert!(wh_js_destroy(&mut session));
    }
}

#[test]
fn ambient_observer_allocates_nothing_with_or_without_a_new_image() {
    let mut session = wh_js_test_session();
    let mut state: Box<WhJsState> = Box::new(zeroed());
    let mut frame: WhJsFrame = zeroed();
    let pixel = [10_u8, 24, 42, 255];
    // SAFETY: the session outlives its snapshots. Each delivered image is freed once.
    unsafe {
        (*session).require_frame_progress(Duration::from_secs(8), Duration::from_millis(1500));
        wh_js_present(session, 640, 360, 1., true, false);
        for previous in 0..100 {
            assert_eq!(
                allocations(|| {
                    assert!(wh_js_snapshot_remaining_us(session, &mut *state, &mut frame, previous) > 0);
                }),
                0,
                "idle at {previous}"
            );
            assert!(frame.pixels.is_null());
            assert!(wh_js_test_post(session, 1, 1, pixel.as_ptr(), 4, FT_PIXEL_FORMAT_RGBA8_UNORM, 0, 0));
            assert_eq!(
                allocations(|| {
                    let remaining = wh_js_snapshot_remaining_us(session, &mut *state, &mut frame, previous);
                    assert!((1..=1_500_000).contains(&remaining));
                }),
                0
            );
            assert_eq!(frame.version, previous + 1);
            assert!(!frame.pixels.is_null());
            wh_js_pixels_free(frame.pixels);
            frame = zeroed();
        }
        wh_js_present(session, 640, 360, 1., false, false);
        assert!(wh_js_destroy(&mut session));
    }
}

/// Per-frame hook allocations measured on the worker, and whether it ran.
static WORKER: Mutex<Option<[u64; 3]>> = Mutex::new(None);
static RAN: AtomicBool = AtomicBool::new(false);
static FIRST_VERSION: AtomicU64 = AtomicU64::new(0);

fn acquired(consumer: *mut FtAcquisitionConsumer, after: u64) -> (*mut FtAcquiredFrame, FrameDescriptor) {
    let mut frame = ptr::null_mut();
    let mut range = FtAcquisitionRange::default();
    let mut descriptor = FrameDescriptor::default();
    // SAFETY: a live consumer; disjoint outputs.
    unsafe {
        assert_eq!(ft_acquisition_acquire(consumer, FT_ACQUIRE_NEXT, after, &mut frame, &mut range), FT_STATUS_OK);
        assert_eq!(ft_acquired_frame_describe(frame, &mut descriptor), FT_STATUS_OK);
    }
    (frame, descriptor)
}

/// A native media loop: one incarnation that posts two frames and exchanges
/// affordances, counting what each per-frame hook allocates.
unsafe extern "C" fn native(
    run: *mut c_void,
    _link: *mut *mut FtLocalConnection,
    _gpu: WhJsGpu,
    _service: *const c_char,
    _token: *const c_char,
) -> FtStatus {
    if RAN.swap(true, Ordering::AcqRel) {
        return FT_STATUS_UNSUPPORTED;
    }
    let producer = Box::leak(Box::new(
        ArenaProducer::new(ArenaConfig {
            resource_capacity: 6,
            retained_history: 2,
            producer_reserve: 1,
            payload_capacity: 4,
            memory_budget: 1024 * 1024,
            max_incarnations: 2,
            drain_timeout: Duration::from_secs(5),
        })
        .unwrap(),
    ));
    let consumer = FtAcquisitionConsumer::into_raw(ArenaConsumer::from_grant(producer.attach(2).unwrap()).unwrap());
    for _ in 0..2 {
        producer
            .publish(
                FrameDescriptor { width: 1, height: 1, stride: 4, pixel_format: FT_PIXEL_FORMAT_RGBA8_UNORM, ..FrameDescriptor::default() },
                b"abcd",
            )
            .unwrap();
    }
    let (mut first, first_descriptor) = acquired(consumer, 0);
    let (mut second, second_descriptor) = acquired(consumer, first_descriptor.cursor);
    // SAFETY: `run` is live for this call; the frames are owned and move.
    unsafe {
        wh_js_run_setup(run, FT_STATUS_OK, 2, 0, c"import".as_ptr());
        let post = allocations(|| wh_js_run_post_frame(run, &mut first, &first_descriptor, ptr::null_mut(), ptr::null_mut()));
        let replace = allocations(|| wh_js_run_post_frame(run, &mut second, &second_descriptor, ptr::null_mut(), ptr::null_mut()));
        let poll = allocations(|| {
            assert!(!wh_js_run_stopping(run, true));
            wh_js_run_tick(run);
        });
        assert!(first.is_null() && second.is_null(), "posting moves the frame");
        *WORKER.lock().unwrap() = Some([post, replace, poll]);
        // Hold the incarnation until the viewer has taken the frame.
        let deadline = Instant::now() + Duration::from_secs(10);
        while FIRST_VERSION.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
    }
    FT_STATUS_OK
}

#[test]
fn native_loop_hooks_and_release_allocate_nothing() {
    let endpoint = WhJsEndpoint {
        media: c"service".as_ptr(),
        input: ptr::null(),
        handshake: false,
        kind: 2,
        session: ptr::null(),
        token: ptr::null(),
    };
    let gpu = WhJsGpu { adapter: 0, device: ptr::null_mut(), release_fence: ptr::null_mut() };
    // SAFETY: valid endpoint strings; no wake callback.
    let mut session = unsafe { wh_js_open(endpoint, gpu, Some(native), None, ptr::null_mut(), layout()) };
    assert!(!session.is_null());
    let mut state: Box<WhJsState> = Box::new(zeroed());
    let mut frame: WhJsFrame = zeroed();
    // SAFETY: a live session throughout.
    unsafe {
        wh_js_connect(session, false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while WORKER.lock().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the native loop never ran");
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(WORKER.lock().unwrap().unwrap(), [0, 0, 0], "post, replace, stopping and tick");
        let take = allocations(|| wh_js_snapshot(session, &mut *state, &mut frame, 0));
        assert_eq!(take, 0, "taking a native frame allocated");
        assert!(!frame.native.is_null() && state.connected);
        assert_eq!(frame.version, 2, "the second frame replaced the first");
        let release = allocations(|| wh_js_frame_release(session, &mut frame, 0));
        assert_eq!(release, 0, "releasing a native frame allocated");
        assert!(frame.native.is_null());
        FIRST_VERSION.store(frame.version, Ordering::Release);
        wh_js_stop(session);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !wh_js_destroy(&mut session) {
            assert!(Instant::now() < deadline, "the session never stopped");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn expired_candidate_cannot_transfer_pixels_even_after_another_post() {
    let mut session = wh_js_test_session();
    let mut state: Box<WhJsState> = Box::new(zeroed());
    let mut frame: WhJsFrame = zeroed();
    let pixel = [1_u8, 2, 3, 255];
    // SAFETY: a detached session owns all pending pixels until destruction.
    unsafe {
        assert_eq!(wh_js_snapshot_remaining_us(session, &mut *state, &mut frame, 0), u64::MAX);
        (*session).require_frame_progress(Duration::ZERO, Duration::from_millis(1500));
        for cursor in 1..=2 {
            assert!(wh_js_test_post(session, 1, 1, pixel.as_ptr(), 4, FT_PIXEL_FORMAT_RGBA8_UNORM, u64::MAX, cursor));
            assert_eq!(wh_js_snapshot_remaining_us(session, &mut *state, &mut frame, 0), 0);
            assert!(frame.pixels.is_null() && frame.native.is_null());
            assert_eq!(frame.version, 0);
        }
        assert!(wh_js_destroy(&mut session));
    }
}
