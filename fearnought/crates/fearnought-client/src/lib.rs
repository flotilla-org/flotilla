//! A client of the Agent View protocol, decided on flotilla-org/wheelhouse#691: HTTP on a
//! Local Endpoint, one watch stream per thread, older pages on request.
//! A producer on any host is reached by the name it is published under, through Tender.
mod completion;
mod output;
mod search;
mod session;
mod standing;
mod tail;

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use conversation_events::{Event, Hello, Page, Parent, ResumeEntry};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Method, Request, StatusCode, Url};
use rigging_http_client::{http_channel_label, HttpClient, ReqwestHttpClient};
use rigging_http_wire::{Encoding, Items, LIMITS};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tender_client::Tender;
use tender_types::PublicationId;
use tokio::runtime::{Builder, Handle};
use tokio::sync::{oneshot, Notify};
use tokio::time::{sleep, timeout};

pub use completion::{Completion, Edit, Key, Popup, Row, RowKind, FILE_LIMIT, VISIBLE_ROWS};
pub use output::{Output, OutputRead, TAIL_EVERY};
pub use search::{Search, SearchAnswer, SEARCH_DEBOUNCE};
pub use standing::{Moment, Standing};
pub use tail::{Step, Tail};

/// Called from the endpoint's thread when something arrives.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// How long a post or a GET waits on the producer.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_FIRST: Duration = Duration::from_millis(250);
const RETRY_MOST: Duration = Duration::from_secs(5);

/// How long to wait before trying again after `failures` failed attempts:
/// no time after none.
pub fn retry_after(failures: u32) -> Duration {
    match failures {
        0 => Duration::ZERO,
        _ => RETRY_FIRST.saturating_mul(1 << failures.min(5)).min(RETRY_MOST),
    }
}

/// The most events a watch holds for its host. Past it the watch waits for the
/// host to take half; one that doesn't within [`HOST_AWAY`], as while its View
/// is hidden, loses the stream, and once it has taken half the watch starts
/// over from a snapshot.
pub const MOST_PENDING: usize = 4096;
/// A host taking events, if slower than they come, does so within this.
const HOST_AWAY: Duration = Duration::from_secs(1);

/// Where a producer is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Route {
    /// Its Local Endpoint on this machine.
    Local(PathBuf),
    /// What it is published as, on whichever host, through the Tender here whose runtime
    /// directory is `tender`.
    Publication { tender: PathBuf, publication: PublicationId },
}

/// A conversation at a producer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    /// A thread of an Agent View server's own.
    Thread(String),
    /// An agent session by its address, as flotillad serves it while it runs and
    /// once it has ended (`flotilla/docs/conversations.md`). It is there to read:
    /// nothing is posted to it.
    Session(String),
}

impl From<&str> for Subject {
    fn from(thread: &str) -> Subject {
        Subject::Thread(thread.to_owned())
    }
}

impl From<&String> for Subject {
    fn from(thread: &String) -> Subject {
        thread.as_str().into()
    }
}

impl From<&Subject> for Subject {
    fn from(subject: &Subject) -> Subject {
        subject.clone()
    }
}

impl Subject {
    fn is_session(&self) -> bool {
        matches!(self, Subject::Session(_))
    }

    /// Its stream, and with `before` its pages.
    fn url(&self, query: &str) -> Url {
        let mut url = base();
        let path = match self {
            Subject::Thread(thread) => vec!["threads", thread, "events"],
            // An address has `/` and `%` of its own, which the path encodes again.
            Subject::Session(session) => vec!["v1", "conversations", session, "events"],
        };
        url.path_segments_mut().expect("the base URL has a path").extend(path);
        url.set_query((!query.is_empty()).then_some(query));
        url
    }
}

/// One producer: its client, and the thread its requests run on. Clones share
/// them; the thread ends with the last.
#[derive(Clone)]
pub struct Endpoint(Arc<Shared>);

