//! The Checkout controller's provider work (#3108): the shared [`Controller`] realises a checkout
//! launch by making its branch at its path in its environment, and releases it once its holder
//! has ended.
//!
//! - **Realise** makes a worktree of its clone's launch, a local clone seeded from that launch, or
//!   a fresh clone of its URL; or, for a checkout a convoy adopted where it was found, sees that
//!   it is there. A convoy continuing a repository's branch continues it instead. A local clone
//!   that could not share its source's objects is staged as the launch's [`CheckoutFacts`].
//! - **Waits**, which are not tries: it is tried only while its environment is realised and, for
//!   a worktree or local clone, its clone's launch is realised. A clone launch that ended is never
//!   realised again, so the checkout gives up with it, saying why.
//! - **The holder** is the engine Convoy the launch was created under, at the version its
//!   requester read: it has ended at the first entry after that version that delivers or
//!   abandons it, read from the Convoy's log rather than from its current state.
//! - **Release** waits until its convoy's crew's terminal sessions are gone, so no crew writes to
//!   it once its work is judged. Then it removes it: plainly when its work is clean and every commit it holds is on a
//!   remote, and archived first otherwise. It never refuses. An adopted checkout is never removed
//!   from disk.
//! - **Its vessel's end** ends it: once the environment it was made in is recorded as ended, which
//!   its home records only of a backing its provider said had stopped or gone, it is released with
//!   nothing to remove. An environment that merely does not answer has not ended, and is waited for.
//! - **What a crew left** in a vessel whose launch closed while its convoy goes on, as a rolled
//!   crew's: looked at once the crew is gone, while the vessel still runs ([`LeftBehind`]). That says
//!   whether the vessel is kept once it stops, and whether a person is told when it is gone.
//!
//! [`Controller`]: super::controller::Controller

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

use async_trait::async_trait;
use chrono::DateTime;
use flotilla_engine_store::store::StoreError;
use flotilla_engine_store::views::ResourceLog;
use flotilla_protocol::LifecycleReading;
use flotilla_resources::attentions::{Attention, Attentions, Fact, Reclaiming, Sender};
use flotilla_resources::{
    checkout_records::{launched, CheckoutHolder, CheckoutRecords, Inspection},
    clone_records::gave_up,
    relaunches::{closed, stopped},
    CheckoutSpec, CloneCredentials, HOST_DIRECT_NAME_PREFIX,
};
use flotilla_schema::CodeEnum;
use flotilla_schema::{read::EngineRead, reads::carry, ChangeItem, Identity, Kind, KindCode, ReadError as Unread, Text};
use flotilla_state_machines::{
    machines::{
        convoy::{Convoy as EngineConvoy, ConvoyId, ConvoyLabel, ConvoySpec},
        lifecycle::{Lifecycle, LifecycleLabel, LifecycleState},
        vessel::{VesselKind, VesselSpec},
    },
    Cause, CauseCategory, Resource,
};
use flotilla_vcs::vcs::{CheckoutMaterialisationError, LocalCloneIntent, LocalCloneRequest};
use tracing::warn;

use super::{
    checkouts::{checkout_holder, spec_of},
    clone_actuator::{classify, environment_host_name, CloneFailure},
    controller::{cause_told, Actuator, Backing, Holding, ProviderFailure, Told, Usability},
    environment_actuator::{environment_realised, has_ended, live},
    launch_log::StagedFacts,
    reads::{failures_of, keyed, newest_found, ReadError, Reading, StoreReads, View},
};
use crate::{
    checkout_runtime::{managed_checkout_reason, CheckoutRemoval, CheckoutRemovalOutcome, PreparedCheckout, RemovalOwner},
    stored::{
        checkout::{CheckoutFacts, CheckoutKind, CheckoutRequest, Source},
        clone::{CloneKind, CloneRequest},
        environment::EnvironmentKind,
        terminal_session::{TerminalSessionKind, TerminalSessionRequest},
        Holder, Launches,
    },
};

/// A checkout's provider work in its environment: what the Checkout controller asks of the host.
#[async_trait]
pub trait CheckoutProvider: Send + Sync + 'static {
    /// Why nothing can be made in `environment` yet, such as a running vessel this host has still
    /// to take up after a restart; its host names the checkouts there again once it can.
    fn waits_for(&self, _environment: &str) -> Option<String> {
        None
    }
    /// Why a checkout that could not be made in `environment` waits rather than fails: the
    /// environment is gone, or stopped answering. None where it runs and answers.
    async fn gone_or_silent(&self, _environment: &str) -> Option<String> {
        None
    }
    /// Whether `path` exists in `environment`; `None` where it is not on this host, as in a vessel.
    async fn path_exists(&self, environment: &str, path: &str) -> Result<Option<bool>, String>;
    /// Makes a worktree of the clone at `clone_path` on `branch`, from `base` when the branch is
    /// new, at `target`, registered as `reason`. An existing target is a retry and is recovered.
    async fn create_worktree(
        &self,
        environment: &str,
        clone_path: &str,
        branch: &str,
        base: Option<&str>,
        target: &str,
        reason: &str,
    ) -> Result<PreparedCheckout, CheckoutMaterialisationError>;
    /// Continues `branch` from its remote in a worktree of the clone at `clone_path`, at `target`.
    async fn continue_worktree(
        &self,
        environment: &str,
        clone_path: &str,
        branch: &str,
        target: &str,
        reason: &str,
    ) -> Result<PreparedCheckout, CheckoutMaterialisationError>;
    /// Makes the fresh clone `clone` says.
    async fn create_fresh_clone(&self, environment: &str, clone: FreshClone<'_>) -> Result<PreparedCheckout, String>;
    /// Makes a local clone as `request` says; how it was made short of what was asked, if it was.
    async fn create_local_clone(
        &self,
        environment: &str,
        request: LocalCloneRequest<'_>,
    ) -> Result<(PreparedCheckout, Option<String>), String>;
    /// Inspects the checkout of `spec` at `path` now, against what its holder records of its
    /// branch's change request.
    async fn inspect(&self, environment: &str, path: &str, spec: &CheckoutSpec, against: Against<'_>) -> Result<Inspection, String>;
    /// Removes a checkout as `removal` says, saving work that exists nowhere else under what
    /// `owner` names.
    async fn remove(&self, environment: &str, removal: &CheckoutRemoval, owner: &RemovalOwner) -> Result<CheckoutRemovalOutcome, String>;
    /// Whether the clone at `path` holds work its removal would save.
    async fn holds_unsaved(&self, _environment: &str, _path: &str, _owner: &RemovalOwner) -> Result<bool, String> {
        Err("its work cannot be looked at here".into())
    }
    /// Restores the registration protection of the worktree at `target` of the clone at
    /// `clone_path`, registered as `reason`. Idempotent: a protected worktree stays so.
    async fn protect(&self, _environment: &str, _clone_path: &str, _target: &str, _reason: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Whether a new branch may be made: one that is already a forge change request's head is
/// refused. `Ok(Some)` names the conflict, which gives the launch up; `Err` is a lookup that
/// failed, tried again. `asking` names the question, so asking it again is the lookup already
/// asked.
#[async_trait]
pub trait BranchValidation: Send + Sync + 'static {
    async fn validate_new_branch(
        &self,
        repository: &str,
        branch: &str,
        continuing: bool,
        asking: &str,
    ) -> Result<Option<String>, BranchLookupError>;

    /// Returns once a home other than `home`, which a lookup never reached, looks up `repository`'s
    /// branches.
    async fn looked_up_elsewhere(&self, _repository: &str, _home: &str) {
        std::future::pending().await
    }
}

/// Why a branch was not validated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchLookupError {
    /// The lookup never reached `home`, whose forge observer looks the branch up in forge
    /// repository `repository` (`<forge> <repository>`): nothing is learned of the branch until
    /// `home` is heard again, or another home looks it up.
    /// `host` names `home` to a person.
    Unreached { home: String, host: String, repository: String, reason: String },
    /// The lookup was asked and is not answered yet (#4800): request `message`, held at
    /// `message_home`, waits for the forge observer at `host`, as `reason` says. Its record's next
    /// change is when to ask again.
    Waiting { host: String, message: String, message_home: String, reason: String },
    /// The lookup failed.
    Failed(String),
}

impl std::fmt::Display for BranchLookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreached { reason, .. } | Self::Waiting { reason, .. } | Self::Failed(reason) => f.write_str(reason),
        }
    }
}

