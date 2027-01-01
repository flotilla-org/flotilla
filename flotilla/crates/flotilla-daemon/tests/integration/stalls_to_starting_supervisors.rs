//! A stall whose supervisor is still starting waits for it, with a person meanwhile, and goes to the
//! next rung once its launch fails or its convoy ends; the same whether the ladder names the
//! supervisor by its project's crew or by its address. Every test drives a real daemon on virtual time.
use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{catalog, CrewScript};
use flotilla_protocol::{CommandAction, CommandValue};
use flotilla_resources::{
    convoy::engine::convoy_reference_address, convoy_reads::ConvoyRead, CrewWorkPhase, Message, MessageSpec, Project, ResourceObject,
    RoleSubscription, SupervisionTarget, WorkflowTemplate,
};

use crate::{
    dummy_fleet::standing_governor,
    stalls_to_people::{self, LADDERED},
    standing_roles::declare_roles,
    unsaved_conversations::environment_of,
};

const QUESTION: &str = "Which way?";
/// How long a crew's environment takes to come: far longer than an absent supervisor is given.
const STARTS_IN: Duration = Duration::from_secs(120);

/// How the ladder names the governor.
#[derive(Debug, Clone, Copy)]
enum Named {
    ProjectCrew,
    Address,
    /// By the address of the role that subscribes to the project's supervision.
    Subscription,
}

fn crew(role: &str, seat: &str) -> SupervisionTarget {
    SupervisionTarget::ProjectCrew { convoy_role: role.into(), vessel: String::new(), role: seat.into() }
}

/// A fleet whose crews each take [`STARTS_IN`] to start, and whose ladder is the governor as `named`,
/// then `rest`.
async fn fleet(named: Named, rest: &[SupervisionTarget]) -> TestDaemon {
    let fleet = TestDaemon::builder()
        .agent("turn_delay_ms = 60000")
        .environment(&format!("realise_delay_ms = {}", STARTS_IN.as_millis()))
        .resync(Duration::from_secs(7 * 24 * 60 * 60))
        .start()
        .await;
    stalls_to_people::ladder(&fleet).await;
    let mut workflow = fleet.get::<WorkflowTemplate>(LADDERED).await.expect("the workflow").spec;
    let governor = match named {
        Named::ProjectCrew | Named::Subscription => crew("governor", "governor"),
        Named::Address => SupervisionTarget::Address { address: format!("project:{}/role:governor", catalog::FLEET_PROJECT) },
    };
    workflow.supervision = Some(std::iter::once(governor).chain(rest.iter().cloned()).collect());
    fleet.apply::<WorkflowTemplate>(LADDERED, workflow).await;
    if matches!(named, Named::Subscription) {
        let mut project = fleet.get::<Project>(catalog::FLEET_PROJECT).await.expect("the project").spec;
        let supervision = RoleSubscription { topic: "supervision".into(), priority: 0, subtree: false };
        project.role_definitions.entry("governor".into()).or_default().subscriptions = Some(vec![supervision]);
        fleet.apply::<Project>(catalog::FLEET_PROJECT, project).await;
    }
    fleet
}

/// Whether the person's inbox asks [`QUESTION`].
async fn person_has_it(fleet: &TestDaemon) -> bool {
    let listing = fleet.execute(CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) }).await;
    let CommandValue::PersonInbox(listing) = listing else { panic!("a person inbox: {listing:?}") };
    listing.items.iter().any(|item| item.body.contains(QUESTION))
}

/// The convoy whose crew supervises the stall of `name`; none before a start has noted it again.
fn supervisor(fleet: &TestDaemon, name: &str) -> Option<String> {
    let convoy = fleet.convoy(name).expect("the stalled convoy");
    let supervisor = convoy.stalls().next()?.supervisor.clone();
    supervisor.map(|supervisor| supervisor.convoy)
}

/// Whether the crew of `convoy`'s only seat runs.
fn runs(convoy: &ConvoyRead) -> bool {
    convoy.crew.values().flat_map(|roles| roles.values()).any(|seat| seat.phase == CrewWorkPhase::Working)
}

