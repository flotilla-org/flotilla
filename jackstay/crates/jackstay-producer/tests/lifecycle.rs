use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use jackstay::{
    acquisition::{
        arena::{AcquireOutcome, ArenaConfig, FrameDescriptor},
        socket::CpuSetupClient,
    },
    handshake::{self, Connected, Selected},
    input::{Config, Event, Mode, Operation, Outcome, Work},
    local::{self, Endpoint, Scope, Transport},
};
use jackstay_producer::{AFFORDANCES, Builder, Frame, INPUT, Producer, VIDEO};

/// Select video and cooperative input, and affordances when asked, all required.
fn connect(stream: local::Stream, affordances: bool) -> Result<Connected, handshake::Error> {
    let mut selection = vec![
        Selected {
            id: VIDEO,
            required: true,
            write: false,
            form: None,
        },
        Selected {
            id: INPUT,
            required: true,
            write: true,
            form: None,
        },
    ];
    if affordances {
        selection.push(Selected {
            id: AFFORDANCES,
            required: true,
            write: false,
            form: None,
        });
    }
    handshake::connect(stream)?.select(&selection, Mode::Cooperative)
}
struct TestProducer(Arc<Mutex<Vec<Operation>>>);
impl Producer for TestProducer {
    fn frame(&mut self) -> Option<Frame> {
        Some(Frame {
            descriptor: FrameDescriptor {
                width: 1,
                height: 1,
                stride: 4,
                ..Default::default()
            },
            bytes: vec![1, 2, 3, 4],
        })
    }
    fn execute(&mut self, w: Work) -> Outcome {
        self.0.lock().unwrap().push(w.operation);
        Outcome::Executed
    }
}
fn config() -> ArenaConfig {
    ArenaConfig {
        resource_capacity: 6,
        retained_history: 2,
        producer_reserve: 1,
        payload_capacity: 4,
        memory_budget: 1024 * 1024,
        max_incarnations: 4,
        drain_timeout: Duration::from_secs(5),
    }
}
fn endpoint(suffix: &str) -> Endpoint {
    Endpoint::new(
        Scope::User,
        &format!("toolkit-{}-{suffix}", std::process::id()),
        Transport::LocalStream,
    )
    .unwrap()
}
/// Only ends a test that hangs.
const HANG: Duration = Duration::from_secs(60);

