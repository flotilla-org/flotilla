//! ManifestRoot on the engine, its only path (#3824 layer 2c).
//!
//! [`EngineManifestRoots`] is the [`ManifestRoots`] port over the decided store. This home writes
//! its own roots through the ManifestRoot machine; every home's are read from a resident map kept
//! current by following the log. No old-store record is written or read.
//!
//! A root is never revived (ADR 0064), so a source declared again after its root retired gets the
//! next generation of the name (`<name>.<n>`). Callers address roots by the name they declare
//! (`manifest-…`, `ops-…`); the port resolves it to the live generation.
//!
//! Phase is a judgement. The port's views carry, for a root homed here, the last pass's judgement
//! of each document (kept in memory, never stored); elsewhere, and before a first pass, a document
//! reads from its records alone: Refused for a recorded refusal, Suspended for a suspension, and
//! Applied otherwise.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use flotilla_engine_store::{
    follow::{Followed, Follower},
    open_home, StoreLog,
};
use flotilla_resources::{
    engine_records::{LogPosition, Since, UnloggedJournal},
    manifest_roots::{refusal_evidence, refusals, removals, root_stall, ManifestRoots, PassReport, RootDeclaration, RootView},
    DocumentKey, DocumentPhase, DocumentState, ManifestRootSpec, ManifestRootStatus, Resolution, ResolutionAction, ResolutionOutcome,
};
use flotilla_schema::{Identity, Kind, KindCode, Text, Timestamp};
use flotilla_schema_sqlite::{stream::Service, Read, StoreError};
use flotilla_state_machines::{Home, Resource, WriteError};

use chrono::{DateTime, Utc};

use flotilla_resources::ownership::{OwnerRule, Ownership};

use super::reads::created_at;
use super::resume::followed_since;
use super::watch::CommitsSeen;
use crate::stored::manifest_root::{
    Act, Applied, DocumentName, ManifestRoot, Outcome, Rebind, RequestResolution, Resolve, Retire, RootEdge, RootRefusal, RootRequest,
    RootState, SourceFailed, Suspend, Unsuspend,
};

const ROOT: KindCode = <Resource<ManifestRoot> as Kind>::CODE;

/// The engine's name of a document key: the status's map-key encoding, under which the reconciler
/// looks its records up. A key with no such encoding is refused, never renamed.
pub fn document_name(key: &DocumentKey) -> Result<DocumentName, String> {
    match serde_json::to_value(key) {
        Ok(serde_json::Value::String(encoded)) => Ok(DocumentName(encoded.into())),
        Ok(other) => Err(format!("document {}: key encodes as {other}, not text", key.path)),
        Err(error) => Err(format!("document {}: key does not encode: {error}", key.path)),
    }
}

/// The name `name` was declared under: a generation's name without its `.<n>`.
pub(crate) fn base(name: &str) -> &str {
    name.split_once('.').map_or(name, |(base, _)| base)
}

/// The generation of an engine name: 0 for the declared name itself.
fn generation(name: &str) -> u64 {
    name.split_once('.').and_then(|(_, n)| n.parse().ok()).unwrap_or(0)
}

