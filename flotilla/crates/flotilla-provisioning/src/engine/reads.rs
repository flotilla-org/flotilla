//! The provisioning kinds' read port over the decided store (#3629 layer 4).
//!
//! Every read is keyed (one resource by kind, name and home) or indexed (a declared index's page);
//! none lists a kind and filters (#3607). The judgements a view shows (in progress, retrying,
//! exhausted, lost) are computed per key at read time from the stored state and the policy, and
//! never stored. A Gone state carries its ending, including on snapshot-only replicas.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

use flotilla_engine_store::store::{MemoryReading, StoreError, StoreHandle};
use flotilla_engine_store::{
    unreadable::{Selected, Unreadable},
    views::{Found, ResourceLog, ViewRead, Views},
};
use flotilla_resources::{
    engine_records::{Change, Happened, LogPosition, Since},
    unreadable::UnreadableRecord,
};
use flotilla_schema::{
    engine,
    read::{DatumOf, EngineRead, HeldRecord, Record},
    reads::carry,
    Address, CodeEnum, Identity, IndexQuery, Kind, KindCode, ReadError as Unread, Ref, Text, Timestamp,
};
use flotilla_state_machines::{
    attempt::Failure,
    edge_event,
    machines::lifecycle::{
        Ending, Lifecycle, LifecycleEdge, LifecycleEdgeKind, LifecycleKind, LifecycleLabel, LifecycleState, VanishCause,
    },
    Cause, CauseCategory, Resource,
};

use super::{controller::Backing, LiveKind};
use crate::stored::{
    checkout::{CheckoutKind, CheckoutRequest},
    clone::CloneKind,
    environment::{EnvironmentKind, EnvironmentRequest},
    terminal_session::{TerminalSessionKind, TerminalSessionRequest},
    Holder, Launches,
};

/// How a provisioning resource stands now: a judgement over its stored state, never stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Judgement {
    /// Requested, with no failure since its last success: being realised.
    InProgress,
    /// Requested after `failures` consecutive failures; the next try is due at `next`.
    Retrying { failures: u32, next: Timestamp, last: Cause },
    /// Requested, its attempts spent: it gives up on the next reconcile, or, for a kind kept for
    /// its release, waits for that.
    Exhausted { last: Cause },
    /// Realised under `identity`.
    Ready { identity: String },
    /// Gone, observed absent without a release; `reason` is why, when its home said, read from
    /// the `Vanish` entry that ended it.
    Lost { reason: Option<String> },
    /// Gone after an observed failure.
    Failed { reason: String },
    /// Gone, torn down on purpose.
    Released,
    /// Its attempts were spent; the last failed with `cause`.
    GaveUp { cause: Cause },
}

/// One provisioning resource as a reader sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View<K: LifecycleKind> {
    pub name: String,
    pub home: String,
    pub request: K::Request,
    pub state: LifecycleState,
    /// When the current state was entered.
    pub since: Timestamp,
    /// When it was requested: its creation time.
    pub created: chrono::DateTime<chrono::Utc>,
    pub judgement: Judgement,
}

/// The judgement of the stored state under the kind's retry policy.
pub fn judge<K: LifecycleKind>(state: &LifecycleState) -> Judgement {
    match state {
        LifecycleState::Requested { failures: 0, .. } => Judgement::InProgress,
        // The shared retry judgement (`attempt::retry`), over the Requested tally.
        LifecycleState::Requested { failures, last_failure: Some(last) } => {
            let policy = K::policy();
            if !last.retryable || *failures >= policy.max_failures.max(1) {
                Judgement::Exhausted { last: last.cause.clone() }
            } else {
                Judgement::Retrying {
                    failures: *failures,
                    next: last.at.saturating_add(policy.backoff(*failures)),
                    last: last.cause.clone(),
                }
            }
        }
        LifecycleState::Requested { last_failure: None, .. } => Judgement::InProgress,
        LifecycleState::Realised { identity } => Judgement::Ready { identity: identity.to_string() },
        // Its readers see it as they did before its release was decided: as realised, or in progress.
        LifecycleState::Releasing { identity: Some(identity) } => Judgement::Ready { identity: identity.to_string() },
        LifecycleState::Releasing { identity: None } => Judgement::InProgress,
        LifecycleState::Gone { ending } => match ending {
            Ending::Released => Judgement::Released,
            Ending::Lost => Judgement::Lost { reason: None },
            Ending::Failed { reason } => Judgement::Failed { reason: reason.to_string() },
        },
        LifecycleState::GaveUp { cause } => Judgement::GaveUp { cause: cause.clone() },
    }
}

/// Why a read failed.
#[derive(Debug)]
pub struct ReadError {
    pub reason: String,
    /// The record held here that this build cannot decode, when that is why: a later entry of it
    /// may read.
    pub unreadable: Option<Identity>,
}

