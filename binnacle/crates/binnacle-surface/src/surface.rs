use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use binnacle_described::{
    Backoff, Event, HostRequest, Message, ROW_CAP, Unserved, WatchRequest, Wire, jitter,
};
use serde::Serialize;

/// The subprotocol to offer: one CBOR message a binary frame.
pub const PROTOCOL: &str = "flotilla.surface.v1+cbor";

/// How long opening the socket may take before it is tried again.
const OPENING: Duration = Duration::from_secs(10);
/// How long an open socket with a watch on it may bring nothing before it is
/// taken for lost: three of the server's `progress` heartbeats.
const SILENCE: Duration = Duration::from_secs(45);
/// The largest frame the server reads; it closes the socket on a larger one.
const FRAME: usize = 64 * 1024;

/// What a [`Surface`] asks of its one socket. Each names the socket by its
/// number, which the host gives back with what that socket brings: what one
/// it has replaced still brings is ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Socket {
    /// Open a WebSocket that offers [`PROTOCOL`].
    Open(u64),
    /// Send a binary frame.
    Send(u64, Vec<u8>),
    Close(u64),
}

/// Watches of many tables on one connection to a flotillad.
///
/// A connection that is lost is opened again after a wait, and each watch
/// resumes from the last change it is known to hold whole: one whose table
/// has not moved gets a `synced` alone, any other its rows afresh, after a
/// `resync`. A watch the server ends is opened again likewise. Meanwhile its
/// source hears [`Event::Retrying`], never [`Event::Ended`], so its rows
/// stay as they are.
pub struct Surface {
    backoff: Backoff,
    random: u64,
    link: Link,
    /// The socket asked for last.
    socket: u64,
    /// How many times in a row the connection failed or was lost.
    attempts: u32,
    watches: BTreeMap<u64, Watch>,
    /// The id the next subscription is sent under; none is used twice on a
    /// connection, so nothing late reaches its successor.
    next: u64,
    asks: VecDeque<Socket>,
    events: VecDeque<(u64, Event)>,
}

enum Link {
    /// Nothing is watched yet.
    Idle,
    /// To be opened at this time.
    Waiting(Duration),
    /// Asked for at this time.
    Opening(Duration),
    Open {
        heard: Duration,
        /// When it has stayed up long enough for the waits to start over.
        settles: Option<Duration>,
    },
}

struct Watch {
    request: WatchRequest,
    stream: Stream,
    /// The table's life, from its last description.
    incarnation: Option<String>,
    /// The last sequence whose every change has come: what it resumes from.
    whole: Option<u64>,
    /// Where the server last said it had told every change up to, in its own
    /// words: with it, it sends only what changed since.
    position: Option<String>,
    /// The sequence of the last change, others of which may be to come.
    partly: Option<u64>,
    /// Its source holds something of a stream before this one.
    held: bool,
    /// How many times in a row its stream ended.
    attempts: u32,
    settles: Option<Duration>,
}

/// Where a watch's subscription stands.
#[derive(Clone, Copy)]
enum Stream {
    /// To be sent when the socket is open.
    Unsent,
    /// To be sent at this time.
    Waiting(Duration),
    /// Sent under this id, and `true` once anything came for it.
    Sent(u64, bool),
    /// Refused: only another request opens it.
    Refused,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request<'a> {
    Subscribe {
        id: u64,
        table: &'a str,
        namespace: &'a str,
        scope: &'a [String],
        #[serde(rename = "where")]
        wheres: &'a [String],
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        bind: BTreeMap<&'a str, &'a str>,
        #[serde(skip_serializing_if = "<[String]>::is_empty")]
        values: &'a [String],
        count: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        cursor: Option<Cursor<'a>>,
    },
    Unsubscribe {
        id: u64,
    },
}

#[derive(Serialize)]
struct Cursor<'a> {
    incarnation: &'a str,
    sequence: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<&'a str>,
}

fn encode(request: &Request) -> Vec<u8> {
    let mut bytes = Vec::new();
    ciborium::into_writer(request, &mut bytes).expect("a request is CBOR");
    bytes
}

