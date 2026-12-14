//! binnacle-described-http: an optional HTTP transport for Described
//! Tables. A [`binnacle_described::DescribedSource`] does no I/O; it asks
//! its host to open a watch, run a verb or follow a verb's command
//! ([`HostRequest`]). This crate serves those requests over HTTP/1.1 (TCP,
//! a Unix socket or a Windows named pipe, no TLS) and hands back
//! [`Event`]s for the host to feed the source: a watch's with
//! [`Transport::watch`], a verb's with [`Transport::invoke`].
//!
//! The host passes in everything: where to connect ([`Endpoint`]), what
//! credential to send ([`Auth`], exactly as given), the encoding to ask for
//! and the backoff. The crate carries no routing policy and never looks for
//! credentials.
//!
//! The source is `!Send`, so the host keeps it on its own thread and the
//! transport's events are `Send`. An async host drives [`Transport::watch`]
//! on its own runtime; a sync host uses [`Blocking`], which runs a
//! current-thread tokio runtime on a thread of its own.
//!
//! Reconnecting is the source's: after [`Event::Ended`] the host calls
//! `source.ended()`, which asks to open the watch again, and the transport
//! waits out its backoff before that request. An optional idle timeout
//! ([`Options::idle`]) ends a stream that has gone silent, so a server
//! host that vanished without closing the connection is reconnected too.
//! A source also asks again
//! when its filter changes the `where` clauses it sends, while the stream
//! is open: the new watch replaces the old, whose messages must stop.
//! [`Blocking`] drops the old watch and any of its events not yet read; an
//! async host drops the future of [`Transport::watch`] serving the old
//! request before it feeds the new one's events.

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use binnacle_described::{DecodeError, Decoder, Encoding, HostRequest, Message};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::Request;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
#[cfg(windows)]
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::time::Instant;

/// Where the table server is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// A base URL over plain HTTP, such as `http://127.0.0.1:7777`; a path
    /// in it prefixes every request.
    Tcp(String),
    /// A Unix socket, asked with `Host: localhost`.
    Unix(PathBuf),
    /// A Windows named pipe, by its full name (`\\.\pipe\name`, not
    /// `name` alone), asked with `Host: localhost`.
    Pipe(PathBuf),
}

/// The credential to send, exactly as given. Its `Debug` leaves the secret
/// out.
#[derive(Clone, Default, PartialEq, Eq)]
pub enum Auth {
    #[default]
    None,
    /// `Authorization: Bearer {token}`.
    Bearer(String),
    /// `Cookie: {text}`.
    Cookie(String),
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Auth::None => "None",
            Auth::Bearer(_) => "Bearer(..)",
            Auth::Cookie(_) => "Cookie(..)",
        })
    }
}

/// How long to wait before opening a watch again: a delay of `initial`,
/// doubling to `max`, back to `initial` once a stream has stayed open for
/// `settle` after its `synced`. Each wait is drawn evenly from the upper
/// half of the delay, `[delay / 2, delay]` (equal jitter), so clients that
/// lost the same server do not all come back at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
    /// How long a stream stays open after `synced` before the delay goes
    /// back to `initial`, so a server that fails right after it syncs is
    /// not reloaded at the shortest wait for ever.
    pub settle: Duration,
}

impl Default for Backoff {
    /// 250 ms doubling to 10 s, back to 250 ms after 10 s synced.
    fn default() -> Self {
        Backoff {
            initial: Duration::from_millis(250),
            max: Duration::from_secs(10),
            settle: Duration::from_secs(10),
        }
    }
}

/// How a verb's command is followed: each read `every` after the request
/// for it, until `within` has passed since the run's first, when the run
/// is given up as [`Event::Lost`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Follow {
    pub every: Duration,
    pub within: Duration,
}

impl Default for Follow {
    /// A read a second, for five minutes.
    fn default() -> Self {
        Follow {
            every: Duration::from_secs(1),
            within: Duration::from_secs(300),
        }
    }
}

