//! The shared lifecycle (ADR 0064's table, `specs/primitives/machines/lifecycle.qnt`).
//!
//! Seven kinds share one machine: vessels, environments, checkouts, clones,
//! image builds, terminal sessions and processes. A thing is requested, realised once its
//! home observes it under the expected identity, releasing once its home decides to tear it
//! down, and gone once released or observed absent. Each try at realising it is an [`Attempted`] edge (R4);
//! a request that never realises gives up when its attempts are spent. A
//! try made before the pending retry was due is a [`FailedEarly`] edge, which
//! counts nothing, so the limit counts the retry schedule rather than wakes.
//! [`Lifecycle<K>`] is that machine, with each kind's opaque request as its
//! spec; the state carries the attempt tally while Requested, the realised
//! identity, the ending once Gone, and the cause given up with.
//!
//! The spec's Requested carries its attempt history, and `GiveUp` is judged
//! by Ensure's exhaustion rule over it. Here Requested keeps only the tally
//! the `Attempted` edges leave (D2: a decision reads no log).
//!
//! Storage: the engine provides the storable state ([`LifecycleState`]) and
//! history ([`LifecycleEvent`]); a lifecycle kind's stored row (its request's
//! columns, `#[store(state)] State<LifecycleState>` and the edge log) is
//! declared by whoever owns its request, with a kind code of its own.

use std::marker::PhantomData;

use flotilla_schema::{Described, EdgeEvent, Stored, Text};
use serde::{Deserialize, Serialize};

use crate::{
    attempt, edges, states, Admission, AttemptPolicy, Cause, EdgeDef, EdgePayload, Ended, Failure, Gathered, Handle, InputRead, Kind,
    Machine, MachineDef, NoRecords, Outcome, Ref, Source, StateValue, Table, Version, WrongState,
};

/// One kind sharing the lifecycle: its name, request and retry policy.
pub trait LifecycleKind: 'static {
    const NAME: &'static str;
    /// What a caller asks for; the resource's immutable spec. Opaque here.
    type Request: Clone;
    /// The kind's ADR 0047 additive column defaults, as [`Machine::STORED_DEFAULTS`].
    const STORED_DEFAULTS: &'static [(&'static str, &'static str, i64)] = &[];
    /// The kind's [`Machine::DESCRIBED`].
    const DESCRIBED: &'static [Described] = &[];
    /// The policy `give_up` judges the attempts against.
    fn policy() -> AttemptPolicy {
        DEFAULT_POLICY
    }
    /// For a kind whose resources are launches of a name: [`Machine::launch`].
    fn launch(_request: &Self::Request) -> Option<(&str, u64)> {
        None
    }
    /// [`Machine::numbered`].
    fn numbered(request: Self::Request, _n: u64) -> Self::Request {
        request
    }
}

/// One second, in the engine's microseconds.
const SECOND: i64 = 1_000_000;

/// Three consecutive failures, backing off from one second to a minute.
pub const DEFAULT_POLICY: AttemptPolicy = AttemptPolicy { max_failures: 3, base: SECOND, factor: 2, cap: 60 * SECOND };

/// The shared lifecycle machine for kind `K`.
pub struct Lifecycle<K: LifecycleKind>(PhantomData<fn() -> K>);

/// How a lifecycle ended after release or disappearance.
#[derive(Clone, Debug, PartialEq, Eq, Stored)]
pub enum Ending {
    #[store(code = "rl")]
    #[store(level = "neutral")]
    Released,
    #[store(code = "lo")]
    #[store(level = "warn")]
    Lost,
    #[store(code = "fa")]
    #[store(level = "critical")]
    Failed { reason: Text },
}

/// The observation that ended a realised lifecycle.
///
/// A lost thing may carry why its home lost it (`cgroup_oom`, say): the
/// reason travels in the `Vanish` edge's arguments, so readers find it in the
/// log entry that ended the record, and the stored [`Ending`] stays `Lost`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "VanishCauseRecord")]
pub enum VanishCause {
    Lost { reason: Option<String> },
    Failed { reason: String },
}

