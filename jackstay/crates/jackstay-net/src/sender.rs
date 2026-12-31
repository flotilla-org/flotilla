//! The sending half for CPU publications: an ordinary Jackstay viewer that
//! encodes what it acquires in VP9 and sends it over the link.
//!
//! It connects to a CPU publication's Jackstay endpoint (which checks the
//! publication runs as this user) and attaches through the v3 track
//! handshake, selecting only the video track, so katzensteg, Porthole's CPU
//! sessions and the X11 adapter all work alike. Frames are converted to 4:2:0 or 4:4:4,
//! as the codec decision says, encoded, and sent with the wire format in
//! [`crate::wire`]: a `CodecConfig` before every keyframe, then `Frame`
//! messages carrying the source's descriptor and timestamps untouched. The
//! receiving half maps those timestamps with the clock pings this half
//! answers.
//!
//! With [`SenderConfig::input`] set and an input track on the source, it also
//! relays input ([`crate::input_relay`]): each stream the receiving half opens
//! becomes a fresh connection to the source selecting only its input track
//! ([`handshake::Offered::select_relaying_input`]), and the controller's
//! protocol bytes pass through untouched. Off by default: viewing comes
//! before control.
//!
//! Threads: the caller's thread acquires, converts and encodes (libvpx is
//! synchronous); a sender thread writes the media stream; a control thread
//! answers clock pings and takes keyframe requests and targets; the scope's
//! watcher turns a stop into closed streams and a cancelled arena wait.
//!
//! Under backlog, frames are dropped before encoding, not after: while the
//! writer still has an encoded frame queued, the caller's thread waits, then
//! encodes the newest frame the source has. Every delta encoded is sent, so
//! the reference chain stays whole and a slow link costs frame rate, not
//! keyframes. The queue keeps Porthole's bridge's slots: one holds the newest
//! keyframe with its configuration, one the newest delta; a keyframe replaces
//! whatever is queued and a newer delta replaces a queued one. The receiver
//! sees any such gap and asks for a keyframe.