/// The engine name of generation `generation` of the root declared as `name`.
pub(crate) fn generation_name(name: &str, generation: u64) -> String {
    if generation == 0 {
        name.to_owned()
    } else {
        format!("{name}.{generation}")
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type Roots = BTreeMap<(String, String), Resource<ManifestRoot>>;

/// Every home's roots, as this store holds them.
struct Resident {
    follower: Follower,
    roots: Roots,
    /// When each held root was created, by home and engine name.
    created: BTreeMap<(String, String), DateTime<Utc>>,
}

/// The ManifestRoots of the decided store at one home.
pub struct EngineManifestRoots {
    service: Arc<Service>,
    home: String,
    roots: Mutex<Home<ManifestRoot, StoreLog>>,
    resident: Mutex<Resident>,
    /// Whether the store has committed since the resident map was last brought up to it.
    commits: CommitsSeen,
    /// The last pass's judgement of each document of each root homed here, by engine name.
    judged: Mutex<BTreeMap<String, BTreeMap<DocumentKey, DocumentState>>>,
    /// How many times a judgement changed since this home started; each change ticks watchers.
    judged_changes: tokio::sync::watch::Sender<u64>,
    /// The root each change of a judgement touched. Taken under `judged`.
    unlogged: Mutex<UnloggedJournal>,
    clock: Arc<dyn flotilla_resources::Clock>,
}

impl EngineManifestRoots {
    /// Opens this home's root writer over `service`, restored from the store, and reads every
    /// home's roots.
    pub fn open(service: Arc<Service>, clock: Arc<dyn flotilla_resources::Clock>) -> Result<Self, String> {
        let log = StoreLog::new(service.store());
        let home = log.home().to_owned();
        let roots = open_home::<ManifestRoot>(log)?;
        let resident = Resident { follower: Follower::new([ROOT]), roots: BTreeMap::new(), created: BTreeMap::new() };
        let opened = Self {
            commits: CommitsSeen::follow(&service, [ROOT]),
            service,
            home,
            roots: Mutex::new(roots),
            resident: Mutex::new(resident),
            judged: Mutex::new(BTreeMap::new()),
            judged_changes: tokio::sync::watch::Sender::new(0),
            unlogged: Mutex::default(),
            clock,
        };
        let homes = opened.service.homes();
        {
            let mut resident = locked(&opened.resident);
            opened
                .service
                .with_store(|store| {
                    let mut read = store.read()?;
                    resident.follower.start(&mut read, &homes)?;
                    for home in &homes {
                        rescan(&mut read, &mut resident, home)?;
                    }
                    Ok(())
                })
                .map_err(|error| error.to_string())?;
        }
        Ok(opened)
    }

    /// Brings the resident map up to the store: every entry written since the last refresh.
    fn refresh(&self) -> Result<MutexGuard<'_, Resident>, String> {
        let mut resident = locked(&self.resident);
        if !self.commits.take() {
            return Ok(resident);
        }
        let homes = self.service.homes();
        self.service
            .with_reader(|store| {
                let mut read = store.read()?;
                for followed in resident.follower.pass(&mut read, &homes)? {
                    match followed {
                        Followed::Changed(identity) => reload(&mut read, &mut resident, &identity)?,
                        Followed::Rescan(home) => rescan(&mut read, &mut resident, &home)?,
                    }
                }
                Ok(())
            })
            .map_err(|error| error.to_string())
            .inspect_err(|_| self.commits.give_back())?;
        Ok(resident)
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// The engine name of root `name`'s live generation homed here, if any.
    fn live(&self, name: &str) -> Option<String> {
        let roots = locked(&self.roots);
        roots
            .resources()
            .filter(|root| base(root.name()) == name && matches!(root.state(), RootState::Bound { .. }))
            .map(|root| root.name().to_owned())
            .max_by_key(|engine| generation(engine))
    }

    fn live_or_missing(&self, name: &str) -> Result<String, String> {
        self.live(name).ok_or_else(|| format!("ManifestRoot {name} is not declared here"))
    }

    /// Applies `edge` to this home's root `engine`; a write that changes nothing is done.
    fn apply(&self, engine: &str, edge: impl Into<RootEdge>) -> Result<bool, String> {
        apply_to(&mut locked(&self.roots), engine, edge, self.now())
    }

    /// The view of `root`, homed at `home`.
    fn view(&self, home: &str, root: &Resource<ManifestRoot>) -> RootView {
        let judged = (home == self.home).then(|| locked(&self.judged).get(root.name()).cloned()).flatten();
        view(base(root.name()), home == self.home, root, judged.as_ref(), self.clock.now())
    }

    /// Root `name`'s live generation at each home. A retired generation keeps its records for
    /// attribution but is no longer declared, so no view shows it, as the old store's deleted root.
    fn views(&self, resident: &Resident, name: Option<&str>) -> Vec<RootView> {
        live_roots(resident, name).into_iter().map(|(home, root)| self.view(&home, root)).collect()
    }
}

/// Root `name`'s (or every root's) live generation at each home, with its home.
fn live_roots<'a>(resident: &'a Resident, name: Option<&str>) -> Vec<(String, &'a Resource<ManifestRoot>)> {
    let mut chosen = BTreeMap::<(String, String), &Resource<ManifestRoot>>::new();
    for ((home, engine), root) in &resident.roots {
        if name.is_some_and(|name| base(engine) != name) || !matches!(root.state(), RootState::Bound { .. }) {
            continue;
        }
        let slot = chosen.entry((home.clone(), base(engine).to_owned())).or_insert(root);
        if generation(root.name()) > generation(slot.name()) {
            *slot = root;
        }
    }
    chosen.into_iter().map(|((home, _), root)| (home, root)).collect()
}

/// Applies `edge` to root `engine` of `roots`; a write that changes nothing is done.
fn apply_to(roots: &mut Home<ManifestRoot, StoreLog>, engine: &str, edge: impl Into<RootEdge>, now: Timestamp) -> Result<bool, String> {
    match roots.apply(engine, edge, &(), now) {
        Ok(_) => Ok(true),
        Err(WriteError::Refused(RootRefusal::Unchanged)) => Ok(false),
        Err(WriteError::Refused(refusal)) => Err(format!("ManifestRoot {}: {}", base(engine), refused(&refusal))),
        Err(other) => Err(format!("ManifestRoot {}: {other:?}", base(engine))),
    }
}

/// What a refusal tells the operator whose write it refused.
fn refused(refusal: &RootRefusal) -> &'static str {
    match refusal {
        RootRefusal::Empty => "the write names no revision, reason or token",
        RootRefusal::Unchanged => "the write changes nothing",
        RootRefusal::Unreached => "the pass records a document it did not reach",
        RootRefusal::NoRequest => "no resolution of that document is requested under that token",
        RootRefusal::Unclaimed => "the resolution has not been started",
        RootRefusal::Settled => "the resolution is settled already; request it again",
        RootRefusal::Ended => "the root is retired",
    }
}

