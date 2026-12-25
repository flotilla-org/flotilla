//! A stall a crew declares holds over a daemon restart, whoever has been told of it, until someone
//! answers. Every test drives a real daemon as an operator or a supervising crew, on virtual time.
use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog;
use flotilla_protocol::{CommandAction, CommandValue, CrewSupervisionAction, PersonInboxItem};
use flotilla_resources::{convoy_reads::ConvoyRead, CrewWorkPhase, Message, MessageSpec, Project, SupervisionTarget, WorkflowTemplate};

use crate::{stalls_to_people, text};

const QUESTION: &str = "Which way?";

/// Who has been told of the stall when the daemon restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    /// It is only just declared.
    Nobody,
    /// The first supervising crew.
    First,
    /// The second, once the first ended its turn without answering.
    Second,
    Person,
}

/// Who answers after the restart.
#[derive(Debug, Clone, Copy)]
enum Answer {
    Crew(&'static str),
    Person,
}

/// A fleet whose ladder is the supervising crews `first` and `second`, who take their turns without
/// acting on them, then `principal:operator`.
async fn fleet() -> TestDaemon {
    let fleet = stalls_to_people::fleet().await;
    let crew = |role: &str| SupervisionTarget::ProjectCrew { convoy_role: role.into(), vessel: String::new(), role: "worker".into() };
    let ladder = vec![crew("first"), crew("second"), SupervisionTarget::Address { address: "principal:operator".into() }];
    let mut project = fleet.get::<Project>(catalog::FLEET_PROJECT).await.expect("the project").spec;
    project.supervision = Some(ladder.clone());
    fleet.apply::<Project>(catalog::FLEET_PROJECT, project).await;
    let mut workflow = fleet.get::<WorkflowTemplate>("laddered").await.expect("the workflow").spec;
    workflow.supervision = Some(ladder);
    fleet.apply::<WorkflowTemplate>("laddered", workflow).await;
    for supervisor in ["first", "second"] {
        stalls_to_people::start(&fleet, supervisor, "coder await-turns=100").await;
    }
    tokio::time::sleep(Duration::from_secs(180)).await;
    fleet
}

/// Rules on convoy `name`'s stalled worker: as the crew of `by`, or as the operator.
async fn rule(fleet: &TestDaemon, name: &str, operation: CrewSupervisionAction, by: Answer) -> CommandValue {
    let actor_crew_id = match by {
        Answer::Crew(role) => {
            let supervisor = crate::crew_terminal(fleet, &fleet.convoy_of(role).launch.name, "worker").await;
            Some(text(&supervisor, "resource.name").to_owned())
        }
        Answer::Person => None,
    };
    fleet
        .execute(CommandAction::CrewSupervise {
            namespace: Some(NAMESPACE.into()),
            convoy: name.into(),
            vessel: "work".into(),
            role: "worker".into(),
            operation,
            message: "Go left.".into(),
            actor_crew_id,
        })
        .await
}

/// Starts a crew that asks [`QUESTION`], and restarts the daemon once its stall has come to `told`.
async fn restarted_while(told: Told) -> (TestDaemon, String) {
    let fleet = fleet().await;
    let name = stalls_to_people::start(&fleet, "asks", "reporter ask=Which-way?").await;
    stalls_to_people::worker_in(&fleet, &name, CrewWorkPhase::Stalled).await;
    if told != Told::Nobody {
        let supervisor = |role: &str| Some(fleet.convoy_of(role).launch.name);
        let holder = match told {
            Told::Nobody | Told::Person => None,
            Told::First => supervisor("first"),
            Told::Second => supervisor("second"),
        };
        let come_to = |convoy: &ConvoyRead| {
            let stall = convoy.stalls().next().filter(|_| convoy.name() == name);
            stall.is_some_and(|stall| {
                let holds = stall.supervisor.as_ref().map(|supervisor| &supervisor.convoy) == holder.as_ref();
                holds && (stall.supervision_message.is_some() || stall.supervision_exhausted)
            })
        };
        fleet.wait_convoy("who holds the stall", come_to).await;
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    (fleet.restart().await, name)
}

/// Who was told of `name`'s stall, each time, and how many nudges it was sent.
async fn sent(fleet: &TestDaemon, name: &str) -> (Vec<&'static str>, usize) {
    let messages = fleet.list::<Message>().await;
    let is_for = |message: &MessageSpec, convoy: &str| message.receiver.contains(&format!("/convoy:{}/", convoy.replace('#', "%23")));
    let supervisors = ["first", "second"].map(|role| (role, fleet.convoy_of(role).launch.name));
    let told_to = |message: &MessageSpec| supervisors.iter().find(|(_, convoy)| is_for(message, convoy)).map_or("person", |(role, _)| role);
    let specs = || messages.iter().map(|message| &message.spec);
    let mut told: Vec<_> = specs().filter(|sent| sent.body.contains(QUESTION) && sent.body.contains(name)).map(told_to).collect();
    told.sort();
    (told, specs().filter(|sent| sent.sender.ends_with("/role:nudge") && is_for(sent, name)).count())
}

/// Waits until convoy `name`'s worker has finished the work its answer let it carry on with.
async fn carries_on(fleet: &TestDaemon, name: &str) {
    stalls_to_people::worker_in(fleet, name, CrewWorkPhase::Done).await;
}

/// Twenty minutes after a restart the crew still waits, un-nudged, and the stall has gone up its
/// ladder telling each once; then the answer reaches it and it finishes.
async fn holds_until_answered(told: Told, answer: Answer) {
    let (fleet, name) = restarted_while(told).await;
    tokio::time::sleep(Duration::from_secs(20 * 60)).await;
    let worker = fleet.convoy(&name).expect("the convoy").seat("work", "worker").expect("the worker").clone();
    assert_eq!(worker.phase, CrewWorkPhase::Stalled, "{worker:?}");
    assert_eq!(sent(&fleet, &name).await, (vec!["first", "person", "second"], 0), "whom it told, and its nudges");
    assert_eq!(rule(&fleet, &name, CrewSupervisionAction::Resume, answer).await, CommandValue::Ok);
    carries_on(&fleet, &name).await;
}

/// An answer given as soon as the daemon can give a crew a turn is not refused, and the stall it
/// answers does not come back.
async fn takes_an_answer_at_the_start(told: Told, answer: Answer) {
    let (fleet, name) = restarted_while(told).await;
    let mut answered = rule(&fleet, &name, CrewSupervisionAction::Resume, answer).await;
    while matches!(&answered, CommandValue::Error { message } if message == "the credential delivery controller is not running") {
        tokio::time::sleep(Duration::from_millis(100)).await;
        answered = rule(&fleet, &name, CrewSupervisionAction::Resume, answer).await;
    }
    assert_eq!(answered, CommandValue::Ok);
    carries_on(&fleet, &name).await;
}

macro_rules! at_each_rung {
    ($($rung:ident: $told:expr, $answer:expr;)*) => {$(
        mod $rung {
            use super::*;

            #[tokio::test(start_paused = true)]
            async fn a_declared_stall_holds_until_it_is_answered() {
                holds_until_answered($told, $answer).await;
            }

            #[tokio::test(start_paused = true)]
            async fn an_answer_as_the_daemon_starts_reaches_the_crew() {
                takes_an_answer_at_the_start($told, $answer).await;
            }
        }
    )*};
}

at_each_rung! {
    just_declared_and_answered_by_a_supervisor: Told::Nobody, Answer::Crew("first");
    just_declared_and_answered_by_a_person: Told::Nobody, Answer::Person;
    with_a_supervisor_who_answers: Told::First, Answer::Crew("first");
    with_a_supervisor_and_answered_by_a_person: Told::First, Answer::Person;
    with_the_next_supervisor_who_answers: Told::Second, Answer::Crew("second");
    told_to_a_person_and_answered_by_a_supervisor: Told::Person, Answer::Crew("second");
    told_to_a_person_who_answers: Told::Person, Answer::Person;
}

// Behaviour: a supervising crew that cannot answer passes the stall on after a restart too: to the
// next supervisor, then to a person, who hears the question.
#[tokio::test(start_paused = true)]
async fn a_stall_moves_up_its_ladder_after_a_restart() {
    let (mut fleet, name) = restarted_while(Told::First).await;
    for supervisor in ["first", "second"] {
        let escalated = rule(&fleet, &name, CrewSupervisionAction::Escalate, Answer::Crew(supervisor)).await;
        assert!(matches!(escalated, CommandValue::CrewEscalated { .. }), "by {supervisor}: {escalated:?}");
        fleet = fleet.restart().await;
    }
    let asked = |items: Vec<PersonInboxItem>| items.into_iter().filter(|item| item.body.contains(QUESTION)).count();
    let listing = fleet.execute(CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) }).await;
    let CommandValue::PersonInbox(listing) = listing else { panic!("a person inbox: {listing:?}") };
    assert_eq!(asked(listing.items), 1, "the person is asked once");
    assert_eq!(rule(&fleet, &name, CrewSupervisionAction::Resume, Answer::Person).await, CommandValue::Ok);
    carries_on(&fleet, &name).await;
}
