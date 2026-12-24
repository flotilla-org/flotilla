//! A host names its fleet in `daemon.toml`, and follows only its own fleet's front doors (#4980):
//! one Tender may trust hosts of several fleets, and the fleet is flotilla's boundary on top.

use std::{collections::BTreeSet, path::Path};

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_daemon_testkit::daemon::NAMESPACE;
use flotilla_dummy_fleet::catalog::CrewMix;
use flotilla_protocol::{
    result_set::{front_door_publication_name, FLEET_HEADER},
    versions::{self, Interface},
};
use flotilla_protocol::{CommandAction, CommandValue};
use flotilla_resources::{FleetDesignation, Host, ResourceObject, WorkflowTemplate, FLEET_DESIGNATION_NAME};
use http_body_util::BodyExt;
use tender_types::{paths::binding_path, PublicationId, Scope};

use crate::logged;

async fn host(name: &str, fleet: &str) -> TestDaemon {
    TestDaemon::builder().settings(&format!("host_name = \"{name}\"\nfleet = \"{fleet}\"\n")).tender(true).start().await
}

/// How `door` answers a host's `method` of `target` that names `fleet`: its status and body.
async fn as_host_of(door: &Path, fleet: &str, method: hyper::Method, target: &str) -> (hyper::StatusCode, String) {
    // Tender relays the request in its own real time: the runtime waits on it as its own work.
    let _busy = rigging_process::busy::busy();
    let stream = tokio::net::UnixStream::connect(door).await.expect("connect through the Binding");
    let (mut sender, connection) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.expect("handshake");
    tokio::spawn(connection);
    let request = hyper::Request::builder()
        .method(method)
        .uri(target)
        .header(hyper::header::HOST, "flotilla.local")
        .header(hyper::header::ACCEPT, "application/jsonl")
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .header(versions::HEADER, Interface::Hosts.range().to_string())
        .header(FLEET_HEADER, fleet)
        .body(http_body_util::Full::new(bytes::Bytes::from_static(b"{}")))
        .expect("request");
    let response = sender.send_request(request).await.expect("response");
    let status = response.status();
    (status, String::from_utf8_lossy(&response.into_body().collect().await.expect("body").to_bytes()).into_owned())
}

/// The hosts `daemon` holds records of, by name: its own and those of the homes it follows.
async fn hosts(daemon: &TestDaemon) -> BTreeSet<String> {
    daemon.every::<Host>().await.into_iter().map(|host| host.spec.display_name).collect()
}

// Three hosts whose Tenders all trust each other, so each holds a Binding of every other's front
// door: two of fleet `a` and one of fleet `b`. Each of fleet `a` follows the other, and none
// follows a host of the other fleet, which ignores the Binding of its door, naming that fleet.
// Reaching a door of fleet `a` through that Binding all the same, fleet `b`'s host is refused both
// replication and a command call, naming both fleets; and a designation of fleet `b` is refused
// at a home of fleet `a`, so its fleet's other host never holds one.
#[tokio::test(start_paused = true)]
async fn hosts_whose_tenders_trust_each_other_follow_only_their_own_fleets_doors() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::DEBUG);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let alpha = host("alpha", "a").await;
    let also = host("also", "a").await;
    let beta = host("beta", "b").await;
    for (one, other) in [(&alpha, &also), (&alpha, &beta), (&also, &beta)] {
        TestDaemon::trust(one, other).await;
    }

    alpha.wait("its fleet's other host followed", |host: &flotilla_resources::ResourceObject<Host>| host.spec.display_name == "also").await;
    also.wait("its fleet's other host followed", |host: &flotilla_resources::ResourceObject<Host>| host.spec.display_name == "alpha").await;
    logged(&logs, &["ignoring another fleet's front door", "fleet=b", "own=a"]).await;
    logged(&logs, &["ignoring another fleet's front door", "fleet=a", "own=b"]).await;

    let fleet_a = BTreeSet::from(["alpha".to_owned(), "also".to_owned()]);
    assert_eq!(hosts(&alpha).await, fleet_a);
    assert_eq!(hosts(&also).await, fleet_a);
    assert_eq!(hosts(&beta).await, BTreeSet::from(["beta".to_owned()]));
    let beta_home = format!("following a home through its front door home={}", beta.home());
    assert!(!logs.text().contains(&beta_home), "a host of fleet a followed fleet b's home");

    let door = binding_path(
        &beta.account_tender().runtime,
        &PublicationId {
            scope: Scope::instance(&alpha.account_tender().identity().await.fingerprint),
            name: front_door_publication_name("a", &alpha.home()),
        },
    );
    for (method, target) in [(hyper::Method::GET, flotilla_schema_sqlite::stream::PATH), (hyper::Method::POST, "/v1/commands")] {
        let (status, refusal) = as_host_of(&door, "b", method, target).await;
        assert_eq!(status, hyper::StatusCode::FORBIDDEN, "{target}: {refusal}");
        assert!(refusal.contains("this host is of fleet `a`") && refusal.contains("names fleet `b`"), "{target}: {refusal}");
    }
    logged(&logs, &["refusing a host of another fleet", "fleet=b", "own=a"]).await;

    // A designation of fleet `b` applied at a home of fleet `a` is refused there, naming both, and
    // so is one naming no fleet, or no homes (#5372), as a charter's is: none reaches the fleet's
    // other host.
    let homes = vec!["a".repeat(64)];
    for (spec, reason) in [
        (serde_json::json!({ "fleet": "b", "project": "fleet", "homes": homes }), "names fleet `b`, and this host's fleet is `a`"),
        (serde_json::json!({ "project": "fleet", "homes": homes }), "names no fleet, and this host's fleet is `a`"),
        (serde_json::json!({ "fleet": "a", "project": "fleet" }), "for fleet `a` names no homes"),
        (serde_json::json!({ "fleet": "a", "project": "fleet", "homes": [] }), "for fleet `a` names no homes"),
    ] {
        let document = serde_json::json!({
            "apiVersion": "flotilla.work/v1",
            "kind": "FleetDesignation",
            "metadata": { "name": FLEET_DESIGNATION_NAME, "namespace": NAMESPACE },
            "spec": spec,
        });
        let refused = also.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        let CommandValue::Error { message } = refused else { panic!("applied, though it {reason}: {refused:?}") };
        assert!(message.contains(reason), "{message}");
    }
    // Written after the refused apply, at the same home: once alpha holds it, it would hold the
    // refused designation too, had it been written.
    also.apply::<WorkflowTemplate>("after-the-refusal", CrewMix::Coder.workflow(0)).await;
    alpha
        .wait("also's later write followed", |template: &ResourceObject<WorkflowTemplate>| template.metadata.name == "after-the-refusal")
        .await;
    let held = alpha.every::<FleetDesignation>().await;
    assert!(
        held.iter().all(|designation| designation.spec.fleet.as_deref() == Some("a") && !designation.spec.homes.is_empty()),
        "a refused designation replicated: {held:?}"
    );
}
