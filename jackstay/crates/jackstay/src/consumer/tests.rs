use super::{
    Attach, AttachError, Publication, Route, Session, State, Taken,
    session::{reconnects_for_control, wait_ready_for_test},
};
use crate::ffi::{JS_STATUS_CLOSED, JS_STATUS_OK, JS_STATUS_TIMEOUT};
use crate::frame::{FrameInfo, PixelFormat};
use crate::local::Stream;

fn info(width: u32, height: u32, pixel_format: PixelFormat, source_time_ns: u64) -> FrameInfo {
    FrameInfo {
        width,
        height,
        pixel_format,
        source_time_ns,
        ..FrameInfo::default()
    }
}

fn cpu(taken: Taken) -> Option<super::CpuFrame> {
    match taken {
        Taken::Cpu(frame) => Some(frame),
        _ => None,
    }
}

// The worker/viewer mailbox seam, without a producer.
#[test]
fn the_mailbox_keeps_format_and_stride_moves_ownership_and_filters_by_version() {
    let session = Session::detached();
    let mut padded = [1, 2, 3, 255, 0, 0, 0, 0, 4, 5, 6, 255, 0, 0, 0, 0];
    assert!(session.post_pixels(&info(1, 2, PixelFormat::Bgra8Unorm, 123), &padded, 8, 7));
    let mut state = State::default();
    let first = cpu(session.snapshot(&mut state, true, 0)).expect("first frame");
    assert_eq!(first.info.pixel_format, PixelFormat::Bgra8Unorm);
    assert_eq!((first.info.source_time_ns, first.cursor), (123, 7));
    assert_eq!((first.info.width, first.info.height, first.version), (1, 2, 1));
    assert_eq!(first.pixels.as_slice(), &[1, 2, 3, 255, 4, 5, 6, 255]);
    assert!(!state.frame_pending);
    assert!(
        cpu(session.snapshot(&mut state, true, 0)).is_none(),
        "the same image cannot be taken twice"
    );
    padded[0] = 9;
    assert!(session.post_pixels(&info(1, 2, PixelFormat::Rgba8Unorm, 456), &padded, 8, 8));
    assert!(
        cpu(session.snapshot(&mut state, true, 2)).is_none(),
        "filtering leaves the pending image owned"
    );
    assert!(state.frame_pending);
    let second = cpu(session.snapshot(&mut state, true, 1)).expect("second frame");
    assert_eq!((second.version, second.info.pixel_format), (2, PixelFormat::Rgba8Unorm));
    assert_eq!((first.pixels.as_slice()[0], second.pixels.as_slice()[0]), (1, 9));
    assert_eq!((second.info.source_time_ns, second.cursor), (456, 8));
    assert!(state.stopped, "a detached session has no workers to wait for");
}

#[test]
fn the_mailbox_refuses_images_that_do_not_fit() {
    let session = Session::detached();
    let row = [0_u8; 8];
    assert!(
        !session.post_pixels(&info(2, 2, PixelFormat::Rgba8Unorm, 0), &row, 8, 0),
        "short buffer"
    );
    assert!(
        !session.post_pixels(&info(2, 1, PixelFormat::Rgba8Unorm, 0), &row, 4, 0),
        "stride below a row"
    );
    assert!(
        !session.post_pixels(&info(2, 1, PixelFormat::Unknown, 0), &row, 8, 0),
        "unknown format"
    );
    assert!(
        !session.post_pixels(&info(0, 1, PixelFormat::Rgba8Unorm, 0), &row, 8, 0),
        "empty image"
    );
    let mut state = State::default();
    assert!(matches!(session.snapshot(&mut state, true, 0), Taken::None));
    assert_eq!(state.frame_version, 0);
}

// A completed copy, a stalled copy that is skipped, and cancellation.
#[test]
fn readiness_waits_distinguish_ready_timeout_and_cancellation() {
    let mut value = || 7;
    assert_eq!(wait_ready_for_test(&mut value, 7, false), JS_STATUS_OK);
    assert_eq!(wait_ready_for_test(&mut value, 8, false), JS_STATUS_TIMEOUT);
    assert_eq!(wait_ready_for_test(&mut value, 8, true), JS_STATUS_CLOSED);
}

#[test]
fn navigation_needs_an_advertised_verb_and_a_bounded_url() {
    let session = Session::detached();
    assert!(!session.navigate(5, Some("https://example.test/")), "no affordances yet");
    session.report_affordances(1 << 4, "https://example.test/current");
    assert!(!session.navigate(1, None), "back is not advertised");
    assert!(!session.navigate(5, Some("")));
    assert!(!session.navigate(5, None));
    assert!(!session.navigate(99, None));
    assert!(!session.navigate(5, Some(&"a".repeat(70_000))));
    assert!(session.navigate(5, Some("https://example.test/next")));
    let mut url = String::new();
    assert_eq!(session.pending_navigation(&mut url), 5);
    assert_eq!(url, "https://example.test/next");
}

