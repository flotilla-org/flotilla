//! Work given to a crew around its completion claim: the claim covers only what the crew had been
//! given when it made it, so a convoy lands after the rest is done, or tells who sent it.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{dispatch, CrewMix, DUMMY_FULFILMENT_KIND},
    SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{CommandAction, CommandValue, CrewCommandContext};
use flotilla_resources::{
    promises::{PromiseKind, PromiseState},
    ConvoyPhase, TASK_WORKFLOW,
};

use crate::{message_delivery::operator_message, person_push::person_inbox, text};

/// Turns of a minute, their start and end reported as a harness's hooks do.
const MINUTE_TURNS: &str = "turn_delay_ms = 60_000\nhooks_per_turn = 2.0\nhooks_per_turn_median = 2.0";

/// A convoy whose one worker did nothing with its brief and waits, idle, for a turn.
struct Waiting {
    convoy: String,
    worker: CrewCommandContext,
}

impl Waiting {
    async fn start(daemon: &TestDaemon, name: &str) -> Self {
        let mut start = dispatch(name, TASK_WORKFLOW, DUMMY_FULFILMENT_KIND);
        let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
        intent.agent_overrides = vec!["code=dummy:tui".parse().expect("the dummy harness")];
        intent.instruction = Some(format!("Wait to be told.\n{SCRIPT_LINE_PREFIX} supervisor"));
        let started = daemon.execute(start).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
        let convoy = daemon.convoy_of(name).launch.name;
        let idle = |row: &flotilla_protocol::table::Row| text(row, "convoy") == convoy && text(row, "activity") == "Idle";
        let row = daemon.wait_row("the worker idle after its brief", "agent_session", "", idle).await;
        let worker = CrewCommandContext {
            namespace: Some(NAMESPACE.into()),
            convoy: Some(convoy.clone()),
            vessel_ref: Some(text(&row, "vessel").to_owned()),
            role: Some("worker".into()),
            ..Default::default()
        };
        Self { convoy, worker }
    }

    async fn claims(&self, daemon: &TestDaemon) {
        let claim = CommandAction::CrewComplete { context: self.worker.clone(), message: None, disposition: None };
        assert_eq!(daemon.execute(claim).await, CommandValue::Ok);
    }
}

async fn resume(daemon: &TestDaemon, convoy: &str, prompt: &str) -> CommandValue {
    let resume = CommandAction::ConvoyResume {
        namespace: None,
        name: convoy.into(),
        prompt: prompt.into(),
        vessel: None,
        role: None,
        reopen: false,
        invocation: None,
    };
    daemon.execute(resume).await
}

async fn given(daemon: &TestDaemon, convoy: &str, prompt: &str) {
    let resumed = resume(daemon, convoy, prompt).await;
    assert!(!matches!(resumed, CommandValue::Error { .. }), "{prompt}: {resumed:?}");
}

fn phase(daemon: &TestDaemon, convoy: &str) -> ConvoyPhase {
    daemon.convoy(convoy).expect("the convoy").phase
}

/// Whether the crew took up the message whose text is `prompt`.
async fn taken_up(daemon: &TestDaemon, prompt: &str) -> bool {
    let messages = daemon.rows("message", "").await;
    let row = messages.iter().find(|row| row.get("body").is_some_and(|body| body.to_string().contains(prompt)));
    !text(row.unwrap_or_else(|| panic!("{prompt} was sent: {messages:?}")), "receiver_id").is_empty()
}

