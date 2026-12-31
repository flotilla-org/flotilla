//! A source linked into the viewer's program, through its table and the
//! consumer session, with images that need no GPU.
#![cfg(any(target_os = "macos", target_os = "linux", windows))]

use std::{
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use jackstay::{
    acquisition::{
        arena::{ArenaConfig, ArenaProducer, FrameDescriptor},
        socket::serve_cpu,
    },
    consumer::{Path, Publication, Route},
    ffi::*,
    local::{Endpoint, Listener, Scope, Transport},
};
use jackstay_frame::linked::{Failure, Host, Image, LinkedSource, Request, Source};

#[path = "support/child.rs"]
mod child;
#[path = "support/linked.rs"]
mod support;

use support::{Memory, Reads, Shown, TIMEOUT, Viewer, fill};

/// What the source was asked for.
#[derive(Debug, PartialEq)]
enum Asked {
    Draw(Request),
    Idle,
}

/// Fills each frame with the low byte of its source time, and reports.
struct Shade(mpsc::Sender<Asked>);

impl Source for Shade {
    fn draw(&mut self, request: &Request, image: &Image) -> Result<(), Failure> {
        fill(image, request.width, request.height, request.source_time_ns as u8);
        let _ = self.0.send(Asked::Draw(*request));
        Ok(())
    }
    fn idle(&mut self) {
        let _ = self.0.send(Asked::Idle);
    }
}

fn shade() -> (LinkedSource, mpsc::Receiver<Asked>) {
    let (tx, asked) = mpsc::channel();
    (LinkedSource::new(move |_| Ok(Shade(tx.clone()))), asked)
}

/// A source the test plays itself: it draws nothing when asked, and hands
/// over the host.
struct Silent;

impl Source for Silent {
    fn draw(&mut self, _: &Request, _: &Image) -> Result<(), Failure> {
        unreachable!("a played source is never shown a request")
    }
}

/// Reads the host's table as a source written against the header would, and
/// leaves every call to the test. Host calls stop before the viewer goes.
fn played() -> (LinkedSource, mpsc::Receiver<Host>) {
    let (tx, hosts) = mpsc::channel();
    let mut inner = LinkedSource::new(move |host| {
        tx.send(host).unwrap();
        Ok(Silent)
    });
    unsafe extern "C" fn asked(_: *mut std::ffi::c_void, _: *const jackstay_frame::linked::abi::JsLinkedRequest) -> JsStatus {
        JS_STATUS_OK
    }
    let mut table = inner.table();
    table.draw = Some(asked);
    inner.stop();
    // The source lives as long as the test process.
    Box::leak(Box::new(inner));
    // SAFETY: a complete table, over a source that is never dropped.
    (unsafe { LinkedSource::from_table(&table) }.unwrap(), hosts)
}

fn viewer(source: LinkedSource, capacity: usize) -> (Viewer, Memory, Arc<Reads>) {
    let (images, reads) = (Memory::default(), Arc::new(Reads::default()));
    (Viewer::linked(source, images.clone(), reads.clone(), capacity), images, reads)
}

fn show(viewer: &Viewer, width: u32, height: u32) {
    viewer.session.present(width, height, 1.0, true, true);
}

/// The viewer both forms are shown by.
fn takes_two_frames(viewer: &Viewer, expect: Path) {
    show(viewer, 3, 2);
    let mut last = 0;
    for _ in 0..2 {
        let shown = loop {
            viewer.session.request_frame(u64::from(last) + 1, 0);
            let shown = viewer.next();
            // The first request may still be answered by the size's own frame.
            if shown.pixels()[0] > last && shown.pixels()[0] <= 200 {
                break shown;
            }
            viewer.release(shown, 0);
        };
        let info = shown.info();
        assert_eq!((info.width, info.height), (3, 2));
        let pixels = shown.pixels();
        last = pixels[0];
        assert_eq!(pixels, vec![last; 24]);
        viewer.release(shown, 0);
    }
    assert_eq!(viewer.until("connection", |state| state.connected).path, expect);
}

/// As [`Shade`], but the frame a size alone asks for, whose time is the
/// clock's, is drawn as 255.
struct Counted;

impl Source for Counted {
    fn draw(&mut self, request: &Request, image: &Image) -> Result<(), Failure> {
        let shade = if request.source_time_ns <= 200 {
            request.source_time_ns as u8
        } else {
            255
        };
        fill(image, request.width, request.height, shade);
        Ok(())
    }
}

#[test]
fn one_viewer_shows_a_linked_source_and_a_separate_process() {
    let (linked, _, _) = viewer(LinkedSource::new(|_| Ok(Counted)), 4);
    takes_two_frames(&linked, Path::Linked);

    let name = format!("linked-peer-{}", std::process::id());
    let mut child = child::KillOnDrop(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "separate_source_child", "--ignored", "--nocapture"])
            .env("JACKSTAY_LINKED_PEER", &name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    while !line.contains("listening") {
        line.clear();
        assert_ne!(std::io::BufRead::read_line(&mut out, &mut line).unwrap(), 0, "the source ended");
    }
    let separate = Viewer::open(
        name,
        Route::Link {
            publication: Publication::Cpu,
            handshake: false,
        },
    );
    takes_two_frames(&separate, Path::Cpu);
    drop(separate);
    // The end of its input ends the source, which then removes its endpoint.
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}

#[test]
#[ignore = "the other process of one_viewer_shows_a_linked_source_and_a_separate_process"]
fn separate_source_child() {
    let Ok(name) = std::env::var("JACKSTAY_LINKED_PEER") else {
        return;
    };
    let endpoint = Endpoint::new(Scope::User, &name, Transport::LocalStream).unwrap();
    let listener = Listener::bind(&endpoint).unwrap();
    let producer = Arc::new(Mutex::new(
        ArenaProducer::new(ArenaConfig {
            resource_capacity: 6,
            retained_history: 2,
            producer_reserve: 1,
            payload_capacity: 24,
            memory_budget: 1024 * 1024,
            max_incarnations: 1,
            drain_timeout: TIMEOUT,
        })
        .unwrap(),
    ));
    let served = producer.clone();
    std::thread::spawn(move || {
        while let Ok(connection) = listener.accept() {
            let _ = serve_cpu(connection.into_stream(), served.clone());
        }
    });
    let (tx, ended) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let _ = std::io::Read::read(&mut std::io::stdin(), &mut [0]);
        drop(tx);
    });
    println!("listening");
    for shade in 1..=200_u8 {
        let descriptor = FrameDescriptor {
            width: 3,
            height: 2,
            stride: 12,
            pixel_format: JS_PIXEL_FORMAT_RGBA8_UNORM,
            ..FrameDescriptor::default()
        };
        producer.lock().unwrap().publish(descriptor, &[shade; 24]).unwrap();
        if ended.recv_timeout(Duration::from_millis(20)) == Err(mpsc::RecvTimeoutError::Disconnected) {
            return;
        }
    }
    let _ = ended.recv_timeout(TIMEOUT);
}