/// Failures of the server's own that a later try may not meet: the rest are
/// the request's.
fn passes(code: &str) -> bool {
    matches!(code, "table_source" | "unavailable" | "too_many_requests")
}

impl Watch {
    fn new(request: WatchRequest) -> Watch {
        Watch {
            request,
            stream: Stream::Unsent,
            incarnation: None,
            whole: None,
            position: None,
            partly: None,
            held: false,
            attempts: 0,
            settles: None,
        }
    }

    fn cursor(&self) -> Option<Cursor<'_>> {
        Some(Cursor {
            incarnation: self.incarnation.as_deref()?,
            sequence: self.whole?,
            position: self.position.as_deref(),
        })
    }

    /// Nothing it holds can be resumed from.
    fn forget(&mut self) {
        self.incarnation = None;
        self.whole = None;
        self.position = None;
        self.partly = None;
    }

    /// Notes how far `message`, of `sequence` and `position`, brings the table. Several
    /// changes can share a sequence with nothing to say which is the last,
    /// so one is whole only once something later comes.
    fn track(&mut self, message: &Message, sequence: Option<u64>, position: Option<String>) {
        match message {
            Message::Table(table) => {
                self.forget();
                self.incarnation = table.incarnation.clone();
            }
            Message::Resync => self.forget(),
            Message::Synced { .. } | Message::Progress { .. } => {
                self.whole = sequence.or(self.whole);
                self.position = position.or(self.position.take());
                self.partly = None;
            }
            // A snapshot's: `synced` says when it is whole.
            _ if self.whole.is_none() => {}
            _ => {
                let Some(sequence) = sequence else { return };
                if let Some(before) = self.partly.filter(|&before| before != sequence) {
                    self.whole = Some(before);
                }
                self.partly = Some(sequence);
            }
        }
    }
}

impl Surface {
    /// `seed` spreads its waits: any number, different for each client.
    pub fn new(backoff: Backoff, seed: u64) -> Surface {
        Surface {
            backoff,
            random: seed,
            link: Link::Idle,
            socket: 0,
            attempts: 0,
            watches: BTreeMap::new(),
            next: 1,
            asks: VecDeque::new(),
            events: VecDeque::new(),
        }
    }

    /// Serves `request`, an [`HostRequest::OpenWatch`], for `key`, in place
    /// of what it served for it before: no event of that comes from here on.
    pub fn watch(&mut self, key: u64, request: HostRequest, now: Duration) {
        self.close(key);
        let watch = match request {
            HostRequest::OpenWatch(watch) if watch.limit == ROW_CAP => watch,
            request => {
                let unserved = Event::Unserved(Unserved::Request(request));
                self.events.push_back((key, unserved));
                return;
            }
        };
        self.watches.insert(key, Watch::new(watch));
        match self.link {
            Link::Idle => self.open(now),
            Link::Open { .. } => self.subscribe(key),
            Link::Waiting(_) | Link::Opening(_) => {}
        }
    }

    /// Stops watching for `key`.
    pub fn close(&mut self, key: u64) {
        self.events.retain(|(of, _)| *of != key);
        let Some(watch) = self.watches.remove(&key) else {
            return;
        };
        if let (Stream::Sent(id, _), Link::Open { .. }) = (watch.stream, &self.link) {
            self.send(encode(&Request::Unsubscribe { id }));
        }
    }

    /// `socket` is open.
    pub fn opened(&mut self, socket: u64, now: Duration) {
        if socket != self.socket || !matches!(self.link, Link::Opening(_)) {
            return;
        }
        self.link = Link::Open {
            heard: now,
            settles: None,
        };
        for key in self.watches.keys().copied().collect::<Vec<_>>() {
            self.subscribe(key);
        }
    }

    /// `socket` closed, or could not be opened, and why.
    pub fn closed(&mut self, socket: u64, why: &str, now: Duration) {
        if socket == self.socket && matches!(self.link, Link::Opening(_) | Link::Open { .. }) {
            self.lost(why, now);
        }
    }