impl VanishCause {
    /// Lost, with no reason known.
    pub const fn lost() -> Self {
        VanishCause::Lost { reason: None }
    }

    /// Why the thing vanished, when the home said.
    pub fn reason(&self) -> Option<&str> {
        match self {
            VanishCause::Lost { reason } => reason.as_deref(),
            VanishCause::Failed { reason } => Some(reason),
        }
    }
}

/// Every `Vanish` cause the log holds: the current shape, and (shim `vanish-cause-bare-lost`) the
/// bare `Lost` written before a lost thing carried its reason, which retires when no log holds it.
#[derive(Deserialize)]
#[serde(untagged)]
enum VanishCauseRecord {
    Current(CurrentVanishCause),
    Bare(BareVanishCause),
}

#[derive(Deserialize)]
enum CurrentVanishCause {
    Lost {
        #[serde(default)]
        reason: Option<String>,
    },
    Failed {
        reason: String,
    },
}

#[derive(Deserialize)]
enum BareVanishCause {
    Lost,
}

impl From<VanishCauseRecord> for VanishCause {
    fn from(record: VanishCauseRecord) -> Self {
        match record {
            VanishCauseRecord::Current(CurrentVanishCause::Lost { reason }) => VanishCause::Lost { reason },
            VanishCauseRecord::Current(CurrentVanishCause::Failed { reason }) => VanishCause::Failed { reason },
            VanishCauseRecord::Bare(BareVanishCause::Lost) => VanishCause::lost(),
        }
    }
}

impl From<&VanishCause> for Ending {
    fn from(cause: &VanishCause) -> Self {
        match cause {
            VanishCause::Lost { .. } => Self::Lost,
            VanishCause::Failed { reason } => Self::Failed { reason: reason.as_str().into() },
        }
    }
}

states! {
    /// The spec's `State`: `Requested(history) | Realised(str) | Releasing(held) | Gone(Ending) |
    /// GaveUp(str)`. Requested keeps the tally of the spec's attempt history:
    /// consecutive failures since the last success, and the latest.
    pub enum LifecycleState => LifecycleLabel {
        Requested { failures: u32, #[store(flatten)] last_failure: Option<Failure> } = "rq",
        /// Observed under `identity`.
        Realised { identity: Text } = "rl",
        /// Its teardown is decided, on its holder's end with nothing live depending on it: it takes
        /// no new dependent, and is live until its teardown completes or it vanishes. `identity`
        /// is the one it was realised under, if it was.
        #[store(level = "neutral")]
        Releasing { identity: Option<Text> } = "rg",
        #[store(level = "neutral")]
        Gone { ending: Ending } = "go",
        /// The attempts were spent, the last failing with `cause`.
        #[store(level = "critical")]
        GaveUp { #[store(flatten)] cause: Cause } = "gu",
    }
}

/// One edge event of any lifecycle kind: `EdgeEventOf<Lifecycle<K>>` for
/// every `K`, since the kinds share the labels, edges and arguments.
pub type LifecycleEvent = EdgeEvent<LifecycleLabel, LifecycleEdgeKind, EdgePayload<LifecycleEdge>>;

impl LifecycleLabel {
    /// Spec `live`: see [`LifecycleState::live`].
    pub fn live(self) -> bool {
        matches!(self, LifecycleLabel::Requested | LifecycleLabel::Realised | LifecycleLabel::Releasing)
    }
}

impl LifecycleState {
    /// Requested, with no attempt yet.
    pub const fn requested() -> Self {
        LifecycleState::Requested { failures: 0, last_failure: None }
    }

    /// Spec `live`: not ended, Releasing included, so what it occupies stays counted until it is
    /// gone.
    pub fn live(&self) -> bool {
        self.label().live()
    }

    /// Spec `accepting`: live and not releasing, so a new dependent may still take it.
    pub fn accepting(&self) -> bool {
        matches!(self, LifecycleState::Requested { .. } | LifecycleState::Realised { .. })
    }

    /// Spec `releasing`.
    pub fn releasing(&self) -> bool {
        matches!(self, LifecycleState::Releasing { .. })
    }

    /// Spec `realised`.
    pub fn realised(&self) -> bool {
        matches!(self, LifecycleState::Realised { .. })
    }

    /// Spec `gone`.
    pub fn gone(&self) -> bool {
        matches!(self, LifecycleState::Gone { .. })
    }

    /// The identity the thing is realised under, while Realised, and while Releasing what it was
    /// realised under.
    pub fn identity(&self) -> Option<&str> {
        match self {
            LifecycleState::Realised { identity } => Some(identity),
            LifecycleState::Releasing { identity } => identity.as_deref(),
            _ => None,
        }
    }

    /// The cause it gave up with, once GaveUp.
    pub fn cause(&self) -> Option<&Cause> {
        match self {
            LifecycleState::GaveUp { cause } => Some(cause),
            _ => None,
        }
    }
}

/// The home observed the thing under `identity` (spec `Realise`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Realise {
    pub identity: String,
    pub observed: Ref<Realisation>,
}

/// Its home decides to tear the thing down (spec `BeginRelease`): a holder has ended and nothing
/// live depends on it, as the records each names show.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeginRelease {
    pub holders: Ref<Holders>,
    pub blockers: Ref<Blockers>,
}