/// Reads `identity` again into the resident map: its current rows, or none once deleted.
fn reload(read: &mut Read<'_>, resident: &mut Resident, identity: &Identity) -> Result<(), StoreError> {
    if identity.kind != ROOT {
        return Ok(());
    }
    let key = (identity.home.clone(), identity.name.clone());
    match read.resolve(ROOT, &identity.name, &identity.home)?.map(|id| read.load::<Resource<ManifestRoot>>(id)).transpose()?.flatten() {
        Some(loaded) => {
            resident.created.insert(key.clone(), created_at(read, loaded.id)?);
            resident.roots.insert(key, loaded.value.with_identity(&loaded.name, loaded.version));
        }
        None => {
            resident.created.remove(&key);
            resident.roots.remove(&key);
        }
    }
    Ok(())
}

/// Reads every root homed at `home` into the resident map, in place of what it held.
fn rescan(read: &mut Read<'_>, resident: &mut Resident, home: &str) -> Result<(), StoreError> {
    resident.roots.retain(|(owner, _), _| owner != home);
    resident.created.retain(|(owner, _), _| owner != home);
    let mut after = None;
    loop {
        let page = read.scan::<Resource<ManifestRoot>>(home, after, 64)?;
        for id in page.ids {
            if let Some(loaded) = read.load::<Resource<ManifestRoot>>(id)? {
                resident.created.insert((home.to_owned(), loaded.name.clone()), created_at(read, id)?);
                resident.roots.insert((home.to_owned(), loaded.name.clone()), loaded.value.with_identity(&loaded.name, loaded.version));
            }
        }
        after = page.next;
        if after.is_none() {
            return Ok(());
        }
    }
}

