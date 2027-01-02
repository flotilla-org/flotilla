//! An agent flotilla did not start, calling through `flotilla mcp`, is known by a session of its
//! own (#5323). Every test drives a real daemon through the MCP server over its main socket and
//! reads the tables, on virtual time.
use std::{future::Future, path::PathBuf, time::Duration};

use flotilla_client::DaemonEndpoint;
use flotilla_daemon_testkit::{
    daemon::{MainSocket, TestDaemon, NAMESPACE},
    front_door::invoke_verb,
};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_FULFILMENT_KIND},
    SCRIPT_LINE_PREFIX,
};
use flotilla_mcp::{
    daemon::SocketVerbs,
    server::{Caller, Conversation, Server, Verbs},
    tools::Context,
};
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction};
use flotilla_resources::{FleetDesignation, FleetPerson, FLEET_DESIGNATION_NAME};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// How a fleet's daemon ends.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Ending {
    Stop,
    Crash,
}

pub(crate) struct Fleet {
    pub(crate) fleet: TestDaemon,
    pub(crate) socket: PathBuf,
    serving: MainSocket,
    directory: tempfile::TempDir,
}

impl Fleet {
    /// A fleet whose designation lists the person `robert`.
    pub(crate) async fn start() -> Self {
        Self::of(TestDaemon::builder().start().await).await
    }

    /// `fleet`, whose designation then lists the person `robert`.
    pub(crate) async fn of(fleet: TestDaemon) -> Self {
        let mut designation = fleet.get::<FleetDesignation>(FLEET_DESIGNATION_NAME).await.expect("the designation").spec;
        designation.people = vec![FleetPerson { name: "robert".into(), instances: Vec::new() }];
        fleet.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation).await;
        let directory = tempfile::Builder::new().prefix("fs-").tempdir_in("/tmp").expect("socket directory");
        let socket = directory.path().join("flotilla.sock");
        let serving = fleet.serve_socket(&socket);
        Self { fleet, socket, serving, directory }
    }

    /// The same fleet after its daemon stopped and started again on the same store.
    pub(crate) async fn restarted(self) -> Self {
        self.restarted_after(Ending::Stop, async {}).await
    }

    /// [`Self::restarted`], its daemon having ended so, with `away` done before it starts again.
    pub(crate) async fn restarted_after(self, ending: Ending, away: impl Future<Output = ()>) -> Self {
        let Self { fleet, socket, serving, directory } = self;
        drop(serving);
        let ended = match ending {
            Ending::Stop => fleet.stop().await,
            Ending::Crash => fleet.crash().await,
        };
        away.await;
        let fleet = ended.start().await;
        let _ = std::fs::remove_file(&socket);
        let serving = fleet.serve_socket(&socket);
        Self { fleet, socket, serving, directory }
    }

    /// `flotilla mcp` as an agent's harness runs it, with `--for works_for`.
    pub(crate) fn agent(&self, works_for: Option<&str>) -> Agent {
        let verbs =
            SocketVerbs::new(DaemonEndpoint::Local(self.socket.clone()), Default::default()).working_for(works_for.map(str::to_owned));
        Agent(Server::new(verbs, Context::default(), Caller::User))
    }

    /// The sessions flotilla did not start: a crew's names its role.
    pub(crate) async fn sessions(&self) -> Vec<Row> {
        self.fleet.rows("agent_session", "").await.into_iter().filter(|row| row.get("role").is_none_or(Value::is_null)).collect()
    }

    /// The one such session.
    pub(crate) async fn session(&self) -> Row {
        let [one] = self.sessions().await.try_into().unwrap_or_else(|rows| panic!("one session: {rows:?}"));
        one
    }

    /// Waits until session `address` is `column` `value`.
    pub(crate) async fn until(&self, address: &str, column: &str, value: &str) -> Row {
        self.fleet.wait_row(value, "agent_session", "", |row| text(row, "address") == address && text(row, column) == value).await
    }

    /// Waits until the store has no session `address`.
    pub(crate) async fn until_gone(&self, address: &str) {
        for _ in 0..600 {
            if self.sessions().await.iter().all(|row| text(row, "address") != address) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        panic!("{address} stays: {:?}", self.sessions().await);
    }

    /// The convoy of the task named `task`.
    pub(crate) async fn convoy(&self, task: &str) -> Row {
        self.fleet.wait_row("held", "convoy", "", |row| text(row, "role") == task).await
    }
}

