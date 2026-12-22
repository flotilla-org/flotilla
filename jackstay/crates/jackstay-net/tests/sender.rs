//! The sender against a synthetic CPU publication, with this test playing
//! the receiving half by hand: the hello and decision, codec configuration
//! before keyframes, decodable frames that match the source, keyframe
//! requests and clock pings.
#![cfg(all(unix, feature = "vp9"))]

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use jackstay_graph::{Chroma, ChromaPolicy, Codec};
use jackstay_net::{
    convert::Rgb,
    sender::{self, SenderConfig},
    vp9::{self, Decoder, EncoderConfig},
    wire::{self, ClockPing, ClockPong, CodecConfig, FrameBody, Hello, Kind, Message, Op, Role, flags},
};
use support::{mean_abs_diff, pattern};

mod support;

/// Reads the sender's hello and answers as the receiving half.
fn answer_hello(far_control: &mut jackstay_net::link::Socket) {
    let hello = Message::read_from(far_control).unwrap().unwrap();
    assert_eq!(hello.header.kind, Kind::Hello);
    let hello: Hello = wire::json_body(&hello).unwrap();
    assert_eq!(hello.role, Role::Egress);
    assert!(hello.capabilities.vp9_420_software && !hello.capabilities.vp9_444_software);
    wire::json_message(
        Kind::Hello,
        0,
        &Hello {
            role: Role::Ingress,
            protocol_version: wire::VERSION,
            capabilities: vp9::capabilities(&EncoderConfig::default()),
            chroma_policy: ChromaPolicy::Prefer444,
            input: false,
        },
    )
    .unwrap()
    .write_to(far_control)
    .unwrap();
}

#[test]
fn sends_decodable_vp9_and_answers_control() {
    let (width, height) = (320, 192);
    let (source, endpoint) = support::start("sender", width, height);

    let (media, mut far_media) = support::link_pair();
    let (control, mut far_control) = support::link_pair();
    let stop = Arc::new(AtomicBool::new(false));
    let sender = {
        let endpoint = endpoint.clone();
        let stop = stop.clone();
        std::thread::spawn(move || sender::run(&endpoint, media, control, SenderConfig::default(), stop))
    };

    answer_hello(&mut far_control);
    // A clock ping is answered on the control stream.
    Message::new(Kind::ClockPing, 1, ClockPing { t1: 42 }.encode())
        .write_to(&mut far_control)
        .unwrap();
    let pong = Message::read_from(&mut far_control).unwrap().unwrap();
    assert_eq!(pong.header.kind, Kind::ClockPong);
    let pong = ClockPong::decode(&pong.body).unwrap();
    assert_eq!(pong.t1, 42);
    assert!(pong.t3 >= pong.t2);

    let mut decoder = Decoder::new(1).unwrap();
    let mut pixels = Vec::new();
    let mut config: Option<CodecConfig> = None;
    let (mut decoded_frames, mut keyframes, mut last_seq, mut requests) = (0, 0, 0, 0);
    let mut waiting_for_key = false;
    let mut awaiting_requested = false;
    let started = Instant::now();
    // Reads until 40 frames decoded and the requested keyframe has come.
    // How many frames are already in flight when the request lands depends
    // on the host's load, so only its arrival is checked.
    while decoded_frames < 40 || awaiting_requested {
        assert!(started.elapsed() < Duration::from_secs(60), "too slow: {decoded_frames} frames");
        let m = Message::read_from(&mut far_media).unwrap().unwrap();
        match m.header.kind {
            Kind::CodecConfig => config = Some(wire::json_body(&m).unwrap()),
            Kind::Frame => {
                let key = m.header.flags & flags::KEYFRAME != 0;
                assert!(m.header.seq > last_seq, "sequence increases");
                let gap = last_seq != 0 && m.header.seq != last_seq + 1;
                last_seq = m.header.seq;
                if key {
                    keyframes += 1;
                    waiting_for_key = false;
                    let c = config.take().expect("a configuration precedes every keyframe");
                    assert_eq!(
                        (c.codec, c.chroma, c.width, c.height),
                        (Codec::Vp9, Chroma::Subsampled, width, height)
                    );
                    assert!(m.header.flags & flags::CONFIG_CHANGED != 0);
                    awaiting_requested = false;
                } else {
                    assert!(m.header.flags & flags::DISCARDABLE != 0);
                    if gap || waiting_for_key {
                        // The sender dropped a delta under pressure (a slow
                        // test host): ask for a keyframe, as a receiver does.
                        if !waiting_for_key {
                            Message::new(Kind::KeyframeRequest, 2, Vec::new())
                                .write_to(&mut far_control)
                                .unwrap();
                            requests += 1;
                        }
                        waiting_for_key = true;
                        continue;
                    }
                }
                let body = FrameBody::decode(&m.body).unwrap();
                assert_eq!(m.header.timestamp_ns, body.descriptor.timestamp_ns);
                let Op::Video { access_unit, rect, .. } = &body.ops[0];
                assert_eq!((rect.width, rect.height), (width, height));
                let decoded = decoder.decode(access_unit, Rgb::Bgra, &mut pixels).unwrap().unwrap();
                assert_eq!((decoded.width, decoded.height), (width, height));
                let diff = mean_abs_diff(&pixels, &pattern(width, height, body.descriptor.sequence));
                assert!(diff < 6.0, "source sequence {}: diff {diff}", body.descriptor.sequence);
                decoded_frames += 1;
                if decoded_frames == 10 {
                    Message::new(Kind::KeyframeRequest, 2, Vec::new())
                        .write_to(&mut far_control)
                        .unwrap();
                    requests += 1;
                    awaiting_requested = true;
                }
            }
            other => panic!("unexpected {other:?} on media"),
        }
    }
    assert!(keyframes >= 2, "the first frame and the requested one");

    stop.store(true, Ordering::Relaxed);
    let report = sender.join().unwrap().unwrap();
    assert!(report.keyframe_requests >= 1 && report.keyframe_requests <= requests, "{report:?}");
    assert!(report.frames_sent >= 40 && report.keyframes >= 2, "{report:?}");
    assert_eq!(report.decision.unwrap().codec, Codec::Vp9);
    source.stop().unwrap();
}

