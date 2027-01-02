//! The shared engine controller (#3108, cut-over step 1): one per lifecycle kind at a home, the
//! single writer of that kind's realisation edges there.
//!
//! The controller does the kind's provider work through its [`Actuator`] and records what the
//! work found as lifecycle steps. It never polls; it wakes on:
//!
//! - its start: each live resource here is observed once, which adopts a backing that is
//!   already there and loses one that is gone;
//! - a commit of a resource of its kind here: a new request is realised;
//! - a commit of a record a resource depends on ([`Actuator::dependencies`]): an input becoming
//!   ready re-runs a failed attempt, and a holder ending releases the resource. A dependency named
//!   `<of>` follows every launch `<of>#<n>`, so a resource can depend on a launch kind's newest
//!   launch before it exists;
//! - the facts a request waits on reporting it usable again ([`Actuator::usability`]): its
//!   provider's readiness, an input's realisation;
//! - a record blocking a release changing ([`Actuator::release_blockers`]), such as a checkout
//!   made in an environment ending;
//! - one of its own flights (realise, release, observe) finishing;
//! - a [`BackingEvent`] its provider pushes, such as a container's death;
//! - the earliest time a provider said a failed try could succeed ([`ProviderFailure::retry_at`]):
//!   one deadline for the kind, never an interval;
//! - a commit of a record it holds ([`Actuator::holdings`]): a kind that holds others, such as a
//!   vessel its environment and checkouts, requests them and waits for each to be realised; once
//!   it is realised, such a commit observes it again. Its realisation observes it once, so that
//!   what it holds as a realised resource, such as a vessel's crew sessions, is requested.
//!
//! Waiting is not a try: a request waits on its usability facts and its holdings without
//! spending any of its attempts.
//!
//! A retryable failure is recorded and nothing else: the resource is tried again on an event
//! that could change the outcome, or at the time its provider named, no sooner than the kind's
//! backoff allows. A non-retryable failure, or a spent failure limit, gives up, unless its
//! failed try may have left what it made ([`Actuator::kept_for_release`]): then the record is kept,
//! and ends through its release once its holder ends. One that nothing would request again
//! ([`Actuator::stands`]) is kept too, and tried again at each recheck.
//!
//! A release's record ends only once the thing is gone. Its teardown is provider work: a try
//! that fails (an IO error, a container runtime, a host out of reach) is tried again within the
//! same flight on [`RELEASE_RETRY_BACKOFF`], without end, and after [`RELEASE_TOLD_AFTER`]
//! failures in a row a person is told, once, what could not be removed and why
//! ([`Actuator::told_about`]).
//!
//! A resource whose read or observation fails is looked at again on [`LOCAL_RETRY_BACKOFF`], at
//! most [`LOCAL_RETRY_LIMIT`] times in a row; then it waits for its next event. One with a loss
//! still to record has no such limit.
//!
//! What the store does not take, as on a full disk, is written again on
//! [`UNWRITTEN_RETRY_BACKOFF`], without end, and sooner at an event of its resource: a loss as it was
//! found, since a provider may tell of it only once, and any other step by deciding or trying it
//! again.
//!
//! Who writes what: the holder's controller requests a resource (`Lifecycles::request`, or
//! `replace_launch` for a successor launch); this controller writes every edge after that,
//! including the predecessor's `Vanish` once it sees the successor requested.
//!
//! The controller reaches its kind through [`ControlledRecords`]: a lifecycle kind's home
//! ([`Controller::start`]), or another kind's records read as lifecycles
//! ([`Controller::over`]), such as a plain kind's ([`super::plain_controlled`]), whose every
//! record is realised and whose release removes it.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::ControlFlow,
    sync::Arc,
    time::Duration,
};

use crate::stored::{
    host::HostRecord, launch_facts::EnvironmentLaunchFacts, process::ProcessKind, repository::RepositoryRecord,
    terminal_session::TerminalSessionKind,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_engine_store::follow::Followed;
use flotilla_engine_store::{store::StoreError, stream::Service};
use flotilla_resources::{
    attentions::{Attention, Attentions, Fact, Reclaiming},
    unreadable::named_in,
    Clock, LOCAL_RETRY_BACKOFF, LOCAL_RETRY_LIMIT, RELEASE_RETRY_BACKOFF, RELEASE_TOLD_AFTER, UNWRITTEN_RETRY_BACKOFF,
};
use flotilla_schema::{reads::carry, Identity, Kind, KindCode, Timestamp};
use flotilla_state_machines::{
    machines::{
        convoy::Convoy,
        lifecycle::{Lifecycle, LifecycleKind, LifecycleState, VanishCause},
        vessel::VesselKind,
    },
    Cause, Outcome, Resource,
};
use futures::StreamExt;
use tokio::sync::mpsc;
use tracing::{debug, info, info_span, warn, Instrument};

mod runner;

pub use runner::{homed_here, DoorChanges, DoorListener, Policy, Runner, Trigger};

use super::{
    reads::{judge, Judgement, ReadError, Reading, StoreReads},
    reclaims::withdraw_ended,
    viewed_read, EngineError, Gather, Lifecycles, ReleaseEvidence, Step,
};

/// What a provider finds for a resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Backing {
    /// Its backing exists under `identity`.
    Present { identity: String },
    /// It has no backing; `reason` is why its home lost it (`cgroup_oom`), when known. The
    /// reason ends the launch with it, on its `Vanish` edge.
    Absent { reason: Option<String> },
    /// Its backing is there but broken for good, as `reason` says: it ends as failed.
    Failed { reason: String },
    /// Its backing is not this home's to look at, such as a checkout inside a vessel: what is
    /// recorded of it stands.
    Unseen,
}

/// Why one try at provider work failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderFailure {
    pub cause: Cause,
    /// Whether another try could succeed once something changes.
    pub retryable: bool,
    /// When time alone could let another try succeed, as the provider knows it: a rate limit's
    /// reset, a credential minted again. None waits for an event. Held in memory only: a restart
    /// starts again from its observation. With [`Self::awaiting`], the latest the next try is made.
    pub retry_at: Option<Timestamp>,
    /// The home a request never reached, when that is why it failed: the failure says nothing
    /// about the resource, so it is not counted, and it is tried again once that home's front door
    /// changes, or once another home is the one to ask ([`Actuator::asked_elsewhere`]).
    pub unreached: Option<String>,
    /// The record whose change could answer what the try waited on (#4800), such as a request to
    /// another role: the failure says nothing about the resource, so it is not counted, and it is
    /// tried again once that record changes.
    pub awaiting: Option<Box<Identity>>,
    /// The provider had no room for it (#6089): the try is not counted, and it is tried again once
    /// room opens, as [`Controller::hearing_room`] reports it or as this controller releases
    /// another.
    pub no_room: bool,
}

impl ProviderFailure {
    /// A failure that only an event, or nothing, could change.
    pub fn new(cause: Cause, retryable: bool) -> Self {
        Self { cause, retryable, retry_at: None, unreached: None, awaiting: None, no_room: false }
    }

    /// A try its provider had no room for: tried again once room opens.
    pub fn no_room(cause: Cause) -> Self {
        Self { no_room: true, ..Self::new(cause, true) }
    }

    /// A request to `home` that never reached it: not counted, and tried again once `home`'s front
    /// door changes, or once another home is the one to ask.
    pub fn unreached(cause: Cause, home: impl Into<String>) -> Self {
        Self { cause, retryable: true, retry_at: None, unreached: Some(home.into()), awaiting: None, no_room: false }
    }

    /// A try waiting on `record` (#4800): not counted, and tried again once `record` changes.
    pub fn awaiting(cause: Cause, record: Identity) -> Self {
        Self { cause, retryable: true, retry_at: None, unreached: None, awaiting: Some(Box::new(record)), no_room: false }
    }
}

/// A backing fact the provider pushed for a resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackingEvent {
    pub name: String,
    pub observed: Backing,
}

/// Whether the provider a request needs can be used, as a fact record reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Usability {
    /// The record that reports it; its commits wake the resource.
    pub fact: Identity,
    pub usable: bool,
}

/// A resource's holders as its controller reads them. A resource may be held by more than one,
/// such as an access delivery by its place and by its convoy: it is released once any has ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Holding {
    /// A holder has ended: the resource is released once nothing it serves is live.
    pub ended: bool,
    /// Each holder's record: its commits look at the resource again.
    pub records: Vec<Identity>,
}

impl Holding {
    /// A holder that has not ended, or no holder, followed through no record.
    pub fn open() -> Holding {
        Holding::default()
    }

    /// A holder whose end is judged from `ended` alone, followed through no record.
    pub fn ended(ended: bool) -> Holding {
        Holding { ended, records: Vec::new() }
    }

