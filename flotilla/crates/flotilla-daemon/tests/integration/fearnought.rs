//! A crew agent run as a conversation of its vessel's Fearnought server (#4531): the real server
//! and its test feeder on a host-direct vessel, through the daemon's production paths.

use crate::text;
use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FEEDER_FULFILMENT_KIND, FLEET_PROJECT};
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction};
use flotilla_resources::DispatchWeightsSpec;
use tender_types::{api::PublicationEntry, Availability};

use crate::{dummy_accounts::declare, host_direct_kind};

/// Starts a convoy of the coder mix on `kind`, its coder chosen as `choice`.
async fn start(daemon: &TestDaemon, name: &str, kind: &str, choice: &str) -> CommandValue {
    let mut start = flotilla_dummy_fleet::catalog::dispatch(name, CrewMix::Coder.workflow_name(), kind);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.agent_overrides = vec![choice.parse().expect("the dummy harness declares it")];
    daemon.execute(start).await
}

/// The vessels' Fearnought servers Tender lists available.
async fn servers(daemon: &TestDaemon) -> Vec<PublicationEntry> {
    let publications = daemon.publications().await.into_iter();
    publications
        .filter(|entry| entry.publication.label.0 == "agent-view" && entry.publication.availability == Availability::Available)
        .collect()
}

