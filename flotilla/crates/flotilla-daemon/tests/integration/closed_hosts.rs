//! A host whose `daemon.toml` sets `takes_crews = false`: neither kind it seeds for itself is there,
//! what is asked of them is refused naming the setting, and the drydock kinds it drives still place.

use crate::text;
use flotilla_daemon_testkit::{
    daemon::{TestDaemon, NAMESPACE},
    front_door::invoke_verb,
};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix, DUMMY_CLOUD_FULFILMENT_KIND},
    DUMMY_AGENT_ADAPTER,
};
use flotilla_protocol::{table::Row, CommandAction, CommandValue, ConvoyPreview};
use flotilla_resources::{
    definition_provenance::{
        MANIFEST_PATH_ANNOTATION, MANIFEST_RECONCILER_ROOT_ANNOTATION, MANIFEST_REVISION_ANNOTATION, MANIFEST_SOURCE_ANNOTATION,
    },
    FulfilmentKind, Host, ResourceObject, MANAGED_BY_LABEL, TASK_WORKFLOW,
};
use serde_json::{json, Value};

const SETTING: &str = "takes_crews = false";

/// Stops `daemon`, edits its `daemon.toml` as an operator does, and starts it again.
async fn restart_with(daemon: TestDaemon, takes_crews: Option<bool>) -> TestDaemon {
    let path = daemon.config_dir().join("daemon.toml");
    let mut config: toml::Table = std::fs::read_to_string(&path).expect("daemon.toml").parse().expect("daemon.toml parses");
    config.remove("takes_crews");
    config.extend(takes_crews.map(|takes| ("takes_crews".to_owned(), takes.into())));
    let stopped = daemon.stop().await;
    std::fs::write(&path, toml::to_string(&config).expect("daemon.toml")).expect("write daemon.toml");
    stopped.start().await
}

/// The names of the kinds `daemon`'s own host is seeded: host-direct, then Docker.
async fn built_in(daemon: &TestDaemon) -> [String; 2] {
    let name = daemon.host_name().to_string();
    let hosts = daemon.list::<Host>().await;
    let id = &hosts.iter().find(|host| host.spec.display_name == name).expect("the daemon's own host").metadata.name;
    [format!("host-direct-{id}"), format!("docker-on-{id}")]
}

async fn listed(daemon: &TestDaemon) -> Vec<String> {
    let CommandValue::FulfilmentList(list) = daemon.execute(CommandAction::QueryFulfilmentList {}).await else { panic!("no listing") };
    list.kinds.into_iter().map(|row| row.name).collect()
}

/// `verb` for a small task in the fleet's project, pinned to `placement` when there is one.
pub(crate) async fn ask(daemon: &TestDaemon, verb: &str, placement: Option<&str>) -> Value {
    let directory = tempfile::Builder::new().prefix("fv-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let _serving = daemon.serve_socket(&socket);
    let mut params = json!({ "brief": "Find where X is decided.", "workflow": TASK_WORKFLOW, "agent": DUMMY_AGENT_ADAPTER });
    params.as_object_mut().expect("params").extend(placement.map(|kind| ("placement".to_owned(), json!(kind))));
    let (status, answer) = invoke_verb(&socket, verb, &format!("project:{}", catalog::FLEET_PROJECT), params).await;
    assert_eq!(status, 200, "{verb}: {answer}");
    answer["outcomes"][0].clone()
}

pub(crate) async fn preview(daemon: &TestDaemon, placement: Option<&str>) -> ConvoyPreview {
    let outcome = ask(daemon, "convoy.preview", placement).await;
    assert_eq!(outcome["status"], json!("done"), "{outcome}");
    serde_json::from_value(outcome["result"].clone()).expect("a preview")
}

/// A preview and a start pinned to `kind` are each refused, naming the setting.
async fn refused_by_the_setting(daemon: &TestDaemon, kind: &str) {
    let preview = preview(daemon, Some(kind)).await;
    assert!(!preview.ready && preview.refusals.iter().any(|refusal| refusal.reason.contains(SETTING)), "{kind}: {preview:?}");
    let started = ask(daemon, "convoy.start", Some(kind)).await;
    assert_eq!(started["status"], json!("refused"), "{kind}: {started}");
    assert!(started["reason"].as_str().unwrap_or_default().contains(SETTING), "{kind}: {started}");
}

// Set, both built-in kinds go at the next start and a preview or a start on either is refused naming
// the setting; an unpinned preview offers neither; a drydock kind the daemon drives still places.
// Taken out, both kinds are back at the next start.
#[tokio::test(start_paused = true)]
async fn a_closed_host_offers_no_kind_of_its_own_until_it_is_opened() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 600000").start().await;
    let own = built_in(&daemon).await;
    let before = listed(&daemon).await;
    assert!(own.iter().all(|kind| before.contains(kind)), "seeded by default: {before:?}");

    let daemon = restart_with(daemon, Some(false)).await;
    let closed = listed(&daemon).await;
    assert_eq!(closed, before.iter().filter(|kind| !own.contains(kind)).cloned().collect::<Vec<_>>(), "only the built-in kinds go");
    for kind in &own {
        refused_by_the_setting(&daemon, kind).await;
    }
    let unpinned = preview(&daemon, None).await;
    let placement = unpinned.fields.iter().find(|field| field.name == "placement").expect("a placement field");
    for kind in &own {
        assert_ne!(placement.value, json!(kind), "{placement:?}");
        let option = placement.options.iter().find(|option| option.value == *kind).expect("the refused machine is told of");
        assert!(option.refused.as_deref().is_some_and(|reason| reason.contains(SETTING)), "{option:?}");
    }
    let host = daemon.list::<Host>().await.into_iter().next().expect("the host");
    assert!(host.status.as_ref().is_some_and(|status| status.ready && !status.is_degraded()), "closed by choice, not at fault: {host:?}");
    daemon.dispatch(CrewMix::Coder, DUMMY_CLOUD_FULFILMENT_KIND).await;
    daemon.wait_row("a crew on the drydock kind", "vessel", "", |row| text(row, "state") == "Realised").await;

    let daemon = restart_with(daemon, None).await;
    let opened = listed(&daemon).await;
    assert!(own.iter().all(|kind| opened.contains(kind)), "both are back: {opened:?}");
    for kind in &own {
        let opened = preview(&daemon, Some(kind)).await;
        assert!(!format!("{opened:?}").contains(SETTING), "{opened:?}");
    }
}

