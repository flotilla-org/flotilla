use std::{
    collections::{hash_map::Entry, BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, PoisonError, Weak},
    time::Duration,
};

use chrono::{DateTime, Utc};
use flotilla_address::{Address, Kind};
use flotilla_change_request::{
    observation::{ChangeRequestKey, ChangeRequestObservationSource},
    ChangedPart,
};
use flotilla_protocol::{IssueSource, ReferenceContext, Relationship, SubjectKind as ConvoySubjectKind};
use flotilla_provider_runtime::ObservationError;
use flotilla_resources::{
    active_change_request_subjects,
    address::{stored_spelling_names, subject_address},
    checkout_records::{CheckoutHolder, Launches},
    convoy_reads::{self, ConvoyRead},
    convoy_subject_rows,
    lifecycle_reads::LifecycleReads,
    lifecycle_reads::RecordChange,
    merge_change_request_history,
    promises::PromiseKind,
    select_change_requests, ChangeRequest, ChangeRequestReviewObservation, ChangeRequestSpec, ChangeRequestStatus, Clock, ConvoyPhase,
    ForgeSpec, InputMeta, ObservedChangeRequestState, ObservedChecks, ResourceError, ResourceProvenance, SystemClock,
};
use flotilla_store::{
    kind_ports::KindListed,
    load_metrics::{attributed, caller, carry},
    StoreQuery,
};

use crate::{
    engine_observers::EngineObservers,
    forge_events::{Announcing, Due, ForgeEvent, Schedule},
    forge_observation::{elect, until, SourceOwnership},
};

const KIND: &str = "ChangeRequest";
/// The caller a subject's refresh loop reads as.
const REFRESHER: &str = "change request refresh";
use futures::{FutureExt, StreamExt};
use tokio::{
    sync::{broadcast, Mutex, Notify},
    task::JoinHandle,
};
use tracing::Instrument;

/// How often a live convoy's branch is looked up on its forge while the convoy produces no change
/// request: the forge observer's edge probe (#3108). An event about a change request from the
/// branch looks it up at once; this is for the event that never came.
const BRANCH_PROBE_INTERVAL: Duration = Duration::from_secs(15 * 60);
/// How soon a lookup that an event asked for is made again when it fails, doubling from there to
/// [`BRANCH_PROBE_INTERVAL`].
const BRANCH_PROBE_RETRY: Duration = Duration::from_secs(60);

/// How many confirmed records the leaf engine may fall behind by before it judges every row again.
/// Each is told of after a write or a read of its own, and with sixty convoys running it was at most
/// 7 behind.
const CONFIRMATIONS: usize = 64;

// Deadline arithmetic on the judge path must remain total even for a cadence
// outside chrono's duration range or an observation near its final timestamp.
fn cadence_deadline(at: DateTime<Utc>, cadence: Duration) -> DateTime<Utc> {
    chrono::Duration::from_std(cadence).ok().and_then(|cadence| at.checked_add_signed(cadence)).unwrap_or(DateTime::<Utc>::MAX_UTC)
}

#[derive(Debug, Clone, Copy)]
pub struct ChangeRequestRefreshCadence {
    pub state: Duration,
    pub checks_pending: Duration,
    pub freshness_demanded: Duration,
    pub stale_after: Duration,
}

impl Default for ChangeRequestRefreshCadence {
    fn default() -> Self {
        Self {
            state: Duration::from_secs(90),
            checks_pending: Duration::from_secs(15),
            freshness_demanded: Duration::from_secs(10),
            stale_after: Duration::from_secs(180),
        }
    }
}

/// Looks `branch` of `repository` up on its forge and records the change requests found on their
/// records (#3108). Finding none records nothing; an error is a lookup that did not complete.
#[async_trait::async_trait]
pub trait BranchProbe: Send + Sync {
    async fn probe(&self, repository: &Address, branch: &str) -> Result<(), String>;
}

/// The change requests the convoys demand, as the convoy demand watch holds them.
///
/// An ended convoy wants its change requests while it holds a checkout not yet released: that
/// release is judged against them. Which ended convoys do is read by holder once per convoy, and
/// again only as one of its checkouts changes.
#[derive(Debug, Default)]
pub struct ConvoyDemands {
    /// Each change request wanted, with its demand.
    demands: HashMap<ChangeRequestKey, uuid::Uuid>,
    /// Each ended convoy, by launch, holding checkouts not yet released: their launches when last
    /// read. A change to one of them reads the convoy's again.
    holding: HashMap<String, BTreeSet<String>>,
    /// Each ended convoy, by launch, found holding no checkout still to be released. Nothing is
    /// held for an ended convoy again, so it is not read again.
    released: HashSet<String>,
    /// What each convoy that has not retired wants, by launch: read again only when it changes,
    /// or when what resolves its change requests does.
    wants: HashMap<String, ConvoyWants>,
    /// The change requests submitted since the convoys were last read whose reads are still to be
    /// asked for.
    submitted: BTreeSet<Address>,
    /// Whether the convoys have been listed since the watch began.
    listed: bool,
    /// When the first heartbeat that elected another home to observe something wanted goes stale:
    /// the observers are elected again then, since that home's silence changes no record.
    elected_until: Option<DateTime<Utc>>,
}

/// The credentials the crews on each change request act with, by its address: what tells a crew's
/// comment there from another's. The convoy demand watch keeps it, a convoy's part written as that
/// convoy changes, so a read looks up its own change request and lists no convoy.
#[derive(Debug, Default)]
pub struct RequestCrews(std::sync::Mutex<CrewsHeld>);

#[derive(Debug, Default)]
struct CrewsHeld {
    /// Each change request's live convoys, by launch, with their vessels' credentials.
    on: HashMap<Address, BTreeMap<String, Arc<BTreeSet<String>>>>,
    /// The change requests each launch is held under.
    of: HashMap<String, Vec<Address>>,
}

impl RequestCrews {
    /// The credentials of the crews on `request`.
    pub fn credentials(&self, request: &Address) -> BTreeSet<String> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.on.get(request).into_iter().flat_map(BTreeMap::values).flat_map(|refs| refs.iter().cloned()).collect()
    }

    /// Takes `convoy` as it is now: over, its crews act on nothing.
    pub(crate) fn follow(&self, convoy: &ConvoyRead, forges: &[ForgeSpec]) {
        let credentials: BTreeSet<_> = convoy.workflow().vessels.iter().flat_map(|vessel| &vessel.credential_refs).cloned().collect();
        let requests = if convoy.is_over() || credentials.is_empty() { Vec::new() } else { active_change_request_subjects(convoy) };
        let credentials = Arc::new(credentials);
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        held.forget(convoy.name());
        // One with no address is not observed, as `change_request_subjects` says of it.
        let addresses: Vec<_> = requests.iter().filter_map(|request| subject_address(request, forges).ok()).collect();
        for address in &addresses {
            held.on.entry(address.clone()).or_default().insert(convoy.name().to_owned(), Arc::clone(&credentials));
        }
        if !addresses.is_empty() {
            held.of.insert(convoy.name().to_owned(), addresses);
        }
    }

    /// Drops every convoy, by launch, that `kept` refuses.
    fn retain(&self, kept: impl Fn(&str) -> bool) {
        let mut held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let gone: Vec<_> = held.of.keys().filter(|convoy| !kept(convoy)).cloned().collect();
        gone.iter().for_each(|convoy| held.forget(convoy));
    }
}

impl CrewsHeld {
    fn forget(&mut self, convoy: &str) {
        for address in self.of.remove(convoy).unwrap_or_default() {
            if let Entry::Occupied(mut on) = self.on.entry(address) {
                on.get_mut().remove(convoy);
                if on.get().is_empty() {
                    on.remove();
                }
            }
        }
    }
}

/// What one convoy wants observed: its change requests' addresses and the branches whose change
/// request is to be found.
#[derive(Debug, Default)]
struct ConvoyWants {
    addresses: Vec<Address>,
    branches: Vec<(Address, String)>,
    /// How often its crews have submitted each change request against a promise: the record keeps
    /// every submission, the same one made again included.
    submissions: BTreeMap<Address, usize>,
}

impl ConvoyDemands {
    /// Takes what convoy `name` wants now. A change request it has submitted since is to be read.
    fn want(&mut self, name: String, wants: ConvoyWants) {
        let before = self.wants.get(&name).map(|wants| &wants.submissions);
        let seen = |address: &Address| before.and_then(|before| before.get(address)).copied().unwrap_or_default();
        self.submitted
            .extend(wants.submissions.iter().filter(|(address, made)| **made > seen(address)).map(|(address, _)| address.clone()));
        self.wants.insert(name, wants);
    }

    /// The change requests demanded.
    pub fn demanded(&self) -> BTreeSet<&ChangeRequestKey> {
        self.demands.keys().collect()
    }
}

/// What woke the convoy demand watch.
#[derive(Clone)]
enum DemandEvent {
    /// What resolves the convoys' change requests changed, or the convoys moved unseen: every
    /// convoy is read again.
    Convoys,
    /// What decides which home observes a change request changed: no convoy wants anything else.
    Ownership,
    /// Convoy launch `name`, or a record about it, was written: it alone is read again.
    Convoy(String),
    /// A checkout changed: an ended convoy may have had its last checkout released.
    Checkout(RecordChange),
}

/// When a convoy's branch is looked up next.
#[derive(Debug, Clone, Copy)]
struct BranchLookup {
    at: tokio::time::Instant,
    /// Set while an event has asked for a lookup that has not succeeded: how long after a failure
    /// it is made again.
    retry: Option<Duration>,
}

struct ActiveRefresh {
    demands: HashMap<uuid::Uuid, Option<DateTime<Utc>>>,
    schedule: Schedule,
    task: JoinHandle<()>,
    next_refresh_at: DateTime<Utc>,
    scheduled_cadence: Duration,
}

/// The records the change request observer reads and writes.
#[derive(Clone)]
pub struct ChangeRequestObserverReads {
    /// The one namespace this home serves, whose records the sweeps read.
    pub namespace: String,
    /// Read and written by name; listed whole as this home's own for its sweeps, and as every
    /// home's to select one.
    pub change_requests: Arc<dyn KindListed<ChangeRequest>>,
    /// The convoys, read by name and listed.
    pub convoys: Arc<dyn LifecycleReads>,
    /// Also what resolves the convoys' change requests: a change to any of its kinds reads every
    /// convoy's demand again.
    pub ownership: SourceOwnership,
    /// Kept by the convoy demand watch for the source that reads the change requests.
    pub crews: Arc<RequestCrews>,
}

#[derive(Clone)]
pub struct ChangeRequestRefresher {
    inner: Arc<ChangeRequestRefresherInner>,
}

struct ChangeRequestRefresherInner {
    reads: ChangeRequestObserverReads,
    authority: String,
    source: Arc<dyn ChangeRequestObservationSource>,
    cadence: ChangeRequestRefreshCadence,
    active: Mutex<HashMap<ChangeRequestKey, ActiveRefresh>>,
    observation_errors: Mutex<HashMap<ChangeRequestKey, ObservationError>>,
    subject_locks: Mutex<HashMap<ChangeRequestKey, Weak<Mutex<()>>>>,
    announcing: Announcing,
    grace_schedule_reads: std::sync::atomic::AtomicUsize,
    engine: EngineObservers,
    branch_probe: std::sync::OnceLock<Arc<dyn BranchProbe>>,
    /// The convoy branches this observer looks up, each with when its next lookup is due.
    branch_schedule: std::sync::Mutex<HashMap<(Address, String), BranchLookup>>,
    /// Warns once that an event which may be about a new change request names no branch.
    branch_unnamed: std::sync::Once,
    /// Wakes the branch scheduler when a branch is added.
    branch_wake: Arc<Notify>,
    /// The one task that runs the branch lookups as they fall due; it ends with the observer.
    branch_scheduler: std::sync::OnceLock<tokio_util::task::AbortOnDropHandle<()>>,
    /// Set once the daemon stops: no refresh is started after.
    stopped: std::sync::atomic::AtomicBool,
    /// The engine's checkouts, by which a convoy's demand is held until its checkouts are
    /// released; without them a convoy's demand ends with the convoy.
    lifecycle: std::sync::OnceLock<Arc<dyn LifecycleReads>>,
    /// The daemon's clock, which the observer's schedule and a record's age are measured on.
    clock: Arc<dyn Clock>,
    /// Each record name as the observer confirms it: a read that changes no value writes nothing
    /// to the store, so no watch sees it, yet it makes the record current (run 5 R5-1).
    confirmations: broadcast::Sender<String>,
    _confirmations_held: rigging_alloc::held::Claim,
}

impl ChangeRequestRefresher {
    pub fn new(
        reads: ChangeRequestObserverReads,
        authority: String,
        source: Arc<dyn ChangeRequestObservationSource>,
        cadence: ChangeRequestRefreshCadence,
    ) -> Self {
        Self::clocked(reads, authority, source, cadence, Arc::new(SystemClock))
    }

    /// [`Self::new`], with the observer's schedule and records' ages measured on `clock`.
    pub fn clocked(
        reads: ChangeRequestObserverReads,
        authority: String,
        source: Arc<dyn ChangeRequestObservationSource>,
        cadence: ChangeRequestRefreshCadence,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let (confirmations, _confirmations_held) =
            rigging_alloc::held::made("change request confirmations being told", || broadcast::channel(CONFIRMATIONS).0);
        Self {
            inner: Arc::new(ChangeRequestRefresherInner {
                reads,
                authority,
                source,
                cadence,
                active: Mutex::new(HashMap::new()),
                observation_errors: Mutex::new(HashMap::new()),
                subject_locks: Mutex::new(HashMap::new()),
                announcing: Announcing::default(),
                grace_schedule_reads: Default::default(),
                engine: EngineObservers::default(),
                branch_probe: std::sync::OnceLock::new(),
                branch_schedule: std::sync::Mutex::new(HashMap::new()),
                branch_unnamed: std::sync::Once::new(),
                branch_wake: Arc::new(Notify::new()),
                branch_scheduler: std::sync::OnceLock::new(),
                stopped: std::sync::atomic::AtomicBool::new(false),
                lifecycle: std::sync::OnceLock::new(),
                clock,
                confirmations,
                _confirmations_held,
            }),
        }
    }

    fn now(&self) -> DateTime<Utc> {
        self.inner.clock.now()
    }

