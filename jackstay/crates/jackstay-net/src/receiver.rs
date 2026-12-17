//! The receiving half: decodes what arrives over the link and republishes it
//! as a local Jackstay CPU source.
//!
//! The link's peer speaks first: its hello, then ours, then both sides run
//! the same codec decision. The republished source is a `jackstay-producer`
//! source at a Jackstay endpoint, started when the first codec configuration
//! arrives and sized from it; consumers attach to it exactly as they would to
//! katzensteg or Porthole. The decoder fills a newest-frame slot that the
//! source's pump takes from, so a slow pump drops stale frames rather than
//! holding up the link.
//!
//! When the sending half says it relays input and [`ReceiverConfig::input`]
//! allows it, controllers admitted on the republished source's input track
//! are relayed raw over the control connection ([`crate::input_relay`]) to
//! the original source, which decides admission. Otherwise the source refuses
//! input events as unsupported.
//!
//! Frames wait for a keyframe after a start, a sequence gap or a decode
//! error, and each wait sends one keyframe request. Republished frames keep
//! the source's sequence and carry its timestamp mapped onto this host's
//! clock by the ping estimate (or this host's time until the first pong).
//!
//! Threads: the caller's thread reads media and decodes (libvpx is
//! synchronous); a control writer sends the target, pings once a second and
//! forwards keyframe requests; a control reader takes the pongs.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use jackstay::{
    acquisition::arena::{ArenaConfig, FrameDescriptor},
    input::{self, Operation, Outcome, Work},
    local::Endpoint,
    model::{ColorSpace, DamageKind, FrameSyncKind, PayloadKind, PixelFormat},
};
use jackstay_graph::{ChromaPolicy, Codec, CodecCapabilities, CodecDecision, Target, decide};
use jackstay_producer::{Builder, Frame, Producer, Source};

use crate::{
    clock::{ClockEstimator, Estimate, Sample},
    convert::Rgb,
    input_relay::InputRelay,
    link::{Error, Socket},
    scope::Scope,
    vp9::Decoder,
    wire::{self, CodecConfig, FrameBody, Hello, Kind, Message, Op, Role, flags},
};

/// The largest width or height republished; VP9 allows 65536, but a frame
/// that size would be 16 GiB of BGRA.
pub const MAX_DIMENSION: u32 = 16384;

/// Bytes in a `width` x `height` BGRA frame, refusing an empty or oversized
/// one. Sizes come from the peer, so nothing here may overflow.
pub fn frame_bytes(width: u32, height: u32) -> Result<usize, Error> {
    let size = Error::Size { width, height };
    if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(size);
    }
    (width as usize)
        .checked_mul(4)
        .and_then(|row| row.checked_mul(height as usize))
        .ok_or(size)
}

#[derive(Debug, Clone)]
pub struct ReceiverConfig {
    /// Where to republish. Its name is also the offer's source label.
    pub publish: Endpoint,
    pub chroma_policy: ChromaPolicy,
    /// Sent to the peer once, at the start.
    pub target: Target,
    /// The republished arena; its payload capacity comes from the stream.
    pub arena: ArenaConfig,
    /// Offer 4:4:4 (VP9 profile 1). The sender must offer it too.
    pub accept_444: bool,
    pub decoder_threads: u32,
    /// Relay input when the sender relays it.
    pub input: bool,
    /// Controllers relayed at once; more are refused.
    pub input_streams: usize,
}

impl ReceiverConfig {
    #[must_use]
    pub fn new(publish: Endpoint) -> Self {
        Self {
            publish,
            chroma_policy: ChromaPolicy::Prefer444,
            target: Target {
                holding: Some(2),
                ..Target::default()
            },
            arena: ArenaConfig {
                resource_capacity: 8,
                retained_history: 2,
                producer_reserve: 1,
                payload_capacity: 0,
                memory_budget: 512 * 1024 * 1024,
                max_incarnations: 4,
                drain_timeout: Duration::from_secs(5),
            },
            accept_444: true,
            decoder_threads: std::thread::available_parallelism().map_or(2, |n| n.get().min(4)) as u32,
            input: true,
            input_streams: crate::input_relay::MAX_STREAMS,
        }
    }