/// The old document key an engine document name encodes, if it is one.
fn key_of(name: &DocumentName) -> Option<DocumentKey> {
    serde_json::from_value(serde_json::Value::String(name.0.to_string())).ok()
}

fn action(act: Act) -> ResolutionAction {
    match act {
        Act::Sync => ResolutionAction::Sync,
        Act::Adopt => ResolutionAction::Adopt,
    }
}

fn outcome(outcome: &Outcome) -> Option<ResolutionOutcome> {
    match outcome {
        Outcome::Requested => None,
        Outcome::Started => Some(ResolutionOutcome::Started),
        Outcome::Synced => Some(ResolutionOutcome::Synced),
        Outcome::Adopted => Some(ResolutionOutcome::Adopted),
        Outcome::Failed { reason } => Some(ResolutionOutcome::Failed(reason.to_string())),
    }
}

/// The view of root `root`, declared as `name`: its records in the old resource's vocabulary,
/// with `judged` (the last pass's judgement, at the root's home) for each document it covers.
fn view(
    name: &str,
    local: bool,
    root: &Resource<ManifestRoot>,
    judged: Option<&BTreeMap<DocumentKey, DocumentState>>,
    now: chrono::DateTime<chrono::Utc>,
) -> RootView {
    let spec = root.spec();
    let state = root.state();
    let mut documents: BTreeMap<DocumentKey, DocumentState> = judged.cloned().unwrap_or_default();
    let names: BTreeSet<&DocumentName> = spec
        .baselines
        .keys()
        .chain(spec.refusals.keys())
        .chain(spec.suspended.iter())
        .chain(spec.resolutions.keys())
        .chain(spec.removals.keys())
        .collect();
    for document in names {
        let Some(key) = key_of(document) else { continue };
        let entry = documents.entry(key).or_insert_with(|| {
            let refusal = spec.refusals.get(document);
            DocumentState {
                phase: if spec.removals.contains_key(document) {
                    if refusal.is_some() {
                        DocumentPhase::Orphaned
                    } else {
                        DocumentPhase::Deleted
                    }
                } else if refusal.is_some() {
                    DocumentPhase::Refused
                } else if spec.suspended.contains(document) {
                    DocumentPhase::Suspended
                } else {
                    DocumentPhase::Applied
                },
                reason: refusal.map(|refusal| refusal.reason.to_string()),
                live_hash: None,
                desired_hash: None,
                baseline_hash: None,
                observed_at: refusal.and_then(|refusal| refusal.since.to_datetime()).unwrap_or(now),
                resolved_token: None,
                resolution_outcome: None,
                removed_in: None,
            }
        });
        // The records are the decided state; the judgement only adds what they do not hold.
        entry.baseline_hash = spec.baselines.get(document).map(Text::to_string);
        entry.removed_in = spec.removals.get(document).map(Text::to_string);
        if let Some(resolution) = spec.resolutions.get(document) {
            let settled = outcome(&resolution.outcome);
            entry.resolved_token = settled.is_some().then(|| resolution.token.to_string());
            entry.resolution_outcome = settled;
        }
    }
    let stalled = match (state.source_error(), state.source_failed_at()) {
        (Some(error), at) => Some(root_stall(name, error.to_string(), at.and_then(|at| at.to_datetime()).unwrap_or(now))),
        (None, _) => {
            let refused: Vec<_> = spec.refusals.iter().filter_map(|(document, refusal)| Some((key_of(document)?, refusal))).collect();
            let evidence = refusal_evidence(refused.iter().map(|(key, refusal)| (key, refusal.reason.as_str())));
            let began = refused.iter().map(|(_, refusal)| refusal.since).min();
            evidence.map(|evidence| root_stall(name, evidence, began.and_then(|at| at.to_datetime()).unwrap_or(now)))
        }
    };
    RootView {
        name: name.to_owned(),
        local,
        spec: ManifestRootSpec {
            binding: state.binding().cloned(),
            host: spec.host.to_string(),
            path: spec.path.to_string(),
            source: spec.source.to_string(),
            suspended: spec.suspended.iter().filter_map(key_of).collect(),
            resolutions: spec
                .resolutions
                .iter()
                .filter_map(|(document, record)| {
                    Some((
                        key_of(document)?,
                        Resolution { action: action(record.act), token: record.token.to_string(), requested_by: record.by.to_string() },
                    ))
                })
                .collect(),
        },
        status: ManifestRootStatus {
            applied_revision: state.applied().map(Text::to_string),
            source_error: state.source_error().map(Text::to_string),
            documents,
            stalled,
        },
    }
}

