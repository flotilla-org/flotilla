//! The Convoy controller (#4412): the convoy reconciler's passes run as their own policy on the
//! engine's shared [`Runner`].
//!
//! It never lists the kind and has no resync tick. A convoy is passed:
//!
//! - at the start, and at a rescan of this home's log: each launch homed here that has not
//!   retired, read from the Convoy home's memory;
//! - at a commit of its own record here;
//! - at a commit, followed in the same log ([`Policy::touches`]), of one of its vessels' launches,
//!   of a session launch held for one of its crews, or of a checkout held for it; every unretired
//!   launch here when another home's records are read afresh;
//! - at a commit of a record its home notes it reads: a change request or artifact its promises
//!   are observed from, and, while it waits for capacity, a vessel, environment or convoy on a
//!   host it waits on;
//! - when a wake from outside the log names it: a host it waits on changing, a message commit
//!   while it holds delivery on a crew turn, its leaf rows, an operator's reconcile-now;
//! - at the time its last pass asked to look again, and after a failed pass at a backoff that
//!   doubles from a second to a minute.
//!
//! Each pass's span names its cause: the first wake since its last pass began.
//!
//! A convoy is read by its key for each pass, and at most one pass of it runs at a time: a wake
//! during a pass passes it once more when it ends. At most [`PASSES`] passes run at once; the
//! rest wait their turn, in name order, so a burst of convoys does not crowd the store out from
//! under message delivery.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::ControlFlow,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_crew::convoy::{session_launch_convoy, ConvoyReconciler};
use flotilla_engine_convoys::convoys::Convoys;
use flotilla_engine_store::follow::Followed;
use flotilla_provisioning::engine::controller::{homed_here, Policy, Runner, Trigger};
use flotilla_resources::{
    checkout_records::CheckoutHolder,
    convoy_reads,
    convoy_records::{ConvoyMemory, ConvoyNotes},
    crew_sessions,
    host_records::HostRecords,
    lifecycle_reads::LifecycleReads,
    lifecycle_reads::RecordChange,
    unreadable::refused_by,
    Host, Resource, ResourceError,
};
use flotilla_schema::{reads::carry, Identity, KindCode, Timestamp};
use futures::{stream::BoxStream, StreamExt};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, info_span, warn, Instrument};

