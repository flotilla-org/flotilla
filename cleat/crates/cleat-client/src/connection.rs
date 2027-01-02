//! Run a [`Client`] over blocking streams, or joined to a host in this process.
//! Any thread may use the client.
//!
//! One lock guards the client. A joined host is handed messages under it, as
//! they are, and delivers its own from its own thread.
//!
//! For a stream, a thread opens it and reads. Messages are encoded under it, in the client's
//! order, and written with it released, by one thread at a time. That thread
//! also writes what others add meanwhile, so a slow daemon holds up one thread,
//! which may be the reader, and no other.

use std::{
    any::Any,
    collections::VecDeque,
    io::{Read, Write},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use cleat_protocol::{
    image_backing::ImageBacking,
    limit::Limit,
    message::{ClientMessage, DaemonMessage},
    packet::{DirectorySnapshot, ImageFile, PacketSubscribeRequest},
};

use crate::{
    blocking::SUPERSEDED_RETRIES,
    client::{Action, Client, Retry},
    handshake::{self, Connected, HandshakeError},
    speech::Speaker,
    transport::{ByteStream, Ended, Host, Link, Open},
    wire::{Received, Wire, IDLE_READ},
};

/// What a read of a connection takes at once while more is there than it waited with.
const BUSY_READ: usize = 64 * 1024;

/// Called after a change that someone looking would see, on whichever thread
/// made it.
pub type WakeFn = Arc<dyn Fn() + Send + Sync + 'static>;

/// How long a write under way gets to finish when the connection is shut down:
/// it may carry input that its sender was told is sent.
const LAST_WRITE: Duration = Duration::from_secs(1);

/// How long a screen is unchanged before an observing client hears that it is stable: as
/// long as `cleat list` waits.
const OBSERVED_STABLE_MS: u64 = 1000;

/// What is at the other end, and how messages get there.
enum Peer {
    Stream(Box<dyn Open>),
    Joined(Arc<dyn Host>),
}

pub struct Connection {
    peer: Peer,
    subscribe: PacketSubscribeRequest,
    started: Instant,
    wake: WakeFn,
    state: Mutex<State>,
    /// Told when the client may have changed, and when a write ends.
    changed: Condvar,
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// Told when a stream has opened, and when the connection is to stop.
    opened: Condvar,
}

struct State {
    client: Client,
    stop: bool,
    /// The client asked for a stream.
    connect: bool,
    link: Option<Arc<dyn Link>>,
    writer: Option<Box<dyn Write + Send>>,
    /// Turns messages into what the stream's daemon understands.
    speaker: Option<Speaker>,
    /// Encoded messages in the order they are to be sent.
    outgoing: VecDeque<Vec<u8>>,
    /// A thread has the writer, and sends whatever is added meanwhile.
    writing: bool,
    /// Which stream the writer belongs to.
    stream: u64,
}

impl State {
    /// Do what the client wants. The first message that could not be encoded
    /// is the error.
    fn pump(&mut self, peer: &Peer) -> Result<(), String> {
        let mut result = Ok(());
        let mut send = |message: ClientMessage, speaker: &mut Option<Speaker>, outgoing: &mut VecDeque<Vec<u8>>| match peer {
            Peer::Joined(host) => host.send(message),
            Peer::Stream(_) => {
                match speaker.as_mut().ok_or_else(|| "daemon connection is down".into()).and_then(|to| to.encode(&message)) {
                    Ok(bytes) if bytes.is_empty() => {}
                    Ok(bytes) => outgoing.push_back(bytes),
                    Err(err) if result.is_ok() => result = Err(err),
                    Err(_) => {}
                }
            }
        };
        while let Some(action) = self.client.next_action() {
            match action {
                Action::Connect => self.connect = true,
                Action::Disconnect => {
                    if let Some(link) = &self.link {
                        link.close();
                    }
                }
                Action::Send(message) => send(message, &mut self.speaker, &mut self.outgoing),
                Action::OpenImage { channel, file } => {
                    let opened = open_image(&file);
                    self.client.image_opened(channel, &file, opened);
                }
            }
        }
        result
    }

    /// Forget the stream. A write under way keeps its writer until it fails.
    fn close_stream(&mut self) {
        self.link = None;
        self.writer = None;
        self.speaker = None;
        self.outgoing.clear();
        self.stream += 1;
    }
}

#[cfg(feature = "local-images")]
fn open_image(file: &ImageFile) -> Option<ImageBacking> {
    ImageBacking::acquire(file)
}

#[cfg(not(feature = "local-images"))]
fn open_image(_file: &ImageFile) -> Option<ImageBacking> {
    None
}

impl Connection {
    /// Open a connection that lists the sessions with every tag in
    /// `selectors`, and keep it open until [`Self::shutdown`].
    pub fn open(opener: Box<dyn Open>, selectors: Vec<String>, wake: WakeFn) -> Arc<Self> {
        Self::open_with(opener, PacketSubscribeRequest { selectors, virtual_placements: true, views: true, ..Default::default() }, wake)
    }

    /// As [`Self::open`], for a connection that may do no more than `limit` says.
    /// A daemon from before limits does not get one: it refuses.
    pub fn open_limited(opener: Box<dyn Open>, selectors: Vec<String>, limit: Limit, wake: WakeFn) -> Arc<Self> {
        let limit = Some(limit);
        Self::open_with(
            opener,
            PacketSubscribeRequest { selectors, virtual_placements: true, views: true, limit, ..Default::default() },
            wake,
        )
    }

    /// As [`Self::open`], and hear what the daemon sees of those sessions, attached or not
    /// ([`Client::observations`]). An older daemon is asked for what it can say of them.
    pub fn open_observing(opener: Box<dyn Open>, selectors: Vec<String>, wake: WakeFn) -> Arc<Self> {
        let subscribe = PacketSubscribeRequest {
            selectors,
            virtual_placements: true,
            views: true,
            observations: true,
            program_status: true,
            recognizer_roles: true,
            screen_activity_stable_ms: Some(OBSERVED_STABLE_MS),
            ..Default::default()
        };
        Self::open_with(opener, subscribe, wake)
    }

    fn open_with(opener: Box<dyn Open>, subscribe: PacketSubscribeRequest, wake: WakeFn) -> Arc<Self> {
        let subscribe = handshake::offer(subscribe);
        let connection = Arc::new(Self::new(Client::new(opener.retry()), Peer::Stream(opener), subscribe, wake));
        let start = |name: &str, run: fn(&Self)| {
            let connection = Arc::clone(&connection);
            std::thread::Builder::new().name(name.into()).spawn(move || run(&connection)).expect("spawn daemon connection thread")
        };
        let threads = vec![start("cleat-daemon-io", Self::run), start("cleat-daemon-time", Self::keep_time)];
        *connection.threads.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = threads;
        connection
    }

    /// Join a client to a host in this process. It is connected from the start,
    /// has views, and stays connected until [`Self::shutdown`].
    pub fn join(host: Arc<dyn Host>, directory: DirectorySnapshot, wake: WakeFn) -> Arc<Self> {
        let mut client = Client::new(Retry::UntilFailure);
        client.connected(Duration::ZERO, Connected { directory, warning: None, views: true, alive_every: None });
        client.take_changed();
        Arc::new(Self::new(client, Peer::Joined(host), PacketSubscribeRequest::default(), wake))
    }

    fn new(client: Client, peer: Peer, subscribe: PacketSubscribeRequest, wake: WakeFn) -> Self {
        Self {
            state: Mutex::new(State {
                client,
                stop: false,
                connect: false,
                link: None,
                writer: None,
                speaker: None,
                outgoing: VecDeque::new(),
                writing: false,
                stream: 0,
            }),
            peer,
            subscribe,
            started: Instant::now(),
            wake,
            changed: Condvar::new(),
            threads: Mutex::default(),
            opened: Condvar::new(),
        }
    }

    /// A short name for the way to the host, to show.
    pub fn kind(&self) -> &'static str {
        match &self.peer {
            Peer::Stream(opener) => opener.kind(),
            Peer::Joined(host) => host.kind(),
        }
    }

    /// What opens the stream, if it is an `O`.
    pub fn opener<O: Open>(&self) -> Option<&O> {
        match &self.peer {
            Peer::Stream(opener) => (&**opener as &dyn Any).downcast_ref(),
            Peer::Joined(_) => None,
        }
    }

    /// The host this is joined to, if it is an `H`.
    pub fn joined<H: Host>(&self) -> Option<&H> {
        match &self.peer {
            Peer::Stream(_) => None,
            Peer::Joined(host) => (&**host as &dyn Any).downcast_ref(),
        }
    }

    /// Take what a joined host says, in one step: whoever looks sees all of it.
    pub fn deliver(&self, messages: impl IntoIterator<Item = DaemonMessage>) {
        let mut state = self.lock();
        for message in messages {
            state.client.received(message);
        }
        let _ = state.pump(&self.peer);
        let _ = self.finish(state);
    }

    /// The joined host has ended, and takes no more messages.
    pub fn lost(&self, reason: &str) {
        let now = self.now();
        self.update(|client| {
            client.disconnected(now);
            client.ended(false, reason.into());
        });
    }

    /// Wait until the client is as `done` wants it. False when it is not in time.
    pub fn wait(&self, limit: Duration, mut done: impl FnMut(&Client) -> bool) -> bool {
        let deadline = Instant::now() + limit;
        let mut state = self.lock();
        while !done(&state.client) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self.changed.wait_timeout(state, left).unwrap_or_else(std::sync::PoisonError::into_inner).0;
        }
        true
    }

    /// Look at the client.
    pub fn read<R>(&self, read: impl FnOnce(&Client) -> R) -> R {
        read(&self.lock().client)
    }

    /// Use the client, then send what it wants sent. The result is `act`'s, or
    /// why its messages were not sent. Messages left to a thread that is
    /// writing count as sent, as do those in the stream's own buffer.
    pub fn act<R>(&self, act: impl FnOnce(&mut Client) -> Result<R, String>) -> Result<R, String> {
        let mut state = self.lock();
        let result = act(&mut state.client);
        let sent = state.pump(&self.peer).and(self.finish(state));
        result.and_then(|result| sent.map(|()| result))
    }

    /// As [`Self::act`], where a lost message does not matter to the caller:
    /// a new connection says it again.
    pub fn update<R>(&self, update: impl FnOnce(&mut Client) -> R) -> R {
        let mut state = self.lock();
        let result = update(&mut state.client);
        let _ = state.pump(&self.peer);
        let _ = self.finish(state);
        result
    }

    /// End the connection and its thread. What was sent before is written.
    pub fn shutdown(&self) {
        if let Peer::Joined(host) = &self.peer {
            host.close();
            return self.lost("the session host has stopped");
        }
        let link = {
            let mut state = self.lock();
            state.stop = true;
            self.changed.notify_all();
            self.opened.notify_all();
            let deadline = Instant::now() + LAST_WRITE;
            while state.writing {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                state = self.changed.wait_timeout(state, left).unwrap_or_else(std::sync::PoisonError::into_inner).0;
            }
            state.link.clone()
        };
        if let Some(link) = link {
            link.abort();
        }
        for thread in std::mem::take(&mut *self.threads.lock().unwrap_or_else(std::sync::PoisonError::into_inner)) {
            let _ = thread.join();
        }
    }

    /// A panic in one caller must not turn every later call into another. The
    /// client's state is whole between its methods, so keep it and let a
    /// broken connection report itself.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    /// Release the lock, then write and wake as the change asks.
    fn finish<'a>(&'a self, mut state: MutexGuard<'a, State>) -> Result<(), String> {
        let changed = state.client.take_changed();
        self.changed.notify_all();
        let written = self.flush(state);
        if changed {
            (self.wake)();
        }
        written
    }

    fn flush<'a>(&'a self, mut state: MutexGuard<'a, State>) -> Result<(), String> {
        if state.writing {
            return Ok(());
        }
        while !state.outgoing.is_empty() {
            let Some(mut writer) = state.writer.take() else {
                state.outgoing.clear();
                return Err("daemon connection is down".into());
            };
            let batch: Vec<Vec<u8>> = state.outgoing.drain(..).collect();
            let stream = state.stream;
            state.writing = true;
            drop(state);
            let written = writer.write_all(&batch.concat()).and_then(|()| writer.flush());
            state = self.lock();
            state.writing = false;
            self.changed.notify_all();
            match written {
                Ok(()) if state.stream == stream => state.writer = Some(writer),
                // The stream was replaced meanwhile, and so was its writer.
                Ok(()) => {}
                // The reader finds the stream broken and opens another.
                Err(err) if state.stream == stream => {
                    state.outgoing.clear();
                    return Err(format!("write packet frame: {err}"));
                }
                Err(_) => {}
            }
        }
        Ok(())
    }

    fn run(&self) {
        while self.wait_to_connect() {
            let mut attempt = 0;
            let failed = loop {
                match self.serve() {
                    Ok(()) => break None,
                    Err(HandshakeError::Superseded) if attempt < SUPERSEDED_RETRIES => attempt += 1,
                    Err(err) => break Some(err),
                }
            };
            if let Some(err) = failed {
                let mut state = self.lock();
                state.client.connect_refused(self.now(), err.refusal(), err.into_reason());
                let _ = state.pump(&self.peer);
                let _ = self.finish(state);
            }
        }
        self.lock().close_stream();
    }

    /// While a stream is open its reader waits for bytes, so what the client
    /// does at a time of its own is done here.
    fn keep_time(&self) {
        let mut state = self.lock();
        while !state.stop {
            let deadline = if state.writer.is_some() || state.writing { state.client.deadline() } else { None };
            let Some(wait) = deadline.map(|deadline| deadline.saturating_sub(self.now())) else {
                state = self.opened.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            };
            if !wait.is_zero() {
                state = self.opened.wait_timeout(state, wait).unwrap_or_else(std::sync::PoisonError::into_inner).0;
                continue;
            }
            state.client.tick(self.now());
            let _ = state.pump(&self.peer);
            let _ = self.finish(state);
            state = self.lock();
        }
    }

    /// Wait until the client wants a stream. False once it is to stop.
    fn wait_to_connect(&self) -> bool {
        let mut state = self.lock();
        loop {
            if state.stop {
                return false;
            }
            state.client.tick(self.now());
            let _ = state.pump(&self.peer);
            if std::mem::take(&mut state.connect) {
                return true;
            }
            state = match state.client.deadline() {
                Some(deadline) => {
                    let wait = deadline.saturating_sub(self.now());
                    self.changed.wait_timeout(state, wait).unwrap_or_else(std::sync::PoisonError::into_inner).0
                }
                None => self.changed.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner),
            };
        }
    }

    /// Open a stream and read it until it ends. An error is why it did not
    /// become a connection.
    fn serve(&self) -> Result<(), HandshakeError> {
        let Peer::Stream(opener) = &self.peer else { return Ok(()) };
        let context = opener.output_context().map_err(HandshakeError::Failed)?;
        let ByteStream { mut reader, mut writer, link } = opener.open().map_err(HandshakeError::Failed)?;
        let link: Arc<dyn Link> = Arc::from(link);
        {
            // So that a shutdown can end the handshake too.
            let mut state = self.lock();
            if state.stop {
                return Ok(());
            }
            state.link = Some(Arc::clone(&link));
        }
        let (wire, request) = Wire::open(&self.subscribe, &context);
        let opened = writer
            .write_all(&request)
            .and_then(|()| writer.flush())
            .map_err(|err| HandshakeError::Failed(format!("write packet upgrade request: {err}")));
        let result = opened.and_then(|()| self.read_stream(&**opener, &mut *reader, writer, wire));
        self.lock().close_stream();
        let served = match result {
            Ok(()) => {
                let now = self.now();
                let mut state = self.lock();
                state.client.disconnected(now);
                let _ = state.pump(&self.peer);
                let _ = self.finish(state);
                if opener.retry() == Retry::UntilFailure && !self.lock().stop {
                    let Ended { reason, clean } =
                        link.ended().unwrap_or(Ended { reason: "transport closed the stream".into(), clean: false });
                    let mut state = self.lock();
                    state.client.ended(clean, reason);
                    let _ = state.pump(&self.peer);
                    let _ = self.finish(state);
                }
                Ok(())
            }
            // Its own explanation beats that the stream ended.
            Err(HandshakeError::Failed(reason) | HandshakeError::Unreached(reason)) => {
                let stopped = self.lock().stop;
                let reason = if stopped { reason } else { link.ended().map_or(reason, |ended| ended.reason) };
                Err(HandshakeError::Failed(reason))
            }
            Err(err) => Err(err),
        };
        // The next stream's messages wait for a write still under way on this.
        link.close();
        served
    }

    fn read_stream(
        &self,
        opener: &dyn Open,
        reader: &mut dyn Read,
        writer: Box<dyn Write + Send>,
        mut wire: Wire,
    ) -> Result<(), HandshakeError> {
        let mut writer = Some(writer);
        // Waited on with the small one. A read that fills its buffer says that more is there, which
        // the large one takes, held only until it has: until the next read, where what was there was
        // just what filled it.
        let mut idle = [0; IDLE_READ];
        let mut busy = Vec::new();
        loop {
            let buffer = if busy.is_empty() { &mut idle[..] } else { &mut busy[..] };
            // An error once the connection is open is only its end.
            let failed = |err: HandshakeError| if writer.is_some() { Err(err) } else { Ok(()) };
            let read = match reader.read(buffer) {
                Ok(0) => return failed(wire.closed()),
                Ok(read) => read,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return failed(wire.broken(&err)),
            };
            let filled = read == buffer.len();
            let received = match wire.receive(&buffer[..read]) {
                Ok(received) => received,
                Err(err) => return failed(err),
            };
            if !filled {
                busy = Vec::new();
            } else if busy.is_empty() {
                busy = vec![0; BUSY_READ];
            }
            for received in received {
                let mut state = self.lock();
                if state.stop {
                    return Ok(());
                }
                let opened = matches!(received, Received::Connected(_));
                match received {
                    Received::Connected(connected) => {
                        if let Some(warning) = &connected.warning {
                            opener.warned(warning);
                        }
                        state.writer = writer.take();
                        state.speaker = wire.take_speaker();
                        state.client.connected(self.now(), connected);
                    }
                    Received::Message(message) => state.client.received(message),
                    Received::InvalidImage(invalid) => state.client.received_invalid_image(invalid),
                }
                let _ = state.pump(&self.peer);
                let _ = self.finish(state);
                if opened {
                    self.opened.notify_all();
                }
            }
        }
    }
}

#[cfg(all(test, feature = "packets"))]
#[path = "connection_tests.rs"]
mod tests;
