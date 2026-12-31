//! A feeder's crew is given each message once, whatever becomes of the answers to its turns (#5561):
//! the real Fearnought server and its test feeder, behind a proxy at the server's socket that loses
//! answers as a broken connection or a feeder slower than the server's wait does.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use flotilla_daemon_testkit::daemon::TestDaemon;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::Notify,
    task::JoinHandle,
};

use crate::{
    fearnought::{ask, steer, stop_feeder, Aboard, Fed},
    host_direct_kind,
    message_delivery::say,
    moved_crews::tell,
    text,
};

/// What becomes of a run posted to the server.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fate {
    Answered,
    /// The server gets it, and the connection breaks before its answer.
    AnswerLost,
    /// The server gets it, and gives up waiting for its feeder.
    TooLate,
    /// The connection breaks before the server gets it.
    NeverSent,
    /// It is refused, and the server does not get it.
    Refused,
}

struct Settings {
    fate: Fate,
    /// Whether the server is one from before repeats were recognised.
    older: bool,
    /// The runs posted, as (id, content).
    posted: Vec<(String, String)>,
    /// How many pages of the thread were read.
    pages: usize,
}

/// Stands at a server's socket, and passes on what comes there.
struct Proxy {
    socket: PathBuf,
    settings: Arc<Mutex<Settings>>,
    /// Wakes as a run is posted.
    runs: Arc<Notify>,
    serving: JoinHandle<()>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.serving.abort();
        let _ = std::fs::rename(behind(&self.socket), &self.socket);
    }
}

fn behind(socket: &Path) -> PathBuf {
    PathBuf::from(format!("{}-behind", socket.display()))
}