/// How many failed attempts in a row a verb's request retries when
/// [`Options::retries`] is `None`. The server takes the invocation id as
/// the run's identity, so a repeat does nothing new
/// ([`rigging_verbs`' `Invocation`](https://github.com/flotilla-org/rigging/blob/main/crates/rigging-verbs/src/wire.rs)):
/// retrying one the server may have taken is safe.
pub const VERB_RETRIES: u32 = 2;

/// What the host gives the transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub endpoint: Endpoint,
    pub auth: Auth,
    /// The encoding to ask for (`Accept`); NDJSON by default.
    pub encoding: Encoding,
    pub backoff: Backoff,
    /// How long connecting and the response's head (and a failure's body)
    /// may take before the attempt is retried; 10 s by default. A watch's
    /// stream is not bounded.
    pub timeout: Duration,
    /// How long an open stream may bring no bytes before it ends as
    /// [`Event::Ended`]; `None`, by default, waits for ever. flotillad sends
    /// a `progress` heartbeat while a watch is quiet, so about three of its
    /// periods is a good value: it catches a server host that vanished
    /// without closing the connection.
    pub idle: Option<Duration>,
    /// How many failed attempts in a row a request retries before it gives
    /// up, a watch with [`Event::Failed`] and a verb with [`Event::Lost`];
    /// `None`, by default, retries a watch for ever and a verb
    /// [`VERB_RETRIES`] times. A one-shot reader sets it so a wrong port or
    /// a server down fails.
    pub retries: Option<u32>,
    /// How a verb's command is followed.
    pub follow: Follow,
    /// Seeds the backoff's jitter, so its waits repeat; `None`, by
    /// default, seeds it differently for each transport.
    pub seed: Option<u64>,
}

impl Options {
    pub fn new(endpoint: Endpoint) -> Options {
        Options {
            endpoint,
            auth: Auth::None,
            encoding: Encoding::Ndjson,
            backoff: Backoff::default(),
            timeout: Duration::from_secs(10),
            idle: None,
            retries: None,
            follow: Follow::default(),
            seed: None,
        }
    }

    pub fn auth(mut self, auth: Auth) -> Options {
        self.auth = auth;
        self
    }

    pub fn encoding(mut self, encoding: Encoding) -> Options {
        self.encoding = encoding;
        self
    }

    pub fn backoff(mut self, backoff: Backoff) -> Options {
        self.backoff = backoff;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Options {
        self.timeout = timeout;
        self
    }

    pub fn idle(mut self, idle: Option<Duration>) -> Options {
        self.idle = idle;
        self
    }

    pub fn retries(mut self, retries: Option<u32>) -> Options {
        self.retries = retries;
        self
    }

    pub fn seed(mut self, seed: Option<u64>) -> Options {
        self.seed = seed;
        self
    }
}

/// What a watch brings, for the host to feed its source.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// A message: give it to `source.receive`.
    Message(Message),
    /// Bytes that are not a message; the stream goes on. A live change
    /// they carried is lost, so the source may differ from the server
    /// until its next Resync: show the host's user, or count it.
    Undecodable(DecodeError),
    /// The stream ended, cleanly, with an I/O error after the headers or
    /// silent for [`Options::idle`]: call `source.ended()`, and serve the
    /// request it makes.
    Ended,
    /// An attempt did not open the stream, and the next goes after `wait`:
    /// the `attempt`th failure in a row. `status` is the server's 5xx and
    /// `body` the start of its answer; with no `status`, the connection was
    /// refused or timed out, and `body` says which.
    Retrying {
        attempt: u32,
        wait: Duration,
        status: Option<u16>,
        body: Vec<u8>,
    },
    /// The server answered with a status that is not a success (and not
    /// one retried), or the attempts ran out ([`Options::retries`], with
    /// the last failure's status, `None` if it had none, and body): the
    /// watch is not open, and is not opened again.
    Failed { status: Option<u16>, body: Vec<u8> },
    /// The server's answer to a verb's request for run `invocation`:
    /// give it to `source.verb_answered`.
    Answered {
        invocation: String,
        status: u16,
        body: Vec<u8>,
    },
    /// No answer came to a verb's request for run `invocation`, and none
    /// will: `why` says what failed. Call `source.verb_lost`.
    Lost { invocation: String, why: String },
    /// The transport sent nothing, and will not: the request is not one it
    /// serves, or the options cannot make it.
    Unserved(Unserved),
}

