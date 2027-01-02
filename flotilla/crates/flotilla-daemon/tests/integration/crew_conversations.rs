//! A crew's conversation as a browser reads it: `GET /v1/conversations/{session}/events` on the
//! main socket, decoded as Fearnought's clients decode theirs. Each crew's transcript is grown as
//! its Claude Code would grow it.

use std::{path::PathBuf, sync::Arc, time::Duration};

use conversation_events::{Event, Page, Snapshot};
use fearnought_client::{Connection, Endpoint, Route, Subject, Update, Watch};
use flotilla_address::{encode, Address, Kind};
use flotilla_daemon_testkit::{
    daemon::{MainSocket, TestDaemon},
    fearnought::binaries,
};
use flotilla_dummy_fleet::catalog::{dispatch, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::AgentHookTerminalRef;
use flotilla_provider_runtime::ChannelLabel;
use http_body_util::BodyExt;
use hyper::StatusCode;
use rigging_http_wire::{Encoding, Items};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::{
    crew_away_from_home::{away, away_shipping_to},
    moved_crews::{Serves, Uplink},
    text,
};

/// A crew whose transcript a test writes.
pub(crate) struct Crew {
    pub(crate) address: Address,
    pub(crate) session: String,
    pub(crate) environment: String,
    pub(crate) transcript: PathBuf,
}

impl Crew {
    /// The crew of `convoy`, homed at `home`, once its session on `host` has written its thread's
    /// transcript.
    pub(crate) async fn of(host: &TestDaemon, home: &str, convoy: &str) -> Self {
        Self::after(host, home, convoy, "").await
    }

    /// As [`Self::of`], of its launch after session `before`.
    async fn after(host: &TestDaemon, home: &str, convoy: &str, before: &str) -> Self {
        let session = host
            .wait_row("the crew's session identified", "agent_session", "", |row| {
                text(row, "convoy") == convoy && !text(row, "thread_id").is_empty() && text(row, "resource.name") != before
            })
            .await;
        let name = format!("{}.jsonl", text(&session, "thread_id"));
        let (environment, transcript) = loop {
            match host.vendor().find(&name) {
                Some(found) => break found,
                None => tokio::time::sleep(Duration::from_secs(1)).await,
            }
        };
        let session = text(&session, "resource.name").to_owned();
        Self { address: address(home, convoy, text_role(convoy, host).await.as_str(), &session), session, environment, transcript }
    }

    pub(crate) fn writes(&self, host: &TestDaemon, lines: &[Value]) {
        let lines: String = lines.iter().map(|line| format!("{line}\n")).collect();
        assert!(host.vendor().append(&self.environment, &self.transcript, &lines), "{} is held", self.environment);
    }

    /// The harness home goes, with the transcript, as with a lost vessel's disk.
    async fn loses_its_files(&self, host: &TestDaemon) {
        let home = self.transcript.ancestors().find(|path| path.ends_with("projects")).and_then(|projects| projects.parent());
        let home = home.expect("a harness home").to_str().expect("a path");
        let runner = host.vendor().runner(&self.environment).expect("the crew's vessel");
        let removed = runner.run("rm", &["-rf", home], std::path::Path::new("/"), &ChannelLabel::Default).await;
        removed.expect("the home is removed");
    }

    /// Its session has ended. It may have retired since, which leaves only its log to say so.
    async fn ended(&self, at: &TestDaemon) {
        at.wait_logged("agent_session", &self.session, "Ended").await;
    }
}

async fn text_role(convoy: &str, host: &TestDaemon) -> String {
    let session = host.wait_row("the crew's session", "agent_session", "", |row| text(row, "convoy") == convoy).await;
    text(&session, "role").to_owned()
}

pub(crate) fn address(home: &str, convoy: &str, role: &str, session: &str) -> Address {
    flotilla_engine_messages::session_address(home, convoy, role, session).expect("a session's address")
}

/// A turn as Claude Code writes it: a prompt, a call and its result, and an answer.
pub(crate) fn turn(n: usize) -> Vec<Value> {
    let agent = |id: String, stop: &str, block: Value| json!({"type": "assistant", "uuid": format!("u-{id}"), "message": {"id": id, "role": "assistant", "stop_reason": stop, "content": [block]}});
    vec![
        json!({"type": "user", "uuid": format!("prompt-{n}"), "message": {"role": "user", "content": format!("Prompt {n}.")}}),
        agent(
            format!("call-{n}"),
            "tool_use",
            json!({"type": "tool_use", "id": format!("toolu-{n}"), "name": "Bash", "input": {"command": "ls"}}),
        ),
        json!({"type": "user", "uuid": format!("result-{n}"), "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("toolu-{n}"), "content": "a file"}]}}),
        agent(format!("answer-{n}"), "end_turn", json!({"type": "text", "text": format!("Answer {n}.")})),
    ]
}

/// A daemon's main socket.
pub(crate) struct Door {
    socket: PathBuf,
    /// Tender carries what is read here in its own real time: the runtime waits on it as its own work.
    pub(crate) relays: bool,
    _serving: MainSocket,
    _directory: tempfile::TempDir,
}

impl Door {
    pub(crate) fn of(daemon: &TestDaemon) -> Self {
        let directory = tempfile::Builder::new().prefix("cc-").tempdir_in("/tmp").expect("a socket directory");
        let socket = directory.path().join("main.sock");
        Self { _serving: daemon.serve_socket(&socket), socket, relays: false, _directory: directory }
    }
}

async fn get(door: &Door, accept: &str, session: &str, query: &str) -> hyper::Response<hyper::body::Incoming> {
    let _busy = door.relays.then(rigging_process::busy::busy);
    let stream = tokio::net::UnixStream::connect(&door.socket).await.expect("connect to the main socket");
    let (mut sender, connection) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.expect("handshake");
    tokio::spawn(connection);
    let request = hyper::Request::get(format!("/v1/conversations/{}/events{query}", encode(session)))
        .header(hyper::header::HOST, "flotilla.local")
        .header(hyper::header::ACCEPT, accept)
        .body(http_body_util::Empty::<bytes::Bytes>::new())
        .expect("a request");
    sender.send_request(request).await.expect("a response")
}

/// What `session`'s stream or page is refused with: its status and reason.
pub(crate) async fn refused(door: &Door, session: &str, query: &str) -> (StatusCode, String) {
    let response = get(door, "application/json, application/x-ndjson", session, query).await;
    let status = response.status();
    let body = response.into_body().collect().await.expect("a refusal").to_bytes();
    let body: Value = serde_json::from_slice(&body).expect("a JSON refusal");
    (status, body.to_string())
}

pub(crate) async fn page(door: &Door, crew: &Address, before: u64, limit: u32) -> Page {
    let response = get(door, "application/json", crew.as_str(), &format!("?before={before}&limit={limit}")).await;
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_slice(&response.into_body().collect().await.expect("a page").to_bytes()).expect("a page")
}

pub(crate) struct Viewer {
    body: hyper::body::Incoming,
    items: Items,
    pub(crate) snapshot: Option<Snapshot>,
    relayed: bool,
}

impl Viewer {
    pub(crate) async fn open(door: &Door, crew: &Address, query: &str) -> Self {
        Self::accepting(door, crew, query, "application/cbor-seq").await
    }

    async fn accepting(door: &Door, crew: &Address, query: &str, accept: &str) -> Self {
        let response = get(door, accept, crew.as_str(), query).await;
        let kind = response.headers()[hyper::header::CONTENT_TYPE].to_str().expect("a content type").to_owned();
        assert_eq!((response.status(), kind.as_str()), (StatusCode::OK, accept));
        let items = Items::new(Encoding::of_sequence(&kind).expect("a sequence"));
        let mut viewer = Self { body: response.into_body(), items, snapshot: None, relayed: door.relays };
        let Some(Ok(Event::Hello(hello))) = viewer.next().await else { panic!("a Hello comes first") };
        let can = hello.capabilities.expect("a watch names what can be done");
        assert!(!can.input && !can.withdraw && !can.commands && can.modes.is_empty(), "{can:?}");
        viewer.snapshot = hello.snapshot;
        viewer
    }

    /// The next event; none once the stream closes, and an error where it breaks off.
    pub(crate) async fn next(&mut self) -> Option<Result<Event, String>> {
        loop {
            if let Some(event) = self.items.take::<Event>().expect("an event") {
                return Some(Ok(event));
            }
            let _busy = self.relayed.then(rigging_process::busy::busy);
            match self.body.frame().await? {
                Ok(frame) => self.items.push(&frame.into_data().expect("data")),
                Err(error) => return Some(Err(error.to_string())),
            }
        }
    }

    /// The events up to the end of text message `id`.
    pub(crate) async fn until(&mut self, id: &str) -> Vec<Event> {
        let mut events = Vec::new();
        loop {
            let event = self.next().await.expect("the stream goes on").expect("and does not break off");
            let last = matches!(&event, Event::TextMessageEnd(end) if end.message_id == id);
            events.push(event);
            if last {
                return events;
            }
        }
    }

    /// The events left, and what broke the stream off.
    pub(crate) async fn rest(mut self) -> (Vec<Event>, Option<String>) {
        let mut events = Vec::new();
        while let Some(event) = self.next().await {
            match event {
                Ok(event) => events.push(event),
                Err(error) => return (events, Some(error)),
            }
        }
        (events, None)
    }
}

/// The items of `events` that the test wrote, each by its seq and what it says.
fn items(events: &[Event]) -> Vec<(u64, String)> {
    let item = |event: &Event| match event {
        Event::TextMessageContent(text) if text.delta.starts_with("Prompt ") || text.delta.starts_with("Answer ") => {
            Some(text.delta.clone())
        }
        Event::ToolCallStart(call) => Some(call.tool_call_id.clone()),
        Event::ToolCallResult(result) => Some(format!("{}: {}", result.tool_call_id, result.content)),
        _ => None,
    };
    events.iter().filter_map(|event| Some((event.seq(), item(event)?))).collect()
}

fn said(turns: std::ops::Range<usize>) -> Vec<String> {
    turns.flat_map(|n| [format!("Prompt {n}."), format!("toolu-{n}"), format!("toolu-{n}: a file"), format!("Answer {n}.")]).collect()
}

fn texts(items: &[(u64, String)]) -> Vec<String> {
    items.iter().map(|(_, text)| text.clone()).collect()
}

/// The items `viewer`'s snapshot holds, up to message `last`, after paging back to the start from
/// it, `limit` at a time.
async fn whole(door: &Door, crew: &Crew, viewer: &mut Viewer, last: &str, limit: u32) -> Vec<(u64, String)> {
    let mut all = items(&viewer.until(last).await);
    let snapshot = viewer.snapshot.clone().expect("it starts with a snapshot");
    let (mut oldest, mut earlier) = (snapshot.oldest_seq, snapshot.earlier_items);
    while oldest > 1 {
        assert!(earlier > 0, "items are further back");
        let page = page(door, &crew.address, oldest, limit).await;
        assert!(page.oldest_seq < oldest && page.events.iter().all(|event| (page.oldest_seq..oldest).contains(&event.seq())));
        let mut older = items(&page.events);
        older.append(&mut all);
        all = older;
        (oldest, earlier) = (page.oldest_seq, page.earlier_items);
    }
    assert_eq!(earlier, 0, "nothing is before the start");
    assert!(page(door, &crew.address, oldest, limit).await.events.is_empty());
    all
}

// A viewer opens a running crew's conversation at its newest items and is sent each line as the
// crew writes it; one that comes back goes on from the last event it had, and pages reach the
// start. Another that stops reading holds nobody up. As the crew ends each stream closes, whole, and
// the finished conversation is the same one, item for item and seq for seq, across the live file
// and the shipped log.
#[tokio::test(start_paused = true)]
async fn a_crews_conversation_is_followed_resumed_paged_and_read_once_it_has_finished() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let crew = Crew::of(&daemon, &daemon.home(), &convoy).await;
    let door = Door::of(&daemon);
    crew.writes(&daemon, &(0..40).flat_map(turn).collect::<Vec<_>>());

    let _stopped_reading = Viewer::open(&door, &crew.address, "").await;
    let mut viewer = Viewer::open(&door, &crew.address, "").await;
    let before = whole(&door, &crew, &mut viewer, "answer-39", 7).await;
    assert_eq!(texts(&before), said(0..40));

    crew.writes(&daemon, &turn(40));
    let live = viewer.until("answer-40").await;
    assert_eq!(texts(&items(&live)), said(40..41));
    // A line comes once it is whole.
    let line = turn(41)[0].to_string();
    let (start, end) = line.split_at(30);
    assert!(daemon.vendor().append(&crew.environment, &crew.transcript, start));
    assert!(daemon.vendor().append(&crew.environment, &crew.transcript, &format!("{end}\n")));
    crew.writes(&daemon, &turn(41)[1..]);
    let more = viewer.until("answer-41").await;
    assert_eq!(texts(&items(&more)), said(41..42));

    // Back after each event of the last two turns, whatever it is, with none missed or sent twice.
    let after: Vec<Event> = live.iter().chain(&more).cloned().collect();
    for (at, event) in after.iter().enumerate() {
        let mut back = Viewer::accepting(&door, &crew.address, &format!("?after={}", event.seq()), "application/jsonl").await;
        assert_eq!(back.snapshot, None, "it goes on from {event:?}");
        if at + 1 < after.len() {
            assert_eq!(items(&back.until("answer-41").await), items(&after[at + 1..]), "after {event:?}");
        }
    }
    // One from nowhere starts over.
    assert!(Viewer::open(&door, &crew.address, "?after=5").await.snapshot.is_some());

    assert!(daemon.end_crew(&convoy, "coder"));
    let (ended, broke) = viewer.rest().await;
    assert_eq!(broke, None, "the stream closes with the session");
    assert!(
        matches!(ended.last(), Some(Event::StateSnapshot(state)) if state.snapshot == "idle")
            || ended.iter().any(|e| matches!(e, Event::RunFinished(_))),
        "{ended:?}"
    );
    crew.ended(&daemon).await;

    // Its record retires once nothing holds it, and it is read all the same.
    daemon.wait_logged("agent_session", &crew.session, "Retired").await;
    let mut finished = Viewer::open(&door, &crew.address, "").await;
    let all = whole(&door, &crew, &mut finished, "answer-41", 7).await;
    let live: Vec<_> = before.into_iter().chain(items(&after)).collect();
    assert_eq!(all, live, "the shipped log numbers each item as the live file did");
    assert_eq!(finished.rest().await, (ended.clone(), None), "and ends as it did");
    let last = ended.last().expect("an end").seq();
    let again = Viewer::open(&door, &crew.address, &format!("?after={last}")).await;
    assert_eq!(again.snapshot, None);
    assert_eq!(again.rest().await, (Vec::new(), None), "one that had it all is sent no more");
}

/// What `fearnought` answers `args` of the crews at `door`, on a host with no Tender.
pub(crate) async fn fearnought(door: &Door, args: &[&str]) -> (Option<i32>, String, String) {
    let (_, program) = binaries().iter().find(|(name, _)| name == "fearnought").expect("fearnought is built");
    let mut command = std::process::Command::new(program);
    command.args(args).env("FLOTILLA_DAEMON_SOCKET", &door.socket);
    let ran = tokio::task::spawn_blocking(move || command.output().expect("fearnought runs")).await.expect("fearnought");
    let text = |bytes| String::from_utf8(bytes).expect("text");
    (ran.status.code(), text(ran.stdout), text(ran.stderr))
}

/// A session's conversation as Fearnought's client follows it from flotillad.
pub(crate) struct Followed {
    pub(crate) watch: Watch,
    woken: mpsc::UnboundedReceiver<()>,
}

impl Followed {
    pub(crate) fn open(door: &Door, crew: &Address) -> Self {
        let (wake, woken) = mpsc::unbounded_channel();
        let endpoint = Endpoint::open(&Route::Local(door.socket.clone())).expect("an endpoint");
        let watch = endpoint.watch(
            Subject::Session(crew.to_string()),
            Arc::new(move || {
                let _ = wake.send(());
            }),
        );
        Self { watch, woken }
    }

    /// What came, up to the first update `done` holds of.
    pub(crate) async fn until(&mut self, done: impl Fn(&Update) -> bool) -> Vec<Update> {
        // The client works in real time: the runtime waits on it as its own work.
        let _busy = rigging_process::busy::busy();
        let mut came = Vec::new();
        loop {
            for update in self.watch.take() {
                assert!(!matches!(update, Update::Connection(Connection::Failed(_))), "{update:?}");
                came.push(update);
            }
            if came.iter().any(&done) {
                return came;
            }
            self.woken.recv().await.expect("the watch wakes");
        }
    }
}

pub(crate) fn events(updates: &[Update]) -> Vec<Event> {
    updates.iter().filter_map(|update| if let Update::Event(event) = update { Some(event.clone()) } else { None }).collect()
}

pub(crate) fn finished(update: &Update) -> bool {
    *update == Update::Connection(Connection::Finished { cut_short: false })
}

// Fearnought's own client reads a terminal crew by its session's address, through its end: its
// stream closes as the crew ends, and it is finished rather than asked for again. Read afresh it is
// the same conversation, an older page with it, and `fearnought` finds it by the crew's name.
#[tokio::test(start_paused = true)]
async fn fearnoughts_client_follows_a_terminal_crew_to_its_end_and_reads_it_after() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").session_log_store(true).start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let crew = Crew::of(&daemon, &daemon.home(), &convoy).await;
    let door = Door::of(&daemon);
    crew.writes(&daemon, &(0..20).flat_map(turn).collect::<Vec<_>>());
    let ends =
        |id: &'static str| move |update: &Update| matches!(update, Update::Event(Event::TextMessageEnd(end)) if end.message_id == id);
    let mut live = Followed::open(&door, &crew.address);
    live.until(ends("answer-19")).await;
    crew.writes(&daemon, &turn(20));
    let last = live.until(ends("answer-20")).await;
    assert_eq!(texts(&items(&events(&last))), said(20..21));
    let (code, _, why) = fearnought(&door, &["send", crew.address.as_str(), "More."]).await;
    assert!(code != Some(0) && !why.contains("finished"), "it runs in a terminal still: {why}");

    assert!(daemon.end_crew(&convoy, "coder"));
    live.until(finished).await;
    crew.ended(&daemon).await;
    let mut saved = Followed::open(&door, &crew.address);
    let read = saved.until(finished).await;
    let Some(Update::Hello(hello)) = read.iter().find(|update| matches!(update, Update::Hello(_))) else { panic!("{read:?}") };
    let snapshot = hello.snapshot.clone().expect("a snapshot");
    assert!(snapshot.earlier_items > 0);
    saved.watch.older(snapshot.oldest_seq, 500, Duration::ZERO);
    let older = saved.until(|update| matches!(update, Update::Page(_))).await;
    let [Update::Page(Ok(page))] = &older[..] else { panic!("{older:?}") };
    let whole: Vec<Event> = page.events.iter().cloned().chain(events(&read)).collect();
    assert_eq!(texts(&items(&whole)), said(0..21));

    // By its own address, as its convoy may have launched another since.
    let (code, page, why) = fearnought(&door, &["read", crew.address.as_str()]).await;
    assert!(code == Some(0) && page.contains("Answer 20.") && page.contains("finished"), "{page}{why}");
    for verb in ["follow", "wait"] {
        let (code, _, why) = fearnought(&door, &[verb, crew.address.as_str()]).await;
        assert_eq!(code, Some(0), "{verb} returns: {why}");
    }
    let (code, _, why) = fearnought(&door, &["send", crew.address.as_str(), "More."]).await;
    assert!(code != Some(0) && why.contains("finished"), "{why}");
    let (code, listed, why) = fearnought(&door, &["list"]).await;
    assert!(code == Some(0) && !listed.contains(&convoy), "{listed}{why}");
}

// A session leaves its table once nothing holds it, and its launch then tells less of it than of one
// still there. It is its own crew's still: `fearnought` opens no earlier conversation of a crew that
// runs, and the last one of a crew that has finished; a name that two finished crews have is refused.
#[tokio::test(start_paused = true)]
async fn fearnought_takes_a_retired_session_for_its_own_crews() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 60000").session_log_store(true).start().await;
    let door = Door::of(&daemon);
    let gone = async |session: &str| {
        daemon.wait_logged("agent_session", session, "Retired").await;
        assert!(!daemon.rows("agent_session", "").await.iter().any(|row| text(row, "resource.name") == session));
    };
    let mut convoys = Vec::new();
    for _ in 0..2 {
        let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
        let first = Crew::of(&daemon, &daemon.home(), &convoy).await;
        first.writes(&daemon, &turn(0));
        assert!(daemon.end_crew(&convoy, "coder"));
        let second = Crew::after(&daemon, &daemon.home(), &convoy, &first.session).await;
        gone(&first.session).await;
        for name in [convoy.clone(), format!("{convoy}/coder")] {
            let (code, read, why) = fearnought(&door, &["read", &name]).await;
            assert!(code != Some(0) && why.contains("no conversation is of"), "{name} runs in a terminal: {read}{why}");
        }
        second.writes(&daemon, &turn(1));
        daemon.wait_convoy_named(&convoy, "Landed", |found| found.phase == flotilla_resources::ConvoyPhase::Landed).await;
        gone(&second.session).await;
        let (code, read, why) = fearnought(&door, &["read", &format!("{convoy}/coder")]).await;
        assert!(code == Some(0) && read.contains("Answer 1."), "its last: {read}{why}");
        convoys.push(convoy);
    }
    let (code, read, why) = fearnought(&door, &["read", "coder"]).await;
    assert!(code != Some(0) && why.contains("names several conversations"), "{read}{why}");
    assert!(convoys.iter().all(|convoy| why.contains(&format!("{convoy}/"))), "{why}");
}