/// No forge to ask: every new branch may be made.
pub struct NoBranchValidation;

#[async_trait]
impl BranchValidation for NoBranchValidation {
    async fn validate_new_branch(&self, _: &str, _: &str, _: bool, _: &str) -> Result<Option<String>, BranchLookupError> {
        Ok(None)
    }
}

/// A fresh clone of `url` at `target` on `branch`, from `base` when the branch is new, with
/// `credentials` delivered into the environment before Git runs; `continuing` continues the
/// branch from its remote instead.
#[derive(Clone, Copy, Debug)]
pub struct FreshClone<'a> {
    pub url: &'a str,
    pub branch: &'a str,
    pub base: Option<&'a str>,
    pub target: &'a str,
    pub credentials: &'a CloneCredentials,
    pub continuing: bool,
}

/// What a checkout's holder supplies its making and its inspection: whether it continues the
/// repository's branch, the credentials a fresh clone carries, the owner its registration names,
/// the repository's URL as the holder names it, and the change request its branch is expected to
/// have.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckoutInputs {
    pub continuing: bool,
    pub credentials: CloneCredentials,
    pub owner: Option<String>,
    pub repository_url: Option<String>,
    /// The change request associated with the branch, by its forge number.
    pub change_request: Option<String>,
    /// The holder searched the forge for the branch's change request, so that none associated
    /// means none exists.
    pub change_request_searched: bool,
}

/// What a checkout is inspected against: its holder's association of its branch with a change
/// request in the repository at `repository_url`, and the inspection held before, whose landing
/// evidence the inspection need not fetch again.
#[derive(Clone, Copy, Debug, Default)]
pub struct Against<'a> {
    pub repository_url: Option<&'a str>,
    pub change_request: Option<&'a str>,
    pub change_request_searched: bool,
    pub held: Option<&'a Inspection>,
    /// The branch's ref on its remote is read too.
    pub remote: bool,
}

/// Where a checkout's [`CheckoutInputs`] come from: its holder's records.
#[async_trait]
pub trait HolderInputs: Send + Sync + 'static {
    async fn inputs(&self, holder: Option<&CheckoutHolder>, spec: &CheckoutSpec) -> Result<CheckoutInputs, String>;
}

/// A holder that supplies nothing but its convoy's name as the owner: tests, and holders whose records
/// carry no inputs yet.
pub struct NamedHolderInputs;

#[async_trait]
impl HolderInputs for NamedHolderInputs {
    async fn inputs(&self, holder: Option<&CheckoutHolder>, _: &CheckoutSpec) -> Result<CheckoutInputs, String> {
        let owner = holder.map(|CheckoutHolder::Convoy { name, .. }| launched(name).to_owned());
        Ok(CheckoutInputs { owner, ..CheckoutInputs::default() })
    }
}

const ENVIRONMENT: KindCode = <Resource<Lifecycle<EnvironmentKind>> as Kind>::CODE;
const CLONE: KindCode = <Resource<Lifecycle<CloneKind>> as Kind>::CODE;
/// A branch lookup's request: a launch waiting on one is looked at again at its record's change.
const MESSAGE: KindCode = <Resource<flotilla_state_machines::machines::message::Message> as Kind>::CODE;
const VESSEL: KindCode = <Resource<Lifecycle<VesselKind>> as Kind>::CODE;
const CHECKOUT: KindCode = <Resource<Lifecycle<CheckoutKind>> as Kind>::CODE;
const CONVOY: KindCode = <Resource<EngineConvoy> as Kind>::CODE;
const TERMINAL_SESSION: KindCode = <Resource<Lifecycle<TerminalSessionKind>> as Kind>::CODE;

/// How many log entries of a holder are read at a time.
const PAGE: u32 = 64;

/// The holder of checkout launch `name` at `home`: the engine Convoy its creation change names,
/// ended at the first entry after the version read that delivers or abandons it. A launch
/// created under no Convoy is never ended here.
pub fn convoy_holding(read: &Reading, name: &str, home: &str) -> Result<Holding, ReadError> {
    let Some(item) = created_under(read, name, home)? else { return Ok(Holding::open()) };
    let record = item.record;
    let Some(read_at) = item.revision.as_deref().and_then(|version| version.parse::<u64>().ok()) else {
        warn!(checkout = name, convoy = %record.name, revision = ?item.revision, "a checkout's holder has no version read; it is held open");
        return Ok(Holding::followed(false, record));
    };
    let held = held_convoy(read, &record)?;
    let ended = read.history(&record, |log| ended_since(log, &held, read_at))?;
    Ok(Holding::followed(ended, record))
}

/// The engine Convoy checkout launch `name` at `home` was created under, at the version its requester
/// read. None where it was created under none, or its creation is not in the log held here: another
/// home's may have arrived as a whole copy.
pub fn created_under(read: &Reading, name: &str, home: &str) -> Result<Option<ChangeItem>, ReadError> {
    let checkout = Identity { kind: CHECKOUT, name: name.to_owned(), home: home.to_owned() };
    let created = read.history(&checkout, |log| match log.entries(0, 1)?.into_iter().next() {
        Some(created) => log.change(created.change),
        None => Ok(None),
    })?;
    Ok(created.and_then(|change| change.items.into_iter().find(|item| item.record.kind == CONVOY)))
}

/// The home of the convoy checkout launch `name` at `home`, requested as `request`, is held for.
/// Shim `checkout-unstored-convoy-home`: one requested before its convoy's home was stored is read
/// from its creation. None where neither says: it may be any home's convoy of the name.
pub(super) fn convoy_home(read: &Reading, name: &str, home: &str, request: &CheckoutRequest) -> Result<Option<String>, ReadError> {
    match &request.convoy_home {
        Some(home) => Ok(Some(home.to_string())),
        None => Ok(created_under(read, name, home)?.map(|item| item.record.home)),
    }
}

/// The live checkouts, at every home, that hold engine Convoy `convoy`: those held for it, and those
/// held for one of its name whose home is not known.
pub(super) fn held_live(read: &Reading, convoy: &Identity) -> Result<Vec<Identity>, ReadError> {
    let holder = Holder::convoy(&convoy.name);
    let mut held = Vec::new();
    for checkout in live::<CheckoutKind>(&read.in_place(), CheckoutRequest::by_holder(&holder))? {
        let Some(found) = read.get::<Resource<Lifecycle<CheckoutKind>>>(&checkout.name, &checkout.home)? else { continue };
        if convoy_home(read, &checkout.name, &checkout.home, found.value.spec())?.is_none_or(|home| home == convoy.home) {
            held.push(checkout);
        }
    }
    Ok(held)
}

