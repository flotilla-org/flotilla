//! Source-scoped forge ownership and per-host forge reads.
use std::{
    any::{Any, TypeId},
    collections::{btree_map::Entry, BTreeMap},
    future::Future,
    sync::Arc,
};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use flotilla_change_request::{
    BoundObservations, ChangeRequestAdmission, ChangeRequestTracker, ChangedPart, CrewGithubLoginsByRequest, MergeCheck,
};
use flotilla_issue_tracker::IssueProvider;
use flotilla_protocol::{
    issue_query::{IssueQuery, IssueResultPage},
    ChangeRequest, Issue, IssueChangeset, IssueRef, IssueSource, NodeId,
};
use flotilla_provider_runtime::ObservationError;
use flotilla_resources::{
    host_records::{ObserverHost, ObserverHosts},
    normalize_issue_source,
    ownership::{placed_home, OwnerRule, Owners, Ownership, Subject},
    resolve_project_issue_sources_from_inventory, ChangeRequestStatus, Clock, Forge, ForgeSpec, IssueSourceResolution, Project,
    ProjectSpec, Repository, ResourceError, ResourceObject, ResourceProvenance, SystemClock,
};
use flotilla_store::kind_ports::{KindKeyed, KindListed};
use futures::{stream::BoxStream, StreamExt};
use rigging_alloc::held::{nodes, Claim, Figure, HeapBytes};
use tokio::sync::Mutex;

pub const OWNER_LOCAL_INCREMENTAL_READ_ERROR: &str = "incremental forge reads are owner-local";

/// Stable diagnostic shared with the load harness when no observer qualifies.
pub const NO_READY_FORGE_OBSERVER: &str = "no ready forge observer";

const HEARTBEAT_MAX_AGE: Duration = Duration::seconds(180);
const READ_FRESHNESS: Duration = Duration::seconds(60);
const LOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// One forge read, keyed with its source.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, HeapBytes)]
pub enum ForgeReadRequest {
    Query { params: IssueQuery, page: u32, count: usize },
    Issue { id: String },
    Changes { since: String, count: usize },
    Branch { branch: String },
    ChangeRequests { limit: usize },
    ChangeRequest { id: String },
    MergedBranches { limit: usize },
}

/// What one held answer is the answer to.
#[derive(PartialEq, Eq, PartialOrd, Ord, HeapBytes)]
struct ReadKey {
    credential: Option<String>,
    source: IssueSource,
    request: ForgeReadRequest,
    /// The type the caller asked for, which the held answer has.
    #[heap(skip)]
    answer: TypeId,
}

/// One request's answer while it can be used. A read locks it for as long as it asks the forge, so
/// others of the same request wait for its answer.
type ReadSlot = Arc<Mutex<Option<HeldRead>>>;

fn answer_bytes<T: HeapBytes>(answer: &Result<Arc<T>, ObservationError>) -> usize {
    match answer {
        Ok(answer) => answer.heap_bytes(),
        Err(ObservationError::Failed(detail) | ObservationError::NotFound(detail)) => detail.heap_bytes(),
        Err(ObservationError::RateLimited { budget, detail, .. }) => budget.heap_bytes() + detail.heap_bytes(),
    }
}

/// This host's latest completed read of one request.
struct HeldRead {
    usable_until: DateTime<Utc>,
    result: Result<Arc<dyn Any + Send + Sync>, ObservationError>,
    /// What the answer and its key hold.
    _held: Claim,
}

fn canonical_source(source: &IssueSource) -> IssueSource {
    let mut source = normalize_issue_source(source);
    if source.service == "github" {
        source.service = "https://github.com".into();
    }
    source
}

/// What judges a forge source's observer: this home, the declarations naming the source, and the
/// daemon Hosts that may observe it. Its clones share the elections made: a daemon composes one.
#[derive(Clone)]
pub struct SourceOwnership {
    pub home: NodeId,
    pub forges: Arc<dyn KindListed<Forge>>,
    pub projects: Arc<dyn KindListed<Project>>,
    pub repositories: Arc<dyn KindKeyed<Repository>>,
    pub hosts: Arc<dyn ObserverHosts>,
    pub elections: Arc<Elections>,
}

/// The election of each source, by namespace, while the records and heartbeats it was made from
/// stand.
#[derive(Default)]
pub struct Elections(Mutex<HeldElections>);

#[derive(Default)]
struct HeldElections {
    /// [`ObserverHosts::told`] as it stood before the first of these elections was made.
    told: u64,
    of: BTreeMap<String, BTreeMap<IssueSource, Elected>>,
}

/// An election's outcome; the error says that no home is ready.
type Elected = Result<Election, &'static str>;

impl std::fmt::Debug for SourceOwnership {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceOwnership").field("home", &self.home).finish_non_exhaustive()
    }
}

