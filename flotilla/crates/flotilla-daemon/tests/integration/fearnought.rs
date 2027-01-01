//! A crew agent run as a conversation of its vessel's Fearnought server (#4531): the real server
//! and its test feeder on a host-direct vessel, through the daemon's production paths.

use crate::text;
use flotilla_resources::convoy_reads::ConvoyRead;
use std::time::Duration;

use flotilla_daemon_testkit::{
    daemon::TestDaemon,
    fearnought::{binaries, control_socket, older_fearnought, opencode_loads_fail, opencode_starts, OneSocket, ProbeAnswer, CLAUDE},
};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FEEDER_FULFILMENT_KIND, FLEET_PROJECT};
use flotilla_environment::environment::dummy::AGENT_HELLO;
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction, CrewCommandContext};
use flotilla_resources::DispatchWeightsSpec;
use flotilla_session_log_shipper::Generation;
use tender_types::{api::PublicationEntry, Availability};
use tokio::sync::watch;

use crate::{
    dummy_accounts::declare,
    host_direct_kind, lines,
    moved_crews::{down_for_a_week, status, tell},
    session_logs::shipped_log,
};

/// Starts a convoy of the coder mix on `kind`, its coder chosen as `choice`.
async fn start(daemon: &TestDaemon, name: &str, kind: &str, choice: &str) -> CommandValue {
    let mut start = flotilla_dummy_fleet::catalog::dispatch(name, CrewMix::Coder.workflow_name(), kind);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.agent_overrides = vec![choice.parse().expect("the dummy harness declares it")];
    daemon.execute(start).await
}

/// What a probe of the host's PATH answers, first `answer`.
pub(crate) fn probe(answer: ProbeAnswer) -> (watch::Sender<ProbeAnswer>, watch::Receiver<ProbeAnswer>) {
    watch::channel(answer)
}

/// The vessels' Fearnought servers Tender lists available.
async fn servers(daemon: &TestDaemon) -> Vec<PublicationEntry> {
    let publications = daemon.publications().await.into_iter();
    publications
        .filter(|entry| entry.publication.label.0 == "agent-view" && entry.publication.availability == Availability::Available)
        .collect()
}

/// Waits, in virtual time, until `done` holds of the servers Tender lists.
pub(crate) async fn servers_until(daemon: &TestDaemon, what: &str, done: impl Fn(&[PublicationEntry]) -> bool) -> Vec<PublicationEntry> {
    for _ in 0..600 {
        let listed = servers(daemon).await;
        if done(&listed) {
            return listed;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("{what}: Tender lists {:?}", servers(daemon).await);
}

// The fleet release puts `fearnought` on a host's PATH without its feeders (#5411): such a host's
// own vessels are still refused a role fed to Fearnought, for the reason a host without it gives,
// and one with the feeders too takes it.
#[tokio::test(start_paused = true)]
async fn a_host_takes_an_sdk_role_only_with_the_feeders_beside_the_server() {
    for feeders in [false, true] {
        let daemon = TestDaemon::builder()
            .host_direct(true)
            .fearnought(true)
            .feeders(feeders)
            .claude_code(probe(ProbeAnswer::Found).1)
            .start()
            .await;
        // Claude Code's crews need a subscription; without one the refusal is another.
        declare(&daemon, DispatchWeightsSpec::builtin()).await;
        let kind = host_direct_kind(&daemon).await;
        match start(&daemon, "sdk", &kind, "coding=claude-code:opus:sdk").await {
            CommandValue::ConvoyStarted { .. } if feeders => {}
            CommandValue::Error { message } if !feeders => {
                assert!(message.contains(&format!("{kind}: uncovered `tool:fearnought`")), "{message}")
            }
            answer => panic!("with feeders: {feeders}: {answer:?}"),
        }
    }
}

// A role chosen as `dummy:feeder` starts its vessel's Fearnought server for its first feeder and
// is published in its vessel's scope; its feeder runs as a Process of the role's AgentSession,
// whose thread is the one the launch chose and whose harness is the feeder's. Ending the convoy
// stops the feeder; its server, its last feeder gone, stops and is withdrawn.
#[tokio::test(start_paused = true)]
async fn a_feeder_starts_its_vessels_server_on_demand_and_the_last_one_gone_stops_it() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "fed", &kind, "coding=dummy:feeder").await;
    let CommandValue::ConvoyStarted { .. } = &started else { panic!("the feeder convoy was refused: {started:?}") };
    let convoy = daemon.convoys().into_iter().find(|convoy| convoy.role().starts_with("fed")).expect("convoy");
    let convoy = convoy.launch.name;

    let running = daemon.wait_row("the coder's feeder running", "process", "", |row| text(row, "state") == "Realised").await;
    assert_eq!((text(&running, "harness"), text(&running, "shape"), text(&running, "kind")), ("dummy", "feeder", "Feeder"));
    let session = text(&running, "agent_session").to_owned();
    let identified = daemon
        .wait_row("the coder's AgentSession identified", "agent_session", "", |row| {
            text(row, "resource.name") == running.get("resource.name").and_then(serde_json::Value::as_str).unwrap_or_default()
                && !text(row, "thread_id").is_empty()
        })
        .await;
    assert_eq!(text(&identified, "harness"), "dummy");
    assert!(!session.is_empty());
    let published = servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
    let server = &published[0];
    assert!(server.publication.id.scope.is_vessel(), "{server:?}");
    assert_eq!(server.publication.id.name, "agent-view/fearnought");
    assert!(server.endpoint.as_deref().is_some_and(std::path::Path::exists), "its socket is there: {server:?}");
    assert!(daemon.rows("terminal_session", "").await.iter().all(|row| text(row, "role") != "coder"), "the coder runs in no terminal");

    let abandoned = daemon.execute(CommandAction::ConvoyAbandon { namespace: None, name: convoy, reason: "done".into() }).await;
    assert!(matches!(abandoned, CommandValue::ConvoyAbandoned { .. }), "{abandoned:?}");
    daemon.wait_row("the feeder released", "process", "", |row| text(row, "state") == "Gone" && text(row, "ending") == "Released").await;
    let socket = server.endpoint.clone().expect("a socket");
    servers_until(&daemon, "the server withdrawn", |listed| listed.is_empty()).await;
    socket_gone(&socket, "the server stopped and its directory went").await;
}

// A feeder's session is described truthfully (#4598): with no terminal, its Attach command is
// unreachable and says why, and its running feeder's conversation, its thread observed, gives no
// reason it could not be opened.
#[tokio::test(start_paused = true)]
async fn a_feeders_session_is_described_with_no_terminal_and_an_open_conversation() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "described", &kind, "coding=dummy:feeder").await;
    let CommandValue::ConvoyStarted { .. } = &started else { panic!("the feeder convoy was refused: {started:?}") };

    let running = daemon
        .wait_row("the coder's feeder running, its thread observed", "process", "", |row| {
            text(row, "state") == "Realised" && !text(row, "thread").is_empty()
        })
        .await;
    assert!(running.get("unreachable").is_none_or(serde_json::Value::is_null), "{running:?}");
    let name = text(&running, "resource.name");
    let sessions = daemon.rows("agent_session", "").await;
    let session = sessions.iter().find(|row| text(row, "resource.name") == name).expect("the feeder's session");
    assert!(session.get("attachable").is_none_or(serde_json::Value::is_null), "{session:?}");
    assert_eq!(text(session, "unattachable"), "this session has no terminal");
}

// A feeder freshly started, slow to declare its thread as one loading its harness's SDK is, takes
// its brief as its conversation's first run: the brief, under the feeder's id, and its agent's
// answer are its thread's first turn.
#[tokio::test(start_paused = true)]
async fn a_freshly_started_feeder_takes_its_brief_as_its_first_run() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "brief", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let running = daemon.wait_row("the coder's feeder running", "process", "", |row| text(row, "state") == "Realised").await;
    let session = text(&running, "resource.name").to_owned();
    let identified = daemon
        .wait_row("the coder's AgentSession identified", "agent_session", "", |row| {
            text(row, "resource.name") == session && !text(row, "thread_id").is_empty()
        })
        .await;
    let thread = text(&identified, "thread_id").to_owned();
    let socket =
        servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await[0].endpoint.clone().expect("a socket");

    let page = ask(&socket, reqwest::Method::GET, &format!("/threads/{thread}/events?before={}&limit=500", u64::MAX), None).await;
    let events = page["events"].as_array().expect("events");
    let turn: Vec<_> = events.iter().skip_while(|event| event["type"] != "RunStarted").collect();
    let briefed = |event: &&serde_json::Value| event["messageId"].as_str().is_some_and(|id| id.ends_with("-brief"));
    assert!(
        turn.iter().any(|event| event["type"] == "TextMessageStart" && event["role"] == "user" && briefed(event)),
        "the brief opens the first run: {events:?}"
    );
    assert!(
        turn.iter().any(|event| event["delta"].as_str().is_some_and(|delta| delta.starts_with("echo: "))),
        "the agent answers it: {events:?}"
    );
}

// Behaviour (#4851 D7): a crew of a Project bound at subpaths of its repository is started with a
// brief naming each subpath with its path in the checkout. The brief read here is the one its
// feeder's conversation opens with: admission's brief artifact, as the launch delivers it.
#[tokio::test(start_paused = true)]
async fn a_crew_of_a_project_bound_at_subpaths_is_briefed_with_each_subpaths_path() {
    use flotilla_resources::{Forge, Project, ProjectRepositoryRole, ProjectRepositorySpec};

    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let forge_url = daemon.get::<Forge>(flotilla_dummy_fleet::catalog::DUMMY_FORGE_ID).await.expect("dummy forge").spec.https_url;
    let repository = flotilla_dummy_fleet::catalog::repository(&flotilla_dummy_fleet::catalog::forge(&forge_url)).expect("repository");
    let declared = flotilla_resources::ProjectSpec::builder()
        .display_name("Monorepo".to_string())
        .default_workflow_ref(CrewMix::Coder.workflow_name().to_string())
        .repositories(vec![ProjectRepositorySpec {
            charter_store: None,
            repo: repository.key(),
            alias: Some("mono".into()),
            roles: std::collections::BTreeSet::from([ProjectRepositoryRole::Code]),
            subpath: None,
            subpaths: vec!["drydock".into(), "services/api".into()],
            default_branch: Some("main".into()),
        }])
        .build();
    daemon.apply::<Project>("mono", declared).await;
    let kind = host_direct_kind(&daemon).await;
    let mut start = flotilla_dummy_fleet::catalog::dispatch("subpaths", CrewMix::Coder.workflow_name(), &kind);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.project_ref = "mono".into();
    intent.agent_overrides = vec!["coding=dummy:feeder".parse().expect("the dummy harness declares it")];
    let started = daemon.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let running = daemon.wait_row("the coder's feeder running", "process", "", |row| text(row, "state") == "Realised").await;
    let session = text(&running, "resource.name").to_owned();
    let identified = daemon
        .wait_row("the coder's AgentSession identified", "agent_session", "", |row| {
            text(row, "resource.name") == session && !text(row, "thread_id").is_empty()
        })
        .await;
    let thread = text(&identified, "thread_id").to_owned();
    let socket =
        servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await[0].endpoint.clone().expect("a socket");

    let page = ask(&socket, reqwest::Method::GET, &format!("/threads/{thread}/events?before={}&limit=500", u64::MAX), None).await;
    let events = page["events"].as_array().expect("events");
    let brief_id = events
        .iter()
        .find(|event| event["type"] == "TextMessageStart" && event["role"] == "user")
        .and_then(|event| event["messageId"].as_str())
        .expect("the brief opens the thread")
        .to_owned();
    let brief = events
        .iter()
        .filter(|event| event["type"] == "TextMessageContent" && event["messageId"] == brief_id.as_str())
        .filter_map(|event| event["delta"].as_str())
        .collect::<String>();
    assert!(
        brief.contains(
            "Project subpaths `drydock` (`./drydock`), `services/api` (`./services/api`): the checkout holds the whole repository"
        ),
        "the delivered brief names each subpath's path: {brief}"
    );
}