impl Proxy {
    fn new(socket: &Path, fate: Fate, older: bool) -> Self {
        std::fs::rename(socket, behind(socket)).expect("the server's socket moves");
        let listener = UnixListener::bind(socket).expect("the proxy listens");
        let settings = Arc::new(Mutex::new(Settings { fate, older, posted: Vec::new(), pages: 0 }));
        let runs = Arc::<Notify>::default();
        let (server, shared, posted) = (behind(socket), Arc::clone(&settings), Arc::clone(&runs));
        let serving = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (server, shared, posted) = (server.clone(), Arc::clone(&shared), Arc::clone(&posted));
                tokio::spawn(async move { pass(stream, &server, &shared, &posted).await });
            }
        });
        Self { socket: socket.to_owned(), settings, runs, serving }
    }

    fn set(&self, fate: Fate) {
        self.settings.lock().expect("settings").fate = fate;
    }

    fn posted(&self) -> Vec<(String, String)> {
        self.settings.lock().expect("settings").posted.clone()
    }

    fn pages(&self) -> usize {
        self.settings.lock().expect("settings").pages
    }

    /// Waits, on the paused clock that its retries wait on too, until `count` runs were posted.
    async fn posted_times(&self, count: usize) {
        while self.posted().len() < count {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// Waits until a run with `body` was posted. No time passes while a run is under
    /// way, so this waits for the post and no longer.
    async fn posted_with(&self, body: &str) {
        while !self.posted().iter().any(|(_, content)| content.contains(body)) {
            self.runs.notified().await;
        }
    }
}

async fn pass(stream: UnixStream, server: &Path, settings: &Mutex<Settings>, posted: &Notify) -> Option<()> {
    let mut stream = BufReader::new(stream);
    let (mut head, mut length) = (String::new(), 0);
    loop {
        let start = head.len();
        if stream.read_line(&mut head).await.ok()? == 0 {
            return None;
        }
        let line = head[start..].trim().to_ascii_lowercase();
        if let Some(said) = line.strip_prefix("content-length:") {
            length = said.trim().parse().ok()?;
        }
        if line.is_empty() {
            break;
        }
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.ok()?;
    let run = head.starts_with("POST") && head.lines().next()?.contains("/run ");
    let (fate, older) = {
        let mut settings = settings.lock().expect("settings");
        if run {
            let input: serde_json::Value = serde_json::from_slice(&body).ok()?;
            let message = &input["messages"][0];
            settings.posted.push((text_of(&message["id"]), text_of(&message["content"])));
            posted.notify_one();
        }
        settings.pages += usize::from(head.contains("/events?before="));
        (if run { settings.fate } else { Fate::Answered }, settings.older)
    };
    if fate == Fate::NeverSent {
        return None;
    }
    if fate == Fate::Refused {
        return answer(&mut stream, "409 Conflict", r#"{"error":"not now"}"#).await;
    }
    // The server is another process: the runtime waits on it as its own work.
    let busy = (fate != Fate::Answered).then(rigging_process::busy::busy);
    let mut server = UnixStream::connect(server).await.ok()?;
    let head = head.replacen("\r\n", "\r\nConnection: close\r\n", 1);
    // An older server answers this route as any it does not know.
    let head = if older { head.replacen("/given ", "/unknown ", 1) } else { head };
    server.write_all(&[head.as_bytes(), &body].concat()).await.ok()?;
    if fate == Fate::Answered {
        tokio::io::copy_bidirectional(&mut stream, &mut server).await.ok()?;
        return Some(());
    }
    // Its answer says the server has it.
    server.read_to_end(&mut Vec::new()).await.ok()?;
    drop(busy);
    if fate == Fate::TooLate {
        return answer(&mut stream, "504 Gateway Timeout", r#"{"error":"the feeder didn't answer"}"#).await;
    }
    Some(())
}

async fn answer(stream: &mut BufReader<UnixStream>, status: &str, body: &str) -> Option<()> {
    let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    stream.write_all(format!("{head}{body}").as_bytes()).await.ok()
}

fn text_of(value: &serde_json::Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// The user messages the thread at `socket` shows.
pub(crate) async fn prompts(socket: &Path, thread: &str) -> Vec<String> {
    let page = ask(socket, reqwest::Method::GET, &format!("/threads/{thread}/events?before={}&limit=500", u64::MAX), None).await;
    let events = page["events"].as_array().expect("events");
    let users = events.iter().filter(|event| event["type"] == "TextMessageStart" && event["role"] == "user");
    let said = |id: &serde_json::Value| {
        let deltas = events.iter().filter(move |event| event["type"] == "TextMessageContent" && event["messageId"] == *id);
        deltas.map(|event| text_of(&event["delta"])).collect::<String>()
    };
    users.map(|start| said(&start["messageId"])).collect()
}

/// Asserts that the agent was given each of `bodies` once.
async fn given_once(socket: &Path, thread: &str, bodies: &[&str], case: &str) {
    let prompts = prompts(socket, thread).await;
    for body in bodies {
        let times: usize = prompts.iter().map(|prompt| prompt.matches(body).count()).sum();
        assert_eq!(times, 1, "{case}: {body:?} in {prompts:#?}");
    }
}

/// Waits until message `name` is received; the launch that received it.
async fn received(daemon: &TestDaemon, name: &str) -> String {
    let row = daemon
        .wait_row("the message received", "message", "", |row| {
            text(row, "resource.name").ends_with(&format!("/message:{name}")) && text(row, "state") == "Settled"
        })
        .await;
    text(&row, "receiver_id").to_owned()
}

async fn fed(name: &str) -> (TestDaemon, Fed) {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let fed = Fed::start(&daemon, name, &kind).await;
    (daemon, fed)
}

// Behaviour (#5561): a message whose turn was not answered for, its answer lost or its feeder slower
// than the server's wait, is given to the agent once and received; so is one sent before the turn is
// offered again, and it holds where flotillad ends in between.
#[tokio::test(start_paused = true)]
async fn a_turn_not_answered_for_is_given_once() {
    for (fate, restarts) in [(Fate::AnswerLost, false), (Fate::TooLate, false), (Fate::AnswerLost, true)] {
        let case = format!("{fate:?}, restarts: {restarts}");
        let (mut daemon, fed) = fed("unanswered").await;
        let proxy = Proxy::new(&fed.socket, fate, false);
        tell(&daemon, &fed.convoy, "first", "The first message.").await;
        proxy.posted_with("The first message.").await;
        tell(&daemon, &fed.convoy, "second", "The second message.").await;
        if restarts {
            // The real server keeps its socket among the daemon's files, which a crash's copy leaves out.
            let stopped = daemon.stop().await;
            proxy.set(Fate::Answered);
            daemon = stopped.start().await;
        }
        proxy.set(Fate::Answered);
        for name in ["first", "second"] {
            assert_eq!(received(&daemon, name).await, fed.session, "{case}: {name}");
        }
        given_once(&fed.socket, &fed.thread, &["The first message.", "The second message."], &case).await;
    }
}

// Behaviour (#5921): so is each message of a turn of two, though one was replaced before a daemon started
// since looks for the turn.
#[tokio::test(start_paused = true)]
async fn a_turn_not_answered_for_is_given_once_though_one_of_its_messages_was_replaced() {
    let (daemon, fed) = fed("replaced").await;
    let proxy = Proxy::new(&fed.socket, Fate::Refused, false);
    say(&daemon, &fed.convoy, "kept", None).await;
    say(&daemon, &fed.convoy, "old", None).await;
    proxy.posted_with("<old>").await;
    proxy.set(Fate::AnswerLost);
    let refused = proxy.posted().len();
    proxy.posted_times(refused + 1).await;
    let given = proxy.posted().pop().expect("a run").1;
    assert!(given.contains("<kept>") && given.contains("<old>"), "one turn has both: {given}");
    say(&daemon, &fed.convoy, "new", Some("old")).await;
    let stopped = daemon.stop().await;
    proxy.set(Fate::Answered);
    let daemon = stopped.start().await;
    received(&daemon, "kept").await;
    received(&daemon, "new").await;
    given_once(&fed.socket, &fed.thread, &["<kept>", "<old>", "<new>"], "replaced").await;
}

// Behaviour (#5561): so is one queued behind the turn its agent is in, which the thread does not show
// yet: it is received only once the agent takes it up, by a daemon started since too.
#[tokio::test(start_paused = true)]
async fn a_queued_turn_not_answered_for_is_given_once() {
    for crashes in [false, true] {
        let mut crew = Aboard::start().await;
        crew.tell("before").await;
        crew.activity("Working").await;
        crew.message("before", "Settled").await;
        let proxy = Proxy::new(&crew.socket, Fate::AnswerLost, false);
        crew.tell("queued").await;
        proxy.posted_with("This is queued.").await;
        if crashes {
            let crashed = crew.daemon.crash().await;
            proxy.set(Fate::Answered);
            crew.daemon = crashed.start().await;
        }
        proxy.set(Fate::Answered);
        for _ in 0..200 {
            assert_eq!(text(&crew.message("queued", "Pending").await, "receiver_id"), "", "crashes: {crashes}: it is still queued");
        }
        steer(&crew.socket, &crew.thread, "done").await;
        crew.received_once("queued").await;
    }
}

// Behaviour (#5561): a feeder that ends with a turn not answered for is launched again to continue its
// thread, which shows the turn: the next launch is not given it.
#[tokio::test(start_paused = true)]
async fn a_turn_an_ended_launch_did_not_answer_for_is_not_given_to_the_next() {
    let (daemon, fed) = fed("relaunched").await;
    let proxy = Proxy::new(&fed.socket, Fate::AnswerLost, false);
    tell(&daemon, &fed.convoy, "first", "The first message.").await;
    proxy.posted_with("The first message.").await;
    stop_feeder(&fed.socket, &fed.feeder).await;
    proxy.set(Fate::Answered);
    received(&daemon, "first").await;
    tell(&daemon, &fed.convoy, "second", "The second message.").await;
    received(&daemon, "second").await;
    given_once(&fed.socket, &fed.thread, &["The first message.", "The second message."], "relaunched").await;
}

// Behaviour (#5561): an older server does not recognise a repeat, so a turn it did not answer for is not
// offered again. One the thread shows is received; one it does not show waits, a person is told, and
// messages sent since are given. A server that recognises repeats says it was not given that one.
#[tokio::test(start_paused = true)]
async fn an_older_server_is_not_offered_again_a_turn_it_did_not_answer_for() {
    for (older, fate) in [(true, Fate::AnswerLost), (true, Fate::NeverSent), (false, Fate::NeverSent)] {
        let case = format!("older: {older}, {fate:?}");
        let (daemon, fed) = fed("older").await;
        let proxy = Proxy::new(&fed.socket, fate, older);
        tell(&daemon, &fed.convoy, "first", "The first message.").await;
        proxy.posted_with("The first message.").await;
        proxy.set(Fate::Answered);
        tell(&daemon, &fed.convoy, "second", "The second message.").await;
        received(&daemon, "second").await;
        let waits = older && fate == Fate::NeverSent;
        let offers = |body: &str| proxy.posted().iter().filter(|(_, content)| content.contains(body)).count();
        if waits {
            tokio::time::sleep(Duration::from_secs(10 * 60)).await;
            assert_eq!(offers("The first message."), 1, "{case}");
            given_once(&fed.socket, &fed.thread, &["The second message."], &case).await;
            let told = crate::person_push::person_inbox(&daemon).await;
            assert_eq!(told.iter().filter(|item| item.body.contains("older")).count(), 1, "{case}: {told:?}");
        } else {
            received(&daemon, "first").await;
            // Tried again as the same turn, without the message sent since.
            let tries = proxy.posted().into_iter().filter(|(_, content)| content.contains("The first message."));
            let mut tries: Vec<_> = tries.collect();
            tries.dedup();
            assert_eq!(tries.len(), 1, "{case}: {tries:?}");
            given_once(&fed.socket, &fed.thread, &["The first message.", "The second message."], &case).await;
        }
    }
}

// Behaviour (#5561): a thread may be long, so a retry does not read it again: not while its server lists
// the turn as given, and, for what an earlier daemon may have given, once and no more.
#[tokio::test(start_paused = true)]
async fn a_retry_does_not_read_the_thread_again() {
    let (daemon, crew) = fed("listed").await;
    steer(&crew.socket, &crew.thread, "hang").await;
    let proxy = Proxy::new(&crew.socket, Fate::AnswerLost, false);
    // Well after the launch: one sent about then may have been given to an earlier one.
    tokio::time::sleep(Duration::from_secs(120)).await;
    tell(&daemon, &crew.convoy, "queued", "Queued behind a run that does not end.").await;
    proxy.posted_times(4).await;
    assert_eq!(proxy.pages(), 0, "its server lists it");

    let (daemon, fed) = fed("refused").await;
    let proxy = Proxy::new(&fed.socket, Fate::Refused, false);
    tokio::time::sleep(Duration::from_secs(120)).await;
    tell(&daemon, &fed.convoy, "first", "The first message.").await;
    proxy.posted_times(2).await;
    let stopped = daemon.stop().await;
    let (posted, pages) = (proxy.posted().len(), proxy.pages());
    assert_eq!(pages, 0, "this daemon knows it gave none");
    let daemon = stopped.start().await;
    proxy.posted_times(posted + 1).await;
    let looked = proxy.pages();
    assert!(looked > 0, "an earlier daemon may have given it");
    proxy.posted_times(posted + 4).await;
    assert_eq!(proxy.pages(), looked);
    proxy.set(Fate::Answered);
    received(&daemon, "first").await;
    given_once(&fed.socket, &fed.thread, &["The first message."], "refused").await;
}