fn names(keys: impl IntoIterator<Item = DocumentKey>) -> Result<BTreeSet<String>, String> {
    keys.into_iter().map(|key| document_name(&key).map(|name| name.0.into())).collect()
}

#[async_trait::async_trait]
impl ManifestRoots for EngineManifestRoots {
    async fn root(&self, _namespace: &str, name: &str) -> Result<Option<RootView>, String> {
        let resident = self.refresh()?;
        let mut views = self.views(&resident, Some(name));
        // A root is declared by one host; prefer this home's copy where two hosts hold one.
        views.sort_by_key(|view| !view.local);
        Ok(views.into_iter().next())
    }

    async fn roots(&self, _namespace: &str) -> Result<Vec<RootView>, String> {
        let resident = self.refresh()?;
        Ok(self.views(&resident, None))
    }

    async fn declare(&self, namespace: &str, name: &str, declaration: RootDeclaration) -> Result<RootView, String> {
        if name.contains('.') {
            // `.` separates a name from its generation.
            return Err(format!("ManifestRoot {name}: a declared name must not contain '.'"));
        }
        let now = self.now();
        {
            // One lock from reading the live generation to creating the next, so two declarations
            // of one name cannot both open the same generation, or retire one and open none.
            let mut roots = locked(&self.roots);
            let live = roots
                .resources()
                .filter(|root| base(root.name()) == name && matches!(root.state(), RootState::Bound { .. }))
                .max_by_key(|root| generation(root.name()))
                .map(|root| (root.name().to_owned(), root.spec().clone()));
            let mut open = true;
            if let Some((engine, spec)) = live {
                let moved = spec.host != declaration.host || spec.path != declaration.path || spec.source != declaration.source;
                if moved && !declaration.ops {
                    return Err(if spec.host != declaration.host {
                        format!("ManifestRoot {name} belongs to another host")
                    } else {
                        format!("ManifestRoot {name} has a conflicting declaration")
                    });
                }
                if moved {
                    // An ops binding that moved its path or source is a new declaration: the request
                    // is fixed, so the old root retires and the next generation opens.
                    apply_to(&mut roots, &engine, Retire {}, now)?;
                } else {
                    apply_to(&mut roots, &engine, Rebind { binding: declaration.binding.clone() }, now)?;
                    open = false;
                }
            }
            if open {
                let last = roots.resources().filter(|root| base(root.name()) == name).map(|root| generation(root.name())).max();
                let next = generation_name(name, last.map_or(0, |last| last + 1));
                let request = RootRequest {
                    host: declaration.host.clone(),
                    path: declaration.path.clone(),
                    source: declaration.source.clone(),
                    binding: declaration.binding.clone(),
                };
                roots.create(next, request, &(), now).map_err(|error| format!("declare ManifestRoot {name}: {error:?}"))?;
            }
        }
        self.root(namespace, name).await?.ok_or_else(|| format!("ManifestRoot {name} vanished"))
    }