// A crew placed on another host is read through its convoy's home,
// as at the host it runs on; while that host cannot be reached the reason is given, and it is not
// shown as empty.
#[tokio::test(start_paused = true)]
async fn a_crew_on_another_host_is_followed_through_that_host() {
    let hosts = away().await;
    let started = hosts.there.execute(dispatch("away", CrewMix::Coder.workflow_name(), crate::crew_away_from_home::ON_HERE)).await;
    let flotilla_protocol::CommandValue::ConvoyStarted { .. } = &started else { panic!("not started: {started:?}") };
    let convoy = hosts.there.convoy_of("away").launch.name;
    let crew = Crew::of(&hosts.here, &hosts.there.home(), &convoy).await;
    let (here, there) = (Door::of(&hosts.here), Door { relays: true, ..Door::of(&hosts.there) });
    crew.writes(&hosts.here, &(0..20).flat_map(turn).collect::<Vec<_>>());
    hosts
        .there
        .wait_row("the session known there", "agent_session", "", |row| {
            text(row, "resource.name") == crew.session && !text(row, "thread_id").is_empty()
        })
        .await;

    let mut viewer = Viewer::open(&there, &crew.address, "").await;
    let read = whole(&there, &crew, &mut viewer, "answer-19", 7).await;
    assert_eq!(texts(&read), said(0..20));
    assert_eq!(read, whole(&here, &crew, &mut Viewer::open(&here, &crew.address, "").await, "answer-19", 7).await);
    crew.writes(&hosts.here, &turn(20));
    assert_eq!(texts(&items(&viewer.until("answer-20").await)), said(20..21));

    TestDaemon::cut(&hosts.here, &hosts.there).await;
    let (_, broke) = viewer.rest().await;
    assert!(broke.is_some(), "a stream cut off does not close as one that ended");
    let (status, why) = refused(&there, crew.address.as_str(), "").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{why}");
    assert!(why.contains("Cannot reach here, where this crew runs.") && !why.contains(&hosts.here.home()), "{why}");
}

