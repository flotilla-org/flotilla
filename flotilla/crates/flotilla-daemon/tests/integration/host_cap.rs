//! A host's free-space floor and vessel cap, each held by the host's home as it places a lease.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{table::Row, CommandAction, CommandValue};

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default()
}

/// A daemon whose own host caps its Docker vessels at `limit`.
async fn capped(limit: u32) -> TestDaemon {
    TestDaemon::builder().settings(&format!("max_vessels = {limit}\n")).agent("turn_delay_ms = 600000").start().await
}

async fn start(daemon: &TestDaemon, name: &str) {
    let started = daemon.execute(catalog::dispatch(name, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
}

/// The live vessels `daemon` holds.
async fn live(daemon: &TestDaemon) -> Vec<Row> {
    let vessels = daemon.rows("vessel", "").await;
    vessels.into_iter().filter(|row| matches!(text(row, "state"), "Requested" | "Realised" | "Releasing")).collect()
}

async fn abandon(daemon: &TestDaemon, name: &str) {
    let abandoned = daemon.execute(CommandAction::ConvoyAbandon { namespace: None, name: name.into(), reason: "done".into() }).await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "abandon {name}: {abandoned:?}");
}

#[tokio::test(start_paused = true)]
async fn placements_racing_for_a_hosts_last_slot_never_exceed_its_cap() {
    let daemon = capped(1).await;
    tokio::join!(start(&daemon, "first"), start(&daemon, "second"));
    daemon.wait_row("a vessel realised", "vessel", "", |row| text(row, "state") == "Realised").await;
    tokio::time::sleep(Duration::from_secs(300)).await;
    let held = live(&daemon).await;
    let [holder] = held.as_slice() else { panic!("one vessel on a host of one slot: {held:#?}") };
    let holder = text(holder, "convoy").to_owned();

    abandon(&daemon, &holder).await;
    daemon
        .wait_row("the waiting convoy's vessel", "vessel", "", |row| text(row, "convoy") != holder && text(row, "state") == "Realised")
        .await;
    let held = live(&daemon).await;
    assert_eq!(held.len(), 1, "the slot passed on, never shared: {held:#?}");
}

/// Sets the admission floor in `daemon`'s `daemon.toml`, as an operator edits it.
fn floor(daemon: &TestDaemon, gib: u64) {
    let path = daemon.config_dir().join("daemon.toml");
    let mut config: toml::Table = std::fs::read_to_string(&path).expect("daemon.toml").parse().expect("daemon.toml parses");
    let admission = config.entry("admission").or_insert_with(|| toml::Table::new().into());
    admission.as_table_mut().expect("admission table").insert("free_space_floor_gib".into(), i64::try_from(gib).expect("floor").into());
    std::fs::write(&path, toml::to_string(&config).expect("daemon.toml")).expect("write daemon.toml");
}

#[tokio::test(start_paused = true)]
async fn a_lease_onto_a_host_below_its_floor_waits_until_the_host_has_room() {
    let daemon =
        TestDaemon::builder().settings("[admission]\nfree_space_floor_gib = 1000000\n").agent("turn_delay_ms = 600000").start().await;
    start(&daemon, "work").await;
    tokio::time::sleep(Duration::from_secs(300)).await;
    let held = daemon.rows("vessel", "").await;
    assert!(held.is_empty(), "no lease on a host below its floor: {held:#?}");

    floor(&daemon, 0);
    daemon.wait_row("the convoy's vessel", "vessel", "", |row| text(row, "state") == "Realised").await;
}
