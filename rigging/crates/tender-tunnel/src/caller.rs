//! The calling end: one connection that many streams share, driven by whichever
//! of them are in use, and made again when it is lost.

use std::{
    collections::BTreeMap,
    error::Error as StdError,
    fmt::{self, Display, Formatter},
    future::poll_fn,
    io, mem,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    task::{Context, Poll, Wake, Waker, ready},
    time::Duration,
};

use bytes::Bytes;
use h2::client::{self, Connection, SendRequest};
use http::{Method, Request, StatusCode};
use rigging_stream::ByteStream;
use tender_protocol::Key;
use tender_types::Fingerprint;
use tokio::sync::Mutex as AsyncMutex;
use tokio_rustls::TlsStream;

use crate::{
    CONNECTION_WINDOW, HEADERS, MAX_STREAMS, NotProven, SEND_BUFFER, STREAM_WINDOW, Sleep,
    pulse::{Noting, Patience, Pulse, Seen},
    stream::{Drive, Lost, Stream},
    tls,
};

/// Short enough that a dial that finds the connection dead has time for another
/// within Tender's own limit.
const PATIENCE: Patience = Patience { quiet: Duration::from_secs(20), answer: Duration::from_secs(4) };

/// Streams to one machine over one connection, which is made when the first is
/// opened and again once it is lost. `T` is what the program knows of the way
/// that carries it.
pub struct Caller<T> {
    key: Key,
    host: Fingerprint,
    sleep: Sleep,
    current: AsyncMutex<Option<(Arc<Shared>, T)>>,
}

/// Why there is no stream.
#[derive(Debug)]
pub enum NotOpened<E> {
    /// The way gave none.
    Dial(E),
    WrongKey(NotProven),
    /// The way gave one, and no encrypted connection came of it.
    Ended(io::Error),
}

impl<E: Display> Display for NotOpened<E> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dial(error) => error.fmt(f),
            Self::WrongKey(error) => error.fmt(f),
            Self::Ended(error) => error.fmt(f),
        }
    }
}

impl<E: StdError> StdError for NotOpened<E> {}

impl<T: Clone> Caller<T> {
    /// Streams to whoever proves that it holds `host`'s key, as `key`.
    pub fn new(key: Key, host: Fingerprint, sleep: Sleep) -> Self {
        Self { key, host, sleep, current: AsyncMutex::new(None) }
    }

    /// Opens a stream, asking `dial` for a way only when there is no connection.
    /// It waits for as long as the far end does, so a limit is the program's to
    /// set. Dropping the future gives the stream up, and no other.
    pub async fn open<E, F>(&self, dial: impl FnOnce() -> F) -> Result<(ByteStream, T), NotOpened<E>>
    where
        F: Future<Output = Result<(ByteStream, T), E>>,
    {
        let held = self.current.lock().await.clone();
        if let Some((shared, known)) = held {
            match shared.open(true).await {
                Ok(stream) => return Ok((stream, known)),
                Err(error) if !shared.lost.is_set() => return Err(NotOpened::Ended(error)),
                // It may have been lost for long: nobody looks at one not in use.
                Err(_) => {}
            }
        }
        let (shared, known) = {
            let mut current = self.current.lock().await;
            match &*current {
                // Others that lost the same one have made the next.
                Some((shared, known)) if !shared.lost.is_set() => (shared.clone(), known.clone()),
                _ => {
                    let (stream, known) = dial().await.map_err(NotOpened::Dial)?;
                    let shared = Shared::connect(&self.key, &self.host, stream, self.sleep.clone()).await?;
                    current.insert((shared, known)).clone()
                }
            }
        };
        let stream = shared.open(false).await.map_err(NotOpened::Ended)?;
        Ok((stream, known))
    }
}

/// Who waits for the connection to move, by [`Turn`]. All are woken, since any
/// one of them may have been given up.
#[derive(Default)]
struct Waiting(Mutex<BTreeMap<u64, Waker>>);

impl Waiting {
    fn put(&self, turn: u64, waker: Option<Waker>) {
        let mut waiting = self.0.lock().expect("waiting lock");
        let before = match waker {
            Some(waker) => waiting.insert(turn, waker),
            None => waiting.remove(&turn),
        };
        // A waker may be the last of its task, whose streams then come here too.
        drop(waiting);
        drop(before);
    }
}

impl Wake for Waiting {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let waiting = mem::take(&mut *self.0.lock().expect("waiting lock"));
        waiting.into_values().for_each(Waker::wake);
    }
}

struct Line {
    connection: Connection<Noting<TlsStream<ByteStream>>, Bytes>,
    pulse: Pulse,
}

impl Line {
    /// Ready with why it ended.
    fn poll(&mut self, context: &mut Context<'_>) -> Poll<String> {
        if let Poll::Ready(ended) = Pin::new(&mut self.connection).poll(context) {
            return Poll::Ready(ended.err().map_or_else(|| "the far end closed it".to_owned(), |error| error.to_string()));
        }
        self.pulse.poll_lost(context).map(|()| "the far end stopped answering".to_owned())
    }
}