/// How long the store takes to refuse a crew's last lines, its session not yet ended.
const REFUSED_AFTER: Duration = Duration::from_secs(20);

/// Whether `events` end by saying the log was not closed, the crew no longer shown at work.
fn cut_short(events: &[Event]) -> bool {
    let [.., Event::StateSnapshot(status), Event::RunError(error)] = events else { return false };
    status.snapshot == "idle" && error.code.as_deref() == Some("log_not_closed")
}

// The store refuses a crew's last lines, so its log is never closed. While its vessel's file is
// there that is read, whole; once it is gone the saved part is shown, and says that it is cut short.
#[tokio::test(start_paused = true)]
async fn a_log_saved_in_part_does_not_pass_as_the_whole_conversation() {
    let uplink = Uplink::to(&Arc::default());
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").session_logs_in(Arc::new(uplink.clone())).start().await;
    let door = Door::of(&daemon);
    let partly_saved = async || {
        uplink.now_serves(Serves::Promptly);
        let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
        let crew = Crew::of(&daemon, &daemon.home(), &convoy).await;
        crew.writes(&daemon, &(0..3).flat_map(turn).collect::<Vec<_>>());
        tokio::time::sleep(Duration::from_secs(60)).await;
        uplink.now_serves(Serves::Refusing(REFUSED_AFTER));
        crew.writes(&daemon, &(3..5).flat_map(turn).collect::<Vec<_>>());
        let mut viewer = Viewer::open(&door, &crew.address, "").await;
        assert_eq!(texts(&items(&viewer.until("answer-4").await)), said(0..5));
        (convoy, crew, viewer)
    };

    let (convoy, crew, viewer) = partly_saved().await;
    assert!(daemon.end_crew(&convoy, "coder"));
    let (ended, broke) = viewer.rest().await;
    assert!(broke.is_none() && !cut_short(&ended), "the vessel's file has its end: {ended:?}, {broke:?}");
    crew.ended(&daemon).await;
    let (whole, broke) = Viewer::open(&door, &crew.address, "").await.rest().await;
    assert_eq!((texts(&items(&whole)), cut_short(&whole), broke), (said(0..5), false, None));
    let last = whole.last().expect("an event").seq();

    crew.loses_its_files(&daemon).await;
    let (saved, broke) = Viewer::open(&door, &crew.address, "").await.rest().await;
    assert_eq!((texts(&items(&saved)), cut_short(&saved), broke), (said(0..3), true, None));
    for (at, event) in saved.iter().enumerate() {
        let back = Viewer::open(&door, &crew.address, &format!("?after={}", event.seq())).await;
        assert_eq!(back.snapshot, None, "it goes on from {event:?}");
        let (left, broke) = back.rest().await;
        assert_eq!((items(&left), broke), (items(&saved[at + 1..]), None), "after {event:?}");
        assert_eq!(cut_short(&left), at + 2 < saved.len(), "after {event:?}");
    }
    let (status, why) = refused(&door, crew.address.as_str(), &format!("?before={last}")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "a page of what is lost: {why}");

    // Its files go as it ends, under a viewer that has read more than was saved.
    let (convoy, crew, viewer) = partly_saved().await;
    assert!(daemon.end_crew(&convoy, "coder"));
    let stopped = |row: &flotilla_protocol::table::Row| text(row, "convoy") == convoy && !text(row, "ending").is_empty();
    daemon.wait_row("the crew stopped", "terminal_session", "", stopped).await;
    crew.loses_its_files(&daemon).await;
    let (ended, broke) = viewer.rest().await;
    assert!(broke.is_none() && cut_short(&ended), "{ended:?}, {broke:?}");
}

