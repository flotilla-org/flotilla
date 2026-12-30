//! An idle seat whose change request's checks run, or that a person owes a reply, waits: it is
//! shown so and is not stalled until that is over (#5617).

use super::judge_schedule::{elapse, paused_wake, run, CountedMessages};
use super::stalls_supervision::coder_promise;
use super::*;
use flotilla_resources::{clock, promises::PromiseState, Clock as _, Observation, ObservedChangeRequestState};

const PR: u64 = 7;
const CHECKS: &str = "checks on team/one!7";

type LoopTask = tokio::task::JoinHandle<Result<(), String>>;

/// The PR's record comes to say `checks`, observed now, on the PR in `state`.
async fn observe_pr(case: &Case, state: ObservedChangeRequestState, checks: ObservedChecks) {
    let records = case.surface.listed::<ChangeRequest>();
    let name = cr_name("github.com", "team/one", PR);
    let record = match records.get("flotilla", &name).await {
        Ok(record) => record,
        Err(_) => {
            let spec = flotilla_resources::ChangeRequestSpec::builder()
                .service("github.com".into())
                .scope("team/one".into())
                .number(PR)
                .observing_authority("elsewhere".into())
                .build();
            records.create("flotilla", &InputMeta::builder().name(name.clone()).build(), spec).await.expect("PR record")
        }
    };
    let at = clock::now();
    let status = flotilla_resources::ChangeRequestStatus {
        failing_checks: Vec::new(),
        title: Default::default(),
        author: Default::default(),
        review_decision: Default::default(),
        review_requested_from_owner: Default::default(),
        state: Observation::known(state, at),
        head_sha: Observation::known("head".into(), at),
        checks: Observation::known(checks, at),
        review: flotilla_resources::ChangeRequestReviewObservation { actionable_at_head: Default::default() },
        mergeable: Default::default(),
    };
    records.set_status("flotilla", &name, &record.metadata.resource_version, &status).await.expect("PR observed");
}

/// The coder on the judge's loop, its PR submitted and last observed with `checks`, idle from now;
/// it still owes its decision ledger.
async fn idle_with_pr(governors: &[(&str, u64, ConvoyPhase)], checks: ObservedChecks) -> (Case, LoopTask) {
    let case = actor_nudge_scenario(governors).await;
    let messages = case.home.message_path();
    idle_reading(case, messages, checks).await
}

/// [`idle_with_pr`] of `case`, its messages read through `messages`.
async fn idle_reading(case: Case, messages: crate::ports::MessagePath, checks: ObservedChecks) -> (Case, LoopTask) {
    coder_promise(&case, PR, PromiseState::Submitted).await;
    coder_promise(&case, PR + 1, PromiseState::Open).await;
    observe_pr(&case, ObservedChangeRequestState::Open, checks).await;
    let (wake, clock) = paused_wake(&case.home, messages, case.delivery.clone()).await;
    let loop_task = run(&wake);
    elapse(1, &loop_task).await;
    observe_agent(&case.home, "resumed-coder", TerminalAttentionState::Idle, TerminalAttentionSource::Hook, clock.now());
    elapse(1, &loop_task).await;
    (case, loop_task)
}

/// How many times the idle coder was nudged; a turn rule's turns are not nudges.
fn nudges(case: &Case) -> usize {
    case.delivery.requests.lock().expect("deliveries").iter().filter(|turn| turn.source.starts_with("stall-nudge")).count()
}

fn waiting(case: &Case) -> Option<String> {
    case.convoy().notes.waiting_for("work", "coder")
}

/// Runs the loop for `minutes`, the PR observed with `checks` each minute.
async fn observed(case: &Case, checks: ObservedChecks, minutes: u64, loop_task: &LoopTask) {
    for _ in 0..minutes {
        observe_pr(case, ObservedChangeRequestState::Open, checks).await;
        elapse(60, loop_task).await;
    }
}