// A feeder that exits before it declares its thread fails its launch with its exit and what it
// wrote last, which its Process and its convoy carry.
#[tokio::test(start_paused = true)]
async fn a_feeder_that_exits_at_start_fails_with_its_exit_and_last_output() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    // The test feeder serves no model, so it refuses one and exits.
    let started = start(&daemon, "dies", &kind, "coding=dummy:no-model:feeder").await;
    let CommandValue::ConvoyStarted { name: convoy, .. } = started else { panic!("the convoy was refused: {started:?}") };
    let said = |message: &str| message.contains("exit status: 2") && message.contains("test feeder: unknown argument --model");
    daemon
        .wait_row("the feeder's launch failed", "process", "", |row| text(row, "state") == "GaveUp" && said(text(row, "cause_detail")))
        .await;
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(flotilla_daemon_testkit::daemon::NAMESPACE.into()), name: convoy };
    let mut explained = None;
    for _ in 0..600 {
        let CommandValue::ConvoyExplanation(explanation) = daemon.execute(explain.clone()).await else { panic!("an explanation") };
        if explanation.message.as_deref().is_some_and(said) {
            return;
        }
        explained = Some(explanation.message);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("the convoy failed with the feeder's exit and output: {explained:?}");
}

// A look at a vessel's Fearnought server that gets no answer is no proof that the server is gone:
// while neither its socket nor the command that asks after its process answers, its feeder and the
// crew stay, and the feeder still runs when the vessel answers again.
#[tokio::test(start_paused = true)]
async fn a_feeder_outlives_a_look_at_its_server_that_gets_no_answer() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let started = start(&daemon, "unseen", DUMMY_FEEDER_FULFILMENT_KIND, "coding=dummy:feeder").await;
    let CommandValue::ConvoyStarted { .. } = &started else { panic!("the feeder convoy was refused: {started:?}") };
    let running = daemon.wait_row("the coder's feeder running", "process", "", |row| text(row, "state") == "Realised").await;
    let (feeder, environment) = (text(&running, "resource.name").to_owned(), text(&running, "environment").to_owned());
    let published = servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
    let socket = published[0].endpoint.clone().expect("a socket");
    let sockets = [control_socket(&socket), socket];
    let hidden = |socket: &std::path::Path| std::path::PathBuf::from(format!("{}-hidden", socket.display()));

    sockets.iter().for_each(|socket| std::fs::rename(socket, hidden(socket)).expect("hide a socket"));
    assert!(daemon.vendor().fail_commands(&environment, "kill -0", u64::MAX), "{running:?}");
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let state = async |when: &str| {
        let rows = daemon.rows("process", "").await;
        let row = rows.iter().find(|row| text(row, "resource.name") == feeder).unwrap_or_else(|| panic!("{when}: {rows:?}"));
        assert_eq!(text(row, "state"), "Realised", "{when}: {row:?}");
    };
    state("while nothing answers").await;

    sockets.iter().for_each(|socket| std::fs::rename(hidden(socket), socket).expect("restore a socket"));
    assert!(daemon.vendor().fail_commands(&environment, "", 0));
    tokio::time::sleep(Duration::from_secs(60)).await;
    state("answered again").await;
}

// The log of a server whose feeder failed, the feeder's stderr with the server's own, is kept as an
// artifact of the feeder's convoy, which its explanation lists, before the server and its
// directory go.
#[tokio::test(start_paused = true)]
async fn a_failed_feeders_server_log_is_kept_as_an_artifact_of_its_convoy() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "kept", &kind, "coding=dummy:no-model:feeder").await;
    let CommandValue::ConvoyStarted { name: convoy, .. } = started else { panic!("the convoy was refused: {started:?}") };
    let record = daemon.convoys().into_iter().find(|record| record.role() == "kept").expect("convoy");
    daemon.wait_row("the feeder's launch failed", "process", "", |row| text(row, "state") == "GaveUp").await;
    let kept = daemon
        .wait::<flotilla_resources::Artifact>("the server's log kept", |artifact| {
            artifact.spec.convoy == record.launch.name && artifact.spec.kind == "server-log"
        })
        .await;
    assert_eq!((kept.spec.producer.as_str(), kept.spec.media_type.as_str()), ("fearnought", "text/plain"));
    assert!(kept.spec.size > 0, "{kept:?}");
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(flotilla_daemon_testkit::daemon::NAMESPACE.into()), name: convoy };
    let CommandValue::ConvoyExplanation(explained) = daemon.execute(explain).await else { panic!("an explanation") };
    assert!(explained.artifacts.iter().any(|artifact| artifact.kind == "server-log"), "{:?}", explained.artifacts);
    servers_until(&daemon, "the server stopped and withdrawn", |listed| listed.is_empty()).await;
}

// A role in the terminal shape, on a host that could run feeders, runs as it does without them:
// its vessel starts no Fearnought server and holds no Process, and Tender lists no server.
#[tokio::test(start_paused = true)]
async fn a_tui_role_starts_no_server() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "tui", &kind, "coding=dummy").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    daemon.wait_row("the coder's terminal running", "terminal_session", "", |row| text(row, "state") == "Realised").await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert!(daemon.rows("process", "").await.is_empty(), "no feeder Process");
    assert!(servers(&daemon).await.is_empty(), "no Fearnought server published");
}

/// Waits, in virtual time, until the server's socket is gone with its directory.
async fn socket_gone(socket: &std::path::Path, what: &str) {
    for _ in 0..600 {
        if !socket.exists() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("{what}: {} is still there", socket.display());
}

/// Ends feeder `id` on the server whose conversations are at `socket`, as its own exit would.
pub(crate) async fn stop_feeder(socket: &std::path::Path, id: &str) {
    use flotilla_provider_runtime::{ChannelLabel, HttpClient, ReqwestHttpClient};
    let client = ReqwestHttpClient::local(&control_socket(socket)).expect("a client");
    let request = reqwest::Request::new(reqwest::Method::DELETE, format!("http://fearnought/feeders/{id}").parse().expect("url"));
    // The server is another process: the runtime waits on it as its own work.
    let _busy = rigging_process::busy::busy();
    let response = client.execute(request, &ChannelLabel::Default).await.expect("the server answers");
    assert!(response.status().is_success(), "{}", response.status());
}

// A conversation of a feeder: its Process row is a facet of its AgentSession carrying its vessel's
// server's publication and the thread; its agent's activity follows the thread's status document,
// Idle once its brief's run ends; and a crew's handoff reaches a feeder crew as a run of its
// thread, its message settled to the feeder's session.
#[tokio::test(start_paused = true)]
async fn a_feeders_conversation_is_a_facet_follows_its_status_and_takes_messages_as_runs() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let mut start = flotilla_dummy_fleet::catalog::dispatch("talk", CrewMix::CoderReviewer.workflow_name(), &kind);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.agent_overrides = vec!["coding=dummy:feeder".parse().expect("the dummy harness declares it")];
    let started = daemon.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let convoy = daemon.convoys().into_iter().find(|convoy| convoy.role().starts_with("talk")).expect("convoy");
    let convoy = convoy.launch.name;
    let of_role =
        |role: &'static str| move |row: &Row| text(row, "launch_of").ends_with(&format!("-{role}")) && text(row, "state") == "Realised";

    let coder = daemon.wait_row("the coder's feeder running", "process", "", of_role("coder")).await;
    let session = text(&coder, "resource.name").to_owned();
    let vessel = text(&coder, "holder").strip_prefix("vessel:").expect("held for its vessel").to_owned();
    let idle = daemon
        .wait_row("the coder idle after its brief", "agent_session", "", |row| {
            text(row, "resource.name") == session && text(row, "activity") == "Idle" && text(row, "activity_cause") == "fearnought"
        })
        .await;
    let thread = text(&idle, "thread_id").to_owned();
    let facet = daemon.wait_row("the coder's conversation facet", "process", "", |row| text(row, "resource.name") == session).await;
    assert_eq!(
        ["scope", "name", "label", "thread", "openable"].map(|column| text(&facet, column).to_owned()),
        [format!("vessel/{vessel}"), "agent-view/fearnought".into(), "agent-view".into(), thread, "Realised".into()],
    );

    let context = flotilla_protocol::query::CrewCommandContext {
        namespace: Some(flotilla_daemon_testkit::daemon::NAMESPACE.into()),
        convoy: Some(convoy),
        vessel_ref: Some(vessel),
        role: Some("coder".into()),
        ..Default::default()
    };
    let handoff = CommandAction::CrewHandoff {
        context,
        target: "reviewer".into(),
        message: "Review this.".into(),
        carries: Vec::new(),
        reassign: Vec::new(),
    };
    let handed = daemon.execute(handoff).await;
    assert!(!matches!(handed, CommandValue::Error { .. }), "{handed:?}");
    let reviewer = daemon.wait_row("the reviewer's feeder running", "process", "", of_role("reviewer")).await;
    let reviewer = text(&reviewer, "resource.name").to_owned();
    daemon
        .wait_row("the handoff settled to the reviewer's session", "message", "", |row| {
            text(row, "state") == "Settled" && text(row, "receiver_id") == reviewer
        })
        .await;
}

/// A Fearnought server of the locked commit, on a socket of its own, in a process group of its own
/// with its feeders and what they start, all ended when dropped.
struct Server(std::process::Child);

impl Server {
    fn start(binary: &std::path::Path, socket: &std::path::Path) -> Self {
        use std::os::unix::process::CommandExt;
        Self(
            std::process::Command::new(binary)
                .arg("serve")
                .arg("--socket")
                .arg(socket)
                .arg("--control-socket")
                .arg(control_socket(socket))
                .process_group(0)
                .spawn()
                .expect("the server starts"),
        )
    }
}

impl Drop for Server {
    // The group, as a server ending leaves its feeders' own children running.
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill").args(["-KILL", "--", &format!("-{}", self.0.id())]).status();
        let _ = self.0.wait();
    }
}

