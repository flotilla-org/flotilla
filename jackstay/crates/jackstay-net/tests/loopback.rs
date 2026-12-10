//! End to end on one host: a synthetic CPU publication, the sender, a pair of
//! sockets standing in for the link, the receiver, and a viewer attached to
//! the republished source. Checks frame count, sizes, the source's sequence,
//! approximate pixel content (VP9 is lossy) and host-time timestamps.
#![cfg(all(unix, feature = "vp9"))]

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use jackstay::{
    acquisition::{
        arena::{AcquireOutcome, ArenaConsumer, Cancellation, WaitInterest},
        socket::CpuSetupClient,
    },
    handshake::{self, Selected},
    input::Mode,
    local,
    model::{PixelFormat, host_time_ns},
};
use jackstay_graph::{Chroma, Codec};
use jackstay_net::{
    link,
    receiver::{self, ReceiverConfig, ReceiverReport},
    sender::{self, SenderConfig, SenderReport},
};
use support::{mean_abs_diff, pattern};

mod support;

struct Link {
    stop: Arc<AtomicBool>,
    sender: JoinHandle<Result<SenderReport, link::Error>>,
    receiver: JoinHandle<Result<ReceiverReport, link::Error>>,
    published: local::Endpoint,
}

/// Sender and receiver joined by socket pairs; returns once the receiver has
/// bound the republished source.
fn link(endpoint: &local::Endpoint, name: &str, sender_config: SenderConfig) -> Link {
    link_with(
        endpoint,
        sender_config,
        ReceiverConfig::new(support::endpoint(&format!("{name}-out"))),
    )
}

fn link_with(endpoint: &local::Endpoint, sender_config: SenderConfig, receiver_config: ReceiverConfig) -> Link {
    let (media_a, media_b) = support::link_pair();
    let (control_a, control_b) = support::link_pair();
    let stop = Arc::new(AtomicBool::new(false));
    let sender = {
        let endpoint = endpoint.clone();
        let stop = stop.clone();
        std::thread::spawn(move || sender::run(&endpoint, media_a, control_a, sender_config, stop))
    };
    let (ready_tx, ready_rx) = mpsc::channel();
    let receiver = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            receiver::run(
                media_b,
                control_b,
                receiver_config,
                stop,
                Box::new(move |endpoint| ready_tx.send(endpoint.clone()).unwrap()),
            )
        })
    };
    let published = ready_rx
        .recv_timeout(Duration::from_secs(20))
        .expect("the receiver bound its source");
    Link {
        stop,
        sender,
        receiver,
        published,
    }
}

/// Attaches to a CPU publication's video track, as any viewer does.
fn view(endpoint: &local::Endpoint) -> (CpuSetupClient, ArenaConsumer) {
    let offered = handshake::connect(local::connect(endpoint).unwrap().into_stream()).unwrap();
    let video = offered.offer().tracks.iter().find(|t| t.kind == handshake::Kind::Video).unwrap().id;
    let connected = offered
        .select(
            &[Selected {
                id: video,
                required: true,
                write: false,
            }],
            Mode::Cooperative,
        )
        .unwrap();
    // SAFETY: this test made the connection and is its only user.
    let mut setup = unsafe { CpuSetupClient::from_stream(connected.media) };
    let consumer = setup.attach(1).unwrap();
    (setup, consumer)
}

struct Seen {
    frames: u64,
    worst_diff: f64,
}

/// Reads `want` frames from the republished source and checks each against
/// the size `size` gives for its sequence.
fn watch(consumer: &mut ArenaConsumer, size: impl Fn(u64) -> (u32, u32), want: u64, timeout: Duration) -> Seen {
    let cancellation = Cancellation::new().unwrap();
    let mut seen = Seen {
        frames: 0,
        worst_diff: 0.0,
    };
    let (mut last_cursor, mut last_sequence) = (0, 0);
    let started = Instant::now();
    while seen.frames < want {
        assert!(started.elapsed() < timeout, "only {} frames in {timeout:?}", seen.frames);
        let before = consumer.events();
        if let AcquireOutcome::Frame(lease) = consumer.acquire_latest(last_cursor).unwrap() {
            let d = *lease.descriptor();
            last_cursor = d.cursor;
            let (width, height) = size(d.sequence);
            assert_eq!((d.width, d.height, d.stride), (width, height, width * 4), "sequence {}", d.sequence);
            assert_eq!(d.pixel_format, PixelFormat::Bgra8Unorm as u32);
            assert!(d.sequence > last_sequence, "the source's sequence is kept, in order");
            last_sequence = d.sequence;
            // Same host, so the mapped time is close to now.
            let now = host_time_ns();
            assert!(
                d.timestamp_ns <= now + 50_000_000 && now - d.timestamp_ns < 2_000_000_000,
                "timestamp {} now {now}",
                d.timestamp_ns
            );
            let diff = mean_abs_diff(lease.bytes(), &pattern(width, height, d.sequence));
            assert!(diff < 8.0, "sequence {}: mean abs diff {diff}", d.sequence);
            seen.worst_diff = seen.worst_diff.max(diff);
            seen.frames += 1;
            continue;
        }
        let _ = consumer
            .wait(before, WaitInterest::DATA, &cancellation, Some(Duration::from_millis(50)))
            .unwrap();
    }
    seen
}