    /// Takes a frame `socket` brought.
    pub fn received(&mut self, socket: u64, frame: &[u8], now: Duration) {
        let Link::Open { heard, settles } = &mut self.link else {
            return;
        };
        if socket != self.socket {
            return;
        }
        *heard = now;
        // A frame that is no message names no watch either.
        let Ok(Wire::Map(map)) = ciborium::from_reader::<Wire, _>(frame) else {
            return;
        };
        let int = |name: &str| match map.get(name) {
            Some(Wire::Int(n)) => u64::try_from(*n).ok(),
            _ => None,
        };
        let Some(id) = int("id") else { return };
        let sent = |watch: &Watch| matches!(watch.stream, Stream::Sent(of, _) if of == id);
        let Some((&key, watch)) = self.watches.iter_mut().find(|(_, watch)| sent(watch)) else {
            return;
        };
        let text = |name: &str| map.get(name).and_then(Wire::as_str).unwrap_or_default();
        match text("type") {
            "error" if passes(text("code")) => {
                let why = text("message").to_owned();
                self.ended(key, &why, now);
            }
            "error" => {
                watch.stream = Stream::Refused;
                let body = text("message").as_bytes().to_vec();
                self.events
                    .push_back((key, Event::Failed { status: None, body }));
            }
            "ended" => self.ended(key, "the server ended the watch", now),
            _ => {
                let sequence = int("sequence");
                let position = map
                    .get("position")
                    .and_then(Wire::as_str)
                    .map(str::to_owned);
                let message = match Message::from_wire(Wire::Map(map)) {
                    Ok(message) => message,
                    Err(error) => {
                        // A change may be lost with it: only the rows
                        // afresh put that right.
                        watch.forget();
                        self.events.push_back((key, Event::Undecodable(error)));
                        return;
                    }
                };
                let resumes = watch.cursor().is_some();
                if let Stream::Sent(_, begun @ false) = &mut watch.stream {
                    *begun = true;
                    // Its source holds rows of a stream cut short, and the
                    // server was told of none.
                    if watch.held && !resumes && message != Message::Resync {
                        self.events
                            .push_back((key, Event::Message(Message::Resync)));
                    }
                }
                watch.held = true;
                watch.track(&message, sequence, position);
                if let Message::Synced { .. } = message {
                    let settled = now + self.backoff.settle;
                    settles.get_or_insert(settled);
                    watch.settles.get_or_insert(settled);
                }
                self.events.push_back((key, Event::Message(message)));
            }
        }
    }

    /// Does what is due at `now`.
    pub fn tick(&mut self, now: Duration) {
        let watched = self
            .watches
            .values()
            .any(|watch| matches!(watch.stream, Stream::Sent(..)));
        match &mut self.link {
            Link::Idle => {}
            Link::Waiting(at) if *at <= now => self.open(now),
            Link::Waiting(_) => {}
            Link::Opening(since) if *since + OPENING <= now => {
                self.asks.push_back(Socket::Close(self.socket));
                self.lost(&format!("no answer within {OPENING:?}"), now);
            }
            Link::Opening(_) => {}
            Link::Open { heard, .. } if watched && *heard + SILENCE <= now => {
                self.asks.push_back(Socket::Close(self.socket));
                self.lost(&format!("nothing came for {SILENCE:?}"), now);
            }
            Link::Open { settles, .. } => {
                if settles.is_some_and(|at| at <= now) {
                    *settles = None;
                    self.attempts = 0;
                }
                for watch in self.watches.values_mut() {
                    if watch.settles.is_some_and(|at| at <= now) {
                        watch.settles = None;
                        watch.attempts = 0;
                    }
                }
                let due = |watch: &Watch| matches!(watch.stream, Stream::Waiting(at) if at <= now);
                let due: Vec<u64> = (self.watches.iter())
                    .filter(|(_, watch)| due(watch))
                    .map(|(&key, _)| key)
                    .collect();
                due.into_iter().for_each(|key| self.subscribe(key));
            }
        }
    }