/// Why the transport did not send a request.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Unserved {
    /// A request this transport does not serve, handed back.
    Request(HostRequest),
    /// The base URL is not `http://host[:port][/prefix]`, or has userinfo
    /// (credentials go in [`Auth`]), or its prefix is not a valid path.
    Endpoint,
    /// The credential is not a valid HTTP header value.
    Auth,
    /// A Unix socket, where there are none: never on a Unix platform.
    Unix,
    /// A named pipe, where there are none: anywhere but Windows.
    Pipe,
}

impl std::fmt::Display for Unserved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unserved::Request(request) => write!(f, "the transport does not serve {request:?}"),
            Unserved::Endpoint => f.write_str(
                "the base URL must be http://host[:port][/prefix], with no userinfo (credentials go in Auth)",
            ),
            Unserved::Auth => f.write_str("the credential is not a valid HTTP header value"),
            Unserved::Unix => f.write_str("no Unix sockets here"),
            Unserved::Pipe => f.write_str("no named pipes here"),
        }
    }
}

/// Serves a source's watch requests over HTTP. One transport paces all its
/// watches with one backoff, so a stream settled on any resets it for all;
/// give each watch its own transport to pace them apart.
#[derive(Clone, Debug)]
pub struct Transport {
    options: Options,
    state: Arc<Mutex<Pace>>,
}

/// When the next request may go.
#[derive(Debug)]
struct Pace {
    /// The wait before the next attempt after a failure or an end.
    delay: Duration,
    /// A stream ended or failed: the next request waits first.
    wait: bool,
    /// The jitter's random state.
    random: u64,
    /// When each verb's run being followed was first followed, and last.
    /// A run's entry goes at the first follow of any run after its last
    /// one is [`Follow::within`] old, so a finished run's lingers that long.
    following: HashMap<String, (Instant, Instant)>,
}

/// Why a request was not sent, or no answer came.
enum NotSent {
    /// The options cannot make it.
    Unserved(Box<Unserved>),
    /// Refused or timed out, and why: try again after the backoff.
    Retry(String),
}

/// Why an attempt did not open a stream.
enum Attempt {
    /// Try again after the backoff: refused or timed out (no status), or a
    /// 5xx, with the start of its body.
    Retry { status: Option<u16>, body: Vec<u8> },
    /// Give up: the host has been told.
    Done,
}

impl Transport {
    pub fn new(options: Options) -> Transport {
        let delay = options.backoff.initial;
        let random = (options.seed).unwrap_or_else(|| {
            std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish()
        });
        let pace = Pace {
            delay,
            wait: false,
            random,
            following: HashMap::new(),
        };
        Transport {
            options,
            state: Arc::new(Mutex::new(pace)),
        }
    }

    pub fn options(&self) -> &Options {
        &self.options
    }

    /// Serves `request`: `GET {WatchRequest::target()}`, after the backoff
    /// if the last stream ended or failed, retrying a refused connection or
    /// a 5xx with backoff ([`Event::Retrying`] each time), up to
    /// [`Options::retries`]. Each event goes to `emit`, ending with
    /// [`Event::Ended`], [`Event::Failed`] or [`Event::Unserved`].
    pub async fn watch(&self, request: &HostRequest, mut emit: impl FnMut(Event)) {
        let HostRequest::OpenWatch(watch) = request else {
            emit(Event::Unserved(Unserved::Request(request.clone())));
            return;
        };
        let target = watch.target();
        let mut failures = 0;
        loop {
            let wait = {
                let mut pace = self.pace();
                match std::mem::replace(&mut pace.wait, false) {
                    true => Some(self.grow(&mut pace)),
                    false => None,
                }
            };
            if let Some(wait) = wait {
                tokio::time::sleep(wait).await;
            }
            let Attempt::Retry { status, body } = self.attempt(&target, &mut emit).await else {
                return;
            };
            failures += 1;
            if self.options.retries.is_some_and(|most| failures > most) {
                self.pace().wait = true;
                emit(Event::Failed { status, body });
                return;
            }
            let wait = self.grow(&mut self.pace());
            emit(Event::Retrying {
                attempt: failures,
                wait,
                status,
                body,
            });
            tokio::time::sleep(wait).await;
        }
    }

