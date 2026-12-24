//! binnacle's transport on a thread of its own, for a described table and
//! for the Content Provider. It serves watches, reads and followed feeds,
//! each in a slot of its own, and wakes the host once for all that comes
//! before it next looks. A request to a slot replaces what the slot served before, and
//! what that brought still queued is dropped, so a slot's taker never sees
//! two streams.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use binnacle_described::HostRequest;
use binnacle_described_http::{Endpoint, Event, Options, Transport};
use http_body_util::{BodyExt, Empty, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1;
use hyper::{header, Request, Response};
use hyper_util::rt::TokioIo;
use tender_types::api;
use tokio::io::{AsyncRead, AsyncWrite};
#[cfg(windows)]
use tokio::net::windows::named_pipe::ClientOptions;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::task::{spawn_local, JoinHandle, LocalSet};

use crate::Wake;

/// How long a read waits before asking again, doubling to the most.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const MOST_WAIT: Duration = Duration::from_secs(30);
/// How long one read may take, from connecting to its body's end.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a followed feed waits before connecting again, doubling to the
/// most: Tender restarting is back within a second or two.
const FIRST_FOLLOW_WAIT: Duration = Duration::from_millis(250);
const MOST_FOLLOW_WAIT: Duration = Duration::from_secs(5);
/// How long a followed feed stays up before its wait starts over, so one
/// that keeps closing soon after it opens is redialled ever more slowly.
const FOLLOW_SETTLE: Duration = Duration::from_secs(10);
/// The largest body a read takes: a listing is far smaller.
const MOST_READ: usize = 16 << 20;
/// The longest line a followed feed may send: a Tender event is far
/// shorter, so a longer one is a feed gone wrong, and it is read again.
const MOST_LINE: usize = 256 << 10;

/// What came for a slot.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Came {
    Event(Event),
    /// A wait's end.
    Waited,
    /// A read's body, once it was served.
    Read(Vec<u8>),
    /// The server refused a read, and why; it is asked again.
    Refused(Refused),
    /// A line of a followed feed.
    Line(Vec<u8>),
    /// A followed feed couldn't be read, or ended, and why; it is read
    /// again from its start.
    Lost(String),
}

/// An answer that wasn't 2xx.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refused {
    pub(crate) status: u16,
    pub(crate) why: String,
}

/// Why a request got no body.
enum Unserved {
    Unreachable(String),
    Refused(Refused),
}

impl From<String> for Unserved {
    fn from(why: String) -> Unserved {
        Unserved::Unreachable(why)
    }
}

impl Unserved {
    fn why(self) -> String {
        match self {
            Unserved::Unreachable(why) | Unserved::Refused(Refused { why, .. }) => why,
        }
    }
}

enum Ask {
    Watch(HostRequest),
    /// A verb's run, or a read of how it goes.
    Invoke(HostRequest),
    Wait(Duration),
    /// After a wait.
    Read(String, Duration),
    Follow(Endpoint, String),
    Close,
}