#[test]
fn a_held_frame_keeps_its_pixels_through_a_resize_and_after_the_source_stops() {
    let (source, _asked) = shade();
    let (viewer, images, reads) = viewer(source, 2);
    show(&viewer, 4, 4);
    viewer.release(viewer.next(), 0);
    viewer.session.request_frame(7, 0);
    let held = viewer.next();
    assert_eq!(held.pixels(), vec![7; 64]);

    show(&viewer, 2, 1);
    for time in [8, 9, 10] {
        viewer.session.request_frame(time, 0);
        loop {
            let shown = viewer.next();
            assert_eq!((shown.info().width, shown.info().height), (2, 1), "an old size after the resize");
            assert_ne!(shown.info().generation, held.info().generation);
            let done = shown.pixels() == vec![time as u8; 8];
            viewer.release(shown, 0);
            if done {
                break;
            }
        }
        assert_eq!(held.pixels(), vec![7; 64]);
    }

    // The source goes, then the session, then the viewer's last reading.
    viewer.session.stop();
    viewer.until("end", |state| state.stopped);
    assert_eq!(images.0.load(Ordering::SeqCst), 1, "only the held image is left");
    assert_eq!(held.pixels(), vec![7; 64]);
    viewer.release(held, 5);
    drop(viewer);
    reads.finish(4);
    assert_eq!(images.0.load(Ordering::SeqCst), 1, "the GPU is still reading");
    reads.finish(5);
    assert_eq!(images.0.load(Ordering::SeqCst), 0);
}