struct Shared {
    requests: SendRequest<Bytes>,
    /// `None` once it is lost.
    line: Mutex<Option<Line>>,
    waiting: Arc<Waiting>,
    turns: AtomicU64,
    lost: Lost,
    seen: Seen,
}

impl Shared {
    async fn connect<E>(key: &Key, host: &Fingerprint, stream: ByteStream, sleep: Sleep) -> Result<Arc<Self>, NotOpened<E>> {
        let stream = tls::connect(key, host, stream).await.map_err(|error| match NotProven::from_io(&error) {
            Some(not_proven) => NotOpened::WrongKey(not_proven),
            None => NotOpened::Ended(error),
        })?;
        let (stream, seen) = Noting::new(stream);
        let (requests, mut connection) = client::Builder::new()
            .enable_push(false)
            .max_concurrent_streams(MAX_STREAMS)
            .initial_max_send_streams(MAX_STREAMS as usize)
            .initial_window_size(STREAM_WINDOW)
            .initial_connection_window_size(CONNECTION_WINDOW)
            .max_header_list_size(HEADERS)
            .max_send_buffer_size(SEND_BUFFER)
            .handshake(stream)
            .await
            .map_err(|error| NotOpened::Ended(io::Error::other(error)))?;
        let ping = connection.ping_pong().ok_or_else(|| NotOpened::Ended(io::Error::other("no pings")))?;
        let pulse = Pulse::new(ping, seen.clone(), sleep, PATIENCE);
        Ok(Arc::new(Self {
            requests,
            line: Mutex::new(Some(Line { connection, pulse })),
            waiting: Arc::default(),
            turns: AtomicU64::new(0),
            lost: Lost::default(),
            seen,
        }))
    }

    /// Moves the connection as far as it goes now. Whoever is waiting is woken
    /// when it can go further.
    fn drive(&self) {
        let waker = Waker::from(self.waiting.clone());
        let mut line = self.line.lock().expect("line lock");
        let Some(held) = &mut *line else { return };
        let Poll::Ready(reason) = held.poll(&mut Context::from_waker(&waker)) else { return };
        self.lost.set(reason);
        // Its streams are told as it goes.
        let ended = line.take();
        drop(line);
        drop(ended);
        self.waiting.wake_by_ref();
    }

    fn turn(self: &Arc<Self>) -> Turn {
        Turn { shared: self.clone(), number: self.turns.fetch_add(1, Relaxed) }
    }

    /// Opens a stream; with `ask`, on a connection that may have been lost
    /// with nobody looking, so that an answer is wanted soon.
    async fn open(self: &Arc<Self>, ask: bool) -> io::Result<ByteStream> {
        if ask {
            // What came while nobody looked is no answer.
            self.drive();
            if let Some(line) = &mut *self.line.lock().expect("line lock") {
                line.pulse.ask();
            }
        }
        let turn = self.turn();
        let mut requests = self.requests.clone();
        let failed = |error: h2::Error| self.lost.error(error);
        poll_fn(|context| {
            turn.take(context);
            requests.poll_ready(context)
        })
        .await
        .map_err(failed)?;
        // The authority is only HTTP/2's form: there is one place to go.
        let request = Request::builder().method(Method::CONNECT).uri("tender:0").body(()).map_err(io::Error::other)?;
        let (mut answer, send) = requests.send_request(request, false).map_err(failed)?;
        let answer = poll_fn(|context| {
            turn.take(context);
            Poll::Ready(ready!(Pin::new(&mut answer).poll(context)))
        })
        .await
        .map_err(failed)?;
        if answer.status() != StatusCode::OK {
            return Err(io::Error::new(io::ErrorKind::ConnectionRefused, "the far end opened no stream"));
        }
        let drive = Using { reading: self.turn(), writing: turn };
        Ok(Box::new(Stream::new(send, answer.into_body(), self.lost.clone(), drive)))
    }
}

/// One place among those who wait, for as long as it is held.
struct Turn {
    shared: Arc<Shared>,
    number: u64,
}

impl Turn {
    fn take(&self, context: &Context<'_>) {
        self.shared.waiting.put(self.number, Some(context.waker().clone()));
        self.shared.drive();
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.shared.waiting.put(self.number, None);
    }
}

/// A stream's two halves, which two tasks may hold.
struct Using {
    reading: Turn,
    writing: Turn,
}

impl Drive for Using {
    fn reading(&self, context: &Context<'_>) {
        self.reading.take(context);
    }

    fn writing(&self, context: &Context<'_>) {
        self.writing.take(context);
    }

    fn sent(&self) -> bool {
        !self.writing.shared.seen.holding()
    }

    fn turn(&self) {
        self.writing.shared.drive();
    }
}