    async fn retire(&self, _namespace: &str, name: &str) -> Result<(), String> {
        match self.live(name) {
            Some(engine) => self.apply(&engine, Retire {}).map(drop),
            None => Ok(()),
        }
    }

    async fn record_pass(&self, _namespace: &str, name: &str, pass: PassReport) -> Result<(), String> {
        let engine = self.live_or_missing(name)?;
        let refused = refusals(&pass);
        let applied = Applied {
            revision: pass.revision.clone(),
            complete: pass.complete,
            reached: names(pass.documents.keys().cloned())?,
            baselines: pass
                .documents
                .iter()
                .filter_map(|(key, document)| document.baseline_hash.as_ref().map(|hash| (key, hash)))
                .map(|(key, hash)| document_name(key).map(|name| (name.0.into(), hash.clone())))
                .collect::<Result<_, _>>()?,
            refusals: refused
                .iter()
                .map(|(key, reason)| document_name(key).map(|name| (name.0.into(), reason.clone())))
                .collect::<Result<_, _>>()?,
            removals: removals(&pass)
                .iter()
                .map(|(key, revision)| document_name(key).map(|name| (name.0.into(), revision.clone())))
                .collect::<Result<_, _>>()?,
        };
        self.apply(&engine, applied)?;
        // The judgement follows the records just written; the settlements below are each their own
        // write, and a pass that fails among them is repeated whole by the next, which the claimed
        // check and `Unchanged` absorb.
        {
            let mut judged = locked(&self.judged);
            let before = judged.insert(engine.clone(), pass.documents.clone());
            if before.as_ref() != Some(&pass.documents) {
                let count = locked(&self.unlogged).record([base(&engine).to_owned()]);
                self.judged_changes.send_replace(count);
            }
        }
        // Settle each resolution the pass claimed and finished.
        let resolutions = locked(&self.roots).get(&engine).map(|root| root.spec().resolutions.clone()).unwrap_or_default();
        for (key, document) in &pass.documents {
            let (Some(token), Some(finished)) = (&document.resolved_token, &document.resolution_outcome) else { continue };
            let settled = match finished {
                ResolutionOutcome::Started => continue,
                ResolutionOutcome::Synced => Outcome::Synced,
                ResolutionOutcome::Adopted => Outcome::Adopted,
                ResolutionOutcome::Failed(reason) => Outcome::Failed { reason: reason.as_str().into() },
            };
            let document_key = document_name(key)?;
            let claimed = resolutions.get(&document_key).is_some_and(|record| record.token == *token && record.outcome == Outcome::Started);
            if claimed {
                self.apply(&engine, Resolve { document: document_key.0.into(), token: token.clone(), outcome: settled })?;
            }
        }
        Ok(())
    }

    async fn record_source(&self, _namespace: &str, name: &str, revision: Option<String>, error: Option<&str>) -> Result<(), String> {
        let engine = self.live_or_missing(name)?;
        match (error, revision) {
            (Some(error), _) => self.apply(&engine, SourceFailed { error: error.to_owned() }).map(drop),
            // A source with no documents of its own loaded whole: a complete pass that reached none.
            (None, Some(revision)) => self
                .apply(
                    &engine,
                    Applied {
                        revision,
                        complete: true,
                        reached: BTreeSet::new(),
                        baselines: BTreeMap::new(),
                        refusals: BTreeMap::new(),
                        removals: BTreeMap::new(),
                    },
                )
                .map(drop),
            (None, None) => Ok(()),
        }
    }

    async fn claim_resolution(&self, _namespace: &str, name: &str, key: &DocumentKey, token: &str) -> Result<bool, String> {
        let engine = self.live_or_missing(name)?;
        let edge = Resolve { document: document_name(key)?.0.into(), token: token.to_owned(), outcome: Outcome::Started };
        match locked(&self.roots).apply(&engine, edge, &(), self.now()) {
            Ok(_) => Ok(true),
            Err(WriteError::Refused(RootRefusal::NoRequest | RootRefusal::Settled | RootRefusal::Unchanged)) => Ok(false),
            Err(WriteError::Refused(refusal)) => Err(format!("ManifestRoot {name}: {}", refused(&refusal))),
            Err(other) => Err(format!("ManifestRoot {name}: {other:?}")),
        }
    }

