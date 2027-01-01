//! A fleet whose hosts run different builds while an update goes round it.
use std::time::Duration;

use flotilla_daemon_testkit::daemon::{OlderBuild, TestDaemon, NAMESPACE};
use flotilla_protocol::{
    commands::{CommandValue, CrewSupervisionAction},
    versions::{Interface, VersionRange, Versions},
    CommandAction,
};
use flotilla_resources::{convoy_reads::ConvoyRead, promises::PromiseState, CrewWorkPhase, Host, ResourceObject};
use serde_json::json;

use crate::{
    inbox_view::invoke,
    stalls_to_people::{ladder, start, worker_in},
    text,
};

/// The build before the commands that settle a promise and resolve a stall had those names.
const BEFORE: OlderBuild = OlderBuild {
    versions: Versions::BUILD
        .with(Interface::ClientSocket, VersionRange::new(23, 24))
        .with(Interface::Hosts, VersionRange::new(25, 27))
        .with(Interface::Vessel, VersionRange::new(23, 23)),
    lacks: &["convoy_settle_promise", "convoy_resolve_stall", "convoy.settle_promise", "convoy.resolve_stall"],
};

/// Two hosts that trust each other, the convoys' home and another, one of them still the older build.
async fn hosts(home_is_older: bool) -> (TestDaemon, TestDaemon) {
    let older = |older: bool| older.then_some(BEFORE);
    let agent = "turn_delay_ms = 60000";
    let home =
        TestDaemon::builder().settings("host_name = \"home\"\n").agent(agent).tender(true).maybe_older(older(home_is_older)).start().await;
    ladder(&home).await;
    // The earlier copy of the seeded project makes its home the convoys'.
    tokio::time::advance(Duration::from_secs(1)).await;
    let away =
        TestDaemon::builder().settings("host_name = \"away\"\n").agent(agent).tender(true).maybe_older(older(!home_is_older)).start().await;
    TestDaemon::trust(&home, &away).await;
    (home, away)
}

/// Waits until `host`'s record of the host called `of` says it runs this build.
async fn knows_this_build(host: &TestDaemon, of: &str) {
    let versions = Versions::BUILD.to_string();
    let updated = |record: &ResourceObject<Host>| {
        record.spec.display_name == of && record.status.as_ref().and_then(|status| status.interface_versions.as_ref()) == Some(&versions)
    };
    host.wait("the host's versions", updated).await;
}

/// A convoy at `home` whose worker stopped to ask, known at `away` too.
async fn stopped_convoy(home: &TestDaemon, away: &TestDaemon, name: &str) -> String {
    let convoy = start(home, name, "reporter ask=Which?,Sure?").await;
    worker_in(home, &convoy, CrewWorkPhase::Stalled).await;
    away.wait_convoy_named(&convoy, "the convoy replicated", |_| true).await;
    convoy
}

async fn promise_is(home: &TestDaemon, convoy: &str, state: PromiseState) {
    let settled = |read: &ConvoyRead| {
        let mut promises = read.launch.promises.values().flat_map(|roles| roles.values()).flatten();
        promises.any(|promise| promise.id == "template/report" && promise.state == state)
    };
    home.wait_convoy_named(convoy, "its promise settled", settled).await;
}

/// Runs the renamed commands, and a verb by its name in `away`'s build, at `away` on convoys of `home`.
async fn runs_what_was_renamed(home: &TestDaemon, away: &TestDaemon, away_is_older: bool, round: &str) {
    let convoy = stopped_convoy(home, away, &format!("command-{round}")).await;
    let resumed = away
        .execute(CommandAction::ConvoyResolveStall {
            namespace: Some(NAMESPACE.into()),
            convoy: convoy.clone(),
            vessel: "work".into(),
            role: "worker".into(),
            operation: CrewSupervisionAction::Resume,
            message: "Carry on.".into(),
            actor_crew_id: None,
        })
        .await;
    assert!(!matches!(resumed, CommandValue::Error { .. } | CommandValue::Unreached { .. }), "{round}: {resumed:?}");
    worker_in(home, &convoy, CrewWorkPhase::Working).await;
    let settled = away
        .execute(CommandAction::ConvoySettlePromise {
            convoy: convoy.clone(),
            promise: "template/report".into(),
            keep: true,
            reason: "it was given aloud".into(),
        })
        .await;
    assert_eq!(settled, CommandValue::Ok, "{round}");
    promise_is(home, &convoy, PromiseState::Kept).await;

    let convoy = stopped_convoy(home, away, &format!("verb-{round}")).await;
    let row = away.wait_row("the convoy's row", "convoys", "", |row| text(row, "metadata.name") == convoy).await;
    let (verb, outcome) = if away_is_older { ("convoy.promise_verdict", "ruling") } else { ("convoy.settle_promise", "outcome") };
    let params = json!({ "promise": "template/report", outcome: "retract", "reason": "it is not needed" });
    let done = invoke(away, verb, text(&row, "address"), params).await;
    assert_eq!(done["status"], json!("done"), "{round}: {done}");
    promise_is(home, &convoy, PromiseState::Retracted).await;
}

// Behaviour (#6004): a command, a verb and a parameter that were renamed run from a host with the new
// names at a home that has only the old ones, and go on running once that home is updated.
#[tokio::test(start_paused = true)]
async fn what_was_renamed_runs_at_an_older_home_before_and_after_it_updates() {
    let (home, away) = hosts(true).await;
    runs_what_was_renamed(&home, &away, false, "before").await;
    let home = home.stop().await.update().start().await;
    knows_this_build(&away, "home").await;
    runs_what_was_renamed(&home, &away, false, "after").await;
}

// Behaviour (#6004): they run from a host that has only the old names at a home with the new ones, and
// go on running once that host is updated.
#[tokio::test(start_paused = true)]
async fn what_was_renamed_runs_from_an_older_host_before_and_after_it_updates() {
    let (home, away) = hosts(false).await;
    runs_what_was_renamed(&home, &away, true, "before").await;
    let away = away.stop().await.update().start().await;
    knows_this_build(&home, "away").await;
    runs_what_was_renamed(&home, &away, false, "after").await;
}