/// Waits until the stall of `name` is held by convoy `holder`, which then runs, a person having it
/// at every moment before.
async fn goes_to(fleet: &TestDaemon, name: &str, holder: &str, within: Duration) {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        // The item is read first: a supervisor that takes the stall between the reads has it.
        let person = person_has_it(fleet).await;
        match supervisor(fleet, name) {
            Some(convoy) => {
                assert_eq!(convoy, holder, "who supervises");
                assert!(runs(&fleet.convoy(holder).expect("the supervisor's convoy")), "it was sent to a crew that had not started");
                break;
            }
            None => assert!(person, "nobody has the stall"),
        }
        assert!(tokio::time::Instant::now() < deadline, "{holder} never hears of the stall, which a person holds");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let address = convoy_reference_address(holder, catalog::FLEET_PROJECT).expect("the supervisor's address").to_string();
    let asks_holder = |message: &MessageSpec| message.receiver.starts_with(&address) && message.body.contains(QUESTION);
    // Its first turn ends before it takes another.
    fleet
        .wait("the stall delivered", |message: &ResourceObject<Message>| {
            asks_holder(&message.spec) && message.status.as_ref().is_some_and(|status| status.phase.has_delivery_evidence())
        })
        .await;
    let asked = fleet.list::<Message>().await.iter().filter(|message| asks_holder(&message.spec)).count();
    assert_eq!(asked, 1, "{holder} is asked once");
    assert!(!person_has_it(fleet).await, "a person is still asked what {holder} has");
}

