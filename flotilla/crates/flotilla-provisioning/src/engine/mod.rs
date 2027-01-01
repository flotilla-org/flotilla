//! The engine's provisioning kinds, their only path: each kind's records, lifecycle homes,
//! controller and actuator (#3629).
//!
//! In progress, suspect and next attempt are judgements, never stored.

pub mod access_deliveries;
pub mod account;
pub mod artifacts;
pub mod checkout_actuator;
pub mod checkouts;
pub mod clone_actuator;
pub mod clones;
pub mod controller;
pub mod decided;
pub mod definitions;
pub mod environment_actuator;
pub mod environments;
pub mod feeder_actuator;
pub mod feeders;
pub mod host_observation;
pub mod hosts;
pub mod image_build_actuator;
pub mod image_builds;
#[cfg(test)]
mod in_place_tests;
pub mod kind_cursor;
pub mod kinds;
pub mod launch_log;
pub mod leasing;
pub mod manifest_root;
pub mod observations;
pub mod plain_controlled;
pub mod plain_records;
pub mod projects;
pub(crate) mod provenance;
pub mod reached;
pub mod reads;
pub mod reclaims;
pub mod record_feed;
pub mod repositories;
pub mod terminal_actuator;
pub mod terminals;
#[cfg(test)]
mod tests;
pub mod vessel;
pub mod vessel_actuator;
pub use flotilla_engine_store::watch;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use flotilla_engine_store::store::{Read, StoreError};
use flotilla_engine_store::{views::Views, StoreLog};
use flotilla_resources::lifecycle_reads::RequestError;
use flotilla_schema::{read::Recorded, Identity, IndexQuery, Kind, State, StateOf, Timestamp};
use flotilla_state_machines::{
    machines::{
        lifecycle::{
            Absence, Attempted, BeginRelease, Blockers, FailedEarly, Fence, GiveUp, Holders, Lifecycle, LifecycleEdge, LifecycleKind,
            LifecycleRefusal, LifecycleState, MemoryLifecycleWorld, Observed, Realisation, Realise, Release, Teardown, Vanish,
        },
        vessel::VesselKind,
    },
    Cause, Gathered, Home, InputRead, Log, LogError, MemoryLog, Outcome, Ref, Resource, Source, Version, WriteError,
};

use crate::stored::{
    checkout::{CheckoutFacts, CheckoutKind},
    clone::{CloneFacts, CloneKind},
    environment::EnvironmentKind,
    image_build::ImageBuildKind,
    process::ProcessKind,
    process_facts::ProcessLaunchFacts,
    terminal_facts::TerminalLaunchFacts,
    terminal_session::TerminalSessionKind,
};

/// The provisioning kinds' engine homes at this home.
#[derive(Clone)]
pub struct ProvisioningLifecycles {
    pub environments: Arc<dyn Lifecycles<EnvironmentKind>>,
    /// The facts the Environment controller stages for each launch's Realise edge.
    pub environment_facts: launch_log::StagedFacts,
    pub image_builds: Arc<dyn Lifecycles<ImageBuildKind>>,
    /// The image build port every image build reader, demander and retrier goes through.
    pub image_build_records: Arc<image_builds::EngineImageBuilds>,
    pub clones: Arc<dyn Lifecycles<CloneKind>>,
    /// The facts the Clone controller stages for each launch's Realise edge.
    pub clone_facts: launch_log::StagedFacts<CloneFacts>,
    pub checkouts: Arc<dyn Lifecycles<CheckoutKind>>,
    /// The facts the Checkout controller stages for each launch's Realise edge.
    pub checkout_facts: launch_log::StagedFacts<CheckoutFacts>,
    /// The checkout port every checkout reader and requester goes through.
    pub checkout_records: Arc<checkouts::EngineCheckouts>,
    /// TerminalSession, each launch a resource (layer 7).
    pub terminal_sessions: Arc<dyn Lifecycles<TerminalSessionKind>>,
    /// The facts the TerminalSession controller stages for each launch's Realise edge.
    pub terminal_facts: launch_log::StagedFacts<TerminalLaunchFacts>,
    /// The terminal port every terminal session reader and requester goes through.
    pub terminal_records: Arc<terminals::EngineTerminals>,
    /// Process, each feeder launch a resource of its own.
    pub processes: Arc<dyn Lifecycles<ProcessKind>>,
    /// The facts the Process controller stages for each launch's Realise edge.
    pub process_facts: launch_log::StagedFacts<ProcessLaunchFacts>,
    /// The feeder port every feeder process reader and requester goes through.
    pub feeder_records: Arc<feeders::EngineFeeders>,
    /// Vessel, its lease placed on its pinned host (layer 7, Q6).
    pub vessels: Arc<dyn Lifecycles<VesselKind>>,
    /// Where each lease's host cap is armed for its create.
    pub vessel_caps: leasing::Caps,
}