    /// Serves a verb's `request`: an `InvokeVerb` as `POST
    /// {VerbRequest::path()}` with its body, a `FollowCommand` as `GET
    /// {CommandRequest::path()}` [`Follow::every`] after it is asked for. A
    /// refused connection, a timeout or a 5xx is retried with backoff, up to
    /// [`Options::retries`], else [`VERB_RETRIES`], times, without pacing
    /// the watches. One event goes to `emit`: [`Event::Answered`] with any
    /// other answer, else [`Event::Lost`], when the retries ran out (a 5xx
    /// on the last attempt too: the server could not take the verb, so its
    /// outcome is unknown), the options cannot make the request or the run
    /// has been followed for [`Follow::within`]. An `OpenWatch` is
    /// [`Event::Unserved`].
    pub async fn invoke(&self, request: &HostRequest, mut emit: impl FnMut(Event)) {
        let (invocation, method, target, body) = match request {
            HostRequest::InvokeVerb(verb) => {
                let body = Some(verb.body());
                (&verb.invocation, hyper::Method::POST, verb.path(), body)
            }
            HostRequest::FollowCommand(command) => {
                let invocation = &command.invocation;
                if !self.follows(invocation) {
                    let within = self.options.follow.within;
                    emit(Event::Lost {
                        invocation: invocation.clone(),
                        why: format!("no outcome within {within:?}"),
                    });
                    return;
                }
                tokio::time::sleep(self.options.follow.every).await;
                (invocation, hyper::Method::GET, command.path(), None)
            }
            _ => {
                emit(Event::Unserved(Unserved::Request(request.clone())));
                return;
            }
        };
        let most = self.options.retries.unwrap_or(VERB_RETRIES);
        let mut delay = self.options.backoff.initial;
        let mut failures = 0;
        loop {
            let why = match self.send(method.clone(), &target, body.clone()).await {
                Ok(response) => {
                    let status = response.status();
                    match self.whole(response).await {
                        Ok(body) if !status.is_server_error() => {
                            emit(Event::Answered {
                                invocation: invocation.clone(),
                                status: status.as_u16(),
                                body,
                            });
                            return;
                        }
                        Ok(body) => {
                            let body = &body[..body.len().min(MAX_RETRY_BODY)];
                            let body = String::from_utf8_lossy(body);
                            format!("the server answered {status}: {}", body.trim())
                        }
                        Err(why) => format!("the server answered {status}, but {why}"),
                    }
                }
                Err(NotSent::Unserved(why)) => {
                    emit(Event::Lost {
                        invocation: invocation.clone(),
                        why: why.to_string(),
                    });
                    return;
                }
                Err(NotSent::Retry(why)) => why,
            };
            failures += 1;
            if failures > most {
                emit(Event::Lost {
                    invocation: invocation.clone(),
                    why,
                });
                return;
            }
            let wait = self.jitter(delay);
            delay = (delay * 2).min(self.options.backoff.max);
            tokio::time::sleep(wait).await;
        }
    }

    /// Notes that run `invocation` is followed now: false, and forgotten,
    /// once it has been followed for [`Follow::within`].
    fn follows(&self, invocation: &str) -> bool {
        let within = self.options.follow.within;
        let now = Instant::now();
        let mut pace = self.pace();
        let began = (pace.following.get(invocation)).map_or(now, |&(began, _)| began);
        // A run not followed for as long has its outcomes, or was given up.
        (pace.following).retain(|_, (_, last)| now.duration_since(*last) < within);
        if now.duration_since(began) >= within {
            pace.following.remove(invocation);
            return false;
        }
        pace.following.insert(invocation.to_owned(), (began, now));
        true
    }

    fn pace(&self) -> std::sync::MutexGuard<'_, Pace> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The wait due now, drawn from `[delay / 2, delay]`, doubling the
    /// delay, up to the most.
    fn grow(&self, pace: &mut Pace) -> Duration {
        let delay = pace.delay;
        pace.delay = (pace.delay * 2).min(self.options.backoff.max);
        draw(&mut pace.random, delay)
    }

