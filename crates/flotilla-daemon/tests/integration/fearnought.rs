//! A crew agent run as a conversation of its vessel's Fearnought server (#4531): the real server
//! and its test feeder on a host-direct vessel, through the daemon's production paths.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::CrewMix;
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction};
use flotilla_resources::{FulfilmentKind, FulfilmentRealisation};
use tender_types::{api::PublicationEntry, Availability};

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default()
}

async fn host_direct_kind(daemon: &TestDaemon) -> String {
    let kinds = daemon.list::<FulfilmentKind>().await;
    let kind = kinds.iter().find(|kind| kind.spec.realisation == FulfilmentRealisation::HostDirect);
    kind.unwrap_or_else(|| panic!("the host's host-direct kind: {kinds:?}")).metadata.name.clone()
}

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
    assert!(!socket.exists(), "the server stopped and its directory went");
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
    assert!(!socket.exists(), "the server stopped");
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(daemon.rows("process", "").await.len(), 1, "no next launch");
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
