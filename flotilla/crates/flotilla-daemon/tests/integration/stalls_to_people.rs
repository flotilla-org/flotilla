//! What a person's inbox holds about a crew that stopped, from a ladder ending at a named person:
//! one message while the crew waits, and none once it works again or its convoy ends. Every test
//! drives a real daemon as an operator, on virtual time.
use flotilla_resources::convoy_reads::ConvoyRead;
use std::{future::Future, time::Duration};

use flotilla_daemon_testkit::{
    daemon::{TestDaemon, NAMESPACE},
    front_door::invoke_verb,
};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_FULFILMENT_KIND},
    DUMMY_AGENT_ADAPTER, SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{CommandAction, CommandValue, CrewSupervisionAction, PersonInboxItem};
use flotilla_resources::{CrewWorkPhase, Message, ResourceObject, StallNudgePolicy, SupervisionTarget, WorkflowTemplate};
use serde_json::{json, Value};

use crate::dummy_fleet::convoy_named;

pub(crate) const LADDERED: &str = "laddered";

/// A fleet whose turns take a minute, so a crew that carries on works long enough to be seen at it,
/// and the task workflow with a ladder from an absent governor to `person:operator`.
pub(crate) async fn fleet() -> TestDaemon {
    fleet_whose_vcs("").await
}

/// [`fleet`], its dummy VCS set as `vcs` says.
async fn fleet_whose_vcs(vcs: &str) -> TestDaemon {
    fleet_set(vcs, "", false).await
}

/// [`fleet`], its dummy VCS set as `vcs` says and its daemon as `settings` do, with a Tender of its
/// own if `tender`.
async fn fleet_set(vcs: &str, settings: &str, tender: bool) -> TestDaemon {
    // No resync falls in a test: what ends a message is the event, not a pass over everything.
    let resync = Duration::from_secs(7 * 24 * 60 * 60);
    let fleet =
        TestDaemon::builder().agent("turn_delay_ms = 60000").vcs(vcs).settings(settings).tender(tender).resync(resync).start().await;
    ladder(&fleet).await;
    fleet
}

/// Gives `fleet` the task workflow with a ladder from an absent governor to `principal:operator`.
pub(crate) async fn ladder(fleet: &TestDaemon) {
    let task = flotilla_resources::TASK_WORKFLOW;
    let mut workflow = fleet.get::<WorkflowTemplate>(task).await.expect("the task workflow").spec;
    workflow.supervision = Some(vec![
        SupervisionTarget::ProjectCrew { convoy_role: "governor".into(), vessel: String::new(), role: "governor".into() },
        SupervisionTarget::Address { address: "person:operator".into() },
    ]);
    let nudged_once = StallNudgePolicy::builder().max_per_episode(1).idle_grace_seconds(60).build();
    workflow.stall_nudges.insert("work/worker".into(), nudged_once);
    fleet.apply::<WorkflowTemplate>(LADDERED, workflow).await;
}

