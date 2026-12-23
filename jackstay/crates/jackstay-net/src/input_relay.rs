//! Relays jackstay input transport connections over the bridge's control
//! connection.
//!
//! The input protocol (`jackstay::input::transport`) is a length-prefixed
//! byte stream over a connected Unix socket with no credentials, descriptor
//! passing or peer checks inside it, so the bridge carries it verbatim. On
//! the consumer host the ingress half accepts controller connections on an
//! owner-only socket; each becomes one relayed stream, opened on the control
//! connection with `Kind::Input` plus `INPUT_OPEN`, fed with the bytes read,
//! and closed with `INPUT_CLOSE` at EOF. On the producer host the egress half
//! answers an open by connecting to the executor's socket and relays the same
//! way back. Both directions share one type.
//!
//! Two rules keep the protocol's invariants intact across the hop. The relay
//! never originates or absorbs a frame: heartbeats are the peers' own proof
//! of liveness, and expiry stays end to end. And a relayed stream is one
//! connection, never transparently reconnected: a new stream is a new
//! controller incarnation whose cleanup the executor sees. Backpressure is
//! the blocking write on the control connection; a local peer that stops
//! reading is cut after a bounded wait rather than buffered.
//!
//! An open from the peer connects on its own short-lived thread, so the
//! control reader that delivered it (clock pongs, keyframe requests) never
//! waits on the executor. Bytes for the stream that arrive meanwhile are
//! held, up to [`PENDING_LIMIT`], and written first once it connects. A link
//! carries at most [`MAX_STREAMS`] relayed streams by default; an open
//! beyond that is answered with `INPUT_CLOSE`.