/// One thing a reconciler observed about a resource's realisation, with the evidence the
/// lifecycle gate reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// One try at realising it ended so. A failure is followed by a give-up with its cause,
    /// which the engine accepts once the kind's policy is spent.
    Attempted(Outcome),
    /// One try ended so, as [`Step::Attempted`], but its request is kept once its attempts are
    /// spent, not given up: its release tears down what a failed try may have left.
    Kept(Outcome),
    /// A try made before its pending retry was due failed so; it is not counted. Nothing is
    /// written when the pending failure already says this.
    FailedEarly { cause: Cause, retryable: bool },
    /// It is observed under `identity`.
    Realised { identity: String },
    /// Its teardown is decided, on what its holders and blockers are read to be: see
    /// [`BeginRelease`]. Read for the step, so the log refuses it once a record read has moved.
    BeginRelease(ReleaseEvidence),
    /// Its teardown completed.
    Released,
    /// It is observed absent.
    Vanished { cause: flotilla_state_machines::machines::lifecycle::VanishCause },
}

/// A value read from the records it rests on, with those reads: see
/// [`flotilla_state_machines::Gathered`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gather<T> {
    pub reads: Vec<InputRead>,
    pub value: T,
}

/// What a release is decided on: whether any of its holders has ended, and how many live records
/// block it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseEvidence {
    pub holders: Gather<bool>,
    pub blockers: Gather<usize>,
}

/// The read of record `identity` as this home's step records it: at this home, by its kind's
/// name, so the log checks it as it writes; at another home, as evidence the log does not check.
pub fn record_read(read: &mut Read<'_>, identity: &Identity, here: &str) -> Result<InputRead, StoreError> {
    let kind = read.kind_name(identity.kind).map_or_else(|| identity.kind.to_string(), str::to_owned);
    let version = match read.resolve(identity.kind, &identity.name, &identity.home)? {
        Some(id) => read.version(identity.kind, id)?.map(Version),
        None => None,
    };
    let kind = if identity.home == here { kind } else { format!("{kind} at {}", identity.home) };
    Ok(InputRead { kind: kind.into(), name: identity.name.clone(), version })
}

/// [`record_read`] on a views read.
pub(crate) fn viewed_read(read: &reads::Reading, identity: &Identity, here: &str) -> InputRead {
    let kind = read.kind_name(identity.kind).map_or_else(|| identity.kind.to_string(), str::to_owned);
    let version = read.views().version(identity.kind, &identity.name, &identity.home).map(Version);
    let kind = if identity.home == here { kind } else { format!("{kind} at {}", identity.home) };
    InputRead { kind: kind.into(), name: identity.name.clone(), version }
}

/// The world a step or an admission reads: the step's own evidence about the resource, and what
/// was gathered for it from the store.
#[derive(Default)]
struct StepWorld {
    evidence: MemoryLifecycleWorld,
    holders: Option<Gather<bool>>,
    blockers: Option<Gather<usize>>,
    fence: Option<Gather<bool>>,
}

impl Source<Realisation> for StepWorld {
    fn lookup(&self, reference: &Ref<Realisation>) -> Option<(Version, &Observed)> {
        self.evidence.lookup(reference)
    }
}

