//! A vessel whose provider has no room for it waits for room (#6089).

use crate::{standing_roles::explain, text};
use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_CLOUD_FULFILMENT_KIND};
use flotilla_protocol::{table::Row, CommandAction, CommandValue, CrewCommandContext, CrewListMember};

/// A daemon whose machine holds two vessels, both taken, and the two convoys that took them.
async fn full_machine() -> (TestDaemon, [String; 2]) {
    let daemon = TestDaemon::builder().tender(true).agent("turn_delay_ms = 864000000").start().await;
    daemon.vendor().limit_room(Some(2));
    let first = start(&daemon, "first").await;
    realised(&daemon, &first).await;
    let second = start(&daemon, "second").await;
    realised(&daemon, &second).await;
    (daemon, [first, second])
}

/// Starts a one-crew convoy for `role`, and gives the convoy's name.
async fn start(daemon: &TestDaemon, role: &str) -> String {
    let started = daemon.execute(catalog::dispatch(role, CrewMix::Coder.workflow_name(), DUMMY_CLOUD_FULFILMENT_KIND)).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {role}: {started:?}");
    daemon.convoy_of(role).name().to_owned()
}

async fn realised(daemon: &TestDaemon, convoy: &str) {
    daemon.wait_row("its vessel realised", "vessel", "", |row| text(row, "convoy") == convoy && text(row, "state") == "Realised").await;
}

async fn vessel(daemon: &TestDaemon, convoy: &str) -> Row {
    let mut rows = daemon.rows("vessel", "").await;
    rows.retain(|row| text(row, "convoy") == convoy);
    assert_eq!(rows.len(), 1, "one vessel of {convoy}: {rows:#?}");
    rows.remove(0)
}

/// The vessels `convoy explain` says wait.
async fn explained(daemon: &TestDaemon, convoy: &str) -> String {
    format!("{:?}", explain(daemon, convoy).await.waiting_vessels)
}

/// The `third` convoy's vessel waits: not failed, its wait told, and nothing tries it again however
/// long it waits.
async fn waits(daemon: &TestDaemon, third: &str) {
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(text(&vessel(daemon, third).await, "state"), "Requested");
    let told = explained(daemon, third).await;
    assert!(told.contains("no room on host") && told.contains("2 of 2 are taken"), "{told}");
    // The crew's list says so, and the convoy is noted as waiting for capacity.
    let listed = coder(daemon, third).await;
    assert!(listed.reason.as_deref().is_some_and(|reason| reason.contains("no room on host")), "{listed:?}");
    let convoy = daemon.convoy(third).expect("the third convoy");
    let stall = convoy.notes.stalls.about(None).expect("its capacity stall");
    assert!(stall.evidence.contains("no room on host"), "{stall:?}");
}

/// The coder of `convoy`, aboard its newest vessel, as `flotilla crew list` shows it.
pub(crate) async fn coder(daemon: &TestDaemon, convoy: &str) -> CrewListMember {
    let mut vessels = daemon.rows("vessel", "").await;
    vessels.retain(|row| text(row, "convoy") == convoy);
    let number = |row: &Row| text(row, "resource.name").rsplit_once('#').and_then(|(_, number)| number.parse::<u64>().ok());
    let newest = vessels.iter().max_by_key(|row| number(row)).expect("its vessel");
    let context = CrewCommandContext {
        namespace: Some("flotilla".into()),
        convoy: Some(convoy.into()),
        vessel_ref: Some(text(newest, "resource.name").into()),
        role: Some("coder".into()),
        ..Default::default()
    };
    let listed = daemon.execute(CommandAction::QueryCrewList { context }).await;
    let CommandValue::CrewList(list) = listed else { panic!("no crew list: {listed:?}") };
    list.members.into_iter().find(|member| member.role == "coder").expect("the coder")
}

async fn abandon(daemon: &TestDaemon, convoy: &str) {
    let abandoned = daemon.execute(CommandAction::ConvoyAbandon { namespace: None, name: convoy.into(), reason: "done".into() }).await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "abandon {convoy}: {abandoned:?}");
}

#[tokio::test(start_paused = true)]
async fn a_vessel_a_full_machine_refuses_starts_once_another_vessel_ends() {
    let (daemon, [first, _]) = full_machine().await;
    let third = start(&daemon, "third").await;
    waits(&daemon, &third).await;

    abandon(&daemon, &first).await;
    realised(&daemon, &third).await;
    assert_eq!(explained(&daemon, &third).await, "{}");
}

#[tokio::test(start_paused = true)]
async fn a_waiting_vessel_still_waits_after_a_restart_and_starts_once_there_is_room() {
    let (daemon, [_, second]) = full_machine().await;
    let third = start(&daemon, "third").await;
    waits(&daemon, &third).await;

    let daemon = daemon.restart().await;
    waits(&daemon, &third).await;
    abandon(&daemon, &second).await;
    realised(&daemon, &third).await;
}

#[tokio::test(start_paused = true)]
async fn a_waiting_vessel_starts_once_its_provider_reports_room() {
    let (daemon, _) = full_machine().await;
    let third = start(&daemon, "third").await;
    waits(&daemon, &third).await;

    daemon.vendor().limit_room(Some(3));
    realised(&daemon, &third).await;
}

#[tokio::test(start_paused = true)]
async fn a_vessel_no_room_could_ever_take_fails_and_says_why() {
    let daemon = TestDaemon::builder().tender(true).agent("turn_delay_ms = 864000000").start().await;
    daemon.vendor().limit_room(Some(0));
    let huge = start(&daemon, "huge").await;
    let row = daemon.wait_row("its vessel failed", "vessel", "", |row| text(row, "convoy") == huge && text(row, "state") == "GaveUp").await;
    assert!(format!("{row:?}").contains("more memory than the dummy machine has"), "{row:?}");
}