    /// The names of the records this observer confirms from now on, each as its read is
    /// recorded, whether or not a value changed. A lagging receiver has missed some.
    pub fn confirmations(&self) -> broadcast::Receiver<String> {
        self.inner.confirmations.subscribe()
    }

    /// Ends every refresh, as the daemon's process ends: its loops write the store, and none may
    /// outlive the daemon whose store it is.
    pub async fn stop(&self) {
        self.inner.stopped.store(true, std::sync::atomic::Ordering::Release);
        if let Some(scheduler) = self.inner.branch_scheduler.get() {
            scheduler.abort();
        }
        for (_, refresh) in self.inner.active.lock().await.drain() {
            refresh.task.abort();
        }
    }

    /// Installs the forge lookup the branch probes use, once the daemon that serves it is composed.
    pub fn install_branch_probe(&self, probe: Arc<dyn BranchProbe>) -> Result<(), String> {
        self.inner.branch_probe.set(probe).map_err(|_| "the branch probe is already installed".to_owned())?;
        let scheduler = tokio::spawn(attributed(
            caller("branch probes"),
            run_branch_probes(Arc::downgrade(&self.inner), Arc::clone(&self.inner.branch_wake)),
        ));
        let _ = self.inner.branch_scheduler.set(tokio_util::task::AbortOnDropHandle::new(scheduler));
        Ok(())
    }