pub(crate) fn text(row: &Row, column: &str) -> String {
    row.get(column).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// `convoy_start`'s arguments for task `name`, whose worker runs `script`.
pub(crate) fn start(name: &str, script: &str) -> Value {
    json!({
        "subject": format!("project:{}", catalog::FLEET_PROJECT),
        "brief": format!("Find where X is decided.\n{SCRIPT_LINE_PREFIX} {script}"),
        "workflow": flotilla_resources::TASK_WORKFLOW,
        "agent": flotilla_dummy_fleet::DUMMY_AGENT_ADAPTER,
        "placement": DUMMY_FULFILMENT_KIND,
        "name": name,
    })
}

/// One agent's connection: dropped, its MCP server is gone.
pub(crate) struct Agent(pub(crate) Server<SocketVerbs>);

impl Agent {
    pub(crate) async fn request(&self, method: &str, params: Value) -> Value {
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        self.0.answer(&line).await.expect("a request is answered")
    }

    /// Calls `tool` as conversation `thread` of Codex, which names it in the call's `_meta`.
    pub(crate) async fn call(&self, thread: Option<&str>, tool: &str, arguments: Value) -> Value {
        self.call_as(thread.map_or(Value::Null, |thread| json!({"threadId": thread})), tool, arguments).await
    }

    /// Calls `tool` with `meta` as the call's `_meta`.
    pub(crate) async fn call_as(&self, meta: Value, tool: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name": tool, "arguments": arguments, "_meta": meta})).await["result"].clone()
    }

    pub(crate) async fn read(&self, thread: Option<&str>) -> Value {
        self.call(thread, "table_read", json!({"table": "message"})).await
    }

    /// Starts task `name`, whose worker runs `script`: its convoy's address.
    pub(crate) async fn start(&self, thread: Option<&str>, name: &str, script: &str) -> String {
        let started = self.call(thread, "convoy_start", start(name, script)).await;
        assert_eq!(started["isError"], json!(false), "convoy_start: {started}");
        started["structuredContent"]["outcomes"][0]["result"]["convoy"].as_str().expect("the convoy's address").to_owned()
    }
}

// Behaviour (#5323): a connection alone, and listing its tools, makes no session; its first tool
// call does. Two connections in different conversations are two sessions, each on this host under
// its harness's own id, and each the starter of the convoy it started. A message one sends is
// from its own address.
#[tokio::test(start_paused = true)]
async fn each_conversation_is_a_session_that_starts_convoys_as_itself() {
    let fleet = Fleet::start().await;
    let (one, two) = (fleet.agent(None), fleet.agent(None));
    one.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}})).await;
    one.request("tools/list", json!({})).await;
    assert_eq!(fleet.sessions().await, Vec::<Row>::new(), "connecting makes no session");

    one.start(Some("thread-1"), "first", "supervisor").await;
    let second = two.start(Some("thread-2"), "second", "supervisor").await;
    let sessions = fleet.sessions().await;
    assert_eq!(sessions.len(), 2, "{sessions:?}");
    for (convoy, thread) in [("first", "thread-1"), ("second", "thread-2")] {
        let session = sessions.iter().find(|row| text(row, "thread_id") == thread).unwrap_or_else(|| panic!("{sessions:?}"));
        let address = text(session, "address");
        assert!(address.starts_with(&format!("host:{}/session:", fleet.fleet.home())), "directly under its host: {address}");
        assert_eq!((text(session, "harness").as_str(), text(session, "channel").as_str()), ("codex", "Attached"), "{session:?}");
        let convoy = fleet.convoy(convoy).await;
        assert_eq!(text(&convoy, "made_by"), address, "{convoy:?}");
    }

    let sender = text(sessions.iter().find(|row| text(row, "thread_id") == "thread-1").expect("one's"), "address");
    // The convoy takes messages once its crew is at work.
    let mut sent = Value::Null;
    for _ in 0..60 {
        sent = one.call(Some("thread-1"), "message_send", json!({"subject": second, "text": "hello from one"})).await;
        if sent["isError"] == json!(false) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    assert_eq!(sent["isError"], json!(false), "{sent}");
    let message = fleet.fleet.wait_row("sent", "message", "", |row| row["body"].to_string().contains("hello from one")).await;
    assert_eq!(text(&message, "sender"), sender, "from the session, not the person: {message:?}");
}

