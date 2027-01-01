//! Convenience scaffolding over Jackstay's Rust API. No rendering or desktop authority.
use std::{
    io,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use jackstay::{
    acquisition::{
        arena::{ArenaConfig, ArenaProducer, FrameDescriptor, ReconfigurationStatus},
        mirror::CpuMirror,
        video::Video,
    },
    affordances::{Event, Snapshot},
    handshake::{self, Direction, InputHost, Kind, Notices, Offer, Track},
    input::{Config, Geometry, Outcome, Target, Work},
    local::{Endpoint, Listener, ShutdownHandle},
    model::ClockDomain,
};

/// The offered track IDs: one video, input and affordances track each.
pub const VIDEO: u64 = 1;
pub const INPUT: u64 = 2;
pub const AFFORDANCES: u64 = 3;

/// One owned CPU frame. The callback may return None while content is
/// unchanged, and always does for a source that publishes natively
/// ([`Builder::video`]).
pub struct Frame {
    pub descriptor: FrameDescriptor,
    pub bytes: Vec<u8>,
}
/// Callbacks are serialized on the source thread. Input completion must reflect
/// actual execution; Cleanup work must release held input before Executed.
/// Verbs are gated by published capabilities. URL policy belongs to the callback.
pub trait Producer: Send + 'static {
    fn frame(&mut self) -> Option<Frame>;
    fn execute(&mut self, work: Work) -> Outcome;
    /// Return consumed storage after publication or a capacity-paused discard.
    /// The toolkit no longer borrows these bytes when this callback runs.
    fn recycle(&mut self, _frame: Frame) {}
    /// Logical input dimensions for a replacement pixel buffer. Scaled renderers
    /// can keep input coordinates independent of the capture's device pixels.
    fn input_size(&mut self, width: u32, height: u32) -> (f64, f64) {
        (f64::from(width), f64::from(height))
    }
    /// Current logical viewport for producers publishing directly into the arena.
    /// Called before input execution, independently of `frame`. A dimension change
    /// advances the geometry revision and uses the normal pointer cleanup barrier.
    /// When Some, this overrides `input_size` for copied frames too.
    /// Return None to retain geometry until a copied frame calls `input_size`.
    fn input_geometry(&mut self) -> Option<(f64, f64)> {
        None
    }
    /// Return only changed domains; an empty Vec requires no allocation.
    fn snapshots(&mut self) -> Vec<Snapshot> {
        Vec::new()
    }
    fn affordance(&mut self, _event: Event) {}
}
/// One builder, one running owner. Callbacks must return promptly; stop joins
/// them and will wait for live media leases to retire rather than reuse storage.
pub struct Builder<P> {
    endpoint: Endpoint,
    arena: ArenaConfig,
    input: Config,
    producer: P,
    max_connections: usize,
    handshake_timeout: Duration,
    input_track: InputTrack,
    video: Option<Arc<dyn Video>>,
}
/// Takes the raw channel of each admitted input track, for a source that
/// relays input rather than executing it.
pub type RelayInput = Arc<dyn Fn(jackstay::local::Stream) + Send + Sync>;
/// What the input track does, if the source offers one.
#[derive(Clone)]
enum InputTrack {
    Execute,
    Relay(RelayInput),
    Off,
}
impl<P: Producer> Builder<P> {
    pub fn new(endpoint: Endpoint, arena: ArenaConfig, input: Config, producer: P) -> Self {
        Self {
            endpoint,
            arena,
            input,
            producer,
            max_connections: 8,
            handshake_timeout: handshake::TIMEOUT,
            input_track: InputTrack::Execute,
            video: None,
        }
    }
    /// Publish video natively rather than through `Producer::frame`: the
    /// source publishes into `video` itself (on Windows, borrowed publish
    /// through a `Mutex<D3d11Publisher>`), which offers its forms and serves
    /// whichever a consumer selects, with the CPU mirror for `cpu`. `frame`
    /// must then return None; the arena configuration is unused. The pump
    /// calls [`Video::prime`] each turn. After a device loss, hand the new
    /// publication to [`Source::replace_video`].
    pub fn video(mut self, video: Arc<dyn Video>) -> Self {
        self.video = Some(video);
        self
    }
    /// Relays input instead of executing it: each controller admitted on the
    /// input track has its channel handed to `relay` untouched
    /// ([`handshake::accept_relaying_input`]), and `Producer::execute` sees
    /// only what the source itself queues.
    pub fn relay_input(mut self, relay: RelayInput) -> Self {
        self.input_track = InputTrack::Relay(relay);
        self
    }
    /// Offers no input track, for a source that accepts no input: the offer
    /// says so rather than admitting controllers it would refuse.
    pub fn without_input(mut self) -> Self {
        self.input_track = InputTrack::Off;
        self
    }
    /// Bounds simultaneous handshake/media workers, including stalled peers.
    pub fn max_connections(mut self, n: usize) -> Self {
        self.max_connections = n;
        self
    }
    /// How long one peer's handshake may take, [`handshake::TIMEOUT`] unless set here. A stop does
    /// not wait for it.
    pub fn handshake_timeout(mut self, timeout: Duration) -> Self {
        self.handshake_timeout = timeout;
        self
    }
    pub fn start(self) -> io::Result<Source> {
        self.launch(false)
    }
    /// Like [Self::start], but suspend the pump between connections. Only
    /// valid after [Self::without_input]. Callbacks still run once at startup
    /// and may run during handshake or teardown. Only use this if the source
    /// does not need to publish or advance while disconnected.
    pub fn start_on_demand(self) -> io::Result<Source> {
        if !matches!(self.input_track, InputTrack::Off) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "on-demand pumping requires input disabled",
            ));
        }
        self.launch(true)
    }
    fn launch(self, on_demand: bool) -> io::Result<Source> {
        if self.max_connections == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "zero connection limit"));
        }
        let initial_capacity = self.arena.payload_capacity;
        let arena = Arc::new(Mutex::new(ArenaProducer::new(self.arena).map_err(io::Error::other)?));
        let native = self.video.is_some();
        let video: Arc<RwLock<Arc<dyn Video>>> = Arc::new(RwLock::new(
            self.video.unwrap_or_else(|| Arc::new(CpuMirror::always(arena.clone()))),
        ));
        let generation = Arc::new(AtomicU64::new(0));
        let target = Target::new(self.input).map_err(|e| io::Error::other(format!("{e:?}")))?;
        let listener = Arc::new(Listener::bind(&self.endpoint).map_err(io::Error::other)?);
        let stop = Arc::new(AtomicBool::new(false));
        let workers = Arc::new(Mutex::new(Peers::default()));
        let source_peers = workers.clone();
        let peers = workers.clone();
        let flag = stop.clone();
        let accept_listener = listener.clone();
        let t = target.clone();
        let limit = self.max_connections;
        let timeout = self.handshake_timeout;
        let input_track = self.input_track.clone();
        let current = video.clone();
        let current_generation = generation.clone();
        let track = |id, kind, direction, label: &str| Track {
            id,
            kind,
            direction,
            label: label.into(),
            descriptor: Default::default(),
        };
        let offer = Arc::new(Offer {
            source: self.endpoint.name().into(),
            clock: ClockDomain::HostTime,
            tracks: [
                Some(track(VIDEO, Kind::Video, Direction::FromSource, "default")),
                (!matches!(input_track, InputTrack::Off)).then(|| track(INPUT, Kind::Input, Direction::ToSource, "default")),
                Some(track(AFFORDANCES, Kind::Affordances, Direction::Both, "default")),
            ]
            .into_iter()
            .flatten()
            .collect(),
        });
        // A single pending notification covers every admission before the
        // next pump turn. Cancelling the listener drops the only sender.
        let (wake, observed) = if on_demand {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let accept = thread::Builder::new().name("jackstay-source-accept".into()).spawn(move || {
            while !flag.load(Ordering::Acquire) {
                let c = match accept_listener.accept() {
                    Ok(c) => c,
                    Err(jackstay::local::Error::Cancelled) => break,
                    Err(_) => {
                        // Retry persistent accept errors at a fixed, bounded pace.
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                };
                // Internal owner poisoning needs the recovery policy tracked in #58.
                let mut guard = peers.lock().unwrap();
                guard.reap(limit, on_demand);
                let peers = &mut guard.workers;
                if flag.load(Ordering::Acquire) {
                    break;
                }
                if peers.len() >= limit {
                    // Silently disconnect rather than admit another worker.
                    continue;
                }
                let stream = c.into_stream();
                let shutdown = match jackstay::local::shutdown_handle(&stream) {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                let t = t.clone();
                // The offer carries the current publication's forms; this
                // peer serves that publication even if it is replaced meanwhile.
                let (video, offered) = {
                    let video = current.read().unwrap();
                    (video.clone(), current_generation.load(Ordering::Acquire))
                };
                let (current, current_generation) = (current.clone(), current_generation.clone());
                let mut offer = Offer::clone(&offer);
                if let Some(track) = offer.tracks.iter_mut().find(|track| track.id == VIDEO) {
                    track.descriptor = video.descriptor().encode();
                }
                let channels = Arc::new(Mutex::new(None));
                let shared = channels.clone();
                let input_track = input_track.clone();
                if let Ok(worker) = thread::Builder::new().name("jackstay-source-peer".into()).spawn(move || {
                    let input_host = match &input_track {
                        InputTrack::Execute => InputHost::Target(t),
                        InputTrack::Relay(_) => InputHost::Relay,
                        InputTrack::Off => InputHost::Refuse,
                    };
                    if let Ok(mut accepted) = handshake::accept_with(stream, &offer, input_host, &[], timeout) {
                        if let (InputTrack::Relay(relay), Some(channel)) = (&input_track, accepted.input_channel.take()) {
                            relay(channel);
                        }
                        let mut guard = shared.lock().unwrap();
                        let channels = guard.insert(Channels {
                            input: accepted.input,
                            affordances: accepted.affordances,
                            notices: Some(accepted.notices),
                            sent: std::collections::BTreeMap::new(),
                            announced: offered,
                        });
                        // A replacement between the offer and now skipped
                        // this peer, which had no channels yet: catch it up.
                        let (video_now, generation) = {
                            let video = current.read().unwrap();
                            (video.clone(), current_generation.load(Ordering::Acquire))
                        };
                        channels.announce(generation, &video_now.descriptor().encode());
                        drop(video_now);
                        drop(guard);
                        if let Some(form) = accepted.video_form {
                            let _ = video.serve(accepted.media, form, accepted.video_bell);
                        }
                    }
                }) {
                    peers.push(Peer {
                        shutdown,
                        worker: Some(worker),
                        channels,
                    });
                    if let Some(wake) = &wake {
                        let _ = wake.try_send(());
                    }
                }
            }
        })?;
        let source_arena = arena.clone();
        let flag = stop.clone();
        let peers = PumpPeers { workers, observed };
        let pump_listener = listener.clone();
        let pump_video = PumpVideo {
            arena,
            current: video.clone(),
            native,
        };
        let worker = match thread::Builder::new()
            .name("jackstay-source-pump".into())
            .spawn(move || pump(self.producer, pump_video, target, peers, flag, pump_listener, initial_capacity))
        {
            Ok(w) => w,
            Err(e) => {
                stop.store(true, Ordering::Release);
                listener.cancel();
                let _ = accept.join();
                return Err(e);
            }
        };
        Ok(Source {
            arena: source_arena,
            video,
            generation,
            peers: source_peers,
            listener,
            stop,
            accept: Some(accept),
            worker: Some(worker),
        })
    }
}
struct Channels {
    input: Option<jackstay::input::transport::Server>,
    affordances: Option<jackstay::affordances::Producer>,
    /// The incarnation's tracks channel, for video updates.
    notices: Option<Notices>,
    sent: std::collections::BTreeMap<jackstay::affordances::Domain, Snapshot>,
    /// The video generation this consumer was last told of: offered, or
    /// announced in an `updated` notice.
    announced: u64,
}
impl Channels {
    /// Tell this consumer of video `generation`, once, unless it already
    /// knows it or a later one. A tracks channel that fails to take the
    /// notice is dropped: the consumer is left to its media stream.
    fn announce(&mut self, generation: u64, descriptor: &jackstay::handshake::Bytes) {
        if generation <= self.announced {
            return;
        }
        self.announced = generation;
        let Some(notices) = self.notices.as_mut() else {
            return;
        };
        let Some(mut track) = notices.tracks().iter().find(|track| track.id == VIDEO).cloned() else {
            return;
        };
        track.descriptor = descriptor.clone();
        if notices.update(track).is_err() {
            self.notices = None;
        }
    }
}
struct Peer {
    shutdown: ShutdownHandle,
    worker: Option<JoinHandle<()>>,
    channels: Arc<Mutex<Option<Channels>>>,
}
impl Peer {
    fn alive(&mut self) -> bool {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            let _ = self.worker.take().unwrap().join();
        }
        if self.worker.is_some() {
            return true;
        }
        // Media EOF leaves independent channel owners alive and counted.
        self.channels
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|c| c.input.as_ref().is_some_and(|i| !i.finished()) || c.affordances.as_ref().is_some_and(|a| !a.finished()))
    }
}
fn callback<T>(f: impl FnOnce() -> T) -> io::Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|_| io::Error::other("producer callback panicked"))
}
/// Running source. Drop performs the same ordered shutdown as stop.
pub struct Source {
    arena: Arc<Mutex<ArenaProducer>>,
    video: Arc<RwLock<Arc<dyn Video>>>,
    /// Counts replacements, so a peer mid-handshake learns of one.
    generation: Arc<AtomicU64>,
    peers: Arc<Mutex<Peers>>,
    listener: Arc<Listener>,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
    worker: Option<JoinHandle<io::Result<()>>>,
}
impl Source {
    /// Serialize in-place reserve/commit/reconfigure and trusted writer exports
    /// with the source pump. Do not hold this lock while waiting for peers.
    pub fn with_arena<T>(&self, f: impl FnOnce(&mut ArenaProducer) -> T) -> T {
        f(&mut self.arena.lock().unwrap())
    }