/// The thing was torn down on purpose (spec `Release`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub teardown: Ref<Teardown>,
}

/// A realised thing disappeared without a release (spec `Vanish`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vanish {
    pub cause: VanishCause,
    pub observed: Ref<Absence>,
}

/// One try at realising the thing, and how it ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempted {
    pub outcome: Outcome,
}

/// A try that is not counted failed (spec `FailedEarly`): one made before the pending retry was
/// due, whose cause replaces the last failure's, which keeps its time, so the retry stays when it
/// was; or one with no failure since the last success, whose cause is recorded with the tally
/// still none. When a try is early, or says nothing of the resource, is the caller's judgement:
/// backoff timing is outside this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedEarly {
    pub cause: Cause,
    pub retryable: bool,
}

/// The request's attempts are spent, the last failing with `cause` (spec `GiveUp`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GiveUp {
    pub cause: Cause,
}

edges! {
    pub enum LifecycleEdge => LifecycleEdgeKind {
        Realise(Realise) = "rl",
        BeginRelease(BeginRelease) = "br",
        Release(Release) = "rs",
        Vanish(Vanish) = "va",
        GiveUp(GiveUp) = "gu",
        Attempted(Attempted) = "at",
        FailedEarly(FailedEarly) = "fe",
    }
}

/// What the home observes of the realised thing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    pub identity: String,
}

/// The home's observation of a realised thing; absent until it exists.
pub struct Realisation;
impl Kind for Realisation {
    const NAME: &'static str = "realisation";
    type Value = Observed;
}

/// Whether a release's teardown has completed.
pub struct Teardown;
impl Kind for Teardown {
    const NAME: &'static str = "teardown";
    type Value = bool;
}

/// Whether the home observes the thing as absent.
pub struct Absence;
impl Kind for Absence {
    const NAME: &'static str = "absence";
    type Value = bool;
}

/// Whether one of a thing's holders has explicitly ended, from the holders' records: an end is a
/// latch, and a holder that cannot be read has not ended.
pub struct Holders;
impl Kind for Holders {
    const NAME: &'static str = "holders";
    type Value = bool;
}

/// How many live records depend on a thing, so must end before it is torn down: the checkouts and
/// sessions in an environment.
pub struct Blockers;
impl Kind for Blockers {
    const NAME: &'static str = "blockers";
    type Value = usize;
}

/// Whether a thing a request depends on, such as the environment a checkout is made in, is
/// releasing: it takes no new dependent (spec `accepting`).
pub struct Fence;
impl Kind for Fence {
    const NAME: &'static str = "fence";
    type Value = bool;
}