pub(crate) async fn ask(
    socket: &std::path::Path,
    method: reqwest::Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> serde_json::Value {
    let (status, answer) = answered(socket, method, path, body).await;
    assert!(status.is_success(), "{path}: {status} {}", String::from_utf8_lossy(&answer));
    serde_json::from_slice(&answer).expect("a JSON answer")
}

async fn answered(
    socket: &std::path::Path,
    method: reqwest::Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> (reqwest::StatusCode, Vec<u8>) {
    use flotilla_provider_runtime::{ChannelLabel, HttpClient, ReqwestHttpClient};
    let client = ReqwestHttpClient::local(socket).expect("a client");
    let mut request = reqwest::Request::new(method, format!("http://fearnought{path}").parse().expect("url"));
    if let Some(body) = body {
        request.headers_mut().insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
        *request.body_mut() = Some(serde_json::to_vec(&body).expect("json").into());
    }
    // The server is another process: the runtime waits on it as its own work.
    let _busy = rigging_process::busy::busy();
    let response = client.execute(request, &ChannelLabel::Default).await.expect("the server answers");
    (response.status(), response.body().to_vec())
}

// The Codex connector's app-server shape runs on a real Fearnought server through Fearnought's
// Codex feeder, here starting its fake app-server: the feeder declares the thread the app-server
// picked, a run given to that thread in a mode the feeder declares is taken, and the agent answers
// in the thread.
#[tokio::test]
#[ignore = "needs Node 22 (the Codex feeder's WebSocket), which CI's Test job does not install yet"]
async fn the_codex_app_server_shape_declares_its_thread_and_takes_runs() {
    use flotilla_agent_connector::{LaunchRequest, Launcher, ShapeId};
    use flotilla_connector_codex::{Codex, APP_SERVER_SHAPE};

    let dir = flotilla_test_support::TestSocketDir::new();
    // The server makes its socket's directory, private.
    let socket = dir.path().join("f").join("s");
    let binary = flotilla_daemon_testkit::fearnought::binaries().iter().find(|(name, _)| name == "fearnought").expect("built").1.clone();
    let _server = Server::start(&binary, &socket);
    for _ in 0..200 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let request = LaunchRequest { cwd: dir.path().display().to_string(), autonomous: true, ..LaunchRequest::default() };
    let plan = Codex.launch(&ShapeId::new(APP_SERVER_SHAPE), &request).expect("app-server launches");
    assert_eq!(plan.thread, None, "the app-server picks the thread");
    let feeders = flotilla_daemon_testkit::fearnought::feeders().join("codex");
    // The image's `fearnought-codex-feeder` wrapper, with the fake app-server as Codex.
    let argv: Vec<String> = ["node".to_owned(), feeders.join("codex-feeder.mjs").display().to_string()]
        .into_iter()
        .chain(plan.args)
        .chain(["--codex".to_owned(), feeders.join("fake-codex.mjs").display().to_string()])
        .collect();
    let started =
        ask(&control_socket(&socket), reqwest::Method::POST, "/feeders", Some(serde_json::json!({ "argv": argv, "cwd": request.cwd })))
            .await;
    let id = started["id"].as_u64().expect("a feeder id");

    let mut entry = serde_json::Value::Null;
    for _ in 0..400 {
        let listed = ask(&control_socket(&socket), reqwest::Method::GET, "/feeders", None).await;
        entry = listed.as_array().and_then(|feeders| feeders.iter().find(|feeder| feeder["id"] == id).cloned()).unwrap_or_default();
        if entry["threads"].get(0).is_some() && entry["state"] == "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let thread = entry["threads"][0]["threadId"].as_str().unwrap_or_else(|| panic!("a declared thread: {entry}")).to_owned();
    let modes = entry["capabilities"]["modes"].as_array().cloned().unwrap_or_default();
    let mode = ["queue", "steer"].into_iter().find(|mode| modes.iter().any(|offered| offered == mode));

    let (woken, mut wakes) = tokio::sync::mpsc::unbounded_channel();
    let endpoint = fearnought_client::Endpoint::open(&fearnought_client::Route::Local(socket.clone())).expect("an endpoint");
    let watch = endpoint.watch(
        &thread,
        std::sync::Arc::new(move || {
            let _ = woken.send(());
        }),
    );
    let mut input = serde_json::json!({ "messages": [{ "id": "m1", "role": "user", "content": "hello" }] });
    if let Some(mode) = mode {
        input["mode"] = serde_json::Value::from(mode);
    }
    ask(&socket, reqwest::Method::POST, &format!("/threads/{thread}/run"), Some(input)).await;
    let answered = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            wakes.recv().await.expect("the watch wakes");
            let answer = watch.take().any(|update| {
                matches!(update, fearnought_client::Update::Event(conversation_events::Event::TextMessageContent(content)) if content.delta.contains("echo: hello"))
            });
            if answer {
                return;
            }
        }
    })
    .await;
    assert!(answered.is_ok(), "the agent answers the run in its thread");
}

/// The launch-progress attention of the convoy whose role starts with `role`, after the launch
/// bound has passed in virtual time.
async fn launch_attention_after_the_bound(daemon: &TestDaemon, role: &str) -> Option<String> {
    tokio::time::sleep(Duration::from_secs(20 * 60)).await;
    let convoys = daemon.convoys();
    let convoy = convoys.into_iter().find(|convoy| convoy.role().starts_with(role)).expect("convoy");
    convoy.attention().filter(|attention| attention.source == "launch-progress").map(|attention| attention.reason.clone())
}

// A crew run as a feeder runs in no terminal: once its feeder runs, its AgentSession identified
// with the thread it declared, its launch has progressed, however long the bound has passed.
#[tokio::test(start_paused = true)]
async fn a_running_feeder_is_no_launch_stall() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "live", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let running = daemon.wait_row("the coder's feeder running", "process", "", |row| text(row, "state") == "Realised").await;
    daemon
        .wait_row("the coder's AgentSession identified", "agent_session", "", |row| {
            text(row, "resource.name") == text(&running, "resource.name") && !text(row, "thread_id").is_empty()
        })
        .await;
    assert_eq!(launch_attention_after_the_bound(&daemon, "live").await, None);
}

/// The phase of the coder's work in convoy `convoy`.
fn coder_phase(convoy: &ConvoyRead) -> Option<flotilla_resources::CrewWorkPhase> {
    let crew = convoy.crew.values().find_map(|roles| roles.get("coder"))?;
    Some(crew.phase)
}

/// Ends the Fearnought server whose socket is `socket`, as a crashed server ends: its process id
/// is recorded beside its socket.
async fn kill_server(socket: &std::path::Path) {
    let pid = std::fs::read_to_string(socket.with_file_name("pid")).expect("the server's process id");
    // The kill is another process: the runtime waits on it as its own work.
    let _busy = rigging_process::busy::busy();
    let killed = std::process::Command::new("kill").arg(pid.trim()).status().expect("kill runs");
    assert!(killed.success(), "the server is killed");
}

// Behaviour (#4622): a seat run as a feeder reads as a terminal seat does: Working once its feeder
// runs, and Interrupted once its feeder is lost with its vessel's server while it is wanted running.
#[tokio::test(start_paused = true)]
async fn a_feeder_seat_reads_working_then_interrupted_when_its_server_is_lost() {
    use flotilla_resources::CrewWorkPhase;
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "seat", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let ours = |convoy: &ConvoyRead| convoy.role().starts_with("seat");
    daemon.wait_convoy("the coder Working", |convoy| ours(convoy) && coder_phase(convoy) == Some(CrewWorkPhase::Working)).await;
    let socket =
        servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await[0].endpoint.clone().expect("a socket");

    let interrupted =
        daemon.wait_convoy("the coder Interrupted", |convoy| ours(convoy) && coder_phase(convoy) == Some(CrewWorkPhase::Interrupted));
    tokio::join!(interrupted, kill_server(&socket));
}

// Behaviour (#4742, #5410): a feeder whose vessel's server is lost, or that exits on its own, with
// whatever status and however often, while its crew is wanted running, is relaunched as a
// terminal's agent is, and continues its crew's conversation: the new launch resumes the thread its
// first launch ran, its AgentSession is identified with that thread, and its seat reads Working
// again.
#[tokio::test(start_paused = true)]
async fn a_feeder_that_ended_is_relaunched_and_continues_its_thread() {
    use flotilla_resources::CrewWorkPhase;
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let fed = Fed::start(&daemon, "continued", &kind).await;
    let (mut launch, mut feeder) = (fed.session.clone(), fed.feeder.clone());
    // The server is killed; the feeder is stopped; it crashes in a later turn. Its agent worked before
    // each exit, so more of them in a row than an agent that does nothing is allowed end nothing.
    for ending in ["server lost", "stopped", "crashed", "crashed", "crashed"] {
        let relaunched = daemon.wait_row("the coder's feeder relaunched", "process", "", |row| {
            text(row, "state") == "Realised" && !text(row, "resource.name").is_empty() && text(row, "resource.name") != launch
        });
        let end = async {
            match ending {
                "server lost" => kill_server(&fed.socket).await,
                "stopped" => stop_feeder(&fed.socket, &feeder).await,
                _ => drop(fed.resume(&daemon, "exit 1").await),
            }
        };
        let (relaunched, ()) = tokio::join!(relaunched, end);
        launch = text(&relaunched, "resource.name").to_owned();
        feeder = text(&relaunched, "identity").to_owned();
        let continued = daemon
            .wait_row("the relaunch's thread identified", "agent_session", "", |row| {
                text(row, "resource.name") == launch && !text(row, "thread_id").is_empty()
            })
            .await;
        assert_eq!(text(&continued, "thread_id"), fed.thread, "the relaunch continues the thread ({ending})");
        daemon
            .wait_convoy_named(&fed.convoy, "the coder Working again", |convoy| coder_phase(convoy) == Some(CrewWorkPhase::Working))
            .await;
    }
}

// Behaviour (#5410, as #5155 for a terminal's agent): a feeder that exits at every launch before its
// agent does anything, whatever its status, is launched three times and no more: its convoy fails
// with the exit and what the feeder wrote last.
#[tokio::test(start_paused = true)]
async fn a_feeder_that_exits_at_every_launch_stops_and_says_why() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    for code in [0, 7] {
        let name = format!("exits{code}");
        let mut start = flotilla_dummy_fleet::catalog::dispatch(&name, CrewMix::Coder.workflow_name(), &kind);
        let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
        intent.agent_overrides = vec!["coding=dummy:feeder".parse().expect("the dummy harness declares it")];
        // A line of its brief, which the test feeder does as told by.
        intent.instruction = Some(format!("exit {code}"));
        let started = daemon.execute(start).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
        let convoy = convoy_named(&daemon, &name).await;
        daemon
            .wait_convoy("the convoy failed, saying why", |found| {
                let message = found.message().unwrap_or_default();
                found.name() == convoy
                    && message.contains(&format!("exited with code {code} at launch, 3 times in a row"))
                    && message.contains(&format!("test feeder: told to exit {code}"))
            })
            .await;
        tokio::time::sleep(Duration::from_secs(3600)).await;
        let held = daemon.rows("process", "").await;
        let vessel = convoy.split('#').next().expect("a name");
        let mut launches: Vec<_> = held.iter().map(|row| text(row, "resource.name")).filter(|name| name.contains(vessel)).collect();
        launches.sort_unstable();
        launches.dedup();
        assert_eq!(launches.len(), 3, "{launches:?}");
    }
}