    async fn request_resolution(
        &self,
        _namespace: &str,
        name: &str,
        key: &DocumentKey,
        action: ResolutionAction,
        requested_by: &str,
    ) -> Result<String, String> {
        let engine = self.live_or_missing(name)?;
        let token = uuid::Uuid::new_v4().to_string();
        let act = match action {
            ResolutionAction::Sync => Act::Sync,
            ResolutionAction::Adopt => Act::Adopt,
        };
        let by = if requested_by.is_empty() { "unknown".to_owned() } else { requested_by.to_owned() };
        self.apply(&engine, RequestResolution { document: document_name(key)?.0.into(), act, token: token.clone(), by })?;
        Ok(token)
    }

    async fn set_suspended(&self, _namespace: &str, name: &str, key: &DocumentKey, suspended: bool) -> Result<(), String> {
        let engine = self.live_or_missing(name)?;
        let document = document_name(key)?.0;
        if suspended {
            self.apply(&engine, Suspend { document: document.into() }).map(drop)
        } else {
            self.apply(&engine, Unsuspend { document: document.into() }).map(drop)
        }
    }
}

impl std::fmt::Debug for EngineManifestRoots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineManifestRoots").field("home", &self.home).finish_non_exhaustive()
    }
}

const ROOT_KIND: &str = "ManifestRoot";

/// A root as the resource kind serves it.
type RootRecord = flotilla_resources::engine_records::Record<flotilla_resources::ManifestRoot>;

impl EngineManifestRoots {
    /// Every home's live root (named `name`, when given) as the resource.
    fn objects(&self, name: Option<&str>) -> Result<Vec<RootRecord>, String> {
        let resident = self.refresh()?;
        live_roots(&resident, name)
            .into_iter()
            .map(|(home, root)| {
                let view = self.view(&home, root);
                // The live generation's creation: a rebind opens the next generation as a new record.
                let created_at = resident
                    .created
                    .get(&(home.clone(), root.name().to_owned()))
                    .copied()
                    .ok_or_else(|| format!("{ROOT_KIND} {} at {home} has no creation time", root.name()))?;
                Ok(RootRecord {
                    name: view.name,
                    home,
                    version: root.version().0,
                    created_at,
                    labels: BTreeMap::new(),
                    annotations: BTreeMap::new(),
                    spec: view.spec,
                    status: Some(view.status),
                })
            })
            .collect()
    }
}

impl flotilla_store::ServesKinds for EngineManifestRoots {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![flotilla_resources::engine_records::KindPort::of::<flotilla_resources::ManifestRoot>(self.clone())]
    }
}

/// The generic resource verbs read roots; a root is written only by its home's manifest
/// reconciler and the `flotilla manifest` commands.
#[async_trait::async_trait]
impl flotilla_resources::engine_records::KindRecords<flotilla_resources::ManifestRoot> for EngineManifestRoots {
    fn codes(&self) -> Vec<KindCode> {
        vec![ROOT]
    }

    /// From a watch that reads the log after each commit, and from the judge of documents.
    fn ticks(&self) -> flotilla_resources::engine_records::Ticks {
        flotilla_resources::engine_records::Ticks::Followed
    }

    /// A judgement ticks as it changes.
    fn commit_mark(&self) -> Option<flotilla_resources::engine_records::CommitMark> {
        Some(super::commit_mark(&self.service, self.codes()))
    }

    /// This home's judgements of its roots' documents.
    fn unlogged_changes(&self) -> Option<u64> {
        Some(locked(&self.unlogged).count())
    }

    fn ownership(&self) -> Ownership {
        ROOT_OWNERSHIP
    }