/// Whether checkouts `one` and `other`, each a launch, its home and its request, are held for one
/// convoy, so far as their holders' homes are known.
fn held_alike(read: &Reading, one: (&str, &str, &CheckoutRequest), other: (&str, &str, &CheckoutRequest)) -> Result<bool, ReadError> {
    if one.2.holder != other.2.holder {
        return Ok(false);
    }
    let home = |(name, home, request): (&str, &str, &CheckoutRequest)| convoy_home(read, name, home, request);
    Ok(home(one)?.zip(home(other)?).is_none_or(|(one, other)| one == other))
}

/// The live terminal sessions held for engine Convoy `convoy`'s vessels, each at its vessel's home:
/// a holder names no home, and another home's vessel may have the same name.
fn crew_sessions(read: &Reading, convoy: &Identity) -> Result<Vec<Identity>, ReadError> {
    let of = ConvoyId::new(convoy.name.as_str(), convoy.home.as_str());
    let (mut sessions, read) = (Vec::new(), &read.in_place());
    for vessel in live::<VesselKind>(read, VesselSpec::of_convoy(&of))? {
        let holder = Holder::vessel(&vessel.name);
        let held = live::<TerminalSessionKind>(read, TerminalSessionRequest::by_holder(&holder))?;
        sessions.extend(held.into_iter().filter(|session| session.home == vessel.home));
    }
    Ok(sessions)
}

/// What the views hold of a convoy a checkout is held for.
struct HeldConvoy {
    version: u64,
    label: ConvoyLabel,
    /// Where in its home's log the change its state came from is.
    written: Option<u64>,
}

fn held_convoy(read: &Reading, convoy: &Identity) -> Result<Option<HeldConvoy>, ReadError> {
    read.readable(convoy)?;
    let state = read.views().in_place();
    let Some(held) = state.get::<ConvoySpec>(&convoy.name, &convoy.home)? else { return Ok(None) };
    let written = read.views().cause(CONVOY, &convoy.name, &convoy.home).map(|cause| cause.seq);
    Ok(Some(HeldConvoy { version: held.version()?, label: held.get(ConvoySpec::STATE)?, written }))
}

/// Whether an engine Convoy has ended since version `read_at`, over its own `log`: an entry after it
/// delivers or abandons it. Its entries are read forward from `read_at` and the read stops at the
/// first ending, so each judgement reads the entries written since the checkout's request up to
/// that ending: few for a convoy's own checkouts, more for one requested long ago.
///
/// Entries the log does not hold, because it holds the Convoy from a snapshot taken after
/// `read_at`, are judged from `held`, its record as the views hold it, instead
/// (`ended_in_snapshot`).
fn ended_since(log: &mut dyn ResourceLog, held: &Option<HeldConvoy>, read_at: u64) -> Result<bool, StoreError> {
    let mut after = read_at;
    let mut first = true;
    loop {
        let entries = log.entries(after, PAGE)?;
        let missing = match entries.first() {
            // An entry that follows one the log does not hold: the snapshot covers the gap.
            Some(entry) if first => entry.prev_seq > read_at,
            Some(_) => false,
            // Nothing after `read_at`: unless the record itself is newer, nothing happened.
            None if first => held.as_ref().is_some_and(|held| held.version > read_at),
            None => return Ok(false),
        };
        if missing && held.as_ref().is_some_and(|held| ended_in_snapshot(held, read_at)) {
            return Ok(true);
        }
        first = false;
        let Some(last) = entries.last() else { return Ok(false) };
        after = last.home_seq;
        if entries.iter().any(ends_convoy) {
            return Ok(true);
        }
    }
}

/// Whether log entry `entry` ends a Convoy: delivered or abandoned.
fn ends_convoy(entry: &flotilla_schema::Event) -> bool {
    let flotilla_schema::Cause::Edge { to, .. } = &entry.cause else { return false };
    [ConvoyLabel::Delivered, ConvoyLabel::Abandoned].iter().any(|label| *to == label.code())
}

/// Whether Convoy record `held`, as the views hold it, shows it ended since `read_at`, for the
/// entries before the snapshot it was restored from that the log never received. Its cause, the
/// change its state came from, says whether anything was written after `read_at`; if so, the state
/// says whether it was delivered or abandoned.
fn ended_in_snapshot(held: &HeldConvoy, read_at: u64) -> bool {
    held.written.is_none_or(|written| written > read_at) && held.label != ConvoyLabel::Open
}

/// How a checkout is removed, with its clone at `clone_path` when it is a worktree's and the clone
/// is held. An adopted checkout is not removed.
pub fn removal_for(request: &CheckoutRequest, clone_path: Option<String>) -> Option<CheckoutRemoval> {
    let target_path = request.path.clone();
    let branch = request.branch.clone();
    match &request.source {
        Source::Adopted => None,
        Source::Worktree => Some(match clone_path {
            None => CheckoutRemoval::OrphanedWorktree { branch: branch.into(), target_path: target_path.into() },
            Some(clone_path) => CheckoutRemoval::Worktree { clone_path, branch: branch.into(), target_path: target_path.into() },
        }),
        Source::FreshClone { .. } if request.clone.is_some() => Some(CheckoutRemoval::LocalClone { target_path: target_path.into() }),
        Source::FreshClone { .. } => Some(CheckoutRemoval::FreshClone { target_path: target_path.into() }),
    }
}

/// The clone launch a checkout is made from, as its request names it: a launch name reads that
/// launch, and a clone's name, from a checkout made before clones had launches, its newest at
/// `home` (its `by_launch` index).
fn clone_launch(read: &Reading, name: &str, home: &str) -> Result<Option<(String, LifecycleState, CloneRequest)>, ReadError> {
    let found = if launched(name) != name {
        read.get::<Resource<Lifecycle<CloneKind>>>(name, home)?
    } else {
        newest_found::<Resource<Lifecycle<CloneKind>>, _>(read, &CloneKind::by_launch(name), home)?
    };
    Ok(found.map(|found| (found.name, found.value.state().clone(), found.value.spec().clone())))
}

/// Whether checkout `name` at `home`, requested as `request`, supersedes `other` at `other_home`,
/// requested as `other_request`: both are worktrees held by one holder, in one environment at this
/// home, of one repository's branch, as different checkouts, and `other` was requested first.
/// (Local clones of one convoy share their branch instead.) A holder
/// keeps one checkout of a repository's branch in an environment, so the newer is its current
/// workspace layout (#4957).
fn supersedes(
    read: &Reading,
    name: &str,
    home: &str,
    request: &CheckoutRequest,
    other: &str,
    other_home: &str,
    other_request: &CheckoutRequest,
) -> Result<bool, ReadError> {
    if request.holder.is_none()
        || request.source != Source::Worktree
        || other_request.source != Source::Worktree
        || other_home != home
        || other_request.environment != request.environment
        || other_request.repository != request.repository
        || other_request.branch != request.branch
        || launched(other) == launched(name)
        || !held_alike(read, (name, home, request), (other, other_home, other_request))?
    {
        return Ok(false);
    }
    Ok((created_at(read, other, other_home)?, other) < (created_at(read, name, home)?, name))
}

/// The checkouts of `repository`'s `branch` that have not ended, at every home.
pub(super) fn on_branch(read: &impl EngineRead, repository: &str, branch: &str) -> Result<Vec<Identity>, Unread> {
    live_of(read, repository, |held| held == branch)?.into_iter().map(|held| held.state.map(|_| held.checkout)).collect()
}

/// A checkout that has not ended, or whose `state` does not read, so that it may not have.
pub(super) struct Live {
    pub(super) checkout: Identity,
    state: Result<LifecycleLabel, Unread>,
}