    fn capabilities(&self) -> CodecCapabilities {
        CodecCapabilities {
            vp9_420_software: true,
            vp9_444_software: self.accept_444,
            ..CodecCapabilities::default()
        }
    }
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReceiverReport {
    pub decision: Option<CodecDecision>,
    pub frames_received: u64,
    pub frames_decoded: u64,
    /// Decoded frames handed to the republished source.
    pub frames_republished: u64,
    /// Decoded frames replaced by a newer one before the source took them.
    pub frames_superseded: u64,
    /// Frames skipped while waiting for a keyframe.
    pub frames_skipped: u64,
    pub decode_errors: u64,
    pub keyframe_requests: u64,
    pub configurations: u64,
    pub bytes_received: u64,
    /// Whether input was relayed, the controllers relayed, and bytes each way.
    pub input: bool,
    pub input_streams_opened: u64,
    pub input_bytes_to_link: u64,
    pub input_bytes_from_link: u64,
    pub clock: Option<Estimate>,
    /// Why the media loop ended.
    pub ended: String,
}

/// The newest decoded frame, and spent buffers to decode the next into.
#[derive(Default)]
struct Slot {
    newest: Option<Frame>,
    spare: Vec<Vec<u8>>,
}

/// The republished source's producer: hands the source the newest frame.
struct Republisher(Arc<Mutex<Slot>>);

impl Producer for Republisher {
    fn frame(&mut self) -> Option<Frame> {
        self.0.lock().expect("slot poisoned").newest.take()
    }

    fn recycle(&mut self, frame: Frame) {
        let mut slot = self.0.lock().expect("slot poisoned");
        if slot.spare.len() < 2 {
            slot.spare.push(frame.bytes);
        }
    }