// A partly saved log of a crew on another host: that host has the whole file, and is asked for it;
// out of reach, the saved part is shown for what it is.
#[tokio::test(start_paused = true)]
async fn a_log_saved_in_part_is_read_whole_at_the_host_that_ran_it() {
    let uplink = Uplink::to(&Arc::default());
    let hosts = away_shipping_to(Some(Arc::new(uplink.clone()))).await;
    let started = hosts.there.execute(dispatch("away", CrewMix::Coder.workflow_name(), crate::crew_away_from_home::ON_HERE)).await;
    let flotilla_protocol::CommandValue::ConvoyStarted { .. } = &started else { panic!("not started: {started:?}") };
    let convoy = hosts.there.convoy_of("away").launch.name;
    let crew = Crew::of(&hosts.here, &hosts.there.home(), &convoy).await;
    let there = Door { relays: true, ..Door::of(&hosts.there) };
    crew.writes(&hosts.here, &(0..3).flat_map(turn).collect::<Vec<_>>());
    tokio::time::sleep(Duration::from_secs(60)).await;
    uplink.now_serves(Serves::Refusing(REFUSED_AFTER));
    crew.writes(&hosts.here, &(3..5).flat_map(turn).collect::<Vec<_>>());
    assert!(hosts.here.end_crew(&convoy, "coder"));
    crew.ended(&hosts.there).await;

    let (whole, broke) = Viewer::open(&there, &crew.address, "").await.rest().await;
    assert_eq!((texts(&items(&whole)), cut_short(&whole), broke), (said(0..5), false, None));
    TestDaemon::cut(&hosts.here, &hosts.there).await;
    let (saved, broke) = Viewer::open(&there, &crew.address, "").await.rest().await;
    assert_eq!((texts(&items(&saved)), cut_short(&saved), broke), (said(0..3), true, None));
}