impl ReadError {
    pub fn new(reason: impl Into<String>) -> Self {
        Self { reason: reason.into(), unreadable: None }
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for ReadError {}

impl From<StoreError> for ReadError {
    fn from(error: StoreError) -> Self {
        let reason = error.to_string();
        let unreadable = match error {
            StoreError::Unreadable { identity, .. } => Some(*identity),
            _ => None,
        };
        ReadError { reason, unreadable }
    }
}

impl From<flotilla_schema::ReadError> for ReadError {
    fn from(error: flotilla_schema::ReadError) -> Self {
        let reason = error.to_string();
        let unreadable = match error {
            flotilla_schema::ReadError::Unreadable { record, .. } => Some(record),
            _ => None,
        };
        ReadError { reason, unreadable }
    }
}

/// The provisioning read port. Each method is one keyed or indexed read of the decided store.
pub trait ProvisioningReads: Send + Sync {
    fn environment(&self, name: &str, home: &str) -> Result<Option<View<EnvironmentKind>>, ReadError>;
    /// A clone launch by its name, or a clone's latest launch by the clone's name.
    fn repository_clone(&self, name: &str, home: &str) -> Result<Option<View<CloneKind>>, ReadError>;
    fn checkout(&self, name: &str, home: &str) -> Result<Option<View<CheckoutKind>>, ReadError>;
    /// The checkouts made in an environment (`checkout.by_environment`).
    fn environment_checkouts(&self, environment: &str, home: &str) -> Result<Vec<View<CheckoutKind>>, ReadError>;
    /// The terminal sessions held for `holder` (`terminal_session.by_holder`), every launch: a
    /// vessel finds the sessions that run in it so.
    fn held_sessions(&self, holder: &Holder) -> Result<Vec<View<TerminalSessionKind>>, ReadError>;
    /// A terminal session's current launch, by its old name: its latest `#<n>`, each a keyed read.
    fn terminal_session(&self, name: &str, home: &str) -> Result<Option<View<TerminalSessionKind>>, ReadError>;
    /// A provider's live environments (`environment.live_by_provider`).
    fn provider_environments(&self, provider: &Address) -> Result<Vec<View<EnvironmentKind>>, ReadError>;
    /// The checkouts held for `holder` (`checkout.by_holder`), across homes: a finishing convoy or
    /// Ensure finds its checkouts so.
    fn held_checkouts(&self, holder: &Holder) -> Result<Vec<View<CheckoutKind>>, ReadError>;
    /// The environments held for `holder` (`environment.by_holder`): a vessel finds its environment so.
    fn held_environments(&self, holder: &Holder) -> Result<Vec<View<EnvironmentKind>>, ReadError>;
}

/// The read port over one decided store's views: each read is one keyed or indexed read of
/// them, as of one moment. It waits for no write and takes no store lock.
#[derive(Clone)]
pub struct StoreReads {
    store: Arc<StoreHandle>,
    /// The store's views, opened at the first read and held from then on.
    views: Arc<std::sync::OnceLock<Views>>,
}

/// One read of the views, as of one moment, and the log they are built from: what a record
/// does not hold (why it was lost) is read from its own entries.
pub struct Reading {
    views: Views,
    read: ViewRead,
    store: Arc<StoreHandle>,
}

impl Reading {
    /// Resource `name` of kind `K` homed at `home`; refused while it is unreadable.
    pub fn get<K: Kind + Send + Sync + 'static>(&self, name: &str, home: &str) -> Result<Option<Found<K>>, ReadError> {
        Ok(self.read.found(name, home)?)
    }

    /// Refused, naming `record`, while this build cannot decode it. What a judgement leads to reads
    /// more of a record than the judgement does: a launch let through on its convoy's state alone
    /// fails for good on what else of the convoy does not read, where a refused one waits for it.
    pub fn readable(&self, record: &Identity) -> Result<(), ReadError> {
        self.read.unreadable(record.kind, &record.name, &record.home).map_or(Ok(()), |unreadable| Err(unreadable.error().into()))
    }

    /// `error`, or, where it is that a record this build cannot decode was read in place, the refusal
    /// a read of the whole record gives. Its readers wait for the record's next entry, and know it
    /// by the reason held for the record.
    fn refusal(&self, error: ReadError) -> ReadError {
        let whole = error.unreadable.as_ref().and_then(|record| self.readable(record).err());
        whole.unwrap_or(error)
    }

    /// Every resource of kind `K` homed at `home`.
    pub fn every<K: Kind + Send + Sync + 'static>(&self, home: &str) -> Result<Selected<Found<K>>, ReadError> {
        Ok(self.read.every(home)?)
    }

    /// The resources of kind `K` `query` selects, at every home, in its index's order. Refused
    /// while one it selects is unreadable.
    pub fn query<Q, K: Kind + Send + Sync + 'static>(&self, query: &IndexQuery<Q>) -> Result<Vec<Found<K>>, ReadError> {
        Ok(self.read.query(query)?)
    }

    /// The resources of kind `K` `query` selects homed at `home`, in its index's order.
    pub fn query_at<Q, K: Kind + Send + Sync + 'static>(&self, query: &IndexQuery<Q>, home: &str) -> Result<Vec<Found<K>>, ReadError> {
        Ok(self.read.query_at(query, home)?)
    }

    /// `read` over resource `identity`'s own log.
    pub fn history<T>(
        &self,
        identity: &Identity,
        read: impl FnOnce(&mut dyn ResourceLog) -> Result<T, StoreError>,
    ) -> Result<T, ReadError> {
        Ok(self.views.history(identity, read)?)
    }

    /// The views as read.
    pub fn views(&self) -> &ViewRead {
        &self.read
    }

    /// The state read in place: see [`ViewRead::in_place`].
    pub fn in_place(&self) -> MemoryReading<'_> {
        self.read.in_place()
    }

    /// The name of the registered kind `code`.
    pub fn kind_name(&self, code: KindCode) -> Option<&str> {
        self.views.kind_name(code)
    }

    /// Whether `identity` was archived at its home. The one read of the store a reading makes, and
    /// only where the views do not hold the record: the archive is kept beside the log, not in the
    /// views.
    pub fn archived(&self, identity: &Identity) -> Result<bool, ReadError> {
        archived(&self.store, identity)
    }
}