// A host that runs crews itself, and so has all a start needs, refuses them for the setting alone;
// a crew already there stays.
#[tokio::test(start_paused = true)]
async fn a_host_that_can_run_a_crew_refuses_it_for_the_setting_alone() {
    let daemon = TestDaemon::builder().host_direct(true).agent("turn_delay_ms = 600000").start().await;
    let [host_direct, _] = built_in(&daemon).await;
    assert!(preview(&daemon, Some(&host_direct)).await.ready);
    let running = daemon.dispatch(CrewMix::Coder, &host_direct).await;
    let realised = |row: &Row| text(row, "convoy") == running && text(row, "state") == "Realised";
    daemon.wait_row("a crew on the open host", "vessel", "", realised).await;

    let daemon = restart_with(daemon, Some(false)).await;
    refused_by_the_setting(&daemon, &host_direct).await;
    tokio::time::sleep(std::time::Duration::from_secs(120)).await;
    let convoys: Vec<String> = daemon.convoys().into_iter().map(|convoy| convoy.launch.name).collect();
    assert_eq!(convoys, [running.as_str()], "nothing is admitted for a refused start");
    assert!(daemon.rows("vessel", "").await.iter().any(realised), "the crew already there stays");
    assert_eq!(daemon.counts().sessions_launched, 1, "and is not launched again");

    let daemon = restart_with(daemon, Some(true)).await;
    let started = ask(&daemon, "convoy.start", Some(&host_direct)).await;
    assert_eq!(started["status"], json!("done"), "{started}");
    let started = |row: &Row| text(row, "convoy") != running && text(row, "state") == "Realised";
    daemon.wait_row("a crew on the opened host", "vessel", "", started).await;
}

// A kind something else manages under a built-in name is left alone, as seeding leaves it.
#[tokio::test(start_paused = true)]
async fn a_closed_host_keeps_a_kind_something_else_manages() {
    let daemon = restart_with(TestDaemon::builder().start().await, Some(false)).await;
    let [_, docker] = built_in(&daemon).await;
    let host = docker.strip_prefix("docker-on-").expect("a Docker kind's name");
    let document = json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "FulfilmentKind",
        "metadata": {
            "name": docker,
            "namespace": NAMESPACE,
            "labels": { MANAGED_BY_LABEL: "manifest" },
            // As the manifest reconciler writes it.
            "annotations": {
                MANIFEST_RECONCILER_ROOT_ANNOTATION: "ops",
                MANIFEST_SOURCE_ANNOTATION: "ops",
                MANIFEST_PATH_ANNOTATION: "kinds.yaml",
                MANIFEST_REVISION_ANNOTATION: "revision-1",
            },
        },
        "spec": catalog::fulfilment_kind(host),
    });
    let applied = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(matches!(applied, CommandValue::ResourceObject(_)), "{applied:?}");

    let daemon = restart_with(daemon, Some(false)).await;
    assert!(listed(&daemon).await.contains(&docker));
    assert!(preview(&daemon, Some(&docker)).await.refusals.iter().all(|refusal| !refusal.reason.contains(SETTING)));
}

// Another home, where the project's convoys are admitted, refuses the closed host's kinds for the
// same reason.
#[tokio::test(start_paused = true)]
async fn another_home_refuses_a_closed_host_naming_the_setting() {
    let home = TestDaemon::builder().settings("host_name = \"home\"\n").tender(true).start().await;
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    let closed = TestDaemon::builder().settings("host_name = \"closed\"\ntakes_crews = false\n").tender(true).start().await;
    let own = built_in(&closed).await;
    TestDaemon::trust(&home, &closed).await;
    home.wait("the closed host", |host: &ResourceObject<Host>| host.spec.display_name == "closed" && host.status.is_some()).await;
    assert!(home.list::<FulfilmentKind>().await.iter().all(|kind| !own.contains(&kind.metadata.name)));
    for kind in &own {
        refused_by_the_setting(&home, kind).await;
    }
}