// A feeder launched while the probe for its program has given no answer waits, however long that
// takes: the program is unknown, not missing. The wait is no launch that failed: once the probe
// answers, the same launch runs, and only what then exits counts towards the limit.
#[tokio::test(start_paused = true)]
async fn a_feeder_waits_for_its_programs_probe_and_the_wait_is_no_failed_launch() {
    let (answer, answers) = probe(ProbeAnswer::Unanswered);
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).test_feeder_probe(answers).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let mut start = flotilla_dummy_fleet::catalog::dispatch("late", CrewMix::Coder.workflow_name(), &kind);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.agent_overrides = vec!["coding=dummy:feeder".parse().expect("the dummy harness declares it")];
    intent.instruction = Some("exit 7".to_owned());
    let started = daemon.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let convoy = convoy_named(&daemon, "late").await;
    let vessel = convoy.split('#').next().expect("a name").to_owned();
    let launches = || async {
        let held = daemon.rows("process", "").await;
        let mut launches: Vec<_> =
            held.iter().map(|row| text(row, "resource.name").to_owned()).filter(|name| name.contains(&vessel)).collect();
        launches.sort_unstable();
        launches.dedup();
        launches
    };
    let waiting = daemon.wait_row("the coder's feeder launched", "process", "", |row| text(row, "resource.name").contains(&vessel)).await;
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(launches().await, [text(&waiting, "resource.name")], "one launch, waiting");

    answer.send_replace(ProbeAnswer::Found);
    daemon
        .wait_convoy_named(&convoy, "the convoy failed after its feeder's exits", |found| {
            found.message().unwrap_or_default().contains("exited with code 7 at launch, 3 times in a row")
        })
        .await;
    let launches = launches().await;
    assert!(launches.len() == 3 && launches.iter().any(|launch| launch == text(&waiting, "resource.name")), "{launches:?}");
}

/// A crew of Claude Code on a host restarted while its probe for `claude` answers otherwise than it
/// did when the crew was placed there.
struct Restarted {
    daemon: TestDaemon,
    claude: watch::Sender<ProbeAnswer>,
    /// The table its launches are rows of.
    table: &'static str,
    launch: String,
}

impl Restarted {
    /// The crew's feeder, ended once the host was restarted, with its server's socket.
    async fn feeder(answer: ProbeAnswer) -> (Self, std::path::PathBuf) {
        let (claude, daemon, kind) = Self::host().await;
        let fed = Fed::start_as(&daemon, "claude", &kind, "coding=claude-code:opus:sdk").await;
        assert!(prepared(&fed.socket).await, "its first launch is prepared");
        claude.send_replace(answer);
        let daemon = daemon.restart().await;
        stop_feeder(&fed.socket, &fed.feeder).await;
        (Self { daemon, claude, table: "process", launch: fed.session }, fed.socket)
    }

    /// The crew's terminal, lost once the host was restarted.
    async fn terminal(answer: ProbeAnswer) -> Self {
        let (claude, daemon, kind) = Self::host().await;
        let started = start(&daemon, "claude", &kind, "coding=claude-code:opus").await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
        let convoy = convoy_named(&daemon, "claude").await;
        let table = "terminal_session";
        let running = daemon.wait_row("the coder's terminal running", table, "", |row| text(row, "state") == "Realised").await;
        claude.send_replace(answer);
        let daemon = daemon.restart().await;
        assert!(daemon.lose_crew(&convoy, "coder"), "the coder's session");
        Self { daemon, claude, table, launch: text(&running, "resource.name").to_owned() }
    }

    async fn host() -> (watch::Sender<ProbeAnswer>, TestDaemon, String) {
        let (claude, answers) = probe(ProbeAnswer::Found);
        let daemon = TestDaemon::builder()
            .host_direct(true)
            .fearnought(true)
            .claude_code(answers)
            .terminal(r#"other_harness_script = "supervisor""#)
            .tender(true)
            .start()
            .await;
        declare(&daemon, DispatchWeightsSpec::builtin()).await;
        let kind = host_direct_kind(&daemon).await;
        (claude, daemon, kind)
    }

    /// The crew's next launch, once `done` holds of it.
    async fn relaunch(&self, done: impl Fn(&Row) -> bool) -> Row {
        let next = |row: &Row| text(row, "resource.name") != self.launch && done(row);
        self.daemon.wait_row("the coder's relaunch", self.table, "", next).await
    }

    /// Checks that the crew's next launch waits an hour, and that the same launch runs once `claude`
    /// is found.
    async fn waits_until_found(&self) {
        let waiting = self.relaunch(|_| true).await;
        tokio::time::sleep(Duration::from_secs(3600)).await;
        let rows = self.daemon.rows(self.table, "").await;
        let since: Vec<_> = rows.iter().filter(|row| text(row, "resource.name") != self.launch).collect();
        let [held] = since[..] else { panic!("one launch, waiting: {since:?}") };
        assert_eq!(text(held, "resource.name"), text(&waiting, "resource.name"));
        assert_ne!(text(held, "state"), "Realised", "{held:?}");
        self.claude.send_replace(ProbeAnswer::Found);
        let running = self.relaunch(|row| text(row, "state") == "Realised").await;
        assert_eq!(text(&running, "resource.name"), text(&waiting, "resource.name"), "the launch that waited runs");
    }

    /// Checks that the crew's next launch is refused for its harness.
    async fn is_refused(&self) {
        self.relaunch(|row| text(row, "state") == "GaveUp" && text(row, "cause_detail").contains("claude-code unavailable")).await;
    }
}

/// Whether the newest feeder of the server whose conversations are at `socket` was given Claude Code's settings, written with
/// its brief as its workspace is prepared, and the `claude` the host's probe found.
async fn prepared(socket: &std::path::Path) -> bool {
    let feeders = ask(&control_socket(socket), reqwest::Method::GET, "/feeders", None).await;
    let newest = feeders.as_array().expect("feeders").last().expect("a feeder").clone();
    let argv: Vec<_> = newest["argv"].as_array().expect("its command").iter().filter_map(|arg| arg.as_str()).collect();
    argv.contains(&"--settings-file") && argv.ends_with(&["--claude", CLAUDE])
}

// Behaviour (#5462): a feeder launched while the probe for its harness's program has given no answer
// waits, however long that takes, and starts with its workspace prepared once the harness is found.
// The wait is no launch that failed.
#[tokio::test(start_paused = true)]
async fn a_feeder_waits_for_its_harnesss_probe_and_starts_prepared() {
    let (crew, socket) = Restarted::feeder(ProbeAnswer::Unanswered).await;
    crew.waits_until_found().await;
    assert!(prepared(&socket).await, "its workspace was prepared");
}

// Behaviour (#5462): a terminal's launch waits for the same probe as a feeder's does.
#[tokio::test(start_paused = true)]
async fn a_terminal_waits_for_its_harnesss_probe() {
    Restarted::terminal(ProbeAnswer::Unanswered).await.waits_until_found().await;
}

// Behaviour (#5462): a harness the probe found absent refuses a feeder's launch, as it does a
// terminal's.
#[tokio::test(start_paused = true)]
async fn a_harness_that_is_absent_refuses_a_feeder_as_it_does_a_terminal() {
    Restarted::feeder(ProbeAnswer::Absent).await.0.is_refused().await;
    Restarted::terminal(ProbeAnswer::Absent).await.is_refused().await;
}

/// A convoy whose coder runs as a feeder, idle after its brief.
pub(crate) struct Fed {
    pub(crate) convoy: String,
    /// Its feeder's launch, which its AgentSession is named as.
    pub(crate) session: String,
    /// Its feeder's id on its server.
    pub(crate) feeder: String,
    pub(crate) thread: String,
    pub(crate) socket: std::path::PathBuf,
}

impl Fed {
    pub(crate) async fn start(daemon: &TestDaemon, name: &str, kind: &str) -> Self {
        Self::start_as(daemon, name, kind, "coding=dummy:feeder").await
    }

    pub(crate) async fn start_as(daemon: &TestDaemon, name: &str, kind: &str, choice: &str) -> Self {
        Self::started(daemon, name, start(daemon, name, kind, choice).await).await
    }

    /// The convoy whose start, as `name`, was answered `started`.
    async fn started(daemon: &TestDaemon, name: &str, started: CommandValue) -> Self {
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
        let convoy = convoy_named(daemon, name).await;
        let running = daemon.wait_row("the coder's feeder running", "process", "", |row| text(row, "state") == "Realised").await;
        let session = text(&running, "resource.name").to_owned();
        let idle = daemon
            .wait_row("the coder idle after its brief", "agent_session", "", |row| {
                text(row, "resource.name") == session && text(row, "activity") == "Idle" && !text(row, "thread_id").is_empty()
            })
            .await;
        let published = servers_until(daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
        let socket = published[0].endpoint.clone().expect("a socket");
        Self { convoy, session, feeder: text(&running, "identity").to_owned(), thread: text(&idle, "thread_id").to_owned(), socket }
    }

    /// Its vessel, which its launch is named from.
    fn vessel(&self) -> &str {
        self.session.strip_prefix("feeder-").and_then(|name| name.rsplit_once("-coder")).expect("a coder's launch").0
    }

    /// `flotilla convoy resume`, with `prompt`.
    async fn resume(&self, daemon: &TestDaemon, prompt: &str) -> CommandValue {
        let resume = CommandAction::ConvoyResume {
            namespace: Some(flotilla_daemon_testkit::daemon::NAMESPACE.into()),
            name: self.convoy.clone(),
            prompt: prompt.into(),
            vessel: None,
            role: None,
            reopen: false,
            invocation: Some(uuid::Uuid::new_v4().to_string()),
        };
        daemon.execute(resume).await
    }

    /// What the agent said in its thread, once it said something `done` holds of.
    async fn said(&self, what: &str, done: impl Fn(&str) -> bool) {
        let path = format!("/threads/{}/events?before={}&limit=500", self.thread, u64::MAX);
        let mut said = Vec::new();
        for _ in 0..600 {
            let page = ask(&self.socket, reqwest::Method::GET, &path, None).await;
            let events = page["events"].as_array().cloned().unwrap_or_default();
            said = events.iter().filter_map(|event| event["delta"].as_str().map(str::to_owned)).collect();
            if said.iter().any(|delta| delta.starts_with("echo: ") && done(delta)) {
                return;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        panic!("{what}: {said:?}");
    }
}

// Behaviour (#4637, #5410): `flotilla convoy resume` gives a feeder crew another turn, as it does a
// terminal crew: the prompt is a run of its thread, which its agent answers, each time it is resumed.
#[tokio::test(start_paused = true)]
async fn a_feeder_crew_takes_a_convoy_resume_as_another_turn() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let fed = Fed::start(&daemon, "resumed", &kind).await;
    for prompt in ["Now write the tests.", "And the documentation."] {
        let resumed = fed.resume(&daemon, prompt).await;
        assert!(!matches!(resumed, CommandValue::Error { .. }), "{resumed:?}");
        fed.said(prompt, |answer| answer.contains(prompt)).await;
    }
    assert_eq!(daemon.rows("process", "").await.len(), 1, "the running feeder took both turns");
}

// Behaviour (#5410): a feeder crew's own commands find it by the crew id its launch gives it, as a
// terminal crew's do: `flotilla crew capabilities` answers with its card.
#[tokio::test(start_paused = true)]
async fn a_feeder_crews_own_commands_find_it_by_its_crew_id() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let fed = Fed::start(&daemon, "calling", &kind).await;
    let asked = |crew_id: String| {
        let context = CrewCommandContext { crew_id: Some(crew_id), namespace: None, convoy: None, vessel_ref: None, role: None };
        daemon.execute(CommandAction::QueryCrewCapabilities { context })
    };
    let card = asked(fed.session.clone()).await;
    assert!(matches!(&card, CommandValue::CrewCapabilities { card } if card.contains("coder")), "{card:?}");
    let ended = asked(format!("{}9", fed.session)).await;
    assert!(matches!(ended, CommandValue::Error { .. }), "no other launch's crew: {ended:?}");
}

// Behaviour (#5410, as #5140 for a terminal crew): a feeder crew stopped at its account's usage limit
// is a crew at its account's limit: a person is told once, with the account and its reset. `convoy
// rebind` ends its feeder and starts the next on the new account, which continues its conversation.
#[tokio::test(start_paused = true)]
async fn a_feeder_crew_at_its_accounts_limit_moves_to_another_account() {
    use crate::dummy_accounts::{account, declare, rebind, told, weights, NOTICE};
    let agent = "account_access = \"claude:subscription\"\n";
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).agent(agent).start().await;
    declare(&daemon, weights(flotilla_resources::AtLimit::Ask)).await;
    let kind = host_direct_kind(&daemon).await;
    let fed = Fed::start(&daemon, "limited", &kind).await;
    let before = account(&daemon, &fed.convoy).await;
    let limit = serde_json::json!({ "message": NOTICE, "code": "usage_limit_reached", "resetsAt": 1_925_402_400_000_i64 });
    fed.resume(&daemon, &format!("fail {limit}")).await;
    told(&daemon, &before).await;
    // A person answers later than the instant the binding was made in, which names it.
    tokio::time::sleep(Duration::from_secs(1)).await;