fn archived(store: &StoreHandle, identity: &Identity) -> Result<bool, ReadError> {
    let mut store = store.reader()?;
    let archived = flotilla_engine_store::archive::archived(&mut store.read()?, identity)?;
    Ok(archived)
}

/// Resource-facing lifecycle readings backed by the engine's keyed read port.
pub struct LifecycleReadPort {
    reads: StoreReads,
    home: String,
    environments: Option<Arc<dyn flotilla_resources::environment_records::EnvironmentRecords>>,
    clones: Option<Arc<dyn flotilla_resources::clone_records::CloneRecords>>,
    image_builds: Option<Arc<dyn flotilla_resources::image_build_records::ImageBuildRecords>>,
    checkouts: Option<Arc<dyn flotilla_resources::checkout_records::CheckoutRecords>>,
    agent_sessions: Option<Arc<dyn flotilla_resources::agent_activity::AgentSessionReads>>,
    terminals: Option<Arc<dyn flotilla_resources::terminal_records::TerminalRecords>>,
    feeders: Option<Arc<dyn flotilla_resources::feeder_records::FeederRecords>>,
    vessels: Option<Arc<dyn flotilla_resources::vessel_records::VesselRecords>>,
    convoys: Option<Arc<dyn flotilla_resources::convoy_records::ConvoyRecords>>,
    /// The Vessel and session launches its views join, held once.
    joins: flotilla_resources::held_joins::HeldJoins,
    /// What this home observes of the turns it offers its crew sessions.
    deliveries: flotilla_resources::launch_observations::DeliveryObservations,
}

impl LifecycleReadPort {
    pub fn new(reads: StoreReads, home: String) -> Self {
        Self {
            reads,
            home,
            environments: None,
            clones: None,
            image_builds: None,
            checkouts: None,
            agent_sessions: None,
            terminals: None,
            feeders: None,
            vessels: None,
            convoys: None,
            joins: Default::default(),
            deliveries: Default::default(),
        }
    }

    /// Serves `sessions` as the engine's AgentSessions.
    pub fn with_agent_sessions(mut self, sessions: Arc<dyn flotilla_resources::agent_activity::AgentSessionReads>) -> Self {
        self.agent_sessions = Some(sessions);
        self
    }

    /// Serves `terminals` as the engine's terminal sessions.
    pub fn with_terminals(mut self, terminals: Arc<dyn flotilla_resources::terminal_records::TerminalRecords>) -> Self {
        self.terminals = Some(terminals);
        self
    }

    /// Serves `feeders` as the engine's feeder processes.
    pub fn with_feeders(mut self, feeders: Arc<dyn flotilla_resources::feeder_records::FeederRecords>) -> Self {
        self.feeders = Some(feeders);
        self
    }

    /// Serves `clones` as the engine's clones.
    pub fn with_clones(mut self, clones: Arc<dyn flotilla_resources::clone_records::CloneRecords>) -> Self {
        self.clones = Some(clones);
        self
    }

    /// Serves `builds` as the engine's image builds.
    pub fn with_image_builds(mut self, builds: Arc<dyn flotilla_resources::image_build_records::ImageBuildRecords>) -> Self {
        self.image_builds = Some(builds);
        self
    }

    /// Serves `checkouts` as the engine's checkouts.
    pub fn with_checkouts(mut self, checkouts: Arc<dyn flotilla_resources::checkout_records::CheckoutRecords>) -> Self {
        self.checkouts = Some(checkouts);
        self
    }

    /// Serves `environments` as the engine's environments.
    pub fn with_environments(mut self, environments: Arc<dyn flotilla_resources::environment_records::EnvironmentRecords>) -> Self {
        self.environments = Some(environments);
        self
    }

    /// Serves `vessels` as the engine's vessels.
    pub fn with_vessels(mut self, vessels: Arc<dyn flotilla_resources::vessel_records::VesselRecords>) -> Self {
        self.vessels = Some(vessels);
        self
    }
}

impl flotilla_resources::lifecycle_reads::LifecycleReads for LifecycleReadPort {
    fn home(&self) -> Result<&str, String> {
        Ok(&self.home)
    }

    fn environments(&self) -> Result<&dyn flotilla_resources::environment_records::EnvironmentRecords, String> {
        self.environments.as_deref().ok_or_else(|| "this read port serves no environments".to_owned())
    }

    fn clones(&self) -> Result<&dyn flotilla_resources::clone_records::CloneRecords, String> {
        self.clones.as_deref().ok_or_else(|| "this read port serves no clones".to_owned())
    }

    fn image_builds(&self) -> Result<&dyn flotilla_resources::image_build_records::ImageBuildRecords, String> {
        self.image_builds.as_deref().ok_or_else(|| "this read port serves no image builds".to_owned())
    }

    fn checkouts(&self) -> Result<&dyn flotilla_resources::checkout_records::CheckoutRecords, String> {
        self.checkouts.as_deref().ok_or_else(|| "this read port serves no checkouts".to_owned())
    }

    fn agent_sessions(&self) -> Result<&dyn flotilla_resources::agent_activity::AgentSessionReads, String> {
        self.agent_sessions.as_deref().ok_or_else(|| "this read port serves no AgentSessions".to_owned())
    }

    fn terminals(
        &self,
        why: flotilla_resources::lifecycle_reads::TerminalsOnly,
    ) -> Result<&dyn flotilla_resources::terminal_records::TerminalRecords, String> {
        self.terminals.as_deref().ok_or_else(|| format!("this read port serves no terminal records, for {why}"))
    }

