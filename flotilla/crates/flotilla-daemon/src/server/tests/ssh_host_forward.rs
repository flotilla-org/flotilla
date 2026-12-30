//! #3618 and #3792 acceptance through a real `DaemonServer`: an SSH
//! host's crews reach the controller only through their vessel agent's guest
//! forward to a per-vessel environment socket. Over it a crew posts its hooks
//! on the framed transport and calls verbs as itself (#4967), stating its
//! claims in the claims header.
//!
//! The vessel agent is the injected collaborator. `GuestForward` serves the
//! guest path and relays each connection to the host endpoint, exactly the
//! bytes the agent carries over its link (drydock's own forward is covered by
//! flotilla-environment's agent tests).

use flotilla_resources::convoy_reads;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use flotilla_client::{
    crew_verbs::{self, Ask, Seat},
    DaemonEndpoint,
};
use flotilla_protocol::commands::CrewPromiseOperation;
use flotilla_protocol::{
    AgentEventType, AgentHarness, AgentHookEvent, AgentHookTerminalRef, AttachableId, Command, CommandAction, CommandValue,
    CrewCommandContext, EnvironmentId, Message, NodeId, Request, Response, ResponseResult,
};
use flotilla_test_support::TestSocketDir;
use flotilla_transport::message::{unix_message_session, MessageSession};
use tokio::{net::UnixListener, task::JoinHandle};

use super::super::DaemonServer;
use super::{launch_of, ok_response, place_crew, place_crew_in, read_session_message, test_config_store, PlacedCrew};
use crate::server::environment_sockets::EnvironmentSocketService;
use crate::testkits::engine::{admit_convoy, current_launch};
use flotilla_discovery_testkit::fake_discovery;

/// Where the vessel's daemon forward leads: the per-vessel environment socket
/// the controller registered, or (the mutation) the controller's main socket.
#[derive(Clone)]
enum Relay {
    AsRequested,
    MainSocket(PathBuf),
}

/// Stands in for the vessel agent's guest forward.
struct GuestForward(JoinHandle<()>);

impl GuestForward {
    fn serve(guest: &Path, host: PathBuf) -> Self {
        let listener = UnixListener::bind(guest).expect("bind guest forward");
        Self(tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                let host = host.clone();
                tokio::spawn(async move {
                    if let Ok(mut outbound) = tokio::net::UnixStream::connect(&host).await {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
            }
        }))
    }
}

impl Drop for GuestForward {
    fn drop(&mut self) {
        self.0.abort();
    }
}

const VESSEL: &str = "demo-work";

struct Fixture {
    server_task: JoinHandle<Result<(), String>>,
    shutdown: tokio::sync::watch::Sender<bool>,
    daemon: Arc<flotilla_core::in_process::InProcessDaemon>,
    service: EnvironmentSocketService,
    environment: String,
    /// The crews' `FLOTILLA_DAEMON_SOCKET` on the host.
    guest: PathBuf,
    forward: GuestForward,
    _tmp: tempfile::TempDir,
    _sockets: TestSocketDir,
    _home: TestSocketDir,
}