/// The checkouts of `repository` that have not ended and whose branch `wanted` takes, at every home,
/// from the index of the live ones: no ended checkout is looked at. One of a state this build does
/// not declare is in no such index, and is added to them.
pub(super) fn live_of(read: &impl EngineRead, repository: &str, wanted: impl Fn(&str) -> bool) -> Result<Vec<Live>, Unread> {
    let mut checkouts = Vec::new();
    for held in read.walk(CheckoutRequest::live())?.chain(read.undeclared()?) {
        let held = held?;
        if held.get(CheckoutRequest::REPOSITORY)? == repository && wanted(held.get(CheckoutRequest::BRANCH)?) {
            checkouts.push(Live { checkout: held.identity(), state: held.get(CheckoutRequest::STATE) });
        }
    }
    checkouts.sort_unstable_by(|left, right| left.checkout.cmp(&right.checkout));
    Ok(checkouts)
}

/// [`on_branch`] of the branch `request` names, each as a reader sees it: the repository's others are
/// passed over undecoded.
fn beside(read: &Reading, request: &CheckoutRequest) -> Result<Vec<View<CheckoutKind>>, ReadError> {
    let checkouts = on_branch(&read.in_place(), &request.repository, &request.branch)?;
    checkouts.iter().filter_map(|checkout| keyed(read, &checkout.name, &checkout.home).transpose()).collect()
}

/// The realised launches other than `name`, held for `holder`, that have the branch `request` names in a
/// local clone: each by its name and home.
pub(super) fn cloned_already(
    read: &impl EngineRead,
    holder: &Holder,
    name: &str,
    request: &CheckoutRequest,
) -> Result<Vec<(String, String)>, Unread> {
    let mut cloned = Vec::new();
    for other in read.walk(CheckoutRequest::by_holder(holder))? {
        let other = other?;
        if other.name() != name
            && other.get(CheckoutRequest::STATE)? == LifecycleLabel::Realised
            && other.get(CheckoutRequest::REPOSITORY)? == &*request.repository
            && other.get(CheckoutRequest::BRANCH)? == &*request.branch
            && other.get(CheckoutRequest::SOURCE)? == Source::FRESHCLONE
            && other.get(CheckoutRequest::CLONE)?.is_some()
        {
            cloned.push((other.name().to_owned(), other.home().to_owned()));
        }
    }
    Ok(cloned)
}

/// The live checkout that supersedes checkout `name` at `home`, requested as `request`, if one does.
fn superseded_by(read: &Reading, name: &str, home: &str, request: &CheckoutRequest) -> Result<Option<Identity>, ReadError> {
    if request.holder.is_none() {
        return Ok(None);
    }
    for other in beside(read, request)? {
        if !matches!(other.state, LifecycleState::Requested { .. } | LifecycleState::Realised { .. }) {
            continue;
        }
        if supersedes(read, &other.name, &other.home, &other.request, name, home, request)? {
            return Ok(Some(Identity { kind: CHECKOUT, name: other.name, home: other.home }));
        }
    }
    Ok(None)
}

/// The home sequence of the change that created checkout launch `name` at `home`: its request
/// order there. One not held reads as the latest.
fn created_at(read: &Reading, name: &str, home: &str) -> Result<u64, ReadError> {
    let checkout = Identity { kind: CHECKOUT, name: name.to_owned(), home: home.to_owned() };
    read.history(&checkout, |log| Ok(log.entries(0, 1)?.first().map_or(u64::MAX, |entry| entry.home_seq)))
}

/// Whether the vessel's environment `request`'s checkout was made in has ended, and the checkout with
/// it. A host's own environment holds its checkouts on the host's disk, which outlives its record.
fn gone_with_environment(read: &Reading, request: &CheckoutRequest) -> Result<bool, ReadError> {
    let environment = &request.environment;
    Ok(!environment.name.starts_with(HOST_DIRECT_NAME_PREFIX) && has_ended::<EnvironmentKind>(read, &environment.name, &environment.home)?)
}

/// Whether the vessel launch `environment` is held for closed its crew launch, as a roll does: no crew
/// works on in what it held.
fn crew_closed(read: &Reading, environment: Option<&View<EnvironmentKind>>) -> Result<bool, ReadError> {
    let Some(environment) = environment else { return Ok(false) };
    let Some(vessel) = environment.request.holder.as_ref().and_then(|holder| Holder::vessel_in(&holder.0)) else { return Ok(false) };
    Ok(keyed::<VesselKind>(read, vessel, &environment.home)?.is_some_and(|vessel| closed(&vessel.judgement.reading())))
}

/// The vessel launch the vessel's environment `request`'s checkout is in is held for, and whether it
/// was lost: one lost while its environment is up could not be made ready, and is replaced.
fn vessel_of(read: &Reading, request: &CheckoutRequest) -> Result<Option<(Identity, bool)>, ReadError> {
    let environment = &request.environment;
    if environment.name.starts_with(HOST_DIRECT_NAME_PREFIX) {
        return Ok(None);
    }
    let Some(held) = keyed::<EnvironmentKind>(read, &environment.name, &environment.home)? else { return Ok(None) };
    let Some(name) = held.request.holder.as_ref().and_then(|holder| Holder::vessel_in(&holder.0)) else { return Ok(None) };
    let lost = keyed::<VesselKind>(read, name, &environment.home)?
        .is_some_and(|vessel| matches!(vessel.judgement.reading(), LifecycleReading::Lost { .. }));
    Ok(Some((Identity { kind: VESSEL, name: name.to_owned(), home: environment.home.to_string() }, lost)))
}

fn environment_of(request: &CheckoutRequest) -> Identity {
    Identity { kind: ENVIRONMENT, name: request.environment.name.to_string(), home: request.environment.home.to_string() }
}

fn transient_cause(message: impl Into<Text>) -> Cause {
    Cause::new(CauseCategory::Transient, message)
}

fn transient(message: impl Into<Text>) -> ProviderFailure {
    ProviderFailure::new(transient_cause(message), true)
}

/// A failed making of a checkout: wrong inputs and unknown failures give up, as the old
/// reconciler did; a transport or disk failure is tried again once something changes.
fn creation_failure(message: String) -> ProviderFailure {
    match classify(&message) {
        CloneFailure::Transport | CloneFailure::DiskFull => transient(message),
        CloneFailure::Misconfigured => ProviderFailure::new(Cause::new(CauseCategory::Misconfigured, message), false),
        CloneFailure::Refused | CloneFailure::Other => ProviderFailure::new(Cause::new(CauseCategory::Refused, message), false),
    }
}

fn materialisation_failure(error: CheckoutMaterialisationError) -> ProviderFailure {
    match error {
        // Registration protection is the host's to restore: another try can succeed.
        CheckoutMaterialisationError::Protection(_) => transient(error.to_string()),
        CheckoutMaterialisationError::Creation(message) => creation_failure(message),
    }
}

/// What holds the branch a checkout launch would make.
enum BranchConflict {
    /// A live checkout holds it: the launch is refused.
    Held(String),
    /// A worktree whose holder has ended still has it on disk: the launch waits for its removal.
    Leaving(Identity),
}

/// What a look found in a checkout whose crew is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    Nothing,
    /// Work that exists nowhere else.
    Unsaved,
}

/// What the looks since this daemon started found in the checkouts that crews left, by launch. One
/// not here was not looked at, and may hold work.
#[derive(Debug, Default)]
pub struct LeftBehind(Mutex<BTreeMap<String, Left>>);

impl LeftBehind {
    pub fn found(&self, launch: &str) -> Option<Left> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(launch).copied()
    }

    fn find(&self, launch: &str, left: Left) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(launch.to_owned(), left);
    }

    fn forget(&self, launch: &str) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(launch);
    }
}