// Behaviour (#5323): a harness's subagents are one session with it. Codex gives each subagent a
// thread, and an MCP connection, of its own under its root thread's `sessionId`: calls of two
// threads are one session, known by the root's id, and what each starts is the session's.
#[tokio::test(start_paused = true)]
async fn a_harnesss_subagents_are_one_session() {
    let fleet = Fleet::start().await;
    let (root, subagent) = (fleet.agent(None), fleet.agent(None));
    for (agent, thread, name) in [(&subagent, "child", "by-child"), (&root, "root", "by-root")] {
        let started = agent.call_as(json!({"sessionId": "root", "threadId": thread}), "convoy_start", start(name, "supervisor")).await;
        assert_eq!(started["isError"], json!(false), "{started}");
    }
    let session = fleet.session().await;
    assert_eq!((text(&session, "harness"), text(&session, "thread_id")), ("codex".to_owned(), "root".to_owned()));
    for name in ["by-child", "by-root"] {
        assert_eq!(text(&fleet.convoy(name).await, "made_by"), text(&session, "address"), "{name}");
    }
}

// Behaviour (#5323): a session follows its connections. When the last closes it is detached, and
// stays while a convoy it started is open; the same conversation calling again, also after the
// daemon restarted, is the same session. Once nothing it started is open and it is gone, it is kept
// only by the news of its convoy's end (#5459), and ends when that is read.
#[tokio::test(start_paused = true)]
async fn a_conversation_that_returns_is_the_same_session_until_nothing_holds_it() {
    let fleet = Fleet::start().await;
    let agent = fleet.agent(Some("robert"));
    let convoy = agent.start(Some("thread-1"), "held", "supervisor").await;
    let address = text(&fleet.session().await, "address");
    let beside = fleet.agent(None);
    beside.read(Some("thread-1")).await;
    drop(agent);
    // The conversation's other connection keeps it; a session with nothing started ends beside it.
    let idle = fleet.agent(None);
    idle.read(Some("idle")).await;
    let idle_address = text(fleet.sessions().await.iter().find(|row| text(row, "thread_id") == "idle").expect("idle"), "address");
    drop(idle);
    fleet.until_gone(&idle_address).await;
    fleet.until(&address, "channel", "Attached").await;
    drop(beside);
    fleet.until(&address, "channel", "Detached").await;

    let back = fleet.agent(None);
    back.read(Some("thread-1")).await;
    let session = fleet.session().await;
    let who = (text(&session, "address"), text(&session, "channel"), text(&session, "on_behalf_of"));
    assert_eq!(who, (address.clone(), "Attached".to_owned(), "person:robert".to_owned()), "the same session: {session:?}");

    let fleet = fleet.restarted().await;
    let read = back.read(Some("thread-1")).await;
    assert_eq!(read["isError"], json!(false), "{read}");
    assert_eq!(text(&fleet.session().await, "address"), address, "the same session after a restart");
    fleet.until(&address, "channel", "Attached").await;

    drop(back);
    fleet.until(&address, "channel", "Detached").await;
    let (status, abandoned) = invoke_verb(&fleet.socket, "convoy.abandon", &convoy, json!({"reason": "done with"})).await;
    assert_eq!((status, &abandoned["outcomes"][0]["status"]), (200, &json!("done")), "{abandoned}");
    let news = fleet.fleet.wait_row("the end is told", "message", "", |row| text(row, "inbox") == address).await;
    let last = fleet.agent(None);
    let read = last.call(Some("thread-1"), "message_acknowledge", json!({"subject": news["address"]})).await;
    assert_eq!(read["isError"], json!(false), "{read}");
    drop(last);
    fleet.until_gone(&address).await;
}