    /// Convoys are durable observation demand, including those homed on peers.
    /// Subscribe before listing so startup and watch recovery cannot lose demand.
    /// Only the source owner arms refreshes; forge reads stay in the ordinary
    /// observer loop and observations reach consumers through store replication.
    ///
    /// A convoy's demand outlives the convoy while it holds a checkout not yet released: that
    /// release is judged against the change request, so its observation must still be there.
    pub async fn watch_convoy_demands(&self, namespace: &str) {
        // Keep demands across resubscriptions: only a successful re-list can
        // prove that a consumer disappeared and release its standing demand.
        let mut demands = ConvoyDemands::default();
        let mut retry_delay = Duration::from_secs(1);
        loop {
            let mut streams = Vec::new();
            // Subscribed before the convoys are listed, so a release between the two is not missed.
            if let Some(changes) = self.checkout_changes() {
                streams.push(checkout_events(changes));
            }
            let mut subscription_error = None;
            // A convoy's change is its engine record's, heard from the log by name: what its
            // vessels and sessions do changes nothing it wants.
            match self.inner.lifecycle.get().map(|reads| reads.convoys().map(|convoys| convoys.changes())) {
                Some(Ok(changes)) => streams.push(convoy_events(changes)),
                Some(Err(error)) => subscription_error = Some(ResourceError::other(error)),
                None => subscription_error = Some(ResourceError::other("the change request observer has no lifecycle reads installed")),
            }
            let reads = &self.inner.reads;
            let declarations = [
                ("Project", DemandEvent::Ownership, reads.ownership.projects.changes()),
                ("Repository", DemandEvent::Ownership, reads.ownership.repositories.changes()),
                ("Host", DemandEvent::Ownership, Box::pin(async { reads.ownership.hosts.changes().await.map_err(ResourceError::other) })),
                ("Forge", DemandEvent::Convoys, reads.ownership.forges.changes()),
            ];
            for (kind, event, subscribe) in declarations {
                if subscription_error.is_some() {
                    break;
                }
                match subscribe.await {
                    Ok(changes) => streams.push(
                        changes
                            .map(move |()| Ok(event.clone()))
                            .chain(futures::stream::once(
                                async move { Err(ResourceError::other(format!("{kind} convoy demand watch closed"))) },
                            ))
                            .boxed(),
                    ),
                    Err(error) => {
                        subscription_error = Some(error);
                        break;
                    }
                }
            }
            if let Some(error) = subscription_error {
                tracing::warn!(%error, "change request convoy demand watch subscription failed");
            } else {
                let mut events = futures::stream::select_all(streams);
                // A fresh subscription may have missed anything: every holding convoy's checkouts
                // are read again, and every convoy is listed.
                let mut convoys_changed = true;
                let mut changed = BTreeSet::new();
                let mut checkout_changes = vec![RecordChange::Rescanned];
                let mut election_due = false;
                'reconcile: loop {
                    // A convoy whose last checkout was released wants its change requests no more.
                    if !checkout_changes.is_empty() {
                        changed.extend(self.recheck_holding(&mut demands, &checkout_changes).await);
                    }
                    let reconciled = if convoys_changed {
                        self.reconcile_convoy_demands(namespace, &mut demands).await
                    } else if !changed.is_empty() {
                        self.reconcile_changed_convoys(namespace, &mut demands, &changed).await
                    } else if election_due {
                        self.demand_wanted(namespace, &mut demands).await
                    } else {
                        Ok(())
                    };
                    if let Err(error) = reconciled {
                        tracing::warn!(%error, "change request convoy demand reconciliation failed");
                        break;
                    }
                    retry_delay = Duration::from_secs(1);
                    convoys_changed = false;
                    changed.clear();
                    checkout_changes.clear();
                    election_due = false;
                    let event = tokio::select! {
                        biased;
                        () = until(demands.elected_until) => {
                            election_due = true;
                            continue;
                        }
                        event = events.next() => event,
                    };
                    match event {
                        Some(Ok(event)) => {
                            absorb(event, &demands, &mut convoys_changed, &mut election_due, &mut changed, &mut checkout_changes);
                            // Collapse bursts into one re-list without delaying isolated
                            // changes. Bound the drain so a busy source cannot starve it.
                            for _ in 0..64 {
                                match events.next().now_or_never() {
                                    Some(Some(Ok(event))) => absorb(
                                        event,
                                        &demands,
                                        &mut convoys_changed,
                                        &mut election_due,
                                        &mut changed,
                                        &mut checkout_changes,
                                    ),
                                    Some(Some(Err(error))) => {
                                        tracing::warn!(%error, "change request convoy demand watch failed; relisting");
                                        break 'reconcile;
                                    }
                                    _ => break,
                                }
                            }
                        }
                        Some(Err(error)) => {
                            tracing::warn!(%error, "change request convoy demand watch failed; relisting");
                            break;
                        }
                        None => break,
                    }
                }
            }
            tokio::time::sleep(retry_delay).await;
            retry_delay = retry_delay.saturating_mul(2).min(Duration::from_secs(30));
        }
    }

    /// Installs the engine's checkout reads, by which a convoy's change request stays demanded
    /// until the checkouts the convoy holds are released.
    pub fn install_lifecycle_reads(&self, reads: Arc<dyn LifecycleReads>) -> Result<(), String> {
        self.inner.lifecycle.set(reads).map_err(|_| "the change request observer's lifecycle reads are already installed".to_owned())
    }

    /// The checkouts' changes from now on, where the engine's checkouts are read.
    fn checkout_changes(&self) -> Option<tokio::sync::broadcast::Receiver<RecordChange>> {
        self.inner.lifecycle.get().and_then(|reads| reads.checkouts().ok()).map(|checkouts| checkouts.changes())
    }

    /// The launches held for convoy `convoy` (by launch) that have not ended, read by holder; none
    /// where no engine is installed, and an error where its checkouts do not read.
    async fn unreleased_launches(&self, convoy: &str) -> Result<BTreeSet<String>, String> {
        let Some(reads) = self.inner.lifecycle.get().cloned() else { return Ok(BTreeSet::new()) };
        let holder = CheckoutHolder::Convoy(convoy.to_owned());
        tokio::task::spawn_blocking(carry(move || {
            Ok(reads
                .checkouts()?
                .launches(Launches::Held(&holder))?
                .into_iter()
                .filter(|launch| !launch.reading.ended())
                .map(|launch| launch.name)
                .collect())
        }))
        .await
        .map_err(|error| error.to_string())?
    }

    /// Reads again the checkouts of each holding convoy that `changes` may concern. Those that now
    /// hold none to be released, so want their change requests no more.
    async fn recheck_holding(&self, demands: &mut ConvoyDemands, changes: &[RecordChange]) -> Vec<String> {
        let rescanned = changes.iter().any(|change| matches!(change, RecordChange::Rescanned));
        let changed: HashSet<&str> = changes
            .iter()
            .filter_map(|change| match change {
                RecordChange::Changed { name, .. } => Some(name.as_str()),
                RecordChange::Rescanned => None,
            })
            .collect();
        let concerned = demands
            .holding
            .iter()
            .filter(|(_, launches)| rescanned || launches.iter().any(|launch| changed.contains(launch.as_str())))
            .map(|(convoy, _)| convoy.clone())
            .collect::<Vec<_>>();
        let mut released = Vec::new();
        for convoy in concerned {
            match self.unreleased_launches(&convoy).await {
                Ok(launches) if !launches.is_empty() => {
                    demands.holding.insert(convoy, launches);
                }
                Ok(_) => {
                    demands.holding.remove(&convoy);
                    demands.released.insert(convoy.clone());
                    released.push(convoy);
                }
                // Kept as it was: the next change to one of its checkouts reads it again.
                Err(error) => tracing::warn!(%convoy, %error, "an ended convoy's checkouts could not be read"),
            }
        }
        released
    }

    /// Whether ended convoy `convoy` (by launch) holds a checkout still to be released: memoised
    /// in `demands`, read by holder only the first time it is asked.
    async fn holds_unreleased(&self, demands: &mut ConvoyDemands, convoy: &str) -> bool {
        if demands.holding.contains_key(convoy) {
            return true;
        }
        if demands.released.contains(convoy) {
            return false;
        }
        match self.unreleased_launches(convoy).await {
            Ok(launches) if !launches.is_empty() => {
                demands.holding.insert(convoy.to_owned(), launches);
                true
            }
            Ok(_) => {
                demands.released.insert(convoy.to_owned());
                false
            }
            Err(error) => {
                // Held, not memoised: the next pass reads it again.
                tracing::warn!(%convoy, %error, "an ended convoy's checkouts could not be read; its change requests are held meanwhile");
                true
            }
        }
    }

    /// Reads every convoy that has not retired again and what it wants, then demands what they
    /// want together.
    async fn reconcile_convoy_demands(&self, namespace: &str, demands: &mut ConvoyDemands) -> Result<(), String> {
        let convoys = convoy_reads::one_of_each(convoy_reads::listed(self.inner.reads.convoys.as_ref())?.convoys);
        let forges = self.forges(namespace).await?;
        let mut listed = HashSet::new();
        for convoy in convoys {
            let wants = self.convoy_wants(demands, &convoy, &forges).await;
            demands.want(convoy.name().to_owned(), wants);
            self.inner.reads.crews.follow(&convoy, &forges);
            listed.insert(convoy.name().to_owned());
        }
        // What was submitted before the first listing is answered by the read that following a
        // change request begins with. A convoy that appears later may bring a submission with it.
        if !std::mem::replace(&mut demands.listed, true) {
            demands.submitted.clear();
        }
        // A convoy no longer listed has retired.
        demands.holding.retain(|convoy, _| listed.contains(convoy));
        demands.released.retain(|convoy| listed.contains(convoy));
        demands.wants.retain(|convoy, _| listed.contains(convoy));
        self.inner.reads.crews.retain(|convoy| listed.contains(convoy));
        self.demand_wanted(namespace, demands).await
    }

    /// Reads convoys `changed` again, by name, and what each wants now, then demands what every
    /// convoy wants together. A convoy no longer found has retired.
    async fn reconcile_changed_convoys(
        &self,
        namespace: &str,
        demands: &mut ConvoyDemands,
        changed: &BTreeSet<String>,
    ) -> Result<(), String> {
        let forges = self.forges(namespace).await?;
        for name in changed {
            let Some(convoy) = convoy_reads::get(self.inner.reads.convoys.as_ref(), name)?.filter(|convoy| !convoy.launch.retired) else {
                demands.wants.remove(name);
                demands.holding.remove(name);
                demands.released.remove(name);
                self.inner.reads.crews.retain(|convoy| convoy != name);
                continue;
            };
            let wants = self.convoy_wants(demands, &convoy, &forges).await;
            demands.want(name.clone(), wants);
            self.inner.reads.crews.follow(&convoy, &forges);
        }
        self.demand_wanted(namespace, demands).await
    }

    /// What `convoy` wants observed. A live convoy wants its change requests and the branches it
    /// has produced none on yet. An ended one wants the change requests its Submitted pr promises
    /// name while it is abandoned and held, and its change requests while it holds a checkout
    /// still to be released: that release is judged against them.
    async fn convoy_wants(&self, demands: &mut ConvoyDemands, convoy: &ConvoyRead, forges: &[ForgeSpec]) -> ConvoyWants {
        let subjects = || change_request_subjects(convoy, forges).into_iter().map(|(_, address)| address).collect::<Vec<_>>();
        let submissions = submissions(convoy, forges);
        if !convoy.is_over() {
            return ConvoyWants { addresses: subjects(), branches: unproduced_branches(convoy, forges), submissions };
        }
        let mut addresses = Vec::new();
        // An abandoned convoy still held is observed for the change requests its Submitted pr
        // promises name, until each resolves (#3108 ruling 1): the resolution releases the demand.
        if convoy.phase != ConvoyPhase::Landed {
            addresses.extend(flotilla_resources::convoy::promises::ended_submissions(convoy, forges));
        }
        let held = subjects();
        if !held.is_empty() && self.holds_unreleased(demands, convoy.name()).await {
            addresses.extend(held);
        }
        ConvoyWants { addresses, branches: Vec::new(), submissions }
    }

    /// Has the submitted change requests that are followed read again, demands every change request
    /// the convoys want that this observer owns, releases the demands no convoy wants any more, and
    /// schedules the wanted branches.
    async fn demand_wanted(&self, namespace: &str, demands: &mut ConvoyDemands) -> Result<(), String> {
        // Before the demands: one that starts now begins with a read made after the submission.
        self.submitted(namespace, std::mem::take(&mut demands.submitted)).await;
        let branches = demands.wants.values().flat_map(|wants| wants.branches.iter().cloned()).collect::<HashSet<_>>();
        demands.elected_until = self.reconcile_branch_probes(namespace, branches).await?;
        let mut wanted = HashSet::new();
        let mut owners = HashMap::new();
        let addresses = demands
            .wants
            .iter()
            .flat_map(|(convoy, wants)| wants.addresses.iter().map(move |address| (convoy, address)))
            .collect::<Vec<_>>();
        for (convoy, address) in addresses {
            let subject = match ChangeRequestKey::new(namespace, address.clone()) {
                Ok(subject) => subject,
                Err(error) => {
                    tracing::debug!(%convoy, %error, "convoy change request subject has no observation key");
                    continue;
                }
            };
            let source = stored_source(&subject);
            let owned = if let Some(owned) = owners.get(&source) {
                *owned
            } else {
                let election = elect(&self.inner.reads.ownership, namespace, &source).await?;
                demands.elected_until = earliest(demands.elected_until, election.until);
                let owned = election.owner.is_some_and(|owner| owner.to_string() == self.inner.authority);
                owners.insert(source, owned);
                owned
            };
            if owned {
                wanted.insert(subject);
            }
        }
        for subject in &wanted {
            if let Entry::Vacant(entry) = demands.demands.entry(subject.clone()) {
                let id = uuid::Uuid::new_v4();
                self.demand(id, subject.clone(), None).await?;
                entry.insert(id);
            }
        }
        let released = demands.demands.keys().filter(|subject| !wanted.contains(*subject)).cloned().collect::<Vec<_>>();
        for subject in released {
            if let Some(id) = demands.demands.remove(&subject) {
                self.release(id).await;
            }
        }
        Ok(())
    }

    /// Schedules each wanted branch whose repository this observer observes, a new one due at once,
    /// and drops the branches no longer wanted. Returns when the first of the elections it was
    /// decided by lapses.
    async fn reconcile_branch_probes(&self, namespace: &str, wanted: HashSet<(Address, String)>) -> Result<Option<DateTime<Utc>>, String> {
        if self.inner.branch_probe.get().is_none() {
            return Ok(None);
        }
        let mut elected_until = None;
        let mut owned = HashSet::new();
        let mut owners = HashMap::new();
        for (repository, branch) in wanted {
            let Some((service, scope)) = flotilla_resources::address::stored_service_scope(&repository) else { continue };
            let source = IssueSource { service, scope };
            let observes = match owners.get(&source) {
                Some(observes) => *observes,
                None => {
                    let election = elect(&self.inner.reads.ownership, namespace, &source).await?;
                    elected_until = earliest(elected_until, election.until);
                    let observes = election.leaves_to(&self.inner.reads.ownership.home);
                    owners.insert(source, observes);
                    observes
                }
            };
            if observes {
                owned.insert((repository, branch));
            }
        }
        let mut schedule = self.inner.branch_schedule.lock().expect("branch schedule");
        schedule.retain(|key, _| owned.contains(key));
        let mut added = false;
        for key in owned {
            if let Entry::Vacant(entry) = schedule.entry(key) {
                entry.insert(BranchLookup { at: tokio::time::Instant::now(), retry: None });
                added = true;
            }
        }
        if added {
            self.inner.branch_wake.notify_one();
        }
        Ok(elected_until)
    }

    async fn subject_lock(&self, subject: &ChangeRequestKey) -> Arc<Mutex<()>> {
        let mut locks = self.inner.subject_locks.lock().await;
        if let Some(lock) = locks.get(subject).and_then(Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(Mutex::new(()));
        locks.insert(subject.clone(), Arc::downgrade(&lock));
        lock
    }

    pub fn stale_after(&self) -> Duration {
        self.inner.cadence.stale_after
    }

    /// The engine's observation records, which composition installs.
    pub fn engine(&self) -> &EngineObservers {
        &self.inner.engine
    }

    /// Deletes this home's records nothing demands: under the engine, records outlive a restart
    /// and their demand returns within one lease, after which the rest are orphans.
    pub async fn sweep_undemanded(&self) -> Result<(), String> {
        if self.inner.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        let reads = &self.inner.reads;
        let namespace = &reads.namespace;
        let forges = self.forges(namespace).await?;
        for record in reads.change_requests.local(namespace).await.map_err(|error| error.to_string())? {
            let Ok(subject) = record.spec.address(&forges).and_then(|address| ChangeRequestKey::new(namespace.clone(), address)) else {
                continue;
            };
            let lock = self.subject_lock(&subject).await;
            let _guard = lock.lock().await;
            if self.inner.active.lock().await.contains_key(&subject) {
                continue;
            }
            match reads.change_requests.delete(namespace, &record.metadata.name).await {
                Ok(_) | Err(ResourceError::NotFound { .. }) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
    }

    /// A consumer gets the observer's next scheduled refresh plus one cadence.
    /// Missing local demand (for example a remote owner) starts with the ordinary
    /// configured cadence; no judge-specific fixed delay is invented.
    pub async fn refresh_grace_deadline(
        &self,
        subject: &ChangeRequestKey,
        freshness: Option<DateTime<Utc>>,
        created_at: DateTime<Utc>,
    ) -> DateTime<Utc> {
        self.inner.grace_schedule_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let active = self.inner.active.lock().await;
        let (next, cadence) = active.get(subject).map_or_else(
            || {
                let cadence = if freshness.is_some() { self.inner.cadence.freshness_demanded } else { self.inner.cadence.state };
                (cadence_deadline(created_at, cadence), cadence)
            },
            |refresh| (refresh.next_refresh_at, refresh.scheduled_cadence),
        );
        cadence_deadline(next, cadence)
    }

    /// Number of grace schedule lookups, for observation diagnostics.
    pub fn grace_schedule_reads(&self) -> usize {
        self.inner.grace_schedule_reads.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn retry_grace_deadline(&self, retry_at: DateTime<Utc>) -> DateTime<Utc> {
        cadence_deadline(retry_at, self.inner.cadence.checks_pending)
    }

    pub async fn observation_error(&self, subject: &ChangeRequestKey) -> Option<ObservationError> {
        self.inner.observation_errors.lock().await.get(subject).cloned()
    }

    /// The namespace's declared Forges, which resolve a host-spelled service.
    async fn forges(&self, namespace: &str) -> Result<Vec<ForgeSpec>, String> {
        let forges = self.inner.reads.ownership.forges.definitions(namespace).await.map_err(|error| error.to_string())?;
        Ok(forges.into_iter().map(|forge| forge.spec).collect())
    }

    async fn selected_merged(&self, subject: &ChangeRequestKey) -> Result<bool, ObservationError> {
        // Numeric identity is indexed; keep spelling/alias selection in spec_names.
        let sources = self
            .inner
            .reads
            .change_requests
            .query(
                subject.namespace(),
                &StoreQuery {
                    fields: BTreeMap::from([("spec.number".into(), subject.number().to_string())]),
                    include_replicas: true,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| ObservationError::Failed(error.to_string()))?;
        let selected = select_change_requests(sources.iter().map(|source| &source.object));
        Ok(selected.values().any(|record| {
            spec_names(&record.spec, subject)
                && record.status.as_ref().is_some_and(|status| status.state.value == Some(ObservedChangeRequestState::Merged))
        }))
    }

    pub async fn demand(
        &self,
        subscription_id: uuid::Uuid,
        subject: ChangeRequestKey,
        freshness: Option<DateTime<Utc>>,
    ) -> Result<(), String> {
        let lock = self.subject_lock(&subject).await;
        let _guard = lock.lock().await;
        let mut active = self.inner.active.lock().await;
        if let Some(refresh) = active.get_mut(&subject) {
            refresh.demands.insert(subscription_id, freshness);
            if freshness.is_some() {
                refresh.next_refresh_at = self.now();
                refresh.scheduled_cadence = self.inner.cadence.freshness_demanded;
                refresh.schedule.read_now();
            }
            return Ok(());
        }
        if self.inner.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        let this = self.clone();
        let task_subject = subject.clone();
        let task = tokio::spawn(attributed(caller(REFRESHER), async move { this.refresh_loop(task_subject).await }));
        active.insert(
            subject,
            ActiveRefresh {
                demands: HashMap::from([(subscription_id, freshness)]),
                schedule: Schedule::new(),
                task,
                next_refresh_at: self.now(),
                scheduled_cadence: self.inner.cadence.freshness_demanded,
            },
        );
        Ok(())
    }

    pub async fn release(&self, subscription_id: uuid::Uuid) {
        let mut active = self.inner.active.lock().await;
        let empty = active
            .iter_mut()
            .filter_map(|(subject, refresh)| {
                let removed = refresh.demands.remove(&subscription_id).is_some();
                (removed && refresh.demands.is_empty()).then_some(subject.clone())
            })
            .collect::<Vec<_>>();
        let stopped =
            empty.into_iter().filter_map(|subject| active.remove(&subject).map(|refresh| (subject, refresh.task))).collect::<Vec<_>>();
        drop(active);

        for (subject, task) in stopped {
            task.abort();
            let _ = task.await;
            let lock = self.subject_lock(&subject).await;
            let _guard = lock.lock().await;
            if self.inner.active.lock().await.contains_key(&subject) {
                continue;
            }
            self.inner.observation_errors.lock().await.remove(&subject);
            let result = match self.inner.reads.change_requests.get(subject.namespace(), &subject.record_name()).await {
                Ok(record) if record.spec.observing_authority == self.inner.authority => self.collect_local_subject(&subject).await,
                Ok(_) | Err(ResourceError::NotFound { .. }) => Ok(()),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                if !matches!(error, ResourceError::NotFound { .. }) {
                    tracing::warn!(change_request = %subject.address(), %error, "garbage collect undemanded change request failed");
                }
            }
        }
    }

    /// An event says that a change request changed: it is read after the event where it is
    /// followed, and where its branch is one a convoy works on, the branch is looked up.
    pub(crate) async fn event_arrived(&self, event: &ForgeEvent) {
        if event.subject.kind() != Kind::ChangeRequest {
            return;
        }
        self.inner.announcing.heard(&event.subject);
        let mut followed = false;
        // One daemon can follow the change request in several namespaces, which no event names.
        for (_, refresh) in self.inner.active.lock().await.iter_mut().filter(|(subject, _)| subject.address() == &event.subject) {
            refresh.schedule.event(event.changed);
            followed = true;
        }
        if !followed && event.changed == ChangedPart::Anything {
            self.look_up_branch_of(event);
        }
    }

    /// Crews submitted `requests`: each followed is read after its submission. The change this finds
    /// is not taken for a lost event, since its event may be on its way.
    async fn submitted(&self, namespace: &str, requests: BTreeSet<Address>) {
        if requests.is_empty() {
            return;
        }
        for (subject, refresh) in self.inner.active.lock().await.iter_mut() {
            if subject.namespace() == namespace && requests.contains(subject.address()) {
                refresh.schedule.submission();
            }
        }
    }

    /// Looks up the branch of an event's change request now, where a convoy that has produced none
    /// works on it.
    fn look_up_branch_of(&self, event: &ForgeEvent) {
        let Some(repository) = event.subject.parent() else { return };
        let mut schedule = self.inner.branch_schedule.lock().expect("branch schedule");
        let Some(branch) = &event.head_branch else {
            if schedule.keys().any(|(wanted, _)| *wanted == repository) {
                self.inner.branch_unnamed.call_once(|| {
                    tracing::warn!(subject = %event.subject, "a change request's event names no branch, so a new one is found only by the regular branch lookup; have the event source pass on the branch as the field head_ref");
                });
            }
            return;
        };
        if let Some(lookup) = schedule.get_mut(&(repository, branch.clone())) {
            *lookup = BranchLookup { at: tokio::time::Instant::now(), retry: Some(BRANCH_PROBE_RETRY) };
            self.inner.branch_wake.notify_one();
        }
    }

    /// Events were lost, and which is not known: every change request followed is read once, and
    /// every branch looked up.
    pub(crate) async fn events_missed(&self) {
        self.read_followed_afresh(|_| true).await;
        for lookup in self.inner.branch_schedule.lock().expect("branch schedule").values_mut() {
            lookup.at = tokio::time::Instant::now();
        }
        self.inner.branch_wake.notify_one();
    }

    /// No event arrives from now on: every change request followed is read once, and then as often
    /// as without events.
    pub(crate) async fn events_stopped(&self) {
        self.inner.announcing.clear();
        self.read_followed_afresh(|_| true).await;
    }

    async fn read_followed_afresh(&self, wanted: impl Fn(&ChangeRequestKey) -> bool) {
        for (_, refresh) in self.inner.active.lock().await.iter_mut().filter(|(subject, _)| wanted(subject)) {
            refresh.schedule.read_afresh();
        }
    }

    /// Waits until `subject` is to be read; None once nothing demands it.
    async fn next_read(&self, subject: &ChangeRequestKey) -> Option<Due> {
        loop {
            let (next, wake) = {
                let mut active = self.inner.active.lock().await;
                let schedule = &mut active.get_mut(subject)?.schedule;
                if let Some(due) = schedule.take() {
                    return Some(due);
                }
                (schedule.next(), Arc::clone(&schedule.wake))
            };
            tokio::select! {
                () = async { match next { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => {}
                () = wake.notified() => {}
            }
        }
    }

    /// Schedules `subject`'s next regular read `delay` from now, `outcome` saying what became of
    /// the read just taken.
    async fn schedule_next(&self, subject: &ChangeRequestKey, outcome: Result<(), &Due>, delay: Duration, cadence: Duration) {
        let mut active = self.inner.active.lock().await;
        let Some(refresh) = active.get_mut(subject) else { return };
        refresh.next_refresh_at = cadence_deadline(self.now(), delay);
        refresh.scheduled_cadence = cadence;
        match outcome {
            Ok(()) => refresh.schedule.answered(delay),
            Err(due) => refresh.schedule.failed(due, delay),
        }
    }

    /// How long until `subject`, now observed as `status`, is read again without an event.
    async fn cadence_after(&self, subject: &ChangeRequestKey, status: &ChangeRequestStatus) -> Duration {
        let demands = self.inner.active.lock().await.get(subject).map(|refresh| refresh.demands.values().flatten().copied().collect());
        let demands: Vec<DateTime<Utc>> = demands.unwrap_or_default();
        let cadence = if !demands.is_empty() {
            self.inner.cadence.freshness_demanded
        } else if status.checks.value == Some(ObservedChecks::Pending) {
            self.inner.cadence.checks_pending
        } else {
            self.inner.cadence.state
        };
        // No event says when the forge has worked out whether a change request merges.
        let open = matches!(status.state.value, Some(ObservedChangeRequestState::Open | ObservedChangeRequestState::Draft));
        let unsettled = open && status.mergeable.value.is_none();
        let unmet = demands.iter().any(|demanded| status.state.observed_at < *demanded);
        if unsettled || unmet {
            cadence
        } else {
            self.inner.announcing.slowed(&subject.repository(), cadence)
        }
    }

    /// Takes a regular read's `status` of a repository whose events are known to arrive. A change
    /// it shows that no event said is of an event that was lost: from here the repository is read
    /// as often as without events, everything followed of it once now, until one arrives again.
    async fn judge_announced(&self, subject: &ChangeRequestKey, held: Option<&ChangeRequestStatus>, status: &ChangeRequestStatus) {
        // An event still to be answered, which may have arrived as the read ran, may have said it.
        if self.inner.active.lock().await.get(subject).is_none_or(|refresh| refresh.schedule.awaiting()) {
            return;
        }
        let repository = subject.repository();
        let changed = held.is_some_and(|held| held.state.value.is_some() && announced_values_differ(held, status));
        if changed && self.inner.announcing.contains(&repository) {
            tracing::warn!(change_request = %subject.address(), "a change request changed and no event said so; its repository is read as often as without events");
            self.inner.announcing.lost(&repository);
            self.read_followed_afresh(|other| other != subject && other.repository() == repository).await;
        }
    }

    async fn collect_local_subject(&self, subject: &ChangeRequestKey) -> Result<(), ResourceError> {
        let reads = &self.inner.reads;
        let namespace = subject.namespace();
        for record in reads.change_requests.local(namespace).await?.iter().filter(|record| spec_names(&record.spec, subject)) {
            match reads.change_requests.delete(namespace, &record.metadata.name).await {
                Ok(_) | Err(ResourceError::NotFound { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Number of currently held observation demands.
    pub async fn active_demands(&self) -> usize {
        self.inner.active.lock().await.values().map(|refresh| refresh.demands.len()).sum()
    }

    async fn refresh_loop(&self, subject: ChangeRequestKey) {
        let record_name = subject.record_name();
        let (state, retry) = (self.inner.cadence.state, self.inner.cadence.checks_pending);
        while let Some(due) = self.next_read(&subject).await {
            match self.selected_merged(&subject).await {
                Ok(true) => {
                    self.inner.observation_errors.lock().await.remove(&subject);
                    return;
                }
                Ok(false) => {}
                Err(error) => {
                    self.inner.observation_errors.lock().await.insert(subject.clone(), error);
                    self.schedule_next(&subject, Err(&due), retry, retry).await;
                    continue;
                }
            }
            match self.owns_record(&subject).await {
                Ok(false) => {
                    self.schedule_next(&subject, Ok(()), state, state).await;
                    continue;
                }
                Err(error) => {
                    self.inner.observation_errors.lock().await.insert(subject.clone(), ObservationError::Failed(error));
                    self.schedule_next(&subject, Err(&due), retry, retry).await;
                    continue;
                }
                Ok(true) => {}
            }
            let read = match due.changed() {
                // The span is the caller its calls are counted under.
                Some(changed) => {
                    let span =
                        if due.submitted() { tracing::info_span!("pr_submission_read") } else { tracing::info_span!("pr_event_read") };
                    self.inner.source.observe_change(&subject, changed).instrument(span).await
                }
                None => {
                    let active = self.inner.active.lock().await;
                    let group = active.keys().filter(|candidate| same_repository(candidate, &subject)).cloned().collect::<Vec<_>>();
                    drop(active);
                    self.inner.source.observe_group(&group, &subject, due.after()).await
                }
            };
            match read {
                Ok(status) => {
                    let demanded =
                        self.inner.active.lock().await.get(&subject).is_some_and(|refresh| refresh.demands.values().any(Option::is_some));
                    let lock = self.subject_lock(&subject).await;
                    let guard = lock.lock().await;
                    if !self.inner.active.lock().await.contains_key(&subject) {
                        return;
                    }
                    if due.changed().is_none() && due.after().is_none() {
                        let held = self.inner.reads.change_requests.get(subject.namespace(), &record_name).await.ok();
                        self.judge_announced(&subject, held.and_then(|held| held.status).as_ref(), &status).await;
                    }
                    // A read an event or a submission asked for confirms what it read, changed or not.
                    let heartbeat = demanded || due.changed().is_some();
                    let published = self.publish(&subject, &record_name, status.clone(), heartbeat).await;
                    drop(guard);
                    let delay = self.cadence_after(&subject, &status).await;
                    if let Err(error) = published {
                        tracing::warn!(change_request = %subject.address(), %error, "publish change request observation failed");
                        self.inner.observation_errors.lock().await.insert(subject.clone(), ObservationError::Failed(error));
                        self.schedule_next(&subject, Err(&due), delay.min(state), delay.min(state)).await;
                    } else {
                        self.inner.observation_errors.lock().await.remove(&subject);
                        self.schedule_next(&subject, Ok(()), delay, delay).await;
                    }
                }
                Err(error) => {
                    self.inner.observation_errors.lock().await.insert(subject.clone(), error.clone());
                    self.inner.engine.failed(KIND, &record_name).await;
                    tracing::warn!(change_request = %subject.address(), %error, "change request observation failed");
                    let delay = error
                        .retry_at()
                        .and_then(|retry_at| retry_at.signed_duration_since(flotilla_resources::clock::now()).to_std().ok())
                        .filter(|delay| !delay.is_zero())
                        .unwrap_or(retry);
                    self.schedule_next(&subject, Err(&due), delay, retry).await;
                }
            }
        }
    }

    async fn owns_record(&self, subject: &ChangeRequestKey) -> Result<bool, String> {
        let source = stored_source(subject);
        if let Some(owner) = crate::forge_observation::source_owner(&self.inner.reads.ownership, subject.namespace(), &source).await? {
            if owner.to_string() != self.inner.authority {
                // Only the owner writes the source's records, so a copy kept here would stand
                // frozen beside the owner's.
                self.collect_local_subject(subject).await.map_err(|error| error.to_string())?;
                return Ok(false);
            }
            let name = subject.record_name();
            let records = &self.inner.reads.change_requests;
            self.get_or_create_record(subject, &name).await?;
            loop {
                let current = match records.get(subject.namespace(), &name).await {
                    Ok(current) => current,
                    Err(ResourceError::NotFound { .. }) => return Ok(false),
                    Err(error) => return Err(error.to_string()),
                };
                if current.spec.observing_authority == self.inner.authority {
                    return Ok(true);
                }
                // Declared source ownership is authoritative immediately. The
                // legacy stale-record election below applies only without it.
                // Even a fresher foreign claim cannot override the declared owner.
                // Hosts may briefly disagree while source ownership replicates;
                // claims converge once their views agree on the declared owner.
                let mut spec = current.spec.clone();
                spec.observing_authority = self.inner.authority.clone();
                match records
                    .update(subject.namespace(), &InputMeta::from(&current.metadata), &current.metadata.resource_version, spec)
                    .await
                {
                    Ok(_) => return Ok(true),
                    Err(ResourceError::Conflict { .. }) => continue,
                    Err(error) => return Err(error.to_string()),
                }
            }
        }
        let name = subject.record_name();
        let records = &self.inner.reads.change_requests;
        // A former owner may retain its local copy. Status-less copies rank
        // last; observed copies rank by freshness, then authority, with local
        // preference only when both observation time and authority tie exactly.
        let record = flotilla_resources::pick_replica_read(
            records.get_all(subject.namespace(), &name).await.map_err(|error| error.to_string())?,
            |item| (&item.object, matches!(item.provenance, ResourceProvenance::Local)),
        );
        let Some(record) = record else {
            let created = self.get_or_create_record(subject, &name).await?;
            return Ok(created.spec.observing_authority == self.inner.authority);
        };
        if record.object.spec.observing_authority == self.inner.authority {
            return Ok(matches!(record.provenance, ResourceProvenance::Local));
        }
        let observed_at =
            record.object.status.as_ref().map_or(record.object.metadata.creation_timestamp, |status| status.state.observed_at);
        let takeover_after =
            chrono::Duration::from_std(self.inner.cadence.stale_after.saturating_mul(2)).map_err(|error| error.to_string())?;
        if self.now().signed_duration_since(observed_at) <= takeover_after {
            return Ok(false);
        }
        let mut spec = record.object.spec.clone();
        spec.observing_authority = self.inner.authority.clone();
        if let Ok(existing) = records.get(subject.namespace(), &name).await {
            merge_change_request_history(&mut spec.subject_of, &existing.spec.subject_of);
        }
        // A former owner can keep its local record while another host owns a
        // fresher replica. Reclaim through that local record when it exists.
        let result = match records.get(subject.namespace(), &name).await {
            Ok(existing) if existing.spec.observing_authority == self.inner.authority => Ok(existing),
            Ok(existing) => {
                records.update(subject.namespace(), &InputMeta::from(&existing.metadata), &existing.metadata.resource_version, spec).await
            }
            Err(ResourceError::NotFound { .. }) => {
                // A single conditional create claims a local copy, so an
                // interruption cannot strand a foreign shadow.
                records.create(subject.namespace(), &InputMeta::builder().name(name).build(), spec).await
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(_) => Ok(true),
            Err(ResourceError::Conflict { .. }) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn publish(&self, subject: &ChangeRequestKey, name: &str, status: ChangeRequestStatus, heartbeat: bool) -> Result<(), String> {
        if !self.owns_record(subject).await? {
            return Ok(());
        }
        let records = &self.inner.reads.change_requests;
        let current = records.get(subject.namespace(), name).await.map_err(|error| error.to_string())?;
        if current.spec.observing_authority != self.inner.authority {
            return Ok(());
        }
        let stale_after = chrono::Duration::from_std(self.inner.cadence.stale_after).map_err(|error| error.to_string())?;
        if !heartbeat
            && current.status.as_ref().is_some_and(|current| {
                observed_values_equal(current, &status) && self.now().signed_duration_since(oldest_value(current)) < stale_after
            })
        {
            return Ok(());
        }
        records
            .set_status(subject.namespace(), name, &current.metadata.resource_version, &status)
            .await
            .map_err(|error| error.to_string())?;
        // Sent whether or not a value changed: an unchanged one is confirmed without a write.
        let _ = self.inner.confirmations.send(name.to_owned());
        Ok(())
    }

    async fn get_or_create_record(
        &self,
        subject: &ChangeRequestKey,
        name: &str,
    ) -> Result<flotilla_resources::ResourceObject<ChangeRequest>, String> {
        let records = &self.inner.reads.change_requests;
        match records.get(subject.namespace(), name).await {
            Ok(current) => Ok(current),
            Err(ResourceError::NotFound { .. }) => {
                let source = stored_source(subject);
                // Without declared ownership, preserve the legacy local authority election.
                let authority = crate::forge_observation::source_owner(&self.inner.reads.ownership, subject.namespace(), &source)
                    .await?
                    .map_or_else(|| self.inner.authority.clone(), |owner| owner.to_string());
                let candidates = self.inner.reads.change_requests.listed(subject.namespace()).await.map_err(|error| error.to_string())?;
                let selected = select_change_requests(candidates.iter().map(|source| &source.object));
                let history = selected
                    .values()
                    .find(|record| spec_names(&record.spec, subject))
                    .map(|record| record.spec.subject_of.clone())
                    .unwrap_or_default();
                let (service, scope) = subject.stored_service_scope();
                let spec = ChangeRequestSpec::builder()
                    .subject_of(history)
                    .service(service)
                    .scope(scope)
                    .number(subject.number())
                    .observing_authority(authority)
                    .build();
                match records.create(subject.namespace(), &InputMeta::builder().name(name.to_string()).build(), spec).await {
                    Ok(created) => Ok(created),
                    Err(ResourceError::Conflict { .. }) => records.get(subject.namespace(), name).await.map_err(|error| error.to_string()),
                    Err(error) => Err(error.to_string()),
                }
            }
            Err(error) => Err(error.to_string()),
        }
    }
}

/// The stored `(service, scope)` source that declares the subject's owner.
/// The branch of each repository of an active convoy that produces no change request yet: the
/// branches whose change requests nothing else looks for.
/// The change requests convoy `convoy` names as its subjects, by address, with its name.
fn change_request_subjects(convoy: &ConvoyRead, forges: &[ForgeSpec]) -> Vec<(String, Address)> {
    let name = convoy.name();
    convoy_subject_rows(convoy, &ReferenceContext::default())
        .into_iter()
        .filter(|row| row.subject.kind == ConvoySubjectKind::ChangeRequest)
        // Debug, not warn: this re-runs on every convoy, project and Forge change, so an undeclared
        // host would repeat each pass.
        .filter_map(|row| match subject_address(&row.subject, forges) {
            Ok(address) => Some((name.to_owned(), address)),
            Err(error) => {
                tracing::debug!(convoy = %name, %error, "convoy change request subject has no address; not observed");
                None
            }
        })
        .collect()
}

/// How often `convoy`'s crews have submitted each change request against a promise.
fn submissions(convoy: &ConvoyRead, forges: &[ForgeSpec]) -> BTreeMap<Address, usize> {
    let mut submissions = BTreeMap::new();
    for submission in convoy.promises().filter(|promise| promise.kind == PromiseKind::Pr).flat_map(|promise| &promise.submissions) {
        if let Ok(address) = submission.subject_address(forges) {
            *submissions.entry(address).or_default() += 1;
        }
    }
    submissions
}

/// The earlier of two instants, where there is one.
fn earliest(one: Option<DateTime<Utc>>, other: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    one.into_iter().chain(other).min()
}

/// Takes `event` into the next pass: a convoy change lists the convoys again, and a checkout
/// change is kept only while an ended convoy holds checkouts to be released.
fn absorb(
    event: DemandEvent,
    demands: &ConvoyDemands,
    convoys_changed: &mut bool,
    election_due: &mut bool,
    changed: &mut BTreeSet<String>,
    checkout_changes: &mut Vec<RecordChange>,
) {
    match event {
        DemandEvent::Convoys => *convoys_changed = true,
        DemandEvent::Ownership => *election_due = true,
        DemandEvent::Convoy(name) => {
            changed.insert(name);
        }
        DemandEvent::Checkout(change) => {
            if !demands.holding.is_empty() {
                checkout_changes.push(change);
            }
        }
    }
}

/// The checkouts' changes as demand events: a lagged receiver may have missed any, so it reads as a
/// rescan. A closed channel follows no checkouts and ends.
fn checkout_events(
    changes: tokio::sync::broadcast::Receiver<RecordChange>,
) -> futures::stream::BoxStream<'static, Result<DemandEvent, ResourceError>> {
    futures::stream::unfold(changes, |mut changes| async move {
        let change = match changes.recv().await {
            Ok(change) => change,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => RecordChange::Rescanned,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
        };
        Some((Ok(DemandEvent::Checkout(change)), changes))
    })
    .boxed()
}

/// The convoys' changes as demand events: a launch's by its name, a rescan or a follower that
/// fell behind as every convoy's.
fn convoy_events(
    changes: tokio::sync::broadcast::Receiver<RecordChange>,
) -> futures::stream::BoxStream<'static, Result<DemandEvent, ResourceError>> {
    futures::stream::unfold(changes, |mut changes| async move {
        let event = match changes.recv().await {
            Ok(RecordChange::Changed { name, .. }) => DemandEvent::Convoy(name),
            Ok(RecordChange::Rescanned) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => DemandEvent::Convoys,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
        };
        Some((Ok(event), changes))
    })
    .boxed()
}

fn unproduced_branches(convoy: &ConvoyRead, forges: &[ForgeSpec]) -> Vec<(Address, String)> {
    let Some(branch) = convoy.launch.branch() else { return Vec::new() };
    let active_without_change_request = convoy.phase == ConvoyPhase::Active
        && !convoy
            .launch
            .subjects
            .iter()
            .any(|entry| entry.subject.kind == ConvoySubjectKind::ChangeRequest && entry.relationship == Relationship::Produces);
    if !active_without_change_request {
        return Vec::new();
    }
    convoy
        .launch
        .repositories()
        .iter()
        .filter_map(|repository| flotilla_resources::address::repository_address(&repository.url, forges).ok())
        .map(|repository| (repository, branch.to_owned()))
        .collect()
}

/// The branch scheduler: sleeps to the earliest due lookup, or until a branch is added, and looks
/// up each due branch in turn. A branch dropped meanwhile is not scheduled again.
async fn run_branch_probes(inner: Weak<ChangeRequestRefresherInner>, wake: Arc<Notify>) {
    loop {
        let next = {
            let Some(inner) = inner.upgrade() else { return };
            let schedule = inner.branch_schedule.lock().expect("branch schedule");
            schedule.values().map(|lookup| lookup.at).min()
        };
        match next {
            Some(at) if at > tokio::time::Instant::now() => {
                tokio::select! {
                    () = tokio::time::sleep_until(at) => {}
                    () = wake.notified() => continue,
                }
            }
            Some(_) => {}
            None => {
                wake.notified().await;
                continue;
            }
        }
        let Some(inner) = inner.upgrade() else { return };
        let Some(probe) = inner.branch_probe.get().cloned() else { return };
        let now = tokio::time::Instant::now();
        let due = inner
            .branch_schedule
            .lock()
            .expect("branch schedule")
            .iter()
            .filter(|(_, lookup)| lookup.at <= now)
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in due {
            let (repository, branch) = &key;
            // Put off before the lookup, so an event that arrives during it asks for another.
            if let Some(lookup) = inner.branch_schedule.lock().expect("branch schedule").get_mut(&key) {
                lookup.at = tokio::time::Instant::now() + BRANCH_PROBE_INTERVAL;
            }
            let found = probe.probe(repository, branch).await;
            match &found {
                Ok(()) => tracing::debug!(%repository, %branch, "convoy branch looked up"),
                Err(error) => tracing::warn!(%repository, %branch, %error, "convoy branch lookup failed"),
            }
            let mut schedule = inner.branch_schedule.lock().expect("branch schedule");
            // One due again already has been asked for meanwhile.
            let done = schedule.get_mut(&key).filter(|lookup| lookup.at > tokio::time::Instant::now());
            if let Some(lookup) = done {
                let failed_for = lookup.retry.take().filter(|retry| found.is_err() && *retry < BRANCH_PROBE_INTERVAL);
                if let Some(retry) = failed_for {
                    *lookup = BranchLookup { at: tokio::time::Instant::now() + retry, retry: Some(retry * 2) };
                }
            }
        }
    }
}

/// When the part of `status` read longest ago was read: a read after an event leaves the parts the
/// event is not about as they were.
fn oldest_value(status: &ChangeRequestStatus) -> DateTime<Utc> {
    let ChangeRequestStatus { state, checks, mergeable, review: ChangeRequestReviewObservation { actionable_at_head }, .. } = status;
    let known = [
        checks.value.map(|_| checks.observed_at),
        mergeable.value.map(|_| mergeable.observed_at),
        actionable_at_head.value.map(|_| actionable_at_head.observed_at),
    ];
    known.into_iter().flatten().fold(state.observed_at, DateTime::min)
}

fn stored_source(subject: &ChangeRequestKey) -> IssueSource {
    let (service, scope) = subject.stored_service_scope();
    IssueSource { service, scope }
}

fn same_repository(candidate: &ChangeRequestKey, subject: &ChangeRequestKey) -> bool {
    candidate.namespace() == subject.namespace() && candidate.repository() == subject.repository()
}

/// Whether a record's stored spelling names the subject's change request.
/// Records are written in `stored_service_scope`'s spelling (`github.com` or
/// a forge id), which needs no Forge directory to read back.
fn spec_names(spec: &ChangeRequestSpec, subject: &ChangeRequestKey) -> bool {
    stored_spelling_names(subject.address(), &spec.service, &spec.scope, spec.number, &[])
}

/// Whether two statuses differ in a value whose every change GitHub sends an event about.
fn announced_values_differ(held: &ChangeRequestStatus, read: &ChangeRequestStatus) -> bool {
    held.state.value != read.state.value
        || held.head_sha.value != read.head_sha.value
        || held.checks.value != read.checks.value
        || held.failing_checks != read.failing_checks
        || held.review_decision.value != read.review_decision.value
}

/// Whether two statuses carry the same observed values. Every stored field is
/// compared; only each `Observation`'s `observed_at` is left out, because it is
/// the time of the read, not part of what was read: it differs on every poll,
/// and freshness is judged from it separately (`stale_after` in `publish`).
/// Both sides are destructured without `..`, so a field added to the stored
/// status does not compile here until it is compared.
fn observed_values_equal(left: &ChangeRequestStatus, right: &ChangeRequestStatus) -> bool {
    let ChangeRequestStatus {
        title,
        author,
        review_decision,
        review_requested_from_owner,
        state,
        head_sha,
        checks,
        failing_checks,
        review: ChangeRequestReviewObservation { actionable_at_head },
        mergeable,
    } = left;
    let ChangeRequestStatus {
        title: right_title,
        author: right_author,
        review_decision: right_review_decision,
        review_requested_from_owner: right_review_requested_from_owner,
        state: right_state,
        head_sha: right_head_sha,
        checks: right_checks,
        failing_checks: right_failing_checks,
        review: ChangeRequestReviewObservation { actionable_at_head: right_actionable_at_head },
        mergeable: right_mergeable,
    } = right;
    title.value == right_title.value
        && author.value == right_author.value
        && review_decision.value == right_review_decision.value
        && review_requested_from_owner.value == right_review_requested_from_owner.value
        && state.value == right_state.value
        && head_sha.value == right_head_sha.value
        && checks.value == right_checks.value
        && failing_checks == right_failing_checks
        && actionable_at_head.value == right_actionable_at_head.value
        && mergeable.value == right_mergeable.value
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    use async_trait::async_trait;
    use flotilla_engine_convoys_testkit::{single_agent, EngineHome};
    use flotilla_resources::checkout_records::CheckoutsFound;
    use flotilla_resources::{
        convoy::engine::{Actor, EngineConvoyPath},
        promises::{PromiseKind, PromiseOperation, PromiseSource, Submission, SubmissionVerdict},
        ChangeRequestReviewObservation, ConvoySpec, Observation, ObservedMergeability, SubjectDiscoverySource,
    };

    use super::*;
    use crate::test_support::{own_host, ownership};

    const NS: &str = "ops";

    /// The engine at `home`, serving its kinds in [`NS`].
    fn home(name: &str) -> EngineHome {
        EngineHome::open_in(name, NS)
    }

    /// The change request observer at `home`, observing through `source`.
    fn observer(home: &EngineHome, source: Arc<dyn ChangeRequestObservationSource>) -> ChangeRequestRefresher {
        clocked_observer(home, source, ChangeRequestRefreshCadence::default())
    }

    fn clocked_observer(
        home: &EngineHome,
        source: Arc<dyn ChangeRequestObservationSource>,
        cadence: ChangeRequestRefreshCadence,
    ) -> ChangeRequestRefresher {
        let at = home.engine.home();
        let reads = ChangeRequestObserverReads {
            namespace: NS.into(),
            change_requests: home.listed(),
            convoys: Arc::clone(home.convoys.reads()),
            ownership: ownership(&home.engine),
            crews: Arc::default(),
        };
        ChangeRequestRefresher::new(reads, at.into(), source, cadence)
    }

    /// This home's change request records' names.
    async fn local_records(home: &EngineHome) -> Vec<String> {
        home.listed::<ChangeRequest>().local(NS).await.expect("records").into_iter().map(|record| record.metadata.name).collect()
    }

    fn convoy_spec() -> ConvoySpec {
        ConvoySpec::builder().workflow_ref("dev".into()).project_ref("flotilla".into()).role("coder".into()).build()
    }

    /// Change request `number` of `org/<repository>`, as a convoy links it.
    fn change_request(repository: &str, number: u64) -> flotilla_protocol::Subject {
        flotilla_protocol::Subject {
            kind: ConvoySubjectKind::ChangeRequest,
            source: IssueSource { service: "github.com".into(), scope: format!("org/{repository}") },
            id: number.to_string(),
        }
    }

    /// Links `subject` to launch `launch` as `source` found it.
    async fn link(home: &EngineHome, launch: &str, subject: &flotilla_protocol::Subject, source: SubjectDiscoverySource) {
        home.convoys.path().link(&home.convoy(launch).launch, subject, source).await.expect("link");
    }

    fn cr_name(service: &str, scope: &str, number: u64) -> String {
        flotilla_resources::address::record_name(
            &flotilla_resources::address::stored_change_request_address(service, scope, number, &[]).expect("address"),
        )
        .expect("record name")
    }
    use flotilla_change_request::observation::parse_gh_observation;

    // Behaviour: looking at one pull request, its owner judged and its forge read again, reads no
    // Host record and no convoy, however many there are.
    #[tokio::test(start_paused = true)]
    async fn a_change_request_looked_at_reads_no_host_and_lists_no_convoy() {
        use crate::sources::{tests::BoundBatchReads, ChangeRequestSourceReads, ProviderChangeRequestObservationSource};
        let home = home("node");
        own_host(&home.engine, NS, "node", true).await;
        let repository = flotilla_resources::RepositorySpec::remote("https://github.com/org/repo").expect("a repository");
        let meta = InputMeta::builder().name(repository.key().to_string()).build();
        home.keyed::<flotilla_resources::Repository>().create(NS, &meta, repository).await.expect("the repository");
        for number in 1..=3 {
            let spec = ConvoySpec { role: format!("coder-{number}"), ..convoy_spec() };
            let launch = flotilla_engine_convoys_testkit::convoy(&format!("work-{number}"), spec, single_agent("coder"));
            let launch = home.launch(launch).await;
            link(&home, &launch, &change_request("repo", number), SubjectDiscoverySource::Claim).await;
        }
        let batches = Arc::new(Mutex::new(Vec::new()));
        let source = Arc::new(ProviderChangeRequestObservationSource::new(
            ChangeRequestSourceReads {
                change_requests: home.listed(),
                repositories: home.listed(),
                crews: Arc::default(),
                credentials: home.listed(),
            },
            Arc::new(BoundBatchReads(Arc::clone(&batches))),
        ));
        let observer = observer(&home, source.clone());
        let subjects = [1, 2, 3].map(|number| {
            let address = flotilla_resources::address::stored_change_request_address("github.com", "org/repo", number, &[]);
            ChangeRequestKey::new(NS, address.expect("an address")).expect("a key")
        });
        let look = || async {
            assert!(observer.owns_record(&subjects[0]).await.expect("its owner is judged"));
            source.observe_group(&subjects, &subjects[0], None).await.expect("it is read");
        };
        look().await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        let ((), reads) = flotilla_store::load_metrics::measure(look()).await;
        assert_eq!(*batches.lock().await, [vec![1, 2, 3], vec![2, 3, 1]], "the forge is asked each time");
        let unread = ["Host", "HostObservation", "Convoy", "Vessel", "Project", "Forge"];
        assert!(unread.iter().all(|kind| !reads.contains_key(*kind)), "{reads:?}");
        assert!(reads.contains_key("ChangeRequest"), "its reads are counted: {reads:?}");
    }

    // Behaviour: a restarted observer takes the submissions its convoys already hold for answered.
    // A convoy that appears after that, as a peer's does, brings a submission that is not.
    #[tokio::test(start_paused = true)]
    async fn only_submissions_since_the_first_listing_ask_for_a_read() {
        let home = home("node");
        let refresher = observer(&home, open_source());
        let subject = test_subject(42);
        refresher.demand(uuid::Uuid::new_v4(), subject.clone(), None).await.expect("followed");
        tokio::time::sleep(Duration::from_secs(1)).await;
        let submitting = |name: &'static str| {
            let (home, reference) = (&home, subject.address().to_string());
            async move {
                let spec = ConvoySpec { role: name.into(), ..convoy_spec() };
                let launch = home.admit(name, spec, single_agent("coder")).await;
                let submit = PromiseOperation::Submit {
                    id: "pr".into(),
                    kind: PromiseKind::Pr,
                    source: PromiseSource::Crew,
                    submission: Submission {
                        reference,
                        metadata: BTreeMap::new(),
                        submitted_at: Some(flotilla_resources::clock::now()),
                        verdict: None,
                    },
                };
                let convoy = home.convoy(&launch).launch;
                home.convoys.path().promise(&convoy, "work", "coder", &submit, Actor::Crew).await.expect("submitted");
                launch
            }
        };
        let asked = || async { refresher.inner.active.lock().await[&subject].schedule.awaiting() };

        submitting("before").await;
        let mut demands = ConvoyDemands::default();
        refresher.reconcile_convoy_demands(NS, &mut demands).await.expect("reconcile");
        assert!(!asked().await, "already answered");

        let appeared = submitting("appeared").await;
        refresher.reconcile_changed_convoys(NS, &mut demands, &BTreeSet::from([appeared])).await.expect("reconcile");
        assert!(asked().await, "a submission this observer had not seen");
        stop_refreshes(&refresher).await;
    }

    // #3108 ruling 1: an abandoned convoy that something still holds is observed only for the
    // change request its Submitted pr promise names, until the promise resolves; the resolution
    // releases the demand. A landed convoy, which delivered with nothing open, demands nothing.
    #[tokio::test(start_paused = true)]
    async fn an_abandoned_convoys_submitted_pr_is_demanded_until_it_resolves() {
        let home = home("node");
        own_host(&home, NS, "node", true).await;
        let refresher = observer(&home, Arc::new(UnavailableSource));
        let path = home.convoys.path();
        let submission = |number: u64| Submission {
            reference: format!("cr/github.com/org/repo/{number}"),
            metadata: BTreeMap::new(),
            submitted_at: Some(flotilla_resources::clock::now()),
            verdict: None,
        };
        let mut launches = Vec::new();
        for (name, number) in [("abandoned", 42), ("landed", 43)] {
            let spec = ConvoySpec { role: name.into(), ..convoy_spec() };
            let launch = home.admit(name, spec, single_agent("coder")).await;
            let submit = PromiseOperation::Submit {
                id: "pr".into(),
                kind: PromiseKind::Pr,
                source: PromiseSource::Crew,
                submission: submission(number),
            };
            path.promise(&home.convoy(&launch).launch, "work", "coder", &submit, Actor::Crew).await.expect("submitted");
            launches.push(launch);
        }
        let [abandoned, landed] = <[String; 2]>::try_from(launches).expect("two launches");
        path.abandon(&home.convoy(&abandoned).launch, "abandoned").await.expect("abandon");
        flotilla_engine_convoys_testkit::land(&path, &home.convoy(&landed).launch).await;
        let mut demands = ConvoyDemands::default();
        refresher.reconcile_convoy_demands(NS, &mut demands).await.expect("reconcile");
        assert_eq!(demanded(&demands), [cr_name("github.com", "org/repo", 42)]);

        let merged = PromiseOperation::Verdict {
            id: "pr".into(),
            reference: "cr/github.com/org/repo/42".into(),
            submitted_at: None,
            verdict: SubmissionVerdict { accepted: true, who: "forge".into(), at: flotilla_resources::clock::now(), why: "merged".into() },
        };
        path.promise(&home.convoy(&abandoned).launch, "work", "coder", &merged, Actor::Observer).await.expect("merged");
        refresher.reconcile_changed_convoys(NS, &mut demands, &BTreeSet::from([abandoned])).await.expect("reconcile");
        assert!(demands.demanded().is_empty(), "the merge released the demand: {demands:?}");
        stop_refreshes(&refresher).await;
    }

    /// Checkout launches held for convoys, read by holder, with their changes.
    struct HeldCheckouts {
        launches: std::sync::Mutex<Vec<flotilla_resources::checkout_records::CheckoutLaunch>>,
        changes: tokio::sync::broadcast::Sender<RecordChange>,
        reads: AtomicUsize,
    }

    impl HeldCheckouts {
        fn new() -> Self {
            Self { launches: std::sync::Mutex::new(Vec::new()), changes: tokio::sync::broadcast::channel(16).0, reads: AtomicUsize::new(0) }
        }

        /// How many times launches were read by holder.
        fn reads(&self) -> usize {
            self.reads.load(std::sync::atomic::Ordering::SeqCst)
        }

        /// Launch `name` held for `convoy`, read as `reading`.
        fn set(&self, name: &str, convoy: &str, reading: flotilla_protocol::LifecycleReading) {
            let mut launches = self.launches.lock().expect("launches");
            launches.retain(|launch| launch.name != name);
            launches.push(flotilla_resources::checkout_records::CheckoutRecord {
                name: name.into(),
                home: "node".into(),
                spec: flotilla_resources::CheckoutSpec::Observed(flotilla_resources::ObservedCheckoutSpec {
                    r#ref: "work".into(),
                    path: "/work".into(),
                    repo_ref: flotilla_resources::RepositoryKey("repo".into()),
                    host_ref: "node-host".into(),
                    is_main: false,
                }),
                holder: Some(CheckoutHolder::Convoy(convoy.into())),
                requested_at: flotilla_resources::clock::now(),
                reading,
                degraded: None,
                waiting: None,
                integration: (),
            });
        }
    }

    impl flotilla_resources::checkout_records::CheckoutRecords for HeldCheckouts {
        fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode> {
            Vec::new()
        }
        fn get(&self, _: &str, _: Option<&str>) -> Result<Option<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            unreachable!("the observer reads checkouts by holder")
        }
        fn held(&self, _: &CheckoutHolder) -> Result<Vec<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            unreachable!("the observer reads launches without integration")
        }
        fn of_repository(
            &self,
            _: &flotilla_resources::RepositoryKey,
        ) -> Result<CheckoutsFound<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            unreachable!("the observer reads checkouts by holder")
        }
        fn live_of(
            &self,
            _: &flotilla_resources::RepositoryKey,
            _: Option<&str>,
        ) -> Result<CheckoutsFound<flotilla_resources::checkout_records::CheckoutLaunch>, String> {
            unreachable!("the observer reads checkouts by holder")
        }
        fn in_environment(
            &self,
            _: &str,
            _: Option<&str>,
        ) -> Result<CheckoutsFound<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            unreachable!("the observer reads checkouts by holder")
        }
        fn here(&self) -> Result<Vec<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            unreachable!("the observer reads checkouts by holder")
        }
        fn home(&self) -> &str {
            "node"
        }
        fn every(&self) -> Result<Vec<flotilla_resources::checkout_records::CheckoutRecord>, String> {
            unreachable!("the observer never lists every checkout")
        }
        fn launches(&self, which: Launches<'_>) -> Result<Vec<flotilla_resources::checkout_records::CheckoutLaunch>, String> {
            let Launches::Held(holder) = which else { unreachable!("the observer reads checkouts by holder") };
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.launches.lock().expect("launches").iter().filter(|launch| launch.holder.as_ref() == Some(holder)).cloned().collect())
        }
        fn request(
            &self,
            _: &str,
            _: &flotilla_resources::CheckoutSpec,
            _: Option<&CheckoutHolder>,
        ) -> Result<String, flotilla_resources::lifecycle_reads::RequestError> {
            unreachable!("the observer writes no checkouts")
        }
        fn inspected(&self, _: &str, _: flotilla_resources::checkout_records::Inspection) -> Result<bool, String> {
            unreachable!("the observer writes no checkouts")
        }
        fn inspection_failed(&self, _: &str) -> Result<(), String> {
            unreachable!("the observer writes no checkouts")
        }
        fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
            self.changes.subscribe()
        }
    }

    struct CheckoutReads(HeldCheckouts);

    impl LifecycleReads for CheckoutReads {
        fn home(&self) -> Result<&str, String> {
            Ok("node")
        }
        fn try_reading(
            &self,
            _: flotilla_resources::lifecycle_reads::ProvisioningKind,
            _: &str,
            _: Option<&str>,
        ) -> Result<Option<flotilla_protocol::LifecycleReading>, String> {
            Ok(None)
        }
        fn joins(&self) -> Result<&flotilla_resources::held_joins::HeldJoins, String> {
            Err("no joins".into())
        }

        fn deliveries(&self) -> Result<&flotilla_resources::launch_observations::DeliveryObservations, String> {
            Err("no crew runs here".into())
        }
        fn checkouts(&self) -> Result<&dyn flotilla_resources::checkout_records::CheckoutRecords, String> {
            Ok(&self.0)
        }
    }

    /// An observer of `ops` whose convoy `work` produces change request 42, its checkouts read
    /// from `checkouts`; and the launch, landed when `landed` says so.
    async fn producing_convoy_observer(checkouts: Arc<dyn LifecycleReads>, landed: bool) -> (ChangeRequestRefresher, EngineHome, String) {
        let home = home("node");
        own_host(&home, NS, "node", true).await;
        let refresher = observer(&home, Arc::new(UnavailableSource));
        refresher.install_lifecycle_reads(checkouts).expect("install the checkouts");
        let launch = home.admit("work", convoy_spec(), single_agent("coder")).await;
        link(&home, &launch, &change_request("repo", 42), SubjectDiscoverySource::Claim).await;
        if landed {
            land(&home, &launch).await;
        }
        (refresher, home, launch)
    }

    /// Launch `launch` lands.
    async fn land(home: &EngineHome, launch: &str) {
        let path: EngineConvoyPath = home.convoys.path();
        flotilla_engine_convoys_testkit::land(&path, &home.convoy(launch).launch).await;
    }

    async fn stop_refreshes(refresher: &ChangeRequestRefresher) {
        for (_, refresh) in refresher.inner.active.lock().await.drain() {
            refresh.task.abort();
        }
    }

    fn demanded(demands: &ConvoyDemands) -> Vec<String> {
        demands.demanded().into_iter().map(ChangeRequestKey::record_name).collect()
    }

    // A landed convoy still holds a checkout to be released, and that release is judged against
    // the change request it produced: it stays demanded until the checkout ends. The convoy's
    // checkouts are read by holder once, then again only as one of them changes.
    #[tokio::test(start_paused = true)]
    async fn a_landed_convoys_change_request_stays_demanded_until_its_checkouts_are_released() {
        use flotilla_protocol::LifecycleReading;
        let reads = Arc::new(CheckoutReads(HeldCheckouts::new()));
        let (refresher, home, launch) = producing_convoy_observer(Arc::clone(&reads) as Arc<dyn LifecycleReads>, false).await;
        reads.0.set("co#1", &launch, LifecycleReading::Ready { identity: "/work".into() });
        let mut demands = ConvoyDemands::default();
        refresher.reconcile_convoy_demands(NS, &mut demands).await.expect("reconcile");
        let wanted = [cr_name("github.com", "org/repo", 42)];
        assert_eq!(demanded(&demands), wanted);
        assert_eq!(reads.0.reads(), 0, "a live convoy wants its change request whatever it holds");

        land(&home, &launch).await;
        refresher.reconcile_convoy_demands(NS, &mut demands).await.expect("reconcile");
        refresher.reconcile_convoy_demands(NS, &mut demands).await.expect("reconcile");
        assert_eq!(demanded(&demands), wanted, "the convoy's checkout is still to be released");
        assert_eq!(refresher.active_demands().await, 1);
        assert_eq!(reads.0.reads(), 1, "its checkouts are read once");

        // Another checkout's change reads nothing; this one's, still live, keeps it.
        let changed = |name: &str| [RecordChange::Changed { name: name.into(), home: "node".into() }];
        assert!(refresher.recheck_holding(&mut demands, &changed("other#1")).await.is_empty());
        assert_eq!(reads.0.reads(), 1);
        assert!(refresher.recheck_holding(&mut demands, &changed("co#1")).await.is_empty());
        assert_eq!(reads.0.reads(), 2);

        reads.0.set("co#1", &launch, LifecycleReading::Released);
        assert_eq!(
            refresher.recheck_holding(&mut demands, &changed("co#1")).await,
            std::slice::from_ref(&launch),
            "its last checkout was released"
        );
        refresher.reconcile_convoy_demands(NS, &mut demands).await.expect("reconcile");
        assert!(demanded(&demands).is_empty(), "the release ended the demand: {demands:?}");
        assert_eq!(refresher.active_demands().await, 0);
        refresher.reconcile_convoy_demands(NS, &mut demands).await.expect("reconcile");
        assert_eq!(reads.0.reads(), 3, "a convoy that holds nothing more is not read again");
        stop_refreshes(&refresher).await;
    }

    // Checkouts that cannot be read are not checkouts released: a landed convoy's change request
    // stays demanded while its checkouts do not read.
    #[tokio::test(start_paused = true)]
    async fn a_landed_convoys_change_request_stays_demanded_while_its_checkouts_do_not_read() {
        let reads: Arc<dyn LifecycleReads> = Arc::new(flotilla_resources::lifecycle_reads::LateLifecycleReads::default());
        let (refresher, _home, _) = producing_convoy_observer(reads, true).await;
        let mut demands = ConvoyDemands::default();
        refresher.reconcile_convoy_demands(NS, &mut demands).await.expect("reconcile");
        assert_eq!(demanded(&demands), [cr_name("github.com", "org/repo", 42)]);
        stop_refreshes(&refresher).await;
    }

    // An observer that starts after the convoy ended, its checkout not yet released (a daemon
    // restart), demands the change request again: the hold is read from the checkouts, not
    // remembered.
    #[tokio::test(start_paused = true)]
    async fn after_a_restart_an_ended_convoys_unreleased_checkout_still_holds_its_change_request() {
        use flotilla_protocol::LifecycleReading;
        let reads = Arc::new(CheckoutReads(HeldCheckouts::new()));
        let (refresher, _home, launch) = producing_convoy_observer(Arc::clone(&reads) as Arc<dyn LifecycleReads>, true).await;
        reads.0.set("co#1", &launch, LifecycleReading::Ready { identity: "/work".into() });
        let mut demands = ConvoyDemands::default();
        refresher.reconcile_convoy_demands(NS, &mut demands).await.expect("reconcile");
        let demanded = demanded(&demands);
        stop_refreshes(&refresher).await;
        assert_eq!(demanded, [cr_name("github.com", "org/repo", 42)], "the unreleased checkout holds its change request");
    }

    struct UnavailableSource;

    struct RecordingProbe(std::sync::Mutex<Vec<(String, String)>>);

    #[async_trait::async_trait]
    impl BranchProbe for RecordingProbe {
        async fn probe(&self, repository: &Address, branch: &str) -> Result<(), String> {
            self.0.lock().expect("probes").push((repository.to_string(), branch.to_owned()));
            Ok(())
        }
    }

    // The forge observer's branch probe (#3108): an active convoy that produces no change request
    // has its branch looked up at once and again at each probe interval. A convoy that is not
    // active is not probed, and once the convoy produces a change request its probe stops.
    #[tokio::test(start_paused = true)]
    async fn an_active_convoy_without_a_change_request_has_its_branch_probed() {
        use flotilla_resources::ConvoyRepositorySpec;
        let home = home("node");
        let refresher = observer(&home, Arc::new(UnavailableSource));
        let probe = Arc::new(RecordingProbe(Default::default()));
        refresher.install_branch_probe(probe.clone()).expect("probe");
        let probes = || probe.0.lock().expect("probes").clone();
        let settle = || async {
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
        };
        let mut launches = BTreeMap::new();
        for name in ["active", "abandoned"] {
            let repository = ConvoyRepositorySpec {
                url: format!("https://github.com/org/{name}"),
                repo_ref: flotilla_protocol::RepositoryKey(name.into()),
                source_ref: "main".into(),
                target_ref: "main".into(),
                workspace_slug: name.into(),
                subpaths: Vec::new(),
            };
            let spec = ConvoySpec::builder()
                .workflow_ref("dev".into())
                .project_ref("flotilla".into())
                .role(name.into())
                .r#ref("feature/work".into())
                .repositories(vec![repository])
                .build();
            launches.insert(name, home.admit(name, spec, single_agent("coder")).await);
        }
        // An admitted launch's work is ready, so it reads Active; the other has ended.
        home.convoys.path().abandon(&home.convoy(&launches["abandoned"]).launch, "abandoned").await.expect("abandon");
        assert_eq!(home.convoy(&launches["active"]).phase, ConvoyPhase::Active);
        assert_eq!(home.convoy(&launches["abandoned"]).phase, ConvoyPhase::Abandoned);

        refresher.reconcile_convoy_demands(NS, &mut ConvoyDemands::default()).await.expect("reconcile");
        settle().await;
        let looked_up = |count: usize| vec![("forge:github/repo:org%2Factive".to_owned(), "feature/work".to_owned()); count];
        assert_eq!(probes(), looked_up(1), "only the active convoy's branch, at once");
        tokio::time::advance(BRANCH_PROBE_INTERVAL).await;
        settle().await;
        assert_eq!(probes(), looked_up(2), "and again at the probe interval");

        link(&home, &launches["active"], &change_request("active", 7), SubjectDiscoverySource::Branch).await;
        refresher.reconcile_convoy_demands(NS, &mut ConvoyDemands::default()).await.expect("reconcile");
        tokio::time::advance(BRANCH_PROBE_INTERVAL * 2).await;
        settle().await;
        assert_eq!(probes(), looked_up(2), "a convoy that produces a change request is not probed");
        for (_, refresh) in refresher.inner.active.lock().await.drain() {
            refresh.task.abort();
        }
    }

    #[async_trait]
    impl ChangeRequestObservationSource for UnavailableSource {
        async fn observe(&self, _subject: &ChangeRequestKey) -> Result<ChangeRequestStatus, ObservationError> {
            Err("unavailable".into())
        }
    }

    // Later failures replace prior diagnostics and success clears every kind,
    // including NotFound, so collection cannot reuse superseded absence evidence.
    #[tokio::test(start_paused = true)]
    async fn a_read_that_recovers_clears_observation_errors() {
        struct RecoveringSource(Mutex<Result<ChangeRequestStatus, ObservationError>>);
        #[async_trait]
        impl ChangeRequestObservationSource for RecoveringSource {
            async fn observe(&self, _: &ChangeRequestKey) -> Result<ChangeRequestStatus, ObservationError> {
                self.0.lock().await.clone()
            }
        }
        for error in [
            ObservationError::NotFound("missing".into()),
            ObservationError::Failed("temporary failure".into()),
            ObservationError::RateLimited {
                budget: "GraphQL".into(),
                retry_at: Some("2026-10-03T12:00:00Z".parse().expect("deadline")),
                detail: "rate limited".into(),
            },
        ] {
            let source = Arc::new(RecoveringSource(Mutex::new(Err(error.clone()))));
            let home = home("node");
            let refresher = observer(&home, source.clone());
            let subject = ChangeRequestKey::new(
                NS,
                flotilla_resources::address::stored_change_request_address("github.com", "org/repo", 42, &[]).expect("address"),
            )
            .expect("key");
            refresher.demand(uuid::Uuid::new_v4(), subject.clone(), None).await.expect("followed");
            let retried = ChangeRequestRefreshCadence::default().checks_pending;
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert_eq!(refresher.observation_error(&subject).await, Some(error.clone()));
            let replacement = ObservationError::Failed("new read failed".into());
            *source.0.lock().await = Err(replacement.clone());
            tokio::time::sleep(retried).await;
            assert_eq!(refresher.observation_error(&subject).await, Some(replacement));
            *source.0.lock().await = Ok(parse_gh_observation(
                r#"{"state":"OPEN","headRefOid":"head","statusCheckRollup":[],"reviewDecision":"APPROVED","mergeable":"MERGEABLE"}"#,
                flotilla_resources::clock::now(),
            )
            .expect("healthy observation"));
            tokio::time::sleep(retried).await;
            assert!(refresher.observation_error(&subject).await.is_none());
            stop_refreshes(&refresher).await;
        }
    }

    // Deadline conversion is small arithmetic glue. These cases cover zero,
    // ordinary cadence, duration overflow, timestamp overflow, and the limit.
    #[test]
    fn cadence_deadline_saturates_at_chrono_limits() {
        let at: DateTime<Utc> = "2026-10-17T00:00:00Z".parse().unwrap();
        assert_eq!(cadence_deadline(at, Duration::ZERO), at);
        assert_eq!(cadence_deadline(at, Duration::from_secs(60)), at + chrono::Duration::seconds(60));
        assert_eq!(cadence_deadline(at, Duration::MAX), DateTime::<Utc>::MAX_UTC);
        assert_eq!(cadence_deadline(DateTime::<Utc>::MAX_UTC, Duration::from_secs(1)), DateTime::<Utc>::MAX_UTC);
        assert_eq!(cadence_deadline(DateTime::<Utc>::MAX_UTC, Duration::ZERO), DateTime::<Utc>::MAX_UTC);
    }

    struct CountingSource(Arc<AtomicUsize>);

    #[async_trait]
    impl ChangeRequestObservationSource for CountingSource {
        async fn observe(&self, _subject: &ChangeRequestKey) -> Result<ChangeRequestStatus, ObservationError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            let observed_at = flotilla_resources::clock::now();
            Ok(ChangeRequestStatus {
                failing_checks: Vec::new(),
                title: Default::default(),
                author: Default::default(),
                review_decision: Default::default(),
                review_requested_from_owner: Default::default(),
                state: Observation::known(ObservedChangeRequestState::Open, observed_at),
                head_sha: Observation::known("abc".to_string(), observed_at),
                checks: Observation::known(ObservedChecks::Pass, observed_at),
                review: ChangeRequestReviewObservation { actionable_at_head: Observation::known(false, observed_at) },
                mergeable: Observation::known(ObservedMergeability::Mergeable, observed_at),
            })
        }
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_first_demands_share_one_refresh_and_write_no_placeholder() {
        let home = home("authority");
        let refresher = observer(&home, Arc::new(UnavailableSource));
        let subject = ChangeRequestKey::new(
            NS,
            flotilla_resources::address::stored_change_request_address("github.com", "flotilla-org/flotilla", 1366, &[]).expect("address"),
        )
        .expect("key");
        let (first, second) = tokio::join!(
            refresher.demand(uuid::Uuid::new_v4(), subject.clone(), None),
            refresher.demand(uuid::Uuid::new_v4(), subject, None),
        );
        first.expect("first demand");
        second.expect("concurrent demand");
        assert!(local_records(&home).await.is_empty(), "the observer writes no placeholder");
        assert_eq!(refresher.inner.active.lock().await.len(), 1);
        assert_eq!(refresher.active_demands().await, 2);
    }

    // Forge boundary: inject observations instead of invoking a live forge API.
    struct MutableSource(Mutex<ChangeRequestStatus>, AtomicUsize);
    #[async_trait]
    impl ChangeRequestObservationSource for MutableSource {
        async fn observe(&self, _: &ChangeRequestKey) -> Result<ChangeRequestStatus, ObservationError> {
            let status = self.0.lock().await.clone();
            self.1.fetch_add(1, Ordering::SeqCst);
            Ok(status)
        }
    }

    fn test_subject(number: u64) -> ChangeRequestKey {
        ChangeRequestKey::new(
            NS,
            flotilla_resources::address::stored_change_request_address("github.com", "org/repo", number, &[]).expect("address"),
        )
        .expect("subject")
    }
    fn open_source() -> Arc<MutableSource> {
        let open = r#"{"state":"OPEN","headRefOid":"head","statusCheckRollup":[],"mergeable":"MERGEABLE"}"#;
        let status = parse_gh_observation(open, flotilla_resources::clock::now()).expect("open");
        Arc::new(MutableSource(Mutex::new(status), AtomicUsize::new(0)))
    }

    // Behaviour: one election answers for every change request of its source, so the Host
    // records read do not grow with the change requests watched.
    #[tokio::test(start_paused = true)]
    async fn the_hosts_read_do_not_grow_with_the_change_requests_watched() {
        let home = home("node");
        own_host(&home, NS, "node", true).await;
        let observer = observer(&home, open_source());
        let mut hosts_read = Vec::new();
        for watched in [1, 20] {
            // The next election is made anew.
            let hosts = home.keyed::<flotilla_resources::Host>();
            let host = hosts.get(NS, "node").await.expect("the Host");
            let spec = flotilla_resources::HostSpec { max_vessels: Some(watched), ..host.spec };
            hosts.update(NS, &InputMeta::from(&host.metadata), &host.metadata.resource_version, spec).await.expect("a Host write");
            // What each read of a followed change request asks of the records.
            let (owned, reads) = flotilla_store::load_metrics::measure(async {
                for number in 1..=u64::from(watched) {
                    let subject = test_subject(number);
                    let status = observer.inner.source.observe(&subject).await.map_err(|error| error.to_string())?;
                    observer.publish(&subject, &subject.record_name(), status, false).await?;
                }
                Ok::<_, String>(())
            })
            .await;
            owned.expect("each is read and recorded");
            hosts_read.push(["Host", "HostObservation"].map(|kind| reads.get(kind).copied().unwrap_or_default()));
        }
        assert_eq!(local_records(&home).await.len(), 20);
        assert!(hosts_read[0].iter().all(|reads| reads.keyed > 0 && reads.whole_kind == 0 && reads.decoded == 0), "{hosts_read:?}");
        assert_eq!(hosts_read[0], hosts_read[1]);
    }

    // Behaviour: a source's records move to another home once the elected one is silent, and
    // back once it is heard from again. Neither writes anything, and the election is held meanwhile.
    #[tokio::test(start_paused = true)]
    async fn records_move_to_another_home_when_the_elected_one_stops_and_back_when_it_returns() {
        let (elected, other) = (home("elected"), home("other"));
        own_host(&elected, NS, "elected", true).await;
        flotilla_provisioning_testkit::replicate_home(&elected.engine.service, "elected", &other.engine.service);
        own_host(&other, NS, "other", true).await;
        let _hearing = other.engine.ports.hosts.follow().expect("the Hosts followed");
        let source = open_source();
        let every_second = ChangeRequestRefreshCadence { state: Duration::from_secs(1), ..Default::default() };
        let observer = clocked_observer(&other, source.clone(), every_second);
        let subject = test_subject(7);
        observer.demand(uuid::Uuid::new_v4(), subject.clone(), None).await.expect("followed");
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!((source.1.load(Ordering::SeqCst), local_records(&other).await.len()), (0, 0));

        tokio::time::sleep(Duration::from_secs(179)).await;
        assert_eq!(source.1.load(Ordering::SeqCst), 0, "still left to it");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(source.1.load(Ordering::SeqCst) > 0, "taken over");
        assert_eq!(local_records(&other).await, vec![subject.record_name()]);

        let mut told = flotilla_resources::host_records::HostRecords::changes(other.engine.ports.hosts.as_ref());
        flotilla_provisioning_testkit::replicate_home_tail(&elected.engine.service, "elected", &other.engine.service);
        told.recv().await.expect("the Hosts of the home heard from again");
        let taken = source.1.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!((source.1.load(Ordering::SeqCst), local_records(&other).await.len()), (taken, 0), "given back");
        stop_refreshes(&observer).await;
    }

    // #3710: an already merged demanded record never reaches the forge, even
    // after ten minutes, when it is submitted or when it is followed anew.
    #[tokio::test(start_paused = true)]
    async fn demanded_merged_subject_not_polled() {
        let home = home("node");
        let source = Arc::new(MutableSource(
            Mutex::new(
                parse_gh_observation(
                    r#"{"state":"MERGED","headRefOid":"head","statusCheckRollup":[],"mergeable":"MERGEABLE"}"#,
                    flotilla_resources::clock::now(),
                )
                .expect("merged"),
            ),
            AtomicUsize::new(0),
        ));
        let refresher = observer(&home, source.clone());
        let subject = test_subject(42);
        refresher.demand(uuid::Uuid::new_v4(), subject.clone(), None).await.expect("demand");
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(source.1.load(Ordering::SeqCst), 1);
        stop_refreshes(&refresher).await;
        let demand = uuid::Uuid::new_v4();
        refresher.demand(demand, subject.clone(), None).await.expect("demand");
        tokio::time::sleep(Duration::from_secs(12 * 60)).await;
        refresher.submitted(NS, BTreeSet::from([subject.address().clone()])).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(source.1.load(Ordering::SeqCst), 1);
        refresher.release(demand).await;
    }

    // Wait for observable progress, with a deadline shorter than any refresh cadence.
    async fn wait_for_calls(calls: &AtomicUsize, count: usize) {
        tokio::time::timeout(Duration::from_secs(1), async {
            while calls.load(Ordering::SeqCst) < count {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("observer call before deadline");
        // Let the completed observation publish and arm its next timer.
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    async fn wait_for_observation(source: &MutableSource, count: usize) {
        tokio::time::timeout(Duration::from_secs(1), async {
            while source.1.load(Ordering::SeqCst) < count {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("observation before deadline");
    }

    #[tokio::test(start_paused = true)]
    async fn last_released_demand_garbage_collects_observed_record() {
        let home = home("authority");
        let refresher = observer(&home, Arc::new(UnavailableSource));
        let subject = ChangeRequestKey::new(
            NS,
            flotilla_resources::address::stored_change_request_address("github.com", "flotilla-org/flotilla", 1366, &[]).expect("address"),
        )
        .expect("key");
        refresher.get_or_create_record(&subject, &subject.record_name()).await.expect("observed record");
        let first = uuid::Uuid::new_v4();
        let last = uuid::Uuid::new_v4();
        refresher.demand(first, subject.clone(), None).await.expect("first demand");
        refresher.demand(last, subject.clone(), None).await.expect("last demand");
        assert_eq!(local_records(&home).await.len(), 1);

        refresher.release(first).await;
        assert_eq!(local_records(&home).await.len(), 1);

        refresher.release(last).await;
        assert!(local_records(&home).await.is_empty());
    }

    // The polls all fall within the staleness bound: past it, a poll writes to keep the record
    // fresh, as the observer's clock moves with the paused time.
    #[tokio::test(start_paused = true)]
    async fn identical_polls_do_not_write_status() {
        let home = home("authority");
        let calls = Arc::new(AtomicUsize::new(0));
        let refresher = clocked_observer(
            &home,
            Arc::new(CountingSource(Arc::clone(&calls))),
            ChangeRequestRefreshCadence { stale_after: Duration::from_secs(3600), ..ChangeRequestRefreshCadence::default() },
        );
        let subject = ChangeRequestKey::new(
            NS,
            flotilla_resources::address::stored_change_request_address("github.com", "flotilla-org/flotilla", 1366, &[]).expect("address"),
        )
        .expect("key");
        refresher.demand(uuid::Uuid::new_v4(), subject.clone(), None).await.expect("demand");
        wait_for_calls(&calls, 1).await;
        let records = home.keyed::<ChangeRequest>();
        let first = records.get(NS, &subject.record_name()).await.expect("first observation");

        const IDENTICAL_POLLS: usize = 4;
        for poll in 0..IDENTICAL_POLLS {
            tokio::time::advance(Duration::from_secs(90)).await;
            wait_for_calls(&calls, poll + 2).await;
        }

        let after = records.get(NS, &subject.record_name()).await.expect("observation after identical polls");
        assert_eq!(calls.load(Ordering::SeqCst), IDENTICAL_POLLS + 1);
        assert_eq!(after.metadata.resource_version, first.metadata.resource_version, "identical observed values must produce no writes");
        assert_eq!(after.status, first.status, "poll timestamps are not persisted unless an observed value changes");
    }

    // An approval at the same head changes only the review decision; the poll
    // that reads it writes the record then, not once the record goes stale.
    #[tokio::test(start_paused = true)]
    async fn an_approval_at_the_same_head_is_written_on_the_poll_that_reads_it() {
        let home = home("authority");
        let observed_at = flotilla_resources::clock::now();
        let awaiting_review = ChangeRequestStatus {
            failing_checks: Vec::new(),
            title: Observation::known("Fix the thing".to_string(), observed_at),
            author: Observation::known("someone".to_string(), observed_at),
            review_decision: Observation::known(flotilla_resources::ObservedReviewDecision::Required, observed_at),
            review_requested_from_owner: Observation::known(false, observed_at),
            state: Observation::known(ObservedChangeRequestState::Open, observed_at),
            head_sha: Observation::known("head".to_string(), observed_at),
            checks: Observation::known(ObservedChecks::Pass, observed_at),
            review: ChangeRequestReviewObservation { actionable_at_head: Observation::known(false, observed_at) },
            mergeable: Observation::known(ObservedMergeability::Mergeable, observed_at),
        };
        let source = Arc::new(MutableSource(Mutex::new(awaiting_review.clone()), AtomicUsize::new(0)));
        let refresher = observer(&home, Arc::clone(&source) as Arc<dyn ChangeRequestObservationSource>);
        let subject = test_subject(4242);
        refresher.demand(uuid::Uuid::new_v4(), subject.clone(), None).await.expect("demand");
        wait_for_observation(&source, 1).await;
        let records = home.keyed::<ChangeRequest>();
        let first = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let Ok(record) = records.get(NS, &subject.record_name()).await {
                    if record.status.is_some() {
                        return record;
                    }
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("first observation written before deadline");

        let approved_at = observed_at + chrono::Duration::seconds(90);
        *source.0.lock().await = ChangeRequestStatus {
            review_decision: Observation::known(flotilla_resources::ObservedReviewDecision::Approved, approved_at),
            ..awaiting_review
        };
        tokio::time::advance(Duration::from_secs(90)).await;
        wait_for_observation(&source, 2).await;

        let approved = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let record = records.get(NS, &subject.record_name()).await.expect("record");
                if record.metadata.resource_version != first.metadata.resource_version {
                    return record;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("the approving poll writes the record");
        assert_eq!(source.1.load(Ordering::SeqCst), 2, "written by the second poll, not a later one");
        assert_eq!(
            approved.status.expect("status").review_decision.value,
            Some(flotilla_resources::ObservedReviewDecision::Approved),
            "the stored record carries the approval"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn freshness_demand_heartbeats_identical_observations() {
        let home = home("authority");
        let calls = Arc::new(AtomicUsize::new(0));
        let refresher = observer(&home, Arc::new(CountingSource(Arc::clone(&calls))));
        let subject = ChangeRequestKey::new(
            NS,
            flotilla_resources::address::stored_change_request_address("github.com", "flotilla-org/flotilla", 1699, &[]).expect("address"),
        )
        .expect("key");
        refresher.demand(uuid::Uuid::new_v4(), subject.clone(), Some(flotilla_resources::clock::now())).await.expect("freshness demand");
        wait_for_calls(&calls, 1).await;
        let records = home.keyed::<ChangeRequest>();
        let first = records.get(NS, &subject.record_name()).await.expect("first observation");

        tokio::time::advance(Duration::from_secs(10)).await;
        wait_for_calls(&calls, 2).await;
        let heartbeat = records.get(NS, &subject.record_name()).await.expect("heartbeat observation");

        // An identical observation writes nothing; the observer's read confirms the values it holds.
        assert!(heartbeat.status.expect("heartbeat status").state.observed_at > first.status.expect("first status").state.observed_at);
    }

    #[tokio::test(start_paused = true)]
    async fn late_freshness_demand_preempts_existing_state_cadence_sleep() {
        let home = home("authority");
        let calls = Arc::new(AtomicUsize::new(0));
        let refresher = clocked_observer(
            &home,
            Arc::new(CountingSource(Arc::clone(&calls))),
            ChangeRequestRefreshCadence {
                state: Duration::from_secs(90),
                checks_pending: Duration::from_secs(15),
                freshness_demanded: Duration::from_secs(10),
                stale_after: Duration::from_secs(180),
            },
        );
        let subject = ChangeRequestKey::new(
            NS,
            flotilla_resources::address::stored_change_request_address("github.com", "flotilla-org/flotilla", 1366, &[]).expect("address"),
        )
        .expect("key");
        refresher.demand(uuid::Uuid::new_v4(), subject.clone(), None).await.expect("initial demand");
        wait_for_calls(&calls, 1).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // #3412: grace follows the observer's scheduled refresh plus its own
        // cadence; a new demand must replace the slow schedule with the fast one.
        let now = flotilla_resources::clock::now();
        let deadline = refresher.refresh_grace_deadline(&subject, None, now).await;
        assert!(deadline >= now + chrono::Duration::seconds(179));
        assert!(deadline <= now + chrono::Duration::seconds(181));

        tokio::time::advance(Duration::from_secs(5)).await;
        refresher
            .demand(uuid::Uuid::new_v4(), subject.clone(), Some(flotilla_resources::clock::now()))
            .await
            .expect("late freshness demand");
        wait_for_calls(&calls, 2).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "freshness demand must preempt the remaining 85-second sleep");
        let now = flotilla_resources::clock::now();
        let deadline = refresher.refresh_grace_deadline(&subject, Some(now), now).await;
        assert!(deadline >= now + chrono::Duration::seconds(19));
        assert!(deadline <= now + chrono::Duration::seconds(21));
    }

    #[derive(Debug, Default)]
    struct RecordedFailures(std::sync::Mutex<Vec<(String, String)>>);

    #[async_trait]
    impl flotilla_resources::engine_records::ObservationFailures for RecordedFailures {
        async fn failing(&self, kind: &str, name: &str) -> Result<(), String> {
            self.0.lock().expect("failures").push((kind.to_owned(), name.to_owned()));
            Ok(())
        }
    }

    // Behaviour (observation ruling): under the engine, a host that does not observe
    // a change request writes nothing for it: no local copy and no convoy history, however a
    // local convoy links it.
    #[tokio::test(start_paused = true)]
    async fn under_the_engine_only_the_observer_writes() {
        use flotilla_resources::DeclaredSubject;
        let local = home("local");
        let remote = home("remote");
        let subject = ChangeRequestKey::new(
            NS,
            flotilla_resources::address::stored_change_request_address("github.com", "org/repo", 42, &[]).expect("address"),
        )
        .expect("key");
        let remote_records = remote.keyed::<ChangeRequest>();
        let spec = ChangeRequestSpec::builder()
            .service(subject.stored_service_scope().0)
            .scope(subject.stored_service_scope().1)
            .number(subject.number())
            .observing_authority("remote".into())
            .build();
        let record =
            remote_records.create(NS, &InputMeta::builder().name(subject.record_name()).build(), spec).await.expect("remote record");
        let observed = parse_gh_observation(r#"{"state":"OPEN"}"#, flotilla_resources::clock::now()).expect("observation");
        remote_records.set_status(NS, &subject.record_name(), &record.metadata.resource_version, &observed).await.expect("observation");
        remote.replicate_to(&local);
        let produces = DeclaredSubject {
            subject: change_request("repo", 42),
            relationship: Relationship::Produces,
            issue: None,
            change_request: None,
        };
        let convoy = ConvoySpec::builder()
            .workflow_ref("dev".into())
            .project_ref("flotilla".into())
            .role("coder".into())
            .subjects(vec![produces])
            .build();
        local.admit("producer", convoy, single_agent("coder")).await;
        let refresher = observer(&local, Arc::new(UnavailableSource));
        refresher.engine().install(Arc::new(RecordedFailures::default())).expect("engine");
        let demand = uuid::Uuid::new_v4();
        refresher.demand(demand, subject.clone(), None).await.expect("demand");

        // A change request no home holds yet, whose source a Project at `remote` declares: the
        // demand leaves its record to `remote`.
        let binding = flotilla_resources::IssueSourceBindingSpec::builder()
            .source(IssueSource { service: "https://github.com".into(), scope: "org/repo".into() })
            .build();
        let project = flotilla_resources::ProjectSpec::builder().display_name("ops".into()).issue_source_bindings(vec![binding]).build();
        remote
            .keyed::<flotilla_resources::Project>()
            .create(NS, &InputMeta::builder().name("ops".into()).build(), project)
            .await
            .expect("remote project");
        // Only a host that has sent a heartbeat is a candidate observer (Q3): `remote` has.
        own_host(&remote, NS, "remote", true).await;
        remote.replicate_to(&local);
        let unheld = ChangeRequestKey::new(
            NS,
            flotilla_resources::address::stored_change_request_address("github.com", "org/repo", 43, &[]).expect("address"),
        )
        .expect("key");
        let unheld_demand = uuid::Uuid::new_v4();
        refresher.demand(unheld_demand, unheld, None).await.expect("demand");
        tokio::task::yield_now().await;
        assert!(local_records(&local).await.is_empty());
        refresher.release(demand).await;
        refresher.release(unheld_demand).await;
    }

    // Behaviour: the sweep deletes this home's records nothing demands, and keeps a demanded one.
    #[tokio::test(start_paused = true)]
    async fn the_sweep_keeps_demanded_records_and_deletes_the_rest() {
        let home = home("authority");
        let refresher = observer(&home, Arc::new(UnavailableSource));
        refresher.engine().install(Arc::new(RecordedFailures::default())).expect("engine");
        let records = home.keyed::<ChangeRequest>();
        let key = |number| {
            ChangeRequestKey::new(
                NS,
                flotilla_resources::address::stored_change_request_address("github.com", "flotilla-org/flotilla", number, &[])
                    .expect("address"),
            )
            .expect("key")
        };
        let (demanded, orphan) = (key(1), key(2));
        for subject in [&demanded, &orphan] {
            let spec = ChangeRequestSpec::builder()
                .service(subject.stored_service_scope().0)
                .scope(subject.stored_service_scope().1)
                .number(subject.number())
                .observing_authority("authority".into())
                .build();
            records.create(NS, &InputMeta::builder().name(subject.record_name()).build(), spec).await.expect("record");
        }
        let demand = uuid::Uuid::new_v4();
        refresher.demand(demand, demanded.clone(), None).await.expect("demand");
        refresher.sweep_undemanded().await.expect("sweep");
        assert_eq!(local_records(&home).await, [demanded.record_name()]);
        refresher.release(demand).await;
    }

    // Behaviour (age as a judgement): under the engine, the observer records a failed
    // read on its record, so readers age its values from the first failure.
    #[tokio::test(start_paused = true)]
    async fn under_the_engine_a_failed_read_is_recorded() {
        let home = home("authority");
        let refresher = observer(&home, Arc::new(UnavailableSource));
        let failures = Arc::new(RecordedFailures::default());
        refresher.engine().install(failures.clone()).expect("engine");
        let subject = ChangeRequestKey::new(
            NS,
            flotilla_resources::address::stored_change_request_address("github.com", "flotilla-org/flotilla", 1699, &[]).expect("address"),
        )
        .expect("key");
        let demand = uuid::Uuid::new_v4();
        refresher.demand(demand, subject.clone(), Some(flotilla_resources::clock::now())).await.expect("demand");
        tokio::time::timeout(Duration::from_secs(1), async {
            while failures.0.lock().expect("failures").is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the failed read is recorded");
        assert_eq!(failures.0.lock().expect("failures")[0], ("ChangeRequest".to_owned(), subject.record_name()));
        refresher.release(demand).await;
    }

    #[tokio::test(start_paused = true)]
    async fn observation_failure_is_available_to_settlement_diagnostics() {
        let home = home("authority");
        let refresher = observer(&home, Arc::new(UnavailableSource));
        let subject = ChangeRequestKey::new(
            NS,
            flotilla_resources::address::stored_change_request_address("github.com", "flotilla-org/flotilla", 1699, &[]).expect("address"),
        )
        .expect("key");
        let demand = uuid::Uuid::new_v4();
        refresher.demand(demand, subject.clone(), Some(flotilla_resources::clock::now())).await.expect("demand");

        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if refresher.observation_error(&subject).await.is_some() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("failed observation should become diagnostic evidence");
        assert_eq!(refresher.observation_error(&subject).await, Some(ObservationError::Failed("unavailable".into())));

        refresher.release(demand).await;
        assert_eq!(refresher.observation_error(&subject).await, None);
    }
}
