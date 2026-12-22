//! What a person's inbox holds about a crew that stopped, from a ladder ending at a named person:
//! one message while the crew waits, and none once it works again or its convoy ends. Every test
//! drives a real daemon as an operator, on virtual time.
use std::time::Duration;

use flotilla_daemon_testkit::{
    daemon::{TestDaemon, NAMESPACE},
    front_door::invoke_verb,
};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_FULFILMENT_KIND},
    DUMMY_AGENT_ADAPTER, SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{CommandAction, CommandValue, CrewSupervisionAction, PersonInboxItem};
use flotilla_resources::{Convoy, CrewWorkPhase, Message, ResourceObject, StallNudgePolicy, SupervisionTarget, WorkflowTemplate};
use serde_json::json;

use crate::dummy_fleet::convoy_named;

const LADDERED: &str = "laddered";

/// A fleet whose turns take a minute, so a crew that carries on works long enough to be seen at it,
/// and the task workflow with a ladder from an absent governor to `principal:operator`.
async fn fleet() -> TestDaemon {
    // No resync falls in a test: what ends a message is the event, not a pass over everything.
    let resync = Duration::from_secs(7 * 24 * 60 * 60);
    let fleet = TestDaemon::builder().agent("turn_delay_ms = 60000").resync(resync).start().await;
    let task = flotilla_resources::TASK_WORKFLOW;
    let mut workflow = fleet.get::<WorkflowTemplate>(task).await.expect("the task workflow").spec;
    workflow.supervision = Some(vec![
        SupervisionTarget::ProjectCrew { convoy_role: "governor".into(), vessel: String::new(), role: "governor".into() },
        SupervisionTarget::Address { address: "principal:operator".into() },
    ]);
    let nudged_once = StallNudgePolicy::builder().max_per_episode(1).idle_grace_seconds(60).build();
    workflow.stall_nudges.insert("work/worker".into(), nudged_once);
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

/// Acknowledges `item` as the person.
async fn acknowledge(fleet: &TestDaemon, item: &PersonInboxItem) {
    let acknowledge = CommandAction::PersonAcknowledge { namespace: Some(NAMESPACE.into()), message: item.message.clone() };
    assert_eq!(fleet.execute(acknowledge).await, CommandValue::Ok, "{item:?}");
}

/// Waits until `count` messages wait for a person.
async fn inbox_holds(fleet: &TestDaemon, count: usize) -> Vec<PersonInboxItem> {
    for _ in 0..600 {
        let waiting = inbox(fleet).await;
        if waiting.len() == count {
            return waiting;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("not {count} messages wait: {:#?}", inbox(fleet).await);
}

// Behaviour: acknowledged, a stop leaves the inbox and is not told again, however long the crew
// stays stopped; the crew's next stop is.
#[tokio::test(start_paused = true)]
async fn an_acknowledged_stop_is_told_again_only_at_the_next_stop() {
    let fleet = fleet().await;
    let convoy = start(&fleet, "acknowledged", "reporter ask=First?,Second?").await;
    let first = told(&fleet, "First?").await;
    acknowledge(&fleet, &first).await;
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let waiting = inbox(&fleet).await;
        assert!(waiting.is_empty(), "the acknowledged stop is told again: {waiting:#?}");
    }
    resume(&fleet, &convoy).await;
    told(&fleet, "Second?").await;
}

/// A way a convoy ends.
#[derive(Debug, Clone, Copy)]
pub(crate) enum End {
    Abandoned,
    Landed,
}

/// Ends convoy `name` as an operator does.
pub(crate) async fn end(fleet: &TestDaemon, name: &str, end: End) {
    let (namespace, name) = (Some(NAMESPACE.to_owned()), name.to_owned());
    let ended = fleet
        .execute(match end {
            End::Abandoned => CommandAction::ConvoyAbandon { namespace, name, reason: "the work is not needed".into() },
            End::Landed => CommandAction::ConvoyEnd { namespace, name, reason: Some("its purpose is met".into()) },
        })
        .await;
    assert!(!matches!(ended, CommandValue::Error { .. }), "{end:?}: {ended:?}");
}

// Behaviour: a convoy's end, abandoned or landed, withdraws what waits about its stopped crew,
// whether the daemon restarts while the crew waits or as the convoy ends.
#[tokio::test(start_paused = true)]
async fn a_convoys_end_leaves_no_message_about_its_stopped_crew() {
    for (how, restarts) in [(End::Abandoned, false), (End::Landed, false), (End::Abandoned, true), (End::Landed, true)] {
        let mut fleet = fleet().await;
        let convoy = start(&fleet, "ends", "reporter ask=Which-way?").await;
        told(&fleet, "Which way?").await;
        if restarts {
            fleet = fleet.restart().await;
            told(&fleet, "Which way?").await;
        }
        end(&fleet, &convoy, how).await;
        if restarts {
            fleet = fleet.restart().await;
        }
        inbox_holds(&fleet, 0).await;
        tokio::time::sleep(Duration::from_secs(600)).await;
        let waiting = inbox(&fleet).await;
        assert!(waiting.is_empty(), "{how:?}, restarts {restarts}: {waiting:#?}");
    }
}

// Behaviour: what a person answers reaches the stopped crew, at the message `convoy.wait` names:
// for a question the crew stopped to ask, in its own words, and for a stop judged of a crew that
// said nothing.
#[tokio::test(start_paused = true)]
async fn a_persons_answer_reaches_a_crew_that_asked_and_one_judged_stopped() {
    let fleet = fleet().await;
    let sockets = tempfile::Builder::new().prefix("sp-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    for (name, script, says) in [("asked", "reporter ask=Which-file?", "Which file?"), ("judged", "supervisor", "worker@work")] {
        let convoy = start(&fleet, name, script).await;
        let item = told(&fleet, says).await;
        let address = format!("{}/message:{}", item.inbox, item.message);
        let subject = format!("project:{}/convoy:{name}", catalog::FLEET_PROJECT);
        let (_, waited) = invoke_verb(&socket, "convoy.wait", &subject, json!({ "timeout": "1" })).await;
        let question = &waited["outcomes"][0]["result"]["convoys"][0]["question"];
        assert_eq!(question["message"], json!(address), "{name}: {waited}");

        let turns = fleet.counts().turns_received;
        let (_, answered) = invoke_verb(&socket, "message.answer", &address, json!({ "text": "Look in main.rs." })).await;
        let reply = answered["outcomes"][0]["result"]["reply"].as_str().unwrap_or_else(|| panic!("{name}: {answered}"));
        assert!(reply.contains("/role:worker/message:"), "{name}, to the crew: {reply}");
        fleet.wait("the answer's turn", |_: &ResourceObject<Message>| fleet.counts().turns_received > turns).await;
        inbox_holds(&fleet, 0).await;
        end(&fleet, &convoy, End::Abandoned).await;
    }
}

/// Sends the person what an earlier build sent for a stop of `seat` in `convoy`: the seat's own
/// message, saying `body`.
async fn earlier_builds_message(fleet: &TestDaemon, name: &str, convoy: &str, seat: &str, body: &str) {
    let project = flotilla_address::Address::project(catalog::FLEET_PROJECT).expect("project");
    let about = flotilla_resources::convoy::engine::convoy_reference_address(convoy, catalog::FLEET_PROJECT).expect("the convoy");
    let document = json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Message",
        "metadata": { "name": name, "namespace": NAMESPACE },
        "spec": {
            "sender": flotilla_resources::convoy::engine::seat_address(&project, convoy, seat).expect("the seat").to_string(),
            "inbox": "fleet:lab/role:operator",
            "relation": "supervisor",
            "body": body,
            "references": [{ "address": about.to_string(), "revision": "1" }],
        },
    });
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "{name}: {applied:?}");
}