struct Shared {
    client: Arc<ReqwestHttpClient>,
    runtime: Handle,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Shared {
    // Joins the endpoint's thread, so the last clone mustn't drop on it: tasks
    // there hold the client, never an Endpoint.
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Every endpoint in use, so each has one client and one thread however
/// many watches and posts share it, as each Cleat route has one Connection.
static SHARED: Mutex<Option<HashMap<Route, Weak<Shared>>>> = Mutex::new(None);

impl Endpoint {
    /// The endpoint at `route`, shared with everything else using it.
    pub fn shared(route: &Route) -> io::Result<Endpoint> {
        let mut shared = SHARED.lock().unwrap();
        let shared = shared.get_or_insert_default();
        shared.retain(|_, endpoint| endpoint.strong_count() > 0);
        if let Some(endpoint) = shared.get(route).and_then(Weak::upgrade) {
            return Ok(Endpoint(endpoint));
        }
        let endpoint = Endpoint::open(route)?;
        shared.insert(route.clone(), Arc::downgrade(&endpoint.0));
        Ok(endpoint)
    }

    /// An endpoint of its own, shared with nothing else. Nothing is reached
    /// before the first request.
    pub fn open(route: &Route) -> io::Result<Endpoint> {
        let client = match route {
            Route::Local(path) => ReqwestHttpClient::local(path).map_err(io::Error::other)?,
            Route::Publication { tender, publication } => {
                let tender = Tender::at(tender).map_err(io::Error::other)?;
                ReqwestHttpClient::over(Arc::new(tender.publication(publication.clone())))
            }
        };
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let handle = runtime.handle().clone();
        let (stop, stopped) = oneshot::channel::<()>();
        let thread = thread::Builder::new().name("fearnought-client".into()).spawn(move || {
            let _ = runtime.block_on(stopped);
            // Not a plain drop, which would wait on a stream that never ends.
            runtime.shutdown_background();
        })?;
        Ok(Endpoint(Arc::new(Shared { client: Arc::new(client), runtime: handle, stop: Some(stop), thread: Some(thread) })))
    }

    /// Follows `subject` from its newest page; `wake` is called whenever
    /// updates wait in the watch.
    pub fn watch(&self, subject: impl Into<Subject>, wake: Wake) -> Watch {
        self.watch_from(subject.into(), None, wake)
    }

    /// Follows `subject` from just after the event `after`, or from a snapshot
    /// if the producer no longer keeps what follows it.
    pub fn watch_after(&self, subject: impl Into<Subject>, after: u64, wake: Wake) -> Watch {
        self.watch_from(subject.into(), Some(after), wake)
    }

    fn watch_from(&self, subject: Subject, after: Option<u64>, wake: Wake) -> Watch {
        let (sender, updates) = mpsc::channel();
        let sink = Sink { sender, woken: Arc::new(AtomicBool::new(false)), wake, pending: Arc::default(), taken: Arc::default() };
        let (stop, stopped) = oneshot::channel();
        let again = Arc::new(Again::default());
        let follow = follow(self.0.client.clone(), subject.clone(), after, sink.clone(), again.clone());
        self.0.runtime.spawn(async move {
            tokio::select! {
                _ = stopped => {}
                _ = follow => {}
            }
        });
        Watch { endpoint: self.clone(), subject, updates, sink, again, _stop: stop }
    }

    /// Whether both share one client and thread.
    pub fn same(&self, other: &Endpoint) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// POSTs `body` (JSON) to `path`, answered in the background.
    pub fn post(&self, path: &str, body: Vec<u8>) -> Post {
        let mut url = base();
        url.set_path(path);
        self.post_to(url, body)
    }

    /// Asks the producer to stop one of `thread`'s Agent Tasks; the post
    /// settles as the producer answers.
    pub fn stop_task(&self, thread: &str, task: &str) -> Post {
        self.post_at(&["threads", thread, "tasks", task, "stop"], b"{}".to_vec())
    }

    /// Asks the producer to stop `thread`'s turn; the reply says whether one
    /// was running (`{"stopped": bool}`).
    pub fn stop(&self, thread: &str) -> Post {
        self.post_at(&["threads", thread, "stop"], b"{}".to_vec())
    }

    /// Sends `text` to `thread` as the user message `id`. No `mode` leaves
    /// what a running turn makes of it to the producer.
    pub fn prompt(&self, thread: &str, id: &str, text: &str, mode: Option<&str>) -> Post {
        let mut input = json!({"messages": [{"id": id, "role": "user", "content": text}]});
        if let Some(mode) = mode {
            input["mode"] = Value::from(mode);
        }
        self.run(thread, input.to_string().into_bytes())
    }

    /// Answers one of the interrupts `thread` waits on.
    pub fn answer(&self, thread: &str, entry: &ResumeEntry) -> Post {
        self.run(thread, json!({"resume": [entry]}).to_string().into_bytes())
    }

    /// Gives `thread` a run's input, as JSON.
    pub fn run(&self, thread: &str, input: Vec<u8>) -> Post {
        self.post_at(&["threads", thread, "run"], input)
    }

    /// Takes back the queued prompt `message`; the reply says whether it was
    /// still queued (`{"withdrawn": bool}`).
    pub fn withdraw(&self, thread: &str, message: &str) -> Post {
        self.post_at(&["threads", thread, "withdraw"], json!({"messageId": message}).to_string().into_bytes())
    }

    fn post_at(&self, path: &[&str], body: Vec<u8>) -> Post {
        // A URL drops a `.` or `..` segment rather than encoding it.
        if let Some(id) = path.iter().find(|id| matches!(**id, "" | "." | "..")) {
            let settled = Settled { status: PostStatus::Failed(format!("{id:?} can't name a thread or task in a path")), reply: None };
            return Post { _endpoint: self.clone(), settled: Arc::new((Mutex::new(settled), Condvar::new())) };
        }
        let mut url = base();
        url.path_segments_mut().expect("the base URL has a path").extend(path);
        self.post_to(url, body)
    }

    /// The producer's threads, in the order they appeared. Blocks until it
    /// answers, as [`Endpoint::page`] does.
    pub fn threads(&self) -> Result<Vec<Thread>, String> {
        let mut url = base();
        url.set_path("/threads");
        self.blocking(|client| async move { decoded(&client, url).await.map_err(|refused| refused.why) })
    }

    /// Up to `limit` completed items of `subject` before `before`, or its
    /// newest, from the start of their turn. A page of the newest goes up to
    /// the last event, so an open item comes with its content so far. A session's
    /// newest can be asked for only once it has ended.
    pub fn page(&self, subject: impl Into<Subject>, before: Option<u64>, limit: u32) -> Result<Page, String> {
        let subject = subject.into();
        if before.is_none() && subject.is_session() {
            return self.ended(subject, limit);
        }
        // The largest `seq` JSON's numbers carry whole.
        let url = subject.url(&format!("before={}&limit={limit}", before.unwrap_or((1 << 53) - 1)));
        self.blocking(|client| async move { page(&client, url).await.map_err(|refused| refused.why) })
    }

    /// Runs `ask` on the endpoint's thread and waits for it here.
    fn blocking<T, F>(&self, ask: impl FnOnce(Arc<ReqwestHttpClient>) -> F) -> Result<T, String>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let (answer, answered) = mpsc::channel();
        let asking = ask(self.0.client.clone());
        self.0.runtime.spawn(async move {
            let _ = answer.send(asking.await);
        });
        answered.recv().map_err(|_| "the endpoint's thread ended".to_owned())?
    }

    fn post_to(&self, url: Url, body: Vec<u8>) -> Post {
        let settled = Arc::new((Mutex::new(Settled { status: PostStatus::Sending, reply: None }), Condvar::new()));
        let settling = settled.clone();
        let client = self.0.client.clone();
        self.0.runtime.spawn(async move {
            let outcome = post(&client, url, body).await;
            *settling.0.lock().unwrap() = match outcome {
                Ok(reply) => Settled { status: PostStatus::Accepted, reply: Some(reply) },
                Err(why) => Settled { status: PostStatus::Failed(why), reply: None },
            };
            settling.1.notify_all();
        });
        Post { _endpoint: self.clone(), settled }
    }
}

/// An entry of the producer's `GET /threads`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Set on a subagent's thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Parent>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PostStatus {
    Sending,
    Accepted,
    /// Why: the producer's error body, or the transport's.
    Failed(String),
}

