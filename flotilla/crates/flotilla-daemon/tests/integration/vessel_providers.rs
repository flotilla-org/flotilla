//! What a vessel gets from its host, whichever provider makes it: flotilla's own Docker provider,
//! or a drydockd (#5159). Each behaviour is written once and run over both.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::table::Row;
use flotilla_resources::{Convoy, ConvoyPhase, ResourceObject};

/// Runs each behaviour, given the fulfilment kind its vessels are placed by, over both providers.
macro_rules! over_both_providers {
    ($($behaviour:ident),+ $(,)?) => {
        mod docker {
            $(#[tokio::test(start_paused = true)]
            async fn $behaviour() {
                super::$behaviour(super::DUMMY_FULFILMENT_KIND).await;
            })+
        }
        mod drydock {
            $(#[tokio::test(start_paused = true)]
            async fn $behaviour() {
                super::$behaviour(super::DUMMY_CLOUD_FULFILMENT_KIND).await;
            })+
        }
    };
}

over_both_providers!(a_leftover_environment_is_reclaimed_after_its_grace, a_restarted_daemon_adopts_its_running_vessels);

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default()
}

async fn realised(daemon: &TestDaemon) -> String {
    let row = daemon.wait_row("a Realised environment", "environment", "", |row| {
        text(row, "state") == "Realised" && !text(row, "resource.name").starts_with("host-direct-")
    });
    text(&row.await, "resource.name").to_owned()
}

// Its record ended Lost, yet the vendor still holds the backing: no controller tears it down, so the
// host's sweep does, ten minutes later, and leaves the vessel's next environment running.
async fn a_leftover_environment_is_reclaimed_after_its_grace(kind: &str) {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    daemon.dispatch(CrewMix::Coder, kind).await;
    let left = realised(&daemon).await;
    assert!(daemon.vendor().stop(&left));
    daemon.wait_row("Lost", "environment", "", |row| text(row, "resource.name") == left && text(row, "ending") == "Lost").await;
    tokio::time::sleep(Duration::from_secs(9 * 60)).await;
    let counts = daemon.counts();
    assert_eq!((counts.environments_destroyed, counts.live_environments), (0, 2), "within the grace: {counts:?}");
    tokio::time::sleep(Duration::from_secs(4 * 60)).await;
    let counts = daemon.counts();
    assert_eq!((counts.environments_destroyed, counts.live_environments), (1, 1), "past the grace: {counts:?}");
    assert_ne!(realised(&daemon).await, left);
}

async fn landed(daemon: &TestDaemon, convoy: &str) {
    let in_phase = |found: &ResourceObject<Convoy>| {
        found.metadata.name == convoy && found.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Landed)
    };
    daemon.wait("Landed", in_phase).await;
}

// A restarted daemon finds its running vessels again: the vendor's backings and
// the crew's process survive, and the convoy lands with nothing provisioned or
// launched twice.
async fn a_restarted_daemon_adopts_its_running_vessels(kind: &str) {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 5000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, kind).await;
    let name = realised(&daemon).await;
    daemon.wait("a launched coder", |_: &ResourceObject<Convoy>| daemon.counts().sessions_launched == 1).await;
    let daemon = daemon.restart().await;
    landed(&daemon, &convoy).await;
    let counts = daemon.counts();
    assert_eq!(
        (counts.sessions_launched, counts.environments_provisioned, counts.command_errors, counts.hook_failures),
        (1, 1, 0, 0),
        "{counts:?}"
    );
    // The adopted backing is the one torn down once the convoy lands.
    daemon
        .wait_row("its environment Gone", "environment", "", |row| text(row, "resource.name") == name && text(row, "state") == "Gone")
        .await;
    assert_eq!(daemon.counts().environments_destroyed, 1);
}