    /// A wait drawn from `[delay / 2, delay]`, leaving the watches' delay
    /// as it is.
    fn jitter(&self, delay: Duration) -> Duration {
        draw(&mut self.pace().random, delay)
    }

    /// Sends `method {target}` with `body` (JSON, when there is one) and
    /// the credential, and gives back the response's head, bounded by the
    /// timeout; its body is not.
    async fn send(
        &self,
        method: hyper::Method,
        target: &str,
        body: Option<Vec<u8>>,
    ) -> Result<hyper::Response<hyper::body::Incoming>, NotSent> {
        let (host, path) = match &self.options.endpoint {
            Endpoint::Tcp(base) => match split(base) {
                Some((host, prefix)) => (host, format!("{prefix}{target}")),
                None => return Err(NotSent::Unserved(Box::new(Unserved::Endpoint))),
            },
            Endpoint::Unix(_) | Endpoint::Pipe(_) => ("localhost".to_owned(), target.to_owned()),
        };
        let accept = match body {
            Some(_) => "application/json",
            None => self.options.encoding.content_type(),
        };
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(hyper::header::HOST, host.as_str())
            .header(hyper::header::ACCEPT, accept);
        if body.is_some() {
            request = request.header(hyper::header::CONTENT_TYPE, "application/json");
        }
        let secret = |text: String| {
            let mut value = hyper::header::HeaderValue::try_from(text).ok()?;
            value.set_sensitive(true);
            Some(value)
        };
        let request = match &self.options.auth {
            Auth::None => Some(request),
            Auth::Bearer(token) => (secret(format!("Bearer {token}")))
                .map(|v| request.header(hyper::header::AUTHORIZATION, v)),
            Auth::Cookie(text) => {
                (secret(text.clone())).map(|v| request.header(hyper::header::COOKIE, v))
            }
        };
        let Some(request) = request else {
            return Err(NotSent::Unserved(Box::new(Unserved::Auth)));
        };
        // The credential is checked above and the target is encoded, so
        // what is left to be invalid is the base URL's prefix.
        let Ok(request) = request.body(Full::new(Bytes::from(body.unwrap_or_default()))) else {
            return Err(NotSent::Unserved(Box::new(Unserved::Endpoint)));
        };
        #[cfg(not(unix))]
        if let Endpoint::Unix(_) = &self.options.endpoint {
            return Err(NotSent::Unserved(Box::new(Unserved::Unix)));
        }
        #[cfg(not(windows))]
        if let Endpoint::Pipe(_) = &self.options.endpoint {
            return Err(NotSent::Unserved(Box::new(Unserved::Pipe)));
        }
        let opened = tokio::time::timeout(self.options.timeout, async {
            let sent = match &self.options.endpoint {
                Endpoint::Tcp(_) => match tokio::net::TcpStream::connect(&host).await {
                    Ok(stream) => send(stream, request).await,
                    Err(e) => return Err(format!("connecting to {host}: {e}")),
                },
                #[cfg(unix)]
                Endpoint::Unix(path) => match tokio::net::UnixStream::connect(path).await {
                    Ok(stream) => send(stream, request).await,
                    Err(e) => return Err(format!("connecting to {}: {e}", path.display())),
                },
                #[cfg(not(unix))]
                Endpoint::Unix(_) => return Err("no Unix sockets here".to_owned()),
                // A pipe whose every instance is busy refuses as a socket
                // would, and is tried again after the backoff.
                #[cfg(windows)]
                Endpoint::Pipe(path) => match ClientOptions::new().open(path) {
                    Ok(stream) => send(stream, request).await,
                    Err(e) => return Err(format!("connecting to {}: {e}", path.display())),
                },
                #[cfg(not(windows))]
                Endpoint::Pipe(_) => return Err("no named pipes here".to_owned()),
            };
            sent.map_err(|e| format!("sending the request: {e}"))
        });
        match opened.await {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(why)) => Err(NotSent::Retry(why)),
            Err(_) => Err(NotSent::Retry(format!(
                "no answer within {:?}",
                self.options.timeout
            ))),
        }
    }

    async fn attempt(&self, target: &str, emit: &mut impl FnMut(Event)) -> Attempt {
        // Connecting and the response's head are bounded; the body, a
        // watch's stream, is not.
        let response = match self.send(hyper::Method::GET, target, None).await {
            Ok(response) => response,
            Err(NotSent::Unserved(why)) => {
                emit(Event::Unserved(*why));
                return Attempt::Done;
            }
            Err(NotSent::Retry(why)) => {
                return Attempt::Retry {
                    status: None,
                    body: why.into_bytes(),
                };
            }
        };
        let status = response.status();
        if status.is_server_error() {
            return Attempt::Retry {
                status: Some(status.as_u16()),
                body: self.body(response, MAX_RETRY_BODY).await,
            };
        }
        if !status.is_success() {
            let body = self.body(response, MAX_FAILED_BODY).await;
            emit(Event::Failed {
                status: Some(status.as_u16()),
                body,
            });
            self.pace().wait = true;
            return Attempt::Done;
        }
        let encoding = (response.headers().get(hyper::header::CONTENT_TYPE))
            .and_then(|v| v.to_str().ok())
            .and_then(Encoding::from_content_type)
            .unwrap_or(self.options.encoding);
        let mut decoder = Decoder::new(encoding);
        let mut body = response.into_body();
        // When bytes last came, and when the backoff goes back to its
        // initial delay: `settle` after the stream's `synced`.
        let mut heard = Instant::now();
        let mut settles = None;
        // Whether the body came to its end, rather than an idle timeout or
        // a broken connection cutting it short.
        let complete = loop {
            let idles = (self.options.idle).and_then(|idle| heard.checked_add(idle));
            let frame = match idles.into_iter().chain(settles).min() {
                // Reading a frame is cancel-safe: one cut short loses nothing.
                Some(at) => match tokio::time::timeout_at(at, body.frame()).await {
                    Ok(frame) => frame,
                    Err(_) => {
                        let now = Instant::now();
                        if settles.is_some_and(|at| at <= now) {
                            settles = None;
                            self.pace().delay = self.options.backoff.initial;
                        }
                        if idles.is_some_and(|at| at <= now) {
                            break false;
                        }
                        continue;
                    }
                },
                None => body.frame().await,
            };
            let frame = match frame {
                Some(Ok(frame)) => frame,
                Some(Err(_)) => break false,
                None => break true,
            };
            heard = Instant::now();
            if let Ok(data) = frame.into_data() {
                decoder.feed(&data);
                while let Some(message) = decoder.next() {
                    self.emit(message, &mut settles, emit);
                }
            }
        };
        // A stream cut short ends inside an item that will never be whole:
        // drop it rather than report it as undecodable.
        if complete && let Some(last) = decoder.finish() {
            self.emit(last, &mut settles, emit);
        }
        self.pace().wait = true;
        emit(Event::Ended);
        Attempt::Done
    }

    /// `response`'s whole body, or why there is none: it did not all come
    /// within the timeout, the connection broke, or it is over
    /// [`MAX_ANSWER_BODY`]. A verb's answer
    /// cut short is no answer.
    async fn whole(
        &self,
        response: hyper::Response<hyper::body::Incoming>,
    ) -> Result<Vec<u8>, String> {
        let timeout = self.options.timeout;
        let cut = || format!("not whole within {timeout:?}");
        let read = async {
            let mut body = Vec::new();
            let mut incoming = response.into_body();
            while let Some(frame) = incoming.frame().await {
                if let Ok(data) = frame
                    .map_err(|e| format!("the connection broke: {e}"))?
                    .into_data()
                {
                    body.extend_from_slice(&data);
                }
                if body.len() > MAX_ANSWER_BODY {
                    return Err(format!("over {MAX_ANSWER_BODY} bytes"));
                }
            }
            Ok(body)
        };
        tokio::time::timeout(timeout, read)
            .await
            .unwrap_or_else(|_| Err(cut()))
    }

    /// Up to `most` bytes of `response`'s body: what comes within the
    /// timeout, which is enough to say why.
    async fn body(&self, response: hyper::Response<hyper::body::Incoming>, most: usize) -> Vec<u8> {
        let mut body = Vec::new();
        let mut incoming = response.into_body();
        let read = async {
            while body.len() < most {
                match incoming.frame().await {
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data() {
                            body.extend_from_slice(&data);
                        }
                    }
                    _ => break,
                }
            }
        };
        let _ = tokio::time::timeout(self.options.timeout, read).await;
        body.truncate(most);
        body
    }

    /// Hands on one decoded message; a `synced` sets when the backoff
    /// resets, if the stream stays open.
    fn emit(
        &self,
        message: Result<Message, DecodeError>,
        settles: &mut Option<Instant>,
        emit: &mut dyn FnMut(Event),
    ) {
        match message {
            Ok(message) => {
                if let Message::Synced { .. } = message
                    && settles.is_none()
                {
                    *settles = Instant::now().checked_add(self.options.backoff.settle);
                }
                emit(Event::Message(message));
            }
            Err(e) => emit(Event::Undecodable(e)),
        }
    }
}