#[test]
fn a_late_frame_is_never_shown() {
    let (source, hosts) = played();
    let (viewer, _, _) = viewer(source, 4);
    show(&viewer, 1, 1);
    let host = hosts.recv_timeout(TIMEOUT).unwrap();
    // The source started at the generation after the first size's.
    let generation = (1..100).find(|generation| host.begin(*generation).is_ok()).unwrap();
    let draw = |generation, sequence, side: u32| {
        let image = host.begin(generation).unwrap();
        fill(&image, side, side, sequence as u8);
        (image, sequence)
    };

    // Older than one already published.
    let (second, first) = (draw(generation, 2, 1), draw(generation, 1, 1));
    second.0.publish(second.1, 0).unwrap();
    assert_eq!(first.0.publish(first.1, 0), Err(JS_STATUS_STALE));
    let shown = viewer.poll().unwrap();
    assert_eq!(shown.pixels(), [2; 4]);
    viewer.release(shown, 0);
    assert!(viewer.poll().is_none());

    // From before a resize: one published and not yet taken, one drawn late.
    let (untaken, late) = (draw(generation, 3, 1), host.begin(generation).unwrap());
    untaken.0.publish(untaken.1, 0).unwrap();
    show(&viewer, 2, 2);
    assert!(viewer.poll().is_none(), "an old size after the resize");
    fill(&late, 1, 1, 4);
    assert_eq!(late.publish(4, 0), Err(JS_STATUS_STALE));
    assert!(viewer.poll().is_none());
    assert_eq!(host.begin(generation).unwrap_err(), JS_STATUS_STALE);

    // A new generation numbers its frames afresh.
    let next = draw(generation + 1, 1, 2);
    next.0.publish(next.1, 0).unwrap();
    assert_eq!(viewer.poll().unwrap().pixels(), [1; 16]);
}

/// The texture is the source's until it is published or discarded, whatever
/// has happened to its size meanwhile.
#[test]
fn an_image_being_drawn_outlives_its_generation() {
    let (source, hosts) = played();
    let (viewer, images, _) = viewer(source, 2);
    show(&viewer, 4, 4);
    let host = hosts.recv_timeout(TIMEOUT).unwrap();
    let generation = (1..100).find(|generation| host.begin(*generation).is_ok()).unwrap();
    let (published, discarded) = (host.begin(generation).unwrap(), host.begin(generation).unwrap());
    show(&viewer, 2, 2);
    show(&viewer, 3, 3);
    assert_eq!(images.0.load(Ordering::SeqCst), 2);
    fill(&published, 4, 4, 1);
    assert_eq!(published.publish(1, 0), Err(JS_STATUS_STALE));
    assert_eq!(images.0.load(Ordering::SeqCst), 1);
    fill(&discarded, 4, 4, 1);
    drop(discarded);
    assert_eq!(images.0.load(Ordering::SeqCst), 0);
    // They do not count against the new size's.
    let new: Vec<_> = (0..2).map(|_| host.begin(generation + 2).unwrap()).collect();
    assert_eq!(host.begin(generation + 2).unwrap_err(), JS_STATUS_HOLDING_LIMIT);
    drop(new);
}

#[test]
fn with_every_image_held_the_source_is_told_and_is_asked_again() {
    let (source, asked) = shade();
    let (tx, hosts) = mpsc::channel();
    let mut tx = Some(tx);
    drop(source);
    let (report, asked_again) = mpsc::channel();
    let source = LinkedSource::new(move |host| {
        if let Some(tx) = tx.take() {
            tx.send(host).unwrap();
        }
        Ok(Shade(report.clone()))
    });
    drop(asked);
    let (viewer, _, reads) = viewer(source, 2);
    show(&viewer, 1, 1);
    let host = hosts.recv_timeout(TIMEOUT).unwrap();
    let first = viewer.next();
    viewer.session.request_frame(2, 0);
    let second = viewer.next();
    let generation = second.info().generation;
    while asked_again.try_recv().is_ok() {}

    viewer.session.request_frame(3, 0);
    // Refused whether the source or the test asks; the source may do so later.
    assert_eq!(host.begin(generation).unwrap_err(), JS_STATUS_HOLDING_LIMIT);
    viewer.release(second, 1);
    assert_eq!(
        host.begin(generation).unwrap_err(),
        JS_STATUS_HOLDING_LIMIT,
        "the GPU is still reading"
    );
    assert!(viewer.poll().is_none());
    // Nothing but the release asks again.
    reads.finish(1);
    let third = viewer.next();
    assert_eq!(third.pixels(), [3; 4]);
    drop((first, third));
}

#[test]
fn a_hidden_source_draws_nothing_and_draws_when_shown_again() {
    let (source, asked) = shade();
    let (viewer, _, _) = viewer(source, 4);
    let next = || asked.recv_timeout(TIMEOUT).unwrap();
    show(&viewer, 1, 1);
    assert!(matches!(next(), Asked::Draw(_)));
    viewer.session.present(1, 1, 1.0, false, false);
    assert_eq!(next(), Asked::Idle);
    // Neither a request nor a new size reaches a hidden source.
    viewer.session.request_frame(77, 0);
    viewer.session.present(2, 2, 1.0, false, false);
    show(&viewer, 2, 2);
    let Asked::Draw(request) = next() else { panic!("idle twice") };
    assert_eq!((request.width, request.height), (2, 2));
    assert_ne!(request.source_time_ns, 77);
    viewer.session.request_frame(78, 9);
    let Asked::Draw(request) = next() else { panic!("idle while shown") };
    assert_eq!((request.source_time_ns, request.budget_ns), (78, 9));
}