/// A post in flight or settled; it keeps its endpoint open until dropped.
pub struct Post {
    _endpoint: Endpoint,
    settled: Arc<(Mutex<Settled>, Condvar)>,
}

/// One lock, so an accepted status is never read without its reply.
struct Settled {
    status: PostStatus,
    reply: Option<Vec<u8>>,
}

impl Post {
    pub fn status(&self) -> PostStatus {
        self.settled.0.lock().unwrap().status.clone()
    }

    /// The body the producer answered an accepted post with, as it came.
    pub fn reply(&self) -> Option<Vec<u8>> {
        self.settled.0.lock().unwrap().reply.clone()
    }

    /// Blocks until the producer answers: its reply's body, or why it failed.
    pub fn wait(self) -> Result<Vec<u8>, String> {
        let (settled, changed) = &*self.settled;
        let settled = changed.wait_while(settled.lock().unwrap(), |settled| settled.status == PostStatus::Sending).unwrap();
        match &settled.status {
            PostStatus::Failed(why) => Err(why.clone()),
            _ => Ok(settled.reply.clone().unwrap_or_default()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    /// The stream (re)started. With a snapshot, what was read before is
    /// superseded: the events that follow restate the thread.
    Hello(Hello),
    Event(Event),
    /// The answer to [`Watch::older`].
    Page(Result<Page, String>),
    Connection(Connection),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Connection {
    Open,
    /// Dropped or refused for now; the watch connects again by itself.
    Retrying {
        attempt: u32,
        why: String,
    },
    /// Refused for good, as for a thread the producer never had.
    Failed(String),
    /// The session has ended and all that was kept of it has come. With
    /// `cut_short`, its end wasn't kept.
    Finished {
        cut_short: bool,
    },
}

/// A conversation's watch stream. Dropping it ends the stream.
pub struct Watch {
    endpoint: Endpoint,
    subject: Subject,
    updates: mpsc::Receiver<Update>,
    sink: Sink,
    again: Arc<Again>,
    _stop: oneshot::Sender<()>,
}

impl Watch {
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// What came since the last look; anything after wakes the host again.
    pub fn take(&self) -> impl Iterator<Item = Update> + '_ {
        self.sink.woken.store(false, Ordering::Release);
        self.updates.try_iter().inspect(|update| self.took(update))
    }

    /// The next update, waited for until `deadline`, if there is one.
    pub fn next(&self, deadline: Option<Instant>) -> Option<Update> {
        let update = match deadline {
            Some(deadline) => self.updates.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok(),
            None => self.updates.recv().ok(),
        }?;
        self.took(&update);
        Some(update)
    }

    fn took(&self, update: &Update) {
        if matches!(update, Update::Event(_)) && self.sink.pending.fetch_sub(1, Ordering::AcqRel) == MOST_PENDING / 2 + 1 {
            self.sink.taken.notify_one();
        }
    }

    /// Asks, after `delay`, for up to `limit` completed items before `seq`;
    /// the answer comes as an [`Update::Page`].
    pub fn older(&self, before: u64, limit: u32, delay: Duration) {
        let (client, sink, again) = (self.endpoint.0.client.clone(), self.sink.clone(), self.again.clone());
        let url = self.subject.url(&format!("before={before}&limit={limit}"));
        self.endpoint.0.runtime.spawn(async move {
            sleep(delay).await;
            let page = page(&client, url).await;
            if page.as_ref().is_err_and(|refused| refused.code.as_deref() == Some(RENUMBERED)) {
                again.ask();
            }
            sink.send(Update::Page(page.map_err(|refused| refused.why)));
        });
    }
}

/// A Fearnought crew's events are numbered otherwise once it has ended, so what
/// was read while it ran has no older pages.
const RENUMBERED: &str = "renumbered";

/// Whether a watch is to start over from a snapshot once its stream has ended.
#[derive(Default)]
struct Again {
    asked: AtomicBool,
    changed: Notify,
}

impl Again {
    fn ask(&self) {
        self.asked.store(true, Ordering::Release);
        self.changed.notify_one();
    }

    async fn asked(&self) {
        while !self.asked.load(Ordering::Acquire) {
            self.changed.notified().await;
        }
    }
}

#[derive(Clone)]
struct Sink {
    sender: mpsc::Sender<Update>,
    /// A wake is on its way and the host hasn't looked since: a snapshot of
    /// thousands of events wakes it once.
    woken: Arc<AtomicBool>,
    wake: Wake,
    /// Events sent and not yet taken.
    pending: Arc<AtomicUsize>,
    /// Signalled as the host takes `pending` down to half of [`MOST_PENDING`].
    taken: Arc<Notify>,
}

impl Sink {
    fn send(&self, update: Update) {
        if matches!(update, Update::Event(_)) {
            self.pending.fetch_add(1, Ordering::AcqRel);
        }
        if self.sender.send(update).is_ok() && !self.woken.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }

    fn full(&self) -> bool {
        self.pending.load(Ordering::Acquire) >= MOST_PENDING
    }

    async fn caught_up(&self) {
        while self.pending.load(Ordering::Acquire) > MOST_PENDING / 2 {
            self.taken.notified().await;
        }
    }
}

/// The stream, connected again after each drop: `?after=` the last `seq`
/// read, so nothing repeats unless the producer re-snapshots. Only a session's
/// has an end.
async fn follow(client: Arc<ReqwestHttpClient>, subject: Subject, after: Option<u64>, sink: Sink, again: Arc<Again>) {
    let mut last = after;
    let (mut attempt, mut read) = (0, false);
    loop {
        let mut opened = None;
        let ended = stream(&client, &subject, &mut last, &mut opened, &sink, &again).await;
        read |= opened.is_some();
        let why = match ended {
            Ok(cut_short) if subject.is_session() => {
                sink.send(Update::Connection(Connection::Finished { cut_short }));
                again.asked().await;
                (last, attempt) = (None, 0);
                continue;
            }
            Ok(_) => "the stream ended".to_owned(),
            Err(Refusal::Retry(why)) => why,
            Err(Refusal::Behind) => {
                // What waits still reads in order; the snapshot restates the rest.
                last = None;
                sink.caught_up().await;
                continue;
            }
            // A producer that has started again doesn't have the thread until
            // its feeder declares it.
            Err(Refusal::Missing(why)) if read => why,
            Err(Refusal::Fatal(why) | Refusal::Missing(why)) => {
                sink.send(Update::Connection(Connection::Failed(why)));
                return;
            }
        };
        // A stream that stayed up a while was no failed attempt.
        if opened.is_some_and(|at: Instant| at.elapsed() >= RETRY_MOST) {
            attempt = 0;
        }
        attempt += 1;
        sink.send(Update::Connection(Connection::Retrying { attempt, why }));
        sleep(retry_after(attempt)).await;
    }
}

enum Refusal {
    Retry(String),
    Fatal(String),
    /// The producer doesn't have the thread.
    Missing(String),
    /// The host has more than [`MOST_PENDING`] events to take.
    Behind,
}

/// Ends with whether the last of it says that its end wasn't kept.
async fn stream(
    client: &ReqwestHttpClient,
    subject: &Subject,
    last: &mut Option<u64>,
    opened: &mut Option<Instant>,
    sink: &Sink,
    again: &Again,
) -> Result<bool, Refusal> {
    let query = last.map(|seq| format!("after={seq}")).unwrap_or_default();
    let mut request = Request::new(Method::GET, subject.url(&query));
    let accept = format!("{}, {};q=0.5", Encoding::Cbor.sequence_type(), Encoding::Json.sequence_type());
    request.headers_mut().insert(ACCEPT, accept.parse().unwrap());
    let label = http_channel_label("GET", request.url().as_str());
    let response = match client.execute_streaming(request, &label).await {
        Ok(response) => response,
        Err(error) => return Err(Refusal::Retry(error)),
    };
    let status = response.status();
    let encoding = response.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).and_then(Encoding::of_sequence);
    let mut body = response.into_body();
    if !status.is_success() {
        let mut bytes = vec![];
        while let Some(chunk) = body.chunk().await.ok().flatten().filter(|_| bytes.len() < MOST_REASON) {
            bytes.extend_from_slice(&chunk);
        }
        let Refused { code, why } = Refused::new(status, &bytes);
        if subject.is_session() {
            return Err(if session::may_pass(status, code.as_deref()) { Refusal::Retry(why) } else { Refusal::Fatal(why) });
        }
        if status.as_u16() == 404 {
            return Err(Refusal::Missing(why));
        }
        // A producer that is starting or overloaded may answer later; one
        // that refuses the request won't.
        let fatal = status.is_client_error() && status.as_u16() != 408 && status.as_u16() != 429;
        return Err(if fatal { Refusal::Fatal(why) } else { Refusal::Retry(why) });
    }
    let mut items = Items::new(encoding.unwrap_or(Encoding::Json));
    // In a stream that resumes, an event at or before `last` is a repeat; a
    // snapshot restates open items at their own, earlier `seq`.
    let mut resumed = None;
    let mut cut_short = false;
    while let Some(chunk) = body.chunk().await.map_err(Refusal::Retry)? {
        items.push(&chunk);
        while let Some(value) = items.take::<Value>().map_err(Refusal::Retry)? {
            // A stream starts with a hello, and one that doesn't won't on a
            // retry either. Past it, an event this version can't read is
            // skipped, as in a file.
            let event = match serde_json::from_value::<Event>(value) {
                Ok(event) => event,
                Err(error) if resumed.is_none() => return Err(Refusal::Fatal(format!("no hello this version reads: {error}"))),
                Err(_) => continue,
            };
            match event {
                Event::Hello(hello) => {
                    resumed = Some(hello.snapshot.is_none() && last.is_some());
                    *opened = Some(Instant::now());
                    if hello.snapshot.is_some() {
                        again.asked.store(false, Ordering::Release);
                    }
                    sink.send(Update::Hello(hello));
                    sink.send(Update::Connection(Connection::Open));
                }
                event if resumed.is_none() => return Err(Refusal::Fatal(format!("{} before the hello", type_of(&event)))),
                event => {
                    cut_short = session::not_closed(&event);
                    let seq = event.seq();
                    if resumed == Some(true) && seq > 0 && last.is_some_and(|last| seq <= last) {
                        continue;
                    }
                    if seq > 0 {
                        *last = Some(last.map_or(seq, |last| last.max(seq)));
                    }
                    if sink.full() && timeout(HOST_AWAY, sink.caught_up()).await.is_err() {
                        return Err(Refusal::Behind);
                    }
                    sink.send(Update::Event(event));
                }
            }
        }
    }
    if items.is_empty() {
        Ok(cut_short)
    } else {
        Err(Refusal::Retry("the stream ended mid-event".into()))
    }
}

fn type_of(event: &Event) -> String {
    serde_json::to_value(event).ok().and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_owned)).unwrap_or_default()
}