    /// One holder, ended as `ended` says, followed through its `record`.
    pub fn followed(ended: bool, record: Identity) -> Holding {
        Holding { ended, records: vec![record] }
    }
}

/// What a resource holds now, as one call of [`Actuator::holdings`] found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holdings {
    /// Each holding's record, usable once it is realised.
    pub held: Vec<Usability>,
    /// Whether every holding is requested. A plan whose later holdings need an earlier one's
    /// facts is incomplete until those are realised, and its resource is not usable meanwhile.
    pub complete: bool,
}

impl Holdings {
    /// Nothing held, and nothing more to hold.
    pub fn none() -> Holdings {
        Holdings { held: Vec::new(), complete: true }
    }
}

/// One lifecycle kind's provider work. Nothing here writes the engine, except that a kind which
/// holds others requests them in [`Actuator::holdings`], at this home.
#[async_trait]
pub trait Actuator<K: LifecycleKind>: Send + Sync + 'static {
    /// Looks at `name`'s backing, changing nothing.
    async fn observe(&self, name: &str, request: &K::Request) -> Result<Backing, Cause>;
    /// One try at realising `name`, adopting a backing that already exists; the identity it is
    /// realised under.
    async fn realise(&self, name: &str, request: &K::Request) -> Result<String, ProviderFailure>;
    /// One try at tearing `name`'s backing down; an absent backing is done. `identity` is the one
    /// it was realised under, if it was. A failure says why the thing is not gone.
    async fn release(&self, name: &str, request: &K::Request, identity: Option<&str>) -> Result<(), Cause>;
    /// Returns once a try at `request` would ask another home than `home`, which a try never
    /// reached. Never, for a kind whose requests are always asked of one home.
    async fn asked_elsewhere(&self, _request: &K::Request, _home: &str)
    where
        K::Request: Sync,
    {
        std::future::pending().await
    }
    /// `name` ended with nothing left to tear down, so no release follows.
    fn vanished(&self, _name: &str) {}
    /// The kinds of the records [`Actuator::dependencies`], [`Actuator::usability`] and
    /// [`Actuator::release_blockers`] name.
    fn followed(&self) -> Vec<KindCode>;
    /// The records whose change could change an attempt's outcome, or end the resource: its
    /// inputs and its holder.
    fn dependencies(&self, request: &K::Request) -> Vec<Identity>;
    /// Whether resource `name`'s holder has ended, and the holder's record, whose commits wake
    /// it. A request with no holder is never released here.
    fn holder(&self, read: &Reading, name: &str, request: &K::Request) -> Result<Holding, ReadError>;
    /// The facts that say whether `request` can be realised now: its provider's readiness, an
    /// input's realisation. It is tried only while every one is usable; none means nothing waits.
    fn usability(&self, read: &Reading, request: &K::Request) -> Result<Vec<Usability>, ReadError>;
    /// The live records that must end before `name` is released, such as the checkouts made in an
    /// environment; each one's change looks at `name` again.
    fn release_blockers(&self, _read: &Reading, _name: &str, _request: &K::Request) -> Result<Vec<Identity>, ReadError> {
        Ok(Vec::new())
    }
    /// Whether `name`'s release waits for a live record that went with its backing, and so would wait
    /// for ever once the backing is gone.
    fn holds_its_blockers(&self, _read: &Reading, _name: &str) -> Result<bool, ReadError> {
        Ok(false)
    }
    /// The resources of this kind at this home whose holding resource `changed`, one of this
    /// kind's, may have changed beyond its own: a checkout a newer one of its holder supersedes is
    /// looked at again when that one is requested.
    fn touched_by(&self, _read: &Reading, _changed: &Identity) -> Result<Vec<String>, ReadError> {
        Ok(Vec::new())
    }
    /// What a person is told about when `name`'s release keeps failing: the convoy it was held
    /// for, and what of the convoy's it is. None for a resource no convoy holds, whose failing
    /// release is logged alone.
    fn told_about(&self, _read: &Reading, _name: &str, _request: &K::Request) -> Result<Option<(String, Reclaiming)>, ReadError> {
        Ok(None)
    }
    /// Whether `request`, its attempts spent, is kept rather than given up: a failed try may have
    /// left what it made, which only its release, once its holder ends, tears down.
    fn kept_for_release(&self, _request: &K::Request) -> bool {
        false
    }
    /// Whether `request` stands whatever its failures: nothing would request it again, so it is
    /// kept with its last cause, and each recheck, a host probe's look at it, is one more try.
    fn stands(&self, _request: &K::Request) -> bool {
        false
    }
    /// Whether this kind holds others: if so, [`Actuator::holdings`] runs before each try.
    fn holds(&self) -> bool {
        false
    }
    /// Requests, idempotently at this home, what `name` holds now, and reports each holding's
    /// realisation. It runs before each try and again at each commit of a holding; the try runs
    /// only once every holding is requested and realised. A failure is one try: a planning error
    /// is not retryable, a missing input that may yet arrive is.
    async fn holdings(&self, _name: &str, _request: &K::Request) -> Result<Holdings, ProviderFailure> {
        Ok(Holdings::none())
    }
    /// One observation of a holding kind: its holdings, as [`Actuator::holdings`] reads them, and its
    /// backing, as [`Actuator::observe`] does. A kind that reads both from one source overrides it to
    /// read that source once.
    async fn observe_holding(&self, name: &str, request: &K::Request) -> (Option<Holdings>, Result<Backing, Cause>)
    where
        K::Request: Sync,
    {
        let holdings = self.holdings(name, request).await.ok();
        (holdings, self.observe(name, request).await)
    }
}

/// What `name`'s release is decided on, read from the views: its holders, and the live records
/// blocking it, each record read as the step records it.
fn release_evidence<K: LifecycleKind, A: Actuator<K>>(
    read: &Reading,
    actuator: &A,
    name: &str,
    request: &K::Request,
    home: &str,
) -> Result<ReleaseEvidence, ReadError> {
    let holding = actuator.holder(read, name, request)?;
    let holders = holding.records.iter().map(|record| viewed_read(read, record, home)).collect();
    let blocking = actuator.release_blockers(read, name, request)?;
    let blockers = blocking.iter().map(|record| viewed_read(read, record, home)).collect();
    Ok(ReleaseEvidence {
        holders: Gather { reads: holders, value: holding.ended },
        blockers: Gather { reads: blockers, value: blocking.len() },
    })
}

/// What to do with one resource now.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    Nothing,
    /// Request and read what it holds.
    Hold,
    Observe,
    Realise,
    /// Decide its release, then tear it down.
    BeginRelease {
        identity: Option<String>,
    },
    /// Tear down what its release decided; `told_before` when a person may have been told of its
    /// failing before this controller started.
    Release {
        identity: Option<String>,
        told_before: bool,
    },
    /// The attempts are spent: record the give-up.
    GiveUp {
        cause: Cause,
        retryable: bool,
    },
}

enum Done {
    Held(Result<Holdings, ProviderFailure>),
    /// What an observation found, and for a holding kind what it holds, when that could be read.
    Observed(Result<Backing, Cause>, Option<Holdings>),
    Realised(Result<String, ProviderFailure>),
    /// The thing is gone.
    Released,
}

/// What a read found for one resource.
#[derive(Clone)]
struct Found {
    holder_ended: bool,
    holders: Vec<Identity>,
    usability: Vec<Usability>,
    /// Whether everything it holds is requested; always for a kind that holds nothing.
    holdings_complete: bool,
    /// The records its release waits on, read only once its holder has ended.
    blockers: Vec<Identity>,
}

impl Found {
    fn usable(&self) -> bool {
        self.holdings_complete && self.usability.iter().all(|usability| usability.usable)
    }

    /// Its holder ended and nothing holds its release back.
    fn release(&self) -> bool {
        self.holder_ended && self.blockers.is_empty()
    }
}

/// What becomes of a request whose attempts are spent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spent {
    GivesUp,
    /// [`Actuator::kept_for_release`].
    KeptForRelease,
    /// [`Actuator::stands`].
    Stands,
}