/// Sends `request` over a fresh connection.
async fn send<S>(
    stream: S,
    request: Request<Full<Bytes>>,
) -> Result<hyper::Response<hyper::body::Incoming>, hyper::Error>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    sender.send_request(request).await
}

/// A wait drawn from `[delay / 2, delay]` with `random`.
fn draw(random: &mut u64, delay: Duration) -> Duration {
    let half = delay / 2;
    let span = (delay - half).as_nanos().min(u64::MAX as u128) as u64;
    half + Duration::from_nanos(splitmix(random) % span.saturating_add(1))
}

/// The next of a SplitMix64 sequence: enough to spread waits, not secret.
fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The most of a failed answer's body kept for [`Event::Failed`].
const MAX_FAILED_BODY: usize = 64 << 10;

/// The most of a verb's answer read for [`Event::Answered`].
const MAX_ANSWER_BODY: usize = 1 << 20;

/// The most of a retried answer's body kept for [`Event::Retrying`].
const MAX_RETRY_BODY: usize = 1 << 10;

/// `http://host:port/prefix` as `host:port` and `/prefix`, port 80 if none
/// is given; an IPv6 host is bracketed, `http://[::1]:7777`. A URL with
/// userinfo is refused: credentials go in [`Auth`].
fn split(base: &str) -> Option<(String, String)> {
    let rest = base.strip_prefix("http://")?;
    let (host, prefix) = match rest.find('/') {
        Some(at) => (&rest[..at], rest[at..].trim_end_matches('/')),
        None => (rest, ""),
    };
    let odd = |c: char| matches!(c, '@' | '?' | '#') || c.is_whitespace();
    if host.contains(odd) || host.is_empty() {
        // Credentials go in `Auth`, never in the URL.
        return None;
    }
    let host = host.strip_suffix(':').unwrap_or(host);
    let port = match host.rfind(']') {
        Some(end) => host[end..].contains(':'),
        None => host.contains(':'),
    };
    let host = match port {
        true => host.to_owned(),
        false => format!("{host}:80"),
    };
    Some((host, prefix.to_owned()))
}