fn loopback(name: &str, offer_444: bool, chroma: Chroma) {
    let (width, height) = (640, 360);
    let (source, endpoint) = support::start(name, width, height);
    let mut sender_config = SenderConfig::default();
    sender_config.encoder.offer_444 = offer_444;
    let link = link(&endpoint, name, sender_config);

    let (setup, mut consumer) = view(&link.published);
    let seen = watch(&mut consumer, |_| (width, height), 30, Duration::from_secs(30));
    assert_eq!(seen.frames, 30);
    drop(consumer);
    drop(setup);

    link.stop.store(true, Ordering::Relaxed);
    let sent = link.sender.join().unwrap().unwrap();
    let received = link.receiver.join().unwrap().unwrap();
    let decision = received.decision.as_ref().unwrap();
    assert_eq!((decision.codec, decision.chroma), (Codec::Vp9, chroma));
    assert_eq!(sent.decision.as_ref().unwrap().chroma, chroma);
    assert!(received.frames_republished >= 30, "{received:?}");
    assert_eq!(received.decode_errors, 0);
    assert!(received.clock.is_some(), "a clock pong was answered");
    assert!(local::connect(&link.published).is_err(), "the receiver withdraws its source");
    source.stop().unwrap();
}

#[test]
fn loopback_420() {
    loopback("loop420", false, Chroma::Subsampled);
}

#[test]
fn loopback_444_when_both_ends_offer_it() {
    loopback("loop444", true, Chroma::Full);
}

/// The source changes size mid-stream: the sender makes a new encoder and
/// keyframe, and the receiver's arena follows, so the viewer sees both sizes.
#[test]
fn a_size_change_crosses_the_link() {
    let synthetic = support::Synthetic {
        width: 320,
        height: 192,
        next: 0,
        last: None,
        resize: Some((40, 480, 256)),
    };
    let size = |sequence| if sequence >= 40 { (480, 256) } else { (320, 192) };
    let (source, endpoint) = support::start_with("loopresize", synthetic);
    let link = link(&endpoint, "loopresize", SenderConfig::default());
    let (mut setup, mut consumer) = view(&link.published);
    let started = Instant::now();
    let mut seen_large = false;
    let mut last_cursor = 0;
    let mut cancellation = None;
    while !seen_large {
        assert!(started.elapsed() < Duration::from_secs(30), "the new size never arrived");
        let before = consumer.events();
        match consumer.acquire_latest(last_cursor).unwrap() {
            AcquireOutcome::Frame(lease) => {
                let d = *lease.descriptor();
                last_cursor = d.cursor;
                assert_eq!((d.width, d.height), size(d.sequence), "sequence {}", d.sequence);
                let diff = mean_abs_diff(lease.bytes(), &pattern(d.width, d.height, d.sequence));
                assert!(diff < 8.0, "sequence {}: mean abs diff {diff}", d.sequence);
                seen_large = d.width == 480;
            }
            AcquireOutcome::Reconfiguration => {
                consumer.relinquish_configuration();
                setup.install_configuration(&mut consumer).unwrap();
            }
            _ => {
                let c = cancellation.get_or_insert_with(|| Cancellation::new().unwrap());
                let _ = consumer
                    .wait(before, WaitInterest::ALL, c, Some(Duration::from_millis(50)))
                    .unwrap();
            }
        }
    }
    drop(consumer);
    drop(setup);
    link.stop.store(true, Ordering::Relaxed);
    let sent = link.sender.join().unwrap().unwrap();
    let received = link.receiver.join().unwrap().unwrap();
    assert_eq!(sent.reconfigurations, 1, "{sent:?}");
    assert!(sent.keyframes >= 2 && received.configurations >= 2, "{sent:?} {received:?}");
    assert_eq!(received.decode_errors, 0);
    source.stop().unwrap();
}

/// Measures a 1280x720 synthetic at 60 frames a second through the link.
/// Run it optimised: `cargo test -p jackstay-net --features vp9 --release
/// --test loopback -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, not a check"]
fn loopback_1280x720_numbers() {
    let (width, height) = (1280, 720);
    let (source, endpoint) = support::start("loop720", width, height);
    let link = link(&endpoint, "loop720", SenderConfig::default());
    let (setup, mut consumer) = view(&link.published);
    let _warmup = watch(&mut consumer, |_| (width, height), 10, Duration::from_secs(30));
    let started = Instant::now();
    let seen = watch(&mut consumer, |_| (width, height), 300, Duration::from_secs(60));
    let elapsed = started.elapsed();
    drop(consumer);
    drop(setup);
    link.stop.store(true, Ordering::Relaxed);
    let sent = link.sender.join().unwrap().unwrap();
    let received = link.receiver.join().unwrap().unwrap();
    println!(
        "1280x720: {} frames viewed in {:.2}s = {:.1} fps; sender {} frames, {} bytes, {:.0} bytes/frame, \
         {} keyframes, {} dropped at sender; receiver {} published, {} skipped; worst mean abs diff {:.2}",
        seen.frames,
        elapsed.as_secs_f64(),
        seen.frames as f64 / elapsed.as_secs_f64(),
        sent.frames_sent,
        sent.bytes_sent,
        sent.bytes_sent as f64 / sent.frames_sent.max(1) as f64,
        sent.keyframes,
        sent.frames_dropped_at_sender,
        received.frames_republished,
        received.frames_skipped,
        seen.worst_diff,
    );
    source.stop().unwrap();
}