fn wait(mut f: impl FnMut() -> bool) {
    let end = Instant::now() + HANG;
    while !f() {
        assert!(Instant::now() < end, "lifecycle timed out");
        thread::sleep(Duration::from_millis(2));
    }
}
// Issue #39: start, input and media from one consumer, disconnect, executor
// cleanup, clean stop, then rebind. Use real sockets and CPU arena collaborators.
#[test]
fn consumer_input_disconnect_and_clean_stop() {
    let ep = endpoint("lifecycle");
    let events = Arc::new(Mutex::new(Vec::new()));
    let source = Builder::new(ep.clone(), config(), Config::default(), TestProducer(events.clone()))
        .start()
        .unwrap();
    let c = connect(local::connect(&ep).unwrap().into_stream(), true).unwrap();
    let input = c.input.unwrap();
    let mut setup = unsafe { CpuSetupClient::from_stream(c.media) };
    let consumer = setup.attach(1).unwrap();
    input.send(Event::Text("hello".into())).unwrap();
    wait(|| {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|o| matches!(o,Operation::Event(Event::Text(t))if t=="hello"))
    });
    wait(|| {
        if let AcquireOutcome::Frame(frame) = consumer.acquire_latest(0).unwrap() {
            assert_eq!(frame.bytes(), &[1, 2, 3, 4]);
            true
        } else {
            false
        }
    });
    drop(input);
    drop(c.affordances);
    drop(consumer);
    drop(setup);
    wait(|| events.lock().unwrap().iter().any(|o| matches!(o, Operation::Cleanup { .. })));
    source.stop().unwrap();
    assert!(local::connect(&ep).is_err());
    let restarted = Builder::new(ep, config(), Config::default(), TestProducer(events)).start().unwrap();
    restarted.stop().unwrap();
}
// A source without input offers no input track, so a controller sees that
// up front; video and affordances are still offered and served.
#[test]
fn a_source_without_input_offers_no_input_track() {
    let ep = endpoint("noinput");
    let source = Builder::new(ep.clone(), config(), Config::default(), TestProducer(Arc::default()))
        .without_input()
        .start()
        .unwrap();
    let offered = handshake::connect(local::connect(&ep).unwrap().into_stream()).unwrap();
    let ids: Vec<u64> = offered.offer().tracks.iter().map(|t| t.id).collect();
    assert_eq!(ids, [VIDEO, AFFORDANCES]);
    assert!(
        connect(local::connect(&ep).unwrap().into_stream(), false).is_err(),
        "input cannot be required"
    );
    let c = offered
        .select(
            &[Selected {
                id: VIDEO,
                required: true,
                write: false,
                form: None,
            }],
            Mode::Cooperative,
        )
        .unwrap();
    assert!(c.input.is_none());
    let mut setup = unsafe { CpuSetupClient::from_stream(c.media) };
    let consumer = setup.attach(1).unwrap();
    wait(|| matches!(consumer.acquire_latest(0).unwrap(), AcquireOutcome::Frame(_)));
    drop(consumer);
    drop(setup);
    source.stop().unwrap();
}
// Issue #39: abrupt consumer process death must schedule cleanup and permit
// source stop, without interpreting media EOF as process death proof.
#[test]
fn consumer_death_and_stop() {
    let ep = endpoint("death");
    let events = Arc::new(Mutex::new(Vec::new()));
    let source = Builder::new(ep.clone(), config(), Config::default(), TestProducer(events.clone()))
        .start()
        .unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "consumer_child"])
        .env("JACKSTAY_TOOLKIT_CHILD_ENDPOINT", ep.name())
        .spawn()
        .unwrap();
    wait(|| events.lock().unwrap().iter().any(|o| matches!(o, Operation::Event(_))));
    child.kill().unwrap();
    child.wait().unwrap();
    wait(|| events.lock().unwrap().iter().any(|o| matches!(o, Operation::Cleanup { .. })));
    source.stop().unwrap();
}
#[test]
#[ignore]
fn consumer_child() {
    let name = std::env::var("JACKSTAY_TOOLKIT_CHILD_ENDPOINT").unwrap();
    let ep = Endpoint::new(Scope::User, &name, Transport::LocalStream).unwrap();
    let c = connect(local::connect(&ep).unwrap().into_stream(), false).unwrap();
    let mut setup = unsafe { CpuSetupClient::from_stream(c.media) };
    let _consumer = setup.attach(1).unwrap();
    c.input.as_ref().unwrap().send(Event::Text("child".into())).unwrap();
    loop {
        thread::sleep(Duration::from_secs(1));
    }
}
// Worker bounds include silent handshake peers; stop interrupts their reads.
#[test]
fn silent_handshake_peer_does_not_block_stop() {
    let ep = endpoint("silent");
    // The handshake outlasts the test, so a stop that waited for it would never return.
    let source = Builder::new(ep.clone(), config(), Config::default(), TestProducer(Arc::default()))
        .max_connections(1)
        .handshake_timeout(Duration::from_secs(24 * 60 * 60))
        .start()
        .unwrap();
    let mut peer = local::connect(&ep).unwrap().into_stream();
    // The offer has begun to arrive, so the worker is in the handshake.
    peer.set_read_timeout(Some(HANG)).unwrap();
    std::io::Read::read_exact(&mut peer, &mut [0]).unwrap();
    let (stopped, ended) = std::sync::mpsc::channel();
    thread::spawn(move || stopped.send(source.stop()));
    ended.recv_timeout(HANG).expect("stop waited for the handshake").unwrap();
}
// Media EOF does not close input or affordances; trigger another accept to
// exercise connection reaping, then verify both independent channels progress.
#[test]
fn media_disconnect_keeps_other_channels() {
    let ep = endpoint("independent");
    let events = Arc::new(Mutex::new(Vec::new()));
    let source = Builder::new(ep.clone(), config(), Config::default(), TestProducer(events.clone()))
        .start()
        .unwrap();
    let c = connect(local::connect(&ep).unwrap().into_stream(), true).unwrap();
    drop(c.media);
    thread::sleep(Duration::from_millis(20));
    let _second = local::connect(&ep).unwrap();
    c.input.as_ref().unwrap().send(Event::Text("after media".into())).unwrap();
    wait(|| {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|o| matches!(o,Operation::Event(Event::Text(t))if t=="after media"))
    });
    c.affordances.as_ref().unwrap().publish(Default::default()).unwrap();
    drop(c.input);
    drop(c.affordances);
    source.stop().unwrap();
}
// Stop must drop active input servers before freeing Target, execute their
// cleanup barrier, and finish even while the consumer still owns its input end.
#[test]
fn stop_cleans_up_an_active_controller() {
    let ep = endpoint("active-stop");
    let events = Arc::new(Mutex::new(Vec::new()));
    let source = Builder::new(ep.clone(), config(), Config::default(), TestProducer(events.clone()))
        .start()
        .unwrap();
    let c = connect(local::connect(&ep).unwrap().into_stream(), false).unwrap();
    c.input.as_ref().unwrap().send(Event::Text("active".into())).unwrap();
    wait(|| events.lock().unwrap().iter().any(|o| matches!(o, Operation::Event(_))));
    source.stop().unwrap();
    assert!(events.lock().unwrap().iter().any(|o| matches!(o, Operation::Cleanup { .. })));
    drop(c);
}
// Descriptor size changes replace CPU storage, preserve the admitted consumer,
// and publish matching bytes only after the consumer installs the new mapping.
#[test]
fn frame_resize_reconfigures_existing_consumer() {
    use std::sync::atomic::{AtomicU32, Ordering};
    struct Resizing(Arc<AtomicU32>);
    impl Producer for Resizing {
        fn frame(&mut self) -> Option<Frame> {
            let width = self.0.load(Ordering::Acquire);
            if width == 0 {
                return None;
            }
            Some(Frame {
                descriptor: FrameDescriptor {
                    width,
                    height: 1,
                    stride: width * 4,
                    ..Default::default()
                },
                bytes: vec![7; width as usize * 4],
            })
        }
        fn execute(&mut self, _: Work) -> Outcome {
            Outcome::Executed
        }
    }
    let ep = endpoint("resize");
    let width = Arc::new(AtomicU32::new(0));
    let source = Builder::new(ep.clone(), config(), Config::default(), Resizing(width.clone()))
        .start()
        .unwrap();
    let c = connect(local::connect(&ep).unwrap().into_stream(), false).unwrap();
    let mut setup = unsafe { CpuSetupClient::from_stream(c.media) };
    let mut consumer = setup.attach(1).unwrap();
    width.store(1, Ordering::Release);
    wait(|| matches!(consumer.acquire_latest(0).unwrap(), AcquireOutcome::Frame(_)));
    width.store(2, Ordering::Release);
    wait(|| setup.install_configuration(&mut consumer).unwrap().is_some());
    wait(|| {
        if let AcquireOutcome::Frame(f) = consumer.acquire_latest(0).unwrap() {
            f.descriptor().width == 2 && f.bytes() == [7; 8]
        } else {
            false
        }
    });
    wait(|| c.input.as_ref().unwrap().welcome().config.geometry.width == 2.);
    let geometry = c.input.as_ref().unwrap().welcome().config.geometry;
    assert_eq!(geometry.height, 1.);
    assert_eq!(geometry.revision, 2);
    drop(c.input);
    drop(consumer);
    drop(setup);
    source.stop().unwrap();
}