    fn home(&self) -> String {
        self.home.clone()
    }

    async fn get(&self, name: &str) -> Result<Option<RootRecord>, String> {
        let mut held = self.objects(Some(name))?;
        held.sort_by_key(|object| (object.home != self.home, object.home.clone()));
        Ok(held.into_iter().next())
    }

    async fn list(&self) -> Result<Vec<RootRecord>, String> {
        let mut by_name = BTreeMap::new();
        let mut objects = self.objects(None)?;
        objects.sort_by_key(|object| (object.home != self.home, object.home.clone()));
        for object in objects {
            by_name.entry(object.name.clone()).or_insert(object);
        }
        Ok(by_name.into_values().collect())
    }

    async fn sources(&self) -> Result<Vec<RootRecord>, String> {
        self.objects(None)
    }

    /// Positioned before the roots are read, so a change among them is named again, never missed.
    async fn positioned(&self) -> Result<(Vec<RootRecord>, LogPosition), String> {
        let position = self.position().await?;
        Ok((self.objects(None)?, position))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        let homes = self.refresh()?.follower.cursors().clone();
        Ok(LogPosition { homes, unlogged: Some(locked(&self.unlogged).read()) })
    }

    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        let (changed, homes) = match followed_since(&self.service, [ROOT], position)? {
            Ok(followed) => followed,
            Err(reason) => return Ok(Since::Expired(reason)),
        };
        let unlogged = locked(&self.unlogged);
        let mut names = match unlogged.since(position.unlogged.as_ref()) {
            Ok(names) => names,
            Err(reason) => return Ok(Since::Expired(reason)),
        };
        names.extend(changed.iter().map(|identity| base(&identity.name).to_owned()));
        Ok(Since::Changed { names, through: LogPosition { homes, unlogged: Some(unlogged.read()) } })
    }

    async fn copies(&self, name: &str) -> Result<Vec<RootRecord>, String> {
        self.objects(Some(name))
    }

    async fn apply(
        &self,
        name: &str,
        _version: Option<u64>,
        _labels: &BTreeMap<String, String>,
        _annotations: &BTreeMap<String, String>,
        _spec: &flotilla_resources::ManifestRootSpec,
    ) -> Result<RootRecord, flotilla_resources::engine_records::WriteError> {
        Err(ROOT_OWNERSHIP.refusal(name, &[]).into())
    }

    async fn set_status(
        &self,
        name: &str,
        _version: u64,
        _status: &flotilla_resources::ManifestRootStatus,
    ) -> Result<RootRecord, flotilla_resources::engine_records::WriteError> {
        Err(ROOT_OWNERSHIP.refusal(name, &[]).into())
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        Err(ROOT_OWNERSHIP.refusal(name, &[]))
    }

    async fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, String> {
        let watch = super::watch::EngineWatch::start(Arc::clone(&self.service), [ROOT]).map_err(|error| error.to_string())?;
        let logged = futures::stream::unfold(watch, |mut watch| async move {
            match watch.next(|_, _| Ok(())).await {
                Ok(()) => Some(((), watch)),
                Err(error) => {
                    tracing::warn!(%error, "ManifestRoot records watch ended");
                    None
                }
            }
        });
        let mut judged = self.judged_changes.subscribe();
        judged.mark_unchanged();
        // The port is gone once its sender is; the log alone ticks from then on.
        let judged = futures::stream::unfold(judged, |mut judged| async move {
            judged.changed().await.ok()?;
            Some(((), judged))
        });
        Ok(Box::pin(futures::stream::select(logged, judged)))
    }
}

/// A root is written only by its home's manifest reconciler, from its declared source.
const ROOT_OWNERSHIP: Ownership = Ownership::written_by(
    ROOT_KIND,
    OwnerRule::Home,
    "its home's manifest reconciler, from its declared source",
    "resolve its documents with `flotilla manifest`",
);