    fn feeders(&self) -> Result<&dyn flotilla_resources::feeder_records::FeederRecords, String> {
        self.feeders.as_deref().ok_or_else(|| "this read port serves no feeder processes".to_owned())
    }

    fn vessels(&self) -> Result<&dyn flotilla_resources::vessel_records::VesselRecords, String> {
        self.vessels.as_deref().ok_or_else(|| "this read port serves no vessels".to_owned())
    }

    fn convoys(&self) -> Result<&dyn flotilla_resources::convoy_records::ConvoyRecords, String> {
        self.convoys.as_deref().ok_or_else(|| "this read port serves no convoys".to_owned())
    }

    fn joins(&self) -> Result<&flotilla_resources::held_joins::HeldJoins, String> {
        Ok(&self.joins)
    }

    fn deliveries(&self) -> Result<&flotilla_resources::launch_observations::DeliveryObservations, String> {
        Ok(&self.deliveries)
    }

    fn unreadable(&self, kinds: &[KindCode]) -> Result<Vec<UnreadableRecord>, String> {
        Ok(unreadable_of(&self.reads.viewed()?, kinds))
    }

    fn try_reading(
        &self,
        kind: flotilla_resources::lifecycle_reads::ProvisioningKind,
        name: &str,
        origin: Option<&str>,
    ) -> Result<Option<flotilla_protocol::LifecycleReading>, String> {
        use flotilla_resources::lifecycle_reads::ProvisioningKind;
        let home = origin.unwrap_or(&self.home);
        let judgement = match kind {
            ProvisioningKind::Environment => self.reads.environment(name, home).map(|view| view.map(|view| view.judgement)),
            ProvisioningKind::Clone => self.reads.repository_clone(name, home).map(|view| view.map(|view| view.judgement)),
            ProvisioningKind::Checkout => self.reads.checkout(name, home).map(|view| view.map(|view| view.judgement)),
            ProvisioningKind::TerminalSession => self.reads.terminal_session(name, home).map(|view| view.map(|view| view.judgement)),
        };
        judgement
            .map(|judgement| judgement.map(|judgement| judgement.reading()))
            .map_err(|error| format!("engine {kind:?}/{name}: {error}"))
    }
}

impl StoreReads {
    pub fn new(store: Arc<StoreHandle>) -> Self {
        Self { store, views: Arc::default() }
    }

    /// The store's views. Blocking when it opens them.
    pub fn views(&self) -> Result<Views, ReadError> {
        if let Some(views) = self.views.get() {
            return Ok(views.clone());
        }
        let views = Views::of(&self.store)?;
        Ok(self.views.get_or_init(|| views).clone())
    }

    /// Whether `identity` was archived at its home: the archive is kept beside the log, not in
    /// the views.
    pub(crate) fn archived(&self, identity: &Identity) -> Result<bool, ReadError> {
        archived(&self.store, identity)
    }

    /// When `home` was last heard from, as replication left it: the watermark is kept beside the
    /// log, not in the views.
    pub(crate) fn heard(&self, home: &str) -> Result<Timestamp, ReadError> {
        let mut store = self.store.reader()?;
        let watermark = store.read()?.watermark(home)?;
        Ok(watermark.applied_through)
    }

    /// `read` over the views as of one moment.
    pub fn read<T>(&self, read: impl FnOnce(&Reading) -> Result<T, ReadError>) -> Result<T, ReadError> {
        let views = self.views()?;
        let reading = Reading { read: views.read()?, views, store: Arc::clone(&self.store) };
        read(&reading).map_err(|error| reading.refusal(error))
    }

    /// [`unreadable_of`] the views as they are now.
    pub(crate) fn unreadable(&self, kinds: &[KindCode]) -> Result<Vec<UnreadableRecord>, String> {
        Ok(unreadable_of(&self.viewed()?, kinds))
    }

    /// The views as of one moment, this home's writes in them.
    pub(crate) fn viewed(&self) -> Result<ViewRead, String> {
        let views = self.views().map_err(|error| error.to_string())?;
        views.read().map_err(|error| error.to_string())
    }
}

/// Every record of `kinds` held here, at any home, that this build cannot decode.
pub fn unreadable_of(read: &ViewRead, kinds: &[KindCode]) -> Vec<UnreadableRecord> {
    kinds.iter().flat_map(|kind| read.every_unreadable(*kind)).map(|held| unreadable_record(held)).collect()
}

/// `held` as its readers see it.
pub(crate) fn unreadable_record(held: &Unreadable) -> UnreadableRecord {
    UnreadableRecord {
        kind: held.kind.clone(),
        code: held.identity.kind,
        name: held.identity.name.clone(),
        home: held.identity.home.clone(),
        column: held.reason.column().map(str::to_owned),
        value: held.reason.value(),
        reason: held.reason.to_string(),
        created_at: Some(held.created_at.to_datetime()),
        texts: held.texts.clone(),
        sets: held.sets.clone(),
    }
}

/// How a scan of a home's launches takes one that does not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scan {
    /// The scan is refused, naming it: its reader decides on what the home does not hold.
    Whole,
    /// It is left out: its reader shows, or acts on, each launch it is given and no other.
    Listing,
}