impl Source<Teardown> for StepWorld {
    fn lookup(&self, reference: &Ref<Teardown>) -> Option<(Version, &bool)> {
        self.evidence.lookup(reference)
    }
}

impl Source<Absence> for StepWorld {
    fn lookup(&self, reference: &Ref<Absence>) -> Option<(Version, &bool)> {
        self.evidence.lookup(reference)
    }
}

fn gathered<T>(gather: &Option<Gather<T>>) -> Option<(Vec<InputRead>, &T)> {
    gather.as_ref().map(|gather| (gather.reads.clone(), &gather.value))
}

impl Gathered<Holders> for StepWorld {
    fn gather(&self, _: &Ref<Holders>) -> Option<(Vec<InputRead>, &bool)> {
        gathered(&self.holders)
    }
}

impl Gathered<Blockers> for StepWorld {
    fn gather(&self, _: &Ref<Blockers>) -> Option<(Vec<InputRead>, &usize)> {
        gathered(&self.blockers)
    }
}

impl Gathered<Fence> for StepWorld {
    fn gather(&self, _: &Ref<Fence>) -> Option<(Vec<InputRead>, &bool)> {
        gathered(&self.fence)
    }
}

/// Reads, for a request's admission, whether something it depends on is releasing.
pub type Dependencies<R> = Arc<dyn Fn(&R) -> Result<Option<Gather<bool>>, String> + Send + Sync>;

/// A request for `name` that its newest launch cannot serve while that launch is releasing: it is
/// neither taken by a new holder nor replaced until its teardown ends it.
pub(crate) fn releasing(kind: &str, name: &str, launch: &str) -> EngineError {
    EngineError::Failed(format!("{kind} {name} is being released ({launch})"))
}

/// Why a request for `what` made no launch, as its requester is told: one refused because a record it
/// was judged on moved says so, for the requester to read that record again.
pub(crate) fn not_requested(what: &str, error: &EngineError) -> RequestError {
    let said = format!("request {what}: {error}");
    match error {
        EngineError::Moved(_) => RequestError::Moved(said),
        _ => RequestError::Failed(said),
    }
}

/// One try at the launch of `of` that serves `request`, a `noun`'s: its newest launch while that
/// accepts holders, else the next launch after it, or its first. A newest launch `conflicts`
/// refuses, naming why, is held for another request and serves none.
pub(crate) fn serve_launch<K: LifecycleKind>(
    lifecycles: &dyn Lifecycles<K>,
    of: &str,
    request: &K::Request,
    conflicts: impl FnOnce(&K::Request) -> Option<String>,
    noun: &str,
) -> Result<String, EngineError>
where
    K::Request: Clone,
{
    let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
    let Some(held) = lifecycles.newest_launch(of)? else {
        return lifecycles.request(of, request.clone(), now).map(|created| created.name().to_owned());
    };
    if let Some(conflict) = conflicts(held.spec()) {
        return Err(EngineError::Failed(conflict));
    }
    if held.state().accepting() {
        Ok(held.name().to_owned())
    } else if held.state().releasing() {
        Err(releasing(noun, of, held.name()))
    } else {
        lifecycles.replace_launch(of, held.name(), request.clone(), now)
    }
}

/// Why the engine did not take a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    /// The machine refused it.
    Refused(LifecycleRefusal),
    /// The engine holds no resource of that name.
    Unknown,
    /// Another write took the launch first: `latest` is the name's newest launch now. Read again.
    Raced { latest: String },
    /// A record the step read moved before it was written: the write that moved it wakes the
    /// resource, which is stepped again against what it is now.
    Moved(String),
    /// The host's home held the lease: its disk is below the free-space floor, or its live leases
    /// fill its cap. Nothing was written.
    Held(String),
    /// The log or the declaration failed; nothing was written.
    Failed(String),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::Refused(refusal) => write!(f, "refused: {refusal:?}"),
            EngineError::Unknown => write!(f, "not held by the engine"),
            EngineError::Raced { latest } => write!(f, "another write launched {latest} first"),
            EngineError::Moved(moved) => write!(f, "{moved}"),
            EngineError::Held(error) | EngineError::Failed(error) => write!(f, "{error}"),
        }
    }
}

