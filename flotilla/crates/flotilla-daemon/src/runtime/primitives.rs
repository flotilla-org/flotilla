//! The engine path's delivery adapter (#3317): the consumer that takes crew
//! turns from role inboxes.
//!
//! Each pass reads today's role routing through the bindings port
//! (`MessageReceiverSnapshot`), keeps one minimal AgentSession per live crew
//! launch, named by the launch, bound to the inboxes its session holds, and types each session's pending
//! turns through the terminal transport. Once the transport confirms the
//! turn, it writes `Receive { message, transport }` on the session's record
//! and the inbox records the message's `deliver`. The same pass settles and
//! drops open messages on the evidence the gates read.
//!
//! The person consumer (#3938) is bound each pass to every person role's
//! inbox. Nothing is typed for it: a person takes a message by acknowledging
//! or answering it through the CLI, which writes the receipt.
//!
//! Mode rules are declared here, never stored (owner ruling, 2026-10-19):
//! every message is a turn; the backend sends dead letters as Notify.
//!
//! A pass runs on events, never on a timer (#3108): a commit to the engine
//! store of a kind delivery reads, or a home heard from while an expiry
//! waits on it (its watermark gates expiry); a change to an old-store record routing or conditions read; a
//! turn finishing; and one deadline wake at the earliest of a held turn's
//! hold, an open message's deadline or unbound threshold, and an awaiting
//! reply's deadline. A failed pass retries at a backoff, a finite number of
//! times, then waits for the next event. A pass runs only the steps whose
//! inputs its wake changed: the kinds the commits wrote, a home heard from, a
//! held turn's evidence, a settled turn or a passed deadline. The fleet roles,
//! person inboxes and service registration are read again only when the
//! records they come from change.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use super::terminal::{TerminalDeliveryFailure, TerminalDeliveryOutcome, DELIVERY_CONFIRMATION_GRACE};
use chrono::Utc;
use flotilla_address::Address;
use flotilla_engine_messages::{
    crews::{Carriable, CrewSession, Due, Waiting},
    held_roles::{touched, HeldRoles, RoutingChange, RoutingChanges},
    ports::HeldLaunch,
    sweep::{held_turns_superseded, OpenMessages, TurnHolds},
    unconfirmed::{Typed as TypedInto, Unconfirmable},
    view::turn_header,
    MessagePrimitives, Unregistered,
};
use flotilla_inbox::{InboxBackend, Rules};
use flotilla_messaging::TurnHeader;
use flotilla_protocol::EnvironmentId;
use flotilla_resources::{
    agent_activity::Submission,
    attentions::{Attention, Attentions, Fact, Sender, Subject},
    crew_sessions::{self, CrewState},
    lifecycle_reads::{ChangeCursor, TerminalsOnly},
    terminal_records::TerminalRecord,
    DeliveryRefusals,
};
use flotilla_schema::Timestamp;
use flotilla_state_machines::{
    machines::{
        agent_session::{is_outside, AgentSession, EndReason},
        consumer::Receiver,
        message::MessageRef,
    },
    Resource, Transport, WriteError,
};
use tracing::{debug, info, info_span, warn, Instrument};

use super::{
    given_turns::{self, Again, Asked},
    session_logs::{LogEnd, Shipments},
    state::ControllerRuntimeState,
    terminal::{submit, submit_and_confirm, EngineTurn, PendingTerminalDelivery, TerminalControllerRuntime},
    typed_prompt::{self, taken_up, taken_up_so_far, typings, unconfirmable, unfollowed, unrecorded, Standing, TypedPrompt, Typings},
};

/// The wait before retrying a failed pass, or reopening a failed watch.
const RETRY: flotilla_resources::RetryBackoff =
    flotilla_resources::RetryBackoff { initial: Duration::from_secs(1), maximum: Duration::from_secs(60) };
/// Consecutive failures retried at [`RETRY`]; past it, the next event retries a pass, and a watch
/// stays closed.
const RETRY_LIMIT: u32 = 10;
/// The wait before a session whose turn was refused untyped, or failed, is offered a turn again:
/// a refusal says only that the session cannot take one now, so its retries back off rather than
/// spin (#4869). A turn that goes through resets it.
const REFUSED: flotilla_resources::RetryBackoff =
    flotilla_resources::RetryBackoff { initial: Duration::from_secs(1), maximum: Duration::from_secs(30) };

/// The mode rules the delivery adapter passes: none, so every message is a
/// turn; dead letters are Notify by the backend's own rule.
pub(crate) fn delivery_rules() -> Rules {
    Rules::default()
}

/// One live crew session and the inboxes it holds.
struct Holder {
    launch: HeldLaunch,
    /// The convoy it is crew of.
    convoy: String,
    consumer: Receiver,
    inboxes: BTreeSet<Address>,
}

/// A session whose last turns were refused untyped, or failed: how many in a row, and until when
/// no turn is started there; `None` once that time has passed, and its retry is due.
struct Deferral {
    attempts: u32,
    until: Option<tokio::time::Instant>,
    /// The launch whose observation shows the refusals (#4795), once one was refused untyped.
    refused: Option<String>,
    /// The convoy role a person was told refuses its turns (#5167), once one was.
    told: Option<Subject>,
}

/// An ended launch whose transcript has yet to be read to its end.
struct Unsettled {
    /// The environment that has to be taken back first; none where only the look failed.
    environment: Option<String>,
    /// Whether to look again: its environment was taken back since the last look, or may be gone.
    look: bool,
}

/// What collecting finished turns found.
#[derive(Clone, Copy, Default)]
struct Collected {
    /// A turn was confirmed or held: its receipts, holds or messages changed.
    settled: bool,
    /// A finished turn's session holds nothing now: it may wait on that turn to end.
    unheld: bool,
}

/// A turn being typed, or typed and held: the messages it carries, for the receipts, and its
/// submission, for the evidence that confirms it.
struct InFlight {
    consumer: Receiver,
    members: Vec<MessageRef>,
    submission: Submission,
    /// Confirmed, but a receipt was refused: the next pass retries only the receipts.
    confirmed: bool,
    /// Seen typed, but behind a turn under way or into a launch being torn down: held with no
    /// bound, and never retyped there, until the agent takes it up or the launch ends.
    waiting: bool,
    /// Whether the pool failed its write, so that it may not have been typed.
    unanswered: bool,
    /// What the harness's transcript says of it, for one that records its prompts there: then
    /// nothing else is evidence of it.
    prompt: Option<Arc<TypedPrompt>>,
    /// The same, for a harness whose transcript has only the prompts taken up: evidence beside its
    /// hooks, which say what waits.
    shown: Option<Arc<TypedPrompt>>,
    /// Whether its harness has prompt hooks, which tell what its agent takes up.
    hooked: bool,
    /// Whether the pool had accepted it already and it is `hooked`: what was heard of the agent then is
    /// lost, so only its own prompt, in `shown` or a hook, is evidence of it.
    before: bool,
    /// Whether its feeder's thread showed the run it was given as, for a feeder: then nothing else
    /// is evidence of it.
    taken: Option<Arc<AtomicBool>>,
}

pub(super) struct MessageDelivery {
    pub(super) state: Arc<ControllerRuntimeState>,
    pub(super) primitives: Arc<MessagePrimitives>,
    pub(super) namespace: String,
    health: super::health::RuntimeHealth,
    /// This home's role holders, kept as the records routing reads change.
    routing: HeldRoles,
    /// Each live crew session's holding with its registered consumer, by session name.
    holders: BTreeMap<String, Holder>,
    /// The holders of each inbox, by session name.
    inbox_holders: BTreeMap<Address, BTreeSet<String>>,
    /// The live crew sessions whose AgentSession this build cannot read, each with its would-be
    /// consumer and the inboxes it holds, by session name: they stay bound, so its messages wait, and
    /// it is registered once that record changes and reads.
    unreadable: BTreeMap<String, (Receiver, BTreeSet<Address>)>,
    /// The engine's cursors over the records role routing reads; opened at the first pass.
    /// Held in a lock only so the delivery loop is `Sync`: only the loop takes it.
    followers: std::sync::Mutex<Option<RoutingFollowers>>,
    /// The person and service consumers' bindings the last rebind wanted.
    consumers: BTreeSet<(Address, Receiver)>,
    /// Whether the next pass rebinds though nothing it follows changed: a bind waited on an
    /// earlier delivery, or a session no longer holding waits on its turn to end.
    rebind_due: bool,
    bound: BTreeSet<(Address, Receiver)>,
    /// The ended launches here that may have taken up what an earlier daemon typed: their sessions end
    /// once that is known.
    unsettled: BTreeMap<String, Unsettled>,
    /// How many AgentSession records this home had created when the last rebind read the Live
    /// ones: a record created since, by a hook or a screen read, is looked at by the next rebind.
    sessions_seen: Option<u64>,
    inflight: BTreeMap<String, InFlight>,
    /// The sessions whose due messages wait for their launch to take input, each until when.
    starting: BTreeMap<String, tokio::time::Instant>,
    /// The sessions with a message due whose agents wait at a permission prompt (#6005).
    prompted: BTreeSet<String>,
    /// By launch, the messages typed there whose hold ran out: judged lost, and due once more.
    lost: BTreeMap<String, BTreeSet<String>>,
    /// By feeder launch, what is known of the turns its thread may have been given.
    asked: BTreeMap<String, Asked>,
    /// The launches a person is told hold a turn with no end, by the convoy role each has.
    stuck: BTreeMap<String, Subject>,
    /// The convoy roles whose terminals took a turn since the last pass told people of them.
    taking: BTreeSet<Subject>,
    /// The sessions, by delivery key, whose turns were refused untyped or failed, backing off.
    deferred: BTreeMap<String, Deferral>,
    /// The convoy roles a person has been told refuse their turns, an earlier run of this daemon's
    /// among them; none until the open attentions are first read.
    refusing: Option<BTreeSet<Subject>>,
    /// Messages typed without confirmation, held so a pass never retypes them
    /// before the delivery hold runs out.
    held: TurnHolds,
    /// The launches whose transcripts hold no turn an earlier daemon typed of the messages still due.
    untyped: BTreeSet<String>,
    /// When it started: a message older than that may have been typed by an earlier daemon.
    started_at: chrono::DateTime<Utc>,
    /// The turns those messages were typed in, until the agent's record confirms one (#3108).
    held_turns: Vec<InFlight>,
    /// What its passes wrote, receipts and delivers among them: a turn starts on reads at least
    /// that far.
    written: flotilla_schema::reads::Written,
    /// Whether any turn is held: only then does a tool call, prompt submit or hook wake a pass.
    holding: Arc<std::sync::atomic::AtomicBool>,
    /// The launches whose observation shows a held turn.
    showing_held: BTreeSet<String>,
    /// This home's open messages, followed incrementally from the log.
    open: OpenMessages,
    /// Wakes a pass: every event source notifies it.
    wake: Arc<tokio::sync::Notify>,
    /// The homes the last sweep's expiries wait to hear from: only hearing from one wakes a pass.
    awaiting_heard: Arc<std::sync::Mutex<BTreeSet<String>>>,
    /// What woke delivery since the last pass took it.
    causes: Arc<std::sync::Mutex<Causes>>,
    /// The kinds each step reads, by step.
    kinds: DeliveryKinds,
    /// The store and the crew's progress hold these weakly: they live as long as delivery.
    _listeners: Listeners,
    /// What the views took of the kinds delivery reads, since the last pass took it.
    taken: flotilla_engine_store::views::Subscription,
    /// The fleet roles as the FleetDesignation last read; none while delivery waits for it.
    roles: Option<flotilla_engine_messages::roles::FleetRoles>,
    /// Whether delivery waited for the fleet roles: once they are read, every step runs.
    waited: bool,
    /// The person and service consumers' bindings, as the fleet roles and Projects last read.
    wanted: Option<BTreeSet<(Address, Receiver)>>,
    /// The crews' session logs being closed: a session ends once its log has.
    pub(super) logs: Arc<Shipments>,
    /// Wakes a pass as a log's close ends.
    logs_ended: tokio::sync::watch::Receiver<()>,
    /// When the last sweep found an open message's deadline or unbound threshold next passes.
    sweep_due: Option<Timestamp>,
    /// When the next awaiting reply's deadline passes, as last read.
    awaiting_due: Option<Timestamp>,
    /// The earliest deadline the last pass found: once it passes, what waits on time runs.
    deadline: Option<tokio::time::Instant>,
}

/// What woke delivery: a pass runs only the steps whose inputs these name.
#[derive(Debug)]
struct Causes {
    /// Every step runs: the first pass, a pass after a failed one, or a store rescan.
    all: bool,
    /// The kinds the commits since the last pass wrote.
    kinds: BTreeSet<flotilla_schema::KindCode>,
    /// A home an expiry waits on was heard from.
    heard: bool,
    /// A held turn's agent showed it took a turn up.
    evidence: bool,
    /// The notes on a convoy an open message has a condition on changed.
    noted: bool,
    /// A crew session at another home changed, or a home was linked or unlinked: what waited for
    /// such a session's end may be due here.
    elsewhere: bool,
}

/// Resolves once the notes change on a convoy that one of the `open` messages has a condition on.
async fn noted(notes: &mut Option<tokio::sync::broadcast::Receiver<String>>, open: &OpenMessages) {
    use tokio::sync::broadcast::error::RecvError;
    while let Some(changes) = notes {
        match changes.recv().await {
            Ok(launch) if open.conditional_on(&launch) => return,
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => return,
            Err(RecvError::Closed) => *notes = None,
        }
    }
    std::future::pending().await
}

/// Resolves once the agent answers of an environment in `waiting`; its reference, or none where some
/// answers were missed.
async fn answered(answering: &mut tokio::sync::broadcast::Receiver<EnvironmentId>, waiting: &BTreeSet<String>) -> Option<EnvironmentId> {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match answering.recv().await {
            Ok(environment) if waiting.contains(environment.as_str()) => return Some(environment),
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => return None,
            Err(RecvError::Closed) => std::future::pending().await,
        }
    }
}

impl Default for Causes {
    fn default() -> Self {
        Self { all: true, kinds: BTreeSet::new(), heard: false, evidence: false, noted: false, elsewhere: false }
    }
}

/// The listeners delivery is woken through.
struct Listeners {
    _commit: Arc<flotilla_engine_store::stream::CommitListener>,
    _heard: Arc<flotilla_engine_store::stream::HeardListener>,
    _evidence: Arc<flotilla_resources::agent_activity::ProgressListener>,
}

/// A graceful stop's request to message delivery, and delivery's answer once it has settled its
/// turns (d8): the runtime asks before it aborts its tasks.
#[derive(Debug)]
pub(crate) struct DeliveryStop {
    requested: tokio::sync::watch::Sender<bool>,
    settled: tokio::sync::watch::Sender<bool>,
    running: std::sync::atomic::AtomicBool,
}