async fn page(client: &ReqwestHttpClient, url: Url) -> Result<Page, Refused> {
    decoded(client, url).await
}

/// The most read of an error body.
const MOST_REASON: usize = 64 * 1024;

/// Why a producer gave nothing, for the person asking.
struct Refused {
    /// flotillad's name for it.
    code: Option<String>,
    why: String,
}

impl From<String> for Refused {
    fn from(why: String) -> Refused {
        Refused { code: None, why }
    }
}

impl Refused {
    /// flotillad's errors are `{code, message}`, in either encoding; any other
    /// body is given as it came.
    fn new(status: StatusCode, body: &[u8]) -> Refused {
        #[derive(Deserialize)]
        struct Said {
            code: String,
            message: String,
        }
        let said = serde_json::from_slice::<Said>(body).ok().or_else(|| flotilla_cbor::from_slice(body, &LIMITS).ok());
        match said {
            Some(Said { code, message }) => Refused { code: Some(code), why: message },
            None => failure(status, body).into(),
        }
    }
}

/// GETs `url` and reads its CBOR or JSON body.
async fn decoded<T: DeserializeOwned>(client: &ReqwestHttpClient, url: Url) -> Result<T, Refused> {
    let body = get(client, url, "application/cbor, application/json;q=0.5").await.map_err(|(_, refused)| refused)?;
    if body.cbor {
        flotilla_cbor::from_slice(&body.bytes, &LIMITS).map_err(|error| error.to_string().into())
    } else {
        serde_json::from_slice(&body.bytes).map_err(|error| error.to_string().into())
    }
}