// Nothing is kept of a finished crew: its host has no store, and its vessel is gone. One that was
// following, or comes back after what it had, is told the end is missing; any other is refused, in
// words for a person.
#[tokio::test(start_paused = true)]
async fn a_conversation_that_was_not_saved_ends_for_who_had_it_and_is_refused_to_others() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let door = Door::of(&daemon);
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let crew = Crew::of(&daemon, &daemon.home(), &convoy).await;
    crew.writes(&daemon, &turn(0));
    let mut viewer = Viewer::open(&door, &crew.address, "").await;
    let last = viewer.until("answer-0").await.last().expect("an event").seq();
    assert!(daemon.end_crew(&convoy, "coder"));
    crew.ended(&daemon).await;
    crew.loses_its_files(&daemon).await;

    let back = Viewer::open(&door, &crew.address, &format!("?after={last}")).await;
    assert_eq!(back.snapshot, None);
    let (left, broke) = back.rest().await;
    assert!(broke.is_none() && cut_short(&left) && left.len() == 2 && left[0].seq() > last, "{left:?}, {broke:?}");
    let again = Viewer::open(&door, &crew.address, &format!("?after={}", left[1].seq())).await;
    assert_eq!(again.rest().await, (Vec::new(), None), "it is told once");
    for query in ["", "?before=99"] {
        let (status, why) = refused(&door, crew.address.as_str(), query).await;
        assert_eq!((status, why.contains("\"not_saved\"")), (StatusCode::INTERNAL_SERVER_ERROR, true), "{why}");
        assert!(why.contains("The coder of ") && why.contains("has ended, and its conversation was not saved."), "{why}");
        assert!(!why.contains(&crew.session) && !why.contains(&daemon.home()), "{why}");
    }
}