// Behaviour (#6205): an agent connected when the daemon ended has its own session again once the
// daemon is back, however long it was away, though nothing holds the session and the agent makes no
// call: a message sent to the address it had reaches it.
#[tokio::test(start_paused = true)]
async fn an_idle_agent_keeps_its_session_over_a_restart() {
    for ending in [Ending::Stop, Ending::Crash] {
        let fleet = Fleet::start().await;
        let agent = fleet.agent(None);
        agent.read(Some("thread-1")).await;
        let address = text(&fleet.session().await, "address");
        let fleet = fleet.restarted_after(ending, tokio::time::sleep(Duration::from_secs(60 * 60))).await;
        tokio::time::sleep(Duration::from_secs(60 * 60)).await;
        let session = fleet.session().await;
        assert_eq!((text(&session, "address"), text(&session, "channel")), (address.clone(), "Attached".to_owned()), "{ending:?}");
        let (status, sent) = invoke_verb(&fleet.socket, "session.send", &address, json!({"text": "Lunch."})).await;
        assert_eq!((status, &sent["outcomes"][0]["status"]), (200, &json!("done")), "{sent}");
        let heard = agent.call(Some("thread-1"), "session_wait", json!({})).await;
        assert!(heard["structuredContent"].to_string().contains("Lunch."), "{ending:?}: {heard}");
    }
}