use std::{
    io::{self, Write},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use jackstay::{
    acquisition::{
        arena::{AcquireOutcome, ArenaConsumer, Cancellation, ConfigurationInstall, WaitInterest, WaitOutcome},
        socket::CpuSetupClient,
    },
    handshake::{self, Kind as TrackKind, Selected},
    input::Mode,
    local::{self, Endpoint},
};
use jackstay_graph::{Chroma, ChromaPolicy, Codec, CodecDecision, Target, decide};

use crate::{
    input_relay::{Connector, InputRelay},
    link::{Error, Socket},
    scope::Scope,
    vp9::{self, Encoder, EncoderConfig},
    wire::{self, CodecConfig, FrameBody, Hello, Kind, Message, Op, Rect, Role, flags},
};

/// Encoder failures in a row after which the run ends with the last one.
const MAX_CONSECUTIVE_FAILURES: u32 = 30;

fn source_error<E: std::fmt::Display>(e: E) -> Error {
    Error::Source(e.to_string())
}

#[derive(Debug, Clone)]
pub struct SenderConfig {
    /// Frames this half may hold at once. Encoding is synchronous, so two is
    /// plenty.
    pub holding: u32,
    pub chroma_policy: ChromaPolicy,
    pub encoder: EncoderConfig,
    /// Relay a remote controller's input to the source, when it offers input.
    pub input: bool,
    /// Relayed input streams carried at once; more are refused.
    pub input_streams: usize,
}

impl Default for SenderConfig {
    fn default() -> Self {
        Self {
            holding: 2,
            chroma_policy: ChromaPolicy::Prefer444,
            encoder: EncoderConfig::default(),
            input: false,
            input_streams: crate::input_relay::MAX_STREAMS,
        }
    }
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct SenderReport {
    pub decision: Option<CodecDecision>,
    pub libvpx: String,
    pub frames_acquired: u64,
    pub frames_encoded: u64,
    pub frames_sent: u64,
    pub frames_dropped_at_sender: u64,
    pub frames_skipped_for_rate: u64,
    /// Times encoding waited for the writer to take a queued frame: the
    /// link was behind, and the frames published meanwhile were never encoded.
    pub waits_for_link: u64,
    pub keyframes: u64,
    pub keyframe_requests: u64,
    pub encoder_errors: u64,
    /// Encoders replaced because the source's size or format changed.
    pub reconfigurations: u64,
    pub bytes_sent: u64,
    /// Whether input was offered to the receiving half, the relayed streams
    /// it opened, and bytes each way.
    pub input: bool,
    pub input_streams_opened: u64,
    pub input_bytes_to_source: u64,
    pub input_bytes_from_source: u64,
    /// Why the acquisition loop ended.
    pub ended: String,
}

/// The parts of a CPU publication attached as a viewer of its video track,
/// and whether it offers input.
type Attached = (
    CpuSetupClient,
    ArenaConsumer,
    handshake::Tracks,
    Option<jackstay::audio::Doorbell>,
    bool,
);

/// Connects to the publication at `endpoint`, runs the v3 track handshake
/// selecting its video track, and attaches to the CPU arena.
fn attach(endpoint: &Endpoint, holding: u32) -> Result<Attached, Error> {
    let offered = handshake::connect(local::connect(endpoint).map_err(source_error)?.into_stream()).map_err(source_error)?;
    let offers_input = offered.offer().tracks.iter().any(|t| t.kind == TrackKind::Input);
    let video = offered
        .offer()
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Video)
        .ok_or(Error::Source("the source offers no video track".into()))?
        .id;
    let selected = Selected {
        id: video,
        required: true,
        write: false,
        form: None,
    };
    let connected = offered.select(&[selected], Mode::Cooperative).map_err(source_error)?;
    // SAFETY: this process made the connection and is its only user; the
    // publication behind it is the arena's sole producer.
    let mut setup = unsafe { CpuSetupClient::from_stream(connected.media) };
    let consumer = setup.attach(holding.max(1)).map_err(source_error)?;
    Ok((setup, consumer, connected.tracks, connected.doorbell, offers_input))
}

/// Opens a relayed input stream: a fresh connection to the source that
/// selects only its input track, returning the raw channel.
fn input_connector(endpoint: Endpoint) -> Connector {
    Box::new(move || {
        let offered = handshake::connect(local::connect(&endpoint).map_err(io::Error::other)?.into_stream()).map_err(io::Error::other)?;
        let id = offered
            .offer()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Input)
            .ok_or_else(|| io::Error::other("the source no longer offers input"))?
            .id;
        let selected = Selected {
            id,
            required: true,
            write: true,
            form: None,
        };
        let connected = offered.select_relaying_input(&[selected]).map_err(io::Error::other)?;
        connected.input_channel.ok_or_else(|| io::Error::other("input was not admitted"))
    })
}

// ---- sender queue ----------------------------------------------------------

#[derive(Default)]
struct SendSlots {
    /// Codec configuration plus the keyframe it precedes.
    keyframe: Option<(Message, Message)>,
    delta: Option<Message>,
    closed: bool,
    dropped: u64,
}

#[derive(Default)]
struct Queue {
    slots: Mutex<SendSlots>,
    ready: Condvar,
    /// The writer took the queued frames, or the queue closed.
    drained: Condvar,
    sent: AtomicU64,
    bytes: AtomicU64,
    /// Set when the writer thread has ended.
    done: AtomicBool,
}

impl Queue {
    fn push_keyframe(&self, config: Message, frame: Message) {
        let mut s = self.slots.lock().expect("queue poisoned");
        s.dropped += u64::from(s.keyframe.is_some()) + u64::from(s.delta.take().is_some());
        s.keyframe = Some((config, frame));
        self.ready.notify_one();
    }

    fn push_delta(&self, frame: Message) {
        let mut s = self.slots.lock().expect("queue poisoned");
        if s.delta.replace(frame).is_some() {
            s.dropped += 1;
        }
        self.ready.notify_one();
    }

    fn close(&self) {
        self.slots.lock().expect("queue poisoned").closed = true;
        self.ready.notify_all();
        self.drained.notify_all();
    }

    /// Whether an encoded frame is still waiting for the writer.
    fn pending(&self) -> bool {
        let s = self.slots.lock().expect("queue poisoned");
        !s.closed && (s.keyframe.is_some() || s.delta.is_some())
    }

    /// Waits up to `timeout` for the writer to take what is queued.
    fn wait_drained(&self, timeout: Duration) {
        let s = self.slots.lock().expect("queue poisoned");
        let _ = self
            .drained
            .wait_timeout_while(s, timeout, |s| !s.closed && (s.keyframe.is_some() || s.delta.is_some()))
            .expect("queue poisoned");
    }