impl From<LogError> for EngineError {
    fn from(error: LogError) -> Self {
        match error.moved() {
            Some(_) => EngineError::Moved(error.to_string()),
            None => EngineError::Failed(error.to_string()),
        }
    }
}

impl<K: LifecycleKind> From<WriteError<Lifecycle<K>>> for EngineError {
    fn from(error: WriteError<Lifecycle<K>>) -> Self {
        match error {
            WriteError::Refused(refusal) => EngineError::Refused(refusal),
            WriteError::Unknown(_) => EngineError::Unknown,
            WriteError::Log(error) if error.moved().is_some() => EngineError::Moved(error.to_string()),
            other => EngineError::Failed(format!("{other:?}")),
        }
    }
}

/// The engine's resources of one lifecycle kind at this home: their single writer.
pub trait Lifecycles<K: LifecycleKind>: Send + Sync {
    /// The home the resources are homed at, and that their references to this home's resources name.
    fn home(&self) -> &str;

    /// The resource as the engine holds it.
    fn get(&self, name: &str) -> Result<Option<Resource<Lifecycle<K>>>, EngineError>;

    /// This home's live resources (Requested, Realised or Releasing), as the engine holds them.
    fn live(&self) -> Result<Vec<Resource<Lifecycle<K>>>, EngineError>;

    /// This home's newest launch of `of`, for a kind whose resources are launches
    /// ([`crate::stored::Launches`]); none for any other kind.
    fn newest_launch(&self, of: &str) -> Result<Option<Resource<Lifecycle<K>>>, EngineError>;

    /// Requests `name`; it starts Requested. For a kind whose resources are launches, `name` is
    /// the name the request is a launch of, its log numbers the launch, and the resource returned
    /// carries the launch's name; it is refused as [`EngineError::Raced`] once `name` has a launch
    /// here, whose successor only [`Lifecycles::replace_launch`] requests.
    fn request(&self, name: &str, request: K::Request, at: Timestamp) -> Result<Resource<Lifecycle<K>>, EngineError>;

    /// Requests the launch of `name` that succeeds launch `replaces`, serialized with this home's
    /// other launch requests, and returns its name. A retry after the successor was requested returns that
    /// successor.
    fn replace_launch(&self, name: &str, replaces: &str, request: K::Request, at: Timestamp) -> Result<String, EngineError>;

    /// Finish the predecessor ending implied by a durable successor request before provider work.
    fn finish_launch_request(&self, name: &str, at: Timestamp) -> Result<(), EngineError>;

    /// Applies `step` to `name` with the step's own evidence. A failed attempt is followed by a
    /// give-up with its cause, kept only if the engine accepts it.
    fn step(&self, name: &str, step: &Step, at: Timestamp) -> Result<Resource<Lifecycle<K>>, EngineError>;
}

/// A lifecycle kind whose live resources (Requested, Realised or Releasing) a declared partial
/// index holds: its home reads them there, never the whole kind.
pub trait LiveKind: LifecycleKind<Request: Recorded> {
    /// Its state, read in place.
    const STATE: StateOf<Self::Request, State<LifecycleState>>;
    fn live() -> IndexQuery<'static, Self::Request>;
}

macro_rules! live_kind {
    ($($kind:ty),*) => {$(
        impl LiveKind for $kind {
            const STATE: StateOf<Self::Request, State<LifecycleState>> = <Self as LifecycleKind>::Request::STATE;
            fn live() -> IndexQuery<'static, Self::Request> {
                <Self as LifecycleKind>::Request::live()
            }
        }
    )*};
}

live_kind!(EnvironmentKind, ImageBuildKind, CloneKind, CheckoutKind, TerminalSessionKind, ProcessKind, VesselKind);

/// A log that reads its home's live resources of kind `K`.
pub trait LiveLog<K: LifecycleKind>: Log<Lifecycle<K>> {
    fn live(&self) -> Result<Vec<Arc<Resource<Lifecycle<K>>>>, LogError>;
}