impl Default for DeliveryStop {
    fn default() -> Self {
        Self {
            requested: tokio::sync::watch::Sender::new(false),
            settled: tokio::sync::watch::Sender::new(false),
            running: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl DeliveryStop {
    /// Asks delivery to settle its turns and waits at most `within` for its answer: at once when
    /// no delivery runs. Whether it answered.
    pub(crate) async fn settle(&self, within: Duration) -> bool {
        self.requested.send_replace(true);
        if !self.running.load(std::sync::atomic::Ordering::SeqCst) {
            return true;
        }
        let mut settled = self.settled.subscribe();
        let answered = tokio::time::timeout(within, async { settled.wait_for(|settled| *settled).await.is_ok() }).await;
        answered.unwrap_or(false)
    }
}

impl InFlight {
    fn names(&self) -> impl Iterator<Item = String> + '_ {
        self.members.iter().map(|message| message.name.to_string())
    }

    fn carries(&self, name: &str) -> bool {
        self.members.iter().any(|message| *message.name == *name)
    }
}

impl MessageDelivery {
    pub(super) fn new(
        state: Arc<ControllerRuntimeState>,
        primitives: Arc<MessagePrimitives>,
        namespace: String,
        health: super::health::RuntimeHealth,
    ) -> Self {
        let wake = Arc::new(tokio::sync::Notify::new());
        let routing = HeldRoles::new(&namespace, RoutingChanges::new(Arc::clone(&wake)));
        let causes = Arc::new(std::sync::Mutex::new(Causes::default()));
        let awaiting_heard: Arc<std::sync::Mutex<BTreeSet<String>>> = Arc::default();
        let holding: Arc<std::sync::atomic::AtomicBool> = Arc::default();
        let kinds = DeliveryKinds::of(state.daemon.lifecycle_reads().as_ref());
        // Woken as the views take what delivery reads, so a pass reads what woke it.
        let taken = state.daemon.views().subscribe(kinds.read());
        // A home heard from with a write wakes a pass only while an expiry waits on it.
        let commit: Arc<flotilla_engine_store::stream::CommitListener> = {
            let (wake, causes, awaiting) = (Arc::clone(&wake), Arc::clone(&causes), Arc::clone(&awaiting_heard));
            Arc::new(move |committed: &flotilla_engine_store::stream::Committed<'_>| {
                if committed.heard.iter().any(|home| awaited(&awaiting, home)) {
                    causes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).heard = true;
                    wake.notify_one();
                }
            })
        };
        // A home heard from without a write wakes a pass only while an expiry waits on it.
        let heard: Arc<flotilla_engine_store::stream::HeardListener> = {
            let (wake, causes, awaiting) = (Arc::clone(&wake), Arc::clone(&causes), Arc::clone(&awaiting_heard));
            Arc::new(move |home: &str| {
                if awaited(&awaiting, home) {
                    causes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).heard = true;
                    wake.notify_one();
                }
            })
        };
        primitives.service().on_commit(Arc::downgrade(&commit));
        primitives.service().on_heard(Arc::downgrade(&heard));
        // A held turn is confirmed by a tool call, prompt submit or hook, or by its feeder's thread, which
        // only this daemon's memory holds: they wake a pass while a turn is held.
        let evidence: Arc<flotilla_resources::agent_activity::ProgressListener> = {
            let (wake, causes, holding) = (Arc::clone(&wake), Arc::clone(&causes), Arc::clone(&holding));
            Arc::new(move |_: &str| {
                if holding.load(std::sync::atomic::Ordering::SeqCst) {
                    causes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).evidence = true;
                    wake.notify_one();
                }
            })
        };
        state.daemon.crew_progress().on_turn_evidence(Arc::downgrade(&evidence));
        state.feeder_runs.on_taken(Arc::downgrade(&evidence));
        let logs = Arc::clone(state.session_logs.get_or_init(Arc::default));
        // As a message records when it was admitted.
        let started_at = to_the_millisecond(state.daemon.clock().now());
        Self {
            state,
            primitives,
            namespace,
            health,
            routing,
            holders: BTreeMap::new(),
            inbox_holders: BTreeMap::new(),
            unreadable: BTreeMap::new(),
            followers: std::sync::Mutex::new(None),
            consumers: BTreeSet::new(),
            rebind_due: true,
            bound: BTreeSet::new(),
            unsettled: BTreeMap::new(),
            sessions_seen: None,
            inflight: BTreeMap::new(),
            starting: BTreeMap::new(),
            prompted: BTreeSet::new(),
            lost: BTreeMap::new(),
            asked: BTreeMap::new(),
            stuck: BTreeMap::new(),
            taking: BTreeSet::new(),
            deferred: BTreeMap::new(),
            refusing: None,
            held: TurnHolds::default(),
            untyped: BTreeSet::new(),
            started_at,
            held_turns: Vec::new(),
            written: flotilla_schema::reads::Written::new(),
            holding,
            showing_held: BTreeSet::new(),
            open: OpenMessages::default(),
            wake,
            awaiting_heard,
            causes,
            kinds,
            _listeners: Listeners { _commit: commit, _heard: heard, _evidence: evidence },
            taken,
            roles: None,
            waited: false,
            wanted: None,
            logs_ended: logs.ended(),
            logs,
            sweep_due: None,
            awaiting_due: None,
            deadline: None,
        }
    }

    /// Runs a pass at once, then at each event and at the next deadline. Each pass is counted in
    /// `metrics`, as a controller's reconcile is, for load drivers (#3206).
    pub(super) async fn run(mut self, metrics: Arc<flotilla_store::load_metrics::ControllerLoadMetrics>) {
        let wake = Arc::clone(&self.wake);
        let stops = Arc::clone(&self.state.delivery_stop);
        stops.running.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut stop = stops.requested.subscribe();
        let mut failures = 0_u32;
        // A convoy's phases also follow notes held only in memory, which no commit tells of.
        let reads = self.state.daemon.lifecycle_reads();
        let mut notes = reads.convoys().ok().map(|convoys| convoys.memory().subscribe());
        let mut answering = self.state.agents_answering.subscribe();
        let mut taken_up = self.state.environments_taken_up.subscribe();
        let mut linked = self.state.daemon.linked_homes();
        loop {
            metrics.wakes.increment();
            metrics.woke("pass");
            metrics.queue_peak.observe(1);
            let started = tokio::time::Instant::now();
            let result = {
                let _busy = metrics.busy();
                self.pass().instrument(info_span!("message_delivery.pass")).await
            };
            // Failed passes too, as the object controllers' histogram counts them.
            metrics.reconcile.record(started.elapsed());
            let next = match result {
                Ok(next) => {
                    failures = 0;
                    next
                }
                Err(error) => {
                    metrics.failures.increment();
                    failures = failures.saturating_add(1);
                    warn!(namespace = %self.namespace, %error, failures, "engine message delivery pass failed");
                    (failures <= RETRY_LIMIT).then(|| RETRY.delay(failures))
                }
            };
            let waiting = self.awaited_environments();
            // A stop is taken before any other wake: no pass starts a turn after it.
            tokio::select! {
                biased;
                Ok(()) = async { stop.wait_for(|requested| *requested).await.map(|_| ()) } => {
                    self.settle_turns().await;
                    stops.settled.send_replace(true);
                    return;
                }
                () = wake.notified() => {}
                () = self.taken.woken() => {}
                Ok(()) = self.logs_ended.changed() => {}
                () = noted(&mut notes, &self.open) => {
                    self.causes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).noted = true;
                }
                Ok(()) = linked.changed() => {
                    self.causes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).elsewhere = true;
                }
                environment = answered(&mut answering, &waiting) => self.retry_now(environment.as_ref()),
                // A turn kept for a vessel not taken up again is given as it is (#5559).
                environment = answered(&mut taken_up, &waiting) => self.retry_now(environment.as_ref()),
                () = async {
                    match next {
                        Some(wait) => tokio::time::sleep(wait).await,
                        None => std::future::pending().await,
                    }
                } => { metrics.requeues.increment(); }
            }
        }
    }

    /// Reports to the holder view what each change role routing reads touched since the last
    /// pass, read from the engine's cursors over those records, opened at the first pass. A kind
    /// with no cursor, or a pass that fails, routes every session.
    async fn follow_routing(&mut self) {
        let reads = self.state.daemon.lifecycle_reads();
        let changes = Arc::clone(self.routing.changes());
        let held = self.followers.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        let followers = match held {
            Some(followers) => followers,
            None => {
                let followers = RoutingFollowers::open(reads.as_ref());
                if !followers.complete() {
                    changes.stopped();
                }
                followers
            }
        };
        let read = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            let mut followers = followers;
            let touched: Result<Vec<_>, String> =
                followers.pass().and_then(|passed| passed.iter().map(|change| touched(reads.as_ref(), change)).collect());
            (followers, touched)
        }))
        .instrument(info_span!("message_delivery.follow_routing"))
        .await;
        match read {
            Ok((followers, touched)) => {
                *self.followers.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(followers);
                match touched {
                    Ok(touched) => touched.into_iter().for_each(|touched| changes.touched(touched)),
                    Err(error) => {
                        debug!(%error, "role routing's changes could not be read; every session is routed again");
                        changes.reopened();
                    }
                }
            }
            Err(error) => {
                warn!(%error, "role routing's followers were lost; they open again at the next pass");
                changes.reopened();
            }
        }
    }

    /// One pass, of the steps whose inputs changed since the last; how long until the next
    /// deadline it found, if any.
    pub(super) async fn pass(&mut self) -> Result<Option<Duration>, String> {
        let mut causes = std::mem::replace(
            &mut *self.causes.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
            Causes { all: false, ..Causes::default() },
        );
        let woke = self.taken.take();
        causes.all |= !woke.rescanned.is_empty();
        causes.kinds.extend(woke.changed.keys().map(|identity| identity.kind));
        let elsewhere = |identity: &flotilla_schema::Identity| {
            identity.kind == <Resource<AgentSession> as flotilla_schema::Kind>::CODE && identity.home != self.primitives.home()
        };
        causes.elsewhere |= woke.changed.keys().any(elsewhere);
        for (name, (consumer, _)) in &self.unreadable {
            let session = flotilla_schema::Identity {
                home: consumer.host.to_string(),
                kind: <Resource<AgentSession> as flotilla_schema::Kind>::CODE,
                name: consumer.id.to_string(),
            };
            if woke.changed.contains_key(&session) || woke.rescanned.contains(&session.home) {
                self.routing.retry(name);
            }
        }
        let timed = self.deadline.is_some_and(|deadline| deadline <= tokio::time::Instant::now());
        let written = self.written.clone();
        let result = written.collecting(self.pass_for(causes, timed)).await;
        match &result {
            Ok(next) => self.deadline = next.map(|wait| tokio::time::Instant::now() + wait),
            Err(_) => self.causes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).all = true,
        }
        // A deferred session's retry wakes a pass of its own, which starts turns and nothing else
        // that waits on time. While delivery waits on the roles a pass starts no turn, so a retry
        // wakes none: it comes due at the pass the roles' return wakes (#4875 review).
        let retry = self.roles.as_ref().and(self.deferred.values().filter_map(|deferral| deferral.until).min());
        result.map(|next| {
            let retry = retry.map(|at| at.saturating_duration_since(tokio::time::Instant::now()));
            [next, retry].into_iter().flatten().min()
        })
    }

    /// The environments the deferred sessions run in, and those the unsettled launches ran in.
    fn awaited_environments(&self) -> BTreeSet<String> {
        let deferred = self.holders.values().filter(|holder| self.deferred.contains_key(holder.launch.delivery_key()));
        let unsettled = self.unsettled.values().filter_map(|launch| launch.environment.as_deref());
        deferred.map(|holder| holder.launch.environment()).chain(unsettled).map(str::to_owned).collect()
    }

    /// Ends the wait of each deferred session in `environment`, or of every one where it names none,
    /// and has the launches that ran there looked at again.
    fn retry_now(&mut self, environment: Option<&EnvironmentId>) {
        self.look_again(environment);
        let now = tokio::time::Instant::now();
        for holder in self.holders.values() {
            if environment.is_none_or(|environment| environment.as_str() == holder.launch.environment()) {
                if let Some(deferral) = self.deferred.get_mut(holder.launch.delivery_key()) {
                    deferral.until = Some(now);
                }
            }
        }
    }

    /// Has the next pass look again at the unsettled launches that ran in `environment`, or at every
    /// one where it names none.
    fn look_again(&mut self, environment: Option<&EnvironmentId>) {
        for launch in self.unsettled.values_mut() {
            if environment.is_none_or(|environment| launch.environment.as_deref() == Some(environment.as_str())) {
                launch.look = true;
                self.rebind_due = true;
            }
        }
    }

    /// Marks each deferred session whose wait has passed as due its retry: whether any is.
    fn retries_due(&mut self) -> bool {
        let now = tokio::time::Instant::now();
        let mut due = false;
        for deferral in self.deferred.values_mut() {
            if deferral.until.is_some_and(|until| until <= now) {
                deferral.until = None;
                due = true;
            }
        }
        due
    }

    /// Defers session `key`'s next turn: its turn was refused untyped, or failed.
    fn defer(&mut self, key: &str, why: &str) {
        let deferral = self.deferred.entry(key.to_owned()).or_insert(Deferral { attempts: 0, until: None, refused: None, told: None });
        deferral.attempts = deferral.attempts.saturating_add(1);
        let wait = REFUSED.delay(deferral.attempts);
        deferral.until = Some(tokio::time::Instant::now() + wait);
        debug!(session = %key, attempts = deferral.attempts, ?wait, %why, "a session's turn was not typed; it is offered again after a wait");
    }

    /// Session `key`'s turn was refused, nothing of it given (#4795): deferred as any refusal is, and
    /// shown on launch `launch`, so explain, the resume's answer and the crew's attention say
    /// why its messages wait. A row of refusals long enough to need a person is logged once, and told
    /// to one (#5167).
    async fn refuse(&mut self, key: &str, launch: &str, why: &str) {
        self.defer(key, why);
        if let Some(deferral) = self.deferred.get_mut(key) {
            deferral.refused = Some(launch.to_owned());
        }
        let reads = self.state.daemon.lifecycle_reads();
        let deliveries = match reads.deliveries() {
            Ok(deliveries) => deliveries,
            Err(error) => {
                debug!(%error, "a refused turn cannot be shown without the crew sessions");
                return;
            }
        };
        let now = self.state.daemon.clock().now();
        let mut refusals = None;
        deliveries.update(launch, |delivery| {
            let next = DeliveryRefusals::after(delivery.refusals.as_ref(), now, why);
            refusals = Some(next.clone());
            delivery.refusals = Some(next);
        });
        let Some(refusals) = refusals.filter(DeliveryRefusals::need_attention) else { return };
        if refusals.attempts == DeliveryRefusals::ATTENTION_AFTER {
            warn!(
                session = %key, %launch, attempts = refusals.attempts, since = %refusals.since, reason = %refusals.reason,
                "every turn offered this session is refused; its crew needs a person"
            );
        }
        if let Err(error) = self.tell_refusals(key, &refusals).await {
            warn!(session = %key, %error, "a person could not be told that a session refuses its turns; the next refusal tries again");
        }
    }

    /// Tells a person, once for a row of refusals, that session `key`'s crew cannot be reached and why.
    async fn tell_refusals(&mut self, key: &str, refusals: &DeliveryRefusals) -> Result<(), String> {
        let terminal = self.holding(key).and_then(|holder| holder.launch.typed_into());
        let told = self.tell(key, refusals.describe(terminal), refusals.since).await?;
        if let Some(deferral) = self.deferred.get_mut(key) {
            deferral.told = told;
        }
        Ok(())
    }

    /// Tells a person `why` session `key`'s crew has not taken a turn `since`, unless one is told of
    /// that crew already: the seat told of.
    async fn tell(&mut self, key: &str, why: String, since: chrono::DateTime<Utc>) -> Result<Option<Subject>, String> {
        let Some((session, seat)) = self.seat(key) else { return Ok(None) };
        if !self.refusing().await?.contains(&seat) {
            let Subject::ConvoyRole { convoy, role } = seat.clone() else { return Ok(None) };
            let fact = Fact::DeliveryHeld { session, convoy, role };
            self.primitives.raise(&self.namespace, &Attention::new(fact, why, since)).await?;
            self.refusing.get_or_insert_default().insert(seat.clone());
        }
        Ok(Some(seat))
    }

    /// The crew at `seat` took a turn, or its session is gone: what a person was told no longer holds,
    /// unless a turn typed there is held with no end.
    async fn untell_refusals(&mut self, seat: Subject) {
        if self.stuck.values().any(|stuck| *stuck == seat) {
            return;
        }
        let cleared = match self.refusing().await {
            Ok(refusing) if !refusing.contains(&seat) => return,
            Ok(_) => self.primitives.clear(&self.namespace, Sender::TurnRules, &seat).await,
            Err(error) => Err(error),
        };
        match cleared {
            Ok(()) => {
                self.refusing.get_or_insert_default().remove(&seat);
            }
            Err(error) => warn!(?seat, %error, "the attention of a crew that takes turns again could not be cleared"),
        }
    }

    /// The seats a person has been told refuse their turns, read once from the open attentions.
    async fn refusing(&mut self) -> Result<&BTreeSet<Subject>, String> {
        if self.refusing.is_none() {
            let open = self.primitives.open(&self.namespace, Some(Sender::TurnRules), None).await?;
            self.refusing = Some(open.into_iter().map(|open| open.subject).collect());
        }
        Ok(self.refusing.get_or_insert_default())
    }

    /// The holder given its turns under delivery key `key`.
    fn holding(&self, key: &str) -> Option<&Holder> {
        self.holders.values().find(|holder| holder.launch.delivery_key() == key)
    }

    /// The crew session given its turns under delivery key `key`, and the convoy role it holds.
    fn seat(&self, key: &str) -> Option<(String, Subject)> {
        let holder = self.holding(key)?;
        let seat = Subject::ConvoyRole { convoy: holder.convoy.clone(), role: holder.launch.role().to_owned() };
        Some((holder.launch.session().to_owned(), seat))
    }

    /// Launch `launch` took a turn, or no longer holds one to take: its refusals are no longer shown.
    fn clear_refusals(&self, launch: &str) {
        if let Ok(deliveries) = self.state.daemon.lifecycle_reads().deliveries() {
            deliveries.withdraw(launch, |delivery| delivery.refusals = None);
        }
    }

    /// The steps `causes` and a passed deadline (`timed`) give work to.
    async fn pass_for(&mut self, mut causes: Causes, timed: bool) -> Result<Option<Duration>, String> {
        if causes.all || !causes.kinds.is_disjoint(&self.kinds.roles) {
            let roles = self.primitives.roles_or_wait(&self.namespace).instrument(info_span!("message_delivery.delivery_wait")).await?;
            self.health.report_delivery_wait(roles.as_ref().err().cloned());
            self.roles = roles.ok();
        }
        let Some(roles) = self.roles.clone() else {
            self.waited = true;
            return Ok(None);
        };
        causes.all |= std::mem::take(&mut self.waited);
        let all = causes.all;
        let touched = |kinds: &BTreeSet<flotilla_schema::KindCode>| all || !causes.kinds.is_disjoint(kinds);
        let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
        // Receipts first: a turn confirmed before its session's teardown records
        // its receipt before rebind unbinds and ends that session (#3894).
        let Collected { settled: collected, unheld } =
            self.collect_turns(false).instrument(info_span!("message_delivery.collect_turns")).await;
        let retry = self.retries_due();
        if !self.held_turns.is_empty()
            && (all || timed || collected || causes.evidence || touched(&self.kinds.agents) || touched(&self.kinds.sessions))
        {
            self.confirm_held_turns().instrument(info_span!("message_delivery.confirm_held_turns")).await;
        }
        // A message admitted to an inbox whose holder is known has its turn started now, before
        // routing reads what changed: only a holder new since the last pass waits on routing.
        let admitted = touched(&self.kinds.open);
        if admitted {
            self.open.refresh_off_thread(&self.primitives).instrument(info_span!("message_delivery.follow_open")).await?;
        }
        if all || causes.elsewhere {
            self.close_typed_elsewhere().instrument(info_span!("message_delivery.close_typed_elsewhere")).await?;
        }
        // A turn is due on an admission, a settled turn, a hold that ran out, a deferred session's
        // retry, or the end of the crew's session at another home.
        // Or on what shows that a launch it waits for takes input.
        // The answer to a permission prompt moves its agent's session on.
        let heard = !(self.starting.is_empty() && self.prompted.is_empty()) && (causes.evidence || touched(&self.kinds.agents));
        let due = admitted || collected || timed || retry || causes.elsewhere || heard;
        if due {
            self.start_turns().await;
        }
        if touched(&self.kinds.routing) {
            self.follow_routing().await;
        }
        let changed = self.holders(now, &roles).instrument(info_span!("message_delivery.holders")).await?;
        if self.wanted.is_none() || touched(&self.kinds.roles) || touched(&self.kinds.people) {
            let person = self.primitives.register_person(None, now).instrument(info_span!("message_delivery.register_person")).await?;
            let mut consumers: BTreeSet<_> = self
                .primitives
                .person_inboxes(&self.namespace)
                .instrument(info_span!("message_delivery.person_inboxes"))
                .await?
                .into_iter()
                .map(|inbox| (inbox, person.clone()))
                .collect();
            consumers.insert(self.inspector().instrument(info_span!("message_delivery.inspector")).await?);
            self.wanted = Some(consumers);
        }
        let consumers = self.wanted.clone().unwrap_or_default();
        // Rebinding follows what changed: a holding, the person's or service's inboxes, a turn
        // settled (its session may wait on it to end), a session record created since the last
        // rebind (its terminal may already have ended), or a bind or end left for a later pass.
        let created = Some(self.primitives.sessions().created());
        if touched(&self.kinds.environments) {
            self.look_again(None);
        }
        let rebinding = changed || collected || unheld || self.rebind_due || consumers != self.consumers || created != self.sessions_seen;
        let mut freed = false;
        if rebinding {
            let span = info_span!("message_delivery.rebind", holders = self.holders.len());
            freed = self.rebind(consumers, now).instrument(span).await?;
        }
        // The pending messages here, as of now: the holders routing found since, or whose turn
        // settled, have a turn to start.
        if admitted {
            self.open.refresh_off_thread(&self.primitives).instrument(info_span!("message_delivery.follow_open")).await?;
        }
        if due || changed || freed {
            self.start_turns().await;
        }
        if self.open.open().next().is_none() {
            self.sweep_due = None;
            self.awaiting_heard.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        } else if all
            || timed
            || collected
            || rebinding
            || causes.heard
            || causes.noted
            || admitted
            || touched(&self.kinds.receipts)
            || touched(&self.kinds.conditions)
        {
            let report =
                self.primitives.sweep(&self.namespace, now, &mut self.open).instrument(info_span!("message_delivery.sweep")).await?;
            self.awaiting_heard.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone_from(&report.awaiting_heard);
            if report.acted() {
                debug!(namespace = %self.namespace, ?report, "engine message sweep");
            }
            self.sweep_due = report.next_due;
        }
        // The senders' records past their deadlines with no reply present (#3587 layer 7).
        if all || timed || touched(&self.kinds.awaiting) {
            let awaiting = Arc::clone(self.primitives.awaiting());
            let (expired, awaiting_next) = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
                let expired = awaiting.expire_due(now)?;
                Ok::<_, String>((expired, awaiting.next_deadline_after(now)?))
            }))
            .instrument(info_span!("message_delivery.expire_due"))
            .await
            .map_err(|error| error.to_string())??;
            if !expired.is_empty() {
                debug!(namespace = %self.namespace, ?expired, "awaiting-reply records expired");
            }
            self.awaiting_due = awaiting_next;
        }
        if !self.held_turns.is_empty() || !self.showing_held.is_empty() {
            self.show_held_turns();
        }
        self.tell_held_open().await;
        let until = |at: Timestamp| Duration::from_micros(u64::try_from(at.since(now)).unwrap_or(0));
        let held = self.held.next_expiry().map(|at| at.saturating_duration_since(tokio::time::Instant::now()));
        let starting = self.starting.values().min().map(|at| at.saturating_duration_since(tokio::time::Instant::now()));
        Ok([self.sweep_due.map(until), self.awaiting_due.map(until), held, starting].into_iter().flatten().min())
    }

    /// This host's checkout inspector (#3108), registered as a service, and its inbox:
    /// gates at any home ask it for an inspection there, and a request that finds the inbox unbound
    /// is dropped as undeliverable, which the gate takes as a failed inspection.
    async fn inspector(&self) -> Result<(Address, Receiver), String> {
        let inbox = flotilla_engine_messages::roles::checkout_inspector(self.primitives.home())?;
        let consumer = self
            .primitives
            .register_service(
                flotilla_engine_messages::roles::CHECKOUT_INSPECTOR,
                Timestamp::from_datetime(&flotilla_resources::clock::now()),
            )
            .await?;
        Ok((inbox, consumer))
    }

    /// Today's role routing, through the bindings port, names which live crew session holds each
    /// role, and so which inboxes its record is bound to. Only the sessions a change touched are
    /// routed again (`HeldRoles`), and only those whose holding changed are registered again:
    /// whether any did.
    async fn holders(&mut self, now: Timestamp, roles: &flotilla_engine_messages::roles::FleetRoles) -> Result<bool, String> {
        let refreshed =
            self.routing.refresh(self.primitives.bindings().as_ref(), roles).instrument(info_span!("message_delivery.bindings")).await?;
        let changed: Vec<_> = refreshed.changed.into_iter().collect();
        for (index, name) in changed.iter().enumerate() {
            self.unreadable.remove(name);
            if let Some(gone) = self.holders.remove(name) {
                for inbox in &gone.inboxes {
                    if let Some(names) = self.inbox_holders.get_mut(inbox) {
                        names.remove(name);
                        if names.is_empty() {
                            self.inbox_holders.remove(inbox);
                        }
                    }
                }
            }
            let Some(holder) = self.routing.holders().get(name) else { continue };
            // One AgentSession per agent's launch, the one it declares (#3108, #4438).
            let consumer =
                match self.primitives.register_held(&holder.launch, now).instrument(info_span!("message_delivery.register")).await {
                    Ok(consumer) => consumer,
                    Err(Unregistered::NoAgentSession) => {
                        debug!(session = %holder.launch.session(), "a live session's launch declares no agent session");
                        continue;
                    }
                    Err(Unregistered::NotYet(error)) => {
                        // Only this holder waits for its vessel; it is routed again at the next refresh.
                        warn!(session = %holder.launch.session(), %error, "a held launch's AgentSession cannot be created yet");
                        self.routing.retry(name);
                        continue;
                    }
                    Err(Unregistered::Unreadable(error)) => {
                        // Only this holder waits, for its record to change; the views said once why.
                        debug!(session = %holder.launch.session(), %error, "a held launch's AgentSession cannot be read");
                        if let Some(session) = holder.launch.agent_session() {
                            self.unreadable.insert(name.clone(), (self.primitives.consumer(session), holder.inboxes.clone()));
                        }
                        continue;
                    }
                    Err(Unregistered::Failed(error)) => {
                        // These are routed again at the next refresh, which registers them then.
                        for name in &changed[index..] {
                            self.routing.retry(name);
                        }
                        return Err(error);
                    }
                };
            for inbox in &holder.inboxes {
                self.inbox_holders.entry(inbox.clone()).or_default().insert(name.clone());
            }
            self.holders.insert(
                name.clone(),
                Holder { launch: holder.launch.clone(), convoy: holder.convoy.clone(), consumer, inboxes: holder.inboxes.clone() },
            );
        }
        // A session routed again may have stopped though it held nothing: rebind ends its record.
        Ok(refreshed.routed)
    }

    /// Binds each live session's record to the inboxes it holds, and the
    /// person and service consumers to `consumers`, unbinds the rest, and
    /// ends the records of sessions no longer live. Whether an ended launch left a held turn it did
    /// not take, whose messages are due again.
    async fn rebind(&mut self, consumers: BTreeSet<(Address, Receiver)>, now: Timestamp) -> Result<bool, String> {
        self.rebind_due = false;
        self.consumers.clone_from(&consumers);
        let mut desired: BTreeSet<_> =
            self.holders.values().flat_map(|holder| holder.inboxes.iter().map(|inbox| (inbox.clone(), holder.consumer.clone()))).collect();
        for (consumer, inboxes) in self.unreadable.values() {
            desired.extend(inboxes.iter().map(|inbox| (inbox.clone(), consumer.clone())));
        }
        desired.extend(consumers);
        let inbox = self.primitives.inbox();
        for (address, consumer) in self.bound.difference(&desired).cloned().collect::<Vec<_>>() {
            inbox.unbind(&address, &consumer).await.map_err(|error| error.to_string())?;
            self.bound.remove(&(address, consumer));
        }
        // A bind waits until every observed receipt has its deliver, so one slow inbox
        // must not stall the others: bind concurrently, each bounded. The bound is
        // cancel-safe: each attempt is one blocking write under the inbox's writer
        // lock that runs to completion even when this future is dropped, so a
        // timed-out bind either took effect or never started; binding again is an
        // idempotent set insert.
        let wanted: Vec<_> = desired.difference(&self.bound).cloned().collect();
        let attempts: Vec<_> = wanted
            .iter()
            .map(|(address, consumer)| tokio::time::timeout(Duration::from_secs(5), inbox.bind(address.clone(), consumer.clone())))
            .collect();
        let results = futures::future::join_all(attempts).await;
        for ((address, consumer), result) in wanted.into_iter().zip(results) {
            match result {
                Ok(result) => {
                    result.map_err(|error| error.to_string())?;
                    self.bound.insert((address, consumer));
                }
                Err(_) => {
                    debug!(%address, consumer = %consumer.id, "binding waits for an earlier receipt's delivery");
                    self.rebind_due = true;
                }
            }
        }
        // A Live record ends once its session holds nothing and its launch has ended: one whose
        // launch still runs is looked at again when routing reroutes it, as its launch's end does;
        // one whose turn is settling, when the turn is collected. The Live records are the store's,
        // as this home opened them and has written them since, so a session never held here, or
        // held before a restart, ends as well as one held now.
        let held: BTreeSet<_> = self.holders.values().map(|holder| holder.consumer.id.to_string()).collect();
        let (created, live) = self.primitives.sessions().live();
        let mut freed = false;
        // One flotilla did not start has no launch: it ends as its connection and what it started
        // say (`flotilla_engine_convoys::session_retire`).
        for name in live.difference(&held).filter(|name| !is_outside(name)).cloned().collect::<Vec<_>>() {
            // A turn still settling ends its session only once its receipt is recorded.
            if self.inflight.values().any(|turn| turn.consumer.id == name) {
                continue;
            }
            if self.unsettled.get(&name).is_some_and(|launch| !launch.look) {
                continue;
            }
            let reads = self.state.daemon.lifecycle_reads();
            let launch = name.clone();
            // A store read: off the async workers.
            let ended = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
                Ok::<_, String>(match crew_sessions::launch(reads.as_ref(), &launch, None)? {
                    // A launch still being realised has not ended: its session can be made before
                    // the launch reads running, with its request or by its agent's first hook.
                    Some(launch) if !launch.reading().ended() => None,
                    Some(launch) => Some(launch.state() == CrewState::Stopped),
                    None => Some(false),
                })
            }))
            .await
            .map_err(|error| error.to_string())??;
            let reason = match ended {
                None => continue,
                Some(true) => EndReason::Completed,
                Some(false) => EndReason::Lost,
            };
            // Ended says to every home that nothing more of the crew's conversation is to come.
            if self.logs.end_of(&name) == LogEnd::Pending {
                self.rebind_due = true;
                continue;
            }
            // An ended session takes no receipt: the turns typed into the launch are settled first.
            freed |= self.settle_held(&name).await;
            if self.held_turns.iter().any(|turn| turn.consumer.id == name) {
                self.rebind_due = true;
                continue;
            }
            match self.settle_forgotten(&name).await {
                Ok(Some(settled)) => freed |= settled,
                Ok(None) => continue,
                Err(error) => {
                    warn!(session = %name, %error, "what an ended launch took up while no daemon ran could not be recorded; its session ends later");
                    self.unsettled.insert(name, Unsettled { environment: None, look: true });
                    self.rebind_due = true;
                    continue;
                }
            }
            let sessions = Arc::clone(self.primitives.sessions());
            let ended = name.clone();
            // A SQLite write: off the async workers.
            tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || sessions.end(&ended, reason, now)))
                .await
                .map_err(|error| error.to_string())??;
            self.state.daemon.crew_progress().forget(&name);
            self.untyped.remove(&name);
            self.lost.remove(&name);
            self.asked.remove(&name);
            // What waited for it is due.
            freed |= self.unsettled.remove(&name).is_some();
            self.primitives.hold_back(&name, BTreeMap::new());
            self.logs.forget(&name);
            self.primitives.unregister(&name).await?;
        }
        // Only once every end is written: a pass that failed part way looks at them all again.
        self.sessions_seen = Some(created);
        Ok(freed)
    }

    /// Settles finished turns, or with `settle` every turn once it finishes: a confirmed one
    /// records its receipts, then each message's deliver; an unconfirmed one stays pending, held.
    /// A turn refused untyped, or failed, defers its session's next. What it found.
    async fn collect_turns(&mut self, settle: bool) -> Collected {
        let finished: Vec<_> = {
            let mut deliveries = self.state.terminal_deliveries.lock().expect("terminal deliveries lock poisoned");
            self.inflight
                .keys()
                .filter(|session| settle || deliveries.get(*session).is_none_or(|delivery| delivery.task.is_finished()))
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .map(|session| {
                    let task = deliveries.remove(&session);
                    (session, task)
                })
                .collect()
        };
        let mut collected = Collected::default();
        for (session, delivery) in finished {
            let Some(mut turn) = self.inflight.remove(&session) else { continue };
            let outcome = match delivery {
                Some(delivery) => delivery.task.await.unwrap_or_else(|error| Err(error.to_string())),
                None => Err("terminal delivery reservation was taken".into()),
            };
            collected.unheld |= !self.holders.values().any(|holder| holder.consumer.id == turn.consumer.id);
            match &outcome {
                Ok(TerminalDeliveryOutcome::Deferred(why)) => self.refuse(&session, &turn.consumer.id, why).await,
                // Its messages stay due: what the thread was given is asked before they are offered again.
                Ok(TerminalDeliveryOutcome::Unanswered(why)) => {
                    warn!(%session, messages = ?turn.members, %why, "a turn was not answered for; its agent may have it");
                    let turns = &mut self.asked.entry(turn.consumer.id.to_string()).or_default().unanswered;
                    let names: Vec<String> = turn.names().collect();
                    if !turns.contains(&names) {
                        turns.push(names);
                    }
                    self.refuse(&session, &turn.consumer.id, why).await;
                }
                Err(error) => self.defer(&session, error),
                Ok(_) => {
                    let deferral = self.deferred.remove(&session);
                    if let Some(launch) = deferral.as_ref().and_then(|deferral| deferral.refused.as_deref()) {
                        self.clear_refusals(launch);
                    }
                    let told = deferral.and_then(|deferral| deferral.told);
                    self.taking.extend(told.or_else(|| self.seat(&session).map(|(_, seat)| seat)));
                    collected.settled = true;
                    if let Some(asked) = self.asked.get_mut(&*turn.consumer.id) {
                        asked.unanswered.retain(|offered| !turn.names().any(|name| offered.contains(&name)));
                    }
                }
            }
            match outcome {
                // Turn first, then receipt (ADR 0064): the receipt is written only once the
                // transport confirms the turn, then the deliver. A receipt whose deliver is
                // refused or interrupted stays committed: the message is no longer pending
                // for this consumer, so it is never retyped, and the sweep records its deliver.
                Ok(TerminalDeliveryOutcome::Confirmed) if self.waits(&turn) => self.hold_waiting(turn),
                // Confirmed below, once the transcript says so.
                Ok(TerminalDeliveryOutcome::Typed) => self.hold_typed(turn, None),
                Ok(TerminalDeliveryOutcome::Confirmed) => self.record_turn(turn).await,
                // Typed, but no stable busy signal followed: held, never retyped, until the agent's
                // record confirms it or the hold runs out.
                Ok(TerminalDeliveryOutcome::Unconfirmed(failure)) => {
                    let turn = InFlight { unanswered: failure == TerminalDeliveryFailure::WriteUnanswered, ..turn };
                    let until = hold_from_now();
                    info!(%session, messages = ?turn.members, submitted_at = %turn.submission.at, "a turn typed without confirmation is held");
                    self.held.hold(turn.names(), until);
                    self.held_turns.push(turn);
                }
                // Typed before, by a daemon that forgot it across a restart: held from when the
                // pool first accepted it, as if this daemon had seen it typed then.
                Ok(TerminalDeliveryOutcome::AlreadyTyped { at_unix_ms }) => {
                    let typed_at = i64::try_from(at_unix_ms).ok().and_then(chrono::DateTime::<Utc>::from_timestamp_millis);
                    if turn.prompt.is_some() {
                        self.hold_typed(turn, typed_at);
                        continue;
                    }
                    // Its agent may still take it up, or have dropped it: nothing says which, so it is not
                    // typed again there (#5496).
                    if turn.hooked {
                        turn.submission.at = typed_at.unwrap_or(turn.submission.at);
                        self.hold_waiting(InFlight { before: true, ..turn });
                        continue;
                    }
                    if let Some(typed_at) = typed_at {
                        turn.submission.at = typed_at;
                        let reads = self.state.daemon.lifecycle_reads();
                        if let Ok(Some(agent)) = reads.agent_sessions().and_then(|agents| agents.read(&turn.consumer.id, None)) {
                            turn.submission = agent.submitted_before(turn.submission.clone());
                        }
                    }
                    if self.waits(&turn) {
                        self.hold_waiting(turn);
                        continue;
                    }
                    let left =
                        (turn.submission.at + flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR) - self.state.daemon.clock().now();
                    // One whose hold ran out and that was not typed again may yet be taken up.
                    let left = left.to_std().ok().filter(|left| !left.is_zero());
                    let until = left.map_or_else(hold_from_now, |left| tokio::time::Instant::now() + left);
                    info!(%session, messages = ?turn.members, submitted_at = %turn.submission.at, "a turn typed before this daemon started is held");
                    self.held.hold(turn.names(), until);
                    self.held_turns.push(turn);
                }
                // Those that wait still are due at once, in a turn without the others.
                Ok(TerminalDeliveryOutcome::Lost) => {
                    self.lost.entry(turn.consumer.id.to_string()).or_default().extend(turn.names());
                }
                // Never typed (cleat refused it): nothing to hold; its session's retry waits.
                Ok(TerminalDeliveryOutcome::Deferred(_) | TerminalDeliveryOutcome::Unanswered(_)) => {}
                Err(error) => debug!(%session, %error, "engine turn delivery did not complete"),
            }
        }
        for message in self.held.expire(tokio::time::Instant::now()) {
            let turn = self.held_turns.iter().find(|turn| turn.carries(&message));
            if turn.and_then(|turn| turn.prompt.as_ref()).is_some_and(|prompt| !prompt.lost()) {
                warn!(message_id = %message, "a held turn's hold ran out with no transcript to show it lost; it is not typed again in its launch");
                self.held.hold_open([message]);
                continue;
            }
            // It may be behind a turn longer than the hold. One whose prompts all came without it was
            // dropped, or is a person's to send: typing it again could give it to the agent twice.
            // One taken up by now is confirmed below.
            if turn.is_some_and(|turn| turn.prompt.is_none() && (self.waits(turn) || self.took_up(turn).unwrap_or(true))) {
                self.held.hold_open([message]);
                continue;
            }
            warn!(message_id = %message, "a held turn's hold ran out unconfirmed; it may be typed again");
            if let Some(launch) = turn.map(|turn| turn.consumer.id.to_string()) {
                self.lost.entry(launch).or_default().insert(message);
            }
        }
        collected
    }

    /// A graceful stop (d8): waits for each turn being typed to settle, then records the receipts
    /// of those confirmed and of held turns the agent's record confirms, so a restart does not
    /// leave a turn the agent already took to a hold. One still waiting is not received (#5496): the next
    /// daemon asks the pool, which knows it was typed, and holds it again.
    pub(super) async fn settle_turns(&mut self) {
        self.collect_turns(true).await;
        self.confirm_held_turns().await;
        let unseen = self.held_open_unseen();
        let over: Vec<_> = self.stuck.extract_if(.., |launch, _| !unseen.contains_key(launch)).map(|(_, seat)| seat).collect();
        self.taking.extend(over);
        // The next daemon has no turn of theirs left to tell that they take turns again.
        for seat in std::mem::take(&mut self.taking) {
            self.untell_refusals(seat).await;
        }
    }

    /// Whether the agent has yet to take up `turn`, seen typed: its hooks say another prompt was ahead
    /// of it or that none has held it, or its launch is being torn down.
    fn waits(&self, turn: &InFlight) -> bool {
        let waits = || {
            if self.ending(&turn.consumer.id)? {
                return Ok(true);
            }
            // A feeder's thread says when it takes a turn up, whatever was known of its agent as it was sent.
            if turn.taken.is_some() {
                return Ok(!self.took_up(turn)?);
            }
            if turn.before {
                return Ok(!self.took_up(turn)?);
            }
            let agent = self.state.daemon.lifecycle_reads().agent_sessions()?.read(&turn.consumer.id, None)?;
            Ok::<_, String>(agent.is_some_and(|agent| agent.was_behind(&turn.submission)) && !self.took_up(turn)?)
        };
        waits().unwrap_or_else(|error| {
            debug!(session = %turn.consumer.id, %error, "whether a typed turn waits behind another could not be read");
            false
        })
    }

    /// Holds a turn whose harness's transcript tells what became of it, typed now or, by an earlier
    /// daemon, at `typed_at`. One whose hold had run out is held open: the transcript did not show
    /// it lost, so it is never typed again there.
    fn hold_typed(&mut self, mut turn: InFlight, typed_at: Option<chrono::DateTime<Utc>>) {
        turn.submission.at = typed_at.unwrap_or(turn.submission.at);
        let left = (turn.submission.at + flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR) - self.state.daemon.clock().now();
        match left.to_std().ok().filter(|left| !left.is_zero()) {
            Some(left) => self.held.hold(turn.names(), tokio::time::Instant::now() + left),
            None => self.held.hold_open(turn.names()),
        }
        self.held_turns.push(turn);
    }

    /// Holds each turn as its harness's transcript now has it, and follows on: one queued there, or
    /// typed into a launch being torn down, waits with no bound; one taken back from the queue is
    /// held as one just typed.
    fn follow_prompts(&mut self) {
        let mut turns = std::mem::take(&mut self.held_turns);
        for turn in turns.iter_mut().filter(|turn| !turn.confirmed) {
            if let Some(shown) = turn.shown.as_ref().filter(|shown| shown.standing() != Standing::TakenUp) {
                shown.follow();
            }
            let Some(prompt) = &turn.prompt else { continue };
            let standing = prompt.standing();
            let waits = standing == Standing::Queued || self.ending(&turn.consumer.id).unwrap_or(true);
            if waits && !turn.waiting {
                info!(session = %turn.consumer.id, messages = ?turn.members, submitted_at = %turn.submission.at, "a typed turn waits for its agent to take it up");
                self.held.hold_open(turn.names());
            } else if turn.waiting && !waits && standing == Standing::Unseen {
                info!(session = %turn.consumer.id, messages = ?turn.members, "a turn queued behind another was taken back");
                self.held.hold(turn.names(), hold_from_now());
            }
            turn.waiting = waits;
            if standing != Standing::TakenUp {
                prompt.follow();
            }
        }
        self.held_turns = turns;
    }

    fn hold_waiting(&mut self, mut turn: InFlight) {
        info!(session = %turn.consumer.id, messages = ?turn.members, submitted_at = %turn.submission.at, "a typed turn waits for its agent to take it up");
        self.held.hold_open(turn.names());
        turn.waiting = true;
        self.held_turns.push(turn);
    }

    /// Whether `launch` has ended or is being torn down: its vessel's lease ended.
    fn ending(&self, launch: &str) -> Result<bool, String> {
        let reads = self.state.daemon.lifecycle_reads();
        let Some(launch) = crew_sessions::launch(reads.as_ref(), launch, None)? else { return Ok(false) };
        if launch.reading().ended() {
            return Ok(true);
        }
        let Some(vessel) = launch.vessel() else { return Ok(false) };
        Ok(reads.vessels()?.get(vessel, None)?.is_some_and(|vessel| vessel.reading.ended()))
    }

    /// Starts a turn for each holder with a message pending in an inbox it holds and no turn in
    /// flight: the holders of the inboxes [`OpenMessages`] holds pending messages in, never every
    /// holder. Each start reads its own session's inboxes and messages, so the starts are prepared
    /// concurrently, at most [`TURN_STARTS`] at once; each is then started in turn, at most one
    /// turn in flight per session, its messages in admission order. One that cannot be started defers
    /// its own session alone.
    async fn start_turns(&mut self) {
        use futures::StreamExt;
        // Evidence that comes as this looks wakes a pass.
        self.holding.store(true, Ordering::SeqCst);
        self.starting = self.launches_starting();
        self.prompted = self.launches_prompted();
        self.watch_evidence();
        let span = info_span!("message_delivery.start_turns", due = tracing::field::Empty, started = tracing::field::Empty);
        self.state.daemon.reached().at_least(&self.written.tokens()).await;
        // A session no longer held has no turn to retry.
        let held: BTreeSet<&str> = self.holders.values().map(|holder| holder.launch.delivery_key()).collect();
        let (mut released, mut untold) = (Vec::new(), Vec::new());
        self.deferred.retain(|key, deferral| {
            let keep = held.contains(key.as_str());
            if !keep {
                released.extend(deferral.refused.take());
                untold.extend(deferral.told.take());
            }
            keep
        });
        released.iter().for_each(|launch| self.clear_refusals(launch));
        for seat in untold {
            self.untell_refusals(seat).await;
        }
        async {
            let due: BTreeSet<&String> = self.open.pending_inboxes().filter_map(|inbox| self.inbox_holders.get(inbox)).flatten().collect();
            let due: Vec<&Holder> = due
                .into_iter()
                .filter_map(|name| self.holders.get(name))
                .filter(|holder| !self.inflight.contains_key(holder.launch.delivery_key()))
                .filter(|holder| self.deferred.get(holder.launch.delivery_key()).is_none_or(|deferral| deferral.until.is_none()))
                .collect();
            tracing::Span::current().record("due", due.len());
            let this = &*self;
            let mut queue = due.into_iter();
            let mut preparing = futures::stream::FuturesUnordered::new();
            let mut prepared = Vec::new();
            loop {
                while preparing.len() < TURN_STARTS {
                    let Some(holder) = queue.next() else { break };
                    preparing.push(this.prepare_named(holder));
                }
                match preparing.next().await {
                    Some(done) => prepared.push(done),
                    None => break,
                }
            }
            drop(preparing);
            let mut started = 0_usize;
            for (name, prepared) in prepared {
                let start = match prepared {
                    Ok(Some(prepared)) => self.start_prepared(&name, prepared).await,
                    Ok(None) => Ok(false),
                    Err(error) => Err(error),
                };
                match start {
                    Ok(true) => started += 1,
                    Ok(false) => {}
                    Err(error) => {
                        warn!(session = %name, %error, "a session cannot be given its turn; its messages wait, and only its own");
                        if let Some(key) = self.holders.get(&name).map(|holder| holder.launch.delivery_key().to_owned()) {
                            self.defer(&key, &error);
                        }
                    }
                }
            }
            tracing::Span::current().record("started", started);
        }
        .instrument(span)
        .await
    }

    /// Shows on each launch's observation when the turn it holds unconfirmed was submitted, and
    /// clears it once no turn is held there: the session view explains the hold (#3108).
    fn show_held_turns(&mut self) {
        let mut held = BTreeMap::<String, (chrono::DateTime<Utc>, Option<String>)>::new();
        // A transcript's line follows its turn's typing by a moment, which is not yet a hold to show.
        let shown = self.state.daemon.clock().now() - DELIVERY_CONFIRMATION_GRACE;
        for turn in self
            .held_turns
            .iter()
            .filter(|turn| !turn.confirmed && (turn.prompt.is_none() || turn.submission.at <= shown))
            .filter(|turn| !turn.waiting || turn.before || self.passed_over(turn))
            .filter(|turn| turn.members.iter().any(|message| self.held.is_held(&message.name)))
        {
            let why = turn.prompt.as_ref().and_then(|prompt| prompt.unconfirmable().map(str::to_owned));
            let (since, _) = held.entry(turn.consumer.id.to_string()).or_insert((turn.submission.at, why));
            *since = (*since).min(turn.submission.at);
        }
        let reads = self.state.daemon.lifecycle_reads();
        let deliveries = match reads.deliveries() {
            Ok(deliveries) => deliveries,
            Err(error) => {
                debug!(%error, "held turns cannot be shown without the crew sessions");
                return;
            }
        };
        for launch in self.showing_held.iter().filter(|launch| !held.contains_key(*launch)) {
            deliveries.withdraw(launch, |delivery| (delivery.unconfirmed_since, delivery.unconfirmable) = (None, None));
        }
        for (launch, (since, why)) in &held {
            deliveries.update(launch, |delivery| {
                delivery.unconfirmed_since = Some(*since);
                delivery.unconfirmable.clone_from(why);
            });
        }
        self.showing_held = held.into_keys().collect();
    }

    /// Whether the agent idles with no prompt that held `turn`, as when its harness dropped it.
    fn passed_over(&self, turn: &InFlight) -> bool {
        if turn.prompt.is_some() || self.ending(&turn.consumer.id).unwrap_or(true) {
            return false;
        }
        let reads = self.state.daemon.lifecycle_reads();
        let agent = reads.agent_sessions().and_then(|agents| agents.read(&turn.consumer.id, None)).ok().flatten();
        agent.and_then(|agent| agent.live_activity()) == Some(flotilla_protocol::AgentActivity::Idle)
    }

    /// The launches holding a turn with no end that their transcripts do not show, and when the first of
    /// each was typed.
    fn held_open_unseen(&self) -> BTreeMap<String, chrono::DateTime<Utc>> {
        let mut unseen = BTreeMap::new();
        for turn in self.held_turns.iter().filter(|turn| !turn.confirmed && !turn.waiting) {
            let hidden =
                turn.prompt.as_ref().is_some_and(|prompt| prompt.unconfirmable().is_none() && prompt.standing() == Standing::Unseen);
            if hidden && turn.members.iter().any(|message| self.held.is_open(&message.name)) {
                unseen.entry(turn.consumer.id.to_string()).or_insert(turn.submission.at);
            }
        }
        unseen
    }

    /// Tells a person, once a launch, of a turn typed into it that is held with no end and that its
    /// transcript does not show, as of a terminal that refuses its turns ([`Self::tell_refusals`]).
    /// Withdraws that once none is, and what was told of a terminal that takes turns again.
    async fn tell_held_open(&mut self) {
        let stuck = self.held_open_unseen();
        let mut over = std::mem::take(&mut self.taking);
        over.extend(self.stuck.extract_if(.., |launch, _| !stuck.contains_key(launch)).map(|(_, seat)| seat));
        for (launch, since) in stuck {
            if self.stuck.contains_key(&launch) {
                continue;
            }
            let Some(key) =
                self.holders.values().find(|holder| *holder.consumer.id == *launch).map(|holder| holder.launch.delivery_key().to_owned())
            else {
                continue;
            };
            let why = format!(
                "a turn typed into it at {} was not seen taken up, and is not typed again in this launch: attach with `cleat attach {key}` \
                 and look for it",
                since.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            );
            match self.tell(&key, why, since).await {
                Ok(seat) => self.stuck.extend(seat.map(|seat| (launch, seat))),
                Err(error) => {
                    warn!(session = %key, %error, "a person could not be told of a turn held with no end; the next pass tries again")
                }
            }
        }
        for seat in over {
            self.untell_refusals(seat).await;
        }
    }

    /// Records a confirmed turn: each message's receipt, then its deliver. A message whose receipt
    /// could not be written stays held, never retyped: the turn is kept as confirmed, so the next
    /// pass retries only its receipt, until the hold runs out. A message that refuses the receipt
    /// (it was superseded, withdrawn or expired meanwhile, or has another) is no longer pending
    /// here and can never take it, so it is released, not retried.
    async fn record_turn(&mut self, mut turn: InFlight) {
        let waited = std::mem::take(&mut turn.waiting);
        let mut refused = Vec::new();
        for message in std::mem::take(&mut turn.members) {
            match self.primitives.receive(&turn.consumer, &message, Transport::Turn).await {
                Ok(()) => {}
                Err(flotilla_inbox::Error::Message(WriteError::Refused(refusal))) => {
                    info!(message_id = %message.name, ?refusal, "a confirmed turn's message can no longer take its receipt; nothing is recorded or retried");
                    self.held.release(&message.name);
                    continue;
                }
                Err(error) => {
                    warn!(message_id = %message.name, %error, "a confirmed turn's receipt was not written; it is retried, never retyped");
                    refused.push(message);
                    continue;
                }
            }
            self.held.release(&message.name);
            if let Err(error) = self.primitives.record_delivery(&turn.consumer, &message, Transport::Turn).await {
                warn!(message_id = %message.name, %error, "a confirmed turn's deliver was refused; the sweep reconciles it");
            }
        }
        if refused.is_empty() {
            return;
        }
        // A turn confirmed at once was never held: its hold starts now.
        let until = hold_from_now();
        let unheld: Vec<_> =
            refused.iter().map(|message| message.name.to_string()).filter(|name| waited || !self.held.is_held(name)).collect();
        self.held.hold(unheld, until);
        turn.members = refused;
        turn.confirmed = true;
        self.held_turns.push(turn);
    }

    /// Confirms held turns the agent took up (#3108): the harness's transcript says so, or, for a
    /// harness whose transcript does not tell all that became of them, its AgentSession began working after the turn was
    /// submitted, or this daemon saw a prompt submit or tool call after it. A turn whose hold ran
    /// out, or whose messages were superseded, is no longer held. One typed into a launch being torn
    /// down is settled at its end ([`Self::settle_held`]).
    async fn confirm_held_turns(&mut self) {
        for turn in &mut self.held_turns {
            turn.members.retain(|message| self.held.is_held(&message.name));
        }
        self.held_turns.retain(|turn| !turn.members.is_empty());
        self.follow_prompts();
        let mut confirmed = Vec::new();
        for (index, turn) in self.held_turns.iter().enumerate() {
            if turn.confirmed {
                confirmed.push(index);
                continue;
            }
            match self.took_up(turn).and_then(|took_up| Ok(took_up && !self.ending(&turn.consumer.id)?)) {
                Ok(true) => confirmed.push(index),
                Ok(false) => {}
                Err(error) => debug!(session = %turn.consumer.id, %error, "a held turn's evidence could not be read"),
            }
        }
        let confirmed: Vec<_> = confirmed.into_iter().rev().map(|index| self.held_turns.remove(index)).collect();
        for turn in confirmed {
            if !turn.confirmed {
                tracing::info!(session = %turn.consumer.id, messages = ?turn.members, "the agent's record confirms a held turn");
            }
            self.record_turn(turn).await;
        }
        self.watch_evidence();
    }

    /// Wakes a pass that looks at the held turns' evidence.
    fn evidence_wake(&self) -> Arc<dyn Fn() + Send + Sync> {
        let (wake, causes) = (Arc::clone(&self.wake), Arc::clone(&self.causes));
        Arc::new(move || {
            causes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).evidence = true;
            wake.notify_one();
        })
    }

    /// Has the agents' evidence wake a pass while an unconfirmed turn, or a launch's first, waits on it.
    fn watch_evidence(&self) {
        let waits = !self.starting.is_empty() || self.held_turns.iter().any(|turn| !turn.confirmed);
        self.holding.store(waits, std::sync::atomic::Ordering::SeqCst);
    }

    /// The sessions with a message due at whose terminal a permission prompt is open, as its harness's
    /// hooks tell, or as its session records since before a restart: a prompt takes no turn, and only
    /// a person answers it.
    fn launches_prompted(&self) -> BTreeSet<String> {
        let reads = self.state.daemon.lifecycle_reads();
        let Ok(terminals) = reads.terminals(TerminalsOnly::TYPED_TURNS) else { return BTreeSet::new() };
        let named = self.open.pending_inboxes().filter_map(|inbox| self.inbox_holders.get(inbox)).flatten();
        let prompted = |name: &&String| {
            let Some(holder) = self.holders.get(*name) else { return false };
            let HeldLaunch::Terminal { launch, .. } = &holder.launch else { return false };
            if terminals.observations().get(&launch.name).is_some_and(|observed| !observed.asks.is_empty()) {
                return true;
            }
            let agent = reads.agent_sessions().and_then(|agents| agents.read(&holder.consumer.id, None));
            let agent = agent.unwrap_or_else(|error| {
                debug!(session = %name, %error, "whether its agent waits at a permission prompt could not be read from its session");
                None
            });
            agent.is_some_and(|agent| agent.at_permission_prompt())
        };
        named.filter(prompted).cloned().collect()
    }

    /// The sessions with a message due whose launches have not shown that they take input, and until
    /// when each message waits for that: as long as a turn is held for evidence, since a launch
    /// whose hooks do not reach this daemon may never show it.
    fn launches_starting(&self) -> BTreeMap<String, tokio::time::Instant> {
        let named = self.open.pending_inboxes().filter_map(|inbox| self.inbox_holders.get(inbox)).flatten();
        let now = self.state.daemon.clock().now();
        let waits = |name: &String| {
            let holder = self.holders.get(name)?;
            let HeldLaunch::Terminal { launch, .. } = &holder.launch else { return None };
            if !hooked(launch) || !launch.is_agent() {
                return None;
            }
            let agent = self.state.daemon.lifecycle_reads().agent_sessions().and_then(|agents| agents.read(&holder.consumer.id, None));
            let agent = agent.unwrap_or_else(|error| {
                debug!(session = %name, %error, "whether a launch takes input could not be read from its session");
                None
            });
            if !self.state.daemon.crew_progress().starting(&holder.consumer.id, agent.as_ref()) {
                return None;
            }
            let left = (launch.started_at()? + flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR - now).to_std().ok()?;
            (!left.is_zero()).then(|| (name.clone(), tokio::time::Instant::now() + left))
        };
        named.filter_map(waits).collect()
    }

    /// Whether the launch held turn `turn` was typed into took it up, by that launch's own evidence.
    /// A feeder's thread names the turn it took. Its activity does not tell: a turn over by the time
    /// the thread is read leaves an idle agent idle, and the turn before it shows prompts and tools too.
    fn took_up(&self, turn: &InFlight) -> Result<bool, String> {
        if let Some(prompt) = &turn.prompt {
            return Ok(prompt.standing() == Standing::TakenUp);
        }
        if let Some(taken) = &turn.taken {
            return Ok(taken.load(Ordering::SeqCst));
        }
        if turn.shown.as_ref().is_some_and(|shown| shown.standing() == Standing::TakenUp) {
            return Ok(true);
        }
        // A rollout that can be read has its prompt, whatever its hooks leave out.
        if turn.before && turn.shown.as_ref().is_some_and(|shown| !shown.absent()) {
            return Ok(turn.submission.typed.taken_up());
        }
        let agent = self.state.daemon.lifecycle_reads().agent_sessions()?.read(&turn.consumer.id, None)?;
        if turn.before {
            return Ok(agent.is_some_and(|agent| agent.prompted(&turn.submission)));
        }
        Ok(agent.is_some_and(|agent| agent.took_up(&turn.submission)))
    }

    /// The messages of `turn` that go to no next launch, their seat's convoy having ended, and that its
    /// agent was given: it `took_up` the turn, or its hooks reported the prompt. A harness runs those
    /// before it writes the prompt to its transcript, so a launch torn down between has only the hook.
    fn given_last(&self, turn: &InFlight, took_up: bool) -> Result<Vec<MessageRef>, String> {
        let agent = self.state.daemon.lifecycle_reads().agent_sessions()?.read(&turn.consumer.id, None)?;
        if !took_up && !agent.is_some_and(|agent| agent.prompted(&turn.submission)) {
            return Ok(Vec::new());
        }
        let mut last = Vec::new();
        for message in &turn.members {
            if self.primitives.to_ended_seat(message)? {
                last.push(message.clone());
            }
        }
        Ok(last)
    }

    /// Settles the turns typed into `launch` and held, once it has ended and while its AgentSession
    /// can still take a receipt (#5189): one it took up is received, and one it did not is held no
    /// longer, so its messages go to the next launch, unless its launch's transcript cannot tell that
    /// ([`Self::close_unconfirmed`]), as do those of one it took up whose log never
    /// closed: the next launch may not find them there. No launch follows in a convoy that ended, so a
    /// message to its seat is received if the agent was given it at all ([`Self::given_last`]). The
    /// turns are settled together, so what the launch did not take up goes on in the order it was
    /// admitted (#5425): all stay held while any one's transcript is read to its end, or its evidence
    /// could not be read, and one whose receipt was not written stays held: that is tried again before
    /// the session ends. Whether it freed any.
    pub(super) async fn settle_held(&mut self, launch: &str) -> bool {
        let (mut typed, others): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.held_turns).into_iter().partition(|turn| turn.consumer.id == launch);
        self.held_turns = others;
        let mut reading = false;
        for turn in &mut typed {
            turn.members.retain(|message| self.held.is_held(&message.name));
            // Each turn's last reading starts here, whether or not another's is still going on.
            reading |= turn.prompt.as_ref().or(turn.shown.as_ref()).is_some_and(|prompt| !turn.confirmed && !prompt.read_to_end());
        }
        if reading {
            for turn in typed.iter().filter(|turn| !turn.confirmed) {
                self.held.hold_open(turn.names());
            }
            self.held_turns.extend(typed);
            self.watch_evidence();
            return false;
        }
        let took_up: Result<Vec<(bool, Vec<MessageRef>)>, String> = typed
            .iter()
            .map(|turn| {
                let took_up = turn.confirmed || self.took_up(turn)?;
                Ok((took_up, self.given_last(turn, took_up)?))
            })
            .collect();
        let took_up = match took_up {
            Ok(took_up) => took_up,
            Err(error) => {
                debug!(session = %launch, %error, "a held turn's evidence could not be read; its launch's session ends later");
                self.held_turns.extend(typed);
                self.watch_evidence();
                return false;
            }
        };
        let log_unclosed = self.logs.end_of(launch) == LogEnd::Unclosed;
        let mut freed = false;
        let mut unconfirmed = Vec::new();
        for (mut turn, (took_up, given_last)) in typed.into_iter().zip(took_up) {
            let unconfirmable = turn.prompt.as_ref().and_then(|prompt| prompt.unconfirmable().map(str::to_owned));
            // A log that is never shipped never closes.
            let unclosed = log_unclosed && unconfirmable.is_none();
            if turn.confirmed || (took_up && !unclosed) {
                self.record_turn(turn).await;
            } else if let Some(why) = unconfirmable {
                unconfirmed.push((why, turn));
            } else {
                turn.members.retain(|message| !given_last.contains(message));
                if !turn.members.is_empty() {
                    info!(session = %launch, messages = ?turn.members, unclosed, "a launch ended without taking a held turn, or its log did not close; its messages are undelivered again");
                    turn.members.iter().for_each(|message| self.held.release(&message.name));
                    freed = true;
                }
                self.record_turn(InFlight { members: given_last, ..turn }).await;
            }
        }
        self.close_unconfirmed(launch, unconfirmed).await;
        self.watch_evidence();
        freed
    }

    /// Closes the messages of `turns`, typed into `launch` and not known to be taken up, each turn
    /// with why the launch cannot confirm it: no launch is typed them again, and a person is told,
    /// who can look and send them again. Those that could not be closed stay held. Another home's are
    /// closed there, once it sees the launch end ([`Self::close_typed_elsewhere`]).
    async fn close_unconfirmed(&mut self, launch: &str, turns: Vec<(String, InFlight)>) {
        // Why is the launch's, the same for each of its turns.
        let Some((why, _)) = turns.first() else { return };
        let crew = Unconfirmable { session: launch.to_owned(), why: why.clone(), typed: TypedInto::Known };
        let (here, elsewhere): (Vec<_>, Vec<_>) =
            turns.iter().flat_map(|(_, turn)| &turn.members).cloned().partition(|message| *message.home == *self.primitives.home());
        elsewhere.iter().for_each(|message| self.held.release(&message.name));
        let messages: Vec<String> = here.iter().map(|message| message.name.to_string()).collect();
        match self.primitives.close_unconfirmed(&self.namespace, &crew, &messages).await {
            Ok(()) => messages.iter().for_each(|message| self.held.release(message)),
            Err(error) => {
                warn!(?messages, %launch, %error, "messages whose receipt cannot be confirmed were not all closed; that is tried again");
                self.held.hold_open(messages);
                self.held_turns.extend(turns.into_iter().map(|(_, turn)| turn));
            }
        }
    }

    /// Records what launch `launch`, now ended, took up of the messages an earlier daemon may have
    /// typed into it, before its session ends: the crew's next launch reads no transcript but its own.
    /// One that cannot confirm them has them closed. Whether it settled any; none while that is not
    /// known, its vessel being there and not taken back yet: they wait until it is, or is gone.
    async fn settle_forgotten(&mut self, launch: &str) -> Result<Option<bool>, String> {
        let reads = self.state.daemon.lifecycle_reads();
        let Some(record) =
            reads.terminals(TerminalsOnly::TYPED_TURNS)?.get(launch, None)?.filter(|record| record.requested_at < self.started_at)
        else {
            return Ok(Some(false));
        };
        if self.logs.end_of(launch) == LogEnd::Unclosed {
            return Ok(Some(false));
        }
        let mut waiting = self.primitives.waiting_as_it_ends(launch)?;
        waiting.retain(|waiting| sent_at(waiting) < self.started_at && !self.held.is_held(&waiting.message.name));
        if waiting.is_empty() {
            return Ok(Some(false));
        }
        let why = unconfirmable(&self.state, &record).await.unwrap_or_else(|error| {
            debug!(session = %launch, %error, "whether an ended launch could confirm a message is not known");
            None
        });
        if let Some(why) = why {
            let ended = record.ended_at();
            let here: Vec<String> = waiting
                .iter()
                .filter(|waiting| *waiting.message.home == *self.primitives.home() && ended.is_none_or(|ended| sent_at(waiting) < ended))
                .map(|waiting| waiting.message.name.to_string())
                .collect();
            let crew = Unconfirmable { session: launch.to_owned(), why, typed: TypedInto::BeforeRestart };
            self.primitives.close_unconfirmed(&self.namespace, &crew, &here).await?;
            return Ok(Some(!here.is_empty()));
        }
        let mut records = flotilla_engine_messages::FramingRecords::empty(&self.namespace);
        let roles = self.primitives.roles(&self.namespace).await?;
        let carriable = self.primitives.carriable_as_it_ends(launch, &waiting, self.started_at, |message| self.held.is_held(message))?;
        let carried = self.spelled(carriable, &roles, &mut records).await?;
        let taken = match taken_up(&self.state, &record, &shown(&carried)).await {
            Ok(Some(taken)) => taken,
            Ok(None) => {
                self.wait_for_vessel(&record, &waiting);
                return Ok(None);
            }
            Err(error) => {
                warn!(session = %launch, %error, "an ended launch's log could not be read; what it took up while no daemon ran may be typed again");
                return Ok(Some(false));
            }
        };
        let consumer = self.primitives.register_recorded(launch).await?;
        for index in &taken {
            self.receive_shown(&consumer, &carried[*index].message.message.message).await?;
        }
        Ok(Some(!taken.is_empty()))
    }

    /// Records that `consumer` received `message`, which an earlier daemon typed and its launch's
    /// transcript shows taken up.
    async fn receive_shown(&self, consumer: &Receiver, message: &MessageRef) -> Result<(), String> {
        info!(message_id = %message.name, session = %consumer.id, "a launch's transcript confirms a turn typed before this daemon started");
        self.primitives.receive(consumer, message, Transport::Turn).await.map_err(|error| error.to_string())?;
        if let Err(error) = self.primitives.record_delivery(consumer, message, Transport::Turn).await {
            warn!(message_id = %message.name, %error, "a confirmed turn's deliver was refused; the sweep reconciles it");
        }
        Ok(())
    }

    /// Has ended launch `launch` wait for its vessel, and `waiting`, which it may have taken up, with it.
    fn wait_for_vessel(&mut self, launch: &TerminalRecord, waiting: &[Waiting]) {
        let (name, environment) = (&launch.name, &launch.environment);
        let unsettled = Unsettled { environment: Some(environment.clone()), look: false };
        if self.unsettled.insert(name.clone(), unsettled).is_none() {
            info!(session = %name, %environment, messages = waiting.len(), "an ended launch may have taken messages up; they wait for its vessel to be taken back");
        }
        let why = format!("waiting for {environment}, where {name} ran and may have taken it up: its transcript cannot be read yet");
        self.primitives.hold_back(name, waiting.iter().map(|waiting| (waiting.message.clone(), why.clone())).collect());
    }

    /// Closes the messages stored here that a crew session at another home, now ended, may have been
    /// typed and cannot confirm: that home cannot close them.
    async fn close_typed_elsewhere(&self) -> Result<(), String> {
        let mut closing = BTreeMap::<Unconfirmable, Vec<String>>::new();
        for (inbox, messages) in self.open.pending_here() {
            let sessions = self.primitives.sessions_holding(inbox);
            let blind = match sessions.and_then(|sessions| self.blind_elsewhere(&sessions, self.primitives.home())) {
                Ok(blind) => blind,
                Err(error) => {
                    debug!(%inbox, %error, "whether a crew that ran elsewhere could confirm its messages is not known");
                    continue;
                }
            };
            if blind.is_empty() {
                continue;
            }
            for name in messages {
                // One that cannot be read waits for a build that can.
                let Ok(Some(message)) = self.primitives.message(name).await else { continue };
                let sent = flotilla_engine_messages::view::since(&message);
                if let Some((crew, _)) = blind.iter().find(|(_, ended)| sent < *ended) {
                    if self.primitives.unreceived(&MessageRef::new(name.as_str(), self.primitives.home()))? {
                        closing.entry(crew.clone()).or_default().push(name.clone());
                    }
                }
            }
        }
        for (crew, messages) in &closing {
            self.primitives.close_unconfirmed(&self.namespace, crew, messages).await?;
        }
        Ok(())
    }

    /// Those of `sessions` that have ended, at a home other than `home`, whose launch's record says
    /// it cannot confirm what it was typed: each with when it ended.
    fn blind_elsewhere(&self, sessions: &[CrewSession], home: &str) -> Result<Vec<(Unconfirmable, chrono::DateTime<Utc>)>, String> {
        let reads = self.state.daemon.lifecycle_reads();
        let terminals = reads.terminals(TerminalsOnly::TYPED_TURNS)?;
        let mut blind = Vec::new();
        for session in sessions.iter().filter(|session| session.ended.is_some() && session.home != home) {
            let Some(launch) = terminals.get(&session.name, Some(&session.home))? else { continue };
            if let (Some(why), Some(ended)) = (unrecorded(&launch), launch.ended_at()) {
                blind.push((Unconfirmable { session: session.name.clone(), why, typed: TypedInto::Elsewhere }, ended));
            }
        }
        Ok(blind)
    }

    /// The launch here an earlier daemon may have typed a message to `holder` admitted at `admitted`
    /// into, where that launch cannot confirm it: `holder`'s own, or the earliest before it of its crew.
    async fn doubted(&self, holder: &TerminalRecord, admitted: chrono::DateTime<Utc>, own: bool) -> Result<Option<Unconfirmable>, String> {
        if admitted >= self.started_at {
            return Ok(None);
        }
        let Some(session) = &holder.agent_session else { return Ok(None) };
        let may_be_typed = |session: &str, why| Unconfirmable { session: session.to_owned(), why, typed: TypedInto::BeforeRestart };
        if own {
            return Ok(unconfirmable(&self.state, holder).await?.map(|why| may_be_typed(session, why)));
        }
        let reads = self.state.daemon.lifecycle_reads();
        let mut ran = Vec::new();
        for earlier in self.primitives.crew_sessions(session)?.iter().filter(|earlier| earlier.home == self.primitives.home()) {
            let launch = reads.terminals(TerminalsOnly::TYPED_TURNS)?.get(&earlier.name, None)?;
            ran.extend(
                launch
                    .filter(|launch| launch.requested_at < holder.requested_at && launch.ended_at().is_some_and(|ended| admitted < ended)),
            );
        }
        ran.sort_by_key(|launch| launch.requested_at);
        for launch in ran {
            match unconfirmable(&self.state, &launch).await {
                Ok(Some(why)) => return Ok(Some(may_be_typed(&launch.name, why))),
                Ok(None) => {}
                Err(error) => debug!(launch = %launch.name, %error, "whether an earlier launch could confirm a message is not known"),
            }
        }
        Ok(None)
    }

    /// Of the due `messages`, those a launch that cannot confirm them may have been typed: an
    /// earlier daemon's, or, with `own` false, one that ran where a message is not stored. Those
    /// stored here are closed; each of the rest is named with what it waits for, its own home.
    async fn close_doubted(
        &self,
        holder: &TerminalRecord,
        own: bool,
        messages: &[Waiting],
    ) -> Result<(BTreeSet<MessageRef>, BTreeMap<MessageRef, String>), String> {
        let sessions = match &holder.agent_session {
            Some(session) if !own => self.primitives.crew_sessions(session)?,
            _ => Vec::new(),
        };
        let mut doubted = BTreeMap::<Unconfirmable, Vec<MessageRef>>::new();
        let mut left = BTreeMap::new();
        for waiting in messages {
            let (message, sent) = (&waiting.message, sent_at(waiting));
            let elsewhere =
                self.blind_elsewhere(&sessions, &message.home)?.into_iter().find(|(_, ended)| sent < *ended).map(|(crew, _)| crew);
            let here = *message.home == *self.primitives.home();
            let crew = match elsewhere {
                None if here || own => self.doubted(holder, sent, own).await?,
                found => found,
            };
            match crew {
                Some(crew) if here => doubted.entry(crew).or_default().push(message.clone()),
                Some(crew) => {
                    let host = self.primitives.host_named(&message.home);
                    let why = format!(
                        "waiting on host {host}, which stores it, to close it: it may have been typed into {}, and {}",
                        crew.session, crew.why
                    );
                    left.insert(message.clone(), why);
                }
                None => {}
            }
        }
        for (crew, messages) in &doubted {
            let names: Vec<_> = messages.iter().map(|message| message.name.to_string()).collect();
            self.primitives.close_unconfirmed(&self.namespace, crew, &names).await?;
        }
        Ok((doubted.into_values().flatten().collect(), left))
    }

    /// A due operator or supervisor turn supersedes this session's held
    /// system turns (#3455), so they are dropped, with the successor named in
    /// the engine's audit, rather than typed again once their hold runs out.
    /// Another home's only that home can drop: they stay held until the launch ends.
    async fn supersede_held_system_turns(
        &mut self,
        due: &[(String, TurnHeader)],
        held: Vec<MessageRef>,
        roles: &flotilla_engine_messages::roles::FleetRoles,
        records: &mut flotilla_engine_messages::FramingRecords,
    ) -> Result<(), String> {
        if held.is_empty() || !due.iter().any(|(_, turn)| turn.is_operator_or_supervisor()) {
            return Ok(());
        }
        let mut loaded = Vec::new();
        for message in &held {
            if !self.primitives.unreceived(message)? {
                continue;
            }
            let found = self.primitives.found_at(&message.name, &message.home).map_err(|error| error.to_string())?;
            loaded.extend(found.map(|found| Waiting {
                message: message.clone(),
                resource: Arc::unwrap_or_clone(found.value),
                made_by: found.made_by,
            }));
        }
        let held = loaded;
        let headers = self.headers(&held, roles, records).await?;
        let views: Vec<_> =
            held.iter().zip(headers).filter_map(|(waiting, header)| Some((waiting.message.name.to_string(), header.ok()?))).collect();
        let Some((successor, older)) = held_turns_superseded(due, &views) else { return Ok(()) };
        for message in older {
            if held.iter().any(|waiting| *waiting.message.name == *message && *waiting.message.home != *self.primitives.home()) {
                self.held.hold_open([message.to_owned()]);
                continue;
            }
            tracing::info!(message_id = %message, %successor, "operator turn supersedes a held system turn");
            self.primitives.supersede(message, successor, true).await;
            self.held.release(message);
        }
        Ok(())
    }

    /// `messages`, each with what is typed of it.
    async fn spelled(
        &self,
        messages: Vec<Carriable>,
        roles: &flotilla_engine_messages::roles::FleetRoles,
        records: &mut flotilla_engine_messages::FramingRecords,
    ) -> Result<Vec<Carried>, String> {
        let waiting: Vec<Waiting> = messages.iter().map(|message| message.message.clone()).collect();
        let headers = self.headers(&waiting, roles, records).await?;
        let texts = waiting.iter().zip(&headers).map(|(waiting, header)| turn_text(waiting, header));
        Ok(messages.into_iter().zip(texts).map(|(message, text)| Carried { message, text }).collect())
    }

    /// The messages that a turn an earlier daemon gave `holder`'s launch may have carried, where it
    /// carried some of `turns`: none that this one knows of a turn it holds, or that was lost.
    async fn carriable(
        &self,
        holder: &Holder,
        inboxes: &BTreeSet<Address>,
        turns: &[Waiting],
        roles: &flotilla_engine_messages::roles::FleetRoles,
        records: &mut flotilla_engine_messages::FramingRecords,
    ) -> Result<Vec<Carried>, String> {
        // A feeder's launch may continue the thread of an earlier one.
        let by = match &holder.launch {
            HeldLaunch::Terminal { .. } => self.started_at,
            HeldLaunch::Feeder(launch) => self.started_at.max(launch.requested_at),
        } + CLOCKS_APART;
        let cleared = self.asked.get(&*holder.consumer.id).map(|asked| &asked.cleared);
        let cleared = |waiting: &Waiting| cleared.is_some_and(|cleared| cleared.contains(&*waiting.message.name));
        let doubted: Vec<Waiting> = turns.iter().filter(|waiting| sent_at(waiting) <= by && !cleared(waiting)).cloned().collect();
        let lost = self.lost.get(&*holder.consumer.id);
        let known = |message: &str| self.held.is_held(message) || lost.is_some_and(|lost| lost.contains(message));
        self.spelled(self.primitives.carriable(inboxes, &doubted, by, known)?, roles, records).await
    }

    /// Each of `messages`' turn headers, spelled on the records they name, read into `records`.
    async fn headers(
        &self,
        messages: &[Waiting],
        roles: &flotilla_engine_messages::roles::FleetRoles,
        records: &mut flotilla_engine_messages::FramingRecords,
    ) -> Result<Vec<Result<TurnHeader, String>>, String> {
        self.primitives
            .spell(records, |records| {
                messages.iter().map(|waiting| turn_header(&waiting.resource, &waiting.made_by, roles, records)).collect()
            })
            .await
            .map_err(|error| error.to_string())
    }

    /// [`Self::prepare_turn`], with the name of the session it was prepared for.
    async fn prepare_named(&self, holder: &Holder) -> (String, Result<Option<PreparedTurn>, String>) {
        let span = info_span!("message_delivery.start_turn", session = %holder.launch.delivery_key());
        let prepared = self.prepare_turn(holder).instrument(span).await;
        (holder.launch.session().to_owned(), prepared)
    }

    /// Reads one session's pending turns and frames them as one turn, in the order they
    /// were sent whichever inbox or home each is in, with the transport that types it; `None` when no
    /// turn is due. Notify and mute messages are delivered as they are pulled. It reads only that
    /// session's inboxes and records, and changes nothing delivery holds, so sessions' turns are
    /// prepared concurrently.
    async fn prepare_turn(&self, holder: &Holder) -> Result<Option<PreparedTurn>, String> {
        let inboxes: BTreeSet<Address> =
            holder.inboxes.iter().filter(|inbox| self.bound.contains(&((*inbox).clone(), holder.consumer.clone()))).cloned().collect();
        let Due { mut turns, mut held } = self
            .primitives
            .waiting_for(&holder.consumer, &inboxes, &delivery_rules(), &self.held.names(), |session| self.unsettled.contains_key(session))
            .instrument(info_span!("message_delivery.pending"))
            .await?;
        // A waiting turn is still to be taken up: nothing supersedes it.
        held.retain(|message| !self.held_turns.iter().any(|turn| turn.waiting && turn.carries(&message.name)));
        // A launch being torn down takes no turn: its messages wait for the next.
        if turns.is_empty() || self.ending(&holder.consumer.id)? {
            return Ok(None);
        }
        let why = if self.starting.contains_key(holder.launch.session()) {
            Some("waiting for its crew's launch to begin its brief: a harness drops what is typed before")
        } else if self.prompted.contains(holder.launch.session()) {
            Some("waiting for a person to answer the permission prompt at its crew's terminal")
        } else {
            None
        };
        if let Some(why) = why {
            let waiting = turns.iter().map(|waiting| (waiting.message.clone(), why.to_owned()));
            self.primitives.hold_back(&holder.consumer.id, waiting.collect());
            return Ok(None);
        }
        // A turn sent before its vessel was taken up again has its credentials first (#5559).
        let environment = match &holder.launch {
            HeldLaunch::Terminal { launch, .. } => &launch.environment,
            HeldLaunch::Feeder(launch) => &launch.environment,
        };
        self.state.credential_events.deliver_owed(environment).await?;
        // Framing reads the records the turns' headers name: only once a turn is due.
        let mut records = flotilla_engine_messages::FramingRecords::empty(&self.namespace);
        let (roles, mut turns, headers) = async {
            let roles = self.primitives.roles(&self.namespace).await?;
            if let HeldLaunch::Terminal { launch, .. } = &holder.launch {
                let (closed, mut left) = self.close_doubted(launch, false, &turns).await?;
                if turns.iter().any(|waiting| *waiting.message.home != *self.primitives.home()) && unrecorded(launch).is_none() {
                    if let Some(why) = unfollowed(&self.state, launch).await? {
                        for waiting in turns.iter().filter(|waiting| *waiting.message.home != *self.primitives.home()) {
                            left.entry(waiting.message.clone()).or_insert_with(|| {
                                let host = self.primitives.host_named(&waiting.message.home);
                                format!("waiting for a launch of its crew that can confirm it: it is stored on host {host}, and {why}")
                            });
                        }
                    }
                }
                turns.retain(|waiting| !closed.contains(&waiting.message) && !left.contains_key(&waiting.message));
                self.primitives.hold_back(&holder.consumer.id, left);
            }
            let headers = self.headers(&turns, &roles, &mut records).await?;
            Ok::<_, String>((roles, turns, headers))
        }
        .instrument(info_span!("message_delivery.frame"))
        .await?;
        let mut texts: Vec<_> = turns.iter().zip(&headers).map(|(waiting, header)| turn_text(waiting, header)).collect();
        let mut due: Vec<_> = turns
            .iter()
            .zip(headers)
            .filter_map(|(waiting, header)| match header {
                Ok(header) => Some((waiting.message.name.to_string(), header)),
                Err(error) => {
                    debug!(message_id = %waiting.message.name, %error, "framing an engine turn without its old spelling");
                    None
                }
            })
            .collect();
        // What an earlier daemon typed and the launch took up is received, though the hook that said so
        // was lost; it is never offered again to find out.
        if let HeldLaunch::Terminal { launch, .. } = &holder.launch {
            if launch.requested_at < self.started_at {
                let doubted: Vec<_> = (0..turns.len()).filter(|index| sent_at(&turns[*index]) < self.started_at).collect();
                let typed =
                    |index: &usize| typed_prompt::Carriable { text: texts[*index].clone(), sent: sent_at(&turns[*index]), waits: true };
                let typed: Vec<_> = doubted.iter().map(typed).collect();
                let read = taken_up_so_far(&self.state, launch, &typed).instrument(info_span!("message_delivery.taken_up")).await;
                // While it cannot be read, those sent since are offered without them.
                let taken = match read {
                    Ok(taken) => Some(taken),
                    Err(error) if doubted.len() == turns.len() => return Err(error),
                    Err(error) => {
                        debug!(session = %holder.consumer.id, %error, "what a launch took up of its earlier messages cannot be read yet");
                        None
                    }
                };
                // From the last, so the indexes before it stand.
                for (nth, index) in doubted.into_iter().enumerate().rev() {
                    let received = taken.as_ref().map(|taken| taken.contains(&nth));
                    if received == Some(false) {
                        continue;
                    }
                    texts.remove(index);
                    let waiting = turns.remove(index);
                    due.retain(|(name, _)| *waiting.message.name != **name);
                    if received == Some(true) {
                        self.receive_shown(&holder.consumer, &waiting.message).await?;
                    }
                }
            }
        }
        if turns.is_empty() {
            return Ok(None);
        }
        // A turn an earlier daemon typed is offered again as it was, so its key tells the pool.
        let (mut untyped, mut asks, mut in_transcript) = (None, None, None);
        let mut carried = Vec::new();
        if let HeldLaunch::Terminal { launch, .. } = &holder.launch {
            if launch.requested_at < self.started_at && !self.untyped.contains(&launch.name) {
                carried = self.carriable(holder, &inboxes, &turns, &roles, &mut records).await?;
                let typings = typings(&self.state, launch, &shown(&carried)).instrument(info_span!("message_delivery.typings")).await?;
                // One it does not show may have been typed all the same, just before that daemon ended.
                asks = Some(matches!(typings, Typings::None));
                untyped = (!matches!(typings, Typings::Unknown)).then(|| launch.name.clone());
                match typings {
                    Typings::Together(together) => in_transcript = Some(together),
                    Typings::Queued => {}
                    Typings::None | Typings::Unknown => {
                        let (closed, left) = self.close_doubted(launch, true, &turns).await?;
                        let gone = |message: &MessageRef| closed.contains(message) || left.contains_key(message);
                        (turns, texts) = turns.into_iter().zip(texts).filter(|(waiting, _)| !gone(&waiting.message)).unzip();
                        carried.retain(|carried| !gone(&carried.message.message.message));
                        if !left.is_empty() {
                            self.primitives.hold_back(&holder.consumer.id, left);
                        }
                    }
                }
            }
        }
        if turns.is_empty() {
            return Ok(None);
        }
        let channel = async {
            Ok::<_, String>(match &holder.launch {
                HeldLaunch::Terminal { launch, .. } => {
                    let runtime = TerminalControllerRuntime { state: Arc::clone(&self.state) };
                    Channel::Keystroke { pool: runtime.pool_for_launch(launch).await?, adapter: runtime.adapter_for_launch(launch).await? }
                }
                HeldLaunch::Feeder(launch) => super::fearnought::channel(&self.state, launch).await.unwrap_or_else(Channel::Refused),
            })
        }
        .instrument(info_span!("message_delivery.transport"))
        .await?;
        let mut offer = Offer { channel, again: None, kept: (0..turns.len()).collect(), waits: None, searched: None, cleared: Vec::new() };
        // A transcript may have a prompt's text, which others may share; the pool has its identity.
        let mut all_wait = true;
        if let Some(ended) = asks {
            let typed = match &offer.channel {
                Channel::Keystroke { pool, .. } => {
                    let names: Vec<_> = carried.iter().map(|carried| carried.message.message.message.name.to_string()).collect();
                    typed_together(&**pool, holder.launch.delivery_key(), &names, &waited(&carried), in_transcript, ended).await?
                }
                _ => {
                    untyped = None;
                    None
                }
            };
            if let Some(typed) = typed {
                // The rest are given behind it, and may be of another.
                untyped = None;
                all_wait = typed.iter().all(|index| carried[*index].message.waits);
                turns = typed.iter().map(|index| carried[*index].message.message.clone()).collect();
                texts = typed.iter().map(|index| carried[*index].text.clone()).collect();
                offer.kept = (0..turns.len()).collect();
            }
        }
        if let HeldLaunch::Feeder(launch) = &holder.launch {
            let carried = self.carriable(holder, &inboxes, &turns, &roles, &mut records).await?;
            offer = self.offer_once(launch, &holder.consumer.id, &turns, &texts, &carried, offer.channel).await;
            // Each message says why it waits, until its crew can be given it.
            let left = |index: &usize| matches!(offer.channel, Channel::Refused(_)) || !offer.kept.contains(index);
            let why = match &offer.channel {
                Channel::Refused(why) => Some(why.as_str()),
                _ => offer.waits,
            };
            let left = why.map(|why| (0..turns.len()).filter(left).map(|index| (turns[index].message.clone(), why.to_owned())).collect());
            self.primitives.hold_back(&holder.consumer.id, left.unwrap_or_default());
        }
        let Offer { channel, again, kept, searched, cleared, .. } = offer;
        let members: Vec<_> = kept.iter().map(|index| turns[*index].message.clone()).collect();
        due.retain(|(name, _)| members.iter().any(|message| *message.name == **name));
        let text = kept.iter().map(|index| texts[*index].as_str()).collect::<Vec<_>>().join("\n\n");
        Ok(Some(PreparedTurn { members, all_wait, text, due, held, untyped, roles, records, channel, again, searched, cleared }))
    }

    /// Which of `turns`, due to feeder launch `launch` and typed as `texts`, are offered on `channel`
    /// now, so that none is given twice (#5561). Where one of them may have been given already, by an
    /// earlier daemon, to an earlier launch or in a turn never answered for, the server and its thread
    /// say: a turn given, or not answered for, is offered again as the same turn, alone. An older
    /// server lists no turn its thread does not show, so what it may have waits: until the thread shows
    /// it, or, sent by an earlier daemon, until its agent is idle.
    async fn offer_once(
        &self,
        launch: &flotilla_resources::feeder_records::FeederRecord,
        session: &str,
        turns: &[Waiting],
        texts: &[String],
        carried: &[Carried],
        channel: Channel,
    ) -> Offer {
        let offer = Offer { channel, again: None, kept: (0..turns.len()).collect(), waits: None, searched: None, cleared: Vec::new() };
        let Channel::Fearnought { socket, thread, .. } = &offer.channel else { return offer };
        let (socket, thread) = (socket.clone(), thread.clone());
        self.once(launch, session, (turns, texts), carried, (&socket, &thread), offer).await.unwrap_or_else(|error| Offer {
            channel: Channel::Refused(format!("what its thread was given is not known: {error}")),
            again: None,
            kept: (0..turns.len()).collect(),
            waits: None,
            searched: None,
            cleared: Vec::new(),
        })
    }

    async fn once(
        &self,
        launch: &flotilla_resources::feeder_records::FeederRecord,
        session: &str,
        (turns, texts): (&[Waiting], &[String]),
        carried: &[Carried],
        (socket, thread): (&std::path::Path, &str),
        offer: Offer,
    ) -> Result<Offer, String> {
        let known = Asked::default();
        let asked = self.asked.get(session).unwrap_or(&known);
        let due: Vec<_> = turns.iter().map(|waiting| waiting.message.name.to_string()).zip(texts.iter().cloned()).collect();
        let unanswered: BTreeSet<&String> = asked.unanswered.iter().flatten().collect();
        // One wrongly doubted costs a read of its thread; one wrongly not is given twice.
        let by = |at: chrono::DateTime<Utc>, then: chrono::DateTime<Utc>| at <= then + CLOCKS_APART;
        let restarted = |index: usize| by(launch.requested_at, self.started_at) && by(sent_at(&turns[index]), self.started_at);
        let doubted: Vec<usize> = (0..turns.len())
            .filter(|index| !unanswered.contains(&due[*index].0) && !asked.cleared.contains(&due[*index].0))
            .filter(|index| restarted(*index) || by(sent_at(&turns[*index]), launch.requested_at))
            .collect();
        // Those not answered for, by their own messages though one was withdrawn since.
        let tried = asked.unanswered.iter().map(|turn| {
            let kept: Vec<usize> = (0..due.len()).filter(|index| turn.contains(&due[*index].0)).collect();
            (run_id(turn), kept.len() == turn.len(), kept)
        });
        let tried: Vec<_> = tried.filter(|(_, _, kept)| !kept.is_empty()).collect();
        if tried.is_empty() && doubted.is_empty() {
            return Ok(offer);
        }
        let again = |id: String, shown: bool, kept: Vec<usize>, offer: Offer| {
            info!(%session, messages = ?kept.iter().map(|index| &due[*index].0).collect::<Vec<_>>(), id, shown, "a turn offered before");
            Ok(Offer { again: Some(Again { id, shown }), kept, ..offer })
        };
        // Before the thread, so a prompt shown meanwhile is in one or both.
        let unshown = super::fearnought::unshown(socket, thread).await?;
        if let Some((id, _, kept)) = tried.iter().find(|(id, ..)| unshown.as_ref().is_some_and(|unshown| unshown.lists(id))) {
            return again(id.clone(), false, kept.clone(), offer);
        }
        let page = |before| super::fearnought::page(socket, thread, before);
        let mut offer = offer;
        if !tried.is_empty() {
            let ids: Vec<String> = tried.iter().map(|(id, ..)| id.clone()).collect();
            let (found, next) = given_turns::newest(page, &ids, asked.searched).await?;
            if let Some((id, _, kept)) = tried.iter().find(|(id, ..)| Some(id) == found.as_ref()) {
                return again(id.clone(), true, kept.clone(), offer);
            }
            offer.searched = Some(next);
            // One the server does not know may be on its way there still, so it goes under the same id.
            if let Some((id, _, kept)) = tried.iter().find(|(_, whole, _)| *whole && unshown.is_some()) {
                return again(id.clone(), false, kept.clone(), offer);
            }
        }
        // The rest by the messages a turn carried, which only the whole thread can say: an older server's
        // may have one queued while its agent is busy, so its thread is read once the agent is idle.
        let busy = unshown.is_none() && doubted.iter().any(|index| restarted(*index)) && !given_turns::idle(page).await?;
        if !doubted.is_empty() && !busy {
            let sent: Vec<_> =
                carried.iter().map(|carried| (carried.message.message.message.name.to_string(), carried.text.clone())).collect();
            let waited = waited(carried);
            let given = |prompts: &[given_turns::Prompt]| {
                let (id, held) = given_turns::turn(prompts, &sent, turns_of(&waited), |index| waited[index].waits)?;
                let held: BTreeSet<&String> = held.iter().map(|index| &sent[*index].0).collect();
                Some((id, (0..due.len()).filter(|index| held.contains(&due[*index].0)).collect::<Vec<_>>()))
            };
            let listed = unshown.as_ref().and_then(|unshown| given(&unshown.messages));
            if let Some((id, kept)) = listed {
                return again(id, false, kept, offer);
            }
            if let Some((id, kept)) = given(&given_turns::shown(page).await?) {
                return again(id, true, kept, offer);
            }
            offer.cleared = doubted.iter().map(|index| due[*index].0.clone()).collect();
        }
        if unshown.is_none() {
            let waits = |index: &usize| unanswered.contains(&due[*index].0) || (busy && doubted.contains(index));
            offer.kept.retain(|index| !waits(index));
            offer.waits = Some(OLDER_SERVER);
            if offer.kept.is_empty() {
                offer.kept = (0..turns.len()).collect();
                offer.channel = Channel::Refused(OLDER_SERVER.into());
            }
        }
        Ok(offer)
    }

    /// Types prepared turn `prepared` into session `name`'s holder, through the same terminal
    /// reservation every other turn takes, after dropping the held system turns it supersedes:
    /// whether it started. A session with a turn in flight starts none.
    async fn start_prepared(&mut self, name: &str, prepared: PreparedTurn) -> Result<bool, String> {
        let PreparedTurn { members, all_wait, text, due, held, untyped, roles, mut records, channel, again, searched, cleared } = prepared;
        self.untyped.extend(untyped);
        let Some(holder) = self.holders.get(name) else { return Ok(false) };
        if searched.is_some() || !cleared.is_empty() {
            let asked = self.asked.entry(holder.consumer.id.to_string()).or_default();
            asked.searched = searched.unwrap_or(asked.searched);
            asked.cleared.extend(cleared);
        }
        if self.inflight.contains_key(holder.launch.delivery_key()) {
            return Ok(false);
        }
        self.supersede_held_system_turns(&due, held, &roles, &mut records).await?;
        let Some(holder) = self.holders.get(name) else { return Ok(false) };
        let agent = self.state.daemon.lifecycle_reads().agent_sessions()?.read(&holder.consumer.id, None)?;
        let mut deliveries = self.state.terminal_deliveries.lock().expect("terminal deliveries lock poisoned");
        let key = holder.launch.delivery_key().to_owned();
        if deliveries.contains_key(&key) {
            return Ok(false);
        }
        let typed = text.clone();
        let submitted_at = self.state.daemon.clock().now();
        let briefed = match &holder.launch {
            HeldLaunch::Terminal { launch, .. } => Some(launch.requested_at),
            HeldLaunch::Feeder(_) => None,
        };
        // One whose write went unanswered may never have reached the agent.
        let waiting = self.held_turns.iter().filter(|turn| turn.consumer.id == holder.consumer.id && !turn.unanswered);
        let waiting = waiting.map(|turn| turn.submission.prompt).max();
        let facts = self.state.daemon.crew_progress();
        let hooked = matches!(&holder.launch, HeldLaunch::Terminal { launch, .. } if hooked(launch));
        let submission = facts.get(&holder.consumer.id).submission(
            agent.as_ref(),
            submitted_at,
            briefed,
            waiting,
            facts.typed(&holder.consumer.id, &[&text, &flotilla_messaging::without_endings(&text)]),
        );
        let typed_members: Vec<String> = members.iter().map(|message| message.name.to_string()).collect();
        let lost = self.lost.get(&holder.consumer.id.to_string());
        let hold_over = lost.is_some_and(|lost| typed_members.iter().all(|message| lost.contains(message)));
        let stop = tokio_util::sync::CancellationToken::new();
        let teardown = stop.clone();
        let trace_spans: Vec<_> = typed_members.iter().map(|message| flotilla_tracing::queued_span(message, "attempt")).collect();
        let primary_span = trace_spans.first().cloned().unwrap_or_else(tracing::Span::none);
        // A finished turn wakes a pass to record its receipts.
        let finished = FinishedTurn(Arc::clone(&self.wake));
        let drafts = Arc::clone(&self.state.composer_drafts);
        let (runs, taken) = (Arc::clone(&self.state), Arc::<AtomicBool>::default());
        let taking = Arc::clone(&taken);
        let session = key.clone();
        let (prompt, taken) = match &holder.launch {
            HeldLaunch::Terminal { launch, .. } => {
                let held = self.held_turns.iter().filter(|turn| turn.consumer.id == holder.consumer.id);
                let held = held.filter_map(|turn| turn.prompt.as_ref().or(turn.shown.as_ref()));
                (TypedPrompt::new(&self.state, launch, &text, held, self.evidence_wake()), None)
            }
            HeldLaunch::Feeder(_) => (None, Some(taken)),
        };
        let typing = prompt.clone();
        let (prompt, shown) = if prompt.as_ref().is_some_and(|prompt| prompt.alone()) { (prompt, None) } else { (None, prompt) };
        let task = tokio::spawn(flotilla_schema::reads::inherit(
            async move {
                let _finished = finished;
                // Keep every member's attempt open for the shared transport call.
                let _trace_spans = trace_spans;
                for span in &_trace_spans {
                    span.in_scope(|| tracing::info!("message transport attempt"));
                }
                // Teardown stops a turn not yet typed; once typed, it runs to its confirmation.
                if teardown.is_cancelled() {
                    return Ok(TerminalDeliveryOutcome::Deferred("teardown stopped the turn before it was typed; no input sent".into()));
                }
                match channel {
                    Channel::Keystroke { pool, adapter } => {
                        let typed =
                            Typed { text: &typed, messages: &typed_members, prompt: typing.as_deref(), hold_over, hooked, all_wait };
                        type_turn(&*pool, &drafts, adapter.as_deref(), &session, typed, submitted_at).await
                    }
                    // The server answers once the feeder took the run: it is confirmed then.
                    Channel::Fearnought { socket, thread, mode } => {
                        let id = again.as_ref().map_or_else(|| run_id(&typed_members), |again| again.id.clone());
                        let runs = (&runs.feeder_runs, taking);
                        Ok(super::fearnought::run_turn(runs, &socket, &thread, &id, &typed, mode, again).await)
                    }
                    Channel::Refused(why) => Ok(TerminalDeliveryOutcome::Deferred(why)),
                }
            }
            .instrument(primary_span),
        ));
        deliveries.insert(key.clone(), PendingTerminalDelivery { task, engine_turn: EngineTurn::new(stop) });
        let consumer = holder.consumer.clone();
        drop(deliveries);
        self.inflight.insert(
            key,
            InFlight {
                consumer,
                members,
                submission,
                confirmed: false,
                waiting: false,
                unanswered: false,
                prompt,
                shown,
                hooked,
                before: false,
                taken,
            },
        );
        Ok(true)
    }
}