pub(crate) struct Watcher {
    asks: Option<UnboundedSender<(u64, u64, Ask)>>,
    came: mpsc::Receiver<(u64, u64, Came)>,
    /// The latest request's number in each slot, whose events alone count.
    opened: RefCell<HashMap<u64, u64>>,
    /// A wake is on its way and the host has not looked since: a snapshot's
    /// thousands of rows wake it once, not once each.
    woken: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Watcher {
    pub(crate) fn start(options: Options, wake: Wake) -> std::io::Result<Watcher> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let (asks, mut asked) = unbounded_channel::<(u64, u64, Ask)>();
        let (came, taken) = mpsc::channel();
        let woken = Arc::new(AtomicBool::new(false));
        let pending = woken.clone();
        let send = move |slot: u64, number: u64, what: Came| {
            if came.send((slot, number, what)).is_ok() && !pending.swap(true, Ordering::AcqRel) {
                wake();
            }
        };
        let endpoint = options.endpoint.clone();
        let transport = Transport::new(options);
        let thread = thread::Builder::new().name("wheelhouse-tables".into()).spawn(move || {
            LocalSet::new().block_on(&runtime, async move {
                let send = Rc::new(send);
                let mut serving: HashMap<u64, JoinHandle<()>> = HashMap::new();
                while let Some((slot, number, ask)) = asked.recv().await {
                    if let Some(old) = serving.remove(&slot) {
                        old.abort();
                    }
                    let (transport, endpoint, send) = (transport.clone(), endpoint.clone(), send.clone());
                    let task = match ask {
                        Ask::Watch(request) => spawn_local(async move {
                            transport.watch(&request, |event| send(slot, number, Came::Event(event))).await;
                        }),
                        Ask::Invoke(request) => spawn_local(async move {
                            transport.invoke(&request, |event| send(slot, number, Came::Event(event))).await;
                        }),
                        Ask::Wait(wait) => spawn_local(async move {
                            tokio::time::sleep(wait).await;
                            send(slot, number, Came::Waited);
                        }),
                        Ask::Read(path, wait) => spawn_local(async move {
                            tokio::time::sleep(wait).await;
                            let body = read_until_served(&endpoint, &path, |refused| send(slot, number, Came::Refused(refused))).await;
                            send(slot, number, Came::Read(body));
                        }),
                        Ask::Follow(feed, path) => spawn_local(async move {
                            follow(&feed, &path, |came| send(slot, number, came)).await;
                        }),
                        Ask::Close => continue,
                    };
                    serving.insert(slot, task);
                }
            });
            // Not a plain drop, which waits out a name lookup still running
            // on a blocking thread while the host, closing, waits on this one.
            runtime.shutdown_background();
        })?;
        Ok(Watcher { asks: Some(asks), came: taken, opened: RefCell::new(HashMap::new()), woken, thread: Some(thread) })
    }

    /// What came since the host last looked, each with its slot, of each
    /// slot's latest request; anything that comes after wakes it again.
    pub(crate) fn take(&self) -> Vec<(u64, Came)> {
        self.woken.store(false, Ordering::Release);
        let opened = self.opened.borrow();
        let latest = |slot: u64, number: u64| opened.get(&slot) == Some(&number);
        self.came.try_iter().filter(|(slot, number, _)| latest(*slot, *number)).map(|(slot, _, came)| (slot, came)).collect()
    }

    /// Serves `request` in `slot`.
    pub(crate) fn watch(&self, slot: u64, request: HostRequest) {
        self.ask(slot, Ask::Watch(request));
    }

    /// Sends a verb's `request` in `slot`: its answer comes as one event.
    pub(crate) fn invoke(&self, slot: u64, request: HostRequest) {
        self.ask(slot, Ask::Invoke(request));
    }

    /// Wakes the host for `slot` after `wait`.
    pub(crate) fn wait(&self, slot: u64, wait: Duration) {
        self.ask(slot, Ask::Wait(wait));
    }

    /// Reads `path` in `slot` until the server serves it, waiting 1s and
    /// doubling to 30s after each failure.
    pub(crate) fn read(&self, slot: u64, path: &str) {
        self.read_after(slot, path, Duration::ZERO);
    }

    /// As [`Watcher::read`], after `wait`.
    pub(crate) fn read_after(&self, slot: u64, path: &str, wait: Duration) {
        self.ask(slot, Ask::Read(path.to_owned(), wait));
    }

    /// Follows the feed `GET path` at `endpoint` in `slot`: each line, as it
    /// comes, and when it is lost, connecting again from 250ms doubling to
    /// 5s.
    pub(crate) fn follow(&self, slot: u64, endpoint: Endpoint, path: &str) {
        self.ask(slot, Ask::Follow(endpoint, path.to_owned()));
    }

    /// Stops what `slot` serves.
    pub(crate) fn close(&self, slot: u64) {
        self.ask(slot, Ask::Close);
    }