// #56 toolkit behavior: malformed bodies for disabled and withdrawn verbs
// remain ignorable; enabled malformed bodies close only the controls channel.
// Raw wire peer stands in for an untrusted host at the socket boundary.
#[cfg(unix)]
#[test]
fn malformed_ignored_verbs_never_reach_callbacks() {
    use std::{
        io::{Read, Write},
        sync::atomic::{AtomicU32, Ordering},
    };

    use jackstay::affordances::{Domain, Event as AffEvent, Media, Snapshot};
    struct Controls {
        mode: Arc<AtomicU32>,
        events: Arc<Mutex<Vec<AffEvent>>>,
    }
    impl Producer for Controls {
        fn frame(&mut self) -> Option<Frame> {
            None
        }
        fn execute(&mut self, _: Work) -> Outcome {
            Outcome::Executed
        }
        fn snapshots(&mut self) -> Vec<Snapshot> {
            let mode = self.mode.load(Ordering::Acquire);
            vec![if mode == 1 {
                Snapshot::Withdraw(Domain::Media)
            } else {
                Snapshot::Media(Media {
                    status: "paused".into(),
                    position: None,
                    rate: 0.,
                    duration: None,
                    title: None,
                    artwork: None,
                    capabilities: std::collections::BTreeMap::from([("seek_absolute".into(), mode == 2)]),
                })
            }]
        }
        fn affordance(&mut self, e: AffEvent) {
            self.events.lock().unwrap().push(e)
        }
    }
    fn send(s: &mut local::Stream, json: &str) {
        s.write_all(&(json.len() as u32).to_be_bytes()).unwrap();
        s.write_all(json.as_bytes()).unwrap();
    }
    fn receive(s: &mut local::Stream) -> String {
        let mut size = [0; 4];
        s.read_exact(&mut size).unwrap();
        let mut bytes = vec![0; u32::from_be_bytes(size) as usize];
        s.read_exact(&mut bytes).unwrap();
        String::from_utf8(bytes).unwrap()
    }
    let ep = endpoint("ignored-verbs");
    let mode = Arc::new(AtomicU32::new(0));
    let events = Arc::new(Mutex::new(Vec::new()));
    let source = Builder::new(
        ep.clone(),
        config(),
        Config::default(),
        Controls {
            mode: mode.clone(),
            events: events.clone(),
        },
    )
    .start()
    .unwrap();
    let mut media = local::connect(&ep).unwrap().into_stream();
    media.set_read_timeout(Some(HANG)).unwrap();
    // A raw v3 handshake selecting only affordances track 3, to reach its
    // channel's bytes: skip the offer frame, select, skip the admitted frame.
    let skip_frame = |media: &mut local::Stream| {
        let mut header = [0; 12];
        media.read_exact(&mut header).unwrap();
        assert_eq!(&header[..8], &handshake::MAGIC);
        let mut body = vec![0; u32::from_be_bytes(header[8..].try_into().unwrap()) as usize];
        media.read_exact(&mut body).unwrap();
    };
    skip_frame(&mut media);
    let selection = b"\xa2\x64type\x69selection\x66tracks\x81\xa2\x62id\x03\x68required\xf5";
    media.write_all(&handshake::MAGIC).unwrap();
    media.write_all(&(selection.len() as u32).to_be_bytes()).unwrap();
    media.write_all(selection).unwrap();
    skip_frame(&mut media);
    let fd = jackstay::fdpass::recv_fd(&media).unwrap();
    let mut controls = local::Stream::from(fd);
    media.write_all(&[1]).unwrap();
    // Then the tracks channel.
    let _tracks = jackstay::fdpass::recv_fd(&media).unwrap();
    media.write_all(&[1]).unwrap();
    controls.set_read_timeout(Some(HANG)).unwrap();
    assert!(receive(&mut controls).contains("seek_absolute"));
    for withdrawn in [false, true] {
        if withdrawn {
            mode.store(1, Ordering::Release);
            assert!(receive(&mut controls).contains("\"body\":null"));
        }
        for body in ["", " ,\"body\":null", " ,\"body\":[]", " ,\"body\":{\"position\":\"bad\"}"] {
            send(
                &mut controls,
                &format!("{{\"version\":1,\"domain\":\"media\",\"domain_version\":1,\"kind\":\"verb\",\"verb\":\"seek_absolute\"{body}}}"),
            );
        }
        let count = events.lock().unwrap().len();
        send(
            &mut controls,
            "{\"version\":1,\"domain\":\"presentation\",\"domain_version\":1,\"kind\":\"snapshot\",\"body\":{\"visible\":true,\"focused\":false,\"scale\":1,\"preferred_size\":null}}",
        );
        wait(|| events.lock().unwrap().len() > count);
        assert!(events.lock().unwrap().iter().all(|e| matches!(e, AffEvent::Snapshot(_))));
    }
    mode.store(2, Ordering::Release);
    assert!(receive(&mut controls).contains("seek_absolute"));
    send(
        &mut controls,
        "{\"version\":1,\"domain\":\"media\",\"domain_version\":1,\"kind\":\"verb\",\"verb\":\"seek_absolute\",\"body\":null}",
    );
    wait(|| events.lock().unwrap().contains(&AffEvent::Closed));
    assert!(local::is_alive(&media));
    source.stop().unwrap();
}

