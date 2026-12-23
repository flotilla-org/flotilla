//! The receiver against a sender played by hand, to steer it into the cases
//! a well-behaved sender rarely produces: a frame before any configuration,
//! a sequence gap, an undecodable frame, an absurd size and a broken link. Each wait for a keyframe sends
//! one request, and decoding resumes at the next keyframe.
#![cfg(all(unix, feature = "vp9"))]

use std::{
    io::{ErrorKind, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};

use jackstay::{acquisition::arena::FrameDescriptor, model::PixelFormat};
use jackstay_graph::{Chroma, ChromaPolicy, Codec};
use jackstay_net::{
    link::{self, Socket},
    receiver::{self, ReceiverConfig, ReceiverReport},
    vp9::{self, Encoder, EncoderConfig},
    wire::{self, CodecConfig, FrameBody, Hello, Kind, Message, Op, Rect, Role, WireError, flags},
};
use support::pattern;

mod support;

const W: u32 = 160;
const H: u32 = 96;

fn frame(seq: u64, access_unit: Vec<u8>, keyframe: bool) -> Message {
    let descriptor = FrameDescriptor {
        sequence: seq,
        width: W,
        height: H,
        stride: W * 4,
        pixel_format: PixelFormat::Bgra8Unorm as u32,
        ..Default::default()
    };
    let body = FrameBody {
        descriptor,
        ops: vec![Op::Video {
            rect: Rect {
                x: 0,
                y: 0,
                width: W,
                height: H,
            },
            stream_id: 1,
            plane_mask: 0,
            access_unit,
        }],
    };
    let mut m = Message::new(Kind::Frame, seq, body.encode());
    m.header.flags = if keyframe {
        flags::KEYFRAME | flags::CONFIG_CHANGED
    } else {
        flags::DISCARDABLE
    };
    m
}

fn config() -> Message {
    wire::json_message(
        Kind::CodecConfig,
        0,
        &CodecConfig {
            codec: Codec::Vp9,
            chroma: Chroma::Subsampled,
            full_range: false,
            bit_depth: 8,
            width: W,
            height: H,
            profile: EncoderConfig::profile(Chroma::Subsampled).into(),
            colour: (1, 13, 1),
            parameter_sets: Vec::new(),
        },
    )
    .unwrap()
}

/// Only ends a test that hangs.
const HANG: Duration = Duration::from_secs(60);

/// A receiver on socket pairs, with the far ends played by the test.
struct Harness {
    published: jackstay::local::Endpoint,
    far_media: Socket,
    requests: mpsc::Receiver<()>,
    receiver: JoinHandle<Result<ReceiverReport, link::Error>>,
    control_reader: JoinHandle<()>,
    stop: Arc<AtomicBool>,
}

impl Harness {
    fn start(name: &str) -> Self {
        let published = support::endpoint(&format!("recv-{name}"));
        let (media, far_media) = support::link_pair();
        let (control, mut far_control) = support::link_pair();
        let stop = Arc::new(AtomicBool::new(false));
        let receiver = {
            let stop = stop.clone();
            let config = ReceiverConfig::new(published.clone());
            std::thread::spawn(move || receiver::run(media, control, config, stop, Box::new(|_| {})))
        };

        // Our hello first, as a sender's; then the receiver's, the target and pings.
        wire::json_message(
            Kind::Hello,
            0,
            &Hello {
                role: Role::Egress,
                protocol_version: wire::VERSION,
                capabilities: vp9::capabilities(&EncoderConfig::default()),
                chroma_policy: ChromaPolicy::Prefer444,
                input: false,
            },
        )
        .unwrap()
        .write_to(&mut far_control)
        .unwrap();
        let hello = Message::read_from(&mut far_control).unwrap().unwrap();
        assert_eq!(wire::json_body::<Hello>(&hello).unwrap().role, Role::Ingress);
        let (requests_tx, requests) = mpsc::channel();
        let control_reader = std::thread::spawn(move || {
            while let Ok(Some(m)) = Message::read_from(&mut far_control) {
                if m.header.kind == Kind::KeyframeRequest {
                    requests_tx.send(()).unwrap();
                }
            }
        });
        Self {
            published,
            far_media,
            requests,
            receiver,
            control_reader,
            stop,
        }
    }

    fn send(&mut self, message: &Message) {
        message.write_to(&mut self.far_media).unwrap();
    }

    /// Exactly `n` requests come: each is waited for, however long it takes, then no other is seen.
    fn expect_requests(&self, n: usize) {
        for got in 0..n {
            assert!(self.requests.recv_timeout(HANG).is_ok(), "{got} of {n} keyframe requests");
        }
        assert!(
            self.requests.recv_timeout(Duration::from_millis(300)).is_err(),
            "more than {n} keyframe requests"
        );
    }

    /// Closes the media link and returns the run's result.
    fn finish(self) -> Result<ReceiverReport, link::Error> {
        drop(self.far_media);
        let result = self.receiver.join().unwrap();
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.control_reader.join();
        assert!(self.requests.try_recv().is_err(), "a keyframe request nobody expected");
        assert!(jackstay::local::connect(&self.published).is_err(), "the source is withdrawn");
        result
    }
}

fn encoder() -> impl FnMut(u64, bool) -> Message {
    let mut encoder = Encoder::new(W, H, Chroma::Subsampled, &EncoderConfig::default()).unwrap();
    move |seq: u64, key: bool| {
        let px = pattern(W, H, seq);
        let p = encoder
            .encode(&px, W * 4, PixelFormat::Bgra8Unorm as u32, seq * 16_666_667, key)
            .unwrap()
            .remove(0);
        assert_eq!(p.keyframe, key);
        frame(seq, p.data, key)
    }
}

#[test]
fn gaps_and_bad_frames_each_ask_for_one_keyframe() {
    let mut h = Harness::start("gaps");
    let mut encode = encoder();

    // A delta before any configuration is skipped and asks for a keyframe.
    let early = encode(1, true);
    let mut early_delta = early.clone();
    early_delta.header.flags = flags::DISCARDABLE;
    h.send(&early_delta);
    h.expect_requests(1);

    // Configure and decode a keyframe and two deltas.
    h.send(&config());
    h.send(&encode(2, true));
    h.send(&encode(3, false));
    h.send(&encode(4, false));
    h.expect_requests(0);

    // Seq 5 never arrives: 6 and 7 are skipped with one request between them.
    let _lost = encode(5, false);
    h.send(&encode(6, false));
    h.send(&encode(7, false));
    h.expect_requests(1);

    // The keyframe resumes decoding; then an undecodable frame asks again.
    h.send(&config());
    h.send(&encode(8, true));
    h.send(&encode(9, false));
    h.send(&frame(10, vec![0xff; 40], false));
    h.expect_requests(1);
    h.send(&encode(11, false));
    h.send(&config());
    h.send(&encode(12, true));
    h.expect_requests(0);

    let report = h.finish().unwrap();
    // Decoded: 2, 3, 4, 8, 9, 12. Skipped: 1 (no configuration), 6, 7, 11.
    assert_eq!(report.frames_received, 11);
    assert_eq!(report.frames_decoded, 6, "{report:?}");
    assert_eq!(report.frames_republished, 6, "{report:?}");
    assert_eq!(report.frames_skipped, 4, "{report:?}");
    assert_eq!(report.decode_errors, 1);
    assert_eq!(report.keyframe_requests, 3);
    assert_eq!(report.ended, "media link closed");
}

/// A keyframe before any configuration cannot be decoded, so the wait for
/// a keyframe goes on: a delta after the configuration is skipped, not
/// decoded against nothing, and the one request stands.
#[test]
fn a_keyframe_before_the_configuration_keeps_the_wait() {
    let mut h = Harness::start("keyfirst");
    let mut encode = encoder();
    h.send(&encode(1, true));
    h.expect_requests(1);
    // Configured now, but the delta still has no keyframe to follow.
    h.send(&config());
    h.send(&encode(2, false));
    h.send(&config());
    h.send(&encode(3, true));
    h.send(&encode(4, false));
    h.expect_requests(0);
    let report = h.finish().unwrap();
    assert_eq!(report.frames_skipped, 2, "{report:?}");
    assert_eq!(report.frames_decoded, 2, "{report:?}");
    assert_eq!(report.decode_errors, 0, "{report:?}");
    assert_eq!(report.keyframe_requests, 1);
}

/// A configuration the receiver will not publish ends the run with an
/// error rather than an overflow or an outsized arena.
#[test]
fn an_oversized_configuration_is_refused() {
    let mut h = Harness::start("huge");
    let mut huge = config();
    let mut cfg: CodecConfig = wire::json_body(&huge).unwrap();
    cfg.width = u32::MAX;
    cfg.height = u32::MAX;
    huge = wire::json_message(Kind::CodecConfig, 0, &cfg).unwrap();
    h.send(&huge);
    let err = h.finish().unwrap_err();
    assert!(err.to_string().contains("is not a size this receiver republishes"), "{err}");
}

/// A media link that fails mid-stream still yields the report so far.
#[test]
fn a_failed_media_link_keeps_the_report() {
    let mut h = Harness::start("broken");
    let mut encode = encoder();
    h.send(&config());
    h.send(&encode(1, true));
    h.expect_requests(0);
    h.far_media.write_all(&[0xab; wire::HEADER_LEN]).unwrap();
    let report = h.finish().unwrap();
    assert_eq!(report.frames_decoded, 1, "{report:?}");
    assert!(report.ended.starts_with("media link failed"), "{report:?}");
}

/// Wire v1 frames carry exactly one video op; a frame with two is refused
/// like an undecodable one, and the next keyframe resumes decoding.
#[test]
fn a_frame_without_exactly_one_video_op_is_refused() {
    let mut h = Harness::start("twoops");
    let mut encode = encoder();
    h.send(&config());
    let key = encode(1, true);
    let mut body = FrameBody::decode(&key.body).unwrap();
    body.ops.push(body.ops[0].clone());
    let mut doubled = Message::new(Kind::Frame, 1, body.encode());
    doubled.header = key.header;
    h.send(&doubled);
    h.expect_requests(1);
    h.send(&config());
    h.send(&encode(2, true));
    h.expect_requests(0);
    let report = h.finish().unwrap();
    assert_eq!((report.decode_errors, report.frames_decoded), (1, 1), "{report:?}");
}

/// A peer that never says hello cannot outlast a stop: the scope's watcher
/// shuts the link, and the run ends at once rather than at the hello timeout.
#[test]
fn a_stop_ends_the_wait_for_a_silent_peer() {
    let (media, _far_media) = support::link_pair();
    let (control, _far_control) = support::link_pair();
    let stop = Arc::new(AtomicBool::new(false));
    let receiver = {
        let stop = stop.clone();
        let config = ReceiverConfig::new(support::endpoint("recv-silent"));
        std::thread::spawn(move || receiver::run(media, control, config, stop, Box::new(|_| {})))
    };
    std::thread::sleep(Duration::from_millis(100));
    stop.store(true, Ordering::Relaxed);
    let error = receiver.join().unwrap().expect_err("no hello, no decision");
    // Waiting the hello out would end in its timeout instead.
    let timed_out = |error: &std::io::Error| matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
    match &error {
        link::Error::NoHello => {}
        link::Error::Io(error) | link::Error::Wire(WireError::Io(error)) if !timed_out(error) => {}
        _ => panic!("the stop did not end the wait: {error}"),
    }
}