    fn ask(&self, slot: u64, ask: Ask) {
        let Some(asks) = &self.asks else { return };
        let mut opened = self.opened.borrow_mut();
        let number = opened.get(&slot).map_or(1, |n| n + 1);
        opened.insert(slot, number);
        let _ = asks.send((slot, number, ask));
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // Closing the channel ends the thread's loop; what it still serves
        // is dropped with its runtime.
        self.asks.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn read_until_served(endpoint: &Endpoint, path: &str, refused: impl Fn(Refused)) -> Vec<u8> {
    let mut wait = FIRST_WAIT;
    loop {
        match tokio::time::timeout(READ_TIMEOUT, read(endpoint, path)).await {
            Ok(Ok(body)) => return body,
            Ok(Err(Unserved::Refused(answer))) => refused(answer),
            Ok(Err(Unserved::Unreachable(_))) | Err(_) => {}
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(MOST_WAIT);
    }
}

/// `GET path`'s body, if the server answers 2xx. binnacle's transport asks
/// only for watches.
async fn read(endpoint: &Endpoint, path: &str) -> Result<Vec<u8>, Unserved> {
    let (response, _connection) = get(endpoint, path, "application/json").await?;
    let body = Limited::new(response.into_body(), MOST_READ).collect().await.map_err(|e| e.to_string())?.to_bytes();
    Ok(body.to_vec())
}

/// Reads the feed at `path` line by line until it ends, then again after a
/// wait, for as long as the slot serves it.
async fn follow(endpoint: &Endpoint, path: &str, came: impl Fn(Came)) {
    let mut wait = FIRST_FOLLOW_WAIT;
    loop {
        // The headers are bounded, so a feed that never answers is lost;
        // its body, which may be quiet for hours, is not.
        let why = match tokio::time::timeout(READ_TIMEOUT, get(endpoint, path, FEED_FORMAT)).await {
            Ok(Ok((response, _connection))) => {
                let opened = tokio::time::Instant::now();
                let mut body = response.into_body();
                let mut lines = Lines::default();
                let why = loop {
                    match body.frame().await {
                        Some(Ok(frame)) => {
                            // Trailers, which a feed doesn't use, carry no lines.
                            let Ok(data) = frame.into_data() else { continue };
                            match lines.feed(&data) {
                                Ok(whole) => whole.into_iter().for_each(|line| came(Came::Line(line))),
                                Err(why) => break why,
                            }
                        }
                        Some(Err(error)) => break error.to_string(),
                        None => break "it ended".to_owned(),
                    }
                };
                if opened.elapsed() >= FOLLOW_SETTLE {
                    wait = FIRST_FOLLOW_WAIT;
                }
                why
            }
            Ok(Err(why)) => why.why(),
            Err(_) => format!("no answer within {READ_TIMEOUT:?}"),
        };
        came(Came::Lost(why));
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(MOST_FOLLOW_WAIT);
    }
}

/// A feed's bytes as lines, each at most [`MOST_LINE`] long.
#[derive(Default)]
struct Lines {
    partial: Vec<u8>,
}

impl Lines {
    /// The lines `data` completes, or why the feed can't be read on.
    fn feed(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>, String> {
        let mut whole = Vec::new();
        let mut pieces = data.split(|&byte| byte == b'\n').peekable();
        while let Some(piece) = pieces.next() {
            if self.partial.len() + piece.len() > MOST_LINE {
                return Err(format!("a line longer than {MOST_LINE} bytes"));
            }
            self.partial.extend_from_slice(piece);
            // Every piece but the last ended at a newline.
            if pieces.peek().is_some() {
                whole.push(std::mem::take(&mut self.partial));
            }
        }
        Ok(whole)
    }
}

/// A connection's task, which ends when this is dropped: with the slot's
/// task that read it, when the slot is asked again.
struct Connection(JoinHandle<()>);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What Tender's change feed is asked for: it serves only JSON Lines and a
/// CBOR sequence, and refuses `application/json` with a 406.
const FEED_FORMAT: &str = "application/jsonl";

/// `GET path` at a local endpoint as `accept`, asked with `Host: localhost`
/// as binnacle asks it; the response, if the server answers 2xx, and its
/// connection.
async fn get(endpoint: &Endpoint, path: &str, accept: &str) -> Result<(Response<Incoming>, Connection), Unserved> {
    let request = Request::get(path)
        .header(header::HOST, "localhost")
        .header(header::ACCEPT, accept)
        .body(Empty::<Bytes>::new())
        .map_err(|e| e.to_string())?;
    let response = match endpoint {
        #[cfg(unix)]
        Endpoint::Unix(socket) => send(UnixStream::connect(socket).await, request).await?,
        #[cfg(windows)]
        Endpoint::Pipe(pipe) => send(open_pipe(pipe).await, request).await?,
        _ => return Err("reads only a Local Endpoint: a Unix socket, or a named pipe on Windows".to_owned().into()),
    };
    match response.0.status() {
        status if status.is_success() => Ok(response),
        status => {
            let (response, _connection) = response;
            let body = Limited::new(response.into_body(), 4 << 10).collect().await.map(|b| b.to_bytes()).unwrap_or_default();
            Err(Unserved::Refused(Refused { status: status.as_u16(), why: refusal(Some(status.as_u16()), &body) }))
        }
    }
}

/// Why a watch was refused: the error body's message, else its status.
pub(crate) fn refusal(status: Option<u16>, body: &[u8]) -> String {
    let message = serde_json::from_slice::<api::ErrorBody>(body).ok().map(|e| e.message).filter(|m| !m.is_empty());
    match (status, message) {
        (Some(status), Some(message)) => format!("HTTP {status}: {message}"),
        (Some(status), None) => format!("HTTP {status}"),
        (None, Some(message)) => message,
        (None, None) => String::from_utf8_lossy(body).into_owned(),
    }
}

/// A named pipe, waiting out a moment when every instance is busy, as one
/// is while its server makes the next.
#[cfg(windows)]
async fn open_pipe(pipe: &std::path::Path) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let mut tries = 0;
    loop {
        match ClientOptions::new().open(pipe) {
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 20 => tries += 1,
            opened => return opened,
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn send<S>(stream: std::io::Result<S>, request: Request<Empty<Bytes>>) -> Result<(Response<Incoming>, Connection), String>
where
    S: AsyncRead + AsyncWrite + Unpin + 'static,
{
    let stream = stream.map_err(|e| e.to_string())?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.map_err(|e| e.to_string())?;
    let connection = Connection(spawn_local(async move {
        let _ = connection.await;
    }));
    let response = sender.send_request(request).await.map_err(|e| e.to_string())?;
    Ok((response, connection))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feed_splits_into_lines_and_gives_up_on_one_too_long() {
        let mut lines = Lines::default();
        assert_eq!(lines.feed(b"a\nb").unwrap(), [b"a".to_vec()]);
        assert_eq!(lines.feed(b"c\n\n").unwrap(), [b"bc".to_vec(), Vec::new()]);
        assert!(lines.feed(&vec![b'x'; MOST_LINE]).is_ok());
        assert!(lines.feed(b"x").unwrap_err().contains("longer than"));
    }

    #[test]
    fn a_slot_asked_again_gives_nothing_of_its_earlier_request() {
        let (came, taken) = mpsc::channel();
        let watcher = Watcher {
            asks: None,
            came: taken,
            opened: RefCell::new(HashMap::from([(0, 2), (1, 1)])),
            woken: Arc::new(AtomicBool::new(false)),
            thread: None,
        };
        came.send((0, 1, Came::Event(Event::Ended))).unwrap();
        came.send((0, 2, Came::Event(Event::Ended))).unwrap();
        came.send((1, 1, Came::Event(Event::Ended))).unwrap();
        let slots: Vec<u64> = watcher.take().into_iter().map(|(slot, _)| slot).collect();
        assert_eq!(slots, [0, 1], "slot 0's latest end and slot 1's");
    }

    #[test]
    fn a_refusal_says_the_servers_message_or_its_status() {
        assert_eq!(refusal(Some(403), br#"{"code":"denied","message":"not for host callers"}"#), "HTTP 403: not for host callers");
        assert_eq!(refusal(Some(404), b"no"), "HTTP 404");
        assert_eq!(refusal(None, b"no named pipes here"), "no named pipes here");
    }
}
