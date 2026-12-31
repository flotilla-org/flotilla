//! Run a [`Client`] over blocking streams: a thread opens them and reads, and
//! any thread may use the client and so write.
//!
//! One lock guards the client. Messages are encoded under it, in the client's
//! order, and written with it released, by one thread at a time. That thread
//! also writes what others add meanwhile, so a slow daemon holds up one thread,
//! which may be the reader, and no other.

use std::{
    collections::VecDeque,
    io::{Read, Write},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread::JoinHandle,
    time::{Duration, Instant},
};

use cleat_protocol::{
    image_backing::ImageBacking,
    packet::{ImageFile, PacketSubscribeRequest},
};

use crate::{
    blocking::SUPERSEDED_RETRIES,
    client::{Action, Client, Retry},
    handshake::HandshakeError,
    transport::{ByteStream, Ended, Link, Open},
    wire::{self, Received, Wire},
};

/// Called after a change that someone looking would see, on whichever thread
/// made it.
pub type WakeFn = Arc<dyn Fn() + Send + Sync + 'static>;

/// How long a write under way gets to finish when the connection is shut down:
/// it may carry input that its sender was told is sent.
const LAST_WRITE: Duration = Duration::from_secs(1);

/// How long a screen is unchanged before an observing client hears that it is stable: as
/// long as `cleat list` waits.
const OBSERVED_STABLE_MS: u64 = 1000;

pub struct Connection {
    opener: Box<dyn Open>,
    subscribe: PacketSubscribeRequest,
    started: Instant,
    wake: WakeFn,
    state: Mutex<State>,
    /// Told when the reader has something to do besides reading, and when a
    /// write ends.
    changed: Condvar,
    reader: Mutex<Option<JoinHandle<()>>>,
}

struct State {
    client: Client,
    stop: bool,
    /// The client asked for a stream.
    connect: bool,
    link: Option<Arc<dyn Link>>,
    writer: Option<Box<dyn Write + Send>>,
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
    fn pump(&mut self) -> Result<(), String> {
        let mut result = Ok(());
        while let Some(action) = self.client.next_action() {
            match action {
                Action::Connect => self.connect = true,
                Action::Disconnect => {
                    if let Some(link) = &self.link {
                        link.close();
                    }
                }
                Action::Send(message) => match wire::encode(&message, self.client.views()) {
                    Ok(bytes) => self.outgoing.push_back(bytes),
                    Err(err) => result = result.and(Err(err)),
                },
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
        };
        Self::open_with(opener, subscribe, wake)
    }

    fn open_with(opener: Box<dyn Open>, subscribe: PacketSubscribeRequest, wake: WakeFn) -> Arc<Self> {
        let connection = Arc::new(Self {
            state: Mutex::new(State {
                client: Client::new(opener.retry()),
                stop: false,
                connect: false,
                link: None,
                writer: None,
                outgoing: VecDeque::new(),
                writing: false,
                stream: 0,
            }),
            opener,
            subscribe,
            started: Instant::now(),
            wake,
            changed: Condvar::new(),
            reader: Mutex::new(None),
        });
        let reading = Arc::clone(&connection);
        let reader = std::thread::Builder::new()
            .name("cleat-daemon-io".into())
            .spawn(move || reading.run())
            .expect("spawn daemon connection reader thread");
        *connection.reader.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reader);
        connection
    }

    pub fn opener(&self) -> &dyn Open {
        &*self.opener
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
        let sent = state.pump().and(self.finish(state));
        result.and_then(|result| sent.map(|()| result))
    }

    /// As [`Self::act`], where a lost message does not matter to the caller:
    /// a new connection says it again.
    pub fn update<R>(&self, update: impl FnOnce(&mut Client) -> R) -> R {
        let mut state = self.lock();
        let result = update(&mut state.client);
        let _ = state.pump();
        let _ = self.finish(state);
        result
    }

    /// End the connection and its thread. What was sent before is written.
    pub fn shutdown(&self) {
        let link = {
            let mut state = self.lock();
            state.stop = true;
            self.changed.notify_all();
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
        let reader = self.reader.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(reader) = reader {
            let _ = reader.join();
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
                    Err(err) => break Some(err.into_reason()),
                }
            };
            if let Some(reason) = failed {
                let mut state = self.lock();
                state.client.connect_failed(self.now(), reason);
                let _ = state.pump();
                let _ = self.finish(state);
            }
        }
        self.lock().close_stream();
    }

    /// Wait until the client wants a stream. False once it is to stop.
    fn wait_to_connect(&self) -> bool {
        let mut state = self.lock();
        loop {
            if state.stop {
                return false;
            }
            state.client.tick(self.now());
            let _ = state.pump();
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
        let context = self.opener.output_context().map_err(HandshakeError::Failed)?;
        let ByteStream { mut reader, mut writer, link } = self.opener.open().map_err(HandshakeError::Failed)?;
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
        let result = opened.and_then(|()| self.read_stream(&mut *reader, writer, wire));
        self.lock().close_stream();
        let served = match result {
            Ok(()) => {
                let now = self.now();
                let mut state = self.lock();
                state.client.disconnected(now);
                let _ = state.pump();
                let _ = self.finish(state);
                if self.opener.retry() == Retry::UntilFailure && !self.lock().stop {
                    let Ended { reason, clean } =
                        link.ended().unwrap_or(Ended { reason: "transport closed the stream".into(), clean: false });
                    let mut state = self.lock();
                    state.client.ended(clean, reason);
                    let _ = state.pump();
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

    fn read_stream(&self, reader: &mut dyn Read, writer: Box<dyn Write + Send>, mut wire: Wire) -> Result<(), HandshakeError> {
        let mut writer = Some(writer);
        let mut buffer = vec![0; 64 * 1024];
        loop {
            // An error once the connection is open is only its end.
            let failed = |err: HandshakeError| if writer.is_some() { Err(err) } else { Ok(()) };
            let read = match reader.read(&mut buffer) {
                Ok(0) => return failed(wire.closed()),
                Ok(read) => read,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => return failed(wire.broken(&err)),
            };
            let received = match wire.receive(&buffer[..read]) {
                Ok(received) => received,
                Err(err) => return failed(err),
            };
            for received in received {
                let mut state = self.lock();
                if state.stop {
                    return Ok(());
                }
                match received {
                    Received::Connected(connected) => {
                        if let Some(warning) = &connected.warning {
                            self.opener.warned(warning);
                        }
                        state.writer = writer.take();
                        state.client.connected(self.now(), connected);
                    }
                    Received::Message(message) => state.client.received(message),
                    Received::InvalidImage(invalid) => state.client.received_invalid_image(invalid),
                }
                let _ = state.pump();
                let _ = self.finish(state);
            }
        }
    }
}

#[cfg(test)]
#[path = "connection_tests.rs"]
mod tests;
