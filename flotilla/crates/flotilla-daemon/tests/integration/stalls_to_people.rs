//! What a person's inbox holds about a crew that stopped, from a ladder ending at a named person:
//! one message while the crew waits, and none once it works again or its convoy ends. Every test
//! drives a real daemon as an operator, on virtual time.
use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_FULFILMENT_KIND},
    DUMMY_AGENT_ADAPTER, SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{CommandAction, CommandValue, CrewSupervisionAction, PersonInboxItem};
use flotilla_resources::{Convoy, CrewWorkPhase, ResourceObject, SupervisionTarget, WorkflowTemplate};

use crate::dummy_fleet::convoy_named;

const LADDERED: &str = "laddered";

/// A fleet whose turns take a minute, so a crew that carries on works long enough to be seen at it,
/// and the task workflow with a ladder from an absent governor to `principal:operator`.
async fn fleet() -> TestDaemon {
    let fleet = TestDaemon::builder().agent("turn_delay_ms = 60000").start().await;
    let task = flotilla_resources::TASK_WORKFLOW;
    let mut workflow = fleet.get::<WorkflowTemplate>(task).await.expect("the task workflow").spec;
    workflow.supervision = Some(vec![
        SupervisionTarget::ProjectCrew { convoy_role: "governor".into(), vessel: String::new(), role: "governor".into() },
        SupervisionTarget::Address { address: "principal:operator".into() },
    ]);
    fleet.apply::<WorkflowTemplate>(LADDERED, workflow).await;
    fleet
}

/// Starts convoy `name` on the laddered workflow, its worker running `script`: its record name.
async fn start(fleet: &TestDaemon, name: &str, script: &str) -> String {
    let mut start = catalog::dispatch(name, LADDERED, DUMMY_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.instruction = Some(format!("Find where X is decided.\n{SCRIPT_LINE_PREFIX} {script}"));
    intent.agent_overrides = vec![DUMMY_AGENT_ADAPTER.parse().expect("the dummy adapter")];
    let started = fleet.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
    convoy_named(fleet, name).await
}

/// The messages waiting in the person roles' inboxes.
async fn inbox(fleet: &TestDaemon) -> Vec<PersonInboxItem> {
    let listing = fleet.execute(CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) }).await;
    let CommandValue::PersonInbox(listing) = listing else { panic!("a person inbox: {listing:?}") };
    listing.items
}

/// The one message that waits once it holds `text`.
async fn told(fleet: &TestDaemon, text: &str) -> PersonInboxItem {
    for _ in 0..600 {
        let waiting = inbox(fleet).await;
        if waiting.iter().any(|item| item.body.contains(text)) {
            let count = waiting.len();
            return <[_; 1]>::try_from(waiting).map(|[one]| one).unwrap_or_else(|waiting| panic!("{count} messages wait: {waiting:#?}"));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("no message says `{text}`: {:#?}", inbox(fleet).await);
}

/// Waits until convoy `name`'s worker is in `phase`.
async fn worker_in(fleet: &TestDaemon, name: &str, phase: CrewWorkPhase) {
    let reached = |convoy: &ResourceObject<Convoy>| {
        let worker = convoy.status.as_ref().and_then(|status| status.crew_work.get("work")?.get("worker"));
        convoy.metadata.name == name && worker.is_some_and(|worker| worker.phase == phase)
    };
    fleet.wait("the worker's phase", reached).await;
}

/// Tells convoy `name`'s stalled worker to carry on, without touching the message about it.
async fn resume(fleet: &TestDaemon, name: &str) {
    let resumed = fleet
        .execute(CommandAction::CrewSupervise {
            namespace: Some(NAMESPACE.into()),
            convoy: name.into(),
            vessel: "work".into(),
            role: "worker".into(),
            operation: CrewSupervisionAction::Resume,
            message: "Carry on.".into(),
            actor_crew_id: None,
        })
        .await;
    assert!(!matches!(resumed, CommandValue::Error { .. }), "resume {name}: {resumed:?}");
}

// Behaviour: a crew that stops, carries on and stops again is one waiting message each time it is
// stopped, with what that stop asks, and none while it works.
#[tokio::test(start_paused = true)]
async fn a_crew_that_stops_three_times_is_one_message_and_none_while_it_works() {
    let fleet = fleet().await;
    let convoy = start(&fleet, "stops", "reporter ask=First?,Second?,Third?").await;
    for question in ["First?", "Second?", "Third?"] {
        told(&fleet, question).await;
        resume(&fleet, &convoy).await;
        worker_in(&fleet, &convoy, CrewWorkPhase::Working).await;
        tokio::time::sleep(Duration::from_secs(10)).await;
        let waiting = inbox(&fleet).await;
        assert!(waiting.is_empty(), "nothing waits while the crew works after {question}: {waiting:#?}");
    }
}