// Review #57: all four user callback seams may panic. Complete in-flight input
// as uncertain, close the owners, execute the cleanup barrier and report failure.
#[test]
fn callback_panics_still_run_ordered_shutdown() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use jackstay::affordances::Event as AffEvent;
    struct Panics {
        stage: u32,
        trigger: Arc<AtomicBool>,
        cleanups: Arc<AtomicU32>,
    }
    use std::sync::atomic::AtomicU32;
    impl Panics {
        fn fire(&self, stage: u32) {
            if self.stage == stage && self.trigger.swap(false, Ordering::AcqRel) {
                panic!("callback stage {stage}")
            }
        }
    }
    impl Producer for Panics {
        fn frame(&mut self) -> Option<Frame> {
            self.fire(1);
            if self.stage >= 4 && self.trigger.load(Ordering::Acquire) {
                Some(Frame {
                    descriptor: FrameDescriptor {
                        width: 2,
                        height: 1,
                        stride: 8,
                        ..Default::default()
                    },
                    bytes: vec![0; 8],
                })
            } else {
                None
            }
        }
        fn input_size(&mut self, width: u32, height: u32) -> (f64, f64) {
            self.fire(4);
            (width.into(), height.into())
        }
        fn recycle(&mut self, _: Frame) {
            self.fire(5);
        }
        fn snapshots(&mut self) -> Vec<jackstay::affordances::Snapshot> {
            self.fire(2);
            Vec::new()
        }
        fn affordance(&mut self, _: AffEvent) {
            self.fire(3)
        }
        fn execute(&mut self, w: Work) -> Outcome {
            if matches!(w.operation, Operation::Event(_)) {
                self.fire(0)
            } else {
                self.cleanups.fetch_add(1, Ordering::AcqRel);
            }
            Outcome::Executed
        }
    }
    for stage in 0..6 {
        let ep = endpoint(&format!("panic-{stage}"));
        let trigger = Arc::new(AtomicBool::new(false));
        let cleanups = Arc::new(AtomicU32::new(0));
        let source = Builder::new(
            ep.clone(),
            config(),
            Config::default(),
            Panics {
                stage,
                trigger: trigger.clone(),
                cleanups: cleanups.clone(),
            },
        )
        .start()
        .unwrap();
        let c = connect(local::connect(&ep).unwrap().into_stream(), true).unwrap();
        trigger.store(true, Ordering::Release);
        if stage == 0 {
            c.input.as_ref().unwrap().send(Event::Text("panic".into())).unwrap();
        } else if stage == 3 {
            c.affordances.as_ref().unwrap().publish(Default::default()).unwrap();
        }
        wait(|| !trigger.load(Ordering::Acquire));
        wait(|| source.is_finished());
        let error = source.stop().unwrap_err();
        assert!(error.to_string().contains("producer callback panicked"));
        assert!(cleanups.load(Ordering::Acquire) > 0);
        assert!(local::connect(&ep).is_err());
        drop(c);
    }
}
// Review #57: a silent peer occupies the one worker slot. Additional peers are
// visibly rejected (connect error or disconnect), and stop interrupts the
// admitted peer's stalled read.
#[test]
fn connection_limit_rejects_peers_while_handshake_stalls() {
    let ep = endpoint("limit");
    let source = Builder::new(ep.clone(), config(), Config::default(), TestProducer(Arc::default()))
        .max_connections(1)
        .start()
        .unwrap();
    let first = local::connect(&ep).unwrap();
    // Closing an over-limit peer can race connect on macOS, returning EINVAL.
    // Either a connect error or a subsequent disconnect is visible rejection.
    if let Ok(second) = local::connect(&ep) {
        wait(|| !second.is_alive());
    }
    assert!(first.is_alive());
    source.stop().unwrap();
}