/// `home`'s launches of kind `K`, in the order they arrived, each as `each` makes it.
pub(crate) fn scan<K, T>(
    read: &Reading,
    home: &str,
    scan: Scan,
    mut each: impl FnMut(View<K>) -> Result<T, ReadError>,
) -> Result<Vec<T>, ReadError>
where
    K: LifecycleKind,
    Resource<Lifecycle<K>>: Kind + Send + Sync + 'static,
{
    let held = read.every::<Resource<Lifecycle<K>>>(home)?;
    let mut held = match scan {
        Scan::Whole => held.whole()?,
        Scan::Listing => held.found,
    };
    held.sort_by_key(|found| found.arrival);
    let mut scanned = Vec::with_capacity(held.len());
    for found in held {
        match view::<K>(read, found).and_then(&mut each) {
            Ok(record) => scanned.push(record),
            // A record joined to it does not read.
            Err(error) if scan == Scan::Listing && error.unreadable.is_some() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(scanned)
}

/// `home`'s records of kind `K` by name, one scan for a caller that joins them to its launches.
pub(crate) struct Joined<K>(HashMap<String, Result<Found<K>, ReadError>>);

impl<K: Kind + Send + Sync + 'static> Joined<K> {
    pub(crate) fn at(read: &Reading, home: &str) -> Result<Self, ReadError> {
        let every = read.every::<K>(home)?;
        let unreadable = every.unreadable.iter().map(|held| (held.identity.name.clone(), Err(held.error().into())));
        Ok(Self(every.found.into_iter().map(|found| (found.name.clone(), Ok(found))).chain(unreadable).collect()))
    }

    /// Record `name`; refused where it is unreadable.
    pub(crate) fn take(&mut self, name: &str) -> Result<Option<Found<K>>, ReadError> {
        self.0.remove(name).transpose()
    }
}

/// Every home's readable resources of kind `K`, by name, then home: a listing, which decides
/// nothing about a name it does not hold.
pub(crate) fn by_name<K: Kind + Send + Sync + 'static>(read: &ViewRead) -> Result<BTreeMap<(String, String), Found<K>>, StoreError> {
    let mut held = BTreeMap::new();
    for home in read.homes() {
        held.extend(read.every::<K>(home)?.found.into_iter().map(|found| ((found.name.clone(), home.to_owned()), found)));
    }
    Ok(held)
}

/// Each name's one record of kind `K` as several homes' resolve at `home`, in name order: its own,
/// else the lexically first home's; no other copy is read. A name whose record may be one held
/// unreadable ([`Selected::resolving`]) is left out, never taken from another home.
pub(crate) fn resolvable<K: Kind + Send + Sync + 'static>(read: &ViewRead, home: &str) -> Result<Vec<Found<K>>, StoreError> {
    let mut homes = BTreeMap::<&str, Vec<&str>>::new();
    for at in read.homes() {
        read.names(K::CODE, "", at).for_each(|name| homes.entry(name).or_default().push(at));
    }
    let reads = |name: &str, at: &str| read.unreadable(K::CODE, name, at).is_none();
    let mut held = Vec::with_capacity(homes.len());
    for (name, homes) in homes {
        let own = homes.iter().find(|at| **at == home && reads(name, at));
        let chosen = own.or_else(|| homes.first().filter(|_| homes.iter().all(|at| reads(name, at))));
        held.extend(chosen.map_or(Ok(None), |at| read.found(name, at))?);
    }
    Ok(held)
}

/// The names of `home`'s records of kind `K`, readable or not.
pub(crate) fn names_at<K: Kind + Send + Sync + 'static>(read: &ViewRead, home: &str) -> Vec<String> {
    read.names(K::CODE, "", home).map(str::to_owned).collect()
}

/// Record `name` as several homes' resolve at `home`: its own, else the lexically first home's
/// (the order of `held`, by name, then home).
pub(crate) fn resolve<'a, V>(held: &'a BTreeMap<(String, String), V>, home: &str, name: &str) -> Option<(&'a str, &'a V)> {
    let mut copies = held.range((name.to_owned(), String::new())..).take_while(|((held, _), _)| held == name);
    let first = copies.next()?;
    let ((_, owner), chosen) = std::iter::once(first).chain(copies).find(|((_, owner), _)| owner == home).unwrap_or(first);
    Some((owner.as_str(), chosen))
}

/// Each name of `held` as several homes' resolve at `home` ([`resolve`]), in name order.
pub(crate) fn resolved<'a, V>(held: &'a BTreeMap<(String, String), V>, home: &str) -> Vec<(&'a str, &'a str, &'a V)> {
    let mut names: Vec<&String> = held.keys().map(|(name, _)| name).collect();
    // The map orders by name, then home, so one name's homes are adjacent.
    names.dedup();
    names.into_iter().filter_map(|name| resolve(held, home, name).map(|(owner, held)| (name.as_str(), owner, held))).collect()
}

/// What each home wrote about its resources since a position, and what the port read them with.
pub(crate) struct Written {
    /// The views the entries are read through.
    pub(crate) read: ViewRead,
    /// Each entry with its home, one home's in the order it wrote them.
    pub(crate) entries: Vec<(String, engine::Written)>,
    /// Each home's position the entries are read through.
    pub(crate) through: BTreeMap<String, u64>,
}

impl StoreReads {
    /// What each home's log says of the resources of `kinds` since `position`; the inner `Err` holds
    /// why it no longer says.
    pub(crate) async fn written_since(&self, kinds: &[KindCode], position: &LogPosition) -> Result<Result<Written, String>, String> {
        let views = self.views().map_err(|error| error.to_string())?;
        let (kinds, homes) = (kinds.to_vec(), position.homes.clone());
        let work = carry(move || {
            let read = views.read()?;
            let mut entries = Vec::new();
            let reached = views.written_since(&read, &kinds, &homes, |home, entry| entries.push((home.to_owned(), entry)))?;
            Ok::<_, StoreError>(reached.map(|()| Written { entries, through: read.watermarks(), read }))
        });
        let written = tokio::task::spawn_blocking(work).await.map_err(|error| format!("read what was written: {error}"))?;
        written.map_err(|error| error.to_string())
    }