/// A transport for a sync host: a thread of its own runs a current-thread
/// tokio runtime, and events come back through a channel. The channels are
/// unbounded, so a host reads events each frame. It serves one watch at a
/// time: each watch it opens replaces the watch before, which is dropped
/// with any of its events not yet read, so a source never takes messages of
/// two streams. A verb's requests run alongside the watch, which they never
/// replace, and their events always come. Dropping it stops the thread and
/// waits for its runtime to shut down, dropping any request still open.
pub struct Blocking {
    requests: Option<tokio::sync::mpsc::UnboundedSender<(Option<u64>, HostRequest)>>,
    /// Each event with the watch it is for, `None` for a verb's.
    events: mpsc::Receiver<(Option<u64>, Event)>,
    /// How many watches were opened: the latest's number.
    opened: Cell<u64>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Blocking {
    pub fn new(options: Options) -> std::io::Result<Blocking> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (requests, mut incoming) =
            tokio::sync::mpsc::unbounded_channel::<(Option<u64>, HostRequest)>();
        let (events, outgoing) = mpsc::channel();
        let transport = Transport::new(options);
        let thread = thread::Builder::new()
            .name("binnacle-described-http".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let local = tokio::task::LocalSet::new();
                    local
                        .run_until(async move {
                            let mut serving: Option<tokio::task::JoinHandle<()>> = None;
                            while let Some((number, request)) = incoming.recv().await {
                                let transport = transport.clone();
                                let events = events.clone();
                                let emit = move |event| {
                                    let _ = events.send((number, event));
                                };
                                if number.is_none() {
                                    tokio::task::spawn_local(async move {
                                        transport.invoke(&request, emit).await;
                                    });
                                    continue;
                                }
                                if let Some(old) = serving.take() {
                                    old.abort();
                                }
                                serving = Some(tokio::task::spawn_local(async move {
                                    transport.watch(&request, emit).await;
                                }));
                            }
                        })
                        .await;
                });
            })?;
        Ok(Blocking {
            requests: Some(requests),
            events: outgoing,
            opened: Cell::new(0),
            thread: Some(thread),
        })
    }

    /// Serves `request`: a watch as [`Transport::watch`] does, in place of
    /// the watch served before, so from now on only its events come of a
    /// watch's; a verb's request as [`Transport::invoke`] does, alongside.
    pub fn open(&self, request: HostRequest) {
        if let Some(requests) = &self.requests {
            let number = match request {
                HostRequest::OpenWatch(_) => {
                    let number = self.opened.get() + 1;
                    self.opened.set(number);
                    Some(number)
                }
                _ => None,
            };
            let _ = requests.send((number, request));
        }
    }

    /// Whether an event of the watch numbered `number` (`None` for a
    /// verb's) is still wanted.
    fn current(&self, number: Option<u64>) -> bool {
        number.is_none_or(|n| n == self.opened.get())
    }

    /// The next event of the latest watch or of a verb's request, waiting
    /// up to `timeout`.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Event> {
        // Stale events skipped count against the same deadline.
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.events.recv_timeout(left).ok()? {
                (number, event) if self.current(number) => return Some(event),
                _ => {}
            }
        }
    }

    /// The next event of the latest watch or of a verb's request, if one is
    /// waiting. An aborted watch sends nothing more, but what it sent
    /// before is still queued: its events, its `Ended` among them, are
    /// skipped.
    pub fn try_recv(&self) -> Option<Event> {
        loop {
            match self.events.try_recv().ok()? {
                (number, event) if self.current(number) => return Some(event),
                _ => {}
            }
        }
    }
}

