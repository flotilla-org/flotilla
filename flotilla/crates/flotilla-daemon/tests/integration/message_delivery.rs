//! A message reaches its crew on the events its delivery follows, never on a timer.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_resources::{Convoy, ResourceObject};

/// Longer than the wait the scenario allows: a resync firing would be seen as a delivery slower
/// than any event-driven one.
const RESYNC: Duration = Duration::from_secs(3600);
/// The terminal transport's confirmation of a typed turn, and one poll of its screen.
const CONFIRMED_WITHIN: Duration = Duration::from_millis(1200);

// Behaviour: a message admitted to a crew's inbox is typed into its session, the agent's taking
// it up confirms the turn, and its receipt settles it, each step woken by the one before it: no
// resync and no deadline passes between the admission and the receipt.
#[tokio::test(start_paused = true)]
async fn a_message_to_a_crew_is_typed_confirmed_and_received_without_a_timer() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").resync(RESYNC).start().await;
    let name = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet
        .wait("a stalled crew", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.name == name && convoy.status.as_ref().is_some_and(|status| status.stalled.is_some())
        })
        .await;
    let turns = fleet.counts().turns_received;
    let project = flotilla_address::Address::project("fleet").expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, &name, "coder").expect("the coder's seat");
    let document = serde_json::json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Message",
        "metadata": { "name": "a-note", "namespace": NAMESPACE },
        "spec": {
            "sender": "project:fleet/role:operator",
            "inbox": inbox.to_string(),
            "relation": "supervisor",
            "body": "Carry on.",
            "principal": "alice",
        },
    });
    let admitted = tokio::time::Instant::now();
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");
    let state = |row: &flotilla_protocol::table::Row, field: &str| {
        row.get(field).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned()
    };
    let received = fleet
        .wait_row("the message received by the crew", "message", "", |row| {
            state(row, "resource.name").ends_with("/message:a-note")
                && state(row, "state") == "Settled"
                && !state(row, "receiver_id").is_empty()
        })
        .await;
    let took = admitted.elapsed();
    assert_eq!(fleet.counts().turns_received, turns + 1, "the turn was typed once: {received:?}");
    // Typing confirms a turn once the agent's busy signal has held for a second (the transport's
    // own edge): a delivery waiting on a resync, a poll or a deadline as well takes longer.
    assert!(took < CONFIRMED_WITHIN, "no timer fired between the admission and the receipt: it took {took:?}");
}