    /// What changed since `position` for a port whose records are its kind's resources, each named
    /// as its resource.
    pub(crate) async fn logged_since(&self, kind: KindCode, position: &LogPosition) -> Result<Since, String> {
        self.joined_since(&[kind], position, |_, _, _| Vec::new()).await
    }

    /// What changed since `position` for a port whose records are `kinds`' first's resources, each
    /// named as its resource, read with the others': `joins` names the records a home's resource of
    /// one of those others is read into.
    pub(crate) async fn joined_since(
        &self,
        kinds: &[KindCode],
        position: &LogPosition,
        joins: impl Fn(&ViewRead, &str, &engine::Written) -> Vec<Change> + Send,
    ) -> Result<Since, String> {
        let Written { read, entries, through } = match self.written_since(kinds, position).await? {
            Ok(written) => written,
            Err(reason) => return Ok(Since::Expired(reason)),
        };
        let mut changes = Vec::with_capacity(entries.len());
        // Each other resource's records are named once, however often it was written.
        let mut read_with = BTreeSet::new();
        for (home, entry) in entries {
            if Some(&entry.kind) == kinds.first() {
                changes.push(Change { name: entry.name, home, what: entry.what.into(), stored: None });
            } else if read_with.insert((home.clone(), entry.kind, entry.name.clone())) {
                changes.extend(joins(&read, &home, &entry));
            }
        }
        Ok(Since::Changed { changes, through: LogPosition::logged(through) })
    }
}

/// `home`'s records named `names`, each read with a record that changed.
pub(crate) fn joined(home: &str, names: impl IntoIterator<Item = String>) -> Vec<Change> {
    names.into_iter().map(|name| Change { name, home: home.to_owned(), what: Happened::Joined, stored: None }).collect()
}

pub(crate) fn view<K>(read: &Reading, found: Found<Resource<Lifecycle<K>>>) -> Result<View<K>, ReadError>
where
    K: LifecycleKind,
    Resource<Lifecycle<K>>: Kind + Send + Sync + 'static,
    K::Request: Clone,
{
    let state = found.value.state().clone();
    let identity = || Identity { kind: Resource::<Lifecycle<K>>::CODE, name: found.name.clone(), home: found.home.to_string() };
    Ok(View {
        judgement: judgement_of::<K>(read, &state, identity)?,
        created: found.created_at.to_datetime(),
        name: found.name,
        home: found.home.to_string(),
        request: found.value.spec().clone(),
        since: found.value.since(),
        state,
    })
}

/// The judgement of `state`, that of the resource `identity` names, with why it was lost.
fn judgement_of<K: LifecycleKind>(
    read: &Reading,
    state: &LifecycleState,
    identity: impl FnOnce() -> Identity,
) -> Result<Judgement, ReadError> {
    Ok(match judge::<K>(state) {
        Judgement::Lost { .. } => Judgement::Lost { reason: read.history(&identity(), lost_reason::<K>)? },
        judgement => judgement,
    })
}

/// What a launch in `state` waits on, where it waits: an uncounted try's cause stands on a launch with
/// no counted failure.
pub(crate) fn waiting(state: &LifecycleState) -> Option<String> {
    match state {
        LifecycleState::Requested { failures: 0, last_failure: Some(last) } => Some(last.cause.detail.to_string()),
        _ => None,
    }
}

/// What keeps a crew's launch in `state` from starting: what its last try waits on, or why it failed. A
/// wait after a counted failure is not told from that failure.
pub(crate) fn held_up(state: &LifecycleState) -> Option<String> {
    match state {
        LifecycleState::Requested { last_failure: Some(last), .. } => Some(last.cause.detail.to_string()),
        _ => None,
    }
}

/// The judgement of `held`, a `K` read in place, as its [`View`] carries it, and what keeps it from starting ([`held_up`]).
pub(crate) fn judgement_and_hold<K: LiveKind>(
    read: &Reading,
    held: &Record<K::Request, impl HeldRecord>,
) -> Result<(Judgement, Option<String>), ReadError> {
    let state = state_in_place::<K>(held)?;
    Ok((judgement_of::<K>(read, &state, || held.identity())?, held_up(&state)))
}

/// The state of `held`, a `K`, from its columns alone.
fn state_in_place<K: LiveKind>(held: &Record<K::Request, impl HeldRecord>) -> Result<LifecycleState, Unread> {
    let lacking = |field| Unread::Unreadable { record: held.identity(), field };
    let cause = |of: DatumOf<LifecycleState, Cause>| {
        let category = held.datum(K::STATE, of.then(Cause::CATEGORY))?.ok_or_else(|| lacking("category"))?;
        let detail = held.datum(K::STATE, of.then(Cause::DETAIL))?.ok_or_else(|| lacking("detail"))?;
        Ok::<_, Unread>(Cause::new(category, detail))
    };
    let last_failure = LifecycleState::LAST_FAILURE;
    Ok(match held.get(K::STATE)? {
        LifecycleLabel::Requested => LifecycleState::Requested {
            failures: held.datum(K::STATE, LifecycleState::FAILURES)?.ok_or_else(|| lacking("failures"))?,
            last_failure: match held.datum(K::STATE, last_failure.then(Failure::AT))? {
                Some(at) => Some(Failure {
                    at,
                    cause: cause(last_failure.then(Failure::CAUSE))?,
                    retryable: held.datum(K::STATE, last_failure.then(Failure::RETRYABLE))?.ok_or_else(|| lacking("retryable"))?,
                }),
                None => None,
            },
        },
        LifecycleLabel::Realised => LifecycleState::Realised {
            identity: held.datum(K::STATE, LifecycleState::IDENTITY)?.ok_or_else(|| lacking("identity"))?.into(),
        },
        LifecycleLabel::Releasing => {
            LifecycleState::Releasing { identity: held.datum(K::STATE, LifecycleState::IDENTITY)?.map(Text::from) }
        }
        LifecycleLabel::Gone => {
            let ending = held.datum(K::STATE, LifecycleState::ENDING)?.ok_or_else(|| lacking("ending"))?;
            let reason = held.datum(K::STATE, LifecycleState::ENDING.then_in(Ending::REASON))?;
            let ending = match reason {
                Some(reason) => Ending::Failed { reason: reason.into() },
                None if ending == Ending::RELEASED => Ending::Released,
                None if ending == Ending::LOST => Ending::Lost,
                None => return Err(lacking("reason")),
            };
            LifecycleState::Gone { ending }
        }
        LifecycleLabel::GaveUp => LifecycleState::GaveUp { cause: cause(LifecycleState::CAUSE)? },
    })
}