// Behaviour: of the messages an earlier build sent one per stop, only a running crew's last
// stays; its convoy's end withdraws them all, however many wait and though the daemon restarts part
// way through.
#[tokio::test(start_paused = true)]
async fn an_earlier_builds_backlog_shrinks_to_what_still_stands() {
    let seats = 3 * flotilla_engine_messages::sweep::MOOT_PER_SWEEP;
    let mut fleet = TestDaemon::builder().start().await;
    let convoy = fleet.dispatch(flotilla_dummy_fleet::catalog::CrewMix::LongRunner, DUMMY_FULFILMENT_KIND).await;
    for stop in 0..5 {
        earlier_builds_message(&fleet, &format!("stop-{stop}"), &convoy, "aide", &format!("Escalated: stop {stop}")).await;
    }
    let last = inbox_holds(&fleet, 1).await;
    assert_eq!(last[0].message, "stop-4", "the last stop's stays");
    for seat in 0..seats {
        earlier_builds_message(&fleet, &format!("seat-{seat}"), &convoy, &format!("seat-{seat}"), "Escalated: a stop").await;
    }
    inbox_holds(&fleet, seats + 1).await;

    end(&fleet, &convoy, End::Abandoned).await;
    fleet = fleet.restart().await;
    let left = inbox(&fleet).await.len();
    assert!(left > 0, "the restart came part way");
    inbox_holds(&fleet, 0).await;
}