/// Starts a crew that asks [`QUESTION`] and waits until a person has it.
async fn stalled(fleet: &TestDaemon) -> String {
    let name = stalls_to_people::start(fleet, "asks", "reporter ask=Which-way?").await;
    stalls_to_people::worker_in(fleet, &name, CrewWorkPhase::Stalled).await;
    for _ in 0..30 {
        if person_has_it(fleet).await {
            return name;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("no person has the stall; its supervisor is {:?}", supervisor(fleet, &name));
}

/// The governor's open convoy.
fn governor(fleet: &TestDaemon) -> String {
    fleet.convoy_of(catalog::GOVERNOR_ROLE).launch.name
}

async fn starts_after_the_stall(named: Named) {
    let fleet = fleet(named, &[SupervisionTarget::Operator]).await;
    let name = stalled(&fleet).await;
    standing_governor(&fleet, CrewScript::Supervisor).await;
    goes_to(&fleet, &name, &governor(&fleet), STARTS_IN * 2).await;
}

/// The daemon is killed while a person holds the stall, before the governor's convoy opens or while
/// its agent starts.
async fn starts_over_a_restart(named: Named, opened: bool) {
    let mut fleet = fleet(named, &[SupervisionTarget::Operator]).await;
    let name = stalled(&fleet).await;
    if opened {
        standing_governor(&fleet, CrewScript::Supervisor).await;
        tokio::time::sleep(Duration::from_secs(20)).await;
    }
    fleet = fleet.crash().await.start().await;
    if !opened {
        standing_governor(&fleet, CrewScript::Supervisor).await;
    }
    goes_to(&fleet, &name, &governor(&fleet), STARTS_IN * 3).await;
}

/// The governor's running environment vanishes, and its agent is starting again in the same convoy
/// when the crew stalls.
async fn starts_again(named: Named) {
    let fleet = fleet(named, &[crew("second", "worker"), SupervisionTarget::Operator]).await;
    let second = stalls_to_people::start(&fleet, "second", "coder await-turns=100").await;
    fleet.wait_convoy_named(&second, "the second supervisor runs", runs).await;
    standing_governor(&fleet, CrewScript::Supervisor).await;
    let governor = governor(&fleet);
    fleet.wait_convoy_named(&governor, "the governor runs", runs).await;
    let name = stalls_to_people::start(&fleet, "asks", "reporter ask=Which-way?").await;
    fleet.wait_convoy_named(&name, "the crew works", runs).await;
    let environment = environment_of(&fleet, &governor).await;
    assert!(fleet.vendor().vanish(&environment), "{environment} vanishes");
    stalls_to_people::worker_in(&fleet, &name, CrewWorkPhase::Stalled).await;
    goes_to(&fleet, &name, &governor, STARTS_IN * 3).await;
}

/// How a governor that is starting never starts.
#[derive(Debug, Clone, Copy)]
enum Never {
    LaunchFails,
    ConvoyEnds,
}

/// The stall waits with a person, past a second supervisor that runs, until the governor's start is
/// known to come to nothing; then it goes to the second.
async fn never_starts(named: Named, never: Never, restarts: bool) {
    let mut fleet = fleet(named, &[crew("second", "worker"), SupervisionTarget::Operator]).await;
    let second = stalls_to_people::start(&fleet, "second", "coder await-turns=100").await;
    fleet.wait_convoy_named(&second, "the second supervisor runs", runs).await;
    let name = stalls_to_people::start(&fleet, "asks", "reporter ask=Which-way?").await;
    fleet.wait_convoy_named(&name, "the crew works", runs).await;
    // The governor is starting when the crew asks, a minute into its turn.
    standing_governor(&fleet, CrewScript::Supervisor).await;
    stalls_to_people::worker_in(&fleet, &name, CrewWorkPhase::Stalled).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(supervisor(&fleet, &name), None, "the stall waits for the governor");
    assert!(person_has_it(&fleet).await, "a person has it meanwhile");
    if restarts {
        fleet = fleet.crash().await.start().await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(supervisor(&fleet, &name), None, "the stall still waits for the governor");
    }
    match never {
        Never::LaunchFails => fleet.vendor().refuse_provisioning(true),
        Never::ConvoyEnds => drop(declare_roles(&fleet, catalog::FLEET_PROJECT, Vec::new()).await),
    }
    goes_to(&fleet, &name, &second, STARTS_IN * 2).await;
}

macro_rules! for_each_form {
    ($($case:ident: |$named:ident| $run:expr;)*) => {$(
        mod $case {
            use super::*;

            #[tokio::test(start_paused = true)]
            async fn named_as_a_project_crew() {
                let $named = Named::ProjectCrew;
                $run.await;
            }

            #[tokio::test(start_paused = true)]
            async fn named_by_address() {
                let $named = Named::Address;
                $run.await;
            }
        }
    )*};
}

for_each_form! {
    a_governor_that_starts_after_the_stall_takes_it: |named| starts_after_the_stall(named);
    a_governor_whose_convoy_opens_after_a_restart_takes_the_stall: |named| starts_over_a_restart(named, false);
    a_governor_starting_over_a_restart_takes_the_stall: |named| starts_over_a_restart(named, true);
    a_governor_starting_again_in_its_convoy_takes_the_stall: |named| starts_again(named);
    a_stall_goes_to_the_next_rung_once_the_governors_launch_fails: |named| never_starts(named, Never::LaunchFails, false);
    a_stall_goes_to_the_next_rung_once_the_launch_fails_after_a_restart: |named| never_starts(named, Never::LaunchFails, true);
    a_stall_goes_to_the_next_rung_once_the_governors_convoy_ends: |named| never_starts(named, Never::ConvoyEnds, false);
}

// A subscribed role's rung is in the ladder only while its agent is there or coming.
#[tokio::test(start_paused = true)]
async fn a_subscribed_governor_that_starts_after_the_stall_takes_it() {
    starts_after_the_stall(Named::Subscription).await;
}

#[tokio::test(start_paused = true)]
async fn a_subscribed_governor_starting_over_a_restart_takes_the_stall() {
    starts_over_a_restart(Named::Subscription, true).await;
}

// The person who has the stall while the governor starts is the one the ladder comes to after it.
#[tokio::test(start_paused = true)]
async fn the_next_person_has_the_stall_while_the_governor_starts() {
    let person = |name: &str| SupervisionTarget::Address { address: format!("person:{name}") };
    let fleet = fleet(Named::ProjectCrew, &[person("alice"), person("bob")]).await;
    let mut project = fleet.get::<Project>(catalog::FLEET_PROJECT).await.expect("the project").spec;
    for (role, name) in [("first", "alice"), ("last", "bob")] {
        project.role_definitions.entry(role.into()).or_default().principal = Some(format!("person:{name}").into());
    }
    fleet.apply::<Project>(catalog::FLEET_PROJECT, project).await;
    let name = stalls_to_people::start(&fleet, "asks", "reporter ask=Which-way?").await;
    fleet.wait_convoy_named(&name, "the crew works", runs).await;
    standing_governor(&fleet, CrewScript::Supervisor).await;
    stalls_to_people::worker_in(&fleet, &name, CrewWorkPhase::Stalled).await;
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(supervisor(&fleet, &name), None, "the stall waits for the governor");
    fleet.vendor().refuse_provisioning(true);
    tokio::time::sleep(STARTS_IN * 2).await;
    let asked: Vec<_> = fleet.list::<Message>().await.into_iter().filter(|message| message.spec.body.contains(QUESTION)).collect();
    let receivers: Vec<_> = asked.iter().map(|message| message.spec.receiver.as_str()).collect();
    assert!(!receivers.is_empty() && receivers.iter().all(|receiver| receiver.ends_with("/role:first")), "{receivers:?}");
}