    fn run(&self, media: Socket) {
        self.write_all(media);
        self.done.store(true, Ordering::Release);
    }

    fn write_all(&self, mut media: Socket) {
        loop {
            let next = {
                let mut s = self.slots.lock().expect("queue poisoned");
                loop {
                    if let Some((config, frame)) = s.keyframe.take() {
                        break Some(vec![config, frame]);
                    }
                    if let Some(frame) = s.delta.take() {
                        break Some(vec![frame]);
                    }
                    if s.closed {
                        break None;
                    }
                    s = self.ready.wait(s).expect("queue poisoned");
                }
            };
            self.drained.notify_all();
            let Some(messages) = next else { return };
            for m in messages {
                if m.write_to(&mut media).is_err() {
                    self.close();
                    return;
                }
                if m.header.kind == Kind::Frame {
                    self.sent.fetch_add(1, Ordering::Relaxed);
                }
                self.bytes.fetch_add((m.body.len() + wire::HEADER_LEN) as u64, Ordering::Relaxed);
            }
            let _ = media.flush();
        }
    }
}

// ---- control ---------------------------------------------------------------

#[derive(Default)]
struct ControlState {
    max_fps: Option<u32>,
    keyframe_requested: bool,
    keyframe_requests: u64,
}

/// Reads control messages and writes the replies; relayed input shares the
/// writer.
fn control_loop(
    mut control: Socket,
    writer: Arc<Mutex<Socket>>,
    state: Arc<Mutex<ControlState>>,
    relay: Option<Arc<InputRelay>>,
    stop: Arc<AtomicBool>,
) {
    let mut seq = 0u64;
    while !stop.load(Ordering::Relaxed) {
        let Ok(Some(message)) = Message::read_from(&mut control) else {
            break;
        };
        let reply = match message.header.kind {
            Kind::ClockPing => {
                let t2 = crate::host_now_ns();
                let Ok(ping) = wire::ClockPing::decode(&message.body) else {
                    continue;
                };
                let pong = wire::ClockPong {
                    t1: ping.t1,
                    t2,
                    t3: crate::host_now_ns(),
                };
                Some(Message::new(Kind::ClockPong, seq, pong.encode()))
            }
            Kind::Target => {
                if let Ok(target) = wire::json_body::<Target>(&message) {
                    state.lock().expect("control poisoned").max_fps = target.max_fps;
                }
                None
            }
            Kind::KeyframeRequest => {
                let mut s = state.lock().expect("control poisoned");
                s.keyframe_requested = true;
                s.keyframe_requests += 1;
                None
            }
            Kind::Input if let Some(relay) = &relay => {
                relay.on_message(&message);
                None
            }
            // Without input: refuse each stream the peer opens.
            Kind::Input if message.header.flags & flags::INPUT_OPEN != 0 => {
                let mut close = Message::new(Kind::Input, seq, Vec::new());
                close.header.stream_id = message.header.stream_id;
                close.header.flags = flags::INPUT_CLOSE;
                Some(close)
            }
            _ => None,
        };
        if let Some(reply) = reply {
            seq += 1;
            if reply.write_to(&mut *writer.lock().expect("control writer poisoned")).is_err() {
                break;
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
}

// ---- the half --------------------------------------------------------------

fn exchange_hello(control: &mut Socket, config: &SenderConfig, input: bool) -> Result<CodecDecision, Error> {
    let mine = vp9::capabilities(&config.encoder);
    let hello = Hello {
        role: Role::Egress,
        protocol_version: wire::VERSION,
        capabilities: mine,
        chroma_policy: config.chroma_policy,
        input,
    };
    let peer = wire::exchange_hello(control, &hello, true)?;
    let decision = decide(config.chroma_policy, mine, peer.capabilities)?;
    if decision.codec != Codec::Vp9 {
        return Err(Error::Codec(decision.codec));
    }
    Ok(decision)
}

/// The messages for one encoded packet: a frame, preceded by a codec
/// configuration when it is a keyframe.
fn frame_messages(
    packet: vp9::Packet,
    descriptor: &jackstay::acquisition::arena::FrameDescriptor,
    seq: u64,
    chroma: Chroma,
) -> Result<(Option<Message>, Message), Error> {
    let body = FrameBody {
        descriptor: *descriptor,
        ops: vec![Op::Video {
            rect: Rect {
                x: 0,
                y: 0,
                width: descriptor.width,
                height: descriptor.height,
            },
            stream_id: 1,
            plane_mask: 0,
            access_unit: packet.data,
        }],
    };
    let mut frame = Message::new(Kind::Frame, seq, body.encode());
    frame.header.stream_id = 1;
    frame.header.timestamp_ns = descriptor.timestamp_ns;
    if !packet.keyframe {
        frame.header.flags |= flags::DISCARDABLE;
        return Ok((None, frame));
    }
    frame.header.flags |= flags::KEYFRAME | flags::CONFIG_CHANGED;
    let config = CodecConfig {
        codec: Codec::Vp9,
        chroma,
        full_range: false,
        bit_depth: 8,
        width: descriptor.width,
        height: descriptor.height,
        profile: EncoderConfig::profile(chroma).to_owned(),
        // BT.709 primaries and matrix, sRGB transfer: what the conversion assumes.
        colour: (1, 13, 1),
        parameter_sets: Vec::new(),
    };
    Ok((Some(wire::json_message(Kind::CodecConfig, seq, &config)?), frame))
}

/// Runs the sending half until the publication closes, the link drops or
/// `stop` is set. `source` is the publication's endpoint, connected to once
/// for video and once per relayed input stream; `media` and `control` are
/// the link's two streams. Blocks the calling thread.
pub fn run(
    source: &Endpoint,
    media: Socket,
    mut control: Socket,
    config: SenderConfig,
    stop: Arc<AtomicBool>,
) -> Result<SenderReport, Error> {
    let cancellation = Cancellation::new()?;
    let mut scope = Scope::new(stop.clone(), [&media, &control], Some(cancellation.clone()))?;
    let mut report = SenderReport {
        libvpx: vp9::version(),
        ..SenderReport::default()
    };

    // 1. attach to the publication, then hello in both directions
    let (mut setup, mut consumer, _tracks, _doorbell, offers_input) = attach(source, config.holding)?;
    report.input = config.input && offers_input;
    let decision = exchange_hello(&mut control, &config, report.input)?;
    report.decision = Some(decision.clone());

    // 2. threads: media writer, control
    let queue = Arc::new(Queue::default());
    {
        let queue = queue.clone();
        let stop = stop.clone();
        scope.spawn("jackstay-net-send", move || {
            queue.run(media);
            stop.store(true, Ordering::Release);
        })?;
    }
    let control_state = Arc::new(Mutex::new(ControlState::default()));
    let writer = Arc::new(Mutex::new(control.try_clone()?));
    let relay = report.input.then(|| {
        let relay = InputRelay::with_connector(writer.clone(), Some(input_connector(source.clone())), stop.clone());
        relay.set_max_streams(config.input_streams);
        relay
    });
    {
        let state = control_state.clone();
        let relay = relay.clone();
        let stop = stop.clone();
        scope.spawn("jackstay-net-send-control", move || {
            control_loop(control, writer, state, relay, stop)
        })?;
    }

    // 3. acquire, convert, encode
    let mut encoder: Option<Encoder> = None;
    let mut seq = 0u64;
    let mut last_cursor = 0u64;
    let mut last_encode: Option<Instant> = None;
    let mut force_keyframe = true;
    let mut requested_epoch: Option<u64> = None;
    let mut failures = 0u32;
    let mut waiting_for_link = false;
    let outcome = (|| -> Result<(), Error> {
        loop {
            if stop.load(Ordering::Relaxed) {
                report.ended = "stopped (link or interrupt)".into();
                return Ok(());
            }
            // Encode only once the writer has taken the last frame, so a
            // slow link skips source frames instead of dropping encoded ones.
            if queue.pending() {
                report.waits_for_link += u64::from(!std::mem::replace(&mut waiting_for_link, true));
                queue.wait_drained(Duration::from_millis(50));
                continue;
            }
            waiting_for_link = false;
            let before = consumer.events();
            let mut interest = WaitInterest::DATA;
            match consumer.acquire_latest(last_cursor).map_err(source_error)? {
                AcquireOutcome::Frame(lease) => {
                    report.frames_acquired += 1;
                    let descriptor = *lease.descriptor();
                    last_cursor = descriptor.cursor;
                    let (max_fps, key_requested) = {
                        let mut s = control_state.lock().expect("control poisoned");
                        (s.max_fps, std::mem::take(&mut s.keyframe_requested))
                    };
                    force_keyframe |= key_requested;
                    if let (Some(fps), Some(last)) = (max_fps.filter(|f| *f > 0), last_encode)
                        && last.elapsed() < Duration::from_micros(1_000_000 / u64::from(fps))
                    {
                        report.frames_skipped_for_rate += 1;
                        continue;
                    }
                    let size = (descriptor.width, descriptor.height);
                    if encoder.as_ref().is_none_or(|e| e.size() != size) {
                        if encoder.take().is_some() {
                            report.reconfigurations += 1;
                        }
                        encoder = Some(Encoder::new(size.0, size.1, decision.chroma, &config.encoder)?);
                        force_keyframe = true;
                    }
                    let e = encoder.as_mut().expect("encoder present");
                    let packets = match e.encode(
                        lease.bytes(),
                        descriptor.stride,
                        descriptor.pixel_format,
                        descriptor.timestamp_ns,
                        force_keyframe,
                    ) {
                        Ok(packets) => packets,
                        Err(err @ (vp9::Vp9Error::PixelFormat(_) | vp9::Vp9Error::Short { .. })) => return Err(err.into()),
                        Err(err) => {
                            report.encoder_errors += 1;
                            failures += 1;
                            if failures >= MAX_CONSECUTIVE_FAILURES {
                                return Err(err.into());
                            }
                            eprintln!("jackstay-net sender: encode failed: {err}");
                            force_keyframe = true;
                            continue;
                        }
                    };
                    drop(lease);
                    failures = 0;
                    last_encode = Some(Instant::now());
                    for packet in packets {
                        report.frames_encoded += 1;
                        seq += 1;
                        let (config_message, frame) = frame_messages(packet, &descriptor, seq, decision.chroma)?;
                        match config_message {
                            Some(c) => {
                                report.keyframes += 1;
                                force_keyframe = false;
                                queue.push_keyframe(c, frame);
                            }
                            None => queue.push_delta(frame),
                        }
                    }
                    continue;
                }
                AcquireOutcome::Closed => {
                    report.ended = "publication closed".into();
                    return Ok(());
                }
                AcquireOutcome::Reconfiguration => {
                    interest = WaitInterest::ALL;
                    if requested_epoch != Some(before.reconfiguration_epoch) {
                        requested_epoch = Some(before.reconfiguration_epoch);
                        consumer.relinquish_configuration();
                        if let Some(ConfigurationInstall::Installed) = setup.install_configuration(&mut consumer).map_err(source_error)? {
                            continue;
                        }
                    }
                }
                AcquireOutcome::HoldingLimit => interest = WaitInterest::CAPACITY,
                AcquireOutcome::Empty | AcquireOutcome::Miss { .. } | AcquireOutcome::Gap { .. } => {}
            }
            match consumer
                .wait(before, interest, &cancellation, Some(Duration::from_millis(50)))
                .map_err(source_error)?
            {
                WaitOutcome::Cancelled => {
                    report.ended = "stopped (link or interrupt)".into();
                    return Ok(());
                }
                WaitOutcome::Changed(events) if events.closed => {
                    report.ended = "publication closed".into();
                    return Ok(());
                }
                WaitOutcome::Changed(_) | WaitOutcome::TimedOut => {}
            }
        }
    })();

    // 4. let the writer send what is queued (briefly), then stop
    queue.close();
    let deadline = Instant::now() + Duration::from_secs(1);
    while !queue.done.load(Ordering::Acquire) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    scope.finish();
    if let Some(relay) = &relay {
        relay.shutdown();
        report.input_streams_opened = relay.opened.load(Ordering::Relaxed);
        report.input_bytes_to_source = relay.bytes_in.load(Ordering::Relaxed);
        report.input_bytes_from_source = relay.bytes_out.load(Ordering::Relaxed);
    }
    report.frames_sent = queue.sent.load(Ordering::Relaxed);
    report.bytes_sent = queue.bytes.load(Ordering::Relaxed);
    report.frames_dropped_at_sender = queue.slots.lock().expect("queue poisoned").dropped;
    report.keyframe_requests = control_state.lock().expect("control poisoned").keyframe_requests;
    drop(consumer);
    drop(setup);
    outcome.map(|()| report)
}