/// The Checkout kind's [`Actuator`] over the host's checkout provider.
pub struct CheckoutActuator<P> {
    provider: Arc<P>,
    inputs: Arc<dyn HolderInputs>,
    records: Arc<dyn CheckoutRecords>,
    reads: StoreReads,
    home: String,
    staged: StagedFacts<CheckoutFacts>,
    validation: Arc<dyn BranchValidation>,
    told: Option<Told>,
    left: Arc<LeftBehind>,
}

impl<P> CheckoutActuator<P> {
    pub fn new(
        provider: Arc<P>,
        inputs: Arc<dyn HolderInputs>,
        records: Arc<dyn CheckoutRecords>,
        reads: StoreReads,
        home: impl Into<String>,
        staged: StagedFacts<CheckoutFacts>,
    ) -> Self {
        Self {
            provider,
            inputs,
            records,
            reads,
            home: home.into(),
            staged,
            validation: Arc::new(NoBranchValidation),
            told: None,
            left: Arc::default(),
        }
    }

    /// New branches are validated by `validation` before they are made.
    pub fn with_branch_validation(mut self, validation: Arc<dyn BranchValidation>) -> Self {
        self.validation = validation;
        self
    }

    /// What its looks find in the checkouts that crews left is read from `left`.
    pub fn finding(mut self, left: Arc<LeftBehind>) -> Self {
        self.left = left;
        self
    }

    /// A person is told through `attentions` of a checkout no crew works on in that went with its vessel.
    pub fn telling(mut self, attentions: Arc<dyn Attentions>, namespace: impl Into<String>) -> Self {
        self.told = Some(Told { attentions, namespace: namespace.into() });
        self
    }
}

impl<P: CheckoutProvider> CheckoutActuator<P> {
    /// Makes checkout launch `name` in its environment.
    async fn make(&self, name: &str, request: &CheckoutRequest) -> Result<String, ProviderFailure> {
        let environment = &request.environment.name;
        let spec = spec_of(request);
        let holder = checkout_holder(request);
        let inputs =
            self.inputs.inputs(holder.as_ref(), &spec).await.map_err(|error| transient(format!("read checkout inputs: {error}")))?;
        let reason = managed_checkout_reason(inputs.owner.as_deref(), launched(name));
        let degraded = match &request.source {
            Source::Adopted => {
                return match self.provider.path_exists(environment, &request.path).await {
                    Ok(Some(true)) => {
                        self.staged.stage(name, CheckoutFacts { degraded: None });
                        Ok(request.path.to_string())
                    }
                    Ok(Some(false)) => Err(ProviderFailure::new(
                        Cause::new(CauseCategory::Misconfigured, format!("no checkout at {}", request.path)),
                        false,
                    )),
                    Ok(None) => Err(transient(format!("{} cannot be observed from this host", request.path))),
                    Err(error) => Err(transient(error)),
                };
            }
            Source::Worktree => {
                let clone_path = self.clone_path(request)?.ok_or_else(|| transient("a worktree names no clone"))?;
                if request.holder.is_some() {
                    self.admit_branch(name, request, inputs.continuing, false).await?;
                }
                let made = if inputs.continuing {
                    self.provider.continue_worktree(environment, &clone_path, &request.branch, &request.path, &reason).await
                } else {
                    let base = request.base.as_deref();
                    self.provider.create_worktree(environment, &clone_path, &request.branch, base, &request.path, &reason).await
                };
                made.map_err(materialisation_failure)?;
                None
            }
            Source::FreshClone { url } => match self.clone_path(request)? {
                Some(source) => {
                    let sharing = self.sharing_ready_branch(name, request)?;
                    if request.holder.is_some() {
                        self.admit_branch(name, request, inputs.continuing, sharing).await?;
                    }
                    let intent = if inputs.continuing {
                        LocalCloneIntent::ContinueBranch
                    } else if sharing {
                        LocalCloneIntent::ShareConvoyBranch
                    } else {
                        LocalCloneIntent::NewBranch
                    };
                    let local = LocalCloneRequest::builder()
                        .source(&source)
                        .url(url)
                        .branch(&request.branch)
                        .maybe_base_ref(request.base.as_deref())
                        .target(&request.path)
                        .intent(intent)
                        .build();
                    let (_, degraded) = self.provider.create_local_clone(environment, local).await.map_err(creation_failure)?;
                    degraded
                }
                None => {
                    if request.holder.is_some() {
                        self.admit_branch(name, request, inputs.continuing, false).await?;
                    }
                    let clone = FreshClone {
                        url,
                        branch: &request.branch,
                        base: request.base.as_deref(),
                        target: &request.path,
                        credentials: &inputs.credentials,
                        continuing: inputs.continuing,
                    };
                    self.provider.create_fresh_clone(environment, clone).await.map_err(creation_failure)?;
                    None
                }
            },
        };
        self.staged.stage(name, CheckoutFacts { degraded: degraded.map(Text::from) });
        // Realised under its path, where the branch was checked out.
        Ok(request.path.to_string())
    }

    /// The clone launch `request` is made from: its path, once realised in the checkout's
    /// environment. A clone in another environment is a wrong input.
    fn clone_path(&self, request: &CheckoutRequest) -> Result<Option<String>, ProviderFailure> {
        let Some(clone) = &request.clone else { return Ok(None) };
        let (found, host) = self
            .reads
            .read(|read| {
                let host = environment_host_name(&read.in_place(), &request.environment.name, &request.environment.home)?;
                Ok((clone_launch(read, &clone.name, &clone.home)?, host.unwrap_or_else(|| clone.home.to_string())))
            })
            .map_err(|error| transient(format!("read clone {}: {error}", clone.name)))?;
        match found {
            Some((_, LifecycleState::Realised { .. }, clone_request)) if clone_request.environment == request.environment => {
                Ok(Some(clone_request.path.into()))
            }
            Some((launch, LifecycleState::Realised { .. }, _)) => Err(ProviderFailure::new(
                Cause::new(CauseCategory::Misconfigured, format!("clone {launch} is in another environment than the checkout")),
                false,
            )),
            // An ended launch is never revived, so this checkout can never be made from it.
            Some((launch, LifecycleState::GaveUp { cause }, clone_request)) => {
                Err(ProviderFailure::new(Cause::new(cause.category, gave_up(&launch, &clone_request.url, &host, &cause.detail)), false))
            }
            Some((launch, state, clone_request)) if !state.live() => Err(ProviderFailure::new(
                Cause::new(CauseCategory::External, format!("clone {launch} of {} on {host} is gone", clone_request.url)),
                false,
            )),
            Some((launch, ..)) => Err(transient(format!("clone {launch} is not realised"))),
            None => Err(transient(format!("clone {} is not held", clone.name))),
        }
    }

    /// The path of the clone a worktree being released was made from; none once that clone has
    /// ended, when the worktree is released by its own path. A clone that does not read here, or
    /// is not yet realised, is not known to have ended: the release fails, to be tried again.
    fn release_clone_path(&self, request: &CheckoutRequest) -> Result<Option<String>, ProviderFailure> {
        let Some(clone) = &request.clone else { return Ok(None) };
        let found = self
            .reads
            .read(|read| clone_launch(read, &clone.name, &clone.home))
            .map_err(|error| transient(format!("read clone {}: {error}", clone.name)))?;
        match found {
            Some((_, state, _)) if !state.live() => Ok(None),
            Some(_) => self.clone_path(request),
            None => Err(transient(format!("clone {} at {} is not read here", clone.name, clone.home))),
        }
    }