// Behaviour: a person hears once of a seat no message reaches, however many are dropped: the last
// one's receiver, sender and first line, and why it was dropped. The convoy's end withdraws it.
#[tokio::test(start_paused = true)]
async fn an_unreached_receiver_is_one_message_saying_what_was_not_delivered() {
    // Its environment takes longer to come than a message waits for a session.
    let environment = format!("realise_delay_ms = {}", 48 * 60 * 60 * 1000);
    let resync = Duration::from_secs(7 * 24 * 60 * 60);
    let fleet = TestDaemon::builder().environment(&environment).resync(resync).start().await;
    let convoy = fleet.dispatch(catalog::CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let project = flotilla_address::Address::project(catalog::FLEET_PROJECT).expect("project");
    let seat = flotilla_resources::convoy::engine::seat_address(&project, &convoy, "coder").expect("the seat").to_string();
    for (name, body) in [("first", "Read the first part."), ("second", "Read the second part.\nThen stop.")] {
        let document = json!({
            "apiVersion": "flotilla.work/v1",
            "kind": "Message",
            "metadata": { "name": name, "namespace": NAMESPACE },
            "spec": { "sender": "fleet:lab/role:standing", "inbox": seat, "relation": "supervisor", "body": body },
        });
        let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(!matches!(applied, CommandValue::Error { .. }), "{name}: {applied:?}");
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
    tokio::time::sleep(Duration::from_secs(25 * 60 * 60)).await;
    let letters: Vec<_> = inbox(&fleet).await.into_iter().filter(|item| item.body.contains("undeliverable")).collect();
    let [letter] = letters.as_slice() else { panic!("one message about the seat: {letters:#?}") };
    for says in [format!("To: {seat}"), "From: fleet:lab/role:standing".into(), "no session held".into(), "Read the second part.".into()] {
        assert!(letter.body.contains(&says), "`{says}`: {}", letter.body);
    }
    end(&fleet, &convoy, End::Abandoned).await;
    inbox_holds(&fleet, 0).await;
}

// Behaviour: what a convoy's end could not remove outlives it: of two messages about the convoy,
// its end withdraws the stopped crew's and leaves the one that its vessel could not be released.
#[tokio::test(start_paused = true)]
async fn what_an_ended_convoy_could_not_release_still_waits() {
    let fleet = fleet().await;
    let convoy = start(&fleet, "unreleased", "reporter ask=Which-way?").await;
    told(&fleet, "Which way?").await;
    let about = flotilla_resources::convoy::engine::convoy_reference_address(&convoy, catalog::FLEET_PROJECT).expect("the convoy");
    let document = json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Message",
        "metadata": { "name": "unreleased", "namespace": NAMESPACE },
        "spec": {
            "sender": "fleet:lab/role:teardown",
            "inbox": "fleet:lab/role:operator",
            "relation": "system",
            "body": "Its environment could not be removed.",
            "references": [{ "address": format!("{about}/vessel:work"), "revision": "1", "subject": true }],
        },
    });
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "{applied:?}");
    inbox_holds(&fleet, 2).await;
    end(&fleet, &convoy, End::Abandoned).await;
    inbox_holds(&fleet, 1).await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    let left = inbox_holds(&fleet, 1).await;
    assert_eq!(left[0].message, "unreleased", "{left:#?}");
}