    /// When [`Surface::tick`] next has something to do, if nothing comes.
    pub fn due(&self) -> Option<Duration> {
        match self.link {
            Link::Idle => None,
            Link::Waiting(at) => Some(at),
            Link::Opening(since) => Some(since + OPENING),
            Link::Open { heard, settles } => {
                let watches = self.watches.values().flat_map(|watch| {
                    let due = match watch.stream {
                        Stream::Waiting(at) => Some(at),
                        Stream::Sent(..) => Some(heard + SILENCE),
                        _ => None,
                    };
                    due.into_iter().chain(watch.settles)
                });
                watches.chain(settles).min()
            }
        }
    }

    /// The next thing to do with the socket.
    pub fn poll_socket(&mut self) -> Option<Socket> {
        self.asks.pop_front()
    }

    /// The next event, and the key it is for.
    pub fn poll_event(&mut self) -> Option<(u64, Event)> {
        self.events.pop_front()
    }

    /// How many times in a row the connection failed to open or was lost;
    /// 0 once it has stayed up.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn is_open(&self) -> bool {
        matches!(self.link, Link::Open { .. })
    }

    fn open(&mut self, now: Duration) {
        self.socket += 1;
        self.link = Link::Opening(now);
        self.asks.push_back(Socket::Open(self.socket));
    }

    fn send(&mut self, frame: Vec<u8>) {
        self.asks.push_back(Socket::Send(self.socket, frame));
    }

    fn subscribe(&mut self, key: u64) {
        let Some(watch) = self.watches.get_mut(&key) else {
            return;
        };
        if let Stream::Refused = watch.stream {
            return;
        }
        let id = self.next;
        self.next += 1;
        let request = &watch.request;
        let bind = (request.scope.bindings().iter())
            .map(|(variable, value)| (variable.as_str(), value.as_str()))
            .collect();
        let frame = encode(&Request::Subscribe {
            id,
            table: &request.table,
            namespace: request.scope.namespace(),
            scope: request.scope.wheres(),
            wheres: &request.wheres,
            bind,
            values: &request.values,
            count: "exact",
            cursor: watch.cursor(),
        });
        if frame.len() > FRAME {
            watch.stream = Stream::Refused;
            let body = b"the filter is too long to send".to_vec();
            self.events
                .push_back((key, Event::Failed { status: None, body }));
            return;
        }
        watch.stream = Stream::Sent(id, false);
        self.send(frame);
    }

    /// The connection is gone: it is opened again after a wait.
    fn lost(&mut self, why: &str, now: Duration) {
        self.attempts += 1;
        let wait = self.wait(self.attempts);
        self.link = Link::Waiting(now + wait);
        for (&key, watch) in &mut self.watches {
            if let Stream::Refused = watch.stream {
                continue;
            }
            watch.stream = Stream::Unsent;
            watch.partly = None;
            watch.settles = None;
            let retrying = Event::Retrying {
                attempt: self.attempts,
                wait,
                status: None,
                body: why.as_bytes().to_vec(),
            };
            self.events.push_back((key, retrying));
        }
    }

    /// `key`'s stream ended on an open connection: it is opened again after
    /// a wait of its own.
    fn ended(&mut self, key: u64, why: &str, now: Duration) {
        let Some(watch) = self.watches.get_mut(&key) else {
            return;
        };
        watch.attempts += 1;
        watch.partly = None;
        watch.settles = None;
        let attempt = watch.attempts;
        let wait = self.wait(attempt);
        let retrying = Event::Retrying {
            attempt,
            wait,
            status: None,
            body: why.as_bytes().to_vec(),
        };
        self.events.push_back((key, retrying));
        if let Some(watch) = self.watches.get_mut(&key) {
            watch.stream = Stream::Waiting(now + wait);
        }
    }

    /// The wait before try `attempt`, counted from 1.
    fn wait(&mut self, attempt: u32) -> Duration {
        let doubled = 2u32.saturating_pow(attempt.saturating_sub(1).min(16));
        let delay = self.backoff.initial.saturating_mul(doubled);
        jitter(&mut self.random, delay.min(self.backoff.max))
    }
}
