//! The stall judge runs on the changes that move a judgement and at the instants one turns on
//! time, never on a timer (#3108): driven through the leaf engine's own loop under paused time.

use std::collections::BTreeSet;

use super::{
    stalls_supervision::{governor_at, unseated_governor_at},
    *,
};
use crate::leaf_engine::{schedule::StallSchedule, stalls::TURN_INACTIVITY_BOUND};
use flotilla_messaging::{AdmittedMessage, EngineMessages, InboxChange, MessageResolution, SeatMessage, SentMessage, StallOf};
use flotilla_resources::{
    attentions::{Attention, Fact, Sender, Subject},
    crew_changes::CrewChange,
    Clock as _,
};
use flotilla_store_testkit::PausedClock;

/// The Message path, counting each call into it by name: every one reads or writes the store.
pub(super) struct CountedMessages {
    inner: Arc<dyn EngineMessages>,
    calls: std::sync::Mutex<BTreeMap<&'static str, usize>>,
    /// The seats each settling of stalls was asked about.
    settled: std::sync::Mutex<Vec<Vec<String>>>,
    /// The seats each read of seats' messages asked for.
    standings: std::sync::Mutex<Vec<Vec<String>>>,
    /// Whom every seat awaits a reply from, in place of what the records say.
    pub(super) awaited: std::sync::Mutex<Option<Result<Vec<String>, String>>>,
    /// A launch whose seats' messages fail to read.
    failing: std::sync::Mutex<Option<String>>,
}

impl CountedMessages {
    pub(super) fn over(inner: Arc<dyn EngineMessages>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            calls: Default::default(),
            settled: Default::default(),
            standings: Default::default(),
            awaited: Default::default(),
            failing: Default::default(),
        })
    }

    fn count(&self, call: &'static str) {
        *self.calls.lock().expect("calls").entry(call).or_default() += 1;
    }

    fn calls(&self) -> BTreeMap<&'static str, usize> {
        self.calls.lock().expect("calls").clone()
    }

    pub(super) fn path(self: &Arc<Self>) -> crate::ports::MessagePath {
        Arc::clone(self) as Arc<dyn EngineMessages>
    }
}