/// The coder's, as flotilla starts it on it.
const BRIEF: &str = "Fix it.\n\nThis is also at `.flotilla/briefs/coder.md`; re-read that file after a context compaction.";

// What flotilla delivers is told from what a person types, as Claude Code writes each: a prompt,
// one it wraps as a paste, and one put into a turn under way.
#[tokio::test(start_paused = true)]
async fn a_delivered_message_is_shown_as_its_senders() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let door = Door::of(&daemon);
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let crew = Crew::of(&daemon, &daemon.home(), &convoy).await;
    let prompt = |id: &str, text: &str| json!({"type": "user", "uuid": id, "origin": {"kind": "human"}, "message": {"role": "user", "content": text}});
    let paste = |text: &str| format!("\n\n<pasted_content id=\"d1\">\n{text}\n</pasted_content id=\"d1\">\n");
    let queued = json!({"type": "attachment", "uuid": "queued", "attachment": {
        "type": "queued_command", "origin": {"kind": "human"}, "prompt": paste("[from flotilla (system) · turn rules · re PR #7]\n\nLook.")}});
    crew.writes(
        &daemon,
        &[
            prompt("typed", "Mine."),
            prompt("peer", "[from aide/aide (peer) · reply expected]\n\nDone."),
            prompt("operator", &paste("[from the operator (supervisor)]\n\nGo on.")),
            prompt("brief", BRIEF),
            queued,
        ],
    );
    let events = Viewer::open(&door, &crew.address, "").await.until("queued").await;
    let said = |id: &str| {
        let start = events.iter().find_map(|event| match event {
            Event::TextMessageStart(start) if start.message_id == id => Some(json!([start.role, start.origin])),
            _ => None,
        });
        let text = events.iter().find_map(|event| match event {
            Event::TextMessageContent(content) if content.message_id == id => Some(content.delta.clone()),
            _ => None,
        });
        (start.expect("a message"), text.expect("its text"))
    };
    let brief = json!({"kind": "orchestrator", "name": "flotilla", "rule": "brief"});
    assert_eq!(said("brief"), (json!(["system", brief]), BRIEF.into()));
    assert_eq!(said("typed"), (json!(["user", null]), "Mine.".into()));
    let peer = json!({"kind": "peer", "name": "aide", "address": "aide/aide", "relation": "peer", "expects": "reply"});
    assert_eq!(said("peer"), (json!(["system", peer]), "Done.".into()));
    assert_eq!(said("operator"), (json!(["user", {"kind": "human", "relation": "supervisor"}]), "Go on.".into()));
    let rules = json!({"kind": "orchestrator", "name": "flotilla", "relation": "system", "rule": "turn rules", "subject": "PR #7"});
    assert_eq!(said("queued"), (json!(["system", rules]), "Look.".into()));
}