/// The decision for one resource, from its state and what was read for it. Its release is decided
/// by the `BeginRelease` step, whose gate reads its holders and blockers again; a read here only
/// says when to try it. One releasing is torn down until it is gone.
fn act(state: &LifecycleState, judgement: &Judgement, found: &Found, trigger: Trigger, usable_again: bool, spent: Spent) -> Action {
    let usable = found.usable();
    match state {
        LifecycleState::Releasing { identity } => {
            Action::Release { identity: identity.as_deref().map(String::from), told_before: trigger == Trigger::Start }
        }
        LifecycleState::Requested { .. } | LifecycleState::Realised { .. } if found.release() => {
            Action::BeginRelease { identity: state.identity().map(str::to_owned) }
        }
        // Its holder ended, but a record it serves is still live: it waits for that one.
        _ if found.holder_ended => Action::Nothing,
        LifecycleState::Requested { .. } if trigger == Trigger::Start => Action::Observe,
        LifecycleState::Requested { last_failure, .. } => match judgement {
            Judgement::Exhausted { .. } if spent == Spent::Stands && trigger == Trigger::Recheck && usable => Action::Realise,
            Judgement::Exhausted { .. } if spent != Spent::GivesUp => Action::Nothing,
            Judgement::Exhausted { last } => {
                Action::GiveUp { cause: last.clone(), retryable: last_failure.as_ref().is_some_and(|failure| failure.retryable) }
            }
            Judgement::InProgress if usable => Action::Realise,
            // Holdings are read only for an event that would try again: their read judges the try.
            Judgement::Retrying { .. }
                if usable
                    && (matches!(
                        trigger,
                        Trigger::Dependency
                            | Trigger::DoorChanged
                            | Trigger::AskedElsewhere
                            | Trigger::Retry
                            | Trigger::Recheck
                            | Trigger::Held
                    ) || usable_again) =>
            {
                Action::Realise
            }
            _ => Action::Nothing,
        },
        LifecycleState::Realised { .. } if matches!(trigger, Trigger::Start | Trigger::Recheck) => Action::Observe,
        _ => Action::Nothing,
    }
}

/// One resource as its controller reads it: its name, its request and its lifecycle state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controlled<R> {
    pub name: String,
    pub request: R,
    pub state: LifecycleState,
}

impl<R> Controlled<R> {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn spec(&self) -> &R {
        &self.request
    }

    pub fn state(&self) -> &LifecycleState {
        &self.state
    }
}

/// The resources of one kind a controller is the single writer of at its home: what it reads of
/// each, and the steps it writes. A lifecycle kind's home is one ([`Controller::start`]); a kind
/// with no lifecycle of its own is hosted by reading its records as lifecycles
/// ([`Controller::over`]).
pub trait ControlledRecords<K: LifecycleKind>: Send + Sync {
    /// The kind's code: commits of it at [`ControlledRecords::home`] touch its resources.
    fn code(&self) -> KindCode;
    /// The home the resources are homed at.
    fn home(&self) -> &str;
    /// The resource `name` homed here, if it is held.
    fn get(&self, name: &str) -> Result<Option<Controlled<K::Request>>, String>;
    /// The names of this home's live resources: the work set at the start and at a rescan.
    fn live(&self) -> Result<Vec<String>, String>;
    /// Applies `step` to `name`, as [`Lifecycles::step`] does.
    fn step(&self, name: &str, step: &Step, at: Timestamp) -> Result<(), EngineError>;
    /// Ends the predecessor of successor launch `name`, as [`Lifecycles::finish_launch_request`]
    /// does; a kind whose resources are not launches has none.
    fn finish_launch_request(&self, name: &str, at: Timestamp) -> Result<(), EngineError>;
}

/// A lifecycle kind's home as its controller's records.
struct LifecycleRecords<K: LifecycleKind>(Arc<dyn Lifecycles<K>>);

impl<K> ControlledRecords<K> for LifecycleRecords<K>
where
    K: LifecycleKind,
    Resource<Lifecycle<K>>: flotilla_schema::Kind,
{
    fn code(&self) -> KindCode {
        <Resource<Lifecycle<K>> as flotilla_schema::Kind>::CODE
    }

    fn home(&self) -> &str {
        self.0.home()
    }

    fn get(&self, name: &str) -> Result<Option<Controlled<K::Request>>, String> {
        Ok(self.0.get(name).map_err(|error| error.to_string())?.map(|resource| Controlled {
            name: resource.name().to_owned(),
            request: resource.spec().clone(),
            state: resource.state().clone(),
        }))
    }

    fn live(&self) -> Result<Vec<String>, String> {
        Ok(self.0.live().map_err(|error| error.to_string())?.iter().map(|resource| resource.name().to_owned()).collect())
    }

    fn step(&self, name: &str, step: &Step, at: Timestamp) -> Result<(), EngineError> {
        self.0.step(name, step, at).map(drop)
    }

    fn finish_launch_request(&self, name: &str, at: Timestamp) -> Result<(), EngineError> {
        self.0.finish_launch_request(name, at)
    }
}

/// Why a controller ended before its backing closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControllerError {
    /// Its live resources could not be read at the start.
    Unreadable { kind: &'static str, error: String },
}

impl std::fmt::Display for ControllerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable { kind, error } => write!(f, "the live {kind} resources could not be read at the start: {error}"),
        }
    }
}

impl std::error::Error for ControllerError {}

/// Kind `K`'s controller at this home: the lifecycle policy on the shared [`Runner`].
pub struct Controller<K: LifecycleKind, A: Actuator<K>> {
    runner: Runner<Done>,
    policy: LifecyclePolicy<K, A>,
    /// The providers' reports that room may have opened.
    room: Option<mpsc::Receiver<()>>,
}

/// The lifecycle kinds' decisions: realise what is requested, observe what is realised, release
/// what its holder ended.
struct LifecyclePolicy<K: LifecycleKind, A: Actuator<K>> {
    records: Arc<dyn ControlledRecords<K>>,
    actuator: Arc<A>,
    /// The views its decisions read holders, blockers and usability from.
    reads: StoreReads,
    /// Whether each resource's provider was last read usable.
    usable: BTreeMap<String, bool>,
    /// Where a release that keeps failing is told to a person, if anywhere.
    told: Option<Told>,
    /// What each resource of a holding kind held at its last [`Actuator::holdings`].
    holdings: BTreeMap<String, Holdings>,
    /// The resources whose holdings are being read, and those of them a record changed for
    /// meanwhile: what that read finds may be stale, so it is read again.
    holding: BTreeSet<String>,
    stale_holdings: BTreeSet<String>,
    /// The resources rechecked while a try of theirs was under way, which that try may not have
    /// seen: each is rechecked once the try has ended.
    rechecked_after_flight: BTreeSet<String>,
    /// The resources looked at again on [`LOCAL_RETRY_BACKOFF`] after a failure that named no time.
    requeued: BTreeMap<String, Requeued>,
    /// The resources whose judging read was refused for a record this build cannot decode, each with
    /// what it was looked at for: that record's next entry looks at it again.
    refused: BTreeMap<String, Trigger>,
    /// Each resource's failed reads in a row, and its failed observations in a row.
    read_failures: BTreeMap<String, u32>,
    flight_failures: BTreeMap<String, u32>,
    /// How often in a row the store has not taken each resource's step.
    unwritten: BTreeMap<String, u32>,
    /// The backings found gone or broken whose loss is not recorded yet.
    unrecorded: BTreeMap<String, Backing>,
    /// Each release under way, woken from its backoff when a record it depends on changes, or as a
    /// host probe saw what it lacked arrive: a
    /// release refused while its Clone is not yet realised tries again once it is (#4853 D10).
    release_wakes: BTreeMap<String, Arc<tokio::sync::Notify>>,
    /// The resources their provider had no room for: tried again once room opens, and by nothing
    /// else. Held in memory: a restart tries each once more, and it waits again if still refused.
    awaiting_room: BTreeSet<String>,
    /// How often room has opened, and that count as each try under way began: a try refused after
    /// room opened may have missed it, and is made again at once.
    room_opened: u64,
    tried_at: BTreeMap<String, u64>,
    missed_room: BTreeSet<String>,
}

/// What `actuator` follows, and what any actuator's work may be refused for while it does not read
/// (#5339): the records an environment, a clone or a checkout is made and looked at with, and a
/// convoy's and its crew's, which are read together.
fn followed<K: LifecycleKind>(actuator: &impl Actuator<K>) -> Vec<KindCode> {
    let made_with = [EnvironmentLaunchFacts::CODE, HostRecord::CODE, RepositoryRecord::CODE];
    let convoy = [
        <Resource<Convoy> as Kind>::CODE,
        <Resource<Lifecycle<VesselKind>> as Kind>::CODE,
        <Resource<Lifecycle<TerminalSessionKind>> as Kind>::CODE,
        <Resource<Lifecycle<ProcessKind>> as Kind>::CODE,
    ];
    let kinds: BTreeSet<KindCode> = actuator.followed().into_iter().chain(made_with).chain(convoy).collect();
    kinds.into_iter().collect()
}

/// What a finished flight leaves to decide for its resource at once.
enum Landed {
    /// It is judged for its own trigger.
    Judge,
    /// It is looked at again at once: a holding kind's resource just realised, observed for what
    /// it holds once realised; or a realised resource whose backing was found gone or broken after
    /// its holder ended, whose release owns the ending, so the finding ends nothing.
    Again,
    /// Its next try waits for the time just scheduled, as where the store did not take what was
    /// found, or for the entry of a record that does not read.
    Waits,
}