#[test]
fn recycling_scaled_frames_preserves_storage_and_logical_geometry() {
    for logical_width in [1., 3.] {
        scaled_recycling(logical_width);
    }
}
fn scaled_recycling(logical_width: f64) {
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    struct Scaled {
        width: Arc<AtomicU32>,
        returned: Arc<AtomicUsize>,
        bytes: Option<Vec<u8>>,
        pointer: usize,
        logical_width: f64,
    }
    impl Producer for Scaled {
        fn frame(&mut self) -> Option<Frame> {
            let width = self.width.load(Ordering::Acquire);
            if width == 0 {
                return None;
            }
            let mut bytes = self.bytes.take().expect("previous storage returned");
            assert_eq!(bytes.as_ptr() as usize, self.pointer);
            bytes.resize(width as usize * 4, 7);
            Some(Frame {
                descriptor: FrameDescriptor {
                    width,
                    height: 1,
                    stride: width * 4,
                    ..Default::default()
                },
                bytes,
            })
        }
        fn recycle(&mut self, frame: Frame) {
            assert_eq!(frame.bytes.as_ptr() as usize, self.pointer);
            self.bytes = Some(frame.bytes);
            self.returned.fetch_add(1, Ordering::Release);
        }
        fn input_size(&mut self, _: u32, _: u32) -> (f64, f64) {
            (self.logical_width, 1.)
        }
        fn execute(&mut self, _: Work) -> Outcome {
            Outcome::Executed
        }
    }
    let width = Arc::new(AtomicU32::new(0));
    let returned = Arc::new(AtomicUsize::new(0));
    // Both 1x1 and 2x1 fit this allocation, so replacement must reuse its pointer.
    let bytes = Vec::with_capacity(8);
    let pointer = bytes.as_ptr() as usize;
    let ep = endpoint(&format!("scaled-recycle-{logical_width}"));
    let source = Builder::new(
        ep.clone(),
        config(),
        Config {
            geometry: jackstay::input::Geometry {
                revision: 1,
                width: 1.,
                height: 1.,
            },
            ..Default::default()
        },
        Scaled {
            width: width.clone(),
            returned: returned.clone(),
            bytes: Some(bytes),
            pointer,
            logical_width,
        },
    )
    .start()
    .unwrap();
    let connected = connect(local::connect(&ep).unwrap().into_stream(), false).unwrap();
    let input = connected.input.unwrap();
    let mut setup = unsafe { CpuSetupClient::from_stream(connected.media) };
    let mut consumer = setup.attach(1).unwrap();
    width.store(1, Ordering::Release);
    wait(|| returned.load(Ordering::Acquire) >= 2);
    width.store(2, Ordering::Release);
    wait(|| setup.install_configuration(&mut consumer).unwrap().is_some());
    wait(|| matches!(consumer.acquire_latest(0).unwrap(), AcquireOutcome::Frame(f) if f.descriptor().width == 2));
    // Input remains in logical units even after replacement by a 2x buffer.
    wait(|| input.welcome().config.geometry.width == logical_width);
    assert_eq!(input.welcome().config.geometry.height, 1.);
    assert_eq!(input.welcome().config.geometry.revision, if logical_width == 1. { 1 } else { 2 });
    drop((input, consumer, setup));
    source.stop().unwrap();
}