    let relaunched = daemon.wait_row("the coder's feeder relaunched", "process", "", |row| {
        text(row, "state") == "Realised" && !text(row, "resource.name").is_empty() && text(row, "resource.name") != fed.session
    });
    let (relaunched, ()) = tokio::join!(relaunched, rebind(&daemon, &fed.convoy, None));
    let launch = text(&relaunched, "resource.name").to_owned();
    assert_ne!(account(&daemon, &fed.convoy).await, before, "the next launch runs on another account");
    let idle = daemon
        .wait_row("the next launch idle after its brief", "agent_session", "", |row| {
            text(row, "resource.name") == launch && text(row, "activity") == "Idle" && !text(row, "thread_id").is_empty()
        })
        .await;
    assert_eq!((text(&idle, "thread_id"), text(&idle, "stop_notice")), (fed.thread.as_str(), ""), "it carries on: {idle:?}");
}

/// Declares `name`, a key for `service` whose text is `sk-test-key`, granted to the fleet's project,
/// and waits until the host holds it.
async fn declare_service_key(daemon: &TestDaemon, name: &'static str, service: &str) {
    use flotilla_resources::{CredentialGrant, CredentialSpec, Host, ResourceObject};
    let key = daemon.config_dir().join(format!("{name}.key"));
    std::fs::write(&key, "sk-test-key\n").expect("a placeholder key");
    let spec = serde_json::json!({
        "consumer": { "adapter": "agent-service-key", "service": service, "account": "ops@example.invalid" },
        "lifecycle": "static",
        "source": { "kind": "file", "path": key },
    });
    daemon.apply::<CredentialSpec>(name, serde_json::from_value(spec).expect("credential")).await;
    let grant = serde_json::json!({ "credentials": [name], "selector": { "projects": [FLEET_PROJECT] } });
    daemon.apply::<CredentialGrant>(name, serde_json::from_value(grant).expect("grant")).await;
    let holds = |host: &ResourceObject<Host>| {
        let held = host.status.as_ref().and_then(|status| status.held_credentials().ok()).unwrap_or_default();
        held.contains(name)
    };
    daemon.wait("the host holds the key", holds).await;
}

// Behaviour (#5758): an OpenCode crew runs on a declared key for its own service, and on nothing
// else: without one its start is refused, another service's key is not one, and with it the feeder
// is given the key in a file and a home of the crew's own. Ended and started again on the same
// host, it continues its session.
#[tokio::test(start_paused = true)]
async fn an_opencode_crew_runs_on_its_declared_key_and_resumes_its_session() {
    use crate::dummy_accounts::account;
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).opencode(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let choice = "coding=opencode:opencode-go/kimi-k3";
    let refused = |answer: CommandValue| match answer {
        CommandValue::Error { message } => assert!(message.contains("opencode:go"), "{message}"),
        answer => panic!("no key: {answer:?}"),
    };
    refused(start(&daemon, "keyless", &kind, choice).await);
    declare_service_key(&daemon, "another-key", "another-service").await;
    refused(start(&daemon, "mismatched", &kind, choice).await);

    declare_service_key(&daemon, "go-key", "opencode-go").await;
    let fed = Fed::start_as(&daemon, "keyed", &kind, choice).await;
    assert_eq!((account(&daemon, &fed.convoy).await.as_str(), fed.thread.as_str()), ("go-key", "ses_new"));
    let feeders = ask(&control_socket(&fed.socket), reqwest::Method::GET, "/feeders", None).await;
    assert!(!feeders.to_string().contains("sk-test-key"), "the key is in no argument: {feeders}");

    let relaunched = daemon.wait_row("the coder's feeder relaunched", "process", "", |row| {
        text(row, "state") == "Realised" && !text(row, "resource.name").is_empty() && text(row, "resource.name") != fed.session
    });
    let (relaunched, ()) = tokio::join!(relaunched, stop_feeder(&fed.socket, &fed.feeder));
    let launch = text(&relaunched, "resource.name").to_owned();
    let resumed = daemon
        .wait_row("the relaunch's session identified", "agent_session", "", |row| {
            text(row, "resource.name") == launch && !text(row, "thread_id").is_empty()
        })
        .await;
    assert_eq!(text(&resumed, "thread_id"), fed.thread);

    let starts = std::fs::read_to_string(opencode_starts(daemon.config_dir().parent().expect("the host's directory"))).expect("its starts");
    let starts: Vec<_> = starts.lines().map(|start| start.split_once(' ').expect("a key and a home")).collect();
    let [first, second] = starts[..] else { panic!("two starts: {starts:?}") };
    assert_eq!(first, second, "the same key and home");
    assert_eq!(first.0, "sk-test-key");
    assert!(first.1.contains("/agent-homes/requesters/") && first.1.ends_with("/coder/opencode"), "a home of its own: {}", first.1);
}

// Behaviour (#6147): an OpenCode crew whose start is cut off as it loads its saved session is started on
// that session again, never on a new one. Where the next try fails too, the last is made once what
// stopped them has had time to pass; if that fails, its convoy says why.
#[tokio::test(start_paused = true)]
async fn an_opencode_crew_whose_load_is_cut_off_is_started_on_its_session_again() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).opencode(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    declare_service_key(&daemon, "go-key", "opencode-go").await;
    let fed = Fed::start_as(&daemon, "cut-off", &kind, "coding=opencode:opencode-go/kimi-k3").await;
    let host = daemon.config_dir().parent().expect("the host's directory").to_owned();
    let failing = opencode_loads_fail(&host);
    std::fs::create_dir(&failing).expect("the loads to fail");
    let fail = |loads: usize| (0..loads).for_each(|load| std::fs::write(failing.join(load.to_string()), "").expect("a load to fail"));
    let starts = || std::fs::read_to_string(opencode_starts(&host)).expect("its starts").lines().count();
    let running = |not: String| {
        daemon.wait_row("the coder's feeder relaunched", "process", "", move |row| {
            text(row, "state") == "Realised" && !text(row, "resource.name").is_empty() && text(row, "resource.name") != not
        })
    };
    let continued = async |launch: &str| {
        let identified = |row: &Row| text(row, "resource.name") == launch && !text(row, "thread_id").is_empty();
        text(&daemon.wait_row("its session identified", "agent_session", "", identified).await, "thread_id").to_owned()
    };

    fail(2);
    let stopped = tokio::time::Instant::now();
    let ends = async {
        stop_feeder(&fed.socket, &fed.feeder).await;
        // Its vessel's records change meanwhile, which has its launch looked at again.
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(fed.resume(&daemon, "Carry on.").await);
    };
    let (relaunched, ()) = tokio::join!(running(fed.session.clone()), ends);
    assert!(stopped.elapsed() > Duration::from_secs(4 * 60), "the last try waits: {:?}", stopped.elapsed());
    let launch = text(&relaunched, "resource.name").to_owned();
    assert_eq!(continued(&launch).await, fed.thread);
    assert_eq!(starts(), 4, "its first, two cut off, and the one that runs");

    fail(20);
    stop_feeder(&fed.socket, text(&relaunched, "identity")).await;
    daemon
        .wait_convoy_named(&fed.convoy, "the convoy says why", |found| {
            found.message().unwrap_or_default().contains("could not be resumed, and its conversation is saved")
        })
        .await;
    assert_eq!(starts(), 7, "three more, each on the session");
}

// Behaviour (#5523): a feeder crew's forge credential stays delivered while it runs, across a
// daemon restart and a rebind, and is gone once the crew has settled, its convoy abandoned.
#[tokio::test(start_paused = true)]
async fn a_feeder_crew_keeps_its_forge_credential_until_it_settles() {
    use crate::dummy_accounts::{account, declare, rebind, weights};
    use flotilla_resources::{CredentialGrant, CredentialSpec, Host, ResourceObject};
    const FORGE: &str = "git-example";
    let agent = "account_access = \"claude:subscription\"\n";
    let mut daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).agent(agent).start().await;
    declare(&daemon, weights(flotilla_resources::AtLimit::Ask)).await;
    let secret = daemon.config_dir().join("forge.token");
    std::fs::write(&secret, "placeholder\n").expect("placeholder token");
    let credential = serde_json::json!({
        "consumer": { "adapter": "git-http-token", "host": "git.example.test", "username": "crew" },
        "lifecycle": "static",
        "source": { "kind": "file", "path": secret },
    });
    daemon.apply::<CredentialSpec>(FORGE, serde_json::from_value(credential).expect("credential")).await;
    let grant = serde_json::json!({ "credentials": [FORGE], "selector": { "projects": [FLEET_PROJECT] } });
    daemon.apply::<CredentialGrant>("forge", serde_json::from_value(grant).expect("grant")).await;
    let holds = |host: &ResourceObject<Host>| {
        host.status.as_ref().and_then(|status| status.held_credentials().ok()).is_some_and(|held| held.contains(FORGE))
    };
    daemon.wait("the host holds the credential", holds).await;

    let kind = host_direct_kind(&daemon).await;
    let fed = Fed::start(&daemon, "granted", &kind).await;
    let token = daemon.config_dir().join("credentials").join(FORGE).join("token");
    let look = async || {
        // Past every delivery the change before it woke, and a retry of one that failed.
        tokio::time::sleep(Duration::from_secs(60)).await;
        token.exists()
    };
    let mut seen = vec![("launched", look().await)];
    daemon = daemon.restart().await;
    seen.push(("restarted", look().await));

    let other = if account(&daemon, &fed.convoy).await == "claude-a" { "claude-b" } else { "claude-a" };
    let relaunched = daemon.wait_row("the coder's feeder relaunched", "process", "", |row| {
        text(row, "state") == "Realised" && text(row, "resource.name") != fed.session
    });
    let (relaunched, ()) = tokio::join!(relaunched, rebind(&daemon, &fed.convoy, Some(other)));
    seen.push(("rebound", look().await));

    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: fed.convoy.clone(), reason: "done".into() };
    let abandoned = daemon.execute(abandon).await;
    assert!(matches!(abandoned, CommandValue::ConvoyAbandoned { .. }), "{abandoned:?}");
    // Its account's withdrawal may stop it before its vessel's release does.
    let rebound = text(&relaunched, "resource.name");
    daemon.wait_row("the feeder ended", "process", "", |row| text(row, "resource.name") == rebound && text(row, "state") == "Gone").await;
    seen.push(("settled", look().await));
    assert_eq!(seen, [("launched", true), ("restarted", true), ("rebound", true), ("settled", false)]);
}