/// Why a requeued resource is looked at again, and the try its requeue moved forward, which is
/// kept for its own time.
struct Requeued {
    trigger: Trigger,
    displaced: Option<Timestamp>,
}

/// What a person is told of a release that keeps failing, between what it is of and its cause.
const TRIED_AGAIN: &str = "could not be removed, and is tried again: ";

/// What a failed release says of a stopped vessel's files: nobody has looked, so once one has, a person is
/// told what was found in its place.
pub const NOT_LOOKED_AT: &str =
    "Whether they hold work that was not pushed is not known: they are looked at once it runs again, and go if it is removed";

/// The cause in what a person was told of a release that kept failing.
pub(super) fn cause_told(reason: &str) -> &str {
    reason.split_once(TRIED_AGAIN).map_or(reason, |(_, cause)| cause)
}

/// Where a release that keeps failing is told to a person.
#[derive(Clone)]
pub(super) struct Told {
    pub(super) attentions: Arc<dyn Attentions>,
    pub(super) namespace: String,
}

/// What reaches a lifecycle controller from outside the log.
enum LifecycleWake {
    Backing(BackingEvent),
    /// The provider's pushed facts ended: so does the run.
    BackingClosed,
    /// A host probe saw the resource's backing change.
    Recheck(String),
    /// A provider reports that room may have opened.
    Room,
}

impl<K, A> Controller<K, A>
where
    K: LifecycleKind,
    K::Request: Clone + Send + Sync + 'static,
    A: Actuator<K>,
{
    /// Follows lifecycle kind `K` and the records the actuator names from now; [`Controller::run`]
    /// begins with the start pass.
    pub fn start(
        lifecycles: Arc<dyn Lifecycles<K>>,
        actuator: Arc<A>,
        clock: Arc<dyn Clock>,
        service: Arc<Service>,
        doors: &DoorChanges,
    ) -> Result<Self, StoreError>
    where
        Resource<Lifecycle<K>>: flotilla_schema::Kind,
    {
        Self::over(Arc::new(LifecycleRecords(lifecycles)), actuator, clock, service, doors)
    }

    /// Follows the kind `records` holds and the records the actuator names from now, as
    /// [`Controller::start`] does for a lifecycle kind's home. A request that never reached its
    /// home is tried again when `doors` says that home's front door changed.
    pub fn over(
        records: Arc<dyn ControlledRecords<K>>,
        actuator: Arc<A>,
        clock: Arc<dyn Clock>,
        service: Arc<Service>,
        doors: &DoorChanges,
    ) -> Result<Self, StoreError> {
        let mut runner =
            Runner::start(records.code(), records.home().to_owned(), followed(actuator.as_ref()), clock, Arc::clone(&service))?;
        runner.follow_doors(doors);
        Ok(Self {
            runner,
            room: None,
            policy: LifecyclePolicy {
                records,
                actuator,
                reads: StoreReads::new(service.store()),
                usable: BTreeMap::new(),
                told: None,
                holdings: BTreeMap::new(),
                holding: BTreeSet::new(),
                stale_holdings: BTreeSet::new(),
                rechecked_after_flight: BTreeSet::new(),
                requeued: BTreeMap::new(),
                refused: BTreeMap::new(),
                read_failures: BTreeMap::new(),
                flight_failures: BTreeMap::new(),
                unwritten: BTreeMap::new(),
                unrecorded: BTreeMap::new(),
                release_wakes: BTreeMap::new(),
                awaiting_room: BTreeSet::new(),
                room_opened: 0,
                tried_at: BTreeMap::new(),
                missed_room: BTreeSet::new(),
            },
        })
    }

    /// A release that keeps failing is told to a person through `attentions`, in `namespace`.
    pub fn telling(mut self, attentions: Arc<dyn Attentions>, namespace: impl Into<String>) -> Self {
        self.policy.told = Some(Told { attentions, namespace: namespace.into() });
        self
    }

    /// Each message on `room` says a provider may have room again: what had none is tried again.
    pub fn hearing_room(mut self, room: mpsc::Receiver<()>) -> Self {
        self.room = Some(room);
        self
    }

    /// Runs until `backing` closes, or ends at once if its live resources cannot be read at the
    /// start.
    pub async fn run(self, backing: mpsc::Receiver<BackingEvent>) -> Result<(), ControllerError> {
        let (_none, rechecks) = mpsc::channel::<String>(1);
        self.run_with(backing, rechecks).await
    }

    /// Runs until `backing` closes, observing again each realised resource named on `rechecks`, and
    /// trying again each retrying one: a host probe that saw its backing change without knowing
    /// what it now is, or saw what a failed attempt lacked arrive.
    ///
    /// A start set that cannot be read ends the run with the error.
    pub async fn run_with(
        self,
        mut backing: mpsc::Receiver<BackingEvent>,
        mut rechecks: mpsc::Receiver<String>,
    ) -> Result<(), ControllerError> {
        let backing = futures::stream::poll_fn(move |cx| backing.poll_recv(cx))
            .map(LifecycleWake::Backing)
            .chain(futures::stream::once(std::future::ready(LifecycleWake::BackingClosed)));
        let rechecks = futures::stream::poll_fn(move |cx| rechecks.poll_recv(cx)).map(LifecycleWake::Recheck);
        let mut room = self.room;
        let room = futures::stream::poll_fn(move |cx| match room.as_mut() {
            Some(room) => room.poll_recv(cx),
            None => std::task::Poll::Ready(None),
        })
        .map(|()| LifecycleWake::Room);
        self.runner.run(self.policy, futures::stream::select(backing, futures::stream::select(rechecks, room))).await
    }
}

#[async_trait]
impl<K, A> Policy for LifecyclePolicy<K, A>
where
    K: LifecycleKind,
    K::Request: Clone + Send + Sync + 'static,
    A: Actuator<K>,
{
    type Done = Done;
    type Wake = LifecycleWake;
    type Name = String;

    fn kind(&self) -> &'static str {
        K::NAME
    }

    fn live(&self) -> Result<Vec<String>, String> {
        self.records.live()
    }

    fn own(&self, identity: &Identity, home: &str) -> Option<String> {
        homed_here(identity, home)
    }

    fn touches(&self, followed: &Followed) -> Vec<String> {
        let Followed::Changed(identity) = followed else { return Vec::new() };
        if identity.kind != self.records.code() || identity.home != self.records.home() {
            return Vec::new();
        }
        match self.reads.read(|read| self.actuator.touched_by(read, identity)) {
            Ok(touched) => touched,
            Err(error) => {
                warn!(kind = K::NAME, name = %identity.name, %error, "what a change touches could not be read");
                Vec::new()
            }
        }
    }

    /// Decides and acts for each touched resource, in a span of its kind.
    async fn evaluate(&mut self, runner: &mut Runner<Done>, mut touched: BTreeMap<String, Trigger>) {
        // One waiting on a home's front door, or on a record, recorded why itself: its own commit is
        // no news.
        touched.retain(|name, trigger| !(*trigger == Trigger::Own && runner.waits(name)));
        let now = runner.now();
        for (name, trigger) in touched.iter_mut().filter(|(_, trigger)| **trigger == Trigger::Retry) {
            let Some(Requeued { trigger: requeued, displaced }) = self.requeued.remove(name) else { continue };
            *trigger = match displaced {
                Some(at) if at > now => {
                    runner.retry_at(name, at);
                    requeued
                }
                Some(_) => requeued.max(Trigger::Retry),
                None => requeued,
            };
        }
        let span = info_span!("engine_controller.evaluate", kind = K::NAME, touched = touched.len());
        self.evaluate_touched(runner, touched).instrument(span).await
    }

    async fn landed(&mut self, runner: &mut Runner<Done>, name: String, done: Done) {
        let trigger = if matches!(done, Done::Held(Ok(_))) { Trigger::Held } else { Trigger::Own };
        let released = matches!(done, Done::Released);
        // A holding this call named first was not followed while it ran, and one that was may
        // have changed meanwhile: either way its holdings are read once more.
        self.holding.remove(&name);
        let stale = self.stale_holdings.remove(&name);
        self.release_wakes.remove(&name);
        let unseen = match &done {
            Done::Held(Ok(holdings)) | Done::Observed(_, Some(holdings)) => {
                let before = self.holdings.get(&name);
                stale || holdings.held.iter().any(|held| before.is_none_or(|before| !before.held.iter().any(|seen| seen.fact == held.fact)))
            }
            _ => false,
        };
        match self.finish(runner, &name, done).await {
            Landed::Judge => self.evaluate(runner, BTreeMap::from([(name.clone(), trigger)])).await,
            Landed::Again => self.evaluate(runner, BTreeMap::from([(name.clone(), Trigger::Recheck)])).await,
            Landed::Waits => {}
        }
        // What was released leaves room, and a try refused for room that opened meanwhile has it.
        if released {
            self.open_room(runner).await;
        }
        if self.missed_room.remove(&name) {
            self.recheck(runner, name.clone()).await;
        }
        if self.rechecked_after_flight.remove(&name) {
            self.recheck(runner, name.clone()).await;
        }
        if unseen {
            self.evaluate(runner, BTreeMap::from([(name, Trigger::Dependency)])).await;
        }
    }

    async fn woken(&mut self, runner: &mut Runner<Done>, wake: LifecycleWake) -> ControlFlow<()> {
        match wake {
            LifecycleWake::Backing(event) => match self.finish(runner, &event.name, Done::Observed(Ok(event.observed), None)).await {
                // Looked at again once a try under way has ended, if one is.
                Landed::Again => self.recheck(runner, event.name).await,
                Landed::Judge | Landed::Waits => self.evaluate(runner, BTreeMap::from([(event.name, Trigger::Own)])).await,
            },
            LifecycleWake::BackingClosed => return ControlFlow::Break(()),
            LifecycleWake::Recheck(name) => self.recheck(runner, name).await,
            LifecycleWake::Room => self.open_room(runner).await,
        }
        ControlFlow::Continue(())
    }
}