/// GETs `url`; a failure says whether the producer refused it (Some
/// status) or it never got an answer.
async fn get(client: &ReqwestHttpClient, url: Url, accept: &'static str) -> Result<Body, (Option<StatusCode>, Refused)> {
    let mut request = Request::new(Method::GET, url);
    request.headers_mut().insert(ACCEPT, accept.parse().unwrap());
    *request.timeout_mut() = Some(REQUEST_TIMEOUT);
    let label = http_channel_label("GET", request.url().as_str());
    let response = match client.execute(request, &label).await {
        Ok(response) => response,
        Err(error) => return Err((None, error.into())),
    };
    if !response.status().is_success() {
        return Err((Some(response.status()), Refused::new(response.status(), response.body())));
    }
    let cbor = response.headers().get(CONTENT_TYPE).is_some_and(|v| v.as_bytes().starts_with(b"application/cbor"));
    Ok(Body { cbor, bytes: response.into_body().to_vec() })
}

struct Body {
    cbor: bool,
    bytes: Vec<u8>,
}

async fn post(client: &ReqwestHttpClient, url: Url, body: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut request = Request::new(Method::POST, url);
    request.headers_mut().insert(CONTENT_TYPE, "application/json".parse().unwrap());
    *request.timeout_mut() = Some(REQUEST_TIMEOUT);
    *request.body_mut() = Some(body.into());
    let label = http_channel_label("POST", request.url().as_str());
    let response = match client.execute(request, &label).await {
        Ok(response) => response,
        Err(error) => return Err(error),
    };
    if response.status().is_success() {
        Ok(response.into_body().to_vec())
    } else {
        Err(failure(response.status(), response.body()))
    }
}

/// The producer's error body says why; a bare status if it sent none.
fn failure(status: StatusCode, body: &[u8]) -> String {
    if body.is_empty() {
        status.to_string()
    } else {
        String::from_utf8_lossy(body).into_owned()
    }
}

/// The client reaches its endpoint whatever the host; the URL carries only
/// the path and query.
fn base() -> Url {
    Url::parse("http://agent/").unwrap()
}

/// A path the producer named, such as a root's `search`, on its own
/// endpoint: an absolute URL or a `//host` reference that would leave it is
/// refused.
fn on_endpoint(reference: &str) -> Result<Url, String> {
    let url = base().join(reference).map_err(|error| error.to_string())?;
    if url.origin() != base().origin() {
        return Err(format!("{reference:?} is not on the producer's endpoint"));
    }
    Ok(url)
}