/// The reference an admission reads [`Fence`] under: the request's own.
pub const REQUEST: &str = "request";

/// The spec's `Refusal`, variant for variant, and admission's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleRefusal {
    /// The resource is Gone or GaveUp; carries the end's reason.
    Ended(&'static str),
    WrongState,
    MissingEvidence,
    /// A thing the request depends on is releasing, so takes no new dependent.
    Fenced,
}

impl From<Ended<LifecycleLabel>> for LifecycleRefusal {
    fn from(ended: Ended<LifecycleLabel>) -> Self {
        LifecycleRefusal::Ended(ended.reason)
    }
}

impl From<WrongState<LifecycleLabel, LifecycleEdgeKind>> for LifecycleRefusal {
    fn from(_: WrongState<LifecycleLabel, LifecycleEdgeKind>) -> Self {
        LifecycleRefusal::WrongState
    }
}

/// What lifecycle gates and admission read.
pub trait LifecycleWorld:
    Source<Realisation> + Source<Teardown> + Source<Absence> + Gathered<Holders> + Gathered<Blockers> + Gathered<Fence>
{
}
impl<T> LifecycleWorld for T where
    T: Source<Realisation> + Source<Teardown> + Source<Absence> + Gathered<Holders> + Gathered<Blockers> + Gathered<Fence> + ?Sized
{
}

/// An in-memory lifecycle world, for tests, replay and conformance.
#[derive(Default)]
pub struct MemoryLifecycleWorld {
    pub realisations: Table<Realisation>,
    pub teardowns: Table<Teardown>,
    pub absences: Table<Absence>,
    pub holders: Table<Holders>,
    pub blockers: Table<Blockers>,
    pub fences: Table<Fence>,
}

impl Gathered<Holders> for MemoryLifecycleWorld {
    fn gather(&self, reference: &Ref<Holders>) -> Option<(Vec<InputRead>, &bool)> {
        self.holders.gather(reference)
    }
}

impl Gathered<Blockers> for MemoryLifecycleWorld {
    fn gather(&self, reference: &Ref<Blockers>) -> Option<(Vec<InputRead>, &usize)> {
        self.blockers.gather(reference)
    }
}

impl Gathered<Fence> for MemoryLifecycleWorld {
    fn gather(&self, reference: &Ref<Fence>) -> Option<(Vec<InputRead>, &bool)> {
        self.fences.gather(reference)
    }
}

impl Source<Realisation> for MemoryLifecycleWorld {
    fn lookup(&self, reference: &Ref<Realisation>) -> Option<(Version, &Observed)> {
        self.realisations.lookup(reference)
    }
}

impl Source<Teardown> for MemoryLifecycleWorld {
    fn lookup(&self, reference: &Ref<Teardown>) -> Option<(Version, &bool)> {
        self.teardowns.lookup(reference)
    }
}

impl Source<Absence> for MemoryLifecycleWorld {
    fn lookup(&self, reference: &Ref<Absence>) -> Option<(Version, &bool)> {
        self.absences.lookup(reference)
    }
}

impl<K: LifecycleKind> Machine for Lifecycle<K> {
    const NAME: &'static str = K::NAME;
    const STORED_DEFAULTS: &'static [(&'static str, &'static str, i64)] = K::STORED_DEFAULTS;
    const DESCRIBED: &'static [Described] = K::DESCRIBED;
    type Request = K::Request;
    type Spec = K::Request;
    type State = LifecycleState;
    type Edge = LifecycleEdge;
    type Write = NoRecords;
    type Refusal = LifecycleRefusal;
    type World = dyn LifecycleWorld;

    fn launch(spec: &K::Request) -> Option<(&str, u64)> {
        K::launch(spec)
    }

    fn numbered(spec: K::Request, n: u64) -> K::Request {
        K::numbered(spec, n)
    }