/// How many sessions' turns one pass prepares at once: each preparation awaits its session's
/// pending reads, message loads and framing, off the async workers, and typing itself runs in a
/// task of its own per session.
const TURN_STARTS: usize = 16;

/// One session's due messages framed as one turn, and the transport that types it.
struct PreparedTurn {
    /// Where an earlier daemon typed it, those it carried then, whatever became of them.
    members: Vec<MessageRef>,
    /// Whether all its messages wait still.
    all_wait: bool,
    text: String,
    /// The due messages' headers, for the held system turns an operator turn supersedes.
    due: Vec<(String, TurnHeader)>,
    /// The session's messages typed earlier and held.
    held: Vec<MessageRef>,
    /// Its launch, where its transcript was read and holds none of the messages due.
    untyped: Option<String>,
    roles: flotilla_engine_messages::roles::FleetRoles,
    records: flotilla_engine_messages::FramingRecords,
    channel: Channel,
    again: Option<Again>,
    searched: Option<u64>,
    cleared: Vec<String>,
}

/// What of a session's due turns is offered, on which channel, and as which turn where it was offered
/// before.
struct Offer {
    channel: Channel,
    again: Option<Again>,
    kept: Vec<usize>,
    /// Why the others wait, where it is not for the turn offered now.
    waits: Option<&'static str>,
    /// How far the thread was read for turns not answered for: see [`Asked`].
    searched: Option<u64>,
    /// The messages the thread was read for and had not been given.
    cleared: Vec<String>,
}