/// Asserts that `convoy` lands, and only once its crew has taken `prompt` up and worked on it for
/// `turn` seconds from now.
async fn lands_after(daemon: &TestDaemon, convoy: &str, prompt: &str, turn: u32) {
    let mut worked = 0;
    for _ in 0..600 {
        if phase(daemon, convoy) == ConvoyPhase::Landed {
            assert!(worked + 2 >= turn, "{prompt}: it landed {worked} s into the turn that took this up");
            return;
        }
        worked += u32::from(taken_up(daemon, prompt).await);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("{prompt}: the convoy is still {:?}", phase(daemon, convoy));
}

// Behaviour (#5986): work given to a crew just before its completion claim, which waits behind the
// turn under way as the claim is recorded, is taken up and done before the convoy lands. So is work
// given to an idle crew, typed to it but not yet taken up.
#[tokio::test(start_paused = true)]
async fn work_given_just_before_a_claim_is_done_before_the_convoy_lands() {
    for busy in [true, false] {
        let daemon = TestDaemon::builder().agent(MINUTE_TURNS).start().await;
        let crew = Waiting::start(&daemon, "late").await;
        if busy {
            given(&daemon, &crew.convoy, "The first job.").await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        given(&daemon, &crew.convoy, "One job more.").await;
        assert!(!taken_up(&daemon, "One job more.").await, "busy {busy}: it waits as the crew claims");
        crew.claims(&daemon).await;
        lands_after(&daemon, &crew.convoy, "One job more.", 60).await;
    }
}

// Behaviour (#5986): a claim covers what its crew had already taken up, so a convoy lands on it though the turn
// goes on.
#[tokio::test(start_paused = true)]
async fn a_claim_covers_the_work_of_the_turn_it_is_made_in() {
    let daemon = TestDaemon::builder().agent(MINUTE_TURNS).start().await;
    let crew = Waiting::start(&daemon, "prompt").await;
    given(&daemon, &crew.convoy, "The only job.").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(taken_up(&daemon, "The only job.").await);
    crew.claims(&daemon).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(phase(&daemon, &crew.convoy), ConvoyPhase::Landed);
}

// Behaviour (#5986): work given between a crew's claim and its convoy's landing is done before it lands, though the
// change request that claims it merges meanwhile.
#[tokio::test(start_paused = true)]
async fn work_given_between_the_claim_and_the_landing_is_done_before_the_convoy_lands() {
    let daemon = TestDaemon::builder().agent(MINUTE_TURNS).change_request("merge_after_ms = 90_000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let promised = |state| {
        daemon.convoy(&convoy).expect("the convoy").promises().any(|promise| promise.kind == PromiseKind::Pr && promise.state == state)
    };
    while !promised(PromiseState::Submitted) {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    // It merges in the middle of the turn that takes this up.
    tokio::time::sleep(Duration::from_secs(60)).await;
    given(&daemon, &convoy, "One job more.").await;
    tokio::time::sleep(Duration::from_secs(45)).await;
    assert!(promised(PromiseState::Kept), "the change request has merged");
    assert!(taken_up(&daemon, "One job more.").await);
    assert!(!phase(&daemon, &convoy).is_terminal(), "the crew is still at work on it");
    lands_after(&daemon, &convoy, "One job more.", 15).await;
}

/// Longer than a notice quotes.
fn long(work: &str) -> String {
    format!("{work}\n\nWhy: {}\nand that is the end of {work}", "it matters, ".repeat(40))
}

// Behaviour (#5986): a convoy that ends with work its crew never took up, whether an operator ends or
// abandons it or its vessel is lost after the crew's claim, tells who sent it, once, with the whole text. More work is then
// refused, saying why.
#[tokio::test(start_paused = true)]
async fn a_convoy_that_ends_with_work_untaken_tells_who_sent_it() {
    for way in ["ended", "abandoned", "lost"] {
        let daemon = TestDaemon::builder().agent(MINUTE_TURNS).start().await;
        let crew = Waiting::start(&daemon, "ending").await;
        given(&daemon, &crew.convoy, "The first job.").await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        let work = long("One job more.");
        given(&daemon, &crew.convoy, &work).await;
        let (namespace, name, reason) = (Some(NAMESPACE.into()), crew.convoy.clone(), "not wanted".to_owned());
        match way {
            "ended" => {
                assert_eq!(daemon.execute(CommandAction::ConvoyEnd { namespace, name, reason: Some(reason) }).await, CommandValue::Ok)
            }
            "abandoned" => {
                let abandoned = daemon.execute(CommandAction::ConvoyAbandon { namespace, name, reason }).await;
                assert!(matches!(abandoned, CommandValue::ConvoyAbandoned { .. }), "{abandoned:?}");
            }
            // Lost before the claim, it is replaced, and the replacement takes the work up.
            _ => {
                crew.claims(&daemon).await;
                let sessions = daemon.rows("terminal_session", "").await;
                assert!(daemon.vendor().vanish(text(&sessions[0], "environment")));
            }
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(phase(&daemon, &crew.convoy).is_terminal(), "{way}: {:?}", phase(&daemon, &crew.convoy));
        let waiting = person_inbox(&daemon).await;
        let told: Vec<_> = waiting.iter().filter(|item| item.body.contains("did not take up your message")).collect();
        assert_eq!(told.len(), 1, "{way}: {waiting:?}");
        assert!(told[0].body.contains(&work), "{way}: {}", told[0].body);

        let refused = resume(&daemon, &crew.convoy, "Another.").await;
        let CommandValue::Error { message } = &refused else { panic!("{way}: {refused:?}") };
        assert!(message.contains("cannot accept a brief"), "{way}: {message}");
    }
}

// Behaviour (#5986): a crew whose message another convoy ended without taking up is told in a turn.
#[tokio::test(start_paused = true)]
async fn a_crew_is_told_of_its_message_that_a_convoy_ended_without_taking_up() {
    let daemon = TestDaemon::builder().agent(MINUTE_TURNS).start().await;
    let sender = Waiting::start(&daemon, "asking").await;
    let crew = Waiting::start(&daemon, "ending").await;
    given(&daemon, &crew.convoy, "The first job.").await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let project = flotilla_address::Address::project(flotilla_dummy_fleet::catalog::FLEET_PROJECT).expect("the fleet project");
    let seat = |convoy: &str| flotilla_resources::convoy::engine::seat_address(&project, convoy, "worker").expect("the seat").to_string();
    let mut document = operator_message("from-a-crew", &seat(&crew.convoy));
    document["spec"]["sender"] = seat(&sender.convoy).into();
    document["spec"]["relation"] = "peer".into();
    document["spec"]["body"] = "A peer's request.".into();
    document["spec"].as_object_mut().expect("a spec").remove("principal");
    let sent = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(sent, CommandValue::Error { .. }), "{sent:?}");
    let end = CommandAction::ConvoyEnd { namespace: Some(NAMESPACE.into()), name: crew.convoy.clone(), reason: Some("not wanted".into()) };
    assert_eq!(daemon.execute(end).await, CommandValue::Ok);
    tokio::time::sleep(Duration::from_secs(60)).await;
    let messages = daemon.rows("message", "").await;
    let told = |row: &&flotilla_protocol::table::Row| {
        text(row, "inbox") == seat(&sender.convoy) && row.get("body").is_some_and(|body| body.to_string().contains("A peer's request."))
    };
    let told: Vec<_> = messages.iter().filter(told).collect();
    assert_eq!(told.len(), 1, "{messages:?}");
    assert!(!text(told[0], "receiver_id").is_empty(), "the crew takes it up as a turn");
}

/// How far work given to a crew had got as its convoy was ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Got {
    Sent,
    Typed,
    /// The harness's hook has reported the prompt.
    Reported,
}

// Behaviour (#5986): who sent work to a crew as its convoy was ended is told that it was not taken up only where it
// was not, and never where the harness reported the prompt before it was stopped.
#[tokio::test(start_paused = true)]
async fn work_given_as_its_convoy_ends_is_either_taken_up_or_told_of() {
    for got in [Got::Sent, Got::Typed, Got::Reported] {
        let daemon = TestDaemon::builder().agent(MINUTE_TURNS).start().await;
        let crew = Waiting::start(&daemon, "ending").await;
        let turns = daemon.counts().turns_received;
        given(&daemon, &crew.convoy, "One job more.").await;
        match got {
            Got::Sent => {}
            Got::Typed => {
                while daemon.counts().turns_received == turns {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
            Got::Reported => {
                let reported = |row: &flotilla_protocol::table::Row| {
                    text(row, "convoy") == crew.convoy && text(row, "activity_cause") == "UserPromptSubmit"
                };
                daemon.wait_row("the prompt reported", "agent_session", "", reported).await;
            }
        }
        let end = CommandAction::ConvoyEnd { namespace: Some(NAMESPACE.into()), name: crew.convoy.clone(), reason: None };
        assert_eq!(daemon.execute(end).await, CommandValue::Ok);
        tokio::time::sleep(Duration::from_secs(600)).await;
        let waiting = person_inbox(&daemon).await;
        let told = waiting.iter().filter(|item| item.body.contains("did not take up your message")).count();
        let received = taken_up(&daemon, "One job more.").await;
        assert_eq!(told, usize::from(!received), "{got:?}, received {received}: {waiting:?}");
        assert!(received || got != Got::Reported, "the harness had it");
    }
}