    /// Publish into `video` from now on, for example after a device loss
    /// dropped or changed a GPU form. New connections are offered its forms.
    /// Every attached consumer gets an `updated` notice for the video track
    /// with the new descriptor; its admitted form keeps serving the old
    /// publication until that ends (stop it to close those consumers), and
    /// it reconnects to select from the new one. A consumer still in its
    /// handshake gets the notice once that completes. A consumer whose
    /// tracks channel fails to take the notice is left to its media stream.
    pub fn replace_video(&self, video: Arc<dyn Video>) {
        let descriptor = video.descriptor().encode();
        let generation = {
            let mut current = self.video.write().unwrap();
            *current = video;
            self.generation.fetch_add(1, Ordering::AcqRel) + 1
        };
        let guard = self.peers.lock().unwrap();
        for peer in &guard.workers {
            // A peer still in its handshake has no channels: it catches up
            // once they are installed.
            if let Some(channels) = peer.channels.lock().unwrap().as_mut() {
                channels.announce(generation, &descriptor);
            }
        }
    }

    /// Whether the pump has ended, after its ordered teardown. Call stop to
    /// retrieve completion/failure; this accessor grants no cleanup authority.
    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub fn stop(mut self) -> io::Result<()> {
        self.shutdown()
    }
    fn shutdown(&mut self) -> io::Result<()> {
        self.stop.store(true, Ordering::Release);
        self.listener.cancel();
        // Evaluate both joins before reporting either error, including in Drop.
        let accept = if let Some(w) = self.accept.take() {
            w.join().map_err(|_| io::Error::other("accept worker panicked"))
        } else {
            Ok(())
        };
        let pump = if let Some(w) = self.worker.take() {
            w.join().unwrap_or_else(|_| Err(io::Error::other("producer callback panicked")))
        } else {
            Ok(())
        };
        accept.and(pump)
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
// Only the pump changes geometry. Cache it here rather than taking the target
// mutex every turn, and share revision/error handling with copied frames.
fn apply_logical(target: &Target, current: &mut Geometry, width: f64, height: f64) -> io::Result<()> {
    if current.width == width && current.height == height {
        return Ok(());
    }
    let revision = current
        .revision
        .checked_add(1)
        .ok_or_else(|| io::Error::other("geometry revision exhausted"))?;
    let next = Geometry { revision, width, height };
    target
        .set_geometry(next)
        .map_err(|e| io::Error::other(format!("geometry: {e:?}")))?;
    *current = next;
    Ok(())
}

#[derive(Default)]
struct Peers {
    workers: Vec<Peer>,
    closed: usize,
}

impl Peers {
    fn reap(&mut self, limit: usize, on_demand: bool) {
        self.workers.retain_mut(|peer| {
            if self.closed == limit || peer.alive() {
                return true;
            }
            // A finished track holds only Closed, unless the pump
            // already consumed it. Preserve that edge across rapid
            // reconnects, bounded to one batch of retired viewers.
            if on_demand
                && let Some(channels) = peer.channels.lock().unwrap().as_ref()
                && let Some(track) = &channels.affordances
                && matches!(track.poll(), Some(Event::Closed))
            {
                self.closed += 1;
            }
            false
        });
    }
}

struct PumpPeers {
    workers: Arc<Mutex<Peers>>,
    observed: Option<std::sync::mpsc::Receiver<()>>,
}

struct PumpVideo {
    /// The CPU arena `frame` publishes into.
    arena: Arc<Mutex<ArenaProducer>>,
    current: Arc<RwLock<Arc<dyn Video>>>,
    /// Published by the source itself: `frame` must return None.
    native: bool,
}

fn pump<P: Producer>(
    mut p: P,
    video: PumpVideo,
    target: Target,
    peers: PumpPeers,
    stop: Arc<AtomicBool>,
    listener: Arc<Listener>,
    mut capacity: usize,
) -> io::Result<()> {
    let PumpVideo { arena, current, native } = video;
    let mut snapshots = std::collections::BTreeMap::new();
    let mut size = None;
    let mut pending = None;
    let mut error = None;
    let mut geometry = target.config().geometry;
    while !stop.load(Ordering::Acquire) {
        let reported_geometry = match callback(|| p.input_geometry()) {
            Ok(logical) => logical,
            Err(e) => {
                error = Some(e);
                break;
            }
        };
        if let Some((width, height)) = reported_geometry
            && let Err(e) = apply_logical(&target, &mut geometry, width, height)
        {
            error = Some(e);
            break;
        }
        target.tick();
        while let Some(work) = target.next() {
            let id = work.id;
            let outcome = callback(|| p.execute(work)).unwrap_or_else(|e| {
                error = Some(e);
                Outcome::Uncertain
            });
            if let Err(e) = target.complete(id, outcome) {
                error = Some(io::Error::other(format!("input completion: {e:?}")));
                break;
            }
        }
        if error.is_some() {
            break;
        }
        let changed = match callback(|| p.snapshots()) {
            Ok(v) => v,
            Err(e) => {
                error = Some(e);
                break;
            }
        };
        for snapshot in changed {
            snapshots.insert(snapshot.domain(), snapshot);
        }
        let mut events = Vec::new();
        let idle;
        {
            let mut guard = peers.workers.lock().unwrap();
            let Peers { workers, closed } = &mut *guard;
            // Retire prior demand before applying any successor presentation.
            events.resize_with(std::mem::take(closed), || Event::Closed);
            // Check for exit before draining the final Closed event. A peer
            // that finishes during the drain gets another turn.
            idle = peers.observed.is_some() && !workers.iter_mut().any(Peer::alive);
            for peer in workers.iter() {
                let mut channels = peer.channels.lock().unwrap();
                if let Some(c) = channels.as_mut()
                    && let Some(a) = c.affordances.as_ref()
                {
                    for (domain, snapshot) in &snapshots {
                        if c.sent.get(domain) != Some(snapshot) && a.publish(snapshot.clone()).is_ok() {
                            c.sent.insert(*domain, snapshot.clone());
                        }
                    }
                    while let Some(e) = a.poll() {
                        events.push(e)
                    }
                }
            }
        }
        for event in events {
            if let Err(e) = callback(|| p.affordance(event)) {
                error = Some(e);
                break;
            }
        }
        if error.is_some() {
            break;
        }
        let frame = match callback(|| p.frame()) {
            Ok(v) => v,
            Err(e) => {
                error = Some(e);
                break;
            }
        };
        if native {
            if let Some(frame) = frame {
                let _ = callback(|| p.recycle(frame));
                error = Some(io::Error::other("a natively published source returned a CPU frame"));
                break;
            }
            // A failed prime is the publication's failure too: the source
            // sees it on its next publish and replaces the video.
            let video = current.read().unwrap().clone();
            let _ = video.prime();
        }
        if let Some(frame) = frame {
            let result = (|| {
                let dims = (frame.descriptor.width, frame.descriptor.height, frame.descriptor.stride);
                let replacing = pending.map_or(dims, |(dims, _)| dims);
                // User callbacks run before taking the arena mutex. Catching a
                // callback panic must not poison an internal ownership lock.
                let logical = if pending.is_some() || size.is_some_and(|old| old != dims) || frame.bytes.len() > capacity {
                    Some(match reported_geometry {
                        Some(logical) => logical,
                        None => callback(|| p.input_size(replacing.0, replacing.1))?,
                    })
                } else {
                    None
                };
                let mut a = arena.lock().unwrap();
                // Avoid replacing the caller's correctly sized initial arena: a
                // consumer may attach before the first callback supplies its frame.
                if size.is_none() && pending.is_none() && frame.bytes.len() <= capacity {
                    size = Some(dims);
                }
                if pending.is_some() || size != Some(dims) || frame.bytes.len() > capacity {
                    let status = if pending.is_some() {
                        a.advance_reconfiguration()
                    } else {
                        pending = Some((dims, frame.bytes.len()));
                        a.reconfigure_cpu(frame.bytes.len())
                    };
                    match status {
                        Ok(ReconfigurationStatus::Ready { .. }) => {
                            let (installed, bytes) = pending.take().unwrap();
                            if let Some((width, height)) = logical {
                                apply_logical(&target, &mut geometry, width, height)?;
                            }
                            size = Some(installed);
                            capacity = bytes;
                            if installed != dims || frame.bytes.len() > capacity {
                                drop(a);
                                thread::sleep(Duration::from_millis(5));
                                return Ok(());
                            }
                        }
                        Ok(ReconfigurationStatus::PausedCapacity { .. }) => {
                            drop(a);
                            thread::sleep(Duration::from_millis(5));
                            return Ok(());
                        }
                        Err(e) => {
                            return Err(io::Error::other(e));
                        }
                    }
                }
                a.publish(frame.descriptor, &frame.bytes).map(|_| ()).map_err(io::Error::other)
            })();
            let recycled = callback(|| p.recycle(frame));
            // Always recycle, retaining a publication error as the root cause
            // if recycling also fails during shutdown.
            if let Err(e) = result.and(recycled) {
                error = Some(e);
                break;
            }
        }
        if idle && let Some(wake) = &peers.observed {
            if wake.recv().is_err() {
                break;
            }
        } else {
            thread::sleep(Duration::from_millis(5));
        }
    }
    // Caller callback panics are isolated above. Recovery from a library-internal
    // invariant panic/poisoned owner needs a separate ownership policy (#58):
    // unlocking inconsistent arena/Target state is not proof of clean release.
    // Cancel accepts, interrupt setup/media, join workers, then drop input
    // servers before draining the executor and freeing its target.
    stop.store(true, Ordering::Release);
    listener.cancel();
    let mut guard = peers.workers.lock().unwrap();
    let peers = &mut guard.workers;
    for peer in peers.iter() {
        peer.shutdown.shutdown();
    }
    for peer in peers.iter_mut() {
        if let Some(w) = peer.worker.take() {
            let _ = w.join();
        }
        if let Some(mut c) = peer.channels.lock().unwrap().take() {
            drop(c.input.take());
            drop(c.affordances.take());
            drop(c.notices.take());
        }
    }
    drop(guard);
    while let Some(work) = target.next() {
        let id = work.id;
        let outcome = callback(|| p.execute(work)).unwrap_or_else(|e| {
            error = Some(e);
            Outcome::Uncertain
        });
        let _ = target.complete(id, outcome);
    }
    if target.failed() {
        error = Some(io::Error::other("input cleanup failed"));
    }
    arena.lock().unwrap().stop();
    loop {
        let ready = arena.lock().unwrap().poll_shutdown_ready();
        match ready {
            Ok(true) => break,
            Ok(false) => thread::sleep(Duration::from_millis(5)),
            Err(e) => {
                error = Some(io::Error::other(e));
                break;
            }
        }
    }
    error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    // Review #57: an accept-thread panic cannot bypass joining the pump,
    // including the private shutdown path used by Drop. Use real thread owners.
    #[test]
    fn shutdown_joins_the_pump_after_accept_panics() {
        let endpoint = Endpoint::new(
            jackstay::local::Scope::User,
            &format!("toolkit-join-{}", std::process::id()),
            jackstay::local::Transport::LocalStream,
        )
        .unwrap();
        let listener = Arc::new(Listener::bind(&endpoint).unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let done = finished.clone();
        let accept = thread::spawn(|| panic!("accept failure"));
        let worker = thread::spawn(move || {
            while !flag.load(Ordering::Acquire) {
                thread::yield_now()
            }
            thread::sleep(Duration::from_millis(50));
            done.store(true, Ordering::Release);
            Ok(())
        });
        let arena = Arc::new(Mutex::new(
            ArenaProducer::new(ArenaConfig {
                resource_capacity: 3,
                retained_history: 1,
                producer_reserve: 1,
                payload_capacity: 4,
                memory_budget: 1 << 20,
                max_incarnations: 1,
                drain_timeout: Duration::from_secs(5),
            })
            .unwrap(),
        ));
        let video: Arc<dyn Video> = Arc::new(CpuMirror::always(arena.clone()));
        let mut source = Source {
            arena,
            video: Arc::new(RwLock::new(video)),
            generation: Default::default(),
            peers: Default::default(),
            listener,
            stop,
            accept: Some(accept),
            worker: Some(worker),
        };
        let error = source.shutdown().unwrap_err();
        assert!(error.to_string().contains("accept worker panicked"));
        assert!(finished.load(Ordering::Acquire), "shutdown returned before the pump joined");
        assert!(source.is_finished());
    }
}