// Behaviour (#6205): a daemon that refuses the session as it comes back, having failed itself, is asked
// again though the agent makes no call. A stand-in answers, to refuse just then.
#[tokio::test(start_paused = true)]
async fn a_refused_return_is_tried_again() {
    let directory = tempfile::Builder::new().prefix("fs-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("d.sock");
    let listener = tokio::net::UnixListener::bind(&socket).expect("the stand-in's socket");
    let verbs = SocketVerbs::new(DaemonEndpoint::Local(socket), Default::default());
    let conversation = Conversation { harness: "codex".into(), id: "thread-1".into() };
    let answer = async |status: &str, body: &str| {
        let (mut stream, _) = listener.accept().await.expect("the session's stream");
        stream.read_buf(&mut Vec::with_capacity(4096)).await.expect("its request");
        let answer = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n\r\n{body}\n", body.len() + 1);
        stream.write_all(answer.as_bytes()).await.expect("answered");
        stream
    };
    let opened = json!({ "session": "host:h/session:outside-1" }).to_string();
    let (connected, first) = tokio::join!(verbs.connect(&conversation), answer("200 OK", &opened));
    connected.expect("connected");
    drop(first);
    drop(answer("400 Bad Request", &json!({ "message": "the store: disk I/O error" }).to_string()).await);
    let again = tokio::time::timeout(Duration::from_secs(60), answer("200 OK", &opened)).await;
    drop(again.expect("it is asked again"));
}

// Behaviour (#6205): a session whose agent went while the daemon was away, and which nothing holds,
// ends five minutes after the daemon started, and not before. One whose agent goes while the daemon
// runs ends five minutes after that.
#[tokio::test(start_paused = true)]
async fn a_session_whose_agent_never_returns_ends() {
    for ending in [Some(Ending::Stop), Some(Ending::Crash), None] {
        let fleet = Fleet::start().await;
        let agent = fleet.agent(None);
        agent.read(Some("thread-1")).await;
        let address = text(&fleet.session().await, "address");
        let fleet = match ending {
            Some(ending) => {
                let away = async {
                    drop(agent);
                    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
                };
                fleet.restarted_after(ending, away).await
            }
            None => {
                drop(agent);
                fleet
            }
        };
        let began = tokio::time::Instant::now();
        fleet.until(&address, "channel", "Detached").await;
        fleet.until_gone(&address).await;
        let lasted = began.elapsed();
        assert!((Duration::from_secs(290)..Duration::from_secs(310)).contains(&lasted), "{ending:?}: {lasted:?}");
    }
}

// Behaviour (#5323): a message waiting for a disconnected session keeps it, and the session takes
// the message as itself once it is back; then nothing holds it.
#[tokio::test(start_paused = true)]
async fn a_waiting_message_keeps_a_disconnected_session() {
    let fleet = Fleet::start().await;
    let agent = fleet.agent(None);
    agent.read(Some("thread-1")).await;
    let address = text(&fleet.session().await, "address");
    let document = crate::message_delivery::operator_message("waiting", &address);
    let applied = fleet.fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");
    let message = text(&fleet.fleet.wait_row("held", "message", "", |row| text(row, "inbox") == address).await, "address");
    assert!(message.starts_with(&format!("{address}/message:")), "in the session's inbox: {message}");
    drop(agent);
    fleet.until(&address, "channel", "Detached").await;
    tokio::time::sleep(std::time::Duration::from_secs(120)).await;
    assert_eq!(text(&fleet.session().await, "address"), address, "the message keeps it");

    let back = fleet.agent(None);
    let taken = back.call(Some("thread-1"), "message_acknowledge", json!({"subject": message})).await;
    assert_eq!(taken["isError"], json!(false), "{taken}");
    assert_eq!(text(&fleet.session().await, "address"), address);
    drop(back);
    fleet.until_gone(&address).await;
}

// Behaviour (#5323): `--for` names whom the session works for, a person the fleet's designation
// lists; without it the session shows none; a name not listed is refused by name, makes no session
// and runs nothing.
#[tokio::test(start_paused = true)]
async fn a_session_works_for_a_listed_person_or_nobody_known() {
    let fleet = Fleet::start().await;
    let (robert, unknown, mallory) = (fleet.agent(Some("robert")), fleet.agent(None), fleet.agent(Some("mallory")));
    robert.read(Some("robert's")).await;
    unknown.read(Some("unknown")).await;
    let refused = mallory.read(Some("mallory's")).await;
    assert_eq!(refused["isError"], json!(true), "{refused}");
    let message = refused["content"][0]["text"].as_str().unwrap_or_default();
    assert!(message.contains("mallory") && message.contains("designation"), "the refusal says why: {message}");
    let mut works_for: Vec<_> =
        fleet.sessions().await.iter().map(|row| (text(row, "thread_id"), row.get("on_behalf_of").cloned().unwrap_or_default())).collect();
    works_for.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(works_for, [("robert's".to_owned(), json!("person:robert")), ("unknown".to_owned(), Value::Null)]);
}

// Behaviour (#5323): an agent whose harness names no conversation works as before: its calls run
// as the user, with no session. One whose environment names its conversation, as Claude Code's
// does, has one from its first call.
#[tokio::test(start_paused = true)]
async fn an_agent_that_names_no_conversation_calls_as_the_user() {
    let fleet = Fleet::start().await;
    fleet.agent(None).start(None, "plain", "supervisor").await;
    let started = fleet.convoy("plain").await;
    assert_eq!(text(&started, "made_by"), "not known", "the account is listed for no one: {started:?}");
    assert_eq!(fleet.sessions().await, Vec::<Row>::new());

    let environment = |key: &str| (key == "CLAUDE_CODE_SESSION_ID").then(|| "claude-1".to_owned());
    let conversation: Option<Conversation> = flotilla_mcp::daemon::conversation_from(environment);
    let claude = Agent(fleet.agent(None).0.in_conversation(conversation));
    claude.read(None).await;
    let session = fleet.session().await;
    assert_eq!((text(&session, "harness"), text(&session, "thread_id")), ("claude-code".to_owned(), "claude-1".to_owned()));
    // The first call's conversation is the connection's: a later call naming another makes none.
    claude.read(Some("thread-9")).await;
    assert_eq!(fleet.session().await["address"], session["address"]);
}