// What cannot be shown is refused with its reason: a session nobody has, one that has started no
// conversation, one Flotilla did not start, and a seq that is none.
#[tokio::test(start_paused = true)]
async fn a_conversation_that_cannot_be_shown_says_why() {
    let daemon = TestDaemon::builder().agent("session_start_delay_ms = 600_000").start().await;
    let door = Door::of(&daemon);
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let session = daemon.wait_row("the crew's session", "agent_session", "", |row| text(row, "convoy") == convoy).await;
    let (name, role) = (text(&session, "resource.name"), text(&session, "role"));
    let session = address(&daemon.home(), &convoy, role, name);
    let refusals = |session: String, query: &'static str| {
        let door = &door;
        async move { refused(door, &session, query).await }
    };
    let (status, why) = refusals(session.to_string(), "").await;
    assert_eq!((status, why.contains("no_conversation")), (StatusCode::NOT_FOUND, true), "{why}");
    let (status, why) = refusals(session.to_string(), "?before=9").await;
    assert_eq!((status, why.contains("no_conversation")), (StatusCode::NOT_FOUND, true), "{why}");
    for unknown in [
        address(&daemon.home(), &convoy, role, "nobody#1").to_string(),
        address("elsewhere", &convoy, role, name).to_string(),
        "nothing".to_owned(),
    ] {
        let (status, why) = refusals(unknown, "").await;
        assert_eq!((status, why.contains("unknown_session")), (StatusCode::NOT_FOUND, true), "{why}");
        assert!(why.contains("ended over a week ago"), "{why}");
    }
    let outside = Address::root(Kind::Host, &daemon.home()).and_then(|host| host.child(Kind::Session, "outside-x")).expect("an address");
    assert_eq!(refusals(outside.to_string(), "").await.0, StatusCode::NOT_IMPLEMENTED);
    for query in ["?after=x", "?before=-1"] {
        assert_eq!(refusals(session.to_string(), query).await.0, StatusCode::BAD_REQUEST, "{query}");
    }
}

