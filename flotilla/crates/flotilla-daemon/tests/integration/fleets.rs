//! A host names its fleet in `daemon.toml`, and follows only its own fleet's front doors (#4980):
//! one Tender may trust hosts of several fleets, and the fleet is flotilla's boundary on top.

use std::collections::BTreeSet;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_resources::Host;

use crate::logged;

async fn host(name: &str, fleet: &str) -> TestDaemon {
    TestDaemon::builder().settings(&format!("host_name = \"{name}\"\nfleet = \"{fleet}\"\n")).tender(true).start().await
}

/// The hosts `daemon` holds records of, by name: its own and those of the homes it follows.
async fn hosts(daemon: &TestDaemon) -> BTreeSet<String> {
    daemon.every::<Host>().await.into_iter().map(|host| host.spec.display_name).collect()
}

// Three hosts whose Tenders all trust each other, so each holds a Binding of every other's front
// door: two of fleet `a` and one of fleet `b`. Each of fleet `a` follows the other, and none
// follows a host of the other fleet, which ignores the Binding of its door, naming that fleet.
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
}