struct NoAttach;

impl Attach for NoAttach {
    fn open(&mut self, _: &mut Stream) -> Result<Publication, AttachError> {
        unreachable!("never connected")
    }
}

// Asking for control while connected reconnects only where the media link
// offers input; elsewhere it would just drop a live stream.
#[test]
fn only_a_handshake_link_reconnects_for_control() {
    let link = |handshake| Route::Link {
        publication: Publication::Cpu,
        handshake,
    };
    assert!(reconnects_for_control(&link(true)));
    assert!(!reconnects_for_control(&link(false)));
    assert!(!reconnects_for_control(&Route::Attach(Box::new(NoAttach))));
    assert!(!reconnects_for_control(&Route::Service));
}

mod demand {
    use std::{ptr, sync::mpsc, thread, time::Duration};

    use super::*;
    use crate::{
        acquisition::arena::{ArenaConfig, ArenaConsumer, ArenaProducer, FrameDescriptor},
        affordances::{Event, Snapshot},
        consumer::{Config, Incarnation, Link, NativeMedia, Path},
        ffi::{JS_PIXEL_FORMAT_RGBA8_UNORM, JS_STATUS_ERROR, JsStatus},
        ffi_acquisition::{JS_ACQUIRE_LATEST, JsAcquisitionConsumer, js_acquired_frame_describe, js_acquisition_acquire},
        handshake::{self, Direction, Kind, Offer, Track},
        local::{Endpoint, Listener, Scope, Transport},
        model::ClockDomain,
    };

    const TIMEOUT: Duration = Duration::from_secs(10);

    #[test]
    fn bounded_cpu_session_conflates_frames_and_stop_interrupts_the_copy_deadline() {
        use crate::{acquisition::socket::serve_cpu, consumer::CpuLimits};
        use std::sync::{Arc, Mutex};

        let name = format!("limited-{}", std::process::id());
        let endpoint = Endpoint::new(Scope::User, &name, Transport::LocalStream).unwrap();
        let listener = Listener::bind(&endpoint).unwrap();
        let producer = Arc::new(Mutex::new(
            ArenaProducer::new(ArenaConfig {
                resource_capacity: 6,
                retained_history: 2,
                producer_reserve: 1,
                payload_capacity: 4,
                memory_budget: 1024 * 1024,
                max_incarnations: 1,
                drain_timeout: TIMEOUT,
            })
            .unwrap(),
        ));
        let publish = |shade| {
            let descriptor = FrameDescriptor {
                width: 1,
                height: 1,
                stride: 4,
                pixel_format: JS_PIXEL_FORMAT_RGBA8_UNORM,
                ..Default::default()
            };
            producer.lock().unwrap().publish(descriptor, &[shade; 4]).unwrap();
        };
        let publisher = producer.clone();
        let (done, closed) = mpsc::channel();
        let server = thread::spawn(move || {
            let stream = listener.accept().unwrap().into_stream();
            let _ = serve_cpu(stream, publisher);
            done.send(()).unwrap();
        });
        let (tx, wakes) = mpsc::channel();
        let session = Session::start_with_cpu_limits(
            Config {
                media: name,
                input: String::new(),
                native: None,
                route: Route::Link {
                    publication: Publication::Cpu,
                    handshake: false,
                },
                wake: Some(Box::new(move || {
                    let _ = tx.send(());
                })),
            },
            Some(CpuLimits {
                max_arena_bytes: 256 * 1024,
                max_width: 1,
                max_height: 1,
                min_interval: Duration::from_secs(60),
            }),
        )
        .unwrap();
        publish(1);
        session.connect(false);
        let mut state = State::default();
        loop {
            wakes.recv_timeout(TIMEOUT).unwrap();
            if let Some(frame) = cpu(session.snapshot(&mut state, true, 0)) {
                assert_eq!(frame.pixels.as_slice(), &[1; 4]);
                break;
            }
        }
        publish(2);
        publish(3);
        while wakes.recv_timeout(Duration::from_millis(30)).is_ok() {
            assert!(cpu(session.snapshot(&mut state, true, 0)).is_none());
        }
        session.stop();
        closed.recv_timeout(TIMEOUT).unwrap();
        server.join().unwrap();
    }