impl<K, A> LifecyclePolicy<K, A>
where
    K: LifecycleKind,
    K::Request: Clone + Send + Sync + 'static,
    A: Actuator<K>,
{
    fn spent(&self, request: &K::Request) -> Spent {
        if self.actuator.stands(request) {
            Spent::Stands
        } else if self.actuator.kept_for_release(request) {
            Spent::KeptForRelease
        } else {
            Spent::GivesUp
        }
    }

    /// Room may have opened: each resource that had none is tried again.
    async fn open_room(&mut self, runner: &mut Runner<Done>) {
        self.room_opened += 1;
        for name in std::mem::take(&mut self.awaiting_room) {
            self.recheck(runner, name).await;
        }
    }

    /// Looks at `name` again.
    async fn recheck(&mut self, runner: &mut Runner<Done>, name: String) {
        if runner.flying(&name) {
            self.rechecked_after_flight.insert(name.clone());
        }
        self.evaluate(runner, BTreeMap::from([(name, Trigger::Recheck)])).await;
    }

    async fn evaluate_touched(&mut self, runner: &mut Runner<Done>, touched: BTreeMap<String, Trigger>) {
        let mut held = Vec::new();
        for (name, trigger) in touched {
            match self.records.get(&name) {
                Ok(Some(resource)) if resource.state().live() => {
                    self.read_failures.remove(&name);
                    let trigger = self.refused.remove(&name).map_or(trigger, |refused| refused.max(trigger));
                    held.push((name, trigger, resource))
                }
                Ok(_) => self.forget(runner, &name),
                Err(error) => {
                    warn!(kind = K::NAME, name, %error, "controller read failed");
                    self.read_failed(runner, &name, trigger);
                }
            }
        }
        if held.is_empty() {
            return;
        }
        let actuator = self.actuator.as_ref();
        let found = self.reads.read(|read| {
            Ok(held
                .iter()
                .map(|(name, _, resource)| {
                    let request = resource.spec();
                    let Holding { ended: holder_ended, records: holders } = actuator.holder(read, name, request)?;
                    let blockers = if holder_ended { actuator.release_blockers(read, name, request)? } else { Vec::new() };
                    Ok(Found { holder_ended, holders, usability: actuator.usability(read, request)?, holdings_complete: true, blockers })
                })
                .collect::<Vec<Result<Found, ReadError>>>())
        });
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                warn!(kind = K::NAME, %error, "controller read failed");
                for (name, trigger, _) in held {
                    self.read_failed(runner, &name, trigger);
                }
                return;
            }
        };
        for ((name, trigger, resource), found) in held.into_iter().zip(found) {
            // One whose read fails is looked at again by itself; the others are judged.
            let mut found = match found {
                Ok(found) => found,
                Err(error) => {
                    self.read_refused(runner, &name, trigger, resource.spec(), error);
                    continue;
                }
            };
            if let Some(holdings) = self.holdings.get(&name) {
                found.usability.extend(holdings.held.iter().cloned());
                found.holdings_complete = holdings.complete;
            }
            self.remember(runner, &name, resource.spec(), &found);
            let usable_now = found.usable();
            let usable_again = self.usable.insert(name.clone(), usable_now) == Some(false) && usable_now;
            if runner.flying(&name) {
                if matches!(trigger, Trigger::Dependency | Trigger::Recheck) {
                    // A release waiting out its backoff tries again now; one trying now tries
                    // again as soon as that try fails, since it may not have seen the change.
                    if let Some(wake) = self.release_wakes.get(&name) {
                        wake.notify_one();
                    }
                }
                if self.unrecorded.contains_key(&name) {
                    self.rechecked_after_flight.insert(name.clone());
                }
                if self.holding.contains(&name) && trigger == Trigger::Dependency {
                    self.stale_holdings.insert(name);
                }
                continue;
            }
            // Not on its own news, which the failed write's own landing is.
            if trigger > Trigger::Own {
                if let Some(backing) = self.unrecorded.remove(&name) {
                    runner.spawn(&name, std::future::ready(Done::Observed(Ok(backing), None)));
                    continue;
                }
            }
            let state = resource.state();
            // A holding of a realised resource changed: it is observed again, as a lost
            // environment ends the vessel running in it.
            let trigger = if self.actuator.holds() && trigger == Trigger::Dependency && matches!(state, LifecycleState::Realised { .. }) {
                Trigger::Recheck
            } else {
                trigger
            };
            if matches!(state, LifecycleState::Requested { .. }) && K::launch(resource.spec()).is_some() {
                // It is tried once its predecessor's end is recorded.
                if !self.end_predecessor(runner, &name).await {
                    continue;
                }
            }
            let judgement = judge::<K>(state);
            let spent = self.spent(resource.spec());
            // A holding kind requests and reads its holdings before any try it would make were
            // it usable, then is judged on them.
            if self.actuator.holds() && trigger != Trigger::Held {
                let unwaited = Found { usability: Vec::new(), holdings_complete: true, ..found.clone() };
                if act(state, &judgement, &unwaited, trigger, usable_again, spent) == Action::Realise {
                    self.perform(runner, &name, resource.spec().clone(), Action::Hold).await;
                    continue;
                }
            }
            let action = act(state, &judgement, &found, trigger, usable_again, spent);
            // One its provider had no room for waits for room, not for other news.
            if action == Action::Realise && self.awaiting_room.contains(&name) && !usable_again {
                continue;
            }
            self.perform(runner, &name, resource.spec().clone(), action).await;
        }
    }

    /// A successor launch `name` is requested: its predecessor, if still realised, is gone. False
    /// while the store does not take that.
    async fn end_predecessor(&mut self, runner: &mut Runner<Done>, name: &str) -> bool {
        let records = Arc::clone(&self.records);
        let owned = name.to_owned();
        let at = runner.now();
        let written = tokio::task::spawn_blocking(carry(move || records.finish_launch_request(&owned, at)))
            .await
            .unwrap_or_else(|error| Err(EngineError::Failed(format!("lifecycle write did not finish: {error}"))));
        let Err(error) = written else { return true };
        warn!(kind = K::NAME, name, %error, "the predecessor launch was not ended");
        let untaken = is_untaken(&error);
        if untaken {
            self.untaken(runner, name);
        }
        !untaken
    }

    async fn perform(&mut self, runner: &mut Runner<Done>, name: &str, request: K::Request, action: Action) {
        debug!(kind = K::NAME, name, ?action, "controller action");
        let actuator = Arc::clone(&self.actuator);
        let owned = name.to_owned();
        match action {
            Action::Nothing => {}
            Action::GiveUp { cause, retryable } => {
                self.record(runner, name, Step::Attempted(Outcome::Failed { cause, retryable })).await;
            }
            Action::Hold => {
                self.holding.insert(owned.clone());
                let span = info_span!("engine_controller.holdings", kind = K::NAME, name);
                runner.spawn(name, async move { Done::Held(actuator.holdings(&owned, &request).await) }.instrument(span));
            }
            Action::Observe => {
                // A holding kind's observation reads what it holds too, so that one adopted at
                // start, or observed again, follows its holdings as they are now.
                let holds = actuator.holds();
                if holds {
                    self.holding.insert(owned.clone());
                }
                let span = info_span!("engine_controller.observe", kind = K::NAME, name);
                runner.spawn(
                    name,
                    async move {
                        let (holdings, observed) = if holds {
                            actuator.observe_holding(&owned, &request).await
                        } else {
                            (None, actuator.observe(&owned, &request).await)
                        };
                        Done::Observed(observed, holdings)
                    }
                    .instrument(span),
                );
            }
            Action::Realise => {
                self.awaiting_room.remove(name);
                self.tried_at.insert(owned.clone(), self.room_opened);
                let span = info_span!("engine_controller.realise", kind = K::NAME, name);
                runner.spawn(name, async move { Done::Realised(actuator.realise(&owned, &request).await) }.instrument(span));
            }
            Action::BeginRelease { identity } => {
                if self.begin_release(runner, name, request.clone()).await {
                    self.release(runner, name, request, identity, false);
                }
            }
            Action::Release { identity, told_before } => self.release(runner, name, request, identity, told_before),
        }
    }

    /// Tears `name` down until it is gone.
    fn release(&mut self, runner: &mut Runner<Done>, name: &str, request: K::Request, identity: Option<String>, told_before: bool) {
        let wake = Arc::new(tokio::sync::Notify::new());
        self.release_wakes.insert(name.to_owned(), Arc::clone(&wake));
        let teardown = Teardown {
            wake,
            actuator: Arc::clone(&self.actuator),
            told: self.told.clone(),
            reads: self.reads.clone(),
            name: name.to_owned(),
            request,
            identity,
        };
        let span = info_span!("engine_controller.release", kind = K::NAME, name);
        runner.spawn(name, teardown.until_gone(told_before).instrument(span));
    }

    /// Writes `name`'s release decision, its holders and blockers read for the step itself; true
    /// once it is releasing. A refusal, as its gate finds a holder live or a blocker, or its log a
    /// record read since moved, waits for the change that wakes it: it is no failure. One the store
    /// does not take is decided again.
    async fn begin_release(&mut self, runner: &mut Runner<Done>, name: &str, request: K::Request) -> bool {
        let (records, actuator, reads) = (Arc::clone(&self.records), Arc::clone(&self.actuator), self.reads.clone());
        let (owned, home, at) = (name.to_owned(), self.records.home().to_owned(), runner.now());
        let written = tokio::task::spawn_blocking(carry(move || {
            let evidence = reads
                .read(|read| release_evidence(read, actuator.as_ref(), &owned, &request, &home))
                .map_err(|error| EngineError::Failed(format!("release evidence: {error}")))?;
            records.step(&owned, &Step::BeginRelease(evidence), at)
        }))
        .await
        .unwrap_or_else(|error| Err(EngineError::Failed(format!("lifecycle write did not finish: {error}"))));
        match written {
            Ok(()) => {
                self.unwritten.remove(name);
                true
            }
            Err(error @ (EngineError::Refused(_) | EngineError::Moved(_))) => {
                debug!(kind = K::NAME, name, %error, "release not decided yet");
                false
            }
            Err(error) => {
                warn!(kind = K::NAME, name, %error, "release decision not written");
                if is_untaken(&error) {
                    self.untaken(runner, name);
                }
                false
            }
        }
    }

    /// Withdraws what a person was told of things gone now, `name` the last of them: its own
    /// teardown says no more of it where what it was about is read no longer ([`withdraw_ended`]).
    /// Judged with its release recorded, so of releases that end together the last sees them all.
    async fn withdraw_ended(&self, name: &str) {
        let Some(told) = &self.told else { return };
        if let Err(error) = withdraw_ended(&*told.attentions, &told.namespace, &self.reads, self.records.home()).await {
            warn!(kind = K::NAME, name, %error, "what a person was told of a release could not be withdrawn");
        }
    }

    /// Records what a flight, or a pushed backing fact, found, and says what is decided for the
    /// resource at once (see [`Landed`]).
    async fn finish(&mut self, runner: &mut Runner<Done>, name: &str, done: Done) -> Landed {
        let resource = match self.records.get(name) {
            Ok(Some(resource)) => resource,
            Ok(None) => return Landed::Judge,
            // Observed again: what the flight found is found again, but a loss, which is kept.
            Err(error) => {
                warn!(kind = K::NAME, name, %error, "controller read failed; what the flight found is not recorded");
                if let Done::Observed(Ok(backing @ (Backing::Absent { .. } | Backing::Failed { .. })), _) = done {
                    self.unrecorded.insert(name.to_owned(), backing);
                }
                self.read_failed(runner, name, Trigger::Start);
                return Landed::Judge;
            }
        };
        let state = resource.state().clone();
        let kept = self.spent(resource.spec()) != Spent::GivesUp;
        let mut again = false;
        let mut waits = false;
        let observed = matches!(done, Done::Observed(Ok(_), _));
        // A new try ran: what it found decides any later one.
        let scheduled = if matches!(done, Done::Observed(..) | Done::Held(Ok(_))) { None } else { runner.unschedule(name) };
        if let Done::Observed(_, Some(holdings)) = &done {
            self.holdings.insert(name.to_owned(), holdings.clone());
        }
        match (done, &state) {
            (Done::Held(Ok(holdings)), _) => {
                self.holdings.insert(name.to_owned(), holdings);
            }
            (Done::Held(Err(failure)), LifecycleState::Requested { .. }) => {
                waits = self.failed(runner, &resource, failure, scheduled, kept).await;
            }
            // A realised resource's holdings read again: its observation, not this read, ends it.
            (Done::Held(Err(failure)), _) => warn!(kind = K::NAME, name, cause = ?failure.cause, "holdings could not be read"),
            (Done::Realised(Ok(identity)), _) => {
                let refused = self.record(runner, name, Step::Realised { identity: identity.clone() }).await;
                waits = refused.as_ref().is_some_and(is_untaken);
                if refused.is_none() && self.actuator.holds() {
                    again = self
                        .records
                        .get(name)
                        .ok()
                        .flatten()
                        .is_some_and(|resource| matches!(resource.state(), LifecycleState::Realised { .. }));
                }
                if let Some(EngineError::Refused(_)) = refused {
                    // It ended while the work ran: what the work made is torn down.
                    if !state.live() {
                        let request = resource.spec().clone();
                        let actuator = Arc::clone(&self.actuator);
                        let owned = name.to_owned();
                        runner.spawn(name, async move {
                            // No record is left to keep trying it: what this leaves is its kind's orphan sweep's.
                            if let Err(cause) = actuator.release(&owned, &request, Some(&identity)).await {
                                warn!(kind = K::NAME, name = owned, cause = %cause.detail, "what an ended request made could not be torn down");
                            }
                            Done::Released
                        });
                    }
                }
            }
            (Done::Realised(Err(failure)), _) => waits = self.failed(runner, &resource, failure, scheduled, kept).await,
            (Done::Released, state) if state.live() => {
                waits = self.record(runner, name, Step::Released).await.as_ref().is_some_and(is_untaken);
                if !waits {
                    self.withdraw_ended(name).await;
                }
            }
            (Done::Observed(Ok(Backing::Present { identity }), _), LifecycleState::Requested { .. }) => {
                waits = self.record(runner, name, Step::Realised { identity }).await.as_ref().is_some_and(is_untaken);
            }
            // Not found to adopt, or not found out: a requested resource is realised, on its
            // backoff after a failed try. Observing it again would learn no more than realising.
            (
                Done::Observed(Ok(Backing::Absent { .. } | Backing::Failed { .. } | Backing::Unseen), _),
                LifecycleState::Requested { .. },
            ) => {
                self.schedule(runner, name, Some(runner.now()));
            }
            // An entry of the record it was refused for changes the answer, and time does not.
            (Done::Observed(Err(cause), _), _)
                if self.unread_by(&cause).is_some_and(|unread| self.waits_for(runner, name, Trigger::Start, resource.spec(), unread)) =>
            {
                waits = true
            }
            (Done::Observed(Err(cause), _), LifecycleState::Requested { .. }) => {
                warn!(kind = K::NAME, name, ?cause, "observation failed; realised instead, on its backoff");
                self.schedule(runner, name, Some(runner.now()));
            }
            // Its release is decided: a backing gone or broken is what releasing it does, not a loss.
            (Done::Observed(Ok(Backing::Absent { .. } | Backing::Failed { .. }), _), LifecycleState::Releasing { .. }) => again = true,
            (Done::Observed(Ok(backing @ (Backing::Absent { .. } | Backing::Failed { .. })), _), LifecycleState::Realised { .. }) => {
                again = self.vanish(runner, name, resource.spec(), backing).await;
            }
            (Done::Observed(Err(cause), _), _) => {
                warn!(kind = K::NAME, name, ?cause, "observation failed");
                self.flight_failed(runner, name, Trigger::Start);
            }
            _ => {}
        }
        if observed {
            self.flight_failures.remove(name);
        }
        match (again, waits) {
            (true, _) => Landed::Again,
            (false, true) => Landed::Waits,
            (false, false) => Landed::Judge,
        }
    }

    /// Ends realised `name`, its `backing` found gone or broken, unless its holder has ended: then a
    /// release is due, running, or failed and to be tried again, and a backing gone or broken is what
    /// releasing it does, not a loss. One whose release waits for what its backing held is lost all
    /// the same: only its end says that those are gone too. Read from the store, not from what this
    /// controller holds in memory, so a failed release try does not hand the ending back to the next finding. True
    /// when the ending was left to the release. A finding that could not be recorded is kept until it
    /// is: a provider may tell of it only once, and observing would not find it again.
    async fn vanish(&mut self, runner: &mut Runner<Done>, name: &str, request: &K::Request, backing: Backing) -> bool {
        let cause = match &backing {
            Backing::Absent { reason } => VanishCause::Lost { reason: reason.clone() },
            Backing::Failed { reason } => VanishCause::Failed { reason: reason.clone() },
            Backing::Present { .. } | Backing::Unseen => return false,
        };
        match self.reads.read(|read| Ok(self.actuator.holder(read, name, request)?.ended && !self.actuator.holds_its_blockers(read, name)?))
        {
            Ok(true) => {
                debug!(kind = K::NAME, name, ?cause, "backing gone after its holder ended: the release ends it");
                true
            }
            Ok(false) => {
                // Told before this controller starts anything after `name`, so nothing newer is dropped.
                match self.write(runner, name, Step::Vanished { cause }).await {
                    None => self.actuator.vanished(name),
                    // It has ended already.
                    Some(EngineError::Refused(_) | EngineError::Unknown) => {}
                    Some(_) => {
                        self.unrecorded.insert(name.to_owned(), backing);
                        self.untaken(runner, name);
                    }
                }
                false
            }
            Err(error) => {
                self.unrecorded.insert(name.to_owned(), backing);
                self.read_refused(runner, name, Trigger::Start, request, error);
                false
            }
        }
    }

    /// Records a try at `resource`, made in its state here, that failed so, and schedules the next. A try
    /// made before the pending retry was due, as a wake makes, is not counted and leaves that
    /// retry where it was (`scheduled`): the failure limit counts the kind's retry schedule, not
    /// how often something woke the resource. True when the next try waits: a request that never
    /// reached its home is tried again once that home's front door changes or another home is the
    /// one to ask, not at once, and one whose failure the store did not take is tried again on that
    /// write's backoff. A request `kept`, for its release or because it stands, is not given up when
    /// its attempts are spent.
    async fn failed(
        &mut self,
        runner: &mut Runner<Done>,
        resource: &Controlled<K::Request>,
        failure: ProviderFailure,
        scheduled: Option<Timestamp>,
        kept: bool,
    ) -> bool {
        let name = resource.name();
        let retry_at = failure.retry_at.filter(|_| failure.retryable);
        let (cause, retryable) = (failure.cause, failure.retryable);
        let now = runner.now();
        if let Some(home) = failure.unreached {
            // Nothing is learned of the resource: the try is recorded with its cause and counts
            // none, and a retry a counted failure had stays due.
            self.write(runner, name, Step::FailedEarly { cause: cause.clone(), retryable }).await;
            warn!(kind = K::NAME, name, %home, cause = %cause.detail, "a try never reached its home; tried again once its front door changes or another home is asked");
            if let Some(at) = scheduled {
                runner.retry_at(name, at);
            }
            let actuator = Arc::clone(&self.actuator);
            let (request, asked) = (resource.spec().clone(), home.clone());
            runner.when_door_changes(name, &home, async move { actuator.asked_elsewhere(&request, &asked).await });
            return true;
        }
        if failure.no_room {
            // The try is recorded with its cause, which says what it waits for, and counts none.
            self.write(runner, name, Step::FailedEarly { cause: cause.clone(), retryable }).await;
            info!(kind = K::NAME, name, cause = %cause.detail, "no room; tried again once room opens");
            if self.tried_at.get(name) == Some(&self.room_opened) {
                self.awaiting_room.insert(name.to_owned());
            } else {
                self.missed_room.insert(name.to_owned());
            }
            return true;
        }
        if let Some(record) = failure.awaiting {
            // As for an unreached home: the try is recorded with its cause, so the resource says
            // what it waits on, and counts none; it runs again at the record's next change.
            self.write(runner, name, Step::FailedEarly { cause: cause.clone(), retryable }).await;
            info!(kind = K::NAME, name, record = %record.name, home = %record.home, cause = %cause.detail, "a try waits on a record; tried again once it changes");
            if let Some(at) = scheduled.into_iter().chain(retry_at).min() {
                runner.retry_at(name, at);
            }
            runner.when_record_changes(name, *record);
            return true;
        }
        match judge::<K>(resource.state()) {
            Judgement::Retrying { next, .. } if now < next => {
                self.write(runner, name, Step::FailedEarly { cause, retryable }).await;
                self.schedule(runner, name, retry_at.or(scheduled));
            }
            _ => {
                let outcome = Outcome::Failed { cause, retryable };
                let step = if kept { Step::Kept(outcome) } else { Step::Attempted(outcome) };
                if self.record(runner, name, step).await.as_ref().is_some_and(is_untaken) {
                    // No sooner than the provider said.
                    if let Some(at) = retry_at {
                        let due = runner.unschedule(name);
                        runner.retry_at(name, due.map_or(at, |due| due.max(at)));
                    }
                    return true;
                }
                self.schedule(runner, name, retry_at);
            }
        }
        false
    }

    /// Tries `name` again at `retry_at`, no sooner than its kind's backoff after the failure just
    /// recorded, while its failure limit allows another try. A failure that is not counted, such
    /// as a realised resource's failed release, is never retried on time.
    fn schedule(&mut self, runner: &mut Runner<Done>, name: &str, retry_at: Option<Timestamp>) {
        let Some(retry_at) = retry_at else { return };
        if let Ok(Some(Judgement::Retrying { next, .. })) =
            self.records.get(name).map(|resource| resource.map(|resource| judge::<K>(resource.state())))
        {
            runner.retry_at(name, retry_at.max(next));
        }
    }

    /// Applies `step` to `name` on a blocking thread: the home's write takes the store's lock.
    /// The engine's refusal, if it did not take the step; it is logged here.
    async fn write(&self, runner: &Runner<Done>, name: &str, step: Step) -> Option<EngineError> {
        let records = Arc::clone(&self.records);
        let owned = name.to_owned();
        let at = runner.now();
        let written = tokio::task::spawn_blocking(carry(move || records.step(&owned, &step, at)))
            .await
            .unwrap_or_else(|error| Err(EngineError::Failed(format!("lifecycle write did not finish: {error}"))));
        let error = written.err()?;
        warn!(kind = K::NAME, name, %error, "lifecycle step not taken");
        Some(error)
    }

    /// Applies `step` to `name` as [`Self::write`] does. One the store does not take is decided again.
    async fn record(&mut self, runner: &mut Runner<Done>, name: &str, step: Step) -> Option<EngineError> {
        let error = self.write(runner, name, step).await;
        match &error {
            Some(error) if is_untaken(error) => self.untaken(runner, name),
            _ => drop(self.unwritten.remove(name)),
        }
        error
    }

    /// The store did not take a step of `name`, or not read for one: it is looked at again on [`UNWRITTEN_RETRY_BACKOFF`].
    fn untaken(&mut self, runner: &mut Runner<Done>, name: &str) {
        let failures = self.unwritten.entry(name.to_owned()).or_default();
        *failures += 1;
        let delay = UNWRITTEN_RETRY_BACKOFF.delay(*failures);
        self.requeue_in(runner, name, Trigger::Retry, delay);
    }

    fn remember(&mut self, runner: &mut Runner<Done>, name: &str, request: &K::Request, found: &Found) {
        let mut depends = self.actuator.dependencies(request);
        depends.extend(found.usability.iter().map(|usability| usability.fact.clone()));
        depends.extend(found.blockers.iter().cloned());
        depends.extend(found.holders.iter().cloned());
        runner.link(name, depends);
    }

    /// What `name` is judged by could not be read. One refused for a record this build cannot decode
    /// is looked at again when an entry makes that record readable or deletes it, and not on time;
    /// any other, or one of a kind not followed here, on the backoff.
    fn read_refused(&mut self, runner: &mut Runner<Done>, name: &str, trigger: Trigger, request: &K::Request, error: ReadError) {
        if let Some(unreadable) = error.unreadable.clone() {
            if self.waits_for(runner, name, trigger, request, unreadable) {
                return;
            }
        }
        warn!(kind = K::NAME, name, %error, "controller read failed");
        self.read_failed(runner, name, trigger);
    }

    /// Links `name` to record `unreadable`, which this build cannot decode and `name` was refused
    /// for. Whether its next entry looks at `name` again: it does where its kind is followed here.
    fn waits_for(&mut self, runner: &mut Runner<Done>, name: &str, trigger: Trigger, request: &K::Request, unreadable: Identity) -> bool {
        let followed = self.follows().contains(&unreadable.kind);
        debug!(kind = K::NAME, name, record = unreadable.name, followed, "refused for a record this build cannot read");
        let mut depends = self.actuator.dependencies(request);
        depends.push(unreadable);
        runner.link(name, depends);
        if followed {
            let refused = self.refused.entry(name.to_owned()).or_insert(trigger);
            *refused = trigger.max(*refused);
        }
        followed
    }

    /// The kinds whose entries this controller hears of.
    fn follows(&self) -> Vec<KindCode> {
        std::iter::once(self.records.code()).chain(followed(self.actuator.as_ref())).collect()
    }

    /// The record this build cannot decode that `cause`, an observation's, was refused for.
    fn unread_by(&self, cause: &Cause) -> Option<Identity> {
        named_in(self.reads.unreadable(&self.follows()).ok()?, &cause.detail)
    }

    /// A read of `name`, woken for `trigger`, failed: it is looked at again on the backoff.
    fn read_failed(&mut self, runner: &mut Runner<Done>, name: &str, trigger: Trigger) {
        // A loss not recorded yet is told by nothing else, however long the store does not read.
        if self.unrecorded.contains_key(name) {
            return self.untaken(runner, name);
        }
        let failures = self.read_failures.entry(name.to_owned()).or_default();
        *failures += 1;
        let failures = *failures;
        self.requeue(runner, name, trigger, failures);
    }

    /// An observation of `name` failed: it is looked at again for `trigger` on the backoff.
    fn flight_failed(&mut self, runner: &mut Runner<Done>, name: &str, trigger: Trigger) {
        let failures = self.flight_failures.entry(name.to_owned()).or_default();
        *failures += 1;
        let failures = *failures;
        self.requeue(runner, name, trigger, failures);
    }

    /// Looks at `name` again for `trigger` after its `failures`-th failure in a row, on
    /// [`LOCAL_RETRY_BACKOFF`], unless those passed [`LOCAL_RETRY_LIMIT`].
    fn requeue(&mut self, runner: &mut Runner<Done>, name: &str, trigger: Trigger, failures: u32) {
        if failures > LOCAL_RETRY_LIMIT {
            warn!(kind = K::NAME, name, failures, "keeps failing; looked at again at its next event");
            return;
        }
        self.requeue_in(runner, name, trigger, LOCAL_RETRY_BACKOFF.delay(failures));
    }

    /// Looks at `name` again for `trigger` after `delay`. A try already due later is kept for its own
    /// time.
    fn requeue_in(&mut self, runner: &mut Runner<Done>, name: &str, trigger: Trigger, delay: Duration) {
        let delay = i64::try_from(delay.as_micros()).unwrap_or(i64::MAX);
        let at = runner.now().saturating_add(delay);
        let displaced = runner.unschedule(name);
        let requeued = self.requeued.entry(name.to_owned()).or_insert(Requeued { trigger, displaced: None });
        requeued.trigger = requeued.trigger.max(trigger);
        requeued.displaced = requeued.displaced.into_iter().chain(displaced).min();
        runner.retry_at(name, requeued.displaced.map_or(at, |displaced| displaced.min(at)));
    }

    fn forget(&mut self, runner: &mut Runner<Done>, name: &str) {
        self.requeued.remove(name);
        self.refused.remove(name);
        self.read_failures.remove(name);
        self.flight_failures.remove(name);
        self.unwritten.remove(name);
        self.unrecorded.remove(name);
        self.usable.remove(name);
        self.holdings.remove(name);
        self.stale_holdings.remove(name);
        self.rechecked_after_flight.remove(name);
        self.release_wakes.remove(name);
        self.awaiting_room.remove(name);
        self.tried_at.remove(name);
        self.missed_room.remove(name);
        runner.forget(name);
    }
}