/// How far apart the clocks may be that say when a message was sent, a launch requested and a daemon
/// started: each may be another host's, or the same one's before it was set.
pub(super) const CLOCKS_APART: chrono::TimeDelta = chrono::TimeDelta::minutes(1);

/// Why a turn that an older server's agent may have waits.
const OLDER_SERVER: &str = "its Fearnought server is an older one, which cannot say whether the agent was given them already: they are \
                            not given again unless it is known that they were not";

/// The live way a turn reaches its session, from what the session runs: a terminal is typed into,
/// and a feeder that takes input is given a run.
pub(super) enum Channel {
    Keystroke {
        pool: Arc<dyn flotilla_terminal::TerminalPool>,
        adapter: Option<Arc<dyn flotilla_agent::adapter::AgentAdapter>>,
    },
    Fearnought {
        socket: std::path::PathBuf,
        thread: String,
        mode: Option<&'static str>,
    },
    /// There is none now, for this reason.
    Refused(String),
}

/// How many times one pass retypes a turn judged lost under a new key before it gives up.
const RETYPE_LIMIT: usize = 4;

/// A turn's key: the identity of the messages it carries, as a pool records it (1 to 256 bytes).
pub(super) fn turn_key(members: &[String]) -> String {
    format!("turn:{:x}", turn_digest(members))
}