// A clear moves the session to another thread, in another file: the stream of the old one breaks
// off rather than closing as ended, and a reader that comes back is sent the new one from a snapshot.
#[tokio::test(start_paused = true)]
async fn a_cleared_session_is_read_from_its_new_thread() {
    let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let crew = Crew::of(&daemon, &daemon.home(), &convoy).await;
    daemon.wait_row("the crew's turn stopped", "agent_session", "", |row| text(row, "activity_cause") == "Stop").await;
    let door = Door::of(&daemon);
    crew.writes(&daemon, &turn(0));
    let mut viewer = Viewer::open(&door, &crew.address, "").await;
    let last = viewer.until("answer-0").await.last().expect("an event").seq();

    let cleared = "5f0c2a9e-1b7d-4c3a-9e8f-0a1b2c3d4e5f";
    let transcript = crew.transcript.with_file_name(format!("{cleared}.jsonl"));
    let line = format!("{}\n", turn(1)[0]);
    assert!(daemon.vendor().append(&crew.environment, &transcript, &line));
    let terminal = crate::crew_terminal(&daemon, &convoy, "coder").await;
    let payload = json!({ "session_id": cleared, "source": "clear" }).to_string();
    let terminal = AgentHookTerminalRef { namespace: "flotilla".into(), session_name: text(&terminal, "launch_of").to_owned() };
    daemon
        .agent_hook(flotilla_agent::hook_event("claude-code", "session-start", payload.as_bytes(), Some(terminal), None).expect("a hook"))
        .await;
    assert!(viewer.rest().await.1.is_some(), "it breaks off");
    let mut back = Viewer::open(&door, &crew.address, &format!("?after={last}")).await;
    assert_eq!(back.snapshot, Some(Snapshot { earlier_items: 0, oldest_seq: 1 }));
    assert_eq!(texts(&items(&back.until("prompt-1").await)), ["Prompt 1."]);
}