#[test]
fn direct_arena_geometry_updates_without_copied_frames() {
    struct Direct {
        logical: Arc<Mutex<(f64, f64)>>,
        operations: Arc<Mutex<Vec<Operation>>>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl Producer for Direct {
        fn frame(&mut self) -> Option<Frame> {
            None
        }
        fn execute(&mut self, work: Work) -> Outcome {
            self.operations.lock().unwrap().push(work.operation);
            Outcome::Executed
        }
        fn input_geometry(&mut self) -> Option<(f64, f64)> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Some(*self.logical.lock().unwrap())
        }
    }
    let ep = endpoint("direct-geometry");
    let logical = Arc::new(Mutex::new((1., 1.)));
    let operations = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let source = Builder::new(
        ep.clone(),
        config(),
        Config {
            geometry: jackstay::input::Geometry {
                revision: 1,
                width: 1.,
                height: 1.,
            },
            ..Config::default()
        },
        Direct {
            logical: logical.clone(),
            operations: operations.clone(),
            calls: calls.clone(),
        },
    )
    .start()
    .unwrap();
    let c = connect(local::connect(&ep).unwrap().into_stream(), false).unwrap();
    let input = c.input.as_ref().unwrap();
    input
        .send(Event::Button {
            button: 1,
            action: jackstay::input::Action::Down,
            position: jackstay::input::Position { revision: 1, x: 0., y: 0. },
        })
        .unwrap();
    wait(|| {
        operations
            .lock()
            .unwrap()
            .iter()
            .any(|o| matches!(o, Operation::Event(Event::Button { .. })))
    });
    *logical.lock().unwrap() = (320., 240.);
    wait(|| input.welcome().config.geometry.width == 320.);
    assert_eq!(input.welcome().config.geometry.height, 240.);
    assert_eq!(input.welcome().config.geometry.revision, 2);
    wait(|| {
        operations.lock().unwrap().iter().any(|o| {
            matches!(
                o,
                Operation::Cleanup {
                    scope: jackstay::input::Scope::Pointer,
                    reason: jackstay::input::Reason::Geometry,
                    ..
                }
            )
        })
    });
    let start = calls.load(std::sync::atomic::Ordering::Relaxed);
    wait(|| calls.load(std::sync::atomic::Ordering::Relaxed) >= start + 6);
    assert_eq!(input.welcome().config.geometry.revision, 2);
    *logical.lock().unwrap() = (1., 1.);
    wait(|| input.welcome().config.geometry.revision == 3);
    drop(c);
    source.stop().unwrap();
}

#[test]
fn invalid_direct_geometry_and_callback_panic_end_the_pump() {
    struct Invalid(Option<(f64, f64)>);
    impl Producer for Invalid {
        fn frame(&mut self) -> Option<Frame> {
            None
        }
        fn execute(&mut self, _: Work) -> Outcome {
            Outcome::Executed
        }
        fn input_geometry(&mut self) -> Option<(f64, f64)> {
            Some(self.0.expect("geometry callback panic"))
        }
    }
    for (i, logical) in [Some((0., 0.)), Some((f64::NAN, 1.)), None].into_iter().enumerate() {
        let source = Builder::new(
            endpoint(&format!("invalid-direct-{i}")),
            config(),
            Config::default(),
            Invalid(logical),
        )
        .start()
        .unwrap();
        wait(|| source.is_finished());
        assert!(source.stop().is_err());
    }
}