/// Whether the store failed to take a step, rather than refused it for what it holds.
fn is_untaken(error: &EngineError) -> bool {
    matches!(error, EngineError::Failed(_))
}

/// One release's teardown, tried until the thing is gone.
struct Teardown<K: LifecycleKind, A: Actuator<K>> {
    actuator: Arc<A>,
    /// Ends a backoff early: a record the release depends on changed, or a host probe asks for it.
    wake: Arc<tokio::sync::Notify>,
    told: Option<Told>,
    reads: StoreReads,
    name: String,
    request: K::Request,
    identity: Option<String>,
}

impl<K, A> Teardown<K, A>
where
    K: LifecycleKind,
    K::Request: Clone + Send + Sync + 'static,
    A: Actuator<K>,
{
    /// Tries the teardown on [`RELEASE_RETRY_BACKOFF`] until it succeeds, or sooner when a record
    /// it depends on changes, as the Clone a worktree's removal waits on becomes Ready. From
    /// [`RELEASE_TOLD_AFTER`] failures in a row a person is told what could not be removed and
    /// why; once it is gone they are told no longer, as they are when `told_before` says a
    /// controller before this one may have told them.
    async fn until_gone(self, told_before: bool) -> Done {
        let mut failures = 0;
        let mut failing_since = None;
        let mut looked_at = true;
        loop {
            match self.actuator.release(&self.name, &self.request, self.identity.as_deref()).await {
                Ok(()) => {
                    if told_before || failing_since.is_some() {
                        self.tell(None).await;
                    }
                    return Done::Released;
                }
                Err(cause) => {
                    failures += 1;
                    warn!(kind = K::NAME, name = self.name, failures, cause = %cause.detail, "release failed; tried again");
                    // What is found once a stopped vessel runs again is another failure than its being
                    // stopped, which a person may have answered by starting it.
                    if !std::mem::replace(&mut looked_at, !cause.detail.contains(NOT_LOOKED_AT)) && looked_at {
                        failing_since = None;
                    }
                    if failures >= RELEASE_TOLD_AFTER {
                        let since = *failing_since.get_or_insert_with(flotilla_resources::clock::now);
                        self.tell(Some((&cause, since))).await;
                    }
                    tokio::select! {
                        () = tokio::time::sleep(RELEASE_RETRY_BACKOFF.delay(failures)) => {}
                        () = self.wake.notified() => {
                            debug!(kind = K::NAME, name = self.name, failures, "release tried again: what it waits on changed");
                        }
                    }
                }
            }
        }
    }

    /// Tells a person that the release keeps failing for a cause, as it has since a time, or,
    /// with none, that it no longer does.
    ///
    /// Other releases may be about the same subject, as a vessel's resources are, so one that
    /// succeeds withdraws what another still failing told; that one tells it again at its next
    /// failure. While one is open it stands for them all, and a person's acknowledgement answers
    /// each failing since before it.
    async fn tell(&self, failing: Option<(&Cause, DateTime<Utc>)>) {
        let Some(told) = &self.told else { return };
        let about = self.reads.read(|read| self.actuator.told_about(read, &self.name, &self.request));
        let (convoy, what) = match about {
            Ok(Some(about)) => about,
            Ok(None) => return,
            Err(error) => {
                warn!(kind = K::NAME, name = self.name, %error, "what a failing release is about could not be read");
                return;
            }
        };
        let fact = Fact::ReclaimRefused { convoy, what };
        let told = match failing {
            Some((cause, since)) => {
                let subject = fact.subject();
                match told.attentions.open(&told.namespace, Some(fact.sender()), Some(&subject)).await {
                    Ok(open)
                        if open.iter().any(|open| {
                            open.subject == subject && (!open.reason.contains(NOT_LOOKED_AT) || cause.detail.contains(NOT_LOOKED_AT))
                        }) =>
                    {
                        return
                    }
                    Ok(_) => {
                        let reason = format!("{} {} {TRIED_AGAIN}{}", K::NAME, self.name, cause.detail);
                        told.attentions.raise(&told.namespace, &Attention::new(fact, reason, since)).await
                    }
                    Err(error) => Err(error),
                }
            }
            None => told.attentions.clear(&told.namespace, fact.sender(), &fact.subject()).await,
        };
        if let Err(error) = told {
            warn!(kind = K::NAME, name = self.name, %error, "a failing release could not be told to a person");
        }
    }
}

#[cfg(test)]
mod tests;