    /// Whether another launch held for the same convoy already has this repository's branch in a
    /// local clone: a late local clone shares that branch rather than making it anew.
    fn sharing_ready_branch(&self, name: &str, request: &CheckoutRequest) -> Result<bool, ProviderFailure> {
        let Some(holder) = request.holder.as_ref().filter(|holder| holder.0.starts_with("convoy:")) else { return Ok(false) };
        if request.clone.is_none() {
            return Ok(false);
        }
        self.reads
            .read(|read| {
                for (other, home) in cloned_already(&read.in_place(), holder, name, request)? {
                    let Some(held) = keyed::<CheckoutKind>(read, &other, &home)? else { continue };
                    if held_alike(read, (name, &self.home, request), (&other, &home, &held.request))? {
                        return Ok(true);
                    }
                }
                Ok(false)
            })
            .map_err(|error| transient(format!("read the checkouts held for {}: {error}", holder.0)))
    }

    /// The checkout that already holds this launch's branch, if one does: another live launch of
    /// the same repository's branch in the same environment, or in any environment when the
    /// branch is continued. A requested one holds it only if it was requested first; local
    /// clones held for the same convoy share their branch; a launch whose holder has ended
    /// holds nothing, but a worktree of it still on disk (#4851 O6: a rolled generation's,
    /// being torn down) is waited out, since git keeps one worktree per branch.
    fn conflicting(&self, name: &str, request: &CheckoutRequest, continuing: bool) -> Result<Option<BranchConflict>, ProviderFailure> {
        let local = |request: &CheckoutRequest| matches!(request.source, Source::FreshClone { .. }) && request.clone.is_some();
        let home = self.home.clone();
        self.reads
            .read(|read| {
                let others = beside(read, request)?;
                let own = created_at(read, name, &home)?;
                for other in others {
                    if launched(&other.name) == launched(name)
                        || !(continuing || other.request.environment == request.environment)
                        || (local(request)
                            && local(&other.request)
                            && held_alike(read, (name, &home, request), (&other.name, &other.home, &other.request))?)
                    {
                        continue;
                    }
                    let holds = match other.state {
                        LifecycleState::Realised { .. } => true,
                        // Requested ones reserve in request order; names break ties and order
                        // launches of different homes.
                        LifecycleState::Requested { .. } if other.home == home => {
                            (created_at(read, &other.name, &other.home)?, &other.name) < (own, &name.to_owned())
                        }
                        LifecycleState::Requested { .. } => other.name.as_str() < name,
                        _ => false,
                    };
                    let on_disk = matches!(other.state, LifecycleState::Realised { .. } | LifecycleState::Releasing { .. });
                    if !holds && !on_disk {
                        continue;
                    }
                    // An older checkout of this one's holder in its environment is the holder's
                    // earlier workspace layout, which this one supersedes (#4957: a standing convoy
                    // rolled onto another repository set lays its workspace out anew): it is released
                    // for this one, whose launch waits for its worktree's removal.
                    if supersedes(read, name, &home, request, &other.name, &other.home, &other.request)? {
                        if on_disk {
                            return Ok(Some(BranchConflict::Leaving(Identity { kind: CHECKOUT, name: other.name, home: other.home })));
                        }
                        continue;
                    }
                    if !convoy_holding(read, &other.name, &other.home)?.ended {
                        if holds {
                            return Ok(Some(BranchConflict::Held(launched(&other.name).to_owned())));
                        }
                    } else if on_disk
                        && request.source == Source::Worktree
                        && other.request.source == Source::Worktree
                        && other.home == home
                        && other.request.environment == request.environment
                    {
                        return Ok(Some(BranchConflict::Leaving(Identity { kind: CHECKOUT, name: other.name, home: other.home })));
                    }
                }
                Ok(None)
            })
            .map_err(|error| transient(format!("read the checkouts of repository {}: {error}", request.repository)))
    }