struct Fails;

impl Source for Fails {
    fn draw(&mut self, _: &Request, _: &Image) -> Result<(), Failure> {
        Err(Failure {
            status: JS_STATUS_UNSUPPORTED,
            reason: "no yarn".to_owned(),
        })
    }
}

struct Panics;

impl Source for Panics {
    fn draw(&mut self, _: &Request, _: &Image) -> Result<(), Failure> {
        panic!("the shuttle jammed")
    }
}

/// A source that fails is a producer that went: the viewer is told why, and
/// it stays stopped until the viewer asks for it again.
#[test]
fn a_source_that_fails_stays_stopped_until_asked_for_again() {
    for (kind, reason) in [(0, "no yarn"), (1, "the shuttle jammed"), (2, "no loom")] {
        let starts = Arc::new(AtomicUsize::new(0));
        let counted = starts.clone();
        enum Any {
            Fails(Fails),
            Panics(Panics),
            Works(Counted),
        }
        impl Source for Any {
            fn draw(&mut self, request: &Request, image: &Image) -> Result<(), Failure> {
                match self {
                    Self::Fails(source) => source.draw(request, image),
                    Self::Panics(source) => source.draw(request, image),
                    Self::Works(source) => source.draw(request, image),
                }
            }
        }
        let source = LinkedSource::new(move |_| match (counted.fetch_add(1, Ordering::SeqCst), kind) {
            (0, 0) => Ok(Any::Fails(Fails)),
            (0, 1) => Ok(Any::Panics(Panics)),
            (0, _) => Err(Failure::new("no loom")),
            _ => Ok(Any::Works(Counted)),
        });
        let (viewer, images, _) = viewer(source, 4);
        show(&viewer, 1, 1);
        let state = viewer.until("failure", |state| state.path_status.as_str().contains(reason) && !state.connected);
        assert_eq!(state.path, if kind == 2 { Path::None } else { Path::Linked });
        viewer.until("report", |state| state.media_status.as_str().contains("Stopped"));

        // Longer than the pause before a separate source is reconnected to.
        // Nothing here asks for the source: frames, a size, hiding, showing.
        for step in 1..=15 {
            viewer.session.request_frame(step, 0);
            viewer.session.present(1 + step as u32 % 2, 1, 1.0, step % 3 != 0, true);
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(starts.load(Ordering::SeqCst), 1, "restarted unasked");
        assert!(viewer.poll().is_none());
        // The reason stays shown.
        viewer.until("reason", |state| state.path_status.as_str().contains(reason) && !state.connecting);

        show(&viewer, 1, 1);
        viewer.session.request_frame(500, 0);
        viewer.session.connect(false);
        let shown = viewer.next();
        assert_eq!(shown.pixels(), [255; 4]);
        assert_eq!(starts.load(Ordering::SeqCst), 2);
        drop(shown);
        drop(viewer);
        assert_eq!(images.0.load(Ordering::SeqCst), 0);
    }
}

/// Frames of a stopped session's source end with it.
#[test]
fn a_session_dropped_in_the_middle_of_drawing_waits_for_the_source() {
    struct Slow(mpsc::Sender<()>, mpsc::Receiver<()>);
    impl Source for Slow {
        fn draw(&mut self, request: &Request, image: &Image) -> Result<(), Failure> {
            self.0.send(()).unwrap();
            self.1.recv().unwrap();
            fill(image, request.width, request.height, 1);
            Ok(())
        }
    }
    let ((begun_tx, begun), (go, go_rx)) = (mpsc::channel(), mpsc::channel());
    let mut parts = Some((begun_tx, go_rx));
    let source = LinkedSource::new(move |_| {
        let (begun, go) = parts.take().unwrap();
        Ok(Slow(begun, go))
    });
    let (viewer, images, _) = viewer(source, 4);
    show(&viewer, 1, 1);
    begun.recv_timeout(TIMEOUT).unwrap();
    viewer.session.stop();
    go.send(()).unwrap();
    drop(viewer);
    assert_eq!(images.0.load(Ordering::SeqCst), 0);
}

#[test]
fn shown_frames_are_held_ones() {
    let (source, _asked) = shade();
    let (viewer, _, _) = viewer(source, 4);
    show(&viewer, 1, 1);
    let shown = viewer.next();
    let Shown::Held(frame) = &shown else {
        panic!("a linked frame is copied")
    };
    assert!(frame.frame.descriptor().is_none(), "no transport carried it");
    assert_eq!(
        (frame.image.pool, frame.info.generation),
        (frame.info.generation, frame.info.generation)
    );
}