#[async_trait]
impl EngineMessages for CountedMessages {
    async fn holds(&self, inbox: &flotilla_address::Address, record: &str) -> Result<bool, ResourceError> {
        self.count("holds");
        self.inner.holds(inbox, record).await
    }
    async fn fleet_role(&self, namespace: &str, role: &str) -> Result<flotilla_address::Address, ResourceError> {
        self.count("fleet_role");
        self.inner.fleet_role(namespace, role).await
    }
    async fn person(
        &self,
        namespace: &str,
        person: Option<&str>,
        project: Option<&str>,
    ) -> Result<flotilla_address::Address, ResourceError> {
        self.count("person");
        self.inner.person(namespace, person, project).await
    }
    async fn admitted(&self, inbox: &flotilla_address::Address, record: &str) -> Result<Option<AdmittedMessage>, ResourceError> {
        self.count("admitted");
        self.inner.admitted(inbox, record).await
    }
    async fn open_superseded(&self, intent: &flotilla_messaging::Intent) -> Result<Option<String>, ResourceError> {
        self.count("open_superseded");
        self.inner.open_superseded(intent).await
    }
    async fn undelivered_from(&self, intent: &flotilla_messaging::Intent) -> Result<Option<SentMessage>, ResourceError> {
        self.count("undelivered_from");
        self.inner.undelivered_from(intent).await
    }
    async fn awaited_reply_from(
        &self,
        sender: &flotilla_address::Address,
        inbox: &flotilla_address::Address,
        about: &[flotilla_address::Address],
    ) -> Result<Option<String>, ResourceError> {
        self.count("awaited_reply_from");
        self.inner.awaited_reply_from(sender, inbox, about).await
    }
    async fn queued_briefs(&self, namespace: &str, seats: &[String]) -> Result<Vec<SentMessage>, ResourceError> {
        self.count("queued_briefs");
        self.inner.queued_briefs(namespace, seats).await
    }
    async fn latest_guidance(
        &self,
        namespace: &str,
        seat: &str,
        after: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Option<SeatMessage>, ResourceError> {
        self.count("latest_guidance");
        self.inner.latest_guidance(namespace, seat, after).await
    }
    async fn unread_seats(&self, namespace: &str, receivers: &[String]) -> Result<BTreeMap<String, String>, ResourceError> {
        let failing = self.failing.lock().expect("failing").clone();
        if failing.is_some_and(|launch| receivers.iter().any(|seat| flotilla_resources::names_convoy(seat, &launch))) {
            return Err(ResourceError::other("a record that breaks the read"));
        }
        self.inner.unread_seats(namespace, receivers).await
    }
    async fn seat_standings(
        &self,
        namespace: &str,
        receivers: &[String],
        named: &[(String, String)],
    ) -> Result<Vec<SeatMessage>, ResourceError> {
        self.count("seat_standings");
        self.standings.lock().expect("standings").push(receivers.to_vec());
        self.inner.seat_standings(namespace, receivers, named).await
    }
    async fn sent_messages(&self, namespace: &str, named: &[(String, String)]) -> Result<Vec<SentMessage>, ResourceError> {
        self.count("sent_messages");
        self.inner.sent_messages(namespace, named).await
    }
    async fn admit(&self, name: &str, intent: &flotilla_messaging::Intent) -> Result<flotilla_messaging::Admitted, ResourceError> {
        self.count("admit");
        self.inner.admit(name, intent).await
    }
    async fn resolve_in_reply_to(&self, intent: &flotilla_messaging::Intent) -> MessageResolution {
        self.count("resolve_in_reply_to");
        self.inner.resolve_in_reply_to(intent).await
    }
    async fn withdraw(&self, namespace: &str, receiver: &str, record: &str, convoy: &str) -> Result<(), String> {
        self.count("withdraw");
        self.inner.withdraw(namespace, receiver, record, convoy).await
    }
    fn home(&self) -> String {
        self.inner.home()
    }
    async fn await_reply(
        &self,
        namespace: &str,
        name: &str,
        intent: &flotilla_messaging::Intent,
        home: &str,
        kind: &str,
        stall: Option<&StallOf>,
    ) -> Result<bool, String> {
        self.count("await_reply");
        self.inner.await_reply(namespace, name, intent, home, kind, stall).await
    }
    async fn awaited_people(&self, namespace: &str, seat: &str) -> Result<Vec<String>, String> {
        let awaited = self.awaited.lock().expect("awaited").clone();
        match awaited {
            Some(awaited) => awaited,
            None => self.inner.awaited_people(namespace, seat).await,
        }
    }
    async fn delivery_wait(&self, namespace: &str) -> Result<Option<String>, String> {
        self.count("delivery_wait");
        self.inner.delivery_wait(namespace).await
    }
    async fn end_stalls(&self, namespace: &str, seats: &[String], stalled: &[String], reason: &str) -> Result<Vec<String>, String> {
        self.count("end_stalls");
        self.settled.lock().expect("settled").push(seats.to_vec());
        self.inner.end_stalls(namespace, seats, stalled, reason).await
    }
    async fn uncovered_work(
        &self,
        namespace: &str,
        receiver: &str,
        claimed: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<flotilla_messaging::UncoveredWork, String> {
        self.count("uncovered_work");
        self.inner.uncovered_work(namespace, receiver, claimed).await
    }
    fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, ResourceError> {
        self.inner.changes()
    }
    fn inbox_changes(&self) -> Result<futures::stream::BoxStream<'static, InboxChange>, ResourceError> {
        self.inner.inbox_changes()
    }
    fn charter_notices(self: Arc<Self>, namespace: &str) -> Box<dyn flotilla_messaging::CharterNotices> {
        self.count("charter_notices");
        Arc::clone(&self.inner).charter_notices(namespace)
    }
}

/// A leaf table at `home` on paused time, reading messages through `messages` and delivering
/// turns to `delivery`; and its clock.
pub(super) async fn paused_wake(
    home: &EngineHome,
    messages: crate::ports::MessagePath,
    delivery: Arc<RecordingTurnDelivery>,
) -> (ReconcilerWake, Arc<PausedClock>) {
    let clock = Arc::new(PausedClock::start());
    let (event_tx, _) = broadcast::channel(16);
    let refresher = refresher_at(
        home,
        Arc::new(UnavailableChangeRequests),
        flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default(),
    );
    let engines = crate::leaf_engine::Engines { messages, convoys: home.path() };
    let table = LeafSubscriptionTable::with_episode_limit(
        home.leaf_reads(),
        home.issue_reads(),
        broadcast_test_sink(event_tx),
        refresher,
        home.reads(),
        engines,
        3,
    )
    .with_clock(Arc::clone(&clock) as Arc<dyn flotilla_resources::Clock>);
    table.set_turn_delivery_actuator(delivery).await;
    (ReconcilerWake::new(table), clock)
}

/// Runs `wake`'s loop in namespace `flotilla`, as its Convoy controller does.
pub(super) fn run(wake: &ReconcilerWake) -> tokio::task::JoinHandle<Result<(), String>> {
    let wake = wake.clone();
    let (queue, receiver) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let _receiver = receiver;
        wake.run("flotilla".into(), queue).await
    })
}