/// The id a feeder is given a turn under: its messages' identity too, as a UUID, since Claude Code
/// keeps no other id in its session log, where a resumed thread reads its prompts' ids from.
pub(super) fn run_id(members: &[String]) -> String {
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&turn_digest(members)[..16]);
    uuid::Builder::from_random_bytes(bytes).into_uuid().to_string()
}

fn turn_digest(members: &[String]) -> impl std::ops::Deref<Target = [u8]> + std::fmt::LowerHex {
    use sha2::Digest;
    let mut digest = sha2::Sha256::new();
    for message in members {
        digest.update(message.as_bytes());
        digest.update(b"\n");
    }
    digest.finalize()
}

/// `at` as the store keeps a time.
fn to_the_millisecond(at: chrono::DateTime<Utc>) -> chrono::DateTime<Utc> {
    chrono::DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or(at)
}

/// When a pending message was sent: its state is as old as it is.
fn sent_at(waiting: &Waiting) -> chrono::DateTime<Utc> {
    flotilla_engine_messages::view::since(&waiting.resource)
}

/// What is typed of `waiting`, whose turn header is `header` where it could be spelled.
fn turn_text(waiting: &Waiting, header: &Result<TurnHeader, String>) -> String {
    match header {
        Ok(header) => flotilla_messaging::frame_turn(header),
        Err(_) => flotilla_messaging::frame_turn(&flotilla_engine_messages::view::unspelled_turn_header(&waiting.resource)),
    }
}