/// The identity a lifecycle resource was realised under, as its own `log` holds it: its state keeps
/// none once it has ended. None for one never realised, or whose entries are gone with its archive.
pub(crate) fn realised_identity<K>(log: &mut dyn ResourceLog) -> Result<Option<String>, StoreError>
where
    K: LifecycleKind,
{
    let Some(entry) = log.last_edge(&LifecycleEdgeKind::Realise.code())? else { return Ok(None) };
    let edge = edge_event::<Lifecycle<K>>(&entry, Timestamp(0)).map_err(|error| StoreError::Stream(error.to_string()))?;
    Ok(match edge.map(|edge| edge.arguments) {
        Some(LifecycleEdge::Realise(realise)) => Some(realise.identity),
        _ => None,
    })
}

/// Why a lifecycle resource was lost, when its home said, as its own `log` holds it: the reason
/// its `Vanish` entry carries. The few entries of one lifecycle resource are read in order; the
/// latest `Vanish` is the one that ended it. A replica holding the record from a snapshot has no
/// entry yet, and no reason.
fn lost_reason<K>(log: &mut dyn ResourceLog) -> Result<Option<String>, StoreError>
where
    K: LifecycleKind,
{
    let mut reason = None;
    let mut after = 0;
    loop {
        let entries = log.entries(after, 64)?;
        let Some(last) = entries.last() else { return Ok(reason) };
        after = last.home_seq;
        for entry in &entries {
            let edge = edge_event::<Lifecycle<K>>(entry, Timestamp(0)).map_err(|error| StoreError::Stream(error.to_string()))?;
            if let Some(LifecycleEdge::Vanish(vanish)) = edge.map(|edge| edge.arguments) {
                reason = match vanish.cause {
                    VanishCause::Lost { reason } => reason,
                    VanishCause::Failed { .. } => None,
                };
            }
        }
    }
}

pub(crate) fn keyed<K>(read: &Reading, name: &str, home: &str) -> Result<Option<View<K>>, ReadError>
where
    K: LifecycleKind,
    Resource<Lifecycle<K>>: Kind + Send + Sync + 'static,
{
    read.get::<Resource<Lifecycle<K>>>(name, home)?.map(|found| view(read, found)).transpose()
}

/// The newest launch (`<name>#<n>`) of `name` at `home`: the last of the kind's `by_launch`
/// index for `name` at that home. Launch numbers are ordered within one home only.
pub(crate) fn latest<K>(read: &Reading, name: &str, home: &str) -> Result<Option<View<K>>, ReadError>
where
    K: Launches,
    Resource<Lifecycle<K>>: Kind + Send + Sync + 'static,
{
    newest_of(read, &K::by_launch(name), home)
}

/// The last at `home` of those `query` selects, the only one read.
pub(crate) fn newest_of<K, Q>(read: &Reading, query: &IndexQuery<Q>, home: &str) -> Result<Option<View<K>>, ReadError>
where
    K: LifecycleKind,
    Resource<Lifecycle<K>>: Kind + Send + Sync + 'static,
{
    newest_found(read, query, home)?.map(|found| view(read, found)).transpose()
}

/// [`newest_of`], as stored.
pub(crate) fn newest_found<K, Q>(read: &Reading, query: &IndexQuery<Q>, home: &str) -> Result<Option<Found<K>>, ReadError>
where
    K: Kind + Send + Sync + 'static,
{
    let mut newest = None;
    read.views().walk_at(query, home, true, |found| {
        newest = Some(found);
        false
    })?;
    Ok(newest)
}

/// The lifecycle label of the `K` resource `name` at `home`.
pub(crate) fn label_of<K: LiveKind>(read: &impl EngineRead, name: &str, home: &str) -> Result<Option<LifecycleLabel>, Unread> {
    let Some(held) = read.get::<K::Request>(name, home)? else { return Ok(None) };
    Ok(Some(held.get(K::STATE)?))
}

/// Whether the `K` resource `name` at `home` is ready, as [`judge`] says of its whole record: it is
/// Realised, or Releasing what it realised.
pub(crate) fn ready_of<K: LiveKind>(read: &impl EngineRead, name: &str, home: &str) -> Result<bool, Unread> {
    let Some(held) = read.get::<K::Request>(name, home)? else { return Ok(false) };
    Ok(match held.get(K::STATE)? {
        LifecycleLabel::Realised => true,
        LifecycleLabel::Releasing => held.datum(K::STATE, LifecycleState::IDENTITY)?.is_some(),
        LifecycleLabel::Requested | LifecycleLabel::Gone | LifecycleLabel::GaveUp => false,
    })
}