/// Lets the loop run `seconds` of paused time, in steps of a second.
pub(super) async fn elapse(seconds: u64, loop_task: &tokio::task::JoinHandle<Result<(), String>>) {
    for _ in 0..seconds {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!loop_task.is_finished(), "the judge's loop stopped");
    }
}

// An idle home whose launches have ended reads no messages: an ended launch is judged once, on
// the change that ended it, and never on a timer.
#[tokio::test(start_paused = true)]
async fn an_idle_judge_reads_no_messages_for_ended_launches() {
    const ENDED: usize = 4;
    let (_, home) = engine_backend().await;
    for index in 0..ENDED {
        let launch = create_convoy(&home, &format!("ended-{index}"), single_agent("coder")).await;
        home.keep(&launch, "work", "coder").await;
        home.end(&launch, ConvoyPhase::Landed).await;
        assert_eq!(home.view(&launch).phase, ConvoyPhase::Landed);
    }
    let messages = CountedMessages::over(home.message_path());
    let (wake, _clock) = paused_wake(&home, messages.path(), Arc::default()).await;
    let loop_task = run(&wake);
    // The first pass settles each ended launch's stall records, once.
    tokio::time::timeout(Duration::from_secs(30), async {
        while messages.calls().get("end_stalls").copied().unwrap_or_default() < ENDED {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("the first pass settles every ended launch");
    elapse(2, &loop_task).await;
    let settled = messages.calls();
    assert_eq!(settled.get("end_stalls"), Some(&ENDED), "{settled:?}");
    elapse(600, &loop_task).await;
    assert_eq!(messages.calls(), settled, "an idle judge read messages over ten minutes");
}

/// The idle-nudge scenario, its coder's session running and the judge's loop running on paused
/// time, reading messages through the returned counter; the coder's agent goes idle, by its
/// hook, now.
async fn idle_coder_on_the_loop() -> (Case, Arc<CountedMessages>, tokio::task::JoinHandle<Result<(), String>>) {
    let case = idle_nudge_scenario().await;
    let messages = CountedMessages::over(case.home.message_path());
    let (wake, clock) = paused_wake(&case.home, messages.path(), case.delivery.clone()).await;
    let loop_task = run(&wake);
    elapse(1, &loop_task).await;
    observe_agent(&case.home, "resumed-coder", TerminalAttentionState::Idle, TerminalAttentionSource::Hook, clock.now());
    elapse(1, &loop_task).await;
    (case, messages, loop_task)
}

pub(super) fn nudges(case: &Case) -> usize {
    case.delivery.requests.lock().expect("deliveries").len()
}

// An idle seat is nudged at the end of its idle grace, with nothing else changing: its judgement
// was due then. Its messages, unchanged, are not read again while it waits.
#[tokio::test(start_paused = true)]
async fn a_live_seat_stalls_at_its_due_time() {
    let (case, messages, loop_task) = idle_coder_on_the_loop().await;
    let read = messages.calls().get("seat_standings").copied();
    assert!(read.is_some(), "the seat's messages were never read");
    let grace = u64::from(DEFAULT_IDLE_GRACE_SECONDS);
    elapse(grace - 5, &loop_task).await;
    assert_eq!(nudges(&case), 0, "nudged before its idle grace ran out");
    assert_eq!(messages.calls().get("seat_standings").copied(), read, "unchanged messages were read again");
    elapse(10, &loop_task).await;
    assert_eq!(nudges(&case), 1, "not nudged once its idle grace ran out");
    assert_eq!(case.convoy().notes.nudge_obligations[0].history.len(), 1);
    assert_eq!(messages.calls().get("seat_standings").copied(), read, "the due judgement read unchanged messages: {:?}", messages.calls());
}

// Behaviour (#6242): an agent whose session could not be read as it went idle is read again after a
// while, though nothing else changes, and nudged once its idle grace has run out.
#[tokio::test(start_paused = true)]
async fn a_session_that_failed_to_read_is_read_again() {
    let case = idle_nudge_scenario().await;
    let (wake, clock) = paused_wake(&case.home, case.home.message_path(), case.delivery.clone()).await;
    let loop_task = run(&wake);
    elapse(1, &loop_task).await;
    agents().unreadable(true);
    observe_agent(&case.home, "resumed-coder", TerminalAttentionState::Idle, TerminalAttentionSource::Hook, clock.now());
    elapse(1, &loop_task).await;
    agents().unreadable(false);
    elapse(u64::from(DEFAULT_IDLE_GRACE_SECONDS) + 35, &loop_task).await;
    assert_eq!(nudges(&case), 1);
}

// #6200: a convoy that cannot be judged is passed by, and the one beside it is judged at its time. A person is
// told why, once, and the judging that succeeds withdraws that, though nothing of the convoy changed.
#[tokio::test(start_paused = true)]
async fn a_convoy_that_cannot_be_judged_stops_no_other() {
    let (case, messages, loop_task) = idle_coder_on_the_loop().await;
    let broken = create_convoy(&case.home, "broken", single_agent("coder")).await;
    *messages.failing.lock().expect("failing") = Some(broken.clone());
    case.home.note(&broken, |notes| notes.branch_subject_scan_error = Some("noted".into()));
    let told = || async {
        let open = case.home.attentions().open("flotilla", Some(Sender::StallJudge), None).await.expect("open attentions");
        open.into_iter().filter(|told| told.subject == Subject::convoy(&broken)).map(|told| told.reason).collect::<Vec<_>>()
    };
    elapse(5, &loop_task).await;
    assert_eq!(told().await.len(), 1, "told at its first failure");
    elapse(u64::from(DEFAULT_IDLE_GRACE_SECONDS) + 10, &loop_task).await;
    assert_eq!(nudges(&case), 1, "the convoy beside it is judged");
    let reasons = told().await;
    assert!(matches!(reasons.as_slice(), [reason] if reason.contains("a record that breaks the read")), "{reasons:?}");
    *messages.failing.lock().expect("failing") = None;
    elapse(31, &loop_task).await;
    assert!(told().await.is_empty(), "it is judged again: {:?}", told().await);
}

// Behaviour (#6200): a person told of a stall of the whole convoy, then that the convoy cannot be judged, is
// told of the stall again once it can be: both are told under the convoy.
#[tokio::test(start_paused = true)]
async fn a_convoy_wide_stall_is_told_again_once_its_convoy_is_judged() {
    let (_, home) = engine_backend().await;
    let mut workflow = ledger_owed();
    workflow.exit = None;
    let launch = launch_at(&home, "dead-end", workflow, ConvoyPhase::Landing).await;
    let messages = CountedMessages::over(home.message_path());
    let (wake, _clock) = paused_wake(&home, messages.path(), Arc::default()).await;
    let loop_task = run(&wake);
    let told = || async {
        let open = home.attentions().open("flotilla", Some(Sender::StallJudge), None).await.expect("open attentions");
        open.into_iter().filter(|told| told.subject == Subject::convoy(&launch)).map(|told| told.reason).collect::<Vec<_>>()
    };
    elapse(5, &loop_task).await;
    // A person was told of its dead end.
    let held = home.view(&launch).stalled().cloned().expect("the dead end stalls");
    let fact = Fact::Stalled { convoy: launch.clone(), role: None, person: None };
    home.attentions().raise("flotilla", &Attention::new(fact, "a dead end", held.began_at)).await.expect("told");
    wake.subscriptions.person_told("flotilla", &launch, &held).await;
    *messages.failing.lock().expect("failing") = Some(launch.clone());
    home.note(&launch, |notes| notes.branch_subject_scan_error = Some("noted".into()));
    elapse(40, &loop_task).await;
    let unjudged = told().await;
    assert!(matches!(unjudged.as_slice(), [reason] if reason.contains("a record that breaks the read")), "{unjudged:?}");
    *messages.failing.lock().expect("failing") = None;
    elapse(65, &loop_task).await;
    let again = told().await;
    assert!(matches!(again.as_slice(), [reason] if reason.contains(NO_EXIT_STALL_EVIDENCE)), "{again:?}");
}

// A message waiting for an idle, nudged seat settles its stall as soon as it is admitted: the
// seat's messages are read again on the change, not at its next due time.
#[tokio::test(start_paused = true)]
async fn a_new_message_unstalls_a_seat_without_waiting() {
    let (case, _messages, loop_task) = idle_coder_on_the_loop().await;
    // Nudged, and still idle past its backoff, the seat stalls.
    for _ in 0..1200 {
        if case.stalled().is_some() {
            break;
        }
        elapse(1, &loop_task).await;
    }
    assert_eq!(case.stalled().map(|stall| stall.rung), Some(StallRung::Nudge), "precondition: the idle seat stalled");
    message_to_coder(&case, "operator-note", "Carry on with the migration.").await;
    // Its next judgement on time is a whole backoff away; the message is judged well before.
    for _ in 0..10 {
        if case.stalled().is_none() {
            return;
        }
        elapse(1, &loop_task).await;
    }
    panic!("a waiting message did not settle the stall: {:?}", case.stalled());
}

/// Runs the judge's loop over `case`'s stalled coder until `holds`, for `seconds` at most.
async fn judged_until(case: &Case, loop_task: &tokio::task::JoinHandle<Result<(), String>>, seconds: u64, holds: impl Fn(&Case) -> bool) {
    for _ in 0..seconds {
        if holds(case) {
            return;
        }
        elapse(1, loop_task).await;
    }
    panic!("not within {seconds} seconds: {:?}", case.stalled());
}

// Behaviour (#6148): a stall whose supervisor could not be given its turn is given it again once it
// can be, though nothing recorded changes meanwhile.
#[tokio::test(start_paused = true)]
async fn a_supervisor_out_of_reach_is_asked_again_with_nothing_else_changing() {
    let case = project_supervision_case(&[("governor", 1, ConvoyPhase::Active)]).await;
    case.delivery.unavailable.store(true, Ordering::SeqCst);
    let (wake, _) = paused_wake(&case.home, case.home.message_path(), case.delivery.clone()).await;
    let loop_task = run(&wake);
    let failed = |case: &Case| case.stalled().is_some_and(|stall| stall.evidence.contains("supervisor delivery failed"));
    judged_until(&case, &loop_task, 60, failed).await;
    elapse(300, &loop_task).await;
    assert!(case.stalled().expect("still stalled").supervisor.is_none());
    case.delivery.unavailable.store(false, Ordering::SeqCst);
    judged_until(&case, &loop_task, 60, |case| case.stalled().is_some_and(|stall| stall.supervisor.is_some())).await;
    assert_eq!(nudges(&case), 1, "its supervisor is asked once");
}

// Behaviour (#6148): a stall no supervisor was there for goes to one as soon as its convoy starts.
#[tokio::test(start_paused = true)]
async fn a_supervisor_that_starts_takes_the_stall_that_waited_for_it() {
    let case = project_supervision_case(&[]).await;
    let (wake, _) = paused_wake(&case.home, case.home.message_path(), case.delivery.clone()).await;
    let loop_task = run(&wake);
    let unanswered = |case: &Case| case.stalled().is_some_and(|stall| stall.evidence.contains("no live governor"));
    judged_until(&case, &loop_task, 60, unanswered).await;
    elapse(300, &loop_task).await;
    let governor = governor_at(&case.home, "governor", true, 1).await;
    judged_until(&case, &loop_task, 5, |case| case.stalled().is_some_and(|stall| stall.supervisor.is_some())).await;
    assert_eq!(case.stalled().and_then(|stall| stall.supervisor).map(|supervisor| supervisor.convoy), Some(governor));
}

// Behaviour (#6148): a stall for a supervisor by its address goes to it once its session starts,
// though its convoy, there all along, offers what it did.
#[tokio::test(start_paused = true)]
async fn a_supervisor_whose_session_starts_takes_the_stall_that_waited_for_it() {
    let mut workflow = supervised_workflow();
    workflow.supervision = Some(vec![
        SupervisionTarget::ConvoyCrew { vessel: "work".into(), role: "bosun".into() },
        SupervisionTarget::Address { address: "wheelhouse/governor".into() },
    ]);
    let case = supervised_case(workflow, &[]).await;
    let (governor, vessel) = unseated_governor_at(&case.home, "governor", true, 1).await;
    let sessions = &case.home.fixture().terminals.terminals;
    let _following =
        tokio_util::task::AbortOnDropHandle::new(sessions.follow(Arc::clone(case.home.service())).expect("follow the sessions"));
    let (wake, _) = paused_wake(&case.home, case.home.message_path(), case.delivery.clone()).await;
    let loop_task = run(&wake);
    judged_until(&case, &loop_task, 60, |case| case.stalled().is_some()).await;
    elapse(300, &loop_task).await;
    assert!(case.stalled().expect("still stalled").supervisor.is_none(), "no agent is there yet");
    // The store's follower tells of it, which virtual time does not wait for.
    let mut told = flotilla_resources::crew_changes::recorded_changes(case.home.reads());
    case.home.session(&vessel, "governor", "governor-session", "env");
    while !matches!(told.next().await, Some(CrewChange::Session { .. })) {}
    judged_until(&case, &loop_task, 5, |case| case.stalled().is_some_and(|stall| stall.supervisor.is_some())).await;
    assert_eq!(case.stalled().and_then(|stall| stall.supervisor).map(|supervisor| supervisor.convoy), Some(governor));
}

// A launch whose status comes to name a turn reads its seats' messages again, though no message
// changed: the read asks for that turn.
#[tokio::test(start_paused = true)]
async fn a_newly_named_turn_is_read() {
    let (case, messages, loop_task) = idle_coder_on_the_loop().await;
    let read = messages.calls().get("seat_standings").copied().expect("the seat's messages were read");
    case.note(|notes| {
        notes.seat_mut("work", "coder").resume_brief_id = Some("resume-brief".into());
    });
    elapse(1, &loop_task).await;
    assert_eq!(messages.calls().get("seat_standings").copied(), Some(read + 1), "the newly named turn was not read");
}

// A change feed that lagged past a notice judges every live launch once, the ended ones passed
// by, and the judge goes back to waking on changes and due times: a missed notice cannot leave a
// seat unjudged.
#[tokio::test(start_paused = true)]
async fn a_lagged_feed_judges_every_live_launch_once() {
    let case = idle_nudge_scenario().await;
    for index in 0..2 {
        let launch = create_convoy(&case.home, &format!("ended-{index}"), single_agent("coder")).await;
        case.home.keep(&launch, "work", "coder").await;
        case.home.end(&launch, ConvoyPhase::Landed).await;
    }
    let messages = CountedMessages::over(case.home.message_path());
    let (wake, clock) = paused_wake(&case.home, messages.path(), case.delivery.clone()).await;
    let loop_task = run(&wake);
    elapse(1, &loop_task).await;
    let ended_settled = || {
        let settled = messages.settled.lock().expect("settled");
        settled.iter().filter(|seats| seats.iter().any(|seat| seat.contains("ended-"))).count()
    };
    assert_eq!(ended_settled(), 2, "the first pass settles each ended launch");
    // The coder goes idle, and its notice is lost among more than the feed holds.
    observe_agent(&case.home, "resumed-coder", TerminalAttentionState::Idle, TerminalAttentionSource::Hook, clock.now());
    for index in 0..100 {
        agents().observe(&format!("elsewhere-{index}"), flotilla_protocol::AgentActivity::Working, "hook", clock.now());
    }
    elapse(u64::from(DEFAULT_IDLE_GRACE_SECONDS) + 5, &loop_task).await;
    assert_eq!(nudges(&case), 1, "the idle seat whose notice was lost was never judged");
    assert_eq!(ended_settled(), 2, "the fallback judged the ended launches again");
    // Back on changes and due times: nothing is judged before the next nudge is due.
    let calls = messages.calls();
    elapse(60, &loop_task).await;
    assert_eq!(messages.calls(), calls, "the judge kept judging after the fallback");
}

// A change to one crew member's session reads only that session again, and a message to one
// seat reads only that seat's messages: the launch's other seat is judged from what is held of it.
#[tokio::test(start_paused = true)]
async fn a_seat_change_reads_only_that_seat() {
    let mut workflow = supervised_workflow();
    let mut reviewer = workflow.vessels[0].crew[0].clone();
    reviewer.role = "reviewer".into();
    workflow.vessels[0].crew.push(reviewer);
    let case = supervised_case(workflow, &[]).await;
    case.note(|notes| notes.stalls.clear());
    resume_coder(&case);
    case.home.session(&case.vessel, "reviewer", "reviewer-session", "env");
    let (coder, reviewer) = (case.launch("resumed-coder"), case.launch("reviewer-session"));
    let reviewer_seat = flotilla_resources::crew_role_address("wheelhouse", &case.work, "work", "reviewer");
    let messages = CountedMessages::over(case.home.message_path());
    let (wake, clock) = paused_wake(&case.home, messages.path(), case.delivery.clone()).await;
    for session in ["resumed-coder", "reviewer-session"] {
        observe_agent(&case.home, session, TerminalAttentionState::Working, TerminalAttentionSource::Hook, clock.now());
    }
    let agents = Arc::clone(&case.home.agents);
    let loop_task = run(&wake);
    elapse(2, &loop_task).await;
    let reads = (agents.reads(&coder), agents.reads(&reviewer));
    assert!(reads.0 > 0 && reads.1 > 0, "the seats' sessions were never read: {reads:?}");
    let standings = || messages.standings.lock().expect("standings").clone();
    let read = standings();
    assert!(read.iter().any(|seats| seats.contains(&reviewer_seat)), "the seats' messages were never read: {read:?}");

    observe_agent(&case.home, "resumed-coder", TerminalAttentionState::Idle, TerminalAttentionSource::Hook, clock.now());
    elapse(1, &loop_task).await;
    assert!(agents.reads(&coder) > reads.0, "the changed session was not read again");
    assert_eq!(agents.reads(&reviewer), reads.1, "the unchanged session was read again");
    assert_eq!(standings(), read, "messages none of which changed were read again");

    let reads = (agents.reads(&coder), agents.reads(&reviewer));
    let inbox = flotilla_resources::convoy::engine::role_inbox(&reviewer_seat).expect("the reviewer's inbox");
    let operator = flotilla_engine_messages_testkit::party("project:wheelhouse/role:operator");
    let spec = flotilla_messaging::Intent::new(operator, inbox, flotilla_resources::MessageRelation::Supervisor, "Review the plan.");
    case.home.messages().primitives().admit("note-to-reviewer", &spec).await.expect("message accepted");
    elapse(1, &loop_task).await;
    let after = standings();
    assert_eq!(after.len(), read.len() + 1, "the seat's new message was not read: {after:?}");
    assert_eq!(after.last().expect("a read"), &vec![reviewer_seat], "seats whose messages did not change were read");
    assert_eq!((agents.reads(&coder), agents.reads(&reviewer)), reads, "a message read the sessions again");
}

// A working turn's tool calls, which only this daemon's memory holds, are read when its
// inactivity bound comes due: a turn that kept calling tools is not stalled then, and is once it
// has been silent for the bound since.
#[tokio::test(start_paused = true)]
async fn a_turn_bound_reads_its_session_again_when_due() {
    let case = idle_nudge_scenario().await;
    let messages = CountedMessages::over(case.home.message_path());
    let (wake, clock) = paused_wake(&case.home, messages.path(), case.delivery.clone()).await;
    observe_agent(&case.home, "resumed-coder", TerminalAttentionState::Working, TerminalAttentionSource::Hook, clock.now());
    let loop_task = run(&wake);
    elapse(2, &loop_task).await;
    let half = (TURN_INACTIVITY_BOUND.num_seconds() / 2) as u64;
    elapse(half, &loop_task).await;
    case.home.agents.progress.tool(&case.home.fixture().terminals.record("resumed-coder").name, clock.now());
    let inactive = || async { case.convoy().notes.stalls.iter().any(|stall| stall.evidence.starts_with("turn inactivity bound exceeded")) };
    elapse(half + 5, &loop_task).await;
    assert!(!inactive().await, "a turn that called a tool was judged silent: {:?}", case.convoy().notes.stalls);
    elapse(half + 5, &loop_task).await;
    assert!(inactive().await, "a turn silent for the bound was not judged so: {:?}", case.convoy().notes.stalls);
}

// A supervisor at work on another home is judged from that home's reading while the home is
// heard from. With nothing else changing, its reading is judged again the moment it stops being
// current, and again when the home is heard from once more.
#[tokio::test(start_paused = true)]
async fn another_homes_reading_is_judged_when_it_goes_stale_and_when_its_home_is_heard() {
    let case = project_supervision_case(&[]).await;
    // The governor is another daemon's, its log heard here.
    let remote = EngineHome::open("flotilla", "remote");
    super::stalls_supervision::governor_at(&remote, "governor", true, 1).await;
    flotilla_provisioning_testkit::replicate_home(remote.service(), "remote", case.home.service());
    let governor = remote.fixture().terminals.record("governor-1-governor").name;
    let (wake, clock) = paused_wake(&case.home, case.home.message_path(), case.delivery.clone()).await;
    let agents = Arc::clone(&case.home.agents);
    agents.observe(&governor, flotilla_protocol::AgentActivity::Working, "hook", clock.now());
    let heard_at = clock.now();
    agents.heard("remote", heard_at, Arc::clone(&clock) as Arc<dyn flotilla_resources::Clock>);
    let loop_task = run(&wake);
    elapse(2, &loop_task).await;
    let supervisor_row = wake
        .subscriptions
        .rows()
        .await
        .into_iter()
        .find(|row| matches!(row.maker, LeafMaker::Supervisor { .. }))
        .expect("the stall is supervised by the remote governor")
        .id;
    let reported = || async { wake.subscriptions.inner.stale_attention_reported.lock().await.contains(&supervisor_row) };
    assert!(!reported().await, "a current reading was reported stale");
    let stale_in = flotilla_resources::agent_activity::HOME_HEARD_WITHIN.num_seconds() as u64;
    elapse(stale_in - 4, &loop_task).await;
    assert!(!reported().await, "the reading was reported stale before its home fell silent");
    elapse(4, &loop_task).await;
    assert!(reported().await, "the reading was not judged when its home fell silent");
    agents.heard("remote", clock.now(), Arc::clone(&clock) as Arc<dyn flotilla_resources::Clock>);
    elapse(1, &loop_task).await;
    assert!(!reported().await, "the reading was not judged again when its home was heard from");
}

// A pass reads the sessions of the convoys it judges and of the one supervising them, and no
// other convoy's: what one change costs the judge does not grow with the convoys held.
#[tokio::test(start_paused = true)]
async fn a_pass_reads_only_the_sessions_it_judges_by() {
    let (_, home) = engine_backend().await;
    let mut launches = Vec::new();
    for index in 0..6 {
        let launch = create_convoy(&home, &format!("held-{index}"), single_agent("coder")).await;
        let vessel = home.vessel(&launch, "work", "env");
        home.session(&vessel, "coder", &format!("coder-{index}"), "env");
        launches.push(launch);
    }
    let [judged, supervisor, ..] = launches.as_slice() else { panic!("two convoys") };
    let (wake, clock) = paused_wake(&home, home.message_path(), Arc::default()).await;
    let row = LeafSubscriptionRow {
        id: uuid::Uuid::new_v4(),
        namespace: "flotilla".into(),
        leaves: Vec::new(),
        watcher: LeafWatcher::ReconcilerWake { convoy: judged.clone() },
        maker: LeafMaker::Supervisor { convoy: supervisor.clone(), vessel: "work".into(), role: "coder".into() },
        freshness_demand: None,
        created_at: clock.now(),
        episode_key: Default::default(),
    };
    let convoys = wake.local_convoys().expect("convoys");
    let mut schedule = StallSchedule::default();
    let held = convoys.iter().map(|(name, convoy)| (name, convoy.is_over())).collect();
    schedule.take(&held, clock.now());
    schedule.changed(Some(&HashSet::from([judged.clone()])));
    let pass = schedule.take(&held, clock.now());
    let mut read_by = async || {
        let inputs = wake.read_stall_inputs("flotilla", &convoys, &pass, std::slice::from_ref(&row), &mut schedule).await;
        let sessions = inputs.expect("inputs").sessions;
        sessions.iter().filter_map(|session| session.convoy().map(str::to_owned)).collect::<BTreeSet<_>>()
    };
    assert_eq!(read_by().await, BTreeSet::from([judged.clone(), supervisor.clone()]));
    // #6200: a supervisor whose vessel does not read costs the convoys judged beside it nothing.
    home.convoys().refuse_vessels_of(supervisor);
    assert_eq!(read_by().await, BTreeSet::from([judged.clone()]));
}

// A convoy that reads differently has its crew told of its charter again, though no session did:
// what its workflow briefed them with is the convoy's.
#[tokio::test(start_paused = true)]
async fn a_changed_convoy_tells_its_crew_of_the_charter_again() {
    let (_, home) = engine_backend().await;
    let launch = create_convoy(&home, "told", single_agent("coder")).await;
    let messages = CountedMessages::over(home.message_path());
    let (wake, _clock) = paused_wake(&home, messages.path(), Arc::default()).await;
    let loop_task = run(&wake);
    elapse(2, &loop_task).await;
    let told = || messages.calls().get("charter_notices").copied().unwrap_or_default();
    let before = told();
    home.note(&launch, |notes| notes.branch_subject_scan_error = Some("noted".into()));
    elapse(2, &loop_task).await;
    assert!(told() > before, "told {before} times, and not again");
}