/// The store's views read through the kind's `live` index at the log's home. One this build cannot
/// decode is left out: a controller judges each it is given, and that one at the entry that makes
/// it readable.
impl<K> LiveLog<K> for StoreLog
where
    K: LiveKind,
    StoreLog: Log<Lifecycle<K>>,
    Resource<Lifecycle<K>>: Kind + Send + Sync,
{
    fn live(&self) -> Result<Vec<Arc<Resource<Lifecycle<K>>>>, LogError> {
        let read = Views::of(self.store()).and_then(|views| views.read()).map_err(LogError::new)?;
        let live = read.select_at::<_, Resource<Lifecycle<K>>>(&K::live(), self.home()).map_err(LogError::new)?;
        Ok(live.found.into_iter().map(|found| found.value).collect())
    }
}

/// The in-memory log reads the live resources it holds.
impl<K: LifecycleKind> LiveLog<K> for MemoryLog<Lifecycle<K>> {
    fn live(&self) -> Result<Vec<Arc<Resource<Lifecycle<K>>>>, LogError> {
        Ok(self.resources()?.into_iter().filter(|resource| resource.state().live()).collect())
    }
}

/// A [`Home`] over a log as the kind's [`Lifecycles`]. Its steps run at once: each writes under
/// the version it read, and the log refuses one whose resource another step moved first.
pub struct LifecycleHome<K: LifecycleKind, L: Log<Lifecycle<K>>> {
    name: String,
    home: Home<Lifecycle<K>, L>,
    /// Held across a launch's request, replacement or predecessor's end: each reads which launch
    /// of the name is newest before it writes, and no stored record refuses a second launch.
    launching: Mutex<()>,
    dependencies: Option<Dependencies<K::Request>>,
}

impl<K: LifecycleKind, L: Log<Lifecycle<K>>> LifecycleHome<K, L> {
    /// `home` writing at the home it is named by.
    pub fn new(name: impl Into<String>, home: Home<Lifecycle<K>, L>) -> Self {
        Self { name: name.into(), home, launching: Mutex::new(()), dependencies: None }
    }

    /// This home, refusing a request while what `dependencies` reads it depends on is releasing:
    /// a checkout is not made in an environment being released.
    pub fn depending(mut self, dependencies: Dependencies<K::Request>) -> Self {
        self.dependencies = Some(dependencies);
        self
    }

    /// The world `request`'s admission reads.
    fn admission(&self, request: &K::Request) -> Result<StepWorld, EngineError> {
        let fence = match &self.dependencies {
            Some(dependencies) => dependencies(request).map_err(EngineError::Failed)?,
            None => None,
        };
        Ok(StepWorld { fence, ..StepWorld::default() })
    }

    /// The home, for a read of its log.
    pub fn home(&self) -> &Home<Lifecycle<K>, L> {
        &self.home
    }