    fn definition() -> MachineDef<Self> {
        use LifecycleLabel::*;
        MachineDef::new(Requested)
            .edge(
                EdgeDef::<Self, Realise>::new()
                    .from([Requested])
                    .to([Realised])
                    .changes(["identity"])
                    .gate("the home observes the thing under the given identity", gate_realise)
                    .effect(|_, _, realise| LifecycleState::Realised { identity: realise.identity.as_str().into() }),
            )
            .edge(
                EdgeDef::<Self, BeginRelease>::new()
                    .from([Requested, Realised])
                    .to([Releasing])
                    .changes(["identity"])
                    .gate("a holder has ended and nothing live depends on the thing", gate_begin_release)
                    .effect(|_, state, _| LifecycleState::Releasing { identity: state.identity().map(Text::from) }),
            )
            .edge(
                EdgeDef::<Self, Release>::new()
                    .from([Requested, Realised, Releasing])
                    .to([Gone])
                    .gate("the teardown is complete", gate_release)
                    .changes(["ending"])
                    .effect(|_, _, _| LifecycleState::Gone { ending: Ending::Released }),
            )
            .edge(
                EdgeDef::<Self, Vanish>::new()
                    .from([Realised, Releasing])
                    .to([Gone])
                    .gate("the home observes the thing absent", gate_vanish)
                    .changes(["ending"])
                    .effect(|_, _, vanish| LifecycleState::Gone { ending: Ending::from(&vanish.cause) }),
            )
            .edge(
                EdgeDef::<Self, Attempted>::new()
                    .from([Requested])
                    .to([Requested])
                    .changes(["failures", "last_failure"])
                    .ungated("an attempt reports how a try ended; giving up judges the tally it leaves")
                    .effect(attempted),
            )
            .edge(
                EdgeDef::<Self, FailedEarly>::new()
                    .from([Requested])
                    .to([Requested])
                    .changes(["last_failure"])
                    .gate("a counted, retryable failure is pending and the attempts are not exhausted", gate_failed_early)
                    .effect(failed_early),
            )
            .edge(
                EdgeDef::<Self, GiveUp>::new()
                    .from([Requested])
                    .to([GaveUp])
                    .changes(["cause"])
                    .gate("the attempts are exhausted, the last failing with this cause", gate_give_up)
                    .effect(|_, _, give_up| LifecycleState::GaveUp { cause: give_up.cause.clone() }),
            )
            .end(Gone, "the thing is gone")
            .end(GaveUp, "the request gave up")
    }

    /// A request is admitted unless something it depends on is releasing, as that one's release
    /// decided with nothing depending on it. A request that depends on nothing reads nothing to
    /// refuse it.
    fn admit(admission: &mut Admission<'_, Lifecycle<K>>, request: K::Request) -> Result<(K::Request, LifecycleState), LifecycleRefusal> {
        if admission.gather(&Ref::<Fence>::new(REQUEST)) == Some(&true) {
            return Err(LifecycleRefusal::Fenced);
        }
        Ok((request, LifecycleState::requested()))
    }
}

// Spec: `o.present and o.matches`.
fn gate_realise<K: LifecycleKind>(h: &mut Handle<'_, Lifecycle<K>>, edge: &Realise) -> Result<(), LifecycleRefusal> {
    match h.read(&edge.observed) {
        Some(observed) if observed.identity == edge.identity => Ok(()),
        _ => Err(LifecycleRefusal::MissingEvidence),
    }
}

// Spec: `o.holderEnded and o.unblocked`. Holders that cannot be read have not ended, and blockers
// that cannot be read may be live.
fn gate_begin_release<K: LifecycleKind>(h: &mut Handle<'_, Lifecycle<K>>, edge: &BeginRelease) -> Result<(), LifecycleRefusal> {
    let ended = h.gather(&edge.holders) == Some(&true);
    let unblocked = h.gather(&edge.blockers) == Some(&0);
    if ended && unblocked {
        Ok(())
    } else {
        Err(LifecycleRefusal::MissingEvidence)
    }
}

// Spec: `o.teardownComplete`.
fn gate_release<K: LifecycleKind>(h: &mut Handle<'_, Lifecycle<K>>, edge: &Release) -> Result<(), LifecycleRefusal> {
    if h.read(&edge.teardown) == Some(&true) {
        Ok(())
    } else {
        Err(LifecycleRefusal::MissingEvidence)
    }
}