impl SourceOwnership {
    /// The changes of every record an election reads.
    async fn changes(&self) -> Result<BoxStream<'static, ()>, ResourceError> {
        Ok(futures::stream::select_all([
            self.forges.changes().await?,
            self.projects.changes().await?,
            self.repositories.changes().await?,
            self.hosts.changes().await.map_err(ResourceError::other)?,
        ])
        .boxed())
    }

    fn origin(&self, provenance: &ResourceProvenance) -> NodeId {
        match provenance {
            ResourceProvenance::Local => self.home.clone(),
            ResourceProvenance::Replica { origin_root, .. } => origin_root.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ObserverHealth {
    Ready,
    Unready,
}

/// What declares a source's observer: the forges, each Project with its declaration (its earliest
/// creation and the home that made it), and the repositories the Projects name, by key.
pub struct Declarations<H> {
    pub forges: Vec<ForgeSpec>,
    pub projects: Vec<(ProjectSpec, (DateTime<Utc>, H))>,
    pub repositories: BTreeMap<String, Result<ResourceObject<Repository>, ResourceError>>,
}

impl<H: Ord + Clone> Declarations<H> {
    /// The earliest declaration of a Project bound to `source`, by an issue-source binding, a
    /// resolved binding, or a member repository's forge identity; its home is the preferred observer.
    pub fn preferred_observer(&self, source: &IssueSource) -> Option<(DateTime<Utc>, H)> {
        let mut source = canonical_source(source);
        if let Some(forge) = self.forges.iter().find(|forge| forge.forge_id == source.service) {
            source.service = forge.https_url.clone();
        }
        let source = normalize_issue_source(&source);
        let mut homes = Vec::new();
        for (project, declaration) in &self.projects {
            if project.issue_source_bindings.iter().any(|binding| !binding.exclude && canonical_source(&binding.source) == source) {
                homes.push(declaration.clone());
            }
            if let IssueSourceResolution::Available { bindings } = resolve_project_issue_sources_from_inventory(&self.repositories, project)
            {
                if bindings.iter().any(|binding| canonical_source(&binding.source) == source) {
                    homes.push(declaration.clone());
                }
            }
            // PR observation follows Repository forge identity even if its issue
            // source has been overridden or excluded.
            for member in &project.repositories {
                if let Some(Ok(repository)) = self.repositories.get(&member.repo.to_string()) {
                    if repository.spec.forge().is_some_and(|forge| {
                        normalize_issue_source(&IssueSource { service: forge.service_url.clone(), scope: forge.repository.clone() })
                            == source
                    }) {
                        homes.push(declaration.clone());
                    }
                }
            }
        }
        homes.into_iter().min()
    }
}

async fn declarations(ownership: &SourceOwnership, namespace: &str) -> Result<Declarations<NodeId>, String> {
    let forges = ownership.forges.definitions(namespace).await.map_err(|e| e.to_string())?.into_iter().map(|forge| forge.spec).collect();
    // Recover every declaration home in one store listing, rather than listing
    // every Project's replica sources again for each binding and repository.
    let mut project_homes = BTreeMap::new();
    for record in ownership.projects.sources(namespace).await.map_err(|e| e.to_string())? {
        let candidate = (record.object.metadata.creation_timestamp, ownership.origin(&record.provenance));
        let entry = project_homes.entry(record.object.metadata.name).or_insert_with(|| candidate.clone());
        *entry = candidate.min(entry.clone());
    }
    let mut projects = Vec::new();
    let mut repositories = BTreeMap::new();
    for project in ownership.projects.definitions(namespace).await.map_err(|e| e.to_string())? {
        for member in &project.spec.repositories {
            let key = member.repo.to_string();
            if let Entry::Vacant(entry) = repositories.entry(key) {
                let repository = ownership.repositories.get_read(namespace, entry.key()).await.map(|record| record.object);
                entry.insert(repository);
            }
        }
        if let Some(home) = project_homes.get(&project.metadata.name) {
            projects.push((project.spec, home.clone()));
        }
    }
    Ok(Declarations { forges, projects, repositories })
}

/// Shared sources elect once, regardless of how many Projects bind them. Only a host that has
/// sent a heartbeat is a candidate: a Host with none yet is not counted at all, neither as unknown
/// nor as blocking the others, so a home that dies before its first heartbeat leaves its sources
/// to the hosts that are running. A candidate whose heartbeat is stale, or whose status carries a
/// forge-blocking condition, is not ready. The preferred observer (the home of the earliest
/// declaration) keeps the source while it is a ready candidate; otherwise the lowest ready home
/// takes it. There is no grace window: two hosts may both observe briefly at startup, which
/// idempotent per-item observation records absorb. This daemon never judges itself unready for
/// want of evidence. Admission readiness never withdraws forge observation.
pub async fn source_owner(ownership: &SourceOwnership, namespace: &str, source: &IssueSource) -> Result<Option<NodeId>, String> {
    elect(ownership, namespace, source).await.map(|elected| elected.owner)
}

/// A source's observer as [`source_owner`] elects it.
#[derive(Clone)]
pub(crate) struct Election {
    pub(crate) owner: Option<NodeId>,
    /// When the heartbeat that elected another home goes stale. Silence writes nothing, so no
    /// change says so: a watcher of the owner elects again then. None for this home, which never
    /// judges itself by its heartbeat's age alone, and for no owner.
    pub(crate) until: Option<DateTime<Utc>>,
}

impl Election {
    /// Whether the elected observer is `home`, or there is none to leave the source to.
    pub(crate) fn leaves_to(&self, home: &NodeId) -> bool {
        self.owner.as_ref().is_none_or(|owner| owner == home)
    }
}

/// `source`'s election: the one held, until a record an election reads changes, a silent home is
/// heard from again, or the elected heartbeat lapses. It is made under the lock, so those who ask
/// together share one.
pub(crate) async fn elect(ownership: &SourceOwnership, namespace: &str, source: &IssueSource) -> Result<Election, String> {
    let mut held = ownership.elections.0.lock().await;
    // Read before the records, so a change during the election makes the next one anew.
    let told = ownership.hosts.told()?;
    if held.told != told {
        *held = HeldElections { told, of: BTreeMap::new() };
    }
    if let Some(elected) = held.of.get(namespace).and_then(|of| of.get(source)) {
        let lapsed = |election: &Election| election.until.is_some_and(|until| until <= flotilla_resources::clock::now());
        if !elected.as_ref().is_ok_and(lapsed) {
            return elected.clone().map_err(str::to_owned);
        }
    }
    let elected = elect_anew(ownership, namespace, source).await?;
    held.of.entry(namespace.to_owned()).or_default().insert(source.clone(), elected.clone());
    elected.map_err(str::to_owned)
}

async fn elect_anew(ownership: &SourceOwnership, namespace: &str, source: &IssueSource) -> Result<Elected, String> {
    let now = flotilla_resources::clock::now();
    let preferred = declarations(ownership, namespace).await?.preferred_observer(source).map(|(_, home)| home);
    let local = ownership.home.clone();
    let mut candidates = BTreeMap::new();
    let mut hosts = false;
    for ObserverHost { home, heard, withdrawn } in ownership.hosts.observers()? {
        hosts = true;
        let root = NodeId::new(home);
        // Admission readiness does not bear on observing: only a stale heartbeat or a fault that
        // affects forges does.
        let health = match heard {
            Some(at) if !withdrawn && now.signed_duration_since(at) < HEARTBEAT_MAX_AGE => ObserverHealth::Ready,
            Some(_) => ObserverHealth::Unready,
            // No first heartbeat: not a candidate, unless it is this daemon's own Host.
            None if root == local && !withdrawn => ObserverHealth::Ready,
            None if root == local => ObserverHealth::Unready,
            None => continue,
        };
        // Newer heartbeat evidence wins. For equal timestamps, positive
        // Unready evidence wins conservatively; a duplicate Ready row must
        // not resurrect an explicitly unready origin (ADR 0057).
        let candidate = (heard, health);
        let entry = candidates.entry(root).or_insert(candidate);
        if candidate > *entry {
            *entry = candidate;
        }
    }
    // This daemon is a candidate before its own Host is written.
    candidates.entry(local).or_insert((None, ObserverHealth::Ready));
    let ready = |home: &NodeId| candidates.get(home).is_some_and(|(_, health)| *health == ObserverHealth::Ready);
    let elected = |home: &NodeId| Election {
        owner: Some(home.clone()),
        until: candidates
            .get(home)
            .filter(|_| *home != ownership.home)
            .and_then(|(heartbeat, _)| *heartbeat)
            .map(|at| at + HEARTBEAT_MAX_AGE),
    };
    if let Some(preferred) = preferred.as_ref().filter(|home| ready(home)) {
        return Ok(Ok(elected(preferred)));
    }
    if preferred.is_none() && !hosts {
        return Ok(Ok(Election { owner: None, until: None }));
    }
    Ok(candidates.keys().find(|home| ready(home)).map(elected).ok_or(NO_READY_FORGE_OBSERVER))
}

/// Waits until `at` on the daemon's clock; forever without one.
pub(crate) async fn until(at: Option<DateTime<Utc>>) {
    match at {
        Some(at) => tokio::time::sleep((at - flotilla_resources::clock::now()).to_std().unwrap_or_default()).await,
        None => std::future::pending().await,
    }
}

/// Returns once `source`'s elected observer is another home than `home` (#5497). It elects again when
/// a record the election reads changes, and when the heartbeat that elected `home` goes stale,
/// which no record says. While `home` is heard from, each election only moves that time on. An
/// election that chooses none is held again at the next change. Never, once those changes cannot be
/// followed: the caller's other wakes remain.
pub async fn elected_elsewhere(ownership: &SourceOwnership, namespace: &str, source: &IssueSource, home: &str) {
    // Subscribed before the election, so a change during it is not missed.
    let mut changes = match ownership.changes().await {
        Ok(changes) => changes,
        Err(error) => {
            tracing::warn!(%error, "the records that elect a forge observer could not be followed");
            return std::future::pending().await;
        }
    };
    loop {
        let lapses = match elect(ownership, namespace, source).await {
            Ok(Election { owner: Some(owner), .. }) if owner.as_str() != home => return,
            Ok(election) => election.until,
            Err(error) => {
                tracing::debug!(%error, %home, "no forge observer elected; elected again at the next change");
                None
            }
        };
        tokio::select! {
            () = until(lapses) => {}
            Some(()) = changes.next() => {}
        }
    }
}

pub(crate) async fn owns_source(ownership: &SourceOwnership, namespace: &str, source: &IssueSource) -> Result<bool, String> {
    Ok(elect(ownership, namespace, source).await?.leaves_to(&ownership.home))
}

/// The daemon's resolver of owners: a forge source's records are its elected observer's
/// ([`source_owner`]), and a subject placed under a host is that host's.
#[derive(Debug)]
pub struct DaemonOwners {
    ownership: SourceOwnership,
    namespace: Arc<std::sync::RwLock<String>>,
}

impl DaemonOwners {
    /// Resolves owners in the daemon's current `namespace`.
    pub fn new(ownership: SourceOwnership, namespace: Arc<std::sync::RwLock<String>>) -> Self {
        Self { ownership, namespace }
    }
}

#[async_trait]
impl Owners for DaemonOwners {
    async fn owner(&self, ownership: &Ownership, subject: Subject<'_>) -> Result<Option<String>, String> {
        match (ownership.rule, subject) {
            (OwnerRule::SourceObserver, subject) => {
                let (service, scope) = match subject {
                    Subject::Source { service, scope } => (service.to_owned(), scope.to_owned()),
                    Subject::Address(address) => flotilla_resources::address::stored_service_scope(address)
                        .ok_or_else(|| format!("{address} names no forge source of {} records", ownership.kind))?,
                };
                let namespace = self.namespace.read().map_err(|_| "the daemon namespace lock is poisoned".to_owned())?.clone();
                let owner = source_owner(&self.ownership, &namespace, &IssueSource { service, scope }).await?;
                Ok(owner.map(|owner| owner.as_str().to_owned()))
            }
            (OwnerRule::Home, Subject::Address(address)) => Ok(placed_home(address).map(str::to_owned)),
            (OwnerRule::Home, Subject::Source { service, scope }) => {
                Err(format!("{} records are held at their homes, not observed from {service} {scope}", ownership.kind))
            }
        }
    }
}

#[derive(Clone)]
pub struct ForgeReads {
    pub ownership: SourceOwnership,
    pub namespace: String,
    /// The credential these reads are made with, where it is not the host's login: one credential's
    /// answers, refusals and limits are never another's.
    pub credential: Option<String>,
    reads: Arc<Mutex<BTreeMap<ReadKey, ReadSlot>>>,
    /// What the answers hold, and the map of them.
    held: [Arc<Figure>; 2],
    clock: Arc<dyn Clock>,
}
impl ForgeReads {
    pub fn new(ownership: SourceOwnership, namespace: String) -> Self {
        let held = [Figure::new("forge answers"), Figure::new("forge answers")];
        Self { ownership, namespace, credential: None, reads: Default::default(), held, clock: Arc::new(SystemClock) }
    }
    /// The bytes it says it holds.
    pub fn held_bytes(&self) -> i64 {
        self.held.iter().map(|figure| figure.bytes()).sum()
    }
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
    pub async fn read<T, F, Fut>(&self, source: &IssueSource, request: ForgeReadRequest, load: F) -> Result<Arc<T>, String>
    where
        T: HeapBytes + Send + Sync + 'static,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<T, String>> + Send,
    {
        self.read_typed(source, request, || async { load().await.map_err(ObservationError::from) }).await.map_err(|error| error.to_string())
    }
    /// The answer to `request`, shared with every other read it is given to.
    pub async fn read_typed<T, F, Fut>(&self, source: &IssueSource, request: ForgeReadRequest, load: F) -> Result<Arc<T>, ObservationError>
    where
        T: HeapBytes + Send + Sync + 'static,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<T, ObservationError>> + Send,
    {
        self.answer(source, request, false, load).await
    }
    /// The answer to `request` the forge gives now, which later reads share. A limit the forge set
    /// is still kept to.
    async fn read_afresh<T, F, Fut>(&self, source: &IssueSource, request: ForgeReadRequest, load: F) -> Result<Arc<T>, ObservationError>
    where
        T: HeapBytes + Send + Sync + 'static,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<T, String>> + Send,
    {
        self.answer(source, request, true, || async { load().await.map_err(ObservationError::from) }).await
    }
    async fn answer<T, F, Fut>(
        &self,
        source: &IssueSource,
        request: ForgeReadRequest,
        afresh: bool,
        load: F,
    ) -> Result<Arc<T>, ObservationError>
    where
        T: HeapBytes + Send + Sync + 'static,
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = Result<T, ObservationError>> + Send,
    {
        let source = canonical_source(source);
        // Incremental cursors change every poll and belong to the owner's
        // materialization loop. Never cache one result per cursor.
        if matches!(request, ForgeReadRequest::Changes { .. }) {
            if !owns_source(&self.ownership, &self.namespace, &source).await? {
                return Err(OWNER_LOCAL_INCREMENTAL_READ_ERROR.into());
            }
            let result = tokio::time::timeout(LOAD_TIMEOUT, load()).await.unwrap_or_else(|_| Err("forge observation timed out".into()));
            if !owns_source(&self.ownership, &self.namespace, &source).await? {
                return Err("forge observer changed during read".into());
            }
            return result.map(Arc::new);
        }
        let key = ReadKey { credential: self.credential.clone(), source, request, answer: TypeId::of::<T>() };
        let key_bytes = key.heap_bytes();
        let slot = self.slot(key).await;
        let mut held = slot.lock().await;
        if let Some(read) = held.as_ref().filter(|read| read.usable_until > self.clock.now() && !(afresh && read.result.is_ok())) {
            return read.result.clone().map(|answer| answer.downcast().expect("a slot holds the type its key names"));
        }
        *held = None;
        let result =
            tokio::time::timeout(LOAD_TIMEOUT, load()).await.unwrap_or_else(|_| Err("forge observation timed out".into())).map(Arc::new);
        // A failed read is no answer to hold: the next read asks the forge again, unless the forge
        // said when to retry.
        let usable_until = match &result {
            Ok(_) => Some(self.clock.now() + READ_FRESHNESS),
            Err(error) => error.retry_at(),
        };
        *held = usable_until.map(|usable_until| {
            let _held = self.held[0].claim(key_bytes + answer_bytes(&result), 1);
            HeldRead { usable_until, result: result.clone().map(|answer| answer as Arc<dyn Any + Send + Sync>), _held }
        });
        result
    }
    /// The slot of `key`, once every slot whose answer can no longer be used is dropped.
    async fn slot(&self, key: ReadKey) -> ReadSlot {
        let mut reads = self.reads.lock().await;
        let now = self.clock.now();
        // A slot is shared only under this lock, so one held here alone has no read in flight.
        reads.retain(|_, slot| Arc::get_mut(slot).is_none_or(|slot| slot.get_mut().as_ref().is_some_and(|read| read.usable_until > now)));
        let slot = reads.entry(key).or_default().clone();
        // The two counts of references, and the slot.
        let slots = reads.len() * size_of::<(usize, usize, Mutex<Option<HeldRead>>)>();
        self.held[1].set(nodes::<ReadKey, ReadSlot>(reads.len()) + slots, 0);
        slot
    }
}

pub struct ObservedIssueProvider {
    pub inner: Arc<dyn IssueProvider>,
    pub reads: ForgeReads,
}
#[async_trait]
impl IssueProvider for ObservedIssueProvider {
    fn supports(&self, source: &IssueSource) -> bool {
        self.inner.supports(source)
    }
    async fn query(&self, source: &IssueSource, params: &IssueQuery, page: u32, count: usize) -> Result<IssueResultPage, String> {
        self.reads
            .read(source, ForgeReadRequest::Query { params: params.clone(), page, count }, || self.inner.query(source, params, page, count))
            .await
            .map(Arc::unwrap_or_clone)
    }
    async fn fetch_by_id(&self, reference: &IssueRef) -> Result<Issue, String> {
        self.reads
            .read(&reference.source, ForgeReadRequest::Issue { id: reference.id.clone() }, || self.inner.fetch_by_id(reference))
            .await
            .map(Arc::unwrap_or_clone)
    }
    async fn fetch_by_id_afresh(&self, reference: &IssueRef) -> Result<Issue, String> {
        self.reads
            .read_afresh(&reference.source, ForgeReadRequest::Issue { id: reference.id.clone() }, || {
                self.inner.fetch_by_id_afresh(reference)
            })
            .await
            .map(Arc::unwrap_or_clone)
            .map_err(|error| error.to_string())
    }
    async fn list_changed_since(&self, source: &IssueSource, since: &str, count: usize) -> Result<IssueChangeset, String> {
        self.reads
            .read(source, ForgeReadRequest::Changes { since: since.into(), count }, || self.inner.list_changed_since(source, since, count))
            .await
            .map(Arc::unwrap_or_clone)
    }
    async fn open_in_browser(&self, reference: &IssueRef) -> Result<(), String> {
        self.inner.open_in_browser(reference).await
    }
}

pub struct ObservedChangeRequestTracker {
    pub inner: Arc<dyn ChangeRequestTracker>,
    pub reads: ForgeReads,
    pub source: IssueSource,
}
#[async_trait]
impl ChangeRequestTracker for ObservedChangeRequestTracker {
    async fn observe_bound(
        &self,
        numbers: &[u64],
        logins: &CrewGithubLoginsByRequest,
        merge_check: Option<&dyn MergeCheck>,
    ) -> Result<BoundObservations, ObservationError> {
        if !owns_source(&self.reads.ownership, &self.reads.namespace, &self.source).await? {
            return Err("bound PR observation belongs to another source owner".into());
        }
        self.inner.observe_bound(numbers, logins, merge_check).await
    }
    async fn observe_change(
        &self,
        number: u64,
        changed: ChangedPart,
        held: Option<&ChangeRequestStatus>,
        logins: &CrewGithubLoginsByRequest,
        merge_check: Option<&dyn MergeCheck>,
    ) -> Result<ChangeRequestStatus, ObservationError> {
        if !owns_source(&self.reads.ownership, &self.reads.namespace, &self.source).await? {
            return Err("change request observation belongs to another source owner".into());
        }
        self.inner.observe_change(number, changed, held, logins, merge_check).await
    }
    async fn list_change_requests(&self, limit: usize) -> Result<Vec<(String, ChangeRequest)>, String> {
        self.reads
            .read(&self.source, ForgeReadRequest::ChangeRequests { limit }, || self.inner.list_change_requests(limit))
            .await
            .map(Arc::unwrap_or_clone)
    }
    async fn find_change_request_by_branch(&self, branch: &str) -> Result<Option<(String, ChangeRequest)>, ObservationError> {
        self.reads
            .read_typed(&self.source, ForgeReadRequest::Branch { branch: branch.into() }, || {
                self.inner.find_change_request_by_branch(branch)
            })
            .await
            .map(Arc::unwrap_or_clone)
    }
    async fn find_change_request_by_branch_for_admission(&self, branch: &str) -> Result<Option<(String, ChangeRequest)>, ObservationError> {
        self.inner.find_change_request_by_branch_for_admission(branch).await
    }
    async fn get_change_request(&self, id: &str) -> Result<(String, ChangeRequest), String> {
        self.reads
            .read(&self.source, ForgeReadRequest::ChangeRequest { id: id.into() }, || self.inner.get_change_request(id))
            .await
            .map(Arc::unwrap_or_clone)
    }
    async fn get_change_request_for_admission(&self, id: &str) -> Result<ChangeRequestAdmission, ObservationError> {
        self.inner.get_change_request_for_admission(id).await
    }
    async fn list_merged_branch_names(&self, limit: usize) -> Result<Vec<String>, String> {
        self.reads
            .read(&self.source, ForgeReadRequest::MergedBranches { limit }, || self.inner.list_merged_branch_names(limit))
            .await
            .map(Arc::unwrap_or_clone)
    }
    async fn update_body(&self, id: &str, body: &str) -> Result<(), String> {
        self.inner.update_body(id, body).await
    }
    async fn open_in_browser(&self, id: &str) -> Result<(), String> {
        self.inner.open_in_browser(id).await
    }
    async fn close_change_request(&self, id: &str) -> Result<(), String> {
        self.inner.close_change_request(id).await
    }
    async fn merge_change_request(&self, id: &str) -> Result<(), String> {
        self.inner.merge_change_request(id).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use flotilla_provisioning_testkit::{replicate_home, EngineReads};
    use flotilla_resources::{Host, InputMeta, IssueSourceBindingSpec, ProjectSpec};
    use flotilla_store_testkit::VirtualClock;

    use super::*;
    use crate::test_support::{own_host, ownership};

    fn fixed_time() -> chrono::DateTime<Utc> {
        chrono::DateTime::from_timestamp(1_780_000_000, 0).expect("timestamp")
    }

    const NS: &str = flotilla_provisioning_testkit::ENGINE_NAMESPACE;

    fn source() -> IssueSource {
        IssueSource { service: "https://github.com".into(), scope: "org/shared".into() }
    }
    fn meta(name: &str) -> InputMeta {
        InputMeta::builder().name(name.into()).build()
    }
    /// `home`'s forge reads; the engine keeps its store open.
    fn reads_at(home: &str) -> (ForgeReads, EngineReads) {
        let engine = EngineReads::open(home);
        (ForgeReads::new(ownership(&engine), NS.into()), engine)
    }
    fn clocked_reads(home: &str) -> (ForgeReads, Arc<VirtualClock>, EngineReads) {
        let clock = Arc::new(VirtualClock::new(flotilla_resources::clock::now()));
        let (reads, engine) = reads_at(home);
        (reads.with_clock(clock.clone()), clock, engine)
    }
    /// What `from` holds received at `to`, as its log arrives.
    fn replicate(from: &EngineReads, to: &EngineReads) {
        replicate_home(&from.service, from.home(), &to.service);
    }
    /// Project `shared`, bound to `source`, declared at `home`.
    async fn declare_at(home: &EngineReads, source: &IssueSource) {
        home.keyed::<Project>().create(NS, &meta("shared"), shared_project(source)).await.expect("declaration");
    }
    /// The forge source's owner as `home` judges it.
    async fn owner_at(home: &EngineReads, source: &IssueSource) -> Option<NodeId> {
        source_owner(&ownership(home), NS, source).await.unwrap()
    }

    /// Writes on `home`'s own Host whether a fault keeps it from observing forges.
    async fn set_forge_fault(home: &EngineReads, name: &str, fault: bool) {
        let hosts = home.keyed::<Host>();
        let host = hosts.get_read(NS, name).await.expect("its host").object;
        let mut status = host.status.expect("its status");
        status.conditions = vec![flotilla_resources::HostCondition::builder()
            .condition_type("Forge")
            .reason("Refused")
            .message("the forge refuses this host")
            .observed_at(flotilla_resources::clock::now())
            .value(if fault { flotilla_resources::ConditionValue::False } else { flotilla_resources::ConditionValue::True })
            .blocks_readiness(false)
            .blocks_forge_observation(true)
            .build()];
        hosts.set_status(NS, name, &host.metadata.resource_version, &status).await.expect("the fault written");
    }

    // Behaviour: an election stands through a Host's writes that change nothing it was decided by,
    // reading no declaration and no other Host again; a fault that withdraws the owner elects anew.
    #[tokio::test(start_paused = true)]
    async fn an_election_stands_until_what_decided_it_changes() {
        let home = EngineReads::open("here");
        let ownership = ownership(&home);
        declare_at(&home, &source()).await;
        own_host(&home, NS, "here", true).await;
        let elect = || flotilla_store::load_metrics::measure(async { source_owner(&ownership, NS, &source()).await });
        assert_eq!(elect().await.0, Ok(Some(NodeId::new("here"))));

        let (owner, reads) = elect().await;
        assert_eq!(owner, Ok(Some(NodeId::new("here"))));
        assert!(reads.is_empty(), "nothing was written: {reads:?}");

        set_forge_fault(&home, "here", false).await;
        let (owner, reads) = elect().await;
        assert_eq!(owner, Ok(Some(NodeId::new("here"))));
        assert!(!reads.contains_key("Project") && !reads.contains_key("Forge"), "the election stands: {reads:?}");

        set_forge_fault(&home, "here", true).await;
        assert!(elect().await.0.is_err(), "its fault withdraws the only observer");
        set_forge_fault(&home, "here", false).await;
        assert_eq!(elect().await.0, Ok(Some(NodeId::new("here"))));
    }

    /// A forge that answers each call with its current response and counts the calls.
    struct CountingForge {
        calls: AtomicUsize,
        response: std::sync::Mutex<Result<u64, ObservationError>>,
    }
    impl CountingForge {
        fn new(response: Result<u64, ObservationError>) -> Self {
            Self { calls: AtomicUsize::new(0), response: std::sync::Mutex::new(response) }
        }
        fn respond(&self, response: Result<u64, ObservationError>) {
            *self.response.lock().unwrap() = response;
        }
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
        async fn issue(&self, reads: &ForgeReads) -> Result<u64, ObservationError> {
            reads
                .read_typed(&source(), ForgeReadRequest::Issue { id: "1".into() }, || async {
                    self.calls.fetch_add(1, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    self.response.lock().unwrap().clone()
                })
                .await
                .map(|answer| *answer)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_reads_of_one_request_make_one_forge_call() {
        let (reads, _, _engine) = clocked_reads("host");
        let forge = CountingForge::new(Ok(7));
        let (first, second) = tokio::join!(forge.issue(&reads), forge.issue(&reads));
        assert_eq!((first.unwrap(), second.unwrap()), (7, 7));
        assert_eq!(forge.calls(), 1);
    }

    #[hegel::test]
    fn a_read_calls_the_forge_only_once_its_last_result_is_stale(tc: hegel::TestCase) {
        let elapsed = tc.draw(hegel::generators::integers::<i64>().min_value(0).max_value(3 * READ_FRESHNESS.num_seconds()));
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let (reads, clock, _engine) = clocked_reads("host");
            let forge = CountingForge::new(Ok(1));
            assert_eq!(forge.issue(&reads).await.unwrap(), 1);
            forge.respond(Ok(2));
            clock.advance(Duration::seconds(elapsed));
            let stale = Duration::seconds(elapsed) >= READ_FRESHNESS;
            assert_eq!(forge.issue(&reads).await.unwrap(), if stale { 2 } else { 1 });
            assert_eq!(forge.calls(), 1 + usize::from(stale));
        });
    }

    // #4851: a read that failed with no retry time is not held as an answer: however soon the next
    // read comes, it calls the forge again and takes its answer.
    #[hegel::test]
    fn a_failed_read_is_asked_again_at_the_next_read(tc: hegel::TestCase) {
        let elapsed = tc.draw(hegel::generators::integers::<i64>().min_value(0).max_value(READ_FRESHNESS.num_seconds() - 1));
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let (reads, clock, _engine) = clocked_reads("host");
            let forge = CountingForge::new(Err("issue not served yet".into()));
            assert!(forge.issue(&reads).await.is_err());
            forge.respond(Ok(1));
            clock.advance(Duration::seconds(elapsed));
            let result = forge.issue(&reads).await;
            assert_eq!(forge.calls(), 2, "the failure is not replayed");
            assert_eq!(result.unwrap(), 1);
        });
    }

    #[hegel::test]
    fn a_future_retry_time_suppresses_the_forge_call(tc: hegel::TestCase) {
        let wait = tc.draw(hegel::generators::integers::<i64>().min_value(READ_FRESHNESS.num_seconds()).max_value(3600));
        let elapsed = tc.draw(hegel::generators::integers::<i64>().min_value(0).max_value(wait + 60));
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let (reads, clock, _engine) = clocked_reads("host");
            let retry_at = clock.now() + Duration::seconds(wait);
            let limited = ObservationError::RateLimited { budget: "forge".into(), retry_at: Some(retry_at), detail: "quota".into() };
            let forge = CountingForge::new(Err(limited.clone()));
            assert_eq!(forge.issue(&reads).await.unwrap_err(), limited);
            forge.respond(Ok(1));
            clock.advance(Duration::seconds(elapsed));
            let suppressed = clock.now() < retry_at;
            let result = forge.issue(&reads).await;
            assert_eq!(forge.calls(), 1 + usize::from(!suppressed));
            if suppressed {
                assert_eq!(result.unwrap_err(), limited);
            } else {
                assert_eq!(result.unwrap(), 1);
            }
        });
    }

    async fn read_issue(reads: &ForgeReads, id: usize) -> Arc<usize> {
        reads.read(&source(), ForgeReadRequest::Issue { id: id.to_string() }, || async { Ok(id) }).await.unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn only_answers_still_usable_stay_held() {
        let (reads, clock, _engine) = clocked_reads("host");
        let mut past = Vec::new();
        for id in 0..100 {
            past.push(Arc::downgrade(&read_issue(&reads, id).await));
        }
        let retry_at = clock.now() + READ_FRESHNESS * 2;
        let limited = ObservationError::RateLimited { budget: "forge".into(), retry_at: Some(retry_at), detail: "quota".into() };
        let refused = ForgeReadRequest::Branch { branch: "refused".into() };
        let refusal = reads.read_typed::<u64, _, _>(&source(), refused.clone(), || async { Err(limited.clone()) }).await;
        assert_eq!(refusal.unwrap_err(), limited);

        // This read is with the forge while the others go stale and are dropped.
        let (answer, wait) = tokio::sync::oneshot::channel();
        let slow = ForgeReadRequest::Branch { branch: "slow".into() };
        let source = source();
        let mut first = Box::pin(reads.read(&source, slow.clone(), || async { Ok::<u64, String>(wait.await.expect("answer")) }));
        assert!(futures::poll!(&mut first).is_pending());

        clock.advance(READ_FRESHNESS / 2);
        let fresh = Arc::downgrade(&read_issue(&reads, 100).await);
        clock.advance(READ_FRESHNESS / 2);
        assert!(past.iter().all(|answer| answer.upgrade().is_some()), "nothing is dropped until the cache is touched");
        drop(read_issue(&reads, 101).await);

        assert!(past.iter().all(|answer| answer.upgrade().is_none()), "answers past use are dropped");
        assert!(Arc::ptr_eq(&fresh.upgrade().expect("a fresh answer stays held"), &read_issue(&reads, 100).await));
        let refusal = reads.read_typed::<u64, _, _>(&source, refused, || async { panic!("the refusal is held") }).await;
        assert_eq!(refusal.unwrap_err(), limited);
        let second = reads.read::<u64, _, _>(&source, slow, || async { panic!("the read in flight is shared") });
        answer.send(7).unwrap();
        let (first, second) = tokio::join!(first, second);
        assert!(Arc::ptr_eq(&first.unwrap(), &second.unwrap()));
    }

    #[tokio::test(start_paused = true)]
    async fn answers_are_separate_for_each_credential() {
        let (host, _, _engine) = clocked_reads("host");
        let mut other = host.clone();
        other.credential = Some("reader".into());
        let source = source();
        let request = ForgeReadRequest::Issue { id: "1".into() };
        for (reads, answer) in [(&host, 1_u64), (&other, 2)] {
            assert_eq!(*reads.read(&source, request.clone(), || async { Ok(answer) }).await.unwrap(), answer);
        }
        for (reads, answer) in [(&host, 1_u64), (&other, 2)] {
            let held = reads.read::<u64, _, _>(&source, request.clone(), || async { panic!("the answer is held") });
            assert_eq!(*held.await.unwrap(), answer);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_that_does_not_own_the_source_reads_from_its_own_call() {
        let owner = EngineReads::open("owner");
        let peer = EngineReads::open("peer");
        declare_at(&owner, &source()).await;
        // Only a host that has sent a heartbeat is a candidate (Q3): the owner has.
        own_host(&owner, NS, "owner", true).await;
        replicate(&owner, &peer);
        assert_eq!(owner_at(&peer, &source()).await, Some(NodeId::new("owner")));
        let reads = ForgeReads::new(ownership(&peer), NS.into());
        let forge = CountingForge::new(Ok(42));
        assert_eq!(forge.issue(&reads).await.unwrap(), 42);
        assert_eq!(forge.calls(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_read_does_not_delay_next_read() {
        let (reads, _engine) = reads_at("host");
        let source = source();
        let (entered, mut started) = tokio::sync::oneshot::channel();
        let mut first = Box::pin(reads.read(&source, ForgeReadRequest::Issue { id: "1".into() }, || async {
            entered.send(()).unwrap();
            std::future::pending::<Result<u64, String>>().await
        }));
        tokio::select! {
            result = &mut first => panic!("unexpected completion: {result:?}"),
            _ = &mut started => {}
        }
        drop(first);
        assert_eq!(reads.read(&source, ForgeReadRequest::Issue { id: "1".into() }, || async { Ok(42_u64) }).await.unwrap().as_ref(), &42);
    }

    #[hegel::test]
    fn owner_incremental_reads_call_the_forge_every_time(tc: hegel::TestCase) {
        let polls = tc.draw(hegel::generators::integers::<usize>().min_value(1).max_value(6));
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let (reads, _engine) = reads_at("owner");
            let calls = AtomicUsize::new(0);
            for _ in 0..polls {
                reads
                    .read(&source(), ForgeReadRequest::Changes { since: "cursor".into(), count: 50 }, || async {
                        Ok(calls.fetch_add(1, Ordering::SeqCst))
                    })
                    .await
                    .unwrap();
            }
            assert_eq!(calls.load(Ordering::SeqCst), polls);
        });
    }

    #[tokio::test(start_paused = true)]
    async fn nonowner_incremental_read_is_refused() {
        let owner = EngineReads::open("owner");
        let peer = EngineReads::open("peer");
        declare_at(&owner, &source()).await;
        // Only a host that has sent a heartbeat is a candidate (Q3): the owner has.
        own_host(&owner, NS, "owner", true).await;
        replicate(&owner, &peer);
        let reads = ForgeReads::new(ownership(&peer), NS.into());
        assert_eq!(
            reads
                .read::<u32, _, _>(&source(), ForgeReadRequest::Changes { since: "cursor".into(), count: 50 }, || async {
                    panic!("nonowner incremental loader")
                })
                .await
                .expect_err("nonowner refusal"),
            OWNER_LOCAL_INCREMENTAL_READ_ERROR
        );
    }

    fn shared_project(source: &IssueSource) -> ProjectSpec {
        ProjectSpec::builder()
            .display_name("Shared".into())
            .issue_source_bindings(vec![IssueSourceBindingSpec::builder().source(source.clone()).alias("shared".into()).build()])
            .build()
    }

    // Behaviour (owner ruling, Q3): only a host that has sent a heartbeat is a candidate. A home
    // that declares a source and dies before its first heartbeat is not counted at all: with no
    // grace window, the source is observed at once by a host that is running.
    #[tokio::test(start_paused = true)]
    async fn a_home_that_dies_before_its_first_heartbeat_leaves_its_source_observed() {
        let dead = EngineReads::open("dead");
        let running = EngineReads::open("running");
        let source = source();
        declare_at(&dead, &source).await;
        own_host(&dead, NS, "dead", false).await;
        replicate(&dead, &running);
        own_host(&running, NS, "running", true).await;
        assert_eq!(owner_at(&running, &source).await, Some(NodeId::new("running")));
        // The declaring home, had it lived, never judges itself unready for want of a heartbeat:
        // both observe briefly, which idempotent per-item records absorb.
        assert_eq!(owner_at(&dead, &source).await, Some(NodeId::new("dead")));
    }

    // Behaviour (owner ruling, Q3): the preferred home keeps its source once it has a heartbeat.
    #[tokio::test(start_paused = true)]
    async fn a_preferred_home_with_a_heartbeat_keeps_its_source() {
        let preferred = EngineReads::open("preferred");
        let other = EngineReads::open("other");
        let source = source();
        declare_at(&preferred, &source).await;
        own_host(&preferred, NS, "preferred", true).await;
        replicate(&preferred, &other);
        own_host(&other, NS, "other", true).await;
        assert_eq!(owner_at(&other, &source).await, Some(NodeId::new("preferred")));
    }

    // Behaviour (#5497): a wait for another observer than `home` ends as `home`'s last heartbeat goes
    // stale, which writes nothing. While `home` is heard from it goes on: time alone never ends it.
    #[tokio::test(start_paused = true)]
    async fn a_wait_for_another_observer_ends_when_the_elected_one_goes_stale() {
        let preferred = EngineReads::open("preferred");
        let other = EngineReads::open("other");
        let source = source();
        declare_at(&preferred, &source).await;
        own_host(&preferred, NS, "preferred", true).await;
        replicate(&preferred, &other);
        own_host(&other, NS, "other", true).await;
        let ownership = ownership(&other);
        let mut elsewhere = std::pin::pin!(elected_elsewhere(&ownership, NS, &source, "preferred"));
        for _ in 0..10 {
            assert!(tokio::time::timeout(std::time::Duration::from_secs(120), &mut elsewhere).await.is_err(), "it is heard from");
            // Heard again with nothing new written, as a home that only heartbeats is.
            flotilla_provisioning_testkit::replicate_home_tail(&preferred.service, "preferred", &other.service);
        }
        let silent = tokio::time::Instant::now();
        elsewhere.await;
        assert_eq!(silent.elapsed().as_secs(), HEARTBEAT_MAX_AGE.num_seconds() as u64);
        assert_eq!(owner_at(&other, &source).await, Some(NodeId::new("other")));
    }

    // Behaviour (#5497): the elected observer goes silent while no other home is ready. The wait
    // goes on, on no timer, until a home's record says it is ready.
    #[tokio::test(start_paused = true)]
    async fn a_wait_for_another_observer_outlasts_an_election_that_chooses_none() {
        let preferred = EngineReads::open("preferred");
        let other = EngineReads::open("other");
        let source = source();
        declare_at(&preferred, &source).await;
        own_host(&preferred, NS, "preferred", true).await;
        replicate(&preferred, &other);
        own_host(&other, NS, "other", true).await;
        set_forge_fault(&other, "other", true).await;
        let ownership = ownership(&other);
        let mut elsewhere = std::pin::pin!(elected_elsewhere(&ownership, NS, &source, "preferred"));
        assert!(tokio::time::timeout(std::time::Duration::from_secs(3600), &mut elsewhere).await.is_err(), "none is ready");
        assert_eq!(source_owner(&ownership, NS, &source).await.expect_err("none is ready"), NO_READY_FORGE_OBSERVER);
        set_forge_fault(&other, "other", false).await;
        tokio::time::timeout(std::time::Duration::from_secs(1), elsewhere).await.expect("told by the record");
    }

    // Behaviour (#5497): the elected observer may also stand down by what it writes, long before it
    // would go stale.
    #[tokio::test(start_paused = true)]
    async fn a_wait_for_another_observer_ends_when_the_elected_one_withdraws() {
        let preferred = EngineReads::open("preferred");
        let other = EngineReads::open("other");
        let source = source();
        declare_at(&preferred, &source).await;
        own_host(&preferred, NS, "preferred", true).await;
        replicate(&preferred, &other);
        own_host(&other, NS, "other", true).await;
        let ownership = ownership(&other);
        let mut elsewhere = std::pin::pin!(elected_elsewhere(&ownership, NS, &source, "preferred"));
        let second = std::time::Duration::from_secs(1);
        assert!(tokio::time::timeout(second, &mut elsewhere).await.is_err());
        set_forge_fault(&preferred, "preferred", true).await;
        replicate(&preferred, &other);
        tokio::time::timeout(second, elsewhere).await.expect("told by the record");
    }

    // Behaviour: a held election stands until a record an election reads is written, and not
    // a moment longer: the next to ask after the write is answered from it.
    #[tokio::test(start_paused = true)]
    async fn a_held_election_ends_with_a_write_of_what_it_was_made_from() {
        let preferred = EngineReads::open("preferred");
        let other = EngineReads::open("other");
        let source = source();
        own_host(&preferred, NS, "preferred", true).await;
        replicate(&preferred, &other);
        own_host(&other, NS, "other", true).await;
        let ownership = ownership(&other);
        let owner = || async { source_owner(&ownership, NS, &source).await.expect("an owner").expect("one is ready") };
        assert_eq!(owner().await, NodeId::new("other"), "the lowest home, with none preferred");
        declare_at(&preferred, &source).await;
        replicate(&preferred, &other);
        assert_eq!(owner().await, NodeId::new("preferred"), "a declaration");
        set_forge_fault(&preferred, "preferred", true).await;
        replicate(&preferred, &other);
        assert_eq!(owner().await, NodeId::new("other"), "a Host's fault");
        set_forge_fault(&preferred, "preferred", false).await;
        replicate(&preferred, &other);
        assert_eq!(owner().await, NodeId::new("preferred"), "its recovery");
    }

    // Behaviour (owner ruling, Q3): two ready candidates with no preference between them go to the
    // lowest home, whichever of them asks.
    #[tokio::test(start_paused = true)]
    async fn tied_candidates_go_to_the_lowest_home() {
        let alpha = EngineReads::open("alpha");
        let beta = EngineReads::open("beta");
        let source = source();
        own_host(&alpha, NS, "alpha", true).await;
        own_host(&beta, NS, "beta", true).await;
        replicate(&alpha, &beta);
        replicate(&beta, &alpha);
        for asker in [&alpha, &beta] {
            assert_eq!(owner_at(asker, &source).await, Some(NodeId::new("alpha")));
        }
    }

    // Equal-heartbeat contradictions must not revive an explicitly unready
    // origin. Generate fresh heartbeat ages and both arrival orders.
    #[hegel::test]
    fn equal_heartbeat_preserves_positive_unready_evidence(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let age = tc.draw(gs::integers::<i64>().min_value(0).max_value(179));
        let heartbeat = Some(fixed_time() - Duration::seconds(age));
        let ready = (heartbeat, ObserverHealth::Ready);
        let unready = (heartbeat, ObserverHealth::Unready);
        assert!(ready.max(unready).1 == ObserverHealth::Unready);
        assert!(unready.max(ready).1 == ObserverHealth::Unready);
    }
}

#[cfg(test)]
mod forgejo_tests {
    use super::*;
    use flotilla_fake_forge::{recorded::ManualClock, FakeForge, ForgeSettings, InProcessClient};
    use flotilla_forge_forgejo::{ForgejoAuth, ForgejoIssueProviderConfig};
    use flotilla_forgejo_providers::change_request::ForgejoChangeRequestProvider;
    use flotilla_provider_runtime::{ChannelLabel, HttpClient};
    use flotilla_replay_testkit::testing::MockRunner;

    // HTTP boundary: the strict Forgejo fake validates the request before a quota response is injected.
    struct ThrottledForge(InProcessClient);
    #[async_trait]
    impl HttpClient for ThrottledForge {
        async fn execute(&self, request: reqwest::Request, label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
            let response = self.0.execute(request, label).await?;
            assert!(response.status().is_success(), "request must satisfy Forgejo's HTTP contract");
            Ok(http::Response::builder()
                .status(429)
                .header("x-ratelimit-reset", "1893456000")
                .body(bytes::Bytes::from_static(b"rate limit exceeded"))
                .expect("quota response"))
        }
    }

    // #3300: Forgejo's typed quota deadline is recorded just like any other provider's,
    // survives a cache hit, and suppresses further HTTP reads until that deadline.
    // One example suffices for this adapter-to-cache glue; cooldown boundaries have property coverage.
    #[tokio::test(start_paused = true)]
    async fn forgejo_rate_limit_records_retry_time_without_github_parsing() {
        let clock = Arc::new(ManualClock::new("2026-10-16T12:00:00Z".parse().expect("time")));
        let fake = Arc::new(FakeForge::new("https://forgejo.example", clock));
        fake.add_forge("lab", ForgeSettings { token: "test-token".into(), login: "bot".into() }).expect("forge");
        let source = IssueSource { service: fake.service_url("lab"), scope: "team/repo".into() };
        let provider = ForgejoChangeRequestProvider::new(
            Arc::new(ThrottledForge(InProcessClient::new(fake))),
            Arc::new(MockRunner::new(vec![])),
            ForgejoIssueProviderConfig::new(
                source.service.clone(),
                None,
                ForgejoAuth { token: "test-token".into(), token_path: "unused".into() },
            ),
            source.scope.clone(),
        );
        let engine = flotilla_provisioning_testkit::EngineReads::open("owner");
        let reads = ForgeReads::new(crate::test_support::ownership(&engine), flotilla_provisioning_testkit::ENGINE_NAMESPACE.into());
        let request = ForgeReadRequest::Branch { branch: "work".into() };
        let error = reads.read_typed(&source, request.clone(), || provider.find_change_request_by_branch("work")).await.expect_err("quota");
        let expected = DateTime::from_timestamp(1893456000, 0).expect("deadline");
        assert_eq!(error.retry_at(), Some(expected));
        let cached = reads
            .read_typed::<Option<(String, ChangeRequest)>, _, _>(&source, request, || async { panic!("quota must suppress HTTP") })
            .await
            .expect_err("cached quota");
        assert_eq!(cached, error);
        assert_eq!(cached.retry_at(), Some(expected));
    }
}