    fn launching(&self) -> MutexGuard<'_, ()> {
        self.launching.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The world a step's gate reads: the step's own evidence about `name`.
fn evidence(name: &str, step: &Step) -> StepWorld {
    let mut world = StepWorld::default();
    let evidence = &mut world.evidence;
    match step {
        Step::Realised { identity } => {
            evidence.realisations.put(&Ref::new(name), Observed { identity: identity.clone() });
        }
        Step::Released => {
            evidence.teardowns.put(&Ref::new(name), true);
        }
        Step::Vanished { .. } => {
            evidence.absences.put(&Ref::new(name), true);
        }
        Step::BeginRelease(ReleaseEvidence { holders, blockers }) => {
            world.holders = Some(holders.clone());
            world.blockers = Some(blockers.clone());
        }
        Step::Attempted(_) | Step::Kept(_) | Step::FailedEarly { .. } => {}
    }
    world
}

/// The edge an early failure writes over `state`: none when its pending failure already has
/// this cause, so a burst of early tries failing alike writes nothing.
fn failed_early(state: &LifecycleState, cause: &Cause, retryable: bool) -> Option<FailedEarly> {
    match state {
        LifecycleState::Requested { last_failure: Some(last), .. } if last.cause == *cause && last.retryable == retryable => None,
        _ => Some(FailedEarly { cause: cause.clone(), retryable }),
    }
}

/// Ends launch `name`'s predecessor, the newest launch of its name numbered below it, when it is
/// still realised: a successor's request authorizes it. A launch with no predecessor, or one
/// already ended, needs nothing.
fn finish_predecessor<K: LifecycleKind, L: Log<Lifecycle<K>>>(
    home: &Home<Lifecycle<K>, L>,
    name: &str,
    at: Timestamp,
) -> Result<(), EngineError> {
    let held = home.get(name)?.ok_or(EngineError::Unknown)?;
    let Some((of, n)) = K::launch(held.spec()) else { return Ok(()) };
    let Some(previous) = home.newest_launch(of, Some(n))? else { return Ok(()) };
    match previous.state() {
        LifecycleState::Realised { .. } | LifecycleState::Releasing { .. } => {
            let previous_name = previous.name();
            let cause = flotilla_state_machines::machines::lifecycle::VanishCause::lost();
            let step = Step::Vanished { cause: cause.clone() };
            home.apply_to(&previous, Vanish { cause, observed: Ref::new(previous_name) }, &evidence(previous_name, &step), at)?;
            Ok(())
        }
        LifecycleState::Gone { .. } | LifecycleState::GaveUp { .. } => Ok(()),
        LifecycleState::Requested { .. } => Err(EngineError::Failed("predecessor is still requested".into())),
    }
}

/// The launch numbered just below launch `resource` of its name, at `home`.
fn predecessor<K: LifecycleKind, L: Log<Lifecycle<K>>>(
    home: &Home<Lifecycle<K>, L>,
    resource: &Resource<Lifecycle<K>>,
) -> Result<Option<Arc<Resource<Lifecycle<K>>>>, EngineError> {
    let Some((of, n)) = K::launch(resource.spec()) else { return Ok(None) };
    Ok(home.newest_launch(of, Some(n))?)
}

impl<K, L> Lifecycles<K> for LifecycleHome<K, L>
where
    K: LifecycleKind,
    K::Request: Send + Sync,
    L: LiveLog<K> + Send + Sync,
{
    fn home(&self) -> &str {
        &self.name
    }

    fn get(&self, name: &str) -> Result<Option<Resource<Lifecycle<K>>>, EngineError> {
        Ok(self.home.get(name)?.map(|resource| Resource::clone(&resource)))
    }

    fn live(&self) -> Result<Vec<Resource<Lifecycle<K>>>, EngineError> {
        Ok(self.home.log().live()?.iter().map(|resource| Resource::clone(resource)).collect())
    }

    fn newest_launch(&self, of: &str) -> Result<Option<Resource<Lifecycle<K>>>, EngineError> {
        Ok(self.home.newest_launch(of, None)?.map(|resource| Resource::clone(&resource)))
    }

    fn request(&self, name: &str, request: K::Request, at: Timestamp) -> Result<Resource<Lifecycle<K>>, EngineError> {
        let _launching = match K::launch(&request) {
            Some((of, _)) => {
                if of != name {
                    return Err(EngineError::Failed(format!("a request for {name} is a launch of {of}")));
                }
                let launching = self.launching();
                if let Some(held) = self.home.newest_launch(of, None)? {
                    return Err(EngineError::Raced { latest: held.name().to_owned() });
                }
                Some(launching)
            }
            None => None,
        };
        let world = self.admission(&request)?;
        Ok(self.home.create(name, request, &world, at)?.resource)
    }

    fn replace_launch(&self, name: &str, replaces: &str, request: K::Request, at: Timestamp) -> Result<String, EngineError> {
        let _launching = self.launching();
        if K::launch(&request).is_none_or(|(of, _)| of != name) {
            return Err(EngineError::Failed(format!("a replacement of {replaces} is no launch of {name}")));
        }
        let latest = self.home.newest_launch(name, None)?.ok_or(EngineError::Unknown)?;
        let latest_name = latest.name().to_owned();
        if latest_name != replaces {
            // A retry after the successor was requested: it ends its predecessor and serves.
            let retried = matches!(latest.state(), LifecycleState::Requested { .. })
                && predecessor(&self.home, &latest)?.is_some_and(|previous| previous.name() == replaces);
            if retried {
                finish_predecessor(&self.home, &latest_name, at)?;
                return Ok(latest_name);
            }
            return Err(EngineError::Failed(format!("launch {replaces} is no longer latest ({latest_name})")));
        }
        if matches!(latest.state(), LifecycleState::Requested { .. }) {
            return Err(EngineError::Failed("cannot replace a launch that is still requested".into()));
        }
        // Only the durable Requested record authorizes ending its predecessor.
        let world = self.admission(&request)?;
        let next = self.home.create(name, request, &world, at)?.resource.name().to_owned();
        finish_predecessor(&self.home, &next, at)?;
        Ok(next)
    }

    fn finish_launch_request(&self, name: &str, at: Timestamp) -> Result<(), EngineError> {
        let _launching = self.launching();
        finish_predecessor(&self.home, name, at)
    }

    fn step(&self, name: &str, step: &Step, at: Timestamp) -> Result<Resource<Lifecycle<K>>, EngineError> {
        let world = evidence(name, step);
        let current = self.home.get(name)?.ok_or(EngineError::Unknown)?;
        let current = Resource::clone(&current);
        let apply = |resource: &Resource<Lifecycle<K>>, edge: LifecycleEdge| {
            self.home.apply_to(resource, edge, &world, at).map(|(next, _)| next).map_err(EngineError::from)
        };
        match step {
            Step::Attempted(outcome) | Step::Kept(outcome) => {
                apply_attempt::<K, _>(current, outcome, matches!(step, Step::Attempted(_)), apply)
            }
            Step::FailedEarly { cause, retryable } => match failed_early(current.state(), cause, *retryable) {
                Some(edge) => apply(&current, edge.into()),
                None => Ok(current),
            },
            Step::Realised { identity } => apply(&current, Realise { identity: identity.clone(), observed: Ref::new(name) }.into()),
            Step::BeginRelease(_) => apply(&current, BeginRelease { holders: Ref::new(name), blockers: Ref::new(name) }.into()),
            Step::Released => apply(&current, Release { teardown: Ref::new(name) }.into()),
            Step::Vanished { cause } => apply(&current, Vanish { cause: cause.clone(), observed: Ref::new(name) }.into()),
        }
    }
}

/// Finish a durable exhausted attempt before accepting another report of the same failure.
/// Each edge is written under the version its decision read, so a step that read the resource
/// before another moved it is refused rather than tallied twice; a failed GiveUp therefore
/// resumes without retallying. One that `gives_up` not is only recorded.
fn apply_attempt<K: LifecycleKind, E>(
    current: Resource<Lifecycle<K>>,
    outcome: &Outcome,
    gives_up: bool,
    mut apply: impl FnMut(&Resource<Lifecycle<K>>, LifecycleEdge) -> Result<Resource<Lifecycle<K>>, E>,
) -> Result<Resource<Lifecycle<K>>, E> {
    let cause = match outcome {
        Outcome::Failed { cause, .. } => Some(cause),
        _ => None,
    };
    let exhausted = |resource: &Resource<Lifecycle<K>>| match reads::judge::<K>(resource.state()) {
        reads::Judgement::Exhausted { last } => Some(last),
        _ => None,
    };
    let mut current = current;
    if exhausted(&current).as_ref().is_none_or(|last| Some(last) != cause) {
        current = apply(&current, Attempted { outcome: outcome.clone() }.into())?;
    }
    if let Some(cause) = cause.filter(|_| gives_up && exhausted(&current).is_some()) {
        current = apply(&current, GiveUp { cause: cause.clone() }.into())?;
    }
    Ok(current)
}

/// The old object a launch key (`<old>#<n>`) is of, split at the last `#`, so an old name
/// holding a `#` of its own is kept whole.
pub fn launched(name: &str) -> &str {
    flotilla_resources::launch_name::LaunchName::launch_of(name)
}