// Spec: `o.absent`.
fn gate_vanish<K: LifecycleKind>(h: &mut Handle<'_, Lifecycle<K>>, edge: &Vanish) -> Result<(), LifecycleRefusal> {
    if h.read(&edge.observed) == Some(&true) {
        Ok(())
    } else {
        Err(LifecycleRefusal::MissingEvidence)
    }
}

fn attempted<K: LifecycleKind>(h: &mut Handle<'_, Lifecycle<K>>, state: LifecycleState, edge: &Attempted) -> LifecycleState {
    let (failures, last_failure) = match state {
        LifecycleState::Requested { failures, .. } => attempt::tally(failures, &edge.outcome, h.now()),
        // The edge leaves only Requested.
        _ => attempt::tally(0, &edge.outcome, h.now()),
    };
    LifecycleState::Requested { failures, last_failure }
}

/// The spec's attempt history from a lifecycle's log edges, in order: an `Attempted` edge
/// appends its outcome, and a `FailedEarly` edge replaces the last failure's.
pub fn attempt_history<'a>(edges: impl IntoIterator<Item = &'a LifecycleEdge>) -> Vec<Outcome> {
    let mut history = Vec::new();
    for edge in edges {
        match edge {
            LifecycleEdge::Attempted(attempted) => history.push(attempted.outcome.clone()),
            LifecycleEdge::FailedEarly(early) => {
                if let Some(last @ Outcome::Failed { .. }) = history.last_mut() {
                    *last = Outcome::Failed { cause: early.cause.clone(), retryable: early.retryable };
                }
            }
            _ => {}
        }
    }
    history
}

// Spec: `pending(h) or not(failedLast(h))`: the last attempt failed, may be retried, and the
// failures are not spent; or no attempt has failed since the last success.
fn gate_failed_early<K: LifecycleKind>(h: &mut Handle<'_, Lifecycle<K>>, _: &FailedEarly) -> Result<(), LifecycleRefusal> {
    match h.state() {
        LifecycleState::Requested { failures, last_failure: Some(last) }
            if last.retryable && *failures > 0 && *failures < K::policy().max_failures.max(1) =>
        {
            Ok(())
        }
        LifecycleState::Requested { failures: 0, .. } => Ok(()),
        _ => Err(LifecycleRefusal::MissingEvidence),
    }
}

fn failed_early<K: LifecycleKind>(h: &mut Handle<'_, Lifecycle<K>>, state: LifecycleState, edge: &FailedEarly) -> LifecycleState {
    match state {
        LifecycleState::Requested { failures, last_failure: Some(last) } if failures > 0 => LifecycleState::Requested {
            failures,
            last_failure: Some(Failure { at: last.at, cause: edge.cause.clone(), retryable: edge.retryable }),
        },
        LifecycleState::Requested { failures: 0, .. } => LifecycleState::Requested {
            failures: 0,
            last_failure: Some(Failure { at: h.now(), cause: edge.cause.clone(), retryable: edge.retryable }),
        },
        // The gate admits only these.
        other => other,
    }
}

// Spec: `exhausted(h) and lastCauseIs(h, o.cause)`, judged by the shared
// retry judgement over the Requested tally: the lifecycle has no windows.
fn gate_give_up<K: LifecycleKind>(h: &mut Handle<'_, Lifecycle<K>>, edge: &GiveUp) -> Result<(), LifecycleRefusal> {
    let (failures, last) = match h.state() {
        LifecycleState::Requested { failures, last_failure } => (*failures, last_failure.as_ref()),
        _ => (0, None),
    };
    let retry = attempt::retry(h, &K::policy(), failures, last);
    if retry.exhausted() && retry.last_cause.as_ref() == Some(&edge.cause) {
        Ok(())
    } else {
        Err(LifecycleRefusal::MissingEvidence)
    }
}