/// Runs the loop until something is stalled.
async fn stalls(case: &Case, loop_task: &LoopTask) {
    for _ in 0..3600 {
        if case.stalled().is_some() {
            return;
        }
        elapse(1, loop_task).await;
    }
    panic!("the idle coder was never stalled");
}

const GRACE: u64 = DEFAULT_IDLE_GRACE_SECONDS as u64;

#[tokio::test(start_paused = true)]
async fn a_seat_whose_checks_run_waits_and_stalls_once_they_settle_and_no_turn_follows() {
    let (case, loop_task) = idle_with_pr(&[], ObservedChecks::Pending).await;
    observed(&case, ObservedChecks::Pending, 20, &loop_task).await;
    assert_eq!(waiting(&case).as_deref(), Some(CHECKS));
    assert_eq!((nudges(&case), case.stalled()), (0, None), "raised while its checks ran");

    observe_pr(&case, ObservedChangeRequestState::Open, ObservedChecks::Pass).await;
    elapse(GRACE - 5, &loop_task).await;
    assert_eq!(waiting(&case), None);
    assert_eq!(nudges(&case), 0, "the turn its checks give it had no time to reach it");
    elapse(10, &loop_task).await;
    assert_eq!(nudges(&case), 1, "no turn followed its checks, and it was not nudged");
    stalls(&case, &loop_task).await;
}

#[tokio::test(start_paused = true)]
async fn a_pr_whose_checks_are_not_running_holds_no_stall() {
    for (state, checks) in
        [(ObservedChangeRequestState::Open, ObservedChecks::Fail), (ObservedChangeRequestState::Closed, ObservedChecks::Pending)]
    {
        let (case, loop_task) = idle_with_pr(&[], ObservedChecks::Pass).await;
        observe_pr(&case, state, checks).await;
        elapse(GRACE + 5, &loop_task).await;
        assert_eq!((waiting(&case), nudges(&case)), (None, 1), "{state:?} {checks:?}");
        loop_task.abort();
    }
}

// Nothing tells of the checks once their observer stops: that is raised, as the observer's stall
// and not the seat's.
#[tokio::test(start_paused = true)]
async fn an_observer_that_stopped_is_raised_while_a_seat_waits_for_checks() {
    let (case, loop_task) = idle_with_pr(&[], ObservedChecks::Pending).await;
    stalls(&case, &loop_task).await;
    let stall = case.stalled().expect("the observer's stall");
    assert!(stall.source == StallEvidenceSource::Observation && stall.evidence.contains("observer: stale"), "{stall:?}");
    assert_eq!((stall.seat(), nudges(&case)), (None, 0));
}

#[tokio::test(start_paused = true)]
async fn an_escalated_idle_stall_ends_when_its_checks_run_again() {
    // With a supervisor, and with none live, when a person has it.
    escalates_until_its_checks_run(&[("governor", 1, ConvoyPhase::Active)]).await;
    escalates_until_its_checks_run(&[]).await;
}

async fn escalates_until_its_checks_run(governors: &[(&str, u64, ConvoyPhase)]) {
    let (case, loop_task) = idle_with_pr(governors, ObservedChecks::Fail).await;
    for _ in 0..3600 {
        if case.stalled().is_some_and(|stall| stall.rung != StallRung::Nudge) {
            break;
        }
        elapse(1, &loop_task).await;
    }
    assert!(case.stalled().is_some_and(|stall| stall.rung != StallRung::Nudge), "precondition: {:?}", case.stalled());
    observe_pr(&case, ObservedChangeRequestState::Open, ObservedChecks::Pending).await;
    elapse(3, &loop_task).await;
    assert_eq!((case.stalled(), waiting(&case).as_deref()), (None, Some(CHECKS)));
    observed(&case, ObservedChecks::Pending, 10, &loop_task).await;
    assert_eq!(case.stalled(), None, "raised again while its checks ran");
    loop_task.abort();
}