/// Waits, in virtual time, until `done` holds of the servers Tender lists.
async fn servers_until(daemon: &TestDaemon, what: &str, done: impl Fn(&[PublicationEntry]) -> bool) -> Vec<PublicationEntry> {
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
        let daemon = TestDaemon::builder().host_direct(true).fearnought(true).feeders(feeders).claude_code(true).start().await;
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
    let convoy =
        daemon.list::<flotilla_resources::Convoy>().await.into_iter().find(|convoy| convoy.spec.role.starts_with("fed")).expect("convoy");
    let convoy = convoy.metadata.name;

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
    let hidden = std::path::Path::new(&socket).with_extension("hidden");

    std::fs::rename(&socket, &hidden).expect("hide the socket");
    assert!(daemon.vendor().fail_commands(&environment, "kill -0", u64::MAX), "{running:?}");
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    let state = async |when: &str| {
        let rows = daemon.rows("process", "").await;
        let row = rows.iter().find(|row| text(row, "resource.name") == feeder).unwrap_or_else(|| panic!("{when}: {rows:?}"));
        assert_eq!(text(row, "state"), "Realised", "{when}: {row:?}");
    };
    state("while nothing answers").await;

    std::fs::rename(&hidden, &socket).expect("restore the socket");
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
    let record = daemon.list::<flotilla_resources::Convoy>().await.into_iter().find(|record| record.spec.role == "kept").expect("convoy");
    daemon.wait_row("the feeder's launch failed", "process", "", |row| text(row, "state") == "GaveUp").await;
    let kept = daemon
        .wait::<flotilla_resources::Artifact>("the server's log kept", |artifact| {
            artifact.spec.convoy == record.metadata.name && artifact.spec.kind == "server-log"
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

// A feeder that ends on its own, its server's only one, is Lost with the reason, its server stops
// and is withdrawn, and it is not started again.
#[tokio::test(start_paused = true)]
async fn a_feeder_that_exits_stops_its_idle_server_and_stays_stopped() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "exits", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let running = daemon.wait_row("the coder's feeder running", "process", "", |row| text(row, "state") == "Realised").await;
    let socket =
        servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await[0].endpoint.clone().expect("a socket");

    // Its feeder ends as a feeder's own exit does, through its server.
    stop_feeder(&socket, text(&running, "identity")).await;
    let ended = daemon
        .wait_row("the feeder lost as it exited", "process", "", |row| {
            text(row, "resource.name") == text(&running, "resource.name") && text(row, "state") == "Gone"
        })
        .await;
    assert_eq!(text(&ended, "ending"), "Lost");
    servers_until(&daemon, "the server withdrawn", |listed| listed.is_empty()).await;
    socket_gone(&socket, "the server stopped").await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(daemon.rows("process", "").await.len(), 1, "no next launch");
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

/// Ends feeder `id` on the server at `socket`, as its own exit would.
async fn stop_feeder(socket: &std::path::Path, id: &str) {
    use flotilla_provider_runtime::{ChannelLabel, HttpClient, ReqwestHttpClient};
    let client = ReqwestHttpClient::local(socket).expect("a client");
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
    let convoy =
        daemon.list::<flotilla_resources::Convoy>().await.into_iter().find(|convoy| convoy.spec.role.starts_with("talk")).expect("convoy");
    let convoy = convoy.metadata.name;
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

async fn ask(socket: &std::path::Path, method: reqwest::Method, path: &str, body: Option<serde_json::Value>) -> serde_json::Value {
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
    assert!(response.status().is_success(), "{path}: {} {}", response.status(), String::from_utf8_lossy(response.body()));
    serde_json::from_slice(response.body()).expect("a JSON answer")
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
    let started = ask(&socket, reqwest::Method::POST, "/feeders", Some(serde_json::json!({ "argv": argv, "cwd": request.cwd }))).await;
    let id = started["id"].as_u64().expect("a feeder id");

    let mut entry = serde_json::Value::Null;
    for _ in 0..400 {
        let listed = ask(&socket, reqwest::Method::GET, "/feeders", None).await;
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
    let convoys = daemon.list::<flotilla_resources::Convoy>().await;
    let convoy = convoys.into_iter().find(|convoy| convoy.spec.role.starts_with(role)).expect("convoy");
    convoy
        .status
        .and_then(|status| status.attention)
        .filter(|attention| attention.source == "launch-progress")
        .map(|attention| attention.reason)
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

// A feeder seat that ran is past its launch (#4622): once its feeder exits, it is no launch stall
// however long the bound has passed, but a seat whose agent is gone, Stalled as a terminal seat's
// is.
#[tokio::test(start_paused = true)]
async fn a_feeder_that_ran_and_exited_stalls_its_seat_and_is_no_launch_stall() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "down", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let running = daemon.wait_row("the coder's feeder running", "process", "", |row| text(row, "state") == "Realised").await;
    let launch = text(&running, "resource.name").to_owned();
    let socket =
        servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await[0].endpoint.clone().expect("a socket");
    stop_feeder(&socket, text(&running, "identity")).await;
    daemon
        .wait_row("the feeder lost as it exited", "process", "", |row| text(row, "resource.name") == launch && text(row, "state") == "Gone")
        .await;
    assert_eq!(launch_attention_after_the_bound(&daemon, "down").await, None);
    let convoy = daemon.list::<flotilla_resources::Convoy>().await.into_iter().find(|convoy| convoy.spec.role.starts_with("down"));
    assert_eq!(convoy.as_ref().and_then(coder_phase), Some(flotilla_resources::CrewWorkPhase::Stalled), "{convoy:?}");
}

/// The phase of the coder's work in convoy `convoy`.
fn coder_phase(convoy: &flotilla_resources::ResourceObject<flotilla_resources::Convoy>) -> Option<flotilla_resources::CrewWorkPhase> {
    let crew = convoy.status.as_ref()?.crew_work.values().find_map(|roles| roles.get("coder"))?;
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
    use flotilla_resources::{Convoy, CrewWorkPhase};
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "seat", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let ours = |convoy: &flotilla_resources::ResourceObject<Convoy>| convoy.spec.role.starts_with("seat");
    daemon.wait::<Convoy>("the coder Working", |convoy| ours(convoy) && coder_phase(convoy) == Some(CrewWorkPhase::Working)).await;
    let socket =
        servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await[0].endpoint.clone().expect("a socket");

    let interrupted =
        daemon.wait::<Convoy>("the coder Interrupted", |convoy| ours(convoy) && coder_phase(convoy) == Some(CrewWorkPhase::Interrupted));
    tokio::join!(interrupted, kill_server(&socket));
}

// Behaviour (#4742): a feeder relaunched after its vessel's server is lost continues its crew's
// conversation: the new launch resumes the thread its first launch ran, and its AgentSession is
// identified with that thread.
#[tokio::test(start_paused = true)]
async fn a_feeder_relaunched_after_its_server_is_lost_continues_its_thread() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let started = start(&daemon, "continued", &kind, "coding=dummy:feeder").await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let first = daemon.wait_row("the coder's feeder running", "process", "", |row| text(row, "state") == "Realised").await;
    let first = text(&first, "resource.name").to_owned();
    let identified = daemon
        .wait_row("the first launch's thread identified", "agent_session", "", |row| {
            text(row, "resource.name") == first && !text(row, "thread_id").is_empty()
        })
        .await;
    let thread = text(&identified, "thread_id").to_owned();
    let socket =
        servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await[0].endpoint.clone().expect("a socket");

    let relaunched = daemon.wait_row("the coder's feeder relaunched", "process", "", |row| {
        text(row, "state") == "Realised" && !text(row, "resource.name").is_empty() && text(row, "resource.name") != first
    });
    let (relaunched, ()) = tokio::join!(relaunched, kill_server(&socket));
    let relaunched = text(&relaunched, "resource.name").to_owned();
    let continued = daemon
        .wait_row("the relaunch's thread identified", "agent_session", "", |row| {
            text(row, "resource.name") == relaunched && !text(row, "thread_id").is_empty()
        })
        .await;
    assert_eq!(text(&continued, "thread_id"), thread, "the relaunch continues the first launch's thread");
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
    let convoys = daemon.list::<flotilla_resources::Convoy>().await;
    convoys.into_iter().find(|convoy| convoy.spec.role.starts_with(role)).expect("convoy").metadata.name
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