use std::{
    collections::HashMap,
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use jackstay::local::Stream;

use crate::wire::{Kind, Message, flags};

/// The control connection's writer, shared with the half's own control traffic.
pub type Outbound = Arc<Mutex<dyn Write + Send>>;

/// Opens the local stream for a relayed stream the peer opened.
pub type Connector = Box<dyn Fn() -> std::io::Result<Stream> + Send + Sync>;

/// Bytes read from a local stream per relayed message.
const CHUNK: usize = 16 * 1024;
/// [`InputRelay::write_timeout`] outside the tests.
const LOCAL_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Relayed streams one link carries at once, unless set otherwise.
pub const MAX_STREAMS: usize = 8;
/// Bytes held for a stream still connecting; more cuts the stream.
pub const PENDING_LIMIT: usize = 64 * 1024;

/// A stream the peer opened whose local connection is still being made.
#[derive(Default)]
struct Pending {
    held: Vec<u8>,
    /// The peer closed it, or it overflowed: drop the connection once made.
    closed: bool,
}

/// Both halves' relay: local streams keyed by stream id, and the control
/// connection's write side, shared with the half's own control traffic.
pub struct InputRelay {
    outbound: Outbound,
    streams: Mutex<HashMap<u32, Stream>>,
    /// Lock order: `pending` before `streams`.
    pending: Mutex<HashMap<u32, Pending>>,
    max_streams: AtomicUsize,
    pumps: Mutex<Vec<std::thread::JoinHandle<()>>>,
    seq: AtomicU64,
    next_id: AtomicU32,
    /// What an `INPUT_OPEN` from the peer connects to; `None` on the side
    /// that opens streams itself.
    target: Option<Connector>,
    /// How long a local peer may refuse bytes before its stream is cut.
    write_timeout: Duration,
    stop: Arc<AtomicBool>,
    pub opened: AtomicU64,
    pub closed: AtomicU64,
    pub bytes_out: AtomicU64,
    pub bytes_in: AtomicU64,
}

impl InputRelay {
    /// `outbound` is the control connection's writer. `target`, when given,
    /// is the local socket an open from the peer is connected to.
    pub fn new(outbound: Outbound, target: Option<PathBuf>, stop: Arc<AtomicBool>) -> Arc<Self> {
        let connector = target.map(|path| -> Connector { Box::new(move || UnixStream::connect(&path)) });
        Self::with_connector(outbound, connector, stop)
    }

    /// As [`InputRelay::new`], but an open from the peer calls `connector`
    /// for the local stream, for an executor reached some other way than a
    /// socket path (such as a fresh track handshake).
    pub fn with_connector(outbound: Outbound, target: Option<Connector>, stop: Arc<AtomicBool>) -> Arc<Self> {
        Self::with_write_timeout(outbound, target, stop, LOCAL_WRITE_TIMEOUT)
    }

    fn with_write_timeout(outbound: Outbound, target: Option<Connector>, stop: Arc<AtomicBool>, write_timeout: Duration) -> Arc<Self> {
        Arc::new(Self {
            outbound,
            streams: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            max_streams: AtomicUsize::new(MAX_STREAMS),
            pumps: Mutex::new(Vec::new()),
            seq: AtomicU64::new(1 << 32),
            next_id: AtomicU32::new(1),
            target,
            write_timeout,
            stop,
            opened: AtomicU64::new(0),
            closed: AtomicU64::new(0),
            bytes_out: AtomicU64::new(0),
            bytes_in: AtomicU64::new(0),
        })
    }

    /// Caps the relayed streams carried at once; opens beyond it are refused.
    pub fn set_max_streams(&self, max: usize) {
        self.max_streams.store(max, Ordering::Relaxed);
    }

    /// Whether another stream fits under the cap. Call with `pending` held.
    fn has_room(&self, pending: &HashMap<u32, Pending>) -> bool {
        let streams = self.streams.lock().expect("relay streams poisoned").len();
        streams + pending.len() < self.max_streams.load(Ordering::Relaxed)
    }

    /// Relays a locally accepted connection as a new stream. The open is
    /// written before the pump starts, so the peer always registers the
    /// stream before any data frame can arrive for it: the pump would
    /// otherwise race the open for the control writer and its first bytes
    /// (the controller's hello) would be dropped for an unknown stream.
    pub fn attach(self: &Arc<Self>, stream: Stream) -> std::io::Result<u32> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let reader = {
            let pending = self.pending.lock().expect("relay pending poisoned");
            if !self.has_room(&pending) {
                return Err(std::io::Error::other("too many relayed input streams"));
            }
            self.insert(id, stream)?
        };
        if let Err(e) = self.send(id, flags::INPUT_OPEN, Vec::new()) {
            self.close_local(id);
            return Err(e);
        }
        self.spawn_pump(id, reader);
        Ok(id)
    }

    /// Handles an `Input` message from the peer.
    pub fn on_message(self: &Arc<Self>, message: &Message) {
        let id = message.header.stream_id;
        if message.header.flags & flags::INPUT_OPEN != 0 {
            let mut pending = self.pending.lock().expect("relay pending poisoned");
            // A second open for a live id is the peer's mistake; closing it
            // would also close the stream already using the id, so drop it;
            // and its body bytes are deliberately discarded with it.
            if pending.contains_key(&id) || self.is_open(id) {
                return;
            }
            if self.target.is_none() || !self.has_room(&pending) {
                drop(pending);
                let _ = self.send(id, flags::INPUT_CLOSE, Vec::new());
                return;
            }
            // The opener makes the stream live once nothing is held for it, so
            // the open's own bytes are held before it starts: written after,
            // they would go to the local peer from here and wait on it.
            let mut opening = Pending::default();
            let overflowed = self.hold(&mut opening, message);
            pending.insert(id, opening);
            drop(pending);
            if let Err(e) = self.spawn_opener(id) {
                eprintln!("input relay: open of stream {id} did not start: {e}");
                self.pending.lock().expect("relay pending poisoned").remove(&id);
                let _ = self.send(id, flags::INPUT_CLOSE, Vec::new());
            } else if overflowed {
                self.cut_overflowed(id);
            }
            return;
        }
        {
            let mut pending = self.pending.lock().expect("relay pending poisoned");
            if let Some(p) = pending.get_mut(&id) {
                let overflowed = self.hold(p, message);
                drop(pending);
                if overflowed {
                    self.cut_overflowed(id);
                }
                return;
            }
        }
        if !message.body.is_empty() {
            self.bytes_in.fetch_add(message.body.len() as u64, Ordering::Relaxed);
            let failed = {
                let mut streams = self.streams.lock().expect("relay streams poisoned");
                match streams.get_mut(&id) {
                    Some(stream) => stream.write_all(&message.body).is_err(),
                    None => false,
                }
            };
            if failed {
                eprintln!("input relay: local peer of stream {id} stopped reading; cutting it");
                self.close_local(id);
                let _ = self.send(id, flags::INPUT_CLOSE, Vec::new());
            }
        }
        if message.header.flags & flags::INPUT_CLOSE != 0 {
            self.close_local(id);
        }
    }

    /// Holds what `message` carries for a stream still connecting. Whether it
    /// was more than fits, which closes the stream.
    fn hold(&self, pending: &mut Pending, message: &Message) -> bool {
        let mut overflowed = false;
        if !pending.closed {
            pending.held.extend_from_slice(&message.body);
            self.bytes_in.fetch_add(message.body.len() as u64, Ordering::Relaxed);
            overflowed = pending.held.len() > PENDING_LIMIT;
        }
        pending.closed |= overflowed || message.header.flags & flags::INPUT_CLOSE != 0;
        overflowed
    }

    /// Tells the peer its stream was closed for sending too much too soon.
    fn cut_overflowed(&self, id: u32) {
        eprintln!("input relay: stream {id} sent too much while connecting; cutting it");
        let _ = self.send(id, flags::INPUT_CLOSE, Vec::new());
    }

    /// Whether the relay currently carries `id`.
    #[must_use]
    pub fn is_open(&self, id: u32) -> bool {
        self.streams.lock().expect("relay streams poisoned").contains_key(&id)
    }

    /// Shuts every local stream; pump threads then end on their own. Openers
    /// still connecting are waited for, so a connector stuck in a handshake
    /// delays this by up to its own deadline.
    pub fn shutdown(&self) {
        for p in self.pending.lock().expect("relay pending poisoned").values_mut() {
            p.closed = true;
        }
        // An opener finishing meanwhile may still add a stream and its pump,
        // so close and join until nothing is left.
        loop {
            let ids: Vec<u32> = self.streams.lock().expect("relay streams poisoned").keys().copied().collect();
            for id in ids {
                self.close_local(id);
            }
            let pumps = std::mem::take(&mut *self.pumps.lock().expect("relay pumps poisoned"));
            if pumps.is_empty() {
                break;
            }
            for pump in pumps {
                let _ = pump.join();
            }
        }
    }

    /// Connects stream `id`, which the peer opened, on its own thread. Once
    /// connected, the held bytes are written before the stream is visible to
    /// [`InputRelay::on_message`], so they keep their order. The writes happen
    /// outside the `pending` lock (more bytes may be held meanwhile and are
    /// written next), so a local peer slow to read never stalls the caller.
    fn spawn_opener(self: &Arc<Self>, id: u32) -> std::io::Result<()> {
        let relay = self.clone();
        let opener = std::thread::Builder::new()
            .name(format!("jackstay-input-open-{id}"))
            .spawn(move || {
                let target = relay.target.as_ref().expect("an opener needs a target");
                match target().and_then(|stream| relay.deliver_held(id, stream)) {
                    // The peer already knows this stream (its open is what
                    // we are answering), so the pump may start at once.
                    Ok(Some(reader)) => relay.spawn_pump(id, reader),
                    Ok(None) => {}
                    Err(e) => {
                        eprintln!("input relay: open of stream {id} failed: {e}");
                        relay.pending.lock().expect("relay pending poisoned").remove(&id);
                        let _ = relay.send(id, flags::INPUT_CLOSE, Vec::new());
                    }
                }
            })?;
        let mut pumps = self.pumps.lock().expect("relay pumps poisoned");
        pumps.retain(|pump| !pump.is_finished());
        pumps.push(opener);
        Ok(())
    }

    /// Writes what is held for pending stream `id` to its new connection
    /// until nothing is, then makes the stream live and returns its pump's
    /// reader. `None` when the stream was closed meanwhile.
    fn deliver_held(&self, id: u32, mut stream: Stream) -> std::io::Result<Option<Stream>> {
        let reader = self.prepare(&stream)?;
        loop {
            let held = {
                let mut pending = self.pending.lock().expect("relay pending poisoned");
                let Some(p) = pending.get_mut(&id) else { return Ok(None) };
                if p.closed {
                    pending.remove(&id);
                    return Ok(None);
                }
                if p.held.is_empty() {
                    pending.remove(&id);
                    self.streams.lock().expect("relay streams poisoned").insert(id, stream);
                    self.opened.fetch_add(1, Ordering::Relaxed);
                    return Ok(Some(reader));
                }
                std::mem::take(&mut p.held)
            };
            stream.write_all(&held)?;
        }
    }

    /// Readies a local stream for relaying and returns a reader clone.
    fn prepare(&self, stream: &Stream) -> std::io::Result<Stream> {
        // macOS accepted sockets inherit the listener's O_NONBLOCK; the pump
        // reads blocking and must not read a spurious WouldBlock as EOF.
        stream.set_nonblocking(false)?;
        stream.set_write_timeout(Some(self.write_timeout))?;
        stream.try_clone()
    }

    /// Records `stream` under `id` and returns a reader clone for its pump.
    /// The pump is started separately so the caller can order the open first.
    fn insert(&self, id: u32, stream: Stream) -> std::io::Result<Stream> {
        let reader = self.prepare(&stream)?;
        self.streams.lock().expect("relay streams poisoned").insert(id, stream);
        self.opened.fetch_add(1, Ordering::Relaxed);
        Ok(reader)
    }

    fn spawn_pump(self: &Arc<Self>, id: u32, reader: Stream) {
        let relay = self.clone();
        let mut pumps = self.pumps.lock().expect("relay pumps poisoned");
        if self.stop.load(Ordering::Acquire) {
            self.close_local(id);
            return;
        }
        pumps.retain(|pump| !pump.is_finished());
        match std::thread::Builder::new()
            .name(format!("jackstay-input-relay-{id}"))
            .spawn(move || relay.pump(id, reader))
        {
            Ok(pump) => pumps.push(pump),
            Err(e) => {
                self.close_local(id);
                eprintln!("input relay: pump for stream {id} did not start: {e}");
            }
        }
    }

    fn pump(self: Arc<Self>, id: u32, mut reader: Stream) {
        let mut buf = vec![0u8; CHUNK];
        while !self.stop.load(Ordering::Relaxed) {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    self.bytes_out.fetch_add(n as u64, Ordering::Relaxed);
                    if self.send(id, 0, buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        // EOF or failure on the local side: tell the peer and forget the stream.
        if self.streams.lock().expect("relay streams poisoned").remove(&id).is_some() {
            self.closed.fetch_add(1, Ordering::Relaxed);
            let _ = self.send(id, flags::INPUT_CLOSE, Vec::new());
        }
    }

    fn close_local(&self, id: u32) {
        if let Some(stream) = self.streams.lock().expect("relay streams poisoned").remove(&id) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            self.closed.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn send(&self, id: u32, stream_flags: u16, body: Vec<u8>) -> std::io::Result<()> {
        let mut message = Message::new(Kind::Input, self.seq.fetch_add(1, Ordering::Relaxed), body);
        message.header.stream_id = id;
        message.header.flags = stream_flags;
        let mut out = self.outbound.lock().expect("control writer poisoned");
        let mut out: &mut (dyn Write + Send) = &mut *out;
        message.write_to(&mut out).map_err(|e| std::io::Error::other(e.to_string()))
    }
}

/// Binds `path` for controller connections: fresh, owner-only, unlinked on
/// drop. Accepting runs on its own thread and hands each connection to the
/// relay.
pub struct InputListener {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl InputListener {
    pub fn bind(path: &Path, relay: Arc<InputRelay>) -> std::io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        if path.exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{}: path exists; another publication may own it", path.display()),
            ));
        }
        let listener = std::os::unix::net::UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            std::thread::Builder::new().name("jackstay-input-accept".into()).spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if let Err(e) = relay.attach(stream) {
                                eprintln!("input relay: attach failed: {e}");
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
                        Err(e) => {
                            eprintln!("input relay: accept: {e}");
                            break;
                        }
                    }
                }
            })?
        };
        Ok(Self {
            path: path.to_path_buf(),
            stop,
            thread: Some(thread),
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for InputListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    /// Only ends a test that hangs.
    const HANG: Duration = Duration::from_secs(60);

    fn input(id: u32, stream_flags: u16, body: &[u8]) -> Message {
        let mut m = Message::new(Kind::Input, 0, body.to_vec());
        m.header.stream_id = id;
        m.header.flags = stream_flags;
        m
    }

    /// Reads the next message the relay sent, failing after `within`.
    fn next_sent(link: &mut UnixStream, within: Duration) -> Message {
        link.set_read_timeout(Some(within)).unwrap();
        Message::read_from(link).unwrap().expect("the link closed")
    }

    fn small_send_buffer(socket: &UnixStream) {
        use std::os::fd::AsRawFd;
        let size: libc::c_int = 4096;
        // SAFETY: a live descriptor and an int-sized option value.
        let result = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                (&raw const size).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        assert_eq!(result, 0, "setsockopt: {}", std::io::Error::last_os_error());
    }

    /// A connector that fails answers the open with `INPUT_CLOSE`.
    #[test]
    fn a_failed_open_is_closed_on_the_link() {
        let stop = Arc::new(AtomicBool::new(true));
        let (link_near, mut link_far) = UnixStream::pair().unwrap();
        let connector: Connector = Box::new(|| Err(std::io::Error::other("no input track")));
        let relay = InputRelay::with_connector(Arc::new(Mutex::new(link_near)), Some(connector), stop);
        relay.on_message(&input(7, flags::INPUT_OPEN, b"hello"));
        let close = next_sent(&mut link_far, HANG);
        assert_eq!((close.header.stream_id, close.header.flags), (7, flags::INPUT_CLOSE));
        relay.shutdown();
        assert!(!relay.is_open(7));
    }

    /// A repeated open for a live stream is dropped: it neither closes the
    /// stream nor reaches it.
    #[test]
    fn a_repeated_open_leaves_the_live_stream_alone() {
        let stop = Arc::new(AtomicBool::new(false));
        let (link_near, mut link_far) = UnixStream::pair().unwrap();
        let (executor_near, mut executor) = UnixStream::pair().unwrap();
        let slot = Mutex::new(Some(executor_near));
        let connector: Connector = Box::new(move || slot.lock().unwrap().take().ok_or_else(|| std::io::Error::other("used")));
        let relay = InputRelay::with_connector(Arc::new(Mutex::new(link_near)), Some(connector), stop.clone());
        relay.on_message(&input(3, flags::INPUT_OPEN, b"one "));
        let deadline = std::time::Instant::now() + HANG;
        while !relay.is_open(3) {
            assert!(std::time::Instant::now() < deadline, "never connected");
            std::thread::sleep(Duration::from_millis(5));
        }
        relay.on_message(&input(3, flags::INPUT_OPEN, b"dup "));
        relay.on_message(&input(3, 0, b"two"));
        let mut got = vec![0; 7];
        executor.set_read_timeout(Some(HANG)).unwrap();
        executor.read_exact(&mut got).unwrap();
        assert_eq!(got, b"one two");
        assert!(relay.is_open(3));
        link_far.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        assert!(Message::read_from(&mut link_far).is_err(), "nothing was closed on the link");
        stop.store(true, Ordering::Relaxed);
        relay.shutdown();
    }

    /// A slow open does not hold up the caller, and bytes sent while it
    /// connects arrive first and in order.
    #[test]
    fn a_slow_open_neither_blocks_nor_reorders() {
        let stop = Arc::new(AtomicBool::new(false));
        let (link_near, _link_far) = UnixStream::pair().unwrap();
        let (executor_near, mut executor) = UnixStream::pair().unwrap();
        let slot = Mutex::new(Some(executor_near));
        // The open lasts until the test ends it.
        let (connect, connecting) = mpsc::channel();
        let connecting = Mutex::new(connecting);
        let connector: Connector = Box::new(move || {
            let ended = connecting.lock().unwrap().recv_timeout(HANG);
            ended.map_err(|_| std::io::Error::other("the caller waited for the open"))?;
            slot.lock().unwrap().take().ok_or_else(|| std::io::Error::other("used"))
        });
        let relay = InputRelay::with_connector(Arc::new(Mutex::new(link_near)), Some(connector), stop.clone());
        relay.on_message(&input(1, flags::INPUT_OPEN, b"one "));
        relay.on_message(&input(1, 0, b"two "));
        // Both returned with the open still under way.
        connect.send(()).expect("on_message waited for the open");
        let deadline = std::time::Instant::now() + HANG;
        while !relay.is_open(1) {
            assert!(std::time::Instant::now() < deadline, "never connected");
            std::thread::sleep(Duration::from_millis(5));
        }
        relay.on_message(&input(1, 0, b"three"));
        let mut got = vec![0; 13];
        executor.set_read_timeout(Some(HANG)).unwrap();
        executor.read_exact(&mut got).unwrap();
        assert_eq!(got, b"one two three");
        stop.store(true, Ordering::Relaxed);
        relay.shutdown();
    }

    /// A local peer that never reads, while held bytes are being written to
    /// it, does not stall the caller either: not even when the open's own
    /// bytes are the ones it won't take and it connects at once.
    #[test]
    fn a_stuck_local_peer_does_not_stall_the_caller() {
        let stop = Arc::new(AtomicBool::new(false));
        let (link_near, _link_far) = UnixStream::pair().unwrap();
        let (executor_near, mut executor) = UnixStream::pair().unwrap();
        small_send_buffer(&executor_near);
        executor.set_read_timeout(Some(HANG)).unwrap();
        let slot = Mutex::new(Some(executor_near));
        let connector: Connector = Box::new(move || slot.lock().unwrap().take().ok_or_else(|| std::io::Error::other("used")));
        // The write isn't cut while the test looks: only the peer ending ends it.
        let relay = InputRelay::with_write_timeout(Arc::new(Mutex::new(link_near)), Some(connector), stop.clone(), HANG);
        // Holds the caller where it has started the opener and not yet
        // returned, so the opener always gets there first.
        let pumps = relay.pumps.lock().unwrap();
        let caller = std::thread::spawn({
            let relay = relay.clone();
            move || {
                relay.on_message(&input(1, flags::INPUT_OPEN, &[0; PENDING_LIMIT]));
                relay.on_message(&input(1, 0, b"more"));
                relay.on_message(&input(2, flags::INPUT_CLOSE, b""));
            }
        });
        // Its first byte is here, so the opener is writing the rest, which the peer never reads and
        // no buffer holds.
        executor.read_exact(&mut [0]).expect("the opener writes the open's own bytes");
        drop(pumps);
        caller.join().unwrap();
        // The write ends by being cut, which ends the stream's wait to open.
        assert!(relay.pending.lock().unwrap().contains_key(&1), "on_message waited for the write");
        // Ending the peer fails the write; the stream is closed, not opened.
        drop(executor);
        stop.store(true, Ordering::Relaxed);
        relay.shutdown();
        assert!(!relay.is_open(1));
    }

    /// Opens beyond the cap are refused on the link; those within it connect.
    #[test]
    fn opens_beyond_the_cap_are_refused() {
        let stop = Arc::new(AtomicBool::new(false));
        let (link_near, mut link_far) = UnixStream::pair().unwrap();
        let executors = Arc::new(Mutex::new(Vec::new()));
        let connector: Connector = {
            let executors = executors.clone();
            Box::new(move || {
                let (near, far) = UnixStream::pair()?;
                executors.lock().unwrap().push(far);
                Ok(near)
            })
        };
        let relay = InputRelay::with_connector(Arc::new(Mutex::new(link_near)), Some(connector), stop.clone());
        relay.set_max_streams(2);
        for id in 1..=3 {
            relay.on_message(&input(id, flags::INPUT_OPEN, b""));
        }
        let close = next_sent(&mut link_far, HANG);
        assert_eq!((close.header.stream_id, close.header.flags), (3, flags::INPUT_CLOSE));
        let deadline = std::time::Instant::now() + HANG;
        while !(relay.is_open(1) && relay.is_open(2)) {
            assert!(std::time::Instant::now() < deadline, "the first two never connected");
            std::thread::sleep(Duration::from_millis(5));
        }
        // A closed stream frees its place.
        relay.on_message(&input(1, flags::INPUT_CLOSE, b""));
        relay.on_message(&input(4, flags::INPUT_OPEN, b""));
        let deadline = std::time::Instant::now() + HANG;
        while !relay.is_open(4) {
            assert!(std::time::Instant::now() < deadline, "stream 4 never connected");
            std::thread::sleep(Duration::from_millis(5));
        }
        // A local attach counts against the same cap.
        let (_controller, controller_far) = UnixStream::pair().unwrap();
        assert!(relay.attach(controller_far).is_err());
        stop.store(true, Ordering::Relaxed);
        relay.shutdown();
    }

    /// The stream's open reaches the peer before its data, even when the
    /// controller's bytes are already waiting: `attach` writes `INPUT_OPEN`
    /// before the pump exists, so the first framed message on the link is the
    /// open. Without that ordering the peer drops the data for an unknown
    /// stream and the controller hangs.
    #[test]
    fn the_open_precedes_the_data_on_the_link() {
        let stop = Arc::new(AtomicBool::new(false));
        let (link_near, mut link_far) = UnixStream::pair().unwrap();
        let relay = InputRelay::new(Arc::new(Mutex::new(link_near)), None, stop.clone());
        let (mut controller, controller_far) = UnixStream::pair().unwrap();
        // The controller's first bytes are already on the socket when attach runs.
        controller.write_all(b"HELLO-BYTES").unwrap();
        relay.attach(controller_far).unwrap();
        let first = Message::read_from(&mut link_far).unwrap().unwrap();
        assert_eq!(first.header.kind, Kind::Input);
        assert!(first.header.flags & flags::INPUT_OPEN != 0, "first message must be the open");
        assert!(first.body.is_empty());
        let second = Message::read_from(&mut link_far).unwrap().unwrap();
        assert_eq!(second.header.flags & flags::INPUT_OPEN, 0);
        assert_eq!(second.body, b"HELLO-BYTES");
        stop.store(true, Ordering::Relaxed);
    }

    /// Two relays joined by a socket pair standing in for the control link:
    /// bytes pass both ways on an opened stream, and an EOF on one end closes
    /// the other.
    #[test]
    fn bytes_and_eof_cross_the_link() {
        let stop = Arc::new(AtomicBool::new(false));
        let (link_a, link_b) = UnixStream::pair().unwrap();
        let dir = std::env::temp_dir().join(format!("jsb-relay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let executor_path = dir.join("x");
        let executor = std::os::unix::net::UnixListener::bind(&executor_path).unwrap();

        let consumer = InputRelay::new(Arc::new(Mutex::new(link_a.try_clone().unwrap())), None, stop.clone());
        let producer = InputRelay::new(
            Arc::new(Mutex::new(link_b.try_clone().unwrap())),
            Some(executor_path.clone()),
            stop.clone(),
        );
        // Each side reads its end of the link on a thread and feeds its own
        // relay, as the halves' control loops do: what the producer writes to
        // link_b arrives on link_a for the consumer, and the other way round.
        let _readers = [(link_a, consumer.clone()), (link_b, producer.clone())].map(|(mut link, relay)| {
            std::thread::spawn(move || {
                while let Ok(Some(m)) = Message::read_from(&mut link) {
                    relay.on_message(&m);
                }
            })
        });

        let (mut controller, controller_far) = UnixStream::pair().unwrap();
        let id = consumer.attach(controller_far).unwrap();
        let (mut server, _) = executor.accept().unwrap();
        controller.write_all(b"hello executor").unwrap();
        let mut buf = [0u8; 14];
        server.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hello executor");
        server.write_all(b"welcome").unwrap();
        let mut back = [0u8; 7];
        controller.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"welcome");

        drop(controller);
        let mut rest = Vec::new();
        server.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty());
        let deadline = std::time::Instant::now() + HANG;
        while producer.is_open(id) || consumer.is_open(id) {
            assert!(std::time::Instant::now() < deadline, "the end of the stream never crossed");
            std::thread::sleep(Duration::from_millis(10));
        }
        stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The listener accepts real (macOS-nonblocking-inheriting) sockets and
    /// the pump reads them without treating an idle read as EOF: bytes pass
    /// both ways. This is the case the socket-pair tests miss.
    #[test]
    fn a_listener_accepted_stream_relays_without_a_spurious_close() {
        let stop = Arc::new(AtomicBool::new(false));
        let (link_a, link_b) = UnixStream::pair().unwrap();
        let dir = std::env::temp_dir().join(format!("jsb-relay-listen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let executor_path = dir.join("x");
        let executor = std::os::unix::net::UnixListener::bind(&executor_path).unwrap();
        let consumer = InputRelay::new(Arc::new(Mutex::new(link_a.try_clone().unwrap())), None, stop.clone());
        let producer = InputRelay::new(
            Arc::new(Mutex::new(link_b.try_clone().unwrap())),
            Some(executor_path.clone()),
            stop.clone(),
        );
        let _readers = [(link_a, consumer.clone()), (link_b, producer.clone())].map(|(mut link, relay)| {
            std::thread::spawn(move || {
                while let Ok(Some(m)) = Message::read_from(&mut link) {
                    relay.on_message(&m);
                }
            })
        });
        let listen_path = dir.join("i");
        let _listener = InputListener::bind(&listen_path, consumer.clone()).unwrap();
        let mut controller = UnixStream::connect(&listen_path).unwrap();
        let (mut server, _) = executor.accept().unwrap();
        controller.write_all(b"hello executor").unwrap();
        let mut buf = [0u8; 14];
        server.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hello executor");
        server.write_all(b"welcome back").unwrap();
        let mut back = [0u8; 12];
        controller.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"welcome back");
        stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real input protocol through the two relays: hello and welcome,
    /// an event executed and acknowledged, and the controller's close seen
    /// by the executor as a cleanup it completes.
    #[test]
    fn the_input_protocol_survives_the_relay() {
        use jackstay::input::{
            Config, Event, Mode, Operation, Outcome, Position, Status, Target,
            transport::{Client, Server},
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (link_a, link_b) = UnixStream::pair().unwrap();
        let dir = std::env::temp_dir().join(format!("jsb-relay-proto-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let executor_path = dir.join("x");
        let executor_listener = std::os::unix::net::UnixListener::bind(&executor_path).unwrap();
        let consumer = InputRelay::new(Arc::new(Mutex::new(link_a.try_clone().unwrap())), None, stop.clone());
        let producer = InputRelay::new(
            Arc::new(Mutex::new(link_b.try_clone().unwrap())),
            Some(executor_path.clone()),
            stop.clone(),
        );
        let _readers = [(link_a, consumer.clone()), (link_b, producer.clone())].map(|(mut link, relay)| {
            std::thread::spawn(move || {
                while let Ok(Some(m)) = Message::read_from(&mut link) {
                    relay.on_message(&m);
                }
            })
        });

        // Executor side: a target served on whatever the producer relay connects.
        let target = Target::new(Config::default()).unwrap();
        let executor_target = target.clone();
        let executor = std::thread::spawn(move || {
            let (stream, _) = executor_listener.accept().unwrap();
            let server = Server::start(executor_target.clone(), stream).unwrap();
            let mut events = 0;
            let mut cleanups = 0;
            let deadline = std::time::Instant::now() + HANG;
            while std::time::Instant::now() < deadline {
                match executor_target.next() {
                    Some(work) => {
                        match work.operation {
                            Operation::Event(_) => events += 1,
                            Operation::Cleanup { .. } => cleanups += 1,
                        }
                        executor_target.complete(work.id, Outcome::Executed).unwrap();
                    }
                    None if server.finished() && executor_target.idle() && cleanups > 0 => break,
                    None => std::thread::sleep(Duration::from_millis(2)),
                }
            }
            (events, cleanups)
        });

        // Controller side, as the SDL viewer would connect.
        let (controller_near, controller_far) = UnixStream::pair().unwrap();
        consumer.attach(controller_far).unwrap();
        let client = Client::connect(controller_near, Mode::Cooperative).unwrap();
        let sequence = client
            .send(Event::Motion(Position {
                revision: 1,
                x: 10.0,
                y: 20.0,
            }))
            .unwrap();
        let start = std::time::Instant::now();
        let status = loop {
            if let Some(s) = client.poll() {
                break s;
            }
            assert!(start.elapsed() < HANG, "no completion through the relay");
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(
            status,
            Status::Completed {
                sequence,
                outcome: Outcome::Executed
            }
        );
        client.close();
        let (events, cleanups) = executor.join().unwrap();
        assert_eq!((events, cleanups), (1, 1));
        stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