/// A turn to type.
pub(super) struct Typed<'a> {
    pub(super) text: &'a str,
    /// The messages it carries, whose identity keys it.
    pub(super) messages: &'a [String],
    pub(super) prompt: Option<&'a TypedPrompt>,
    /// Whether this daemon held it until its hold ran out: the pool's own time for it is later.
    pub(super) hold_over: bool,
    /// Whether its harness has prompt hooks, which tell what its agent takes up.
    pub(super) hooked: bool,
    /// Whether all its messages wait still: lost, one that carries others is not typed again as it was.
    pub(super) all_wait: bool,
}

/// Whether the harness `launch` runs has hooks that say when its agent takes a prompt up.
fn hooked(launch: &TerminalRecord) -> bool {
    launch.agent().is_some_and(|agent| {
        flotilla_agent::parser_for_harness(&agent.adapter).is_ok()
            || flotilla_protocol::agent_choice::session_logs(&agent.adapter).is_some_and(|logs| logs.records_prompts())
    })
}

/// When the hold of a turn held from now runs out.
fn hold_from_now() -> tokio::time::Instant {
    tokio::time::Instant::now() + flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR.to_std().expect("positive hold bound")
}

/// `messages` as a transcript is read for them.
fn shown(messages: &[Carried]) -> Vec<typed_prompt::Carriable> {
    let shown = |carried: &Carried| typed_prompt::Carriable {
        text: carried.text.clone(),
        sent: carried.message.sent,
        waits: carried.message.waits,
    };
    messages.iter().map(shown).collect()
}