impl Drop for Blocking {
    fn drop(&mut self) {
        // Closing the channel ends the loop; a watch still streaming, or a
        // verb's request still waiting, is dropped with the runtime.
        self.requests.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn the_jitter_draws_splitmix64() {
        // The reference sequence from seed 0.
        let mut state = 0;
        let draws: Vec<u64> = (0..3).map(|_| super::splitmix(&mut state)).collect();
        assert_eq!(
            draws,
            [0xE220A8397B1DCDAF, 0x6E789E6AA1B965F4, 0x06C45D188009454F]
        );
    }

    #[test]
    fn a_base_url_splits_into_its_address_and_prefix() {
        let split = |base| split(base).unwrap();
        assert_eq!(
            split("http://127.0.0.1:7777"),
            ("127.0.0.1:7777".into(), "".into())
        );
        assert_eq!(split("http://host/api/"), ("host:80".into(), "/api".into()));
        assert_eq!(split("http://[::1]"), ("[::1]:80".into(), "".into()));
        assert_eq!(
            split("http://[::1]:7777/x"),
            ("[::1]:7777".into(), "/x".into())
        );
        assert_eq!(split("http://host:"), ("host:80".into(), "".into()));
        assert_eq!(super::split("https://host"), None);
        assert_eq!(super::split("http://user@host"), None);
        assert_eq!(super::split("http://"), None);
        assert_eq!(super::split("http://host?x=1"), None);
        assert_eq!(super::split("http://host#frag"), None);
        assert_eq!(super::split("http://ho st"), None);
        assert_eq!(super::split("http:///x"), None);
    }
}