// Behaviour (#5410, as #4906 for a terminal crew): a turn a feeder's harness stopped, at a usage limit or an API
// error, reads as a stopped turn with the harness's own words and the reset it states, never as
// plain idle, and stalls the seat at once with those words. The next turn, given by `convoy
// resume`, clears it. The errors are as the Claude feeder writes them for turns recorded from
// Claude Code (`record-turns.mjs`).
#[tokio::test(start_paused = true)]
async fn a_feeder_crews_failed_turn_stalls_at_once_with_the_harness_notice() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let fed = Fed::start(&daemon, "failed", &kind).await;
    let limit = "You've hit your weekly limit · resets Jan 5, 2031, 6pm (UTC)";
    let error = "API Error: 500 Internal server error";
    let failures = [
        (
            limit,
            serde_json::json!({ "message": limit, "code": "usage_limit_reached", "resetsAt": 1_925_402_400_000_i64 }),
            Some("2031-01-05T18:00:00Z"),
        ),
        (error, serde_json::json!({ "message": error, "code": "server_error" }), None),
    ];
    for (notice, failure, resets) in failures {
        let failed = fed.resume(&daemon, &format!("fail {failure}")).await;
        assert!(!matches!(failed, CommandValue::Error { .. }), "{failed:?}");
        let stopped = daemon
            .wait_row("the stopped turn", "agent_session", "", |row| {
                text(row, "resource.name") == fed.session && text(row, "stop_notice") == notice
            })
            .await;
        assert_eq!(text(&stopped, "activity"), "Idle", "{stopped:?}");
        let states = (!text(&stopped, "stop_resets_at").is_empty())
            .then(|| text(&stopped, "stop_resets_at").parse::<chrono::DateTime<chrono::Utc>>().expect("a time"));
        assert_eq!(states, resets.map(|at| at.parse().expect("time")), "{stopped:?}");

        let stopped_at = tokio::time::Instant::now();
        daemon.wait_convoy_named(&fed.convoy, "the stall", |convoy| convoy.stalls().any(|stall| stall.evidence.contains(notice))).await;
        // An inactive crew is judged after many minutes; a stopped one says so itself.
        assert!(stopped_at.elapsed() < Duration::from_secs(60), "stalled at once: {:?}", stopped_at.elapsed());

        let resumed = fed.resume(&daemon, "Carry on.").await;
        assert!(!matches!(resumed, CommandValue::Error { .. }), "{resumed:?}");
        daemon
            .wait_row("the next turn's end", "agent_session", "", |row| {
                text(row, "resource.name") == fed.session && text(row, "activity") == "Idle" && text(row, "stop_notice").is_empty()
            })
            .await;
    }
}

/// `table`'s rows as a binnacle-described client holds them once the daemon's watch of it has
/// sent every row.
async fn described(daemon: &TestDaemon, table: &str) -> binnacle_described::DescribedSource {
    use flotilla_protocol::table::Message;
    let mut source = binnacle_described::DescribedSource::new(table, binnacle_described::Scope::new("default"));
    source.poll_request();
    let mut watch = daemon.watch_table(table).await;
    loop {
        let message = watch.next().await;
        let synced = matches!(message, Message::Synced { .. });
        source.receive(binnacle_described::decode_json_line(&serde_json::to_vec(&message).expect("encode")).expect("decode"));
        // As a host does: answer the watch the table asks for.
        while source.poll_request().is_some() {}
        if synced {
            return source;
        }
    }
}

/// Every way a client opens the session at `address`, found by its address in `agents`: its own
/// facets and those of each row of the facet tables `facets` that is a facet of it, each as its
/// recipe, label, presentation, whether it is reachable and why not, and what it opens.
fn openings(agents: &binnacle_described::DescribedSource, facets: &[binnacle_described::DescribedSource], address: &str) -> Vec<String> {
    let shown = |facet: &binnacle_described::RowFacet<'_>| {
        let described = facet.facet;
        format!(
            "{} {} {:?} reachable={} {:?} {:?}",
            described.recipe,
            described.label.as_deref().unwrap_or_default(),
            described.presentation,
            facet.reachable,
            facet.reason,
            facet.opening
        )
    };
    let row = agents.row_keys().iter().copied().find(|row| agents.row_subject(*row) == Some(address)).expect("the session by address");
    let mut opened: Vec<String> = agents.row_facets(row).iter().map(shown).collect();
    for table in facets {
        for &facet_row in table.row_keys() {
            let Some(of) = table.row_facet_of(facet_row) else { continue };
            let values: Vec<binnacle_described::Wire> = of.values.into_iter().cloned().collect();
            if agents.row_key(&values) == Some(row) {
                opened.extend(table.row_facets(facet_row).iter().map(shown));
            }
        }
    }
    opened.sort();
    opened
}

/// The addresses of the `agent_session` rows convoy `convoy`'s row parents: the convoy's members.
fn members(agents: &binnacle_described::DescribedSource, convoy: &str) -> Vec<String> {
    let key = binnacle_described::Wire::Text(convoy.to_owned());
    agents
        .row_keys()
        .iter()
        .filter(|row| agents.row_parent(**row).is_some_and(|parent| parent.resource() == Some("convoys") && parent.values == [&key]))
        .filter_map(|row| agents.row_subject(*row).map(str::to_owned))
        .collect()
}

/// The record name of the convoy whose role starts with `role`.
async fn convoy_named(daemon: &TestDaemon, role: &str) -> String {
    let convoys = daemon.convoys();
    convoys.into_iter().find(|convoy| convoy.role().starts_with(role)).expect("convoy").launch.name
}

// Behaviour (#4668): a convoy's agents are its sessions. The convoys table describes no way to
// open a convoy; a client opening one finds its members as the `agent_session` rows its key
// parents, each by its session's address, and opens each through that session's own facets, as
// it opens the session directly: a terminal crew by its Attach and its terminal launch's Terminal
// facet, a feeder crew by its Process's Conversation facet.
#[tokio::test(start_paused = true)]
async fn a_convoys_members_open_as_their_sessions_do() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    for (name, choice) in [("term", "coding=dummy"), ("fed", "coding=dummy:feeder")] {
        let started = start(&daemon, name, &kind, choice).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    }
    daemon.wait_row("the terminal crew running", "terminal_session", "", |row| text(row, "state") == "Realised").await;
    daemon
        .wait_row("the feeder running, its thread observed", "process", "", |row| {
            text(row, "state") == "Realised" && !text(row, "thread").is_empty()
        })
        .await;

    let convoys = described(&daemon, "convoys").await;
    assert!(convoys.schema().expect("a schema").facets.is_empty(), "a convoy has no way to open of its own");
    let agents = described(&daemon, "agent_session").await;
    let facets = [described(&daemon, "terminal_session").await, described(&daemon, "process").await];
    for (role, route) in [("term", "command Attach"), ("fed", "agent-session Conversation")] {
        let convoy = convoy_named(&daemon, role).await;
        assert!(convoys.row_key(&[binnacle_described::Wire::Text(convoy.clone())]).is_some(), "{convoy}'s row");
        let members = members(&agents, &convoy);
        assert_eq!(members.len(), 1, "{convoy}'s one crew");
        let through_convoy = openings(&agents, &facets, &members[0]);
        let reachable: Vec<&String> = through_convoy.iter().filter(|opening| opening.contains("reachable=true")).collect();
        assert!(reachable.iter().any(|opening| opening.starts_with(route)), "{convoy}: {through_convoy:?}");
    }
}

// Behaviour (#4695): a convoy whose crew runs as a feeder offers that crew's conversation, and no
// Attach: its session has no terminal, and says so.
#[tokio::test(start_paused = true)]
async fn a_feeder_only_convoy_offers_its_conversation_and_no_attach() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "fed", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    daemon
        .wait_row("the feeder running, its thread observed", "process", "", |row| {
            text(row, "state") == "Realised" && !text(row, "thread").is_empty()
        })
        .await;

    let agents = described(&daemon, "agent_session").await;
    let facets = [described(&daemon, "terminal_session").await, described(&daemon, "process").await];
    let members = members(&agents, &convoy_named(&daemon, "fed").await);
    let [member] = members.as_slice() else { panic!("one crew: {members:?}") };
    let opened = openings(&agents, &facets, member);
    let reachable: Vec<&String> = opened.iter().filter(|opening| opening.contains("reachable=true")).collect();
    assert!(matches!(reachable.as_slice(), [only] if only.starts_with("agent-session Conversation")), "{opened:?}");
    let attach = opened.iter().find(|opening| opening.starts_with("command")).expect("its Attach");
    assert!(attach.contains("reachable=false") && attach.contains("this session has no terminal"), "{attach}");
}

// A crew's conversation is read and driven from a shell on the fleet by the crew's address: the
// daemon's tables name its server's publication and its thread, and Tender's Binding reaches it.
#[tokio::test(start_paused = true)]
async fn a_crews_conversation_is_read_and_driven_by_its_address() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "spoken", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    daemon
        .wait_row("the coder's feeder running, its thread observed", "process", "", |row| {
            text(row, "state") == "Realised" && !text(row, "thread").is_empty()
        })
        .await;
    servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
    let sockets = tempfile::tempdir().expect("a directory");
    let socket = sockets.path().join("d.sock");
    let _served = daemon.serve_socket(&socket);
    let runtime = daemon.tender_runtime();
    let fearnought = |args: &[&str]| {
        let (_, program) = flotilla_daemon_testkit::fearnought::binaries().iter().find(|(name, _)| name == "fearnought").expect("built");
        let mut command = std::process::Command::new(program);
        command.args(args).env("FLOTILLA_DAEMON_SOCKET", &socket).env("TENDER_ROOT", runtime.parent().expect("Tender's root"));
        async move {
            let output = tokio::task::spawn_blocking(move || command.output()).await.expect("joined").expect("it runs");
            let text = |bytes| String::from_utf8(bytes).expect("text");
            (output.status.code(), text(output.stdout), text(output.stderr))
        }
    };

    let (code, listed, why) = fearnought(&["list", "--json"]).await;
    assert_eq!(code, Some(0), "{why}");
    let listed: serde_json::Value = serde_json::from_str(&listed).expect("the one conversation");
    let crew = listed["crew"].as_str().expect("its crew");
    assert!(crew.starts_with(FLEET_PROJECT) && crew.ends_with("/coder"), "{crew}");
    let (code, _, why) = fearnought(&["send", crew, "ask", "--wait"]).await;
    assert_eq!(code, Some(3), "{why}");
    let (code, _, why) = fearnought(&["answer", crew, "approve"]).await;
    assert_eq!(code, Some(0), "{why}");
    let (code, _, why) = fearnought(&["wait", crew]).await;
    assert_eq!(code, Some(0), "{why}");
    let (_, page, why) = fearnought(&["read", crew]).await;
    assert!(page.contains("answered: allow"), "{page}{why}");
    let (code, _, why) = fearnought(&["read", "no-such-crew"]).await;
    assert!(code == Some(1) && why.contains("no-such-crew"), "{why}");
}