    // Exercise the native mailbox with real arena leases but no graphics device.
    // A single holding credit means the stale lease must drop before the next acquisition.
    fn publish(run: &Incarnation<'_>, timestamps: &[u64], mut before_post: impl FnMut()) {
        let mut arena = ArenaProducer::new(ArenaConfig {
            resource_capacity: 6,
            retained_history: 2,
            producer_reserve: 1,
            payload_capacity: 4,
            memory_budget: 1024 * 1024,
            max_incarnations: 2,
            drain_timeout: TIMEOUT,
        })
        .unwrap();
        let consumer = ArenaConsumer::from_grant(arena.attach(1).unwrap()).unwrap();
        // SAFETY: reclaim the allocation transferred by into_raw exactly once.
        let consumer = unsafe { Box::from_raw(JsAcquisitionConsumer::into_raw(consumer)) };
        // The arena stamps zero with the current host time.
        for &timestamp_ns in timestamps {
            let mut descriptor = FrameDescriptor {
                timestamp_ns,
                ..Default::default()
            };
            arena.publish(descriptor, &[0; 4]).unwrap();
            let mut frame = ptr::null_mut();
            // SAFETY: the consumer stays live and the out pointers are distinct.
            // Success transfers one owned lease. Neither opaque GPU handle is sampled.
            let lease = unsafe {
                assert_eq!(
                    js_acquisition_acquire(&*consumer, JS_ACQUIRE_LATEST, 0, &mut frame, &mut Default::default()),
                    JS_STATUS_OK
                );
                let lease = Box::from_raw(frame);
                assert_eq!(js_acquired_frame_describe(&*lease, &mut descriptor), JS_STATUS_OK);
                lease
            };
            before_post();
            run.post_native(lease, &descriptor, ptr::null_mut(), ptr::null_mut());
        }
    }

    struct Receiver {
        live: bool,
        reports: mpsc::Sender<bool>,
    }

    impl NativeMedia for Receiver {
        fn run(&self, run: &mut Incarnation<'_>, _: Option<Link>) -> JsStatus {
            if self.live && !run.require_live_presentation() {
                self.reports.send(false).unwrap();
                return JS_STATUS_ERROR;
            }
            run.setup(JS_STATUS_OK, Path::Import, None, None);
            publish(run, if self.live { &[1, 0] } else { &[1] }, || {});
            if self.live {
                // Send presentation to the peer. Its drop gates completion of a
                // held copy while Closed is queued but tick has not consumed it.
                run.tick();
                publish(run, &[0], || {
                    let mut first = true;
                    let mut fence = || {
                        if first {
                            first = false;
                            self.reports.send(true).unwrap();
                            return 0;
                        }
                        u64::from(run.track_finished())
                    };
                    assert_eq!(run.wait_ready(&mut fence, 1, TIMEOUT), JS_STATUS_OK);
                });
            }
            self.reports.send(true).unwrap();
            while !run.stopping(true) {
                run.tick();
                if self.live && run.stopping(true) {
                    // A completed import can race the tick that saw the track close.
                    // The next connection must still publish version two.
                    publish(run, &[0], || {});
                }
                thread::sleep(Duration::from_millis(1));
            }
            JS_STATUS_CLOSED
        }
    }

    fn connect(input: String, live: bool) -> (Session, mpsc::Receiver<bool>) {
        let (reports, rx) = mpsc::channel();
        let session = Session::start(Config {
            media: String::new(),
            input,
            route: Route::Service,
            native: Some(Box::new(Receiver { live, reports })),
            wake: None,
        })
        .unwrap();
        session.present(1, 1, 1.0, true, false);
        session.connect(false);
        (session, rx)
    }

    fn take(session: &Session) -> (u64, u64) {
        let mut state = State::default();
        let Taken::Native(frame) = session.snapshot(&mut state, true, 0) else {
            panic!("no native image")
        };
        session.release(frame.frame, frame.incarnation, 0);
        (frame.version, frame.info.source_time_ns)
    }

    #[test]
    fn single_attachment_retries_setup_then_stops_and_discards_unread_frames() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Source(AtomicUsize);

        impl NativeMedia for Source {
            fn run(&self, run: &mut Incarnation<'_>, _: Option<Link>) -> JsStatus {
                match self.0.fetch_add(1, Ordering::Relaxed) {
                    0 => {
                        run.setup(JS_STATUS_ERROR, Path::Cpu, None, None);
                        JS_STATUS_ERROR
                    }
                    1 => {
                        run.setup(JS_STATUS_OK, Path::Cpu, None, None);
                        assert!(run.post_pixels(&info(1, 1, PixelFormat::Rgba8Unorm, 123), &[0; 4], 4, 7));
                        JS_STATUS_CLOSED
                    }
                    _ => panic!("reopened an established attachment"),
                }
            }
        }