    fn execute(&mut self, work: Work) -> Outcome {
        match work.operation {
            Operation::Cleanup { .. } => Outcome::Executed,
            Operation::Event(_) => Outcome::Unsupported,
        }
    }
}

/// The decision, and whether the sender relays input.
fn exchange_hello(control: &mut Socket, config: &ReceiverConfig) -> Result<(CodecDecision, bool), Error> {
    let mine = config.capabilities();
    let hello = Hello {
        role: Role::Ingress,
        protocol_version: wire::VERSION,
        capabilities: mine,
        chroma_policy: config.chroma_policy,
        input: false,
    };
    let peer = wire::exchange_hello(control, &hello, false)?;
    // Both ends decide with the sender's policy, so they agree.
    let decision = decide(peer.chroma_policy, peer.capabilities, mine)?;
    if decision.codec != Codec::Vp9 {
        return Err(Error::Codec(decision.codec));
    }
    Ok((decision, peer.input))
}

/// Sends the target, then a clock ping once a second and each keyframe request.
fn control_writer(
    writer: Arc<Mutex<Socket>>,
    target: Target,
    pending_ping: Arc<Mutex<Option<u64>>>,
    keyframe_requests: mpsc::Receiver<()>,
    stop: Arc<AtomicBool>,
) {
    let mut seq = 0u64;
    let mut send = |kind: Kind, body: Vec<u8>| {
        seq += 1;
        let mut writer = writer.lock().expect("control writer poisoned");
        Message::new(kind, seq, body).write_to(&mut *writer).is_ok()
    };
    let Ok(target) = serde_json::to_vec(&target) else { return };
    if !send(Kind::Target, target) {
        stop.store(true, Ordering::Relaxed);
        return;
    }
    let mut last_ping: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        if last_ping.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            last_ping = Some(Instant::now());
            let t1 = crate::host_now_ns();
            *pending_ping.lock().expect("ping poisoned") = Some(t1);
            if !send(Kind::ClockPing, wire::ClockPing { t1 }.encode()) {
                break;
            }
        }
        match keyframe_requests.recv_timeout(Duration::from_millis(50)) {
            Ok(()) => {
                if !send(Kind::KeyframeRequest, Vec::new()) {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    stop.store(true, Ordering::Relaxed);
}

/// Reads the peer's control messages: clock pongs feed the estimator and
/// relayed input goes to the relay.
fn control_reader(
    mut reader: Socket,
    pending_ping: Arc<Mutex<Option<u64>>>,
    clock: Arc<Mutex<ClockEstimator>>,
    relay: Option<Arc<InputRelay>>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Relaxed) {
        let Ok(Some(m)) = Message::read_from(&mut reader) else { break };
        if m.header.kind == Kind::ClockPong {
            let t4 = crate::host_now_ns();
            let Ok(pong) = wire::ClockPong::decode(&m.body) else { continue };
            if pending_ping.lock().expect("ping poisoned").take() == Some(pong.t1) {
                clock.lock().expect("clock poisoned").add(Sample {
                    t1: pong.t1,
                    t2: pong.t2,
                    t3: pong.t3,
                    t4,
                });
            }
        } else if m.header.kind == Kind::Input
            && let Some(relay) = &relay
        {
            relay.on_message(&m);
        }
    }
    stop.store(true, Ordering::Relaxed);
}

/// The single video op of a frame, or `None` for any other shape: wire v1
/// carries exactly one full-frame video op per frame.
fn single_video_op(body: &[u8]) -> Option<(FrameDescriptor, Vec<u8>)> {
    let body = FrameBody::decode(body).ok()?;
    let [Op::Video { access_unit, .. }] = <[Op; 1]>::try_from(body.ops).ok()?;
    Some((body.descriptor, access_unit))
}

/// Runs the receiving half until the link closes or `stop` is set. `on_ready`
/// is called once, when the republished source is listening. Blocks the
/// calling thread.
pub fn run(
    mut media: Socket,
    mut control: Socket,
    config: ReceiverConfig,
    stop: Arc<AtomicBool>,
    on_ready: Box<dyn FnOnce(&Endpoint) + Send>,
) -> Result<ReceiverReport, Error> {
    let mut scope = Scope::new(stop.clone(), [&media, &control], None)?;
    let mut report = ReceiverReport::default();

    // 1. hello in both directions, then the decision
    let (decision, peer_input) = exchange_hello(&mut control, &config)?;
    report.decision = Some(decision.clone());
    report.input = config.input && peer_input;

    // 2. control threads
    let clock = Arc::new(Mutex::new(ClockEstimator::default()));
    let pending_ping = Arc::new(Mutex::new(None));
    let (keyframe_tx, keyframe_rx) = mpsc::channel::<()>();
    let writer = Arc::new(Mutex::new(control.try_clone()?));
    let relay = report.input.then(|| {
        let relay = InputRelay::new(writer.clone(), None, stop.clone());
        relay.set_max_streams(config.input_streams);
        relay
    });
    {
        let writer = writer.clone();
        let pending = pending_ping.clone();
        let stop = stop.clone();
        let target = config.target;
        scope.spawn("jackstay-net-recv-control-out", move || {
            control_writer(writer, target, pending, keyframe_rx, stop)
        })?;
    }
    {
        let pending = pending_ping.clone();
        let clock = clock.clone();
        let relay = relay.clone();
        let stop = stop.clone();
        scope.spawn("jackstay-net-recv-control-in", move || {
            control_reader(control, pending, clock, relay, stop)
        })?;
    }

    // 3. the media loop; the source starts with the first configuration
    let slot = Arc::new(Mutex::new(Slot::default()));
    let mut source: Option<Source> = None;
    let mut decoder = Decoder::new(config.decoder_threads)?;
    let mut on_ready = Some(on_ready);
    let mut last_seq: Option<u64> = None;
    let mut waiting_for_keyframe = true;
    // Whether this wait for a keyframe has asked for one: one request each.
    let mut requested = false;
    let outcome = (|| -> Result<(), Error> {
        loop {
            if stop.load(Ordering::Relaxed) {
                report.ended = "stopped (control link or interrupt)".into();
                return Ok(());
            }
            let message = match Message::read_from(&mut media) {
                Ok(Some(m)) => m,
                Ok(None) => {
                    report.ended = "media link closed".into();
                    return Ok(());
                }
                Err(_) if stop.load(Ordering::Relaxed) => {
                    report.ended = "stopped (control link or interrupt)".into();
                    return Ok(());
                }
                Err(e) => {
                    // Keep the report: what arrived before the failure counts.
                    report.ended = format!("media link failed: {e}");
                    return Ok(());
                }
            };
            report.bytes_received += (message.body.len() + wire::HEADER_LEN) as u64;
            match message.header.kind {
                Kind::CodecConfig => {
                    let cfg: CodecConfig = wire::json_body(&message)?;
                    if (cfg.codec, cfg.chroma) != (decision.codec, decision.chroma) {
                        return Err(Error::Mismatch {
                            got: (cfg.codec, cfg.chroma),
                            want: (decision.codec, decision.chroma),
                        });
                    }
                    let payload = frame_bytes(cfg.width, cfg.height)?;
                    report.configurations += 1;
                    // A later configuration with another size needs nothing
                    // here: the decoder follows the stream, and the source
                    // reconfigures its arena for a frame of a new size.
                    if source.is_none() {
                        let arena = ArenaConfig {
                            payload_capacity: payload,
                            ..config.arena
                        };
                        let republisher = Republisher(slot.clone());
                        let builder = Builder::new(config.publish.clone(), arena, input::Config::default(), republisher);
                        let builder = match relay.clone() {
                            // A refused relay (over the cap, or the link gone)
                            // drops the channel, which the controller sees as
                            // a closed input; video is served regardless.
                            Some(relay) => builder.relay_input(Arc::new(move |channel| {
                                if let Err(e) = relay.attach(channel) {
                                    eprintln!("jackstay-net receiver: relaying input failed: {e}");
                                }
                            })),
                            // Input off on either half: offer no input track.
                            None => builder.without_input(),
                        };
                        let started = builder.start()?;
                        source = Some(started);
                        if let Some(ready) = on_ready.take() {
                            ready(&config.publish);
                        }
                    }
                }
                Kind::Frame => {
                    report.frames_received += 1;
                    let keyframe = message.header.flags & flags::KEYFRAME != 0;
                    let gap = last_seq.is_some_and(|s| message.header.seq != s + 1);
                    last_seq = Some(message.header.seq);
                    // A keyframe ends a wait only once there is a source to
                    // publish to: the sender configures before its first.
                    let frame = if keyframe && source.is_some() {
                        waiting_for_keyframe = false;
                        requested = false;
                        single_video_op(&message.body)
                    } else if gap || waiting_for_keyframe || source.is_none() {
                        None
                    } else {
                        single_video_op(&message.body)
                    };
                    let decoded = frame.and_then(|(descriptor, access_unit)| {
                        let mut slot_bytes = slot.lock().expect("slot poisoned").spare.pop().unwrap_or_default();
                        match decoder.decode(&access_unit, Rgb::Bgra, &mut slot_bytes) {
                            Ok(Some(d)) if frame_bytes(d.width, d.height).is_ok_and(|n| n == slot_bytes.len()) => {
                                Some(Some((descriptor, d, slot_bytes)))
                            }
                            Ok(Some(d)) => {
                                eprintln!("jackstay-net receiver: refusing a decoded {}x{} frame", d.width, d.height);
                                None
                            }
                            Ok(None) => Some(None),
                            Err(e) => {
                                eprintln!("jackstay-net receiver: {e}");
                                None
                            }
                        }
                    });
                    let Some(decoded) = decoded else {
                        // Waiting, a gap, no source yet, or a bad frame: skip
                        // it and wait for a keyframe, asking once per wait.
                        if !waiting_for_keyframe && !gap && source.is_some() {
                            report.decode_errors += 1;
                        } else {
                            report.frames_skipped += 1;
                        }
                        waiting_for_keyframe = true;
                        if !requested {
                            requested = true;
                            report.keyframe_requests += 1;
                            let _ = keyframe_tx.send(());
                        }
                        continue;
                    };
                    let Some((descriptor, d, bytes)) = decoded else { continue };
                    report.frames_decoded += 1;
                    let timestamp_ns = clock
                        .lock()
                        .expect("clock poisoned")
                        .estimate()
                        .map_or_else(crate::host_now_ns, |e| e.local_from_remote(descriptor.timestamp_ns));
                    let frame = Frame {
                        descriptor: FrameDescriptor {
                            sequence: descriptor.sequence,
                            timestamp_ns,
                            width: d.width,
                            height: d.height,
                            stride: d.width * 4,
                            pixel_format: PixelFormat::Bgra8Unorm as u32,
                            color_space: ColorSpace::Srgb as u32,
                            sync_kind: FrameSyncKind::CpuCopyComplete as u32,
                            damage_kind: DamageKind::FullFrame as u32,
                            payload_kind: PayloadKind::CpuShm as u32,
                            ..FrameDescriptor::default()
                        },
                        bytes,
                    };
                    let mut slot = slot.lock().expect("slot poisoned");
                    if let Some(old) = slot.newest.replace(frame) {
                        report.frames_superseded += 1;
                        slot.spare.push(old.bytes);
                    }
                    report.frames_republished += 1;
                }
                Kind::Hello | Kind::Target | Kind::Release | Kind::KeyframeRequest | Kind::ClockPing | Kind::ClockPong | Kind::Input => {}
            }
        }
    })();

    // 4. stop the threads, then the source
    scope.finish();
    report.clock = clock.lock().expect("clock poisoned").estimate();
    // The source first, so no controller is handed to the relay after it stops.
    let stopped = source.map_or(Ok(()), Source::stop);
    if let Some(relay) = &relay {
        relay.shutdown();
        report.input_streams_opened = relay.opened.load(Ordering::Relaxed);
        report.input_bytes_to_link = relay.bytes_out.load(Ordering::Relaxed);
        report.input_bytes_from_link = relay.bytes_in.load(Ordering::Relaxed);
    }
    stopped?;
    outcome.map(|()| report)
}