#[test]
fn on_demand_source_sleeps_between_connections_and_stops_while_parked() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    #[derive(Default)]
    struct Counts {
        frames: AtomicUsize,
        closed: AtomicUsize,
    }
    struct Probe(Arc<Counts>);
    impl Producer for Probe {
        fn frame(&mut self) -> Option<Frame> {
            self.0.frames.fetch_add(1, Relaxed);
            None
        }
        fn execute(&mut self, _: Work) -> Outcome {
            unreachable!()
        }
        fn affordance(&mut self, event: jackstay::affordances::Event) {
            if matches!(event, jackstay::affordances::Event::Closed) {
                self.0.closed.fetch_add(1, Relaxed);
            }
        }
    }
    let counts = Arc::new(Counts::default());
    let ep = endpoint("park");
    let builder = || Builder::new(ep.clone(), config(), Config::default(), Probe(counts.clone()));
    assert!(builder().start_on_demand().is_err());
    let source = builder().without_input().max_connections(1).start_on_demand().unwrap();
    let frames = || counts.frames.load(Relaxed);
    let parked = || {
        thread::sleep(Duration::from_millis(50));
        let start = frames();
        thread::sleep(Duration::from_millis(80));
        assert_eq!(frames(), start);
    };
    wait(|| frames() > 0);
    parked();
    for cycle in 1..=2 {
        let start = frames();
        let stream = local::connect(&ep).unwrap().into_stream();
        let c = handshake::connect(stream)
            .unwrap()
            .select(
                &[Selected {
                    id: AFFORDANCES,
                    required: true,
                    write: false,
                    form: None,
                }],
                Mode::Cooperative,
            )
            .unwrap();
        wait(|| frames() >= start + 3);
        drop(c);
        wait(|| counts.closed.load(Relaxed) == cycle);
        parked();
    }
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || tx.send(source.stop()).unwrap());
    rx.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
}

#[test]
fn on_demand_successor_cannot_erase_a_pending_close() {
    use jackstay::affordances::{Event, Presentation, Snapshot};
    use std::sync::mpsc;

    struct Probe {
        report: mpsc::Sender<Event>,
        resume: mpsc::Receiver<()>,
    }
    impl Producer for Probe {
        fn frame(&mut self) -> Option<Frame> {
            None
        }
        fn execute(&mut self, _: Work) -> Outcome {
            unreachable!()
        }
        fn affordance(&mut self, event: Event) {
            let pause = matches!(&event, Event::Snapshot(Snapshot::Presentation(p)) if p.visible);
            self.report.send(event).unwrap();
            if pause {
                self.resume.recv_timeout(HANG).unwrap();
            }
        }
    }
    let ep = endpoint("handover");
    let (report, events) = mpsc::channel();
    let (resume, gate) = mpsc::channel();
    let source = Builder::new(ep.clone(), config(), Config::default(), Probe { report, resume: gate })
        .without_input()
        .max_connections(1)
        .start_on_demand()
        .unwrap();
    let viewer = || {
        handshake::connect(local::connect(&ep).unwrap().into_stream())?.select(
            &[Selected {
                id: AFFORDANCES,
                required: true,
                write: false,
                form: None,
            }],
            Mode::Cooperative,
        )
    };
    let first = viewer().unwrap();
    first.affordances.as_ref().unwrap().publish(Presentation::default()).unwrap();
    assert!(matches!(events.recv_timeout(HANG).unwrap(), Event::Snapshot(_)));
    drop(first);

    // Admission at a limit of one proves the accept thread reaped the
    // original peer while the pump was still in its presentation callback.
    let start = Instant::now();
    let second = loop {
        if let Ok(c) = viewer() {
            break c;
        }
        assert!(start.elapsed() < HANG);
        thread::sleep(Duration::from_millis(2));
    };
    let hidden = Presentation {
        visible: false,
        ..Default::default()
    };
    second.affordances.as_ref().unwrap().publish(hidden.clone()).unwrap();
    resume.send(()).unwrap();
    assert_eq!(events.recv_timeout(HANG).unwrap(), Event::Closed);
    assert_eq!(events.recv_timeout(HANG).unwrap(), Event::Snapshot(Snapshot::Presentation(hidden)));
    drop(second);
    assert_eq!(events.recv_timeout(HANG).unwrap(), Event::Closed);
    source.stop().unwrap();
}