    /// Refuses a branch another live checkout holds, and a new branch the forge already has a
    /// change request from; a branch shared with a ready local clone of the same convoy, or a
    /// launch whose target already exists (a retry), is not asked about.
    async fn admit_branch(&self, name: &str, request: &CheckoutRequest, continuing: bool, sharing: bool) -> Result<(), ProviderFailure> {
        let refused = |message: String| ProviderFailure::new(Cause::new(CauseCategory::Misconfigured, message), false);
        match self.conflicting(name, request, continuing)? {
            Some(BranchConflict::Held(other)) => {
                return Err(refused(format!(
                    "checkout branch {} conflicts with Checkout {other}; choose a fresh branch name",
                    request.branch
                )));
            }
            // Not counted: tried again once the leaving worktree's record changes, as its removal does.
            Some(BranchConflict::Leaving(other)) => {
                return Err(ProviderFailure::awaiting(
                    transient_cause(format!(
                        "checkout branch {} is still a worktree of Checkout {}, whose holder has ended; waiting for its removal",
                        request.branch, other.name
                    )),
                    other,
                ));
            }
            None => {}
        }
        if sharing || self.provider.path_exists(&request.environment.name, &request.path).await.ok().flatten() == Some(true) {
            return Ok(());
        }
        // A try after a counted failure asks afresh; one after an unreached owner asks the same.
        let failures = self.failures(name)?;
        let asking = format!("{name}\0{failures}");
        match self.validation.validate_new_branch(&request.repository, &request.branch, continuing, &asking).await {
            Ok(None) => Ok(()),
            Ok(Some(conflict)) => Err(refused(conflict)),
            Err(BranchLookupError::Unreached { home, host, repository, reason }) => Err(ProviderFailure::unreached(
                transient_cause(format!(
                    "validate checkout branch {}: waiting for {host}, which observes change requests of {repository} and is unreachable ({reason}); asking again when {host}'s front door changes or another host observes them",
                    request.branch
                )),
                home,
            )),
            // Not counted: asked again when the request's record changes, which its answer, or its
            // drop by an observer that stopped, does.
            Err(BranchLookupError::Waiting { host, message, message_home, reason }) => Err(ProviderFailure::awaiting(
                transient_cause(format!(
                    "validate checkout branch {}: waiting for the forge observer at {host}: {reason}; asked again when that request changes",
                    request.branch
                )),
                Identity { kind: MESSAGE, name: message, home: message_home },
            )),
            // Tried again on the kind's backoff, until its failure limit.
            Err(BranchLookupError::Failed(error)) => Err(ProviderFailure {
                retry_at: Some(flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now())),
                ..transient(format!("validate checkout branch {}: {error}", request.branch))
            }),
        }
    }

    /// The counted failures of launch `name`, homed here, so far.
    fn failures(&self, name: &str) -> Result<u32, ProviderFailure> {
        self.reads
            .read(|read| Ok(failures_of::<CheckoutKind>(&read.in_place(), name, &self.home)?))
            .map_err(|error| transient(format!("read checkout {name}: {error}")))
    }

    /// Restores a present worktree's registration protection, as the old reconciler did on every
    /// pass while it was ready.
    async fn protect(&self, name: &str, request: &CheckoutRequest) -> Result<(), String> {
        if request.source != Source::Worktree {
            return Ok(());
        }
        let Some(clone_path) = self.clone_path(request).map_err(|failure| failure.cause.detail)? else { return Ok(()) };
        let holder = checkout_holder(request);
        let inputs = self.inputs.inputs(holder.as_ref(), &spec_of(request)).await?;
        let reason = managed_checkout_reason(inputs.owner.as_deref(), launched(name));
        self.provider.protect(&request.environment.name, &clone_path, &request.path, &reason).await
    }

    /// Inspects checkout `checkout` of this home for whoever asked its inspector, reading the
    /// branch's ref on its remote when `remote`, and records the inspection on its latest launch.
    /// `Ok(None)` when this home holds no realised launch of it: there is nothing to inspect.
    pub async fn inspect_on_request(&self, checkout: &str, remote: bool) -> Result<Option<String>, String> {
        let home = self.home.clone();
        let view = self
            .reads
            .read(|read| super::reads::latest::<CheckoutKind>(read, checkout, &home))
            .map_err(|error| format!("read checkout {checkout}: {error}"))?;
        let Some(view) = view.filter(|view| matches!(view.state, LifecycleState::Realised { .. })) else { return Ok(None) };
        let holder = checkout_holder(&view.request);
        let inputs = self.inputs.inputs(holder.as_ref(), &spec_of(&view.request)).await?;
        self.record_inspection(&view.name, &view.request, &inputs, remote).await?;
        Ok(Some(view.name))
    }

    /// Looks whether checkout launch `name` of this home, whose crew is gone, holds work that exists
    /// nowhere else, for [`LeftBehind`].
    pub async fn look_at_left(&self, name: &str) -> Result<(), String> {
        let home = self.home.clone();
        let view =
            self.reads.read(|read| keyed::<CheckoutKind>(read, name, &home)).map_err(|error| format!("read checkout {name}: {error}"))?;
        let Some(view) = view.filter(|view| matches!(view.state, LifecycleState::Realised { .. })) else { return Ok(()) };
        let (environment, path) = (&view.request.environment.name, &view.request.path);
        // Its host names it again once its vessel answers.
        if self.provider.waits_for(environment).is_some() {
            return Ok(());
        }
        let owner = self.removal_owner(&view.request).await;
        let unsaved = self.provider.holds_unsaved(environment, path, &owner).await.map_err(|error| format!("look at {name}: {error}"))?;
        self.left.find(name, if unsaved { Left::Unsaved } else { Left::Nothing });
        Ok(())
    }

    /// Releases launch `name`: removes it, saving first the work in it that exists nowhere else.
    async fn release_as(&self, name: &str, request: &CheckoutRequest, made: bool) -> Result<(), Cause> {
        let environment = &request.environment.name;
        if request.source == Source::Adopted {
            // Adopted where it was found: releasing it leaves it on disk.
            return Ok(());
        }
        let gone = self.reads.read(|read| gone_with_environment(read, request));
        if gone.map_err(|error| transient_cause(format!("read environment {environment}: {error}")))? {
            tracing::warn!(target: "flotilla::checkout", event = "CheckoutGone", home = %self.home, %environment, path = %request.path, "checkout released with its environment, which has ended; work in it that was not pushed is not saved");
            // One never made held nothing.
            if made {
                self.tell_lost(name, request).await.map_err(transient_cause)?;
            }
            self.left.forget(name);
            return Ok(());
        }
        // Asked even when its path is gone: a removal that failed partway leaves its tree set
        // aside elsewhere, and only the provider knows what is left.
        let clone_path = match &request.source {
            Source::Worktree => self.release_clone_path(request).map_err(|failure| failure.cause)?,
            _ => None,
        };
        let Some(removal) = removal_for(request, clone_path) else { return Ok(()) };
        let owner = self.removal_owner(request).await;
        let outcome = self.provider.remove(environment, &removal, &owner).await.map_err(transient_cause)?;
        match outcome {
            CheckoutRemovalOutcome::Saved { reference } => {
                tracing::warn!(target: "flotilla::checkout", event = "CheckoutWorkSaved", home = %self.home, %environment, path = %request.path, %reference, "checkout work that existed nowhere else saved before its removal");
            }
            CheckoutRemovalOutcome::Removed => {
                tracing::info!(target: "flotilla::checkout", event = "CheckoutRemoved", home = %self.home, %environment, path = %request.path, "checkout removed");
            }
        }
        self.left.forget(name);
        Ok(())
    }

    /// Tells a person that checkout launch `name` went with its vessel, and what was last found of the
    /// work in it. One whose vessel was lost under its crew is not told of while its convoy goes on: that
    /// crew works on in its next vessel. Nor is one a look found nothing in, or one whose vessel only
    /// stopped: that is kept, and who keeps it tells of it.
    async fn tell_lost(&self, name: &str, request: &CheckoutRequest) -> Result<(), String> {
        let Some(told) = &self.told else { return Ok(()) };
        let Some(CheckoutHolder::Convoy { name: convoy, .. }) = checkout_holder(request) else { return Ok(()) };
        let left = self.left.found(name);
        if left == Some(Left::Nothing) {
            return Ok(());
        }
        let environment = &request.environment;
        let read = self.reads.read(|read| {
            let ended = keyed::<EnvironmentKind>(read, &environment.name, &environment.home)?;
            if !convoy_holding(read, name, &self.home)?.ended && !crew_closed(read, ended.as_ref())? {
                return Ok(None);
            }
            Ok(Some(ended.and_then(|ended| match ended.judgement.reading() {
                LifecycleReading::Lost { reason } => reason,
                LifecycleReading::Failed { reason } => Some(reason),
                _ => None,
            })))
        });
        let Some(why) = read.map_err(|error| format!("read what became of checkout {name}: {error}"))? else { return Ok(()) };
        if why.as_ref().is_some_and(|why| why.contains(&stopped(&environment.name))) {
            return Ok(());
        }
        let fact = Fact::CheckoutLost { convoy, host: self.home.clone(), checkout: launched(name).to_owned() };
        let subject = fact.subject();
        // What its removal was last refused for, while its vessel still had it: open, or acknowledged.
        let open = told.attentions.open(&told.namespace, Some(Sender::Teardown), Some(&subject)).await?;
        let refused = match open.into_iter().find(|open| open.subject == subject) {
            Some(open) => Some(open.reason),
            None => told.attentions.acknowledged(&told.namespace, Sender::Teardown, &subject, DateTime::UNIX_EPOCH).await?,
        };
        let why = why.unwrap_or_else(|| format!("environment {} ended, and its provider did not say why", environment.name));
        let held = match (refused, left) {
            (Some(refused), _) => format!("When its removal last failed, this was told: {}", cause_told(&refused)),
            (None, Some(Left::Unsaved)) => "It held work that was not pushed when its crew left it.".to_owned(),
            (None, _) => "Whether it held work that was not pushed is not known.".to_owned(),
        };
        let reason = format!(
            "{why}. The checkout at {} in it, on branch {}, went with it and can't be recovered.\n\n{held}",
            request.path, request.branch
        );
        told.attentions.raise(&told.namespace, &Attention::new(fact, reason, flotilla_resources::clock::now())).await
    }

    /// Whose checkout `request` is, for its removal. A holder whose records cannot be read still
    /// names its convoy; with no change request known, the removal judges commits against the
    /// remote alone, and so saves more rather than less.
    async fn removal_owner(&self, request: &CheckoutRequest) -> RemovalOwner {
        let holder = checkout_holder(request);
        let inputs = match self.inputs.inputs(holder.as_ref(), &spec_of(request)).await {
            Ok(inputs) => inputs,
            Err(error) => {
                warn!(checkout = %request.launch_of, %error, "a released checkout's holder inputs could not be read");
                CheckoutInputs {
                    owner: holder.map(|CheckoutHolder::Convoy { name, .. }| launched(&name).to_owned()),
                    ..CheckoutInputs::default()
                }
            }
        };
        RemovalOwner {
            owner: inputs.owner,
            checkout: launched(&request.launch_of).to_owned(),
            repository_url: inputs.repository_url,
            change_request: inputs.change_request,
        }
    }

    /// Inspects launch `name` afresh, reading its branch's remote ref when `remote`, and records
    /// it: the inspection as held after, or the failure, recorded as failing.
    async fn record_inspection(
        &self,
        name: &str,
        request: &CheckoutRequest,
        inputs: &CheckoutInputs,
        remote: bool,
    ) -> Result<Option<Inspection>, String> {
        let spec = spec_of(request);
        let records = Arc::clone(&self.records);
        let launch = name.to_owned();
        let held = tokio::task::spawn_blocking(carry(move || records.get(&launch, None)))
            .await
            .map_err(|error| error.to_string())
            .and_then(|held| held)
            .unwrap_or_else(|error| {
                warn!(checkout = name, %error, "a released checkout's held inspection could not be read; it is inspected afresh");
                None
            })
            .and_then(|record| record.integration)
            .map(|integration| integration.inspection);
        let against = Against {
            repository_url: inputs.repository_url.as_deref(),
            change_request: inputs.change_request.as_deref(),
            change_request_searched: inputs.change_request_searched,
            held: held.as_ref(),
            remote,
        };
        let inspection = self.provider.inspect(&request.environment.name, &request.path, &spec, against).await;
        let records = Arc::clone(&self.records);
        let launch = name.to_owned();
        tokio::task::spawn_blocking(carry(move || match inspection {
            Ok(inspection) => {
                records.inspected(&launch, inspection)?;
                // Latched onto the held one: a landing found before stays found.
                Ok(records.get(&launch, None)?.and_then(|record| record.integration).map(|integration| integration.inspection))
            }
            Err(error) => {
                records.inspection_failed(&launch)?;
                Err(format!("inspect checkout {launch}: {error}"))
            }
        }))
        .await
        .unwrap_or_else(|error| Err(format!("checkout inspection did not finish: {error}")))
    }
}