// A prompt that needs a person is not a wait for checks: no turn reaches the crew past it.
#[tokio::test(start_paused = true)]
async fn a_seat_that_needs_input_is_raised_though_its_checks_run() {
    let (case, loop_task) = idle_with_pr(&[], ObservedChecks::Pending).await;
    observe_agent(&case.home, "resumed-coder", TerminalAttentionState::NeedsInput, TerminalAttentionSource::Hook, clock::now());
    stalls(&case, &loop_task).await;
    assert_eq!(waiting(&case), None);
}

#[tokio::test(start_paused = true)]
async fn a_seat_a_person_owes_a_reply_waits_until_they_give_it() {
    let (case, loop_task) = idle_with_pr(&[], ObservedChecks::Pass).await;
    let messages = case.home.messages().primitives();
    let coder = flotilla_resources::convoy::engine::role_inbox(&case.coder()).expect("the coder's inbox");
    let operator = flotilla_engine_messages_testkit::party("project:wheelhouse/role:operator");
    let mut ask = flotilla_messaging::Intent::new(coder, operator, flotilla_resources::MessageRelation::Peer, "Which of the two layouts?");
    ask.expectation = flotilla_messaging::IntentExpectation::Reply;
    messages.admit("which-layout", &ask).await.expect("asked");
    messages.await_reply("flotilla", "which-layout", &ask, messages.home(), "reply", None).await.expect("awaited");
    observed(&case, ObservedChecks::Pass, 20, &loop_task).await;
    assert_eq!(waiting(&case).as_deref(), Some("a reply from operator"));
    assert_eq!((nudges(&case), case.stalled()), (0, None), "raised while a person owed it a reply");

    messages.withdraw("flotilla", "wheelhouse/operator", "which-layout", &case.work).await.expect("the question is withdrawn");
    elapse(GRACE + 5, &loop_task).await;
    assert_eq!((waiting(&case), nudges(&case)), (None, 1));
}

// A session flotilla did not start, asked and ended, answers nobody: its end is judged when it is
// told, though no message and no crew's session changed.
#[tokio::test(start_paused = true)]
async fn a_seat_that_asked_an_outside_session_is_judged_again_when_that_ends() {
    let case = actor_nudge_scenario(&[]).await;
    let messages = CountedMessages::over(case.home.message_path());
    *messages.awaited.lock().unwrap() = Some(Ok(vec!["host:desk/session:s1".into()]));
    let (case, loop_task) = idle_reading(case, messages.path(), ObservedChecks::Pass).await;
    elapse(GRACE + 5, &loop_task).await;
    assert_eq!((waiting(&case).as_deref(), nudges(&case)), (Some("a reply from host:desk/session:s1"), 0));
    *messages.awaited.lock().unwrap() = Some(Ok(Vec::new()));
    agents().observe("s1", flotilla_protocol::AgentActivity::Idle, "hook", clock::now());
    elapse(2, &loop_task).await;
    assert_eq!(waiting(&case), None);
    elapse(GRACE + 5, &loop_task).await;
    assert_eq!(nudges(&case), 1);
}

// Whom a seat awaits may not read, as from a newer build: the judge goes on, and judges the seat.
#[tokio::test(start_paused = true)]
async fn an_unreadable_awaited_reply_stops_no_judging() {
    let case = actor_nudge_scenario(&[]).await;
    let messages = CountedMessages::over(case.home.message_path());
    *messages.awaited.lock().unwrap() = Some(Err("unreadable".into()));
    let (case, loop_task) = idle_reading(case, messages.path(), ObservedChecks::Pass).await;
    elapse(GRACE + 5, &loop_task).await;
    assert_eq!((waiting(&case), nudges(&case)), (None, 1));
}

// What it reported is with a person: the seat reads as waiting for their ruling.
#[tokio::test]
async fn a_declared_stall_with_a_person_reads_as_waiting_for_them() {
    let case = project_supervision_case(&[]).await;
    case.judge(&case.wake, clock::now()).await;
    let read = case.convoy();
    let stall = read.stalled().expect("the declared stall");
    assert_eq!((stall.rung, stall.supervisor.is_none()), (StallRung::Operator, true), "precondition");
    assert_eq!(waiting(&case).as_deref(), Some("a person: needs decision"));
}