/// A coder run as a feeder aboard a vessel of the dummy vendor, whose agent answers when told to.
pub(crate) struct Aboard {
    pub(crate) daemon: TestDaemon,
    pub(crate) convoy: String,
    pub(crate) session: String,
    pub(crate) thread: String,
    vessel: String,
    /// Its server's socket.
    pub(crate) socket: std::path::PathBuf,
}

impl Aboard {
    pub(crate) async fn start() -> Self {
        let daemon = TestDaemon::builder().tender(true).session_log_store(true).start().await;
        let started = start(&daemon, "aboard", DUMMY_FEEDER_FULFILMENT_KIND, "coding=dummy:feeder").await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
        let convoy = convoy_named(&daemon, "aboard").await;
        let running = daemon.wait_row("the coder's feeder running", "process", "", |row| text(row, "state") == "Realised").await;
        let session = text(&running, "resource.name").to_owned();
        let vessel = text(&running, "environment").to_owned();
        let published = servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
        let socket = published[0].endpoint.clone().expect("a socket");
        let mut aboard = Self { daemon, convoy, session, thread: String::new(), vessel, socket };
        aboard.thread = text(&aboard.activity("Idle").await, "thread_id").to_owned();
        aboard
    }

    /// Its AgentSession, once its activity is `activity`.
    pub(crate) async fn activity(&self, activity: &str) -> Row {
        let shown = |row: &Row| text(row, "resource.name") == self.session && text(row, "activity") == activity;
        self.daemon.wait_row(activity, "agent_session", "", shown).await
    }

    /// Sends it message `name`, whose turn lasts until "done" is steered into it.
    pub(crate) async fn tell(&self, name: &str) {
        tell(&self.daemon, &self.convoy, name, &format!("This is {name}.\nuntil done")).await;
    }

    pub(crate) async fn message(&self, name: &str, state: &str) -> Row {
        let suffix = format!("/message:{name}");
        let ours = |row: &Row| text(row, "resource.name").ends_with(&suffix) && text(row, "state") == state;
        self.daemon.wait_row("the message", "message", "", ours).await
    }

    /// Steers `text` into the turn it is in, as a View of its server does; "done" ends the turn.
    async fn steer(&self, text: &str) {
        steer(&self.socket, &self.thread, text).await;
    }

    /// The daemon stops and starts again beside a vessel whose agent is silent for `silent`: past the
    /// first look for the vessel's server. A turn under way ends while it is down where `ends`.
    async fn restart(mut self, silent: Duration, ends: bool) -> Self {
        let stopped = self.daemon.stop().await;
        assert!(stopped.vendor().silence_agent(&self.vessel, true));
        if ends {
            steer(&self.socket, &self.thread, "done").await;
        }
        self.daemon = stopped.start().await;
        tokio::time::sleep(silent).await;
        self
    }

    fn agent_answers(&self) {
        assert!(self.daemon.vendor().silence_agent(&self.vessel, false));
    }

    /// Asserts that its session received message `name`, whose turn is its last, and that its agent
    /// took it up once.
    pub(crate) async fn received_once(&self, name: &str) {
        assert_eq!(text(&self.message(name, "Settled").await, "receiver_id"), self.session);
        self.steer("done").await;
        self.activity("Idle").await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        let said = format!("This is {name}.");
        let holds = |generation: &Generation| String::from_utf8_lossy(&generation.bytes).contains(&said);
        let log = shipped_log(&self.daemon, "dummy", &self.thread, holds).await;
        let taken: usize = log.iter().map(|generation| String::from_utf8_lossy(&generation.bytes).matches(&said).count()).sum();
        assert_eq!(taken, 1, "{name} was taken up once");
        assert_eq!(self.daemon.rows("process", "").await.len(), 1, "by the feeder it had");
    }
}

pub(crate) async fn steer(socket: &std::path::Path, thread: &str, text: &str) {
    let steered = serde_json::json!({ "messages": [{ "id": uuid::Uuid::new_v4(), "role": "user", "content": text }], "mode": "steer" });
    ask(socket, reqwest::Method::POST, &format!("/threads/{thread}/run"), Some(steered)).await;
}

/// How long a vessel's agent is silent as a daemon starts: the vessel is taken up once its agent
/// answers, or, that given up on, before it does.
const SILENCES: [Duration; 2] = [Duration::from_secs(AGENT_HELLO.as_secs() / 2), Duration::from_secs(AGENT_HELLO.as_secs() * 2)];

// Behaviour (#5479): after a restart beside a vessel not there yet, an idle feeder crew's activity
// follows its server again, and a message sent to it is received once.
#[tokio::test(start_paused = true)]
async fn an_idle_feeder_crew_is_followed_again_after_a_restart() {
    for silent in SILENCES {
        let crew = Aboard::start().await.restart(silent, false).await;
        crew.agent_answers();
        crew.tell("meanwhile").await;
        crew.activity("Working").await;
        crew.received_once("meanwhile").await;
    }
}

// Behaviour (#5479): a turn that ended while the daemon was down shows as ended once it is back, and
// a message sent then is received once.
#[tokio::test(start_paused = true)]
async fn a_feeder_crews_turn_that_ended_while_the_daemon_was_down_shows_as_ended() {
    for silent in SILENCES {
        let crew = Aboard::start().await;
        crew.tell("before").await;
        crew.activity("Working").await;
        crew.message("before", "Settled").await;
        let crew = crew.restart(silent, true).await;
        crew.agent_answers();
        crew.activity("Idle").await;
        crew.tell("meanwhile").await;
        crew.received_once("meanwhile").await;
    }
}

// Behaviour (#5479): a message sent to a feeder crew just after a restart in the middle of its turn
// waits behind that turn, unreceived, and is received once when its agent takes it up.
#[tokio::test(start_paused = true)]
async fn a_message_to_a_feeder_crew_mid_turn_after_a_restart_is_received_once_taken_up() {
    for silent in SILENCES {
        let crew = Aboard::start().await;
        crew.tell("before").await;
        crew.activity("Working").await;
        crew.message("before", "Settled").await;
        let crew = crew.restart(silent, false).await;
        crew.tell("meanwhile").await;
        let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
        let _capture = tracing::dispatcher::set_default(&dispatch);
        crew.agent_answers();
        // No time passes while a run the daemon gave is under way, so these wait on reads.
        let logged = async |parts: [&str; 2]| {
            let mut reads = 0;
            while lines(&logs, &parts) == 0 {
                reads += 1;
                assert!(reads < 5000, "no line with {parts:?}: {}", logs.text());
                crew.daemon.rows("message", "").await;
            }
        };
        logged(["a typed turn waits for its agent", &crew.session]).await;
        logged(["prompt-submit", &crew.session]).await;
        // Another prompt in the turn before it is not the message taken up.
        crew.steer("And this.").await;
        for _ in 0..200 {
            let messages = crew.daemon.rows("message", "").await;
            let queued = messages.iter().find(|row| text(row, "resource.name").ends_with("/message:meanwhile")).expect("the message");
            assert_eq!((text(queued, "state"), text(queued, "receiver_id")), ("Pending", ""), "it is still queued");
        }
        crew.activity("Working").await;
        crew.steer("done").await;
        crew.received_once("meanwhile").await;
    }
}

/// Waits for message `name` to be settled to the session of launch `receiver`.
async fn received(daemon: &TestDaemon, name: &str, receiver: &str) {
    let suffix = format!("/message:{name}");
    let settled = |row: &Row| {
        text(row, "resource.name").ends_with(&suffix) && text(row, "state") == "Settled" && text(row, "receiver_id") == receiver
    };
    daemon.wait_row("the message received", "message", "", settled).await;
}

// Behaviour (#5547): a vessel's server is published with its conversations alone, on this host and
// in a provisioned vessel. Through what Tender serves, the crew's conversation is read and joined,
// and everything that controls feeders is an unknown route. The daemon starts, messages, replaces
// and ends the crew's feeder all the same, over a control socket no publication names.
#[tokio::test(start_paused = true)]
async fn a_crew_is_controlled_on_a_socket_its_publication_does_not_reach() {
    use reqwest::Method;
    for aboard in [false, true] {
        let (daemon, kind) = if aboard {
            (TestDaemon::builder().tender(true).start().await, DUMMY_FEEDER_FULFILMENT_KIND.to_owned())
        } else {
            let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
            let kind = host_direct_kind(&daemon).await;
            (daemon, kind)
        };
        let fed = Fed::start(&daemon, "split", &kind).await;
        let control = control_socket(&fed.socket);
        assert!(control.exists(), "{}", control.display());

        let listed = daemon.publications().await;
        assert!(listed.iter().all(|entry| entry.endpoint.as_ref() != Some(&control)), "{listed:?}");
        let [server] = &servers(&daemon).await[..] else { panic!("one server: {listed:?}") };
        let binding = tender_types::paths::binding_path(&daemon.tender_runtime(), &server.publication.id);
        for (method, path) in [(Method::GET, "/feeders"), (Method::POST, "/feeders"), (Method::DELETE, "/feeders/1")] {
            let body = (method == Method::POST).then(|| serde_json::json!({ "argv": ["true"] }));
            let (status, _) = answered(&binding, method.clone(), path, body).await;
            assert_eq!(status, reqwest::StatusCode::NOT_FOUND, "{method} {path}, aboard: {aboard}");
        }
        let joined = serde_json::json!({ "messages": [{ "id": "joined", "role": "user", "content": "Hello from a View." }] });
        ask(&binding, Method::POST, &format!("/threads/{}/run", fed.thread), Some(joined)).await;
        let thread = format!("/threads/{}/events?before={}&limit=500", fed.thread, u64::MAX);
        let page = ask(&binding, Method::GET, &thread, None).await;
        assert!(page["events"].as_array().expect("events").iter().any(|event| event["messageId"] == "joined"), "{page}");

        tell(&daemon, &fed.convoy, "second", "Now write the tests.").await;
        received(&daemon, "second", &fed.session).await;

        let replaced = daemon.wait_row("the coder's feeder replaced", "process", "", |row| {
            text(row, "state") == "Realised" && !text(row, "resource.name").is_empty() && text(row, "resource.name") != fed.session
        });
        let (replaced, ()) = tokio::join!(replaced, stop_feeder(&fed.socket, &fed.feeder));
        let replaced = text(&replaced, "resource.name").to_owned();
        tell(&daemon, &fed.convoy, "third", "And the documentation.").await;
        received(&daemon, "third", &replaced).await;

        let abandon = CommandAction::ConvoyAbandon { namespace: None, name: fed.convoy.clone(), reason: "done".into() };
        let abandoned = daemon.execute(abandon).await;
        assert!(matches!(abandoned, CommandValue::ConvoyAbandoned { .. }), "{abandoned:?}");
        daemon.wait_row("the feeder released", "process", "", |row| text(row, "ending") == "Released").await;
        for socket in [&fed.socket, &control] {
            socket_gone(socket, "the server stopped").await;
        }
    }
}