/// Shrinks a socket's kernel buffers so a slow reader backs the writer up.
fn small_buffers(socket: &std::os::unix::net::UnixStream) {
    use std::os::fd::AsRawFd;
    let size: libc::c_int = 4096;
    for option in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
        // SAFETY: a valid descriptor and an int-sized option value.
        let rc = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                (&raw const size).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        assert_eq!(rc, 0, "setsockopt: {}", std::io::Error::last_os_error());
    }
}

/// A link slower than the source: the sender skips source frames before
/// encoding, so every frame that arrives is the next in sequence, no
/// keyframe beyond the first is needed, and each one decodes.
#[test]
fn a_slow_link_skips_source_frames_instead_of_encoded_ones() {
    let (width, height) = (320, 192);
    let published = Arc::new(AtomicU64::new(0));
    let synthetic = support::Synthetic {
        width,
        height,
        next: 0,
        last: None,
        resize: None,
        text: Arc::default(),
        published: published.clone(),
    };
    let (source, endpoint) = support::start_with("sender-slow", synthetic);

    let (media, far_media) = std::os::unix::net::UnixStream::pair().unwrap();
    small_buffers(&media);
    small_buffers(&far_media);
    let (media, mut far_media): (jackstay_net::link::Socket, jackstay_net::link::Socket) = (media.into(), far_media.into());
    let (control, mut far_control) = support::link_pair();
    let stop = Arc::new(AtomicBool::new(false));
    let sender = {
        let endpoint = endpoint.clone();
        let stop = stop.clone();
        std::thread::spawn(move || sender::run(&endpoint, media, control, SenderConfig::default(), stop))
    };
    answer_hello(&mut far_control);

    let mut decoder = Decoder::new(1).unwrap();
    let mut pixels = Vec::new();
    let (mut frames, mut keyframes, mut last_seq) = (0, 0, 0);
    let started = Instant::now();
    // This reader takes one frame for every three the source publishes, however fast that is.
    while frames < 30 {
        assert!(started.elapsed() < Duration::from_secs(60), "too slow: {frames} frames");
        let m = Message::read_from(&mut far_media).unwrap().unwrap();
        if m.header.kind != Kind::Frame {
            continue;
        }
        assert!(
            last_seq == 0 || m.header.seq == last_seq + 1,
            "gap after {last_seq}: {}",
            m.header.seq
        );
        last_seq = m.header.seq;
        keyframes += u32::from(m.header.flags & flags::KEYFRAME != 0);
        let body = FrameBody::decode(&m.body).unwrap();
        let Op::Video { access_unit, .. } = &body.ops[0];
        decoder.decode(access_unit, Rgb::Bgra, &mut pixels).unwrap().unwrap();
        let diff = mean_abs_diff(&pixels, &pattern(width, height, body.descriptor.sequence));
        assert!(diff < 6.0, "source sequence {}: diff {diff}", body.descriptor.sequence);
        frames += 1;
        let next = published.load(Ordering::Acquire) + 3;
        while published.load(Ordering::Acquire) < next {
            assert!(started.elapsed() < Duration::from_secs(60), "the source stopped publishing");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert_eq!(keyframes, 1, "only the first frame is a keyframe");

    stop.store(true, Ordering::Relaxed);
    let report = sender.join().unwrap().unwrap();
    assert_eq!(report.frames_dropped_at_sender, 0, "{report:?}");
    assert!(report.waits_for_link > 0, "{report:?}");
    source.stop().unwrap();
}