        let mut session = Session::start(Config {
            media: String::new(),
            input: String::new(),
            route: Route::Service,
            native: Some(Box::new(Source(AtomicUsize::new(0)))),
            wake: None,
        })
        .unwrap();
        session.stop_on_disconnect();
        session.connect(false);
        let deadline = std::time::Instant::now() + TIMEOUT;
        while !session.try_finish() {
            assert!(std::time::Instant::now() < deadline, "workers did not exit after disconnect");
            thread::sleep(Duration::from_millis(5));
        }
        let mut state = State::default();
        assert!(matches!(session.snapshot(&mut state, true, 0), Taken::None));
        assert_eq!(state.frame_version, 1, "first setup failure prevented retry");
        assert!(state.stopped && !state.frame_pending && !state.connected);
    }

    #[test]
    fn ordinary_service_keeps_retained_images_without_a_presentation_track() {
        let (session, rx) = connect(String::new(), false);
        assert!(rx.recv_timeout(TIMEOUT).unwrap());
        assert_eq!(take(&session), (1, 1));
    }

    #[test]
    fn live_service_retries_missing_and_closed_tracks_and_only_posts_fresh_frames() {
        let name = format!("live-{}", std::process::id());
        let endpoint = Endpoint::new(Scope::User, &name, Transport::LocalStream).unwrap();
        let (session, rx) = connect(name, true);
        assert!(!rx.recv_timeout(TIMEOUT).unwrap());
        let listener = Listener::bind(&endpoint).unwrap();
        let (tx, peers) = mpsc::channel();
        let server = thread::spawn(move || {
            let offer = Offer {
                source: "live".into(),
                clock: ClockDomain::HostTime,
                tracks: vec![Track {
                    id: 1,
                    kind: Kind::Affordances,
                    direction: Direction::Both,
                    label: "presentation".into(),
                    descriptor: Default::default(),
                }],
            };
            for _ in 0..2 {
                let stream = listener.accept().unwrap().into_stream();
                tx.send(handshake::accept(stream, &offer, None, &[]).unwrap()).unwrap();
            }
        });
        for version in 1..=2 {
            let peer = peers.recv_timeout(TIMEOUT).unwrap();
            assert!(rx.recv_timeout(TIMEOUT).unwrap());
            let (taken, timestamp) = take(&session);
            let track = peer.affordances.as_ref().unwrap();
            let deadline = std::time::Instant::now() + TIMEOUT;
            loop {
                match track.poll() {
                    Some(Event::Snapshot(Snapshot::Presentation(p))) if p.visible => break,
                    None if std::time::Instant::now() < deadline => thread::sleep(Duration::from_millis(1)),
                    event => panic!("expected visible demand on attachment {version}, got {event:?}"),
                }
            }
            drop(peer);
            assert!(rx.recv_timeout(TIMEOUT).unwrap(), "held import did not finish");
            assert_eq!(taken, version, "late import advanced the previous attachment");
            assert!(timestamp > 1);
        }
        server.join().unwrap();
        let mut state = State::default();
        session.snapshot(&mut state, false, 0);
        assert_eq!(state.frame_version, 2, "late import reached the mailbox");
        assert!(!state.frame_pending);
    }
}

#[test]
fn a_late_candidate_never_reaches_the_viewer() {
    use std::time::Duration;
    let session = Session::detached();
    let mut state = State::default();
    session.require_frame_progress(Duration::ZERO, Duration::from_secs(60));
    for timestamp in [0, u64::MAX] {
        assert!(session.post_pixels(&info(1, 1, PixelFormat::Rgba8Unorm, timestamp), &[1, 2, 3, 255], 4, 1));
        let (frame, remaining) = session.snapshot_with_timeout(&mut state, true, 0);
        assert!(matches!(frame, Taken::None));
        assert_eq!(remaining, Some(Duration::ZERO));
        assert!(matches!(session.snapshot(&mut state, true, 0), Taken::None));
    }
}

#[test]
fn the_first_mailbox_post_switches_to_the_inter_frame_allowance() {
    use std::time::Duration;
    let session = Session::detached();
    let mut state = State::default();
    session.require_frame_progress(Duration::from_secs(600), Duration::from_secs(60));
    assert!(session.post_pixels(&info(1, 1, PixelFormat::Rgba8Unorm, 0), &[1, 2, 3, 255], 4, 1));
    let (frame, remaining) = session.snapshot_with_timeout(&mut state, true, 0);
    assert!(matches!(frame, Taken::Cpu(_)));
    let left = remaining.unwrap();
    assert!(!left.is_zero() && left <= Duration::from_secs(60));
}