/// Whether `said` names the crew `role` of the vessel of `fed`, and the older build that started
/// its server.
fn names_the_older_build(said: &str, fed: &Fed, role: &str) -> bool {
    said.contains(&format!("vessel {} was started by an older build of flotilla", fed.vessel()))
        && said.contains(&format!("its crew {role} "))
}

/// Sends each line logged to a test that waits for one.
struct LogLines(tokio::sync::mpsc::UnboundedSender<String>);

impl std::io::Write for LogLines {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let _ = self.0.send(String::from_utf8_lossy(bytes).into_owned());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// Behaviour (#5547): a crew whose server an older build started, with one socket, is neither lost
// nor harmed. A message to it waits, and says which crew cannot take it and that an older build
// started it. Once the server's process ends, the crew is relaunched on one of this build's,
// carries on its thread and takes the message.
#[tokio::test(start_paused = true)]
async fn a_message_to_a_crew_of_an_older_build_says_so_and_waits_for_its_server_to_end() {
    let (lines, mut logged) = tokio::sync::mpsc::unbounded_channel();
    let writer = move || LogLines(lines.clone());
    let subscriber = tracing_subscriber::fmt().with_ansi(false).with_max_level(tracing::Level::WARN).with_writer(writer).finish();
    let _logs = tracing::dispatcher::set_default(&flotilla_log_testkit::dispatch(subscriber));
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let fed = Fed::start(&daemon, "older", &kind).await;
    let older = OneSocket::of(&fed.socket, &control_socket(&fed.socket));

    tell(&daemon, &fed.convoy, "meanwhile", "Now write the tests.").await;
    // Why a message waits is read with it and changes no row: that its crew was refused it is logged.
    let refused = async { while !names_the_older_build(&logged.recv().await.expect("the daemon logs"), &fed, "coder") {} };
    tokio::time::timeout(Duration::from_secs(600), refused).await.expect("the crew is refused its message");
    let (state, reason) = status(&daemon, "meanwhile").await;
    assert!(state == "Pending" && names_the_older_build(&reason, &fed, "coder"), "{state}: {reason}");

    drop(older);
    let relaunched = daemon.wait_row("the coder relaunched", "agent_session", "", |row| {
        text(row, "resource.name") != fed.session && text(row, "thread_id") == fed.thread
    });
    let (relaunched, ()) = tokio::join!(relaunched, kill_server(&fed.socket));
    received(&daemon, "meanwhile", text(&relaunched, "resource.name")).await;
}

// Behaviour (#5547): a role started in a vessel whose server an older build started is refused, and
// its convoy fails saying so. A failed convoy's crew is stopped as an abandoned one's is: here that is
// refused for the same reason, and a person is told which crew it is and that an older build started
// it. Its server goes on running until its process is ended, and the crew is then released.
#[tokio::test(start_paused = true)]
async fn stopping_a_crew_of_an_older_build_says_so_until_its_server_ends() {
    use flotilla_resources::Message;
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let mut start = flotilla_dummy_fleet::catalog::dispatch("older", CrewMix::CoderReviewer.workflow_name(), &kind);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.agent_overrides = vec!["coding=dummy:feeder".parse().expect("the dummy harness declares it")];
    let fed = Fed::started(&daemon, "older", daemon.execute(start).await).await;
    let older = OneSocket::of(&fed.socket, &control_socket(&fed.socket));
    let context = CrewCommandContext {
        namespace: Some(flotilla_daemon_testkit::daemon::NAMESPACE.into()),
        convoy: Some(fed.convoy.clone()),
        vessel_ref: Some(fed.vessel().to_owned()),
        role: Some("coder".into()),
        ..Default::default()
    };
    let (target, message) = ("reviewer".into(), "Review this.".into());
    let handoff = CommandAction::CrewHandoff { context, target, message, carries: Vec::new(), reassign: Vec::new() };
    daemon.execute(handoff).await;
    daemon
        .wait_row("the reviewer's launch refused", "process", "", |row| {
            text(row, "state") == "GaveUp" && names_the_older_build(text(row, "cause_detail"), &fed, "reviewer")
        })
        .await;
    // The failure ends the convoy, and with it the coder: nobody has to abandon it.
    daemon
        .wait_convoy_named(&fed.convoy, "the convoy failed, saying why", |found| {
            found.finished_at().is_some() && names_the_older_build(found.message().unwrap_or_default(), &fed, "reviewer")
        })
        .await;
    daemon.wait::<Message>("a person told why", |message| names_the_older_build(&message.spec.body, &fed, "coder")).await;
    let entries = ask(&fed.socket, reqwest::Method::GET, "/feeders", None).await;
    assert_eq!(entries[0]["state"], "running", "the coder's feeder is left alone: {entries}");

    drop(older);
    let released = daemon.wait_row("the feeder released", "process", "", |row| text(row, "ending") == "Released");
    tokio::join!(released, kill_server(&fed.socket));
}

// Behaviour (#5547): on a host whose own `fearnought` is older than this flotilla, a feeder's launch
// is refused once and for good, and its convoy fails saying which program it is and what to do. No
// server is started with it, and no directory made for one.
#[tokio::test(start_paused = true)]
async fn a_host_with_an_older_fearnought_refuses_a_feeder_and_says_why() {
    let programs = flotilla_test_support::TestDir::new().expect("a directory");
    let older = older_fearnought(programs.path());
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).fearnought_server(older.clone()).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "older", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let convoy = convoy_named(&daemon, "older").await;
    let says = |said: &str| {
        let path = older.display().to_string();
        [path.as_str(), "the host", "older than this flotilla", "up to date"].iter().all(|part| said.contains(part))
    };
    daemon.wait_convoy_named(&convoy, "failed for its host's fearnought", |read| says(&format!("{read:?}"))).await;
    tokio::time::sleep(Duration::from_secs(3600)).await;
    let launches = daemon.rows("process", "").await;
    let feeders: Vec<_> = launches.iter().filter(|row| text(row, "resource.name").starts_with("feeder-")).collect();
    assert!(matches!(&feeders[..], [row] if text(row, "state") == "GaveUp" && says(text(row, "cause_detail"))), "{feeders:?}");
    assert!(!programs.path().join("ran").exists(), "no server was started");
    assert!(!daemon.config_dir().join("fearnought").exists(), "nothing was made for one");
}

// Behaviour: a feeder whose removal keeps failing is told to a person. A week on, its vessel's own
// records are archived while the feeder is still there, and the message waits with it; once the
// feeder is removed the message goes too, though nothing names its vessel any more.
#[tokio::test(start_paused = true)]
async fn what_a_person_was_told_of_a_feeder_goes_with_it_though_its_vessel_was_archived_first() {
    const WAITING: &str = r#"to == "operator" && state == "waiting""#;
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).archive_store(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let fed = Fed::start(&daemon, "left", &kind).await;
    let older = OneSocket::of(&fed.socket, &control_socket(&fed.socket));
    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: fed.convoy.clone(), reason: "done".into() };
    let abandoned = daemon.execute(abandon).await;
    assert!(matches!(abandoned, CommandValue::ConvoyAbandoned { .. }), "{abandoned:?}");
    let could_not_be_removed = |row: &Row| text(row, "body").contains("could not be removed");
    let told = daemon.wait_row("a person told", "inbox", WAITING, could_not_be_removed).await;

    let daemon = down_for_a_week(daemon).await;
    let vessels = daemon.rows("vessel", "").await;
    assert!(vessels.iter().all(|row| text(row, "resource.name") != fed.vessel()), "its vessel is archived: {vessels:?}");
    let waiting = daemon.rows("inbox", WAITING).await;
    assert!(waiting.iter().any(|row| row["address"] == told["address"]), "the feeder is not removed yet: {waiting:?}");

    drop(older);
    let its = format!("address == {}", told["address"]);
    let withdrawn = daemon.wait_row("what the person was told withdrawn", "inbox", &its, |row| text(row, "state") == "over");
    tokio::join!(withdrawn, kill_server(&fed.socket));
    assert!(daemon.rows("process", "").await.iter().all(|row| text(row, "state") == "Gone"), "the feeder is removed");
}

/// What `fearnought` answers `args`, run on `daemon`'s host.
async fn ran(daemon: &TestDaemon, args: &[&str]) -> std::process::Output {
    let (_, program) = binaries().iter().find(|(name, _)| name == "fearnought").expect("fearnought is built");
    let mut command = std::process::Command::new(program);
    let runtime = daemon.tender_runtime();
    let tender = runtime.parent().expect("Tender's root");
    command.args(args).env("FLOTILLA_DAEMON_SOCKET", daemon.main_socket()).env("TENDER_ROOT", tender);
    tokio::task::spawn_blocking(move || command.output().expect("fearnought runs")).await.expect("fearnought")
}

// Behaviour: `fearnought` finds a crew by the name its convoy was started with, alone or with its
// project, as `flotilla convoy` does, and its list shows that name beside the crew's address.
#[tokio::test(start_paused = true)]
async fn a_conversation_is_found_by_the_name_its_convoy_was_started_with() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "brief-5462", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let ready = |row: &Row| text(row, "state") == "Realised" && !text(row, "thread").is_empty();
    daemon.wait_row("the coder's thread", "process", "", ready).await;
    servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
    let record = daemon.convoy_of("brief-5462").launch.name;
    let named = format!("brief-5462@{FLEET_PROJECT}");

    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let listed = ran(&daemon, &["list"]).await;
    let line = text(&listed.stdout).lines().find(|line| line.contains(&record)).map(str::to_owned);
    assert!(line.as_ref().is_some_and(|line| line.contains(&named)), "{line:?}: {listed:?}");
    let json = text(&ran(&daemon, &["list", "--json"]).await.stdout);
    let json: serde_json::Value = serde_json::from_str(json.trim()).unwrap_or_else(|error| panic!("{error}: {json}"));
    assert_eq!(json["convoy"], named.as_str(), "{json}");

    for target in [record.as_str(), "brief-5462", &named, &format!("project:{FLEET_PROJECT}/convoy:brief-5462/role:coder")] {
        let read = ran(&daemon, &["read", target]).await;
        assert!(read.status.success() && text(&read.stdout).contains("echo: "), "{target}: {read:?}");
    }
    let waited = ran(&daemon, &["wait", &named, "--timeout", "20"]).await;
    assert!(waited.status.success(), "{waited:?}");
    let elsewhere = ran(&daemon, &["read", "brief-5462@elsewhere"]).await;
    assert!(!elsewhere.status.success() && text(&elsewhere.stderr).contains("brief-5462@elsewhere"), "{elsewhere:?}");
}