/// What reaches the Convoy controller from outside the log.
pub(super) enum ConvoyWake {
    /// These convoys, for this cause.
    Named(Vec<String>, &'static str),
    /// Every convoy: a follower missed what changed.
    Every(&'static str),
    /// A source of wakes stopped, for this reason: the controller ends, for its supervisor to
    /// start again.
    Lost(String),
}

/// How many convoy passes run at once.
const PASSES: usize = 4;

/// What one pass found: when to look again without a change, or the pass's error; none when the
/// convoy is no longer held.
type Pass = Result<Option<Option<Duration>>, ResourceError>;

/// The kinds a convoy reads, followed beside the convoys.
pub(super) struct FollowedKinds {
    pub sessions: Vec<KindCode>,
    pub vessels: Vec<KindCode>,
    pub environments: Vec<KindCode>,
    pub checkouts: Vec<KindCode>,
    /// The kinds a convoy's promises are observed from, each with the kind its home notes the
    /// records it reads under.
    pub evidence: Vec<(KindCode, &'static str)>,
}

pub(super) struct ConvoyPolicy {
    reconciler: Arc<ConvoyReconciler>,
    home: Arc<Convoys>,
    /// What a followed launch is read through.
    reads: Arc<dyn LifecycleReads>,
    codes: FollowedKinds,
    /// Why a source of wakes stopped, once one does.
    lost: Arc<std::sync::Mutex<Option<String>>>,
    /// Each convoy's failed passes in a row.
    failures: BTreeMap<String, u32>,
    /// The convoys woken while a pass of them ran: passed once more when it ends.
    again: BTreeSet<String>,
    /// The convoys woken while [`PASSES`] passes ran: passed as passes end.
    waiting: BTreeSet<String>,
    /// How many passes run.
    running: usize,
    /// Why each convoy is to be passed: the first cause since its last pass began.
    causes: BTreeMap<String, &'static str>,
}

impl ConvoyPolicy {
    /// This home's unretired launches; none, said, when they cannot be read: the next change
    /// passes them.
    fn unretired(&self) -> Vec<String> {
        self.home.unretired_launches().unwrap_or_else(|error| {
            warn!(%error, "this home's convoys could not be read; they wait for the next change");
            Vec::new()
        })
    }

    pub(super) fn new(
        reconciler: ConvoyReconciler,
        home: Arc<Convoys>,
        reads: Arc<dyn LifecycleReads>,
        evidence: Vec<(KindCode, &'static str)>,
    ) -> Result<Self, String> {
        let codes = FollowedKinds {
            sessions: crew_sessions::codes(reads.as_ref())?,
            vessels: reads.vessels()?.codes(),
            environments: reads.environments()?.codes(),
            checkouts: reads.checkouts()?.codes(),
            evidence,
        };
        Ok(Self {
            reconciler: Arc::new(reconciler),
            home,
            reads,
            codes,
            lost: Arc::default(),
            failures: BTreeMap::new(),
            again: BTreeSet::new(),
            waiting: BTreeSet::new(),
            running: 0,
            causes: BTreeMap::new(),
        })
    }

    /// The kinds the runner follows beside the convoys.
    pub(super) fn followed(&self) -> Vec<KindCode> {
        let FollowedKinds { sessions, vessels, environments, checkouts, evidence } = &self.codes;
        sessions.iter().chain(vessels).chain(environments).chain(checkouts).copied().chain(evidence.iter().map(|(code, _)| *code)).collect()
    }

    /// Where why the controller ended is told, once a source of its wakes stopped.
    pub(super) fn lost(&self) -> Arc<std::sync::Mutex<Option<String>>> {
        Arc::clone(&self.lost)
    }

    fn memory(&self) -> &ConvoyMemory {
        self.home.memory()
    }

    /// The convoys homed here that changed record `identity` wakes.
    fn woken_by(&self, identity: &Identity) -> Result<BTreeSet<String>, String> {
        let here = self.home.home();
        let codes = &self.codes;
        let mut woken = BTreeSet::new();
        if let Some((_, kind)) = codes.evidence.iter().find(|(code, _)| *code == identity.kind) {
            woken.extend(self.memory().reading(kind, &identity.name));
            return Ok(woken);
        }
        if codes.sessions.contains(&identity.kind) {
            woken.extend(session_launch_convoy(self.reads.as_ref(), &identity.name, &identity.home, here)?);
            return Ok(woken);
        }
        if codes.checkouts.contains(&identity.kind) {
            let checkout = self.reads.checkouts()?.get(&identity.name, Some(&identity.home))?;
            woken.extend(
                checkout
                    .and_then(|checkout| checkout.holder)
                    .map(|CheckoutHolder::Convoy { name, home }| (name, home))
                    .filter(|(_, home)| home.as_deref().is_none_or(|home| home == here))
                    .map(|(name, _)| name),
            );
            return Ok(woken);
        }
        // Capacity: what is on a host is read only while some convoy waits on one.
        let waits = !self.memory().readers(Host::API_PATHS.kind).is_empty();
        let mut hosts = BTreeSet::new();
        if codes.vessels.contains(&identity.kind) {
            if let Some(vessel) = self.reads.vessels()?.get(&identity.name, Some(&identity.home))? {
                hosts.insert(vessel.host.clone());
                if vessel.convoy_home == here {
                    woken.insert(vessel.convoy);
                }
            }
        } else if codes.environments.contains(&identity.kind) {
            let environment = self.reads.environments()?.get(&identity.name, Some(&identity.home))?;
            if let Some(environment) = environment {
                // One that waits for room is its vessel's convoy's to tell of (#6089).
                if let Some(vessel) = environment.vessel.as_ref().filter(|_| environment.room_wait.is_some()) {
                    let vessel = self.reads.vessels()?.get(vessel, Some(&identity.home))?;
                    woken.extend(vessel.filter(|vessel| vessel.convoy_home == here).map(|vessel| vessel.convoy));
                }
                if waits {
                    hosts.extend(environment.spec.host_ref().map(str::to_owned));
                }
            }
        } else if waits {
            // A convoy, at any home: what admission placed it on.
            if let Some(convoy) = self.reads.convoys()?.get(&identity.name, Some(&identity.home))? {
                let pins = convoy.admission.iter().flat_map(|admission| admission.vessel_placements.values());
                hosts.extend(
                    convoy
                        .placement()
                        .into_iter()
                        .chain(pins.map(|pin| &pin.decision))
                        .map(|decision| decision.target_host.reference.as_str().to_owned()),
                );
            }
        }
        if waits {
            for host in hosts {
                woken.extend(self.memory().reading(Host::API_PATHS.kind, &host));
            }
        }
        Ok(woken)
    }

    fn pass(&mut self, runner: &mut Runner<Pass>, name: &str) {
        self.running += 1;
        let (reconciler, reads, owned) = (Arc::clone(&self.reconciler), Arc::clone(&self.reads), name.to_owned());
        let cause = self.causes.remove(name).unwrap_or("unknown");
        debug!(convoy = name, cause, "the Convoy controller passes");
        let span = info_span!("engine_controller.pass", kind = "Convoy", name, cause);
        runner.spawn(
            name,
            async move {
                // This home's launch, read by key.
                let read = tokio::task::spawn_blocking(carry(move || convoy_reads::here(reads.as_ref(), &owned)))
                    .await
                    .map_err(|error| ResourceError::other(error.to_string()))?
                    .map_err(ResourceError::other)?;
                let Some(convoy) = read else { return Ok(None) };
                Ok(Some(reconciler.pass(&convoy).await?.requeue_after()))
            }
            .instrument(span),
        );
    }

    /// `name`'s pass ended: the next waiting convoy not already in flight takes the freed pass.
    fn next(&mut self, runner: &mut Runner<Pass>, name: String) {
        if self.again.remove(&name) {
            self.waiting.insert(name);
        }
        if let Some(next) = self.waiting.iter().find(|waiting| !runner.flying(waiting.as_str())).cloned() {
            self.wake(runner, [next]);
        }
    }

    /// Passes each of `names` now, once its running pass ends, or when a pass is free.
    fn wake(&mut self, runner: &mut Runner<Pass>, names: impl IntoIterator<Item = String>) {
        for name in names {
            if runner.flying(&name) {
                self.again.insert(name);
            } else if self.running >= PASSES {
                self.waiting.insert(name);
            } else {
                self.waiting.remove(&name);
                runner.unschedule(&name);
                self.pass(runner, &name);
            }
        }
    }
}

/// A runner trigger as a pass's cause.
fn trigger_cause(trigger: Trigger) -> &'static str {
    match trigger {
        Trigger::Held => "held",
        Trigger::Own => "own commit",
        Trigger::Dependency => "dependency",
        Trigger::DoorChanged => "front door changed",
        Trigger::AskedElsewhere => "asked elsewhere",
        Trigger::Retry => "retry",
        Trigger::Start => "start",
        Trigger::Recheck => "recheck",
    }
}

/// The wait before passing a convoy again after `failures` failed passes in a row.
fn backoff(failures: u32) -> Duration {
    Duration::from_secs(1).saturating_mul(1_u32 << failures.saturating_sub(1).min(6)).min(Duration::from_secs(60))
}

/// `after` from now on `runner`'s clock.
fn later(runner: &Runner<Pass>, after: Duration) -> Timestamp {
    Timestamp::from_datetime(&(runner.clock().now() + chrono::Duration::from_std(after).unwrap_or(chrono::Duration::MAX)))
}

#[async_trait]
impl Policy for ConvoyPolicy {
    type Done = Pass;
    type Wake = ConvoyWake;
    type Name = String;

    fn kind(&self) -> &'static str {
        "Convoy"
    }

    fn live(&self) -> Result<Vec<String>, String> {
        self.home.unretired_launches()
    }

    fn own(&self, identity: &Identity, home: &str) -> Option<String> {
        let own = homed_here(identity, home);
        if let Some(own) = &own {
            debug!(convoy = %own, "a convoy's own commit");
        }
        own
    }

    fn touches(&self, followed: &Followed) -> Vec<String> {
        match followed {
            Followed::Changed(identity) => match self.woken_by(identity) {
                Ok(convoys) => {
                    if !convoys.is_empty() {
                        debug!(kind = %identity.kind, record = %identity.name, woken = ?convoys, "a commit of what convoys read");
                    }
                    convoys.into_iter().collect()
                }
                Err(error) => {
                    warn!(record = %identity.name, %error, "a changed record's convoys could not be read; every convoy is passed");
                    self.unretired()
                }
            },
            // Another home's records were read afresh, unseen one by one; this home's rescan
            // already passes every unretired launch.
            Followed::Rescan(home) if home != self.home.home() => self.unretired(),
            Followed::Rescan(_) => Vec::new(),
        }
    }

    async fn evaluate(&mut self, runner: &mut Runner<Pass>, touched: BTreeMap<String, Trigger>) {
        for (name, trigger) in &touched {
            self.causes.entry(name.clone()).or_insert(trigger_cause(*trigger));
        }
        self.wake(runner, touched.into_keys());
    }

    async fn landed(&mut self, runner: &mut Runner<Pass>, name: String, pass: Pass) {
        self.running -= 1;
        match pass {
            Ok(None) => {
                self.failures.remove(&name);
                runner.forget(&name);
            }
            Ok(Some(after)) => {
                self.failures.remove(&name);
                if let Some(after) = after {
                    let at = later(runner, after);
                    runner.retry_at(&name, at);
                }
            }
            Err(error) => {
                // One refused for an unreadable record waits for that record's next entry.
                let kinds: Vec<KindCode> =
                    self.reads.convoys().map(|convoys| convoys.codes()).unwrap_or_default().into_iter().chain(self.followed()).collect();
                if let Some(unreadable) = refused_by(self.reads.as_ref(), &kinds, &error.to_string()) {
                    debug!(convoy = %name, %error, "convoy pass waits for a record this build cannot read");
                    self.failures.remove(&name);
                    runner.when_record_changes(&name, unreadable);
                    return self.next(runner, name);
                }
                let failures = self.failures.entry(name.clone()).or_default();
                *failures += 1;
                warn!(convoy = %name, failures = *failures, %error, "convoy pass failed");
                let at = later(runner, backoff(*failures));
                runner.retry_at(&name, at);
            }
        }
        self.next(runner, name);
    }

    async fn woken(&mut self, runner: &mut Runner<Pass>, wake: ConvoyWake) -> ControlFlow<()> {
        let (touched, cause) = match wake {
            // Another home's convoy is its home's to judge.
            ConvoyWake::Named(names, cause) => {
                (names.into_iter().filter(|name| !matches!(self.home.launch(name), Ok(None))).collect(), cause)
            }
            ConvoyWake::Every(cause) => (self.unretired(), cause),
            ConvoyWake::Lost(why) => {
                *self.lost.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(why);
                return ControlFlow::Break(());
            }
        };
        for name in &touched {
            self.causes.entry(name.clone()).or_insert(cause);
        }
        self.wake(runner, touched);
        ControlFlow::Continue(())
    }
}

/// The wakes from outside the log: a host a convoy waits on changing, a message commit while a
/// convoy holds delivery on a crew turn, the convoys the leaf rows wake, and operators'
/// reconcile-now. Each source's changes are heard from when this is called.
pub(super) fn wakes(
    memory: Arc<ConvoyMemory>,
    hosts: Arc<dyn HostRecords>,
    messages: flotilla_crew::ports::MessagePath,
    rows: BoxStream<'static, Result<String, String>>,
    reconcile_now: tokio::sync::broadcast::Receiver<String>,
) -> BoxStream<'static, ConvoyWake> {
    let host = Host::API_PATHS.kind;
    let host_memory = Arc::clone(&memory);
    let hosts = futures::stream::unfold(hosts.changes(), move |mut changes| {
        let memory = Arc::clone(&host_memory);
        async move {
            let woken = match changes.recv().await {
                Ok(RecordChange::Changed { name, .. }) => memory.reading(host, &name),
                // A follower that lagged missed which hosts changed.
                Ok(RecordChange::Rescanned) | Err(RecvError::Lagged(_)) => memory.readers(host).into_iter().collect(),
                Err(RecvError::Closed) => return Some((ConvoyWake::Lost("the host changes closed".into()), changes)),
            };
            Some((ConvoyWake::Named(woken, "host capacity"), changes))
        }
    });
    let messages = match messages.changes() {
        Ok(changes) => changes
            .map(move |()| ConvoyWake::Named(memory.waiting(ConvoyNotes::lands_on_messages), "message commit"))
            .chain(futures::stream::once(async { ConvoyWake::Lost("the message commits closed".into()) }))
            .boxed(),
        Err(error) => {
            futures::stream::once(async move { ConvoyWake::Lost(format!("the message commits could not be followed: {error}")) }).boxed()
        }
    };
    let rows = rows.map(|wake| match wake {
        Ok(name) => ConvoyWake::Named(vec![name], "leaf rows"),
        Err(why) => ConvoyWake::Lost(why),
    });
    let reconcile_now = futures::stream::unfold(reconcile_now, |mut names| async move {
        let wake = match names.recv().await {
            Ok(name) => ConvoyWake::Named(vec![name], "reconcile-now"),
            Err(RecvError::Lagged(_)) => ConvoyWake::Every("reconcile-now"),
            Err(RecvError::Closed) => return None,
        };
        Some((wake, names))
    });
    futures::stream::select_all([hosts.boxed(), messages, rows.boxed(), reconcile_now.boxed()]).boxed()
}