#[async_trait]
impl<P> Actuator<CheckoutKind> for CheckoutActuator<P>
where
    P: CheckoutProvider,
{
    async fn asked_elsewhere(&self, request: &CheckoutRequest, home: &str) {
        self.validation.looked_up_elsewhere(&request.repository, home).await
    }

    async fn observe(&self, name: &str, request: &CheckoutRequest) -> Result<Backing, Cause> {
        match self.provider.path_exists(&request.environment.name, &request.path).await {
            Ok(Some(true)) => {
                if let Err(error) = self.protect(name, request).await {
                    return Err(Cause::new(CauseCategory::Transient, format!("protect checkout {}: {error}", request.path)));
                }
                // A requested launch found already made is realised as it is found.
                self.staged.stage(name, CheckoutFacts { degraded: None });
                Ok(Backing::Present { identity: request.path.to_string() })
            }
            Ok(Some(false)) => Ok(Backing::Absent { reason: None }),
            // It goes with its vessel, whose environment is observed.
            Ok(None) => Ok(Backing::Unseen),
            Err(error) => Err(Cause::new(CauseCategory::Transient, error)),
        }
    }

    async fn realise(&self, name: &str, request: &CheckoutRequest) -> Result<String, ProviderFailure> {
        let environment = &request.environment.name;
        let awaiting = |missing: String| ProviderFailure::awaiting(transient_cause(missing), environment_of(request));
        if let Some(missing) = self.provider.waits_for(environment) {
            return Err(awaiting(missing));
        }
        match self.make(name, request).await {
            // What failed in an environment that is going says nothing of the checkout.
            Err(failure) if !failure.retryable => Err(self.provider.gone_or_silent(environment).await.map_or(failure, awaiting)),
            made => made,
        }
    }

    async fn release(&self, name: &str, request: &CheckoutRequest, identity: Option<&str>) -> Result<(), Cause> {
        self.release_as(name, request, identity.is_some()).await
    }

    fn followed(&self) -> Vec<KindCode> {
        vec![ENVIRONMENT, CLONE, CONVOY, TERMINAL_SESSION, MESSAGE]
    }

    fn dependencies(&self, request: &CheckoutRequest) -> Vec<Identity> {
        let clone =
            request.clone.as_ref().map(|clone| Identity { kind: CLONE, name: clone.name.to_string(), home: clone.home.to_string() });
        std::iter::once(environment_of(request)).chain(clone).collect()
    }

    /// Its convoy, ended or not; a checkout a newer one of its convoy supersedes is no longer held
    /// by it, and is released for that one, one whose vessel's environment has ended goes with it, and
    /// one whose vessel was lost before it was ready is removed for that environment to go.
    fn holder(&self, read: &Reading, name: &str, request: &CheckoutRequest) -> Result<Holding, ReadError> {
        let mut holding = convoy_holding(read, name, &self.home)?;
        if !holding.ended {
            if let Some(newer) = superseded_by(read, name, &self.home, request)? {
                holding.ended = true;
                holding.records.push(newer);
            } else if gone_with_environment(read, request)? {
                holding.ended = true;
                holding.records.push(environment_of(request));
            } else if let Some((vessel, lost)) = vessel_of(read, request)? {
                holding.ended = lost;
                holding.records.push(vessel);
            }
        }
        Ok(holding)
    }

    /// The older checkouts of its holder checkout `changed` supersedes, which it ends.
    fn touched_by(&self, read: &Reading, changed: &Identity) -> Result<Vec<String>, ReadError> {
        let Some(found) = read.get::<Resource<Lifecycle<CheckoutKind>>>(&changed.name, &changed.home)? else { return Ok(Vec::new()) };
        let request = found.value.spec();
        if request.holder.is_none() || !found.value.state().live() {
            return Ok(Vec::new());
        }
        let mut superseded = Vec::new();
        for other in beside(read, request)? {
            if supersedes(read, &changed.name, &changed.home, request, &other.name, &other.home, &other.request)? {
                superseded.push(other.name);
            }
        }
        Ok(superseded)
    }

    /// The live terminal sessions of its convoy's crew; none for one gone with its environment or whose
    /// vessel was lost, which the crew, at work in its next vessel, writes to no more.
    fn release_blockers(&self, read: &Reading, name: &str, request: &CheckoutRequest) -> Result<Vec<Identity>, ReadError> {
        if gone_with_environment(read, request)? || vessel_of(read, request)?.is_some_and(|(_, lost)| lost) {
            return Ok(Vec::new());
        }
        match convoy_holding(read, name, &self.home)?.records.first() {
            Some(convoy) => crew_sessions(read, convoy),
            None => Ok(Vec::new()),
        }
    }

    /// A checkout is told of by its record name at this home, through the convoy it was held for.
    fn told_about(&self, _: &Reading, name: &str, request: &CheckoutRequest) -> Result<Option<(String, Reclaiming)>, ReadError> {
        let Some(CheckoutHolder::Convoy { name: convoy, .. }) = checkout_holder(request) else { return Ok(None) };
        Ok(Some((convoy, Reclaiming::Checkout { host: self.home.clone(), checkout: launched(name).to_owned() })))
    }

    fn usability(&self, read: &Reading, request: &CheckoutRequest) -> Result<Vec<Usability>, ReadError> {
        let environment = &request.environment;
        let realised = environment_realised(read, environment)?;
        let mut facts = vec![Usability { fact: environment_of(request), usable: realised }];
        if let Some(clone) = &request.clone {
            let found = clone_launch(read, &clone.name, &clone.home)?;
            let launch = found.as_ref().map_or_else(|| clone.name.to_string(), |(launch, ..)| launch.clone());
            // Only a clone still to be made is waited for: a try from one that ended says how it ended.
            let settled = found.is_some_and(|(_, state, _)| matches!(state, LifecycleState::Realised { .. }) || !state.live());
            facts.push(Usability { fact: Identity { kind: CLONE, name: launch, home: clone.home.to_string() }, usable: settled });
        }
        Ok(facts)
    }
}