impl Fixture {
    async fn new(relay: impl FnOnce(&Path) -> Relay, crews: &[PlacedCrew<'_>]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sockets = TestSocketDir::new();
        let socket_path = sockets.socket_path("main.sock");
        let config = test_config_store(tmp.path().join("config"));
        let server = DaemonServer::new(Vec::new(), config, fake_discovery(false), socket_path.clone(), std::time::Duration::from_secs(60))
            .await
            .expect("daemon server");
        let daemon = server.daemon();
        server.install_blob_store(Arc::new(crate::blobs::TieredBlobStore::new(tmp.path(), Vec::new()))).expect("blob store");
        let service = server.environment_socket_service();
        let shutdown = server.shutdown_tx.clone();
        let server_task = tokio::spawn(server.run());
        while !socket_path.exists() {
            tokio::task::yield_now().await;
        }
        // The fixture's crews run in the daemon's own environment so the
        // artifact dispatcher can read their files through a real runner, as it
        // reads an SSH host crew's files through its vessel's agent.
        let environment = daemon.local_environment_id().to_string();
        for crew in crews {
            place_crew(&daemon, &environment, PlacedCrew { ..*crew }).await;
        }
        let home = TestSocketDir::new();
        let endpoint = service.prepare_vessel_forwarded(EnvironmentId::new(environment.clone()), VESSEL).await.expect("vessel socket");
        let target = match relay(&socket_path) {
            Relay::AsRequested => endpoint.as_path().to_path_buf(),
            Relay::MainSocket(main) => main,
        };
        let guest = home.path().join("flotilla.sock");
        let forward = GuestForward::serve(&guest, target);
        Self { server_task, shutdown, daemon, service, environment, guest, forward, _tmp: tmp, _sockets: sockets, _home: home }
    }

    /// The crew side: what `flotilla` on the host does with `FLOTILLA_DAEMON_SOCKET`.
    async fn connect(&self, socket: &Path, claims: &[(&str, &str)]) -> MessageSession {
        let session = unix_message_session(tokio::net::UnixStream::connect(socket).await.expect("connect forwarded socket"));
        session
            .write(Message::Hello {
                protocol_version: flotilla_protocol::versions::Interface::Vessel.range().current,
                oldest_version: Some(flotilla_protocol::versions::Interface::Vessel.range().oldest),
                node_id: NodeId::new("client"),
                display_name: flotilla_protocol::hello_display_name("client", flotilla_daemon_api::build_info::build_id()),
                session_id: uuid::Uuid::new_v4(),
                connection_role: Some(flotilla_protocol::ConnectionRole::Client),
                surface: None,
                crew_claims: claims.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect::<BTreeMap<_, _>>(),
            })
            .await
            .expect("hello");
        assert!(matches!(read_session_message(&session).await, Message::Hello { .. }));
        session
    }

    async fn stop(self) {
        drop(self.forward);
        self.service.remove_vessel(&EnvironmentId::new(self.environment.clone()), VESSEL).await.expect("retire vessel socket");
        self.shutdown.send(true).expect("shutdown");
        self.server_task.await.expect("server task").expect("server stops");
    }
}

async fn request(session: &MessageSession, id: u64, request: Request) -> Message {
    session.write(Message::Request { id, request }).await.expect("request");
    read_session_message(session).await
}

fn refusal(message: Message) -> String {
    match message {
        Message::Response { response, .. } => match *response {
            ResponseResult::Err { message, .. } => message,
            ResponseResult::Ok { response } => panic!("expected refusal, got {response:?}"),
        },
        other => panic!("expected response, got {other:?}"),
    }
}

/// The crew side of a verb call: `flotilla` in the vessel posting `call` through `socket`, its
/// claims in the claims header.
async fn call(socket: &Path, claims: &[(&str, &str)], call: &crew_verbs::CrewCall) -> Result<flotilla_protocol::verbs::Invoked, String> {
    let stream = tokio::net::UnixStream::connect(socket).await.expect("connect forwarded socket");
    let claims = claims.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect();
    crew_verbs::post(stream, call.verb, &call.invocation(), &claims).await
}

/// Promise work as the calling crew of convoy `of` (`flotilla crew promise`); the promise lands
/// in that crew's convoy.
async fn promise(fixture: &Fixture, claims: &[(&str, &str)], of: &str, promise_id: &str) -> Result<(), String> {
    let ask = Ask::promise(&CrewPromiseOperation::Promise { id: promise_id.into(), kind: "pr".into() })?;
    let seat = Seat { convoy: current_launch(&fixture.daemon, of), project: None };
    match ask.value(call(&fixture.guest, claims, &ask.from(&seat)?).await?) {
        CommandValue::Error { message } => Err(message),
        _ => Ok(()),
    }
}

/// Whether convoy `of`'s launch holds the coder's promise `promise_id`.
async fn promised(daemon: &flotilla_core::in_process::InProcessDaemon, of: &str, promise_id: &str) -> bool {
    let convoy = convoy_reads::held(daemon.lifecycle_reads().as_ref(), &current_launch(daemon, of)).expect("convoy");
    flotilla_resources::promises::owned(&convoy.launch.promises, "work", "coder").iter().any(|promise| promise.id == promise_id)
}

const OWN: PlacedCrew<'static> = PlacedCrew { convoy: "own", session: "own-session" };
const SECOND: PlacedCrew<'static> = PlacedCrew { convoy: "second", session: "second-session" };
const FOREIGN: PlacedCrew<'static> = PlacedCrew { convoy: "foreign", session: "foreign-session" };

/// The scenario the mutation check targets: nothing outside the crew
/// allowlist crosses the forwarded socket.
async fn non_crew_requests_refused(fixture: &Fixture, socket: &Path) -> Result<(), String> {
    let session = fixture.connect(socket, &[]).await;
    for (id, request) in [(1, Request::GetStatus), (2, Request::Shutdown)] {
        session.write(Message::Request { id, request }).await.expect("request");
        match session.read().await.expect("read session message") {
            Some(Message::Response { response, .. }) if matches!(response.as_ref(), ResponseResult::Err { .. }) => {}
            other => return Err(format!("request {id} was not refused: {other:?}")),
        }
    }
    Ok(())
}

/// A hook of the crew [`OWN`]'s agent, naming an attachable that is not its own.
fn own_hook() -> Request {
    let event = AgentHookEvent::builder()
        .attachable_id(AttachableId::new("forged"))
        .harness(AgentHarness::ClaudeCode)
        .event_type(AgentEventType::Active)
        .terminal(AgentHookTerminalRef { namespace: "flotilla".into(), session_name: OWN.session.into() })
        .build();
    Request::AgentHook { event }
}

// A command hook that has reached the daemon as it stops, and has only said Hello so far, is
// answered, and the server ends after it.
#[tokio::test]
async fn a_command_hook_is_answered_though_the_daemon_stops() {
    let fixture = Fixture::new(|_| Relay::AsRequested, &[OWN]).await;
    let session = fixture.connect(&fixture.guest, &[]).await;
    fixture.shutdown.send(true).expect("shutdown");
    assert!(matches!(ok_response(request(&session, 1, own_hook()).await, 1), Response::AgentHook));
    drop(session);
    fixture.server_task.await.expect("server task").expect("server stops");
}

// #3618 acceptance: one crew on an SSH host. Its hook, crew command and
// artifact put reach the controller and are attributed to it; requests that
// are not crew-scoped are refused.
#[tokio::test]
async fn single_crew_acts_through_the_forward() {
    let fixture = Fixture::new(|_| Relay::AsRequested, &[OWN]).await;

    // No claims at all: the single placed crew is the caller, even though the
    // kernel peer of the vessel socket is the controller's own agent client.
    let session = fixture.connect(&fixture.guest, &[]).await;
    assert!(matches!(ok_response(request(&session, 1, own_hook()).await, 1), Response::AgentHook));
    promise(&fixture, &[], OWN.convoy, "own-promise").await.expect("the crew promises");
    assert!(promised(&fixture.daemon, OWN.convoy, "own-promise").await);

    let evidence = fixture._home.path().join("evidence.md");
    std::fs::write(&evidence, "# review\n").expect("evidence");
    let seat = Seat { convoy: current_launch(&fixture.daemon, OWN.convoy), project: None };
    let put = crew_verbs::artifact_put(&seat, "review-round", "round-1", &Default::default(), "text/markdown", &evidence).unwrap();
    let put = crew_verbs::response(call(&fixture.guest, &[], &put).await.expect("artifact put")).expect("a response");
    assert!(matches!(put, Response::ArtifactPut { .. }), "{put:?}");
    let artifacts = fixture.daemon.resource_reads().listed::<flotilla_resources::Artifact>().local("flotilla").await.expect("artifacts");
    assert!(artifacts
        .iter()
        .any(|artifact| artifact.spec.convoy == current_launch(&fixture.daemon, OWN.convoy) && artifact.spec.kind == "review-round"));
    let listed = crew_verbs::artifact_list(&seat, Some("review-round"), None).unwrap();
    let listed = crew_verbs::response(call(&fixture.guest, &[], &listed).await.expect("artifact list")).expect("a response");
    assert!(matches!(&listed, Response::ArtifactList { items } if items.len() == 1), "{listed:?}");

    // The command it once sent on this transport is refused, and does not run.
    let execute = Request::Execute {
        request_key: None,
        command: Command::builder()
            .action(CommandAction::CrewPromise {
                context: CrewCommandContext::default(),
                operation: flotilla_protocol::commands::CrewPromiseOperation::Promise { id: "framed".into(), kind: "pr".into() },
            })
            .build(),
        trace_context: Default::default(),
    };
    assert!(refusal(request(&session, 4, execute).await).starts_with("EnvironmentCommandDenied:"));
    assert!(!promised(&fixture.daemon, OWN.convoy, "framed").await);

    non_crew_requests_refused(&fixture, &fixture.guest).await.expect("not crew-scoped requests are refused");
    drop(session);
    fixture.stop().await;
}

// #3618 acceptance: two crews in the one host-wide Environment each act as
// themselves through in-band claims; without claims the caller is ambiguous,
// and a claim naming a crew not placed there is refused.
#[tokio::test]
async fn two_crews_on_one_host_are_distinguished_by_in_band_claims() {
    let fixture = Fixture::new(|_| Relay::AsRequested, &[OWN, SECOND]).await;

    let list = |of: &str| crew_verbs::artifact_list(&Seat { convoy: current_launch(&fixture.daemon, of), project: None }, None, None);
    let anonymous = call(&fixture.guest, &[], &list(OWN.convoy).unwrap()).await.expect_err("an ambiguous caller is refused");
    assert!(anonymous.contains("CallerIdentityAmbiguous:"), "{anonymous}");

    let own_crew = launch_of(&fixture.daemon, OWN.session);
    let own_convoy = current_launch(&fixture.daemon, OWN.convoy);
    let own = [("FLOTILLA_CREW_ID", own_crew.as_str()), ("FLOTILLA_CONVOY", own_convoy.as_str())];
    let second = [("FLOTILLA_TERMINAL_SESSION", SECOND.session)];
    promise(&fixture, &own, OWN.convoy, "from-own").await.expect("own promises");
    promise(&fixture, &second, SECOND.convoy, "from-second").await.expect("second promises");
    assert!(promised(&fixture.daemon, OWN.convoy, "from-own").await);
    assert!(!promised(&fixture.daemon, OWN.convoy, "from-second").await);
    assert!(promised(&fixture.daemon, SECOND.convoy, "from-second").await);
    assert!(!promised(&fixture.daemon, SECOND.convoy, "from-own").await);
    // Neither acts for the other's seat.
    let refused = promise(&fixture, &second, OWN.convoy, "crossed").await.expect_err("another crew's seat is refused");
    assert!(refused.contains("403") && refused.contains("not this crew's convoy"), "{refused}");
    assert!(!promised(&fixture.daemon, OWN.convoy, "crossed").await);

    for claims in [[("FLOTILLA_CREW_ID", "foreign-crew")], [("FLOTILLA_CONVOY", "foreign-convoy")]] {
        let foreign = call(&fixture.guest, &claims, &list(OWN.convoy).unwrap()).await.expect_err("a foreign claim is refused");
        assert!(foreign.contains("CallerIdentityMismatch:"), "{foreign}");
    }
    let _ = &fixture.environment;
    fixture.stop().await;
}

// #4967: a crew acts on its own seat through verbs, as itself, through the forward to a real
// daemon, with each command's former effect; a convoy it did not start answers 403
// `unauthorized` naming the subject and why.
#[tokio::test]
async fn a_crew_runs_its_former_allowlist_as_verbs() {
    let fixture = Fixture::new(|_| Relay::AsRequested, &[OWN, SECOND]).await;
    let own_crew = launch_of(&fixture.daemon, OWN.session);
    let claims = [("FLOTILLA_CREW_ID", own_crew.as_str())];
    let seat = Seat { convoy: current_launch(&fixture.daemon, OWN.convoy), project: None };
    let run = async |ask: Ask| {
        let called = ask.from(&seat).expect("a call");
        ask.value(call(&fixture.guest, &claims, &called).await.expect("the verb answers"))
    };
    let context = CrewCommandContext::default();
    use CrewPromiseOperation::{Promise, Retract};
    for operation in [
        Promise { id: "kept".into(), kind: "pr".into() },
        Promise { id: "dropped".into(), kind: "pr".into() },
        Retract { id: "dropped".into(), reason: "not needed".into() },
    ] {
        let value = run(Ask::promise(&operation).expect("a promise")).await;
        assert!(!matches!(value, CommandValue::Error { .. }), "{value:?}");
    }
    let convoy = convoy_reads::held(fixture.daemon.lifecycle_reads().as_ref(), &seat.convoy).expect("own convoy");
    let state = |id: &str| {
        flotilla_resources::promises::owned(&convoy.launch.promises, "work", "coder")
            .iter()
            .find(|promise| promise.id == id)
            .map(|promise| promise.state)
    };
    assert_eq!(state("kept"), Some(flotilla_resources::promises::PromiseState::Open));
    assert_eq!(state("dropped"), Some(flotilla_resources::promises::PromiseState::Retracted));
    let renamed = run(Ask::rename(&seat.convoy, "Renamed")).await;
    assert!(!matches!(renamed, CommandValue::Error { .. }), "{renamed:?}");
    let convoy = convoy_reads::held(fixture.daemon.lifecycle_reads().as_ref(), &seat.convoy).expect("own convoy");
    assert_eq!(convoy.launch.title.as_deref(), Some("Renamed"));
    // The test daemon has no session capability source; the card's verb reaches its handler,
    // which says so, as the command did.
    let card = run(Ask::capabilities(&context)).await;
    assert!(matches!(&card, CommandValue::Error { message } if message == "session capability source unavailable"), "{card:?}");
    for read in [Ask::crew(&context), Ask::contacts(&context, None), Ask::explain(&seat.convoy)] {
        let value = run(read.clone()).await;
        assert!(!matches!(value, CommandValue::Error { .. } | CommandValue::Ok), "{read:?}: {value:?}");
    }
    let stalled = run(Ask::stall(flotilla_protocol::StallReason::Decision, None, "which way?")).await;
    assert!(!matches!(stalled, CommandValue::Error { .. }), "{stalled:?}");
    let convoy = convoy_reads::held(fixture.daemon.lifecycle_reads().as_ref(), &seat.convoy).expect("own convoy");
    assert!(convoy.stalled().is_some(), "the crew's stall is recorded");

    // Its own convoy's session logs (#4960), named or not, reach their reader, which this test
    // daemon has not installed; another convoy's are refused before anything runs.
    let sibling = current_launch(&fixture.daemon, SECOND.convoy);
    for convoy in [None, Some(seat.convoy.clone())] {
        for read in [Ask::session_logs(convoy.clone()), Ask::session_log(convoy.clone(), "claude-code", "t", None)] {
            let value = run(read.clone()).await;
            assert!(
                matches!(&value, CommandValue::Error { message } if message.starts_with("session logs are not read on this host")),
                "{read:?}: {value:?}"
            );
        }
    }
    for read in [Ask::session_logs(Some(sibling.clone())), Ask::session_log(Some(sibling.clone()), "claude-code", "t", None)] {
        let called = read.from(&seat).unwrap();
        let refused = call(&fixture.guest, &claims, &called).await.expect_err("another convoy's session logs are refused");
        assert!(refused.contains("(403 unauthorized)"), "{refused}");
    }

    // Another crew's convoy, which this crew did not start, is refused before anything runs.
    let called = Ask::abandon(&sibling, "not mine").from(&seat).unwrap();
    let refused = call(&fixture.guest, &claims, &called).await.expect_err("refused");
    assert!(refused.contains("(403 unauthorized)"), "{refused}");
    assert!(refused.contains(&format!("{}: not started by this crew", called.subject)), "{refused}");
    let called = Ask::explain(&sibling).from(&seat).unwrap();
    assert!(call(&fixture.guest, &claims, &called).await.expect_err("refused").contains("not started by this crew"));
    let convoy = convoy_reads::held(fixture.daemon.lifecycle_reads().as_ref(), &sibling).expect("sibling convoy");
    assert!(!convoy.is_over(), "the refused abandon did not run");
    fixture.stop().await;
}

/// The fleet's designation and the crews' project, which message routing reads.
async fn designate_fleet(daemon: &flotilla_core::in_process::InProcessDaemon) {
    use flotilla_resources::{FleetDesignation, FleetDesignationSpec, InputMeta, Project, ProjectSpec, FLEET_DESIGNATION_NAME};
    let reads = daemon.resource_reads();
    for (name, display) in [("fleet", "Fleet"), ("flotilla", "Flotilla")] {
        reads
            .keyed::<Project>()
            .create(
                "flotilla",
                &InputMeta::builder().name(name.into()).build(),
                ProjectSpec::builder().display_name(display.into()).build(),
            )
            .await
            .expect("project");
    }
    let designation = FleetDesignationSpec {
        fleet: Some("fleet".into()),
        project: "fleet".into(),
        image_cache: None,
        homes: vec!["0".repeat(64)],
        people: Vec::new(),
    };
    reads
        .keyed::<FleetDesignation>()
        .create("flotilla", &InputMeta::builder().name(FLEET_DESIGNATION_NAME.into()).build(), designation)
        .await
        .expect("fleet designation");
}

/// A verb call of `verb` on `subject` with `params`.
fn verb_call(verb: &'static str, subject: String, params: serde_json::Value) -> crew_verbs::CrewCall {
    let serde_json::Value::Object(params) = params else { panic!("parameters are an object") };
    crew_verbs::CrewCall { verb, subject, params }
}

/// The one outcome's result of a done invocation.
fn result(invoked: flotilla_protocol::verbs::Invoked) -> serde_json::Value {
    let [outcome] = invoked.outcomes.as_slice() else { panic!("one outcome: {invoked:?}") };
    assert_eq!(outcome.status, flotilla_protocol::verbs::Status::Done, "{outcome:?}");
    outcome.result.clone().unwrap_or_default()
}

// #5002: through the forward to a real daemon, a crew sends, acknowledges and answers messages
// through the verbs, recorded as itself: its answer goes from its own seat back to the person who
// asked, and its send is from its seat, not the operator. A message to another crew's seat, and a
// send to a convoy it did not start, are refused before anything runs.
#[tokio::test]
async fn a_crew_sends_acknowledges_and_answers_messages_as_itself() {
    use flotilla_address::{Address, Kind};
    let fixture = Fixture::new(|_| Relay::AsRequested, &[OWN, SECOND]).await;
    designate_fleet(&fixture.daemon).await;
    let (own_convoy, sibling) = (current_launch(&fixture.daemon, OWN.convoy), current_launch(&fixture.daemon, SECOND.convoy));
    let own_crew = launch_of(&fixture.daemon, OWN.session);
    let claims = [("FLOTILLA_CREW_ID", own_crew.as_str())];
    let convoy = |launch: &str| crew_verbs::convoy_address(launch).expect("a convoy address");
    let primitives = fixture.daemon.message_primitives();
    let read = async |address: &Address| primitives.message(address.as_str()).await.expect("read").expect("the message is held here");
    let address = |value: &serde_json::Value, field: &str| value[field].as_str().expect("an address").parse::<Address>().expect("parses");

    // The operator asks each crew a question (the user's route to these verbs is `person_push`'s).
    let operator = flotilla_protocol::CommandCaller {
        principal_ref: flotilla_protocol::PrincipalRef::implicit_for_namespace("flotilla"),
        process: None,
        crew: None,
        host: None,
        via: None,
        session: None,
    };
    let ask = async |launch: &str, invocation: &str| {
        fixture
            .daemon
            .message_send(
                &operator,
                "flotilla",
                &flotilla_crew::verbs::MessageSend {
                    namespace: None,
                    convoy: launch.to_owned(),
                    text: "status?".into(),
                    vessel: None,
                    role: None,
                    expects_reply: true,
                    invocation: invocation.to_owned(),
                },
            )
            .await
            .expect("the operator sends")
    };
    let (to_own, to_sibling) = (ask(&own_convoy, "ask-own").await, ask(&sibling, "ask-sibling").await);
    let asked = read(&to_own).await;
    let own_seat = to_own.parent().expect("an inbox");
    assert_eq!(asked.spec().inbox, own_seat);
    assert_eq!(own_seat.get(Kind::Role), Some("coder"));
    assert!(asked.spec().sender.get(Kind::Convoy).is_none(), "the user sends from a person's role: {}", asked.spec().sender);

    // The crew acknowledges and answers its own, as itself.
    let acknowledge = |message: &Address| verb_call("message.acknowledge", message.to_string(), serde_json::json!({}));
    call(&fixture.guest, &claims, &acknowledge(&to_own)).await.expect("the crew acknowledges its message");
    let answer = |message: &Address| verb_call("message.answer", message.to_string(), serde_json::json!({"text": "green"}));
    let reply = address(&result(call(&fixture.guest, &claims, &answer(&to_own)).await.expect("the crew answers")), "reply");
    let replied = read(&reply).await;
    assert_eq!(replied.spec().sender, own_seat, "the answer is from the crew's own seat");
    assert_eq!(replied.spec().inbox, asked.spec().sender, "back to the person who asked");
    assert!(replied.spec().in_reply_to.is_some(), "it answers the question");
    let again = address(&result(call(&fixture.guest, &claims, &answer(&to_own)).await.expect("a repeat")), "reply");
    assert_eq!(again, reply, "one answer per message");

    // Another crew's message is refused before anything runs.
    for refused in [acknowledge(&to_sibling), answer(&to_sibling)] {
        let refusal = call(&fixture.guest, &claims, &refused).await.expect_err("another crew's message is refused");
        assert!(refusal.contains("(403 unauthorized)"), "{refusal}");
        assert!(refusal.contains(&format!("{to_sibling}: not addressed to this crew's seat or inbox")), "{refusal}");
    }

    // A crew's send is from its own seat; a convoy it did not start is refused.
    let tell = |launch: &str| verb_call("message.send", convoy(launch), serde_json::json!({"text": "note to self"}));
    let sent = address(&result(call(&fixture.guest, &claims, &tell(&own_convoy)).await.expect("the crew sends")), "message");
    assert_eq!(read(&sent).await.spec().sender, own_seat, "the crew sends as itself, not the operator");
    let refusal = call(&fixture.guest, &claims, &tell(&sibling)).await.expect_err("a sibling's convoy is refused");
    assert!(refusal.contains("(403 unauthorized)") && refusal.contains("not started by this crew"), "{refusal}");
    fixture.stop().await;
}

// #4201: through the forward to a real daemon, an MCP client lists as tools the verbs a crew may
// call, and its calls run as the crew its claims header names: its partial address of its own
// convoy completes under its context and its stall lands there; another crew's convoy is refused
// before anything runs, as an `isError` result naming the subject. Its claims win over the
// conversation its harness names: its calls make no second session (#5323), even where the server
// in the vessel asks for one.
#[tokio::test]
async fn an_mcp_client_in_a_vessel_calls_verbs_as_its_crew() {
    use flotilla_mcp::{
        daemon::{crew_context, resolve_context, SocketVerbs},
        server::{Caller, Conversation, Server},
    };
    let fixture = Fixture::new(|_| Relay::AsRequested, &[OWN, SECOND]).await;
    // The crews' convoys are of project `flotilla`, whose live Project the crew list reads.
    fixture
        .daemon
        .resource_reads()
        .keyed::<flotilla_resources::Project>()
        .create(
            "flotilla",
            &flotilla_resources::InputMeta::builder().name("flotilla".into()).build(),
            serde_json::from_value(serde_json::json!({"display_name": "Flotilla"})).expect("a project spec"),
        )
        .await
        .expect("the project");
    let launch = current_launch(&fixture.daemon, OWN.convoy);
    let sibling = current_launch(&fixture.daemon, SECOND.convoy);
    let claims = BTreeMap::from([("FLOTILLA_CREW_ID".to_owned(), launch_of(&fixture.daemon, OWN.session))]);
    let claims_of_crew = claims.clone();
    let verbs = SocketVerbs::new(DaemonEndpoint::Local(fixture.guest.clone()), claims);
    let caller = Caller::Crew { role: "coder".into(), convoy: launch.clone() };
    let context = resolve_context(&verbs, &caller, None).await.expect("the crew's context");
    assert_eq!(context.address, Some(crew_context(Some("flotilla"), &launch, "coder").unwrap()), "its own crew list names its project");
    let sessions = || fixture.daemon.message_primitives().sessions().live().1;
    let before = sessions();
    let conversation = || Some(Conversation { harness: "claude-code", id: "the-crews-own".into() });
    let asking = SocketVerbs::new(DaemonEndpoint::Local(fixture.guest.clone()), claims_of_crew);
    let asking = Server::new(asking, context.clone(), Caller::User).in_conversation(conversation());
    let server = Server::new(verbs, context, caller).in_conversation(conversation());
    let mut id = 0;
    let mut request = async |method: &str, params: serde_json::Value| {
        id += 1;
        let line = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        server.answer(&line).await.expect("a request is answered")
    };

    let listed = request("tools/list", serde_json::json!({})).await;
    let tools = listed["result"]["tools"].as_array().expect("tools");
    let tool = |name: &str| tools.iter().find(|tool| tool["name"] == name);
    let abandon = tool("convoy_abandon").expect("a crew may abandon what it started");
    assert_eq!(abandon["annotations"]["destructiveHint"], true);
    assert_eq!(abandon["inputSchema"]["required"], serde_json::json!(["subjects", "reason"]));
    let end = tool("convoy_end").expect("a crew may end what it started");
    assert!(end["description"].as_str().unwrap().contains("\nApplies when: .status.phase != Landed and "), "{end}");
    assert_eq!(tool("convoy_explain").expect("explain")["annotations"]["readOnlyHint"], true);
    assert!(tool("convoy_stall").is_some());
    assert!(tool("fleet_weigh").is_none(), "a verb only the user runs lists no tool for a crew");
    // A parameter is described by the verb's own words, a subject's with its address's form (#5152).
    let described = |name: &str, param: &str| {
        let schema = &tool(name).unwrap_or_else(|| panic!("no tool {name}"))["inputSchema"]["properties"][param];
        schema["description"].as_str().unwrap_or_default().to_owned()
    };
    let timeout = described("convoy_wait", "timeout");
    assert!(timeout.contains("`2m`") && timeout.contains("number of seconds") && timeout.contains("180 seconds"), "{timeout}");
    let vessel = described("convoy_resume", "vessel");
    assert!(vessel.contains("inferred when exactly one") && vessel.contains("vessel address"), "{vessel}");
    // The message verbs list from the catalog as any verb does (#5002).
    for name in ["message_send", "message_acknowledge", "message_answer"] {
        assert!(tool(name).is_some(), "{name} is a crew's tool");
    }

    let stalled = request(
        "tools/call",
        serde_json::json!({"name": "convoy_stall", "arguments": {"subject": format!("convoy:{}", launch.replace('#', "%23")), "reason": "decision", "message": "which way?"}}),
    )
    .await;
    assert_eq!(stalled["result"]["isError"], false, "{stalled}");
    let convoy = convoy_reads::held(fixture.daemon.lifecycle_reads().as_ref(), &launch).expect("own convoy");
    assert!(convoy.stalled().is_some(), "the crew's stall is recorded on its own convoy");

    let refused = request(
        "tools/call",
        serde_json::json!({"name": "convoy_abandon", "arguments": {"subjects": [format!("convoy:{}", sibling.replace('#', "%23"))], "reason": "not mine"}}),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let text = refused["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("(403 unauthorized)") && text.contains("not started by this crew"), "{text}");
    let convoy = convoy_reads::held(fixture.daemon.lifecycle_reads().as_ref(), &sibling).expect("sibling convoy");
    assert!(!convoy.is_over(), "the refused abandon did not run");

    // The tool reads a table as the crew the server states (#4345).
    let read =
        request("tools/call", serde_json::json!({"name": "table_read", "arguments": {"table": "convoys", "columns": ["home"]}})).await;
    assert_eq!(read["result"]["isError"], false, "{read}");
    assert!(read["result"]["content"][0]["text"].as_str().unwrap().contains(&sibling), "{read}");

    let explain =
        serde_json::json!({"name": "convoy_explain", "arguments": {"subjects": [format!("convoy:{}", launch.replace('#', "%23"))]}});
    let line = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": explain}).to_string();
    let explained = asking.answer(&line).await.expect("answered");
    assert_eq!(explained["result"]["isError"], false, "{explained}");
    assert_eq!(sessions(), before, "a crew has its own session, and no second");
    fixture.stop().await;
}

/// A table path read through `socket`, as the crew `claims` names or else as the socket's own caller.
async fn read_table(socket: &Path, claims: &[(&str, &str)], path: &str) -> Result<Vec<serde_json::Value>, String> {
    let stream = tokio::net::UnixStream::connect(socket).await.expect("connect");
    let claims = claims.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect();
    crew_verbs::read(stream, path, &claims, "the table read").await
}

/// The rows of `table` that `condition` keeps.
async fn rows_where(socket: &Path, claims: &[(&str, &str)], table: &str, condition: &str) -> Vec<serde_json::Value> {
    let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("where", condition).finish();
    let messages = read_table(socket, claims, &format!("/tables/{table}/rows?{query}")).await.expect("a table read");
    messages.iter().filter_map(|message| message["rows"].as_array()).flatten().cloned().collect()
}

// #4345: a crew in a vessel lists, describes, reads and follows every table, another project's rows
// with it. A caller there that no one crew answers for is refused as before.
#[tokio::test]
async fn a_crew_reads_every_table_and_an_unknown_caller_none() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let fixture = Fixture::new(|_| Relay::AsRequested, &[OWN, SECOND]).await;
    let foreign = place_crew_in(&fixture.daemon, "elsewhere", FOREIGN, "other").await;
    let own = launch_of(&fixture.daemon, OWN.session);
    let claims = [("FLOTILLA_CREW_ID", own.as_str())];
    let read = |path: &'static str| read_table(&fixture.guest, &claims, path);

    assert!(read("/tables").await.expect("the list")[0]["kinds"].as_array().is_some_and(|kinds| !kinds.is_empty()));
    assert!(read("/tables/convoys").await.expect("a description")[0]["fields"].is_array());
    let rows = rows_where(&fixture.guest, &claims, "convoys", "spec.project_ref == \"other\"").await;
    assert_eq!(rows.iter().map(|row| row["metadata.name"].as_str().unwrap()).collect::<Vec<_>>(), [foreign.as_str()]);

    let mut watch = tokio::net::UnixStream::connect(&fixture.guest).await.expect("connect");
    let stated = serde_json::json!({"FLOTILLA_CREW_ID": own});
    let ask =
        format!("GET /tables/convoys/rows?watch HTTP/1.1\r\nHost: flotilla\r\n{}: {stated}\r\n\r\n", flotilla_protocol::CREW_CLAIMS_HEADER);
    watch.write_all(ask.as_bytes()).await.expect("ask");
    let mut seen = String::new();
    let mut until = async |text: &str| {
        while !seen.contains(text) {
            let mut bytes = [0; 4096];
            let read = tokio::time::timeout(std::time::Duration::from_secs(30), watch.read(&mut bytes)).await;
            let read = read.unwrap_or_else(|_| panic!("no {text} in {seen}")).expect("read");
            assert_ne!(read, 0, "the watch ended before {text}: {seen}");
            seen.push_str(&String::from_utf8_lossy(&bytes[..read]));
        }
    };
    until("\"synced\"").await;
    let later = place_crew_in(&fixture.daemon, "elsewhere", PlacedCrew { convoy: "later", session: "later-session" }, "other").await;
    until(&later).await;

    for (label, claims) in [("no claims among two crews", &[][..]), ("a crew placed nowhere here", &[("FLOTILLA_CREW_ID", "nobody")][..])] {
        for path in ["/tables", "/tables/convoys", "/tables/convoys/rows"] {
            let refused = read_table(&fixture.guest, claims, path).await.expect_err(label);
            assert!(refused.contains("403"), "{label} {path}: {refused}");
        }
    }
    fixture.stop().await;

    let empty = Fixture::new(|_| Relay::AsRequested, &[]).await;
    let refused = read_table(&empty.guest, &[], "/tables").await.expect_err("a vessel holding no crew");
    assert!(refused.contains("403"), "{refused}");
    empty.stop().await;
}

// Behaviour (#5922): an ordinary crew lists by command the convoys the table shows it, every project's,
// with no URL's login and nothing else of the fleet. A project's own fleet stays its supervisor's, and a
// caller that no one crew answers for lists none.
#[tokio::test]
async fn a_crew_lists_the_convoys_it_reads_in_the_table() {
    let fixture = Fixture::new(|_| Relay::AsRequested, &[OWN, SECOND]).await;
    let foreign = place_crew_in(&fixture.daemon, "elsewhere", FOREIGN, "other").await;
    // Both failed: the one whose vessel still holds it is in the table, and the other leaves it.
    let (failing, _) = super::crew_session(&fixture.daemon, &fixture.environment, "failing").await;
    let spec = flotilla_resources::ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("other".into()).build();
    let gone = flotilla_engine_convoys_testkit::convoy("gone", spec, flotilla_engine_convoys_testkit::single_agent("coder"));
    let gone = admit_convoy(&fixture.daemon, gone).await;
    let mut changes = fixture.daemon.lifecycle_reads().convoys().expect("the convoys").changes();
    let reason = "unable to access 'https://crew:made-up@forge.example/team/app/': 403";
    for convoy in [&failing, &gone] {
        let launch = convoy_reads::held(fixture.daemon.lifecycle_reads().as_ref(), convoy).expect("the convoy").launch;
        fixture.daemon.convoy_engine_path().fail(&launch, "operator", reason).await.expect("fail it");
    }
    let project = flotilla_resources::InputMeta::builder().name("flotilla".into()).build();
    let projects = fixture.daemon.resource_reads().keyed::<flotilla_resources::Project>();
    let spec = serde_json::from_value(serde_json::json!({"display_name": "flotilla"})).expect("a project");
    projects.create("flotilla", &project, spec).await.expect("the crew's project");
    let own = launch_of(&fixture.daemon, OWN.session);
    let claims = [("FLOTILLA_CREW_ID", own.as_str())];
    let reads = fixture.daemon.lifecycle_reads();
    let tabled = || convoy_reads::listed(reads.as_ref()).expect("the convoys read").convoys.iter().any(|convoy| convoy.name() == gone);
    while tabled() {
        changes.recv().await.expect("a convoy's change");
    }
    let seat = Seat { convoy: current_launch(&fixture.daemon, OWN.convoy), project: Some("flotilla".into()) };
    let list = Ask::every_convoy().from(&seat).expect("the list");
    let answered = Ask::every_convoy().value(call(&fixture.guest, &claims, &list).await.expect("listed"));
    let CommandValue::FleetList(listed) = answered else { panic!("a fleet list: {answered:?}") };
    let table = rows_where(&fixture.guest, &claims, "convoys", "spec.project_ref != \"\"").await;
    let tabled: std::collections::BTreeSet<_> = table.iter().map(|row| row["metadata.name"].as_str().expect("a name")).collect();
    let named: std::collections::BTreeSet<_> = listed.rows.iter().map(|row| row.convoy_ref.as_deref().expect("of a convoy")).collect();
    assert_eq!(named, tabled);
    assert!([&foreign, &failing].into_iter().all(|convoy| named.contains(convoy.as_str())), "every project's: {named:?}");
    assert!(!named.contains(gone.as_str()), "{named:?}");
    assert!(listed.declaration_attention.is_empty() && listed.replicas.is_empty(), "{listed:?}");
    let failed = listed.rows.iter().find(|row| row.convoy_ref.as_ref() == Some(&failing)).expect("the failed convoy");
    assert!(failed.crew_state.contains("unable to access 'https://forge.example/team/app/': 403"), "{failed:?}");

    let fleet = verb_call("project.fleet", "project:flotilla".into(), serde_json::json!({}));
    let refused = call(&fixture.guest, &claims, &fleet).await.expect_err("a supervisor's");
    assert!(refused.contains("not the project's current supervisor"), "{refused}");
    call(&fixture.guest, &[("FLOTILLA_CREW_ID", "nobody")], &list).await.expect_err("a crew placed nowhere here");
    fixture.stop().await;
}

// #4345: a login in a URL is served to no one, crew or operator, in a document's cell or a text that
// quotes it, and no condition tells what was left out.
#[tokio::test]
async fn a_login_in_a_url_is_served_to_no_caller() {
    let fixture = Fixture::new(|_| Relay::AsRequested, &[OWN]).await;
    let spec = flotilla_resources::RepositorySpec::remote("https://crew:made-up@forge.example/team/app").expect("a repository");
    let repositories = fixture.daemon.resource_reads().keyed::<flotilla_resources::Repository>();
    flotilla_store::ensure_repository(&*repositories, "flotilla", &spec.key(), &spec).await.expect("the repository");
    let failure = "unable to access 'https://crew:made-up@forge.example/team/app/': 403";
    let terminals = flotilla_provisioning_testkit::TerminalsFixture::over_service(&fixture.daemon.decided_store());
    let failed = terminals.request(&flotilla_provisioning_testkit::TerminalsFixture::agent("broken", "coder", "elsewhere"));
    terminals.give_up(&failed, failure);
    let launch = launch_of(&fixture.daemon, OWN.session);
    let claims = [("FLOTILLA_CREW_ID", launch.as_str())];

    let main = fixture._sockets.socket_path("main.sock");
    for (label, socket, claims) in [("crew", &fixture.guest, &claims[..]), ("operator", &main, &[][..])] {
        let read = async |path: &str| serde_json::json!(read_table(socket, claims, path).await.expect(label)).to_string();
        let repositories = read("/tables/repository/rows").await;
        assert!(repositories.contains("https://forge.example/team/app"), "{label}: {repositories}");
        let failures = read("/tables/terminal_session/rows?values=cause_detail&sort=cause_detail").await;
        assert!(failures.contains("unable to access 'https://forge.example/team/app/': 403"), "{label}: {failures}");
        for text in [&repositories, &failures] {
            assert!(!text.contains("made-up"), "{label}: {text}");
        }
        let found = async |condition: &str| rows_where(socket, claims, "terminal_session", condition).await.len();
        assert_eq!(found(&format!("cause_detail == \"{failure}\"")).await, 0, "{label}");
        assert_eq!(
            found("cause_detail >= \"unable to access 'https://c\" && cause_detail < \"unable to access 'https://d\"").await,
            0,
            "{label}"
        );
        assert_eq!(found("cause_detail == \"unable to access 'https://forge.example/team/app/': 403\"").await, 1, "{label}");
    }
    fixture.stop().await;
}

// #5011: a crew reads the artifacts of its project, read-only: another convoy's crew of the same
// project lists an artifact and gets its bytes, its own put still lands in its own convoy, and a
// crew of another project is refused, for the list and for the get.
#[tokio::test]
async fn a_crew_reads_its_projects_artifacts_and_no_other_projects() {
    let fixture = Fixture::new(|_| Relay::AsRequested, &[OWN, SECOND]).await;
    place_crew_in(&fixture.daemon, &fixture.environment, FOREIGN, "other").await;
    for project in ["flotilla", "other"] {
        fixture
            .daemon
            .resource_reads()
            .keyed::<flotilla_resources::Project>()
            .create(
                "flotilla",
                &flotilla_resources::InputMeta::builder().name(project.into()).build(),
                serde_json::from_value(serde_json::json!({"display_name": project})).unwrap(),
            )
            .await
            .expect("project");
    }
    let (own, second, foreign) = (
        [("FLOTILLA_TERMINAL_SESSION", OWN.session)],
        [("FLOTILLA_TERMINAL_SESSION", SECOND.session)],
        [("FLOTILLA_TERMINAL_SESSION", FOREIGN.session)],
    );
    let seat = |of: &str, project: &str| Seat { convoy: current_launch(&fixture.daemon, of), project: Some(project.into()) };
    let body = "# review\nExact bytes, \u{e9}\n";
    let evidence = fixture._home.path().join("evidence.md");
    std::fs::write(&evidence, body).expect("evidence");
    let put = |seat: &Seat| crew_verbs::artifact_put(seat, "review-round", "round-1", &Default::default(), "text/markdown", &evidence);
    let answer = |invoked| crew_verbs::response(invoked);
    let Response::ArtifactPut { address, .. } =
        answer(call(&fixture.guest, &own, &put(&seat(OWN.convoy, "flotilla")).unwrap()).await.unwrap()).unwrap()
    else {
        panic!("a put answers its address")
    };

    // The crew of another convoy of the project lists it, and gets identical bytes.
    let second_seat = seat(SECOND.convoy, "flotilla");
    let list = crew_verbs::project_artifacts(&second_seat, Some("flotilla"), None, Some("review-round"), None).unwrap();
    let Response::ArtifactList { items } = answer(call(&fixture.guest, &second, &list).await.unwrap()).unwrap() else {
        panic!("a listing")
    };
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(format!("artifact/{}", items[0]["metadata"]["name"].as_str().unwrap()), address);
    let fetched = fixture._home.path().join("fetched.md");
    let get = crew_verbs::artifact_get(&second_seat, &address, &fetched).unwrap();
    assert!(matches!(answer(call(&fixture.guest, &second, &get).await.unwrap()), Ok(Response::ArtifactGet { .. })));
    assert_eq!(std::fs::read(&fetched).unwrap(), body.as_bytes());

    // It names the convoy as `convoy explain` takes it, and a name of no convoy is refused by
    // that name, not answered with an empty listing (#5864).
    let named = |seat: &Seat, convoy: &str| crew_verbs::project_artifacts(seat, None, Some(convoy), None, None).unwrap();
    for name in ["own@flotilla", "own", &current_launch(&fixture.daemon, OWN.convoy)] {
        let listed = answer(call(&fixture.guest, &second, &named(&second_seat, name)).await.unwrap());
        assert!(matches!(&listed, Ok(Response::ArtifactList { items }) if items.len() == 1), "{name}: {listed:?}");
    }
    let missing = answer(call(&fixture.guest, &second, &named(&second_seat, "missing@flotilla")).await.unwrap());
    assert_eq!(missing.unwrap_err(), "no convoy matches `missing@flotilla`");

    // Its put still lands only in its own convoy.
    let Response::ArtifactPut { address: second_address, .. } =
        answer(call(&fixture.guest, &second, &put(&second_seat).unwrap()).await.unwrap()).unwrap()
    else {
        panic!("a put answers its address")
    };
    let artifacts = fixture.daemon.resource_reads().listed::<flotilla_resources::Artifact>().local("flotilla").await.expect("artifacts");
    let convoy_of = |address: &str| {
        let name = address.strip_prefix("artifact/").unwrap();
        artifacts.iter().find(|artifact| artifact.metadata.name == name).expect("stored").spec.convoy.clone()
    };
    assert_eq!(convoy_of(&second_address), second_seat.convoy);
    assert_eq!(convoy_of(&address), current_launch(&fixture.daemon, OWN.convoy));

    // A crew of another project is refused: it lists its own project only, gets nothing of
    // this one's, and cannot name this project.
    let foreign_seat = seat(FOREIGN.convoy, "other");
    let list = crew_verbs::project_artifacts(&foreign_seat, Some("other"), None, None, None).unwrap();
    let Response::ArtifactList { items } = answer(call(&fixture.guest, &foreign, &list).await.unwrap()).unwrap() else {
        panic!("a listing")
    };
    assert!(items.is_empty(), "{items:?}");
    let theirs = answer(call(&fixture.guest, &foreign, &named(&foreign_seat, "own@flotilla")).await.unwrap());
    let refused = theirs.expect_err("another project's convoy is refused");
    assert!(refused.contains("outside this crew's project"), "{refused}");
    let named = crew_verbs::project_artifacts(&foreign_seat, Some("flotilla"), None, None, None).unwrap();
    let refused = call(&fixture.guest, &foreign, &named).await.expect_err("another project's listing is refused");
    assert!(refused.contains("(403 unauthorized)") && refused.contains("not this crew's project"), "{refused}");
    let stolen = fixture._home.path().join("stolen.md");
    let get = crew_verbs::artifact_get(&foreign_seat, &address, &stolen).unwrap();
    let refused = answer(call(&fixture.guest, &foreign, &get).await.unwrap()).expect_err("another project's artifact is refused");
    assert!(refused.contains("outside this crew's project"), "{refused}");
    assert!(!stolen.exists());
    fixture.stop().await;
}

// #3618 mutation check: routing the forward to the main socket instead of the
// vessel's environment socket makes the "not crew-scoped is refused" scenario fail: the main
// socket answers no request a vessel's client sends there.
#[tokio::test]
async fn forward_to_the_main_socket_fails_the_refusal_scenario() {
    let fixture = Fixture::new(|main| Relay::MainSocket(main.to_path_buf()), &[OWN]).await;
    let error = non_crew_requests_refused(&fixture, &fixture.guest).await.expect_err("the main socket refuses no request");
    assert!(error.contains("request 1 was not refused"), "{error}");
    fixture.stop().await;
}