/// A message that a turn an earlier daemon typed may have carried, as it was typed.
struct Carried {
    message: Carriable,
    text: String,
}

/// When a message waited, and whether it does still.
#[derive(Clone, Copy)]
pub(super) struct Waited {
    pub(super) sent: chrono::DateTime<Utc>,
    pub(super) until: Option<chrono::DateTime<Utc>>,
    pub(super) waits: bool,
}

fn waited(messages: &[Carried]) -> Vec<Waited> {
    let waited = |Carriable { sent, until, waits, .. }: &Carriable| Waited { sent: *sent, until: *until, waits: *waits };
    messages.iter().map(|carried| waited(&carried.message)).collect()
}

/// Each turn that may have been typed of `messages`, by their indexes: all that waited at one time, or
/// all but the first of them, which an earlier turn carried. Only those with one that waits still. A
/// message that has not ended and is not due now may have been withheld then too, so each is tried
/// first without those.
pub(super) fn turns_of(messages: &[Waited]) -> impl Iterator<Item = Vec<usize>> + '_ {
    let all: Vec<usize> = (0..messages.len()).collect();
    let known: Vec<usize> = all.iter().copied().filter(|index| messages[*index].waits || messages[*index].until.is_some()).collect();
    let among = if known.len() == all.len() { vec![all] } else { vec![known, all] };
    let mut seen = BTreeSet::new();
    let turns = among.into_iter().flat_map(move |among| {
        let ranges = (0..among.len()).flat_map({
            let count = among.len();
            move |first| (first..count).rev().map(move |last| (first, last))
        });
        ranges.flat_map(move |(first, last)| at_one_time(messages, &among[first..=last], among.get(last + 1).copied()))
    });
    turns.filter(move |turn| turn.iter().any(|index| messages[*index].waits) && seen.insert(turn.clone()))
}