/// Starts convoy `name` on the laddered workflow, its worker running `script`: its record name.
pub(crate) async fn start(fleet: &TestDaemon, name: &str, script: &str) -> String {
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
pub(crate) async fn worker_in(fleet: &TestDaemon, name: &str, phase: CrewWorkPhase) {
    let reached = |convoy: &ConvoyRead| {
        let worker = convoy.seat("work", "worker");
        worker.is_some_and(|worker| worker.phase == phase)
    };
    fleet.wait_convoy_named(name, "the worker's phase", reached).await;
}

/// Tells convoy `name`'s stalled worker to carry on, without touching the message about it.
pub(crate) async fn resume(fleet: &TestDaemon, name: &str) {
    let resumed = fleet
        .execute(CommandAction::ConvoyResolveStall {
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

/// The stalled crews `fleet` lists to an operator, and to a caller of the `project.stalls` verb, each
/// without its age: the listings are read at different moments.
async fn stalled(fleet: &TestDaemon) -> [Value; 2] {
    let CommandValue::CrewStalls(listed) = fleet.execute(CommandAction::QueryCrewStalls { full: true }).await else {
        panic!("the stalled crews")
    };
    let sockets = tempfile::Builder::new().prefix("sp-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let project = format!("project:{}", catalog::FLEET_PROJECT);
    let (_, invoked) = invoke_verb(&socket, "project.stalls", &project, json!({ "full": true })).await;
    let mut verb = invoked["outcomes"][0]["result"].clone();
    assert_eq!(verb["kind"], "crew_stalls", "{invoked}");
    [json!(listed.rows), verb["rows"].take()].map(|mut rows| {
        rows.as_array_mut().expect("rows").iter_mut().for_each(|row| row["age_seconds"] = Value::Null);
        rows
    })
}

// Behaviour (#5961): a stalled crew is listed alike by its convoy's home and by a host following it,
// to an operator and through the verb. A home asked by another host gives only its own stalls. Once
// the home does not answer, what replicated is listed, naming the home as the reason for the rest.
#[tokio::test(start_paused = true)]
async fn a_stalled_crew_is_listed_alike_by_its_home_and_by_a_host_following_it() {
    // The home's copy of the Fleet project is the earliest, so convoys are admitted there.
    let home = fleet_set("", "host_name = \"home\"\n", true).await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let other = TestDaemon::builder().settings("host_name = \"other\"\n").tender(true).start().await;
    TestDaemon::trust(&home, &other).await;
    let convoy = start(&home, "asked", "reporter ask=Which-file?").await;
    let item = told(&home, "Which file?").await;
    other.wait("the message about the stall replicated", |message: &ResourceObject<Message>| message.metadata.name == item.message).await;
    let [at_home, by_verb] = stalled(&home).await;
    assert_eq!(at_home, by_verb);
    assert_eq!((&at_home[0]["convoy"], &at_home[0]["vessel"], &at_home[0]["role"]), (&json!(convoy), &json!("work"), &json!("worker")));
    assert!(at_home[0]["evidence"].as_str().is_some_and(|evidence| evidence.contains("Which file?")), "{at_home}");
    assert!(at_home[0]["began_at"].is_string(), "{at_home}");
    assert_eq!(stalled(&other).await, [at_home.clone(), at_home.clone()], "the host following it lists the same");

    let ask = flotilla_protocol::Command::builder().action(CommandAction::QueryCrewStalls { full: true }).build();
    let ask = flotilla_protocol::call::CommandCall { command: ask, on_behalf_of: None };
    let (answered, _) = home.call_home(&other.home(), ask).await;
    let flotilla_core::owner_calls::Called::Answered(answered, _) = answered else { panic!("{answered:?}") };
    let CommandValue::CrewStalls(answered) = *answered else { panic!("{answered:?}") };
    assert!(answered.rows.is_empty(), "a home answers another with its own stalls alone: {:?}", answered.rows);

    home.stop_answering();
    let [listed, by_verb] = stalled(&other).await;
    assert_eq!(listed, by_verb);
    let row = &listed[0];
    assert_eq!((&row["convoy"], &row["vessel"], &row["role"]), (&json!(convoy), &json!("work"), &json!("worker")));
    assert!(row["evidence"].as_str().is_some_and(|evidence| evidence.contains("Which file?")), "{row}");
    assert_eq!((&row["began_at"], &row["supervisor_absence_reason"]), (&Value::Null, &Value::Null), "{row}");
    assert!(row["not_known_here"].as_str().is_some_and(|why| why.starts_with("home did not answer: ")), "{row}");
}

/// Sends the person what an earlier build sent for a stop of `seat` in `convoy`: the seat's own
/// message, saying `body`.
pub(crate) async fn earlier_builds_message(fleet: &TestDaemon, name: &str, convoy: &str, seat: &str, body: &str) {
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

/// The day after which a message to an inbox no session holds is dropped. All but its last ten
/// minutes pass at once, as nothing but the daemon's timers happens in them; the hour in which
/// the messages are dropped passes as it would.
pub(crate) async fn a_day_unheld() {
    tokio::time::advance(Duration::from_secs(24 * 60 * 60 - 10 * 60)).await;
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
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
    a_day_unheld().await;
    let letters: Vec<_> = inbox(&fleet).await.into_iter().filter(|item| item.body.contains("undeliverable")).collect();
    let [letter] = letters.as_slice() else { panic!("one message about the seat: {letters:#?}") };
    for says in [format!("To: {seat}"), "From: fleet:lab/role:standing".into(), "no session held".into(), "Read the second part.".into()] {
        assert!(letter.body.contains(&says), "`{says}`: {}", letter.body);
    }
    let called = fleet.convoy(&convoy).expect("the convoy").launch.called();
    let first = letter.body.lines().next().unwrap_or_default();
    assert_eq!(first, format!("A message to {called} was undeliverable."), "{}", letter.body);
    end(&fleet, &convoy, End::Abandoned).await;
    inbox_holds(&fleet, 0).await;
}

// Behaviour: what a convoy's end could not remove outlives it: its end withdraws the stopped crew's
// message, and the one that its checkout could not be removed waits on while that keeps failing.
#[tokio::test(start_paused = true)]
async fn what_an_ended_convoy_could_not_release_still_waits() {
    let fleet = fleet_whose_vcs("failed_removals = 1000000").await;
    let convoy = start(&fleet, "unreleased", "reporter ask=Which-way?").await;
    told(&fleet, "Which way?").await;
    end(&fleet, &convoy, End::Abandoned).await;
    let unremoved = told(&fleet, "could not be removed").await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    let left = inbox_holds(&fleet, 1).await;
    assert_eq!(left[0].message, unremoved.message, "{left:#?}");
}

/// Admits `count` messages to the person, each about its own seat of `convoy`, a few at a time.
async fn seats_wait(fleet: &TestDaemon, convoy: &str, count: usize) {
    use futures::StreamExt;
    let sent = (0..count).map(|seat| async move {
        earlier_builds_message(fleet, &format!("seat-{seat}"), convoy, &format!("seat-{seat}"), "Escalated: a stop").await;
    });
    futures::stream::iter(sent).buffer_unordered(16).collect::<Vec<_>>().await;
}

/// What delivery reads for `change`, once everything it sets off is done.
async fn delivery_reads(fleet: &TestDaemon, change: impl Future<Output = ()>) -> u64 {
    tokio::time::sleep(Duration::from_secs(60)).await;
    let before = fleet.loop_reads("Message");
    change.await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let made = flotilla_schema::reads::counts_since(&fleet.loop_reads("Message"), &before);
    made.values().map(|kind| kind.keyed + kind.index + kind.whole_kind + kind.rows).sum()
}

// Behaviour: what delivery reads for one change does not grow with the messages already waiting,
// whether a message arrives or the convoy they are all about is written: with 2,000 waiting it
// reads what it reads with ten.
#[tokio::test(start_paused = true)]
async fn one_change_costs_delivery_the_same_however_many_messages_wait() {
    let mut costs = Vec::new();
    for waiting in [10, 2_000] {
        let resync = Duration::from_secs(7 * 24 * 60 * 60);
        let fleet = TestDaemon::builder().agent("turn_delay_ms = 86400000").resync(resync).start().await;
        let convoy = fleet.dispatch(catalog::CrewMix::LongRunner, DUMMY_FULFILMENT_KIND).await;
        seats_wait(&fleet, &convoy, waiting).await;
        let arrives = delivery_reads(&fleet, earlier_builds_message(&fleet, "one-more", &convoy, "one-more", "Escalated: a stop")).await;
        let written = delivery_reads(&fleet, async {
            let (namespace, name) = (Some(NAMESPACE.to_owned()), convoy.clone());
            let renamed = fleet.execute(CommandAction::ConvoyRename { namespace, name, title: "Still running".into() }).await;
            assert!(!matches!(renamed, CommandValue::Error { .. }), "{renamed:?}");
        })
        .await;
        inbox_holds(&fleet, waiting + 1).await;
        costs.push((arrives, written));
    }
    let [few, many] = costs[..] else { unreachable!("two fleets") };
    assert!(few.0 > 0, "the arrival is read: {costs:?}");
    assert!(many.0 <= few.0 + 20 && many.1 <= few.1 + 20, "the reads grow with what waits: {costs:?}");
}

// Behaviour: a convoy abandoned while the person answers its crew's question ends the question
// once, whichever comes first, and nothing is logged as failed.
#[tokio::test(start_paused = true)]
async fn abandoning_a_crew_while_its_question_is_answered_ends_the_question_once() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let fleet = fleet().await;
    let sockets = tempfile::Builder::new().prefix("sp-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let convoy = start(&fleet, "answered", "reporter ask=Which-way?").await;
    let item = told(&fleet, "Which way?").await;
    let address = format!("{}/message:{}", item.inbox, item.message);
    let answer = invoke_verb(&socket, "message.answer", &address, json!({ "text": "Left." }));
    let ((), (_, answered)) = tokio::join!(end(&fleet, &convoy, End::Abandoned), answer);
    assert_ne!(answered["code"], json!("unauthorized"), "{answered}");
    inbox_holds(&fleet, 0).await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    let log = fleet.rows("message.log", "").await;
    let text = |row: &flotilla_protocol::table::Row, field: &str| row.get(field).and_then(|value| value.as_str()).map(str::to_owned);
    let ends: Vec<_> = log
        .iter()
        .filter(|entry| text(entry, "name").as_deref() == Some(&address))
        .filter_map(|entry| text(entry, "to"))
        .filter(|to| to == "Settled" || to == "Dropped")
        .collect();
    assert_eq!(ends.len(), 1, "{log:#?}");
    let failed: Vec<_> = logs.lines().into_iter().filter(|line| line.contains("Refused") || line.contains("could not")).collect();
    assert!(failed.is_empty(), "{failed:#?}");
}