/// Whether the `K` resource `name` at `home` is there and has ended.
pub(crate) fn ended_of<K: LiveKind>(read: &impl EngineRead, name: &str, home: &str) -> Result<bool, Unread> {
    let Some(held) = read.get::<K::Request>(name, home)? else { return Ok(false) };
    Ok(matches!(held.get(K::STATE)?, LifecycleLabel::Gone | LifecycleLabel::GaveUp))
}

/// The counted failures of the `K` resource `name` at `home`, while it is Requested.
pub(crate) fn failures_of<K: LiveKind>(read: &impl EngineRead, name: &str, home: &str) -> Result<u32, Unread> {
    let Some(held) = read.get::<K::Request>(name, home)? else { return Ok(0) };
    Ok(held.datum(K::STATE, LifecycleState::FAILURES)?.unwrap_or(0))
}

/// The backing of the `K` resource `name` at `home`, of a kind whose record is what says it: present
/// while the resource is Realised.
pub(crate) fn backing_of<K: LiveKind>(read: &impl EngineRead, name: &str, home: &str) -> Result<Backing, Unread> {
    if let Some(held) = read.get::<K::Request>(name, home)? {
        if held.get(K::STATE)? == LifecycleLabel::Realised {
            if let Some(identity) = held.datum(K::STATE, LifecycleState::IDENTITY)? {
                return Ok(Backing::Present { identity: identity.to_owned() });
            }
        }
    }
    Ok(Backing::Absent { reason: None })
}

pub(crate) fn indexed<K, Q>(read: &Reading, query: &IndexQuery<Q>) -> Result<Vec<View<K>>, ReadError>
where
    K: LifecycleKind,
    Resource<Lifecycle<K>>: Kind + Send + Sync + 'static,
{
    read.query::<_, Resource<Lifecycle<K>>>(query)?.into_iter().map(|found| view(read, found)).collect()
}

impl ProvisioningReads for StoreReads {
    fn environment(&self, name: &str, home: &str) -> Result<Option<View<EnvironmentKind>>, ReadError> {
        self.read(|read| keyed(read, name, home))
    }

    fn repository_clone(&self, name: &str, home: &str) -> Result<Option<View<CloneKind>>, ReadError> {
        // A launch is read as itself; a clone, as its latest launch.
        if flotilla_resources::clone_records::launched(name) != name {
            return self.read(|read| keyed(read, name, home));
        }
        self.read(|read| latest(read, name, home))
    }

    fn checkout(&self, name: &str, home: &str) -> Result<Option<View<CheckoutKind>>, ReadError> {
        self.read(|read| keyed(read, name, home))
    }

    fn environment_checkouts(&self, environment: &str, home: &str) -> Result<Vec<View<CheckoutKind>>, ReadError> {
        self.read(|read| indexed(read, &CheckoutRequest::by_environment(&Ref::new(environment.to_owned(), home))))
    }

    fn provider_environments(&self, provider: &Address) -> Result<Vec<View<EnvironmentKind>>, ReadError> {
        self.read(|read| indexed(read, &EnvironmentRequest::live_by_provider(provider)))
    }

    fn held_sessions(&self, holder: &Holder) -> Result<Vec<View<TerminalSessionKind>>, ReadError> {
        self.read(|read| indexed(read, &TerminalSessionRequest::by_holder(holder)))
    }

    fn terminal_session(&self, name: &str, home: &str) -> Result<Option<View<TerminalSessionKind>>, ReadError> {
        self.read(|read| latest(read, name, home))
    }

    fn held_checkouts(&self, holder: &Holder) -> Result<Vec<View<CheckoutKind>>, ReadError> {
        self.read(|read| indexed(read, &CheckoutRequest::by_holder(holder)))
    }

    fn held_environments(&self, holder: &Holder) -> Result<Vec<View<EnvironmentKind>>, ReadError> {
        self.read(|read| indexed(read, &EnvironmentRequest::by_holder(holder)))
    }
}

impl Judgement {
    /// The judgement as views carry it.
    pub fn reading(&self) -> flotilla_protocol::LifecycleReading {
        use flotilla_protocol::LifecycleReading;
        match self {
            Judgement::InProgress => LifecycleReading::InProgress,
            // Valid failure times plus capped backoff fit chrono's range; report corrupt times
            // before retaining the existing fallback in release builds.
            Judgement::Retrying { failures, next, last } => {
                let converted = next.to_datetime();
                if converted.is_none() {
                    tracing::warn!(retry_at = ?next, "stored lifecycle retry time is outside chrono range; using epoch fallback");
                }
                LifecycleReading::Retrying { failures: *failures, next: converted.unwrap_or_default(), cause: last.detail.to_string() }
            }
            Judgement::Exhausted { last } => {
                LifecycleReading::Exhausted { cause: last.detail.to_string(), may_pass: last.category == CauseCategory::Transient }
            }
            Judgement::Ready { identity } => LifecycleReading::Ready { identity: identity.clone() },
            Judgement::Failed { reason } => LifecycleReading::Failed { reason: reason.clone() },
            Judgement::Lost { reason } => LifecycleReading::Lost { reason: reason.clone() },
            Judgement::Released => LifecycleReading::Released,
            Judgement::GaveUp { cause } => {
                LifecycleReading::GaveUp { cause: cause.detail.to_string(), may_pass: cause.category == CauseCategory::Transient }
            }
        }
    }
}