/// Those of `range` that waited as the last of them was sent; then without each that ended before
/// `next` was sent, which may have done so before the turn was typed.
fn at_one_time(messages: &[Waited], range: &[usize], next: Option<usize>) -> Vec<Vec<usize>> {
    let Some(last) = range.last() else { return Vec::new() };
    let last = messages[*last].sent;
    let mut waited: Vec<usize> = range.iter().copied().filter(|index| messages[*index].until.is_none_or(|until| until >= last)).collect();
    let next = next.map(|next| messages[next].sent);
    let mut ends: Vec<_> = waited.iter().filter_map(|index| Some((messages[*index].until?, *index))).collect();
    ends.retain(|(until, _)| next.is_none_or(|next| *until <= next));
    ends.sort_unstable();
    let mut turns = vec![waited.clone()];
    for (_, ended) in ends {
        waited.retain(|index| *index != ended);
        turns.push(waited.clone());
    }
    turns
}

/// Which of messages `names` the pool accepted in `session` as one turn: `shown`, where that is it, as
/// its transcript has it. The pool knows a turn by all it carried, whatever became of them since. Where
/// `ended`, only turns with a message that ended are asked for: any other is known as it is typed.
pub(super) async fn typed_together(
    pool: &dyn flotilla_terminal::TerminalPool,
    session: &str,
    names: &[String],
    messages: &[Waited],
    shown: Option<Vec<usize>>,
    ended: bool,
) -> Result<Option<Vec<usize>>, String> {
    let accepted = async |turn: &[usize]| {
        let members: Vec<String> = turn.iter().map(|index| names[*index].clone()).collect();
        pool.accepted(session, &turn_key(&members)).await
    };
    let all_wait = |turn: &[usize]| turn.iter().all(|index| messages[*index].waits);
    for turn in shown.into_iter().chain(turns_of(messages)).filter(|turn| !(ended && all_wait(turn))) {
        let Some(at) = accepted(&turn).await? else { continue };
        if all_wait(&turn) {
            return Ok(Some(turn));
        }
        // Lost, it may have been typed again without those that ended.
        let mut newest = (at, turn.clone());
        for later in turns_of(messages).filter(|later| all_wait(later) && later.iter().any(|index| turn.contains(index))) {
            if let Some(at) = accepted(&later).await?.filter(|at| *at > newest.0) {
                newest = (at, later);
            }
        }
        return Ok(Some(newest.1));
    }
    Ok(None)
}

/// Types `turn`, keyed by the identity of its messages, into `session` at `now`. The pool
/// writes nothing for a key it already accepted: a turn this daemon forgot it typed, across a
/// restart, is not typed twice. One typed so long ago that its hold has run out was judged lost;
/// it is retyped under a key naming when it was first accepted, unless its harness records its
/// prompts and the transcript cannot be read or holds this one. Where its agent's hooks or a transcript
/// of the prompts taken up tell of it, one an earlier daemon typed is not judged lost: only one this
/// daemon typed, held until its hold ran out, and that no turn under way may be ahead of. Either way the repeat is logged at info, naming the turn's `messages` and the session, since the pool itself writes nothing for it.
pub(super) async fn type_turn(
    pool: &dyn flotilla_terminal::TerminalPool,
    drafts: &flotilla_terminal::drafts::ComposerDrafts,
    adapter: Option<&dyn flotilla_agent::adapter::AgentAdapter>,
    session: &str,
    turn: Typed<'_>,
    now: chrono::DateTime<Utc>,
) -> Result<TerminalDeliveryOutcome, String> {
    let Typed { text, messages, prompt, hold_over, hooked, all_wait } = turn;
    let alone = prompt.is_some_and(TypedPrompt::alone);
    if let Some(prompt) = prompt {
        prompt.typing().await?;
    }
    let identity = turn_key(messages);
    let mut key = identity.clone();
    for _ in 0..RETYPE_LIMIT {
        let outcome = match alone {
            true => submit(pool, drafts, session, text, &key).await?,
            false => submit_and_confirm(pool, drafts, adapter, session, text, &key).await?,
        };
        let TerminalDeliveryOutcome::AlreadyTyped { at_unix_ms } = outcome else { return Ok(outcome) };
        let first_accepted = i64::try_from(at_unix_ms).ok().and_then(chrono::DateTime::<Utc>::from_timestamp_millis);
        let lost = match prompt {
            Some(prompt) => prompt.typed_before(first_accepted).await,
            None => true,
        };
        let behind = prompt.is_some_and(|prompt| !alone && prompt.busy());
        // One an earlier daemon typed may still wait, however long ago that was: with its agent's hooks or
        // a transcript to follow it by, it is held here, and not typed again (#5496).
        let followed = !alone && (hooked || prompt.is_some_and(|prompt| !prompt.absent()));
        if !lost || behind || !(hold_over || (!followed && hold_ran_out(at_unix_ms, now))) {
            info!(
                %session, ?messages, %key, ?first_accepted,
                "a keyed turn repeat: the pool accepted this turn before and wrote nothing now"
            );
            return Ok(outcome);
        }
        let again = format!("{identity}@{at_unix_ms}");
        if !all_wait && pool.accepted(session, &again).await?.is_none() {
            info!(%session, ?messages, %key, ?first_accepted, "a turn typed before was lost, and some of its messages no longer wait");
            return Ok(TerminalDeliveryOutcome::Lost);
        }
        info!(
            %session, ?messages, %key, ?first_accepted,
            "a keyed turn repeat whose hold ran out: judged lost, it is retyped under a new key"
        );
        key = again;
    }
    Err(format!("turn {identity} was judged lost {RETYPE_LIMIT} times over; it is left pending"))
}

/// Whether a turn first accepted at `at_unix_ms` has outlived its hold by `now`: it was typed,
/// never confirmed, and judged lost.
fn hold_ran_out(at_unix_ms: u64, now: chrono::DateTime<Utc>) -> bool {
    let at = i64::try_from(at_unix_ms).ok().and_then(chrono::DateTime::<Utc>::from_timestamp_millis);
    at.is_some_and(|at| at + flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR <= now)
}

/// Wakes delivery when a turn's task ends, however it ends.
struct FinishedTurn(Arc<tokio::sync::Notify>);

impl Drop for FinishedTurn {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

/// Whether an expiry waits to hear from `home`.
fn awaited(awaiting: &std::sync::Mutex<BTreeSet<String>>, home: &str) -> bool {
    awaiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(home)
}

/// The engine kinds whose commits delivery reads, by the steps that read them.
struct DeliveryKinds {
    /// The fleet roles: who delivery waits for, routes to and binds.
    roles: BTreeSet<flotilla_schema::KindCode>,
    /// The person roles projects declare.
    people: BTreeSet<flotilla_schema::KindCode>,
    /// Messages and the senders' awaiting records: what is open and pending.
    open: BTreeSet<flotilla_schema::KindCode>,
    /// The senders' awaiting records, whose deadlines expire them.
    awaiting: BTreeSet<flotilla_schema::KindCode>,
    /// The consumer records that hold receipts.
    receipts: BTreeSet<flotilla_schema::KindCode>,
    /// The AgentSessions, whose work confirms a held turn.
    agents: BTreeSet<flotilla_schema::KindCode>,
    /// The session launches, whose completion confirms a held Codex turn.
    sessions: BTreeSet<flotilla_schema::KindCode>,
    /// The session, vessel and convoy launches role routing reads.
    routing: BTreeSet<flotilla_schema::KindCode>,
    /// The environments, whose ends settle the launches that wait for them.
    environments: BTreeSet<flotilla_schema::KindCode>,
    /// The convoys whose ends withdraw messages pending to their seats, and the records the
    /// conditions read, those a convoy's phases are composed from among them.
    conditions: BTreeSet<flotilla_schema::KindCode>,
}

impl DeliveryKinds {
    fn of(reads: &dyn flotilla_resources::lifecycle_reads::LifecycleReads) -> Self {
        use flotilla_provisioning::stored::{
            artifact::ArtifactRecord, definition::FleetDesignationDefinition, forge_observation, project::ProjectDefinition,
        };
        use flotilla_schema::Kind;
        use flotilla_state_machines::{
            machines::{
                agent_session::AgentSession, awaiting_reply::AwaitingReply, convoy::Convoy, message::Message, person::Person,
                service::Service,
            },
            Resource,
        };
        let sessions: BTreeSet<_> = crew_sessions::codes(reads).unwrap_or_default().into_iter().collect();
        let mut routing = sessions.clone();
        routing.insert(Resource::<Convoy>::CODE);
        routing.extend(reads.vessels().map(|vessels| vessels.codes()).unwrap_or_default());
        let mut conditions = routing.clone();
        conditions.extend([forge_observation::ChangeRequestRecord::CODE, forge_observation::IssueRecord::CODE, ArtifactRecord::CODE]);
        Self {
            roles: BTreeSet::from([FleetDesignationDefinition::CODE]),
            people: BTreeSet::from([ProjectDefinition::CODE]),
            open: BTreeSet::from([Resource::<Message>::CODE, Resource::<AwaitingReply>::CODE]),
            awaiting: BTreeSet::from([Resource::<AwaitingReply>::CODE]),
            receipts: BTreeSet::from([Resource::<AgentSession>::CODE, Resource::<Person>::CODE, Resource::<Service>::CODE]),
            agents: BTreeSet::from([Resource::<AgentSession>::CODE]),
            sessions,
            routing,
            environments: reads.environments().map(|environments| environments.codes()).unwrap_or_default().into_iter().collect(),
            conditions,
        }
    }

    /// Every kind delivery reads.
    fn read(&self) -> BTreeSet<flotilla_schema::KindCode> {
        let read = [&self.roles, &self.people, &self.open, &self.receipts, &self.routing, &self.environments, &self.conditions];
        read.into_iter().flatten().copied().collect()
    }
}

/// The engine's cursors over the records role routing reads, each read at a pass.
struct RoutingFollowers {
    sessions: Option<Box<dyn ChangeCursor<flotilla_resources::lifecycle_reads::RecordChange>>>,
    convoys: Option<Box<dyn ChangeCursor<flotilla_resources::lifecycle_reads::RecordChange>>>,
    vessels: Option<Box<dyn ChangeCursor<flotilla_resources::lifecycle_reads::RecordChange>>>,
}

impl RoutingFollowers {
    fn open(reads: &dyn flotilla_resources::lifecycle_reads::LifecycleReads) -> Self {
        Self {
            sessions: crew_sessions::cursor(reads).ok().flatten(),
            convoys: reads.convoys().ok().and_then(|convoys| convoys.cursor()),
            vessels: reads.vessels().ok().and_then(|vessels| vessels.cursor()),
        }
    }

    /// Whether each kind has its cursor.
    fn complete(&self) -> bool {
        self.sessions.is_some() && self.convoys.is_some() && self.vessels.is_some()
    }

    /// The changes since the last pass.
    fn pass(&mut self) -> Result<Vec<RoutingChange>, String> {
        let mut changes = Vec::new();
        if let Some(cursor) = &mut self.sessions {
            changes.extend(cursor.pass()?.into_iter().map(RoutingChange::Session));
        }
        if let Some(cursor) = &mut self.convoys {
            changes.extend(cursor.pass()?.into_iter().map(RoutingChange::Convoy));
        }
        if let Some(cursor) = &mut self.vessels {
            changes.extend(cursor.pass()?.into_iter().map(RoutingChange::Vessel));
        }
        Ok(changes)
    }
}