// Native video tracks: CPU frames ring video's doorbell bit, and a replaced
// publication reaches attached consumers as an `updated` video notice.
/// A CPU publication offering explicit BGRA8 (unlike the default's empty
/// descriptor), standing in for a new device's forms.
struct Bgra(jackstay::acquisition::mirror::CpuMirror);
impl jackstay::acquisition::video::Video for Bgra {
    fn descriptor(&self) -> jackstay::handshake::video::Descriptor {
        use jackstay::handshake::{
            Form,
            video::{Descriptor, Format, Offered},
        };
        Descriptor {
            forms: vec![Offered {
                formats: vec![Format::Bgra8],
                ..Offered::new(Form::Cpu)
            }],
        }
    }
    fn serve(
        &self,
        media: local::Stream,
        form: jackstay::handshake::Form,
        bell: Option<jackstay::audio::VideoBell>,
    ) -> Result<(), jackstay::acquisition::video::ServeError> {
        jackstay::acquisition::video::Video::serve(&self.0, media, form, bell)
    }
}

#[test]
fn cpu_frames_ring_the_doorbell_and_a_replaced_video_is_announced() {
    use jackstay::{
        acquisition::{arena::ArenaProducer, mirror::CpuMirror, video::Video},
        handshake::{Form, Notice, video::Descriptor},
    };
    let ep = endpoint("doorbell");
    let source = Builder::new(ep.clone(), config(), Config::default(), TestProducer(Default::default()))
        .start()
        .unwrap();
    let mut c = connect(local::connect(&ep).unwrap().into_stream(), false).unwrap();
    let video = c.admissions.iter().position(|a| a.id == VIDEO).unwrap();
    assert_eq!(c.admissions[video].form, Some(Form::Cpu));
    let video_bit = 1 << video;
    let doorbell = c.doorbell.take().expect("video admitted with a doorbell");
    let mut setup = unsafe { CpuSetupClient::from_stream(c.media) };
    let consumer = setup.attach(1).unwrap();
    wait(|| doorbell.take() & video_bit != 0);
    wait(|| matches!(consumer.acquire_latest(0).unwrap(), AcquireOutcome::Frame(_)));

    let replacement = Arc::new(Bgra(CpuMirror::always(Arc::new(Mutex::new(ArenaProducer::new(config()).unwrap())))));
    source.replace_video(replacement.clone());
    let notice = c.tracks.next(HANG).unwrap().expect("an updated notice");
    let Notice::Updated { track } = notice else {
        panic!("expected an update, got {notice:?}")
    };
    assert_eq!(track.id, VIDEO);
    assert_eq!(Descriptor::decode(&track.descriptor).unwrap(), replacement.descriptor());
    // The admitted form keeps serving the old publication.
    assert!(!matches!(consumer.acquire_latest(0).unwrap(), AcquireOutcome::Closed));
    // A new connection is offered the new forms.
    let offered = handshake::connect(local::connect(&ep).unwrap().into_stream()).unwrap();
    let video = offered.offer().tracks.iter().find(|t| t.id == VIDEO).unwrap();
    assert_eq!(Descriptor::decode(&video.descriptor).unwrap(), replacement.descriptor());
    drop(offered);
    drop(c.input);
    drop(consumer);
    drop(setup);
    source.stop().unwrap();
}

#[test]
fn a_video_replaced_during_a_handshake_is_announced_once_it_completes() {
    use jackstay::{
        acquisition::{arena::ArenaProducer, mirror::CpuMirror, video::Video},
        handshake::{Notice, video::Descriptor},
    };
    let ep = endpoint("replaced-mid-handshake");
    let source = Builder::new(ep.clone(), config(), Config::default(), TestProducer(Default::default()))
        .start()
        .unwrap();
    // The offer arrives with the first publication's forms; the video is
    // replaced before this consumer selects.
    let offered = handshake::connect(local::connect(&ep).unwrap().into_stream()).unwrap();
    let replacement = Arc::new(Bgra(CpuMirror::always(Arc::new(Mutex::new(ArenaProducer::new(config()).unwrap())))));
    source.replace_video(replacement.clone());
    let selection = [
        Selected {
            id: VIDEO,
            required: true,
            write: false,
            form: None,
        },
        Selected {
            id: INPUT,
            required: true,
            write: true,
            form: None,
        },
    ];
    let mut c = offered.select(&selection, Mode::Cooperative).unwrap();
    let notice = c.tracks.next(HANG).unwrap().expect("an updated notice for the replacement");
    let Notice::Updated { track } = notice else {
        panic!("expected an update, got {notice:?}")
    };
    assert_eq!(track.id, VIDEO);
    assert_eq!(Descriptor::decode(&track.descriptor).unwrap(), replacement.descriptor());
    // Announced once.
    assert!(c.tracks.next(Duration::from_millis(200)).unwrap().is_none());
    drop(c);
    source.stop().unwrap();
}
