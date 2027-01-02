//! Ownership-aware application of resource manifest directories.
//!
//! A document the root applied and a later revision no longer declares is pruned (#3992): the
//! root deletes the resource it owns (by its root and path annotations) while the live spec still
//! matches the root's baseline, through the kind's normal delete path, and otherwise keeps it and
//! reports it orphaned for an operator. Adoption remains an explicit operator act.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fmt,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

use flotilla_admission::project_ops::ProjectOperations;
use flotilla_charter::{
    charter_heads::{CharterHeads, Head, Reader},
    charter_store::{read_charter_source, AuthoringLocks},
};
use flotilla_muster::People;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    engine_records::Stamps,
    manifest_roots::{ManifestRoots, PassReport, RootDeclaration, RootView},
    CharterSource, DocumentKey, DocumentPhase, DocumentState, ManifestRootSpec, Resolution, ResolutionAction, ResolutionOutcome,
    ResourceError, LOCAL_RETRY_BACKOFF, MANAGED_BY_LABEL, ORIGIN_ROOT_ANNOTATION,
};
use flotilla_store::{read_resource_document, resource_document_spec_hash};
use flotilla_vcs::vcs::Vcs;
use futures::{
    stream::{BoxStream, SelectAll},
    FutureExt, StreamExt,
};
use rigging_process::atomic_write::{write_atomic, Durability};
use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tracing::{debug, info, warn};

use crate::{
    apply_order::{apply_order, Placed},
    charter_delegation::BoundCharterReader,
};

// Declared in flotilla-resources for the definitions import (#3824 layer 2b); this path goes with
// the annotation writers when the definitions move onto the engine (layer 2b-ii).
pub use flotilla_resources::definition_provenance::{
    IGNORED_FIELDS_ANNOTATION, MANIFEST_MANAGED_BY_VALUE, MANIFEST_PATH_ANNOTATION, MANIFEST_RECONCILER_ROOT_ANNOTATION,
    MANIFEST_REVISION_ANNOTATION, MANIFEST_SOURCE_ANNOTATION,
};
use flotilla_resources::{designation_refusal, DeclaredRole};
pub const LAST_APPLIED_HASH_ANNOTATION: &str = "flotilla.work/last-applied-hash";
pub const MANIFEST_BASELINE_HASH_ANNOTATION: &str = "flotilla.work/manifest-baseline-hash";

pub(crate) type LoadedManifestFile = (PathBuf, Result<Vec<Value>, String>);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ObjectIdentity {
    kind: String,
    namespace: String,
    name: String,
}

struct ManifestDocumentContext<'a> {
    path: &'a Path,
    revision: &'a str,
    key: &'a DocumentKey,
    identity: &'a ObjectIdentity,
}

/// One document of a revision: the `index`th of the file at `path`.
struct DeclaredDocument {
    path: PathBuf,
    index: usize,
    key: DocumentKey,
    identity: Result<ObjectIdentity, String>,
    document: Value,
}

/// What an operator asked of `key` and no pass has done yet.
fn pending_resolution<'a>(spec: &'a ManifestRootSpec, key: &DocumentKey, previous: Option<&DocumentState>) -> Option<&'a Resolution> {
    let resolved = previous.and_then(|state| state.resolved_token.as_deref());
    spec.resolutions.get(key).filter(|resolution| resolved != Some(resolution.token.as_str()))
}

/// The order `declared` is applied in: each document after those of the revision it is refused
/// without, and otherwise as the files hold them. A suspended document is not written, and one being
/// adopted takes the live spec, so neither waits for what its file refers to.
fn revision_order(declared: &[DeclaredDocument], spec: &ManifestRootSpec, previous: &BTreeMap<DocumentKey, DocumentState>) -> Vec<Placed> {
    let adopting = |key: &DocumentKey| {
        pending_resolution(spec, key, previous.get(key)).is_some_and(|resolution| resolution.action == ResolutionAction::Adopt)
    };
    let mut places = BTreeMap::<_, Vec<usize>>::new();
    for (place, document) in declared.iter().enumerate() {
        if let Ok(ObjectIdentity { kind, namespace, name }) = &document.identity {
            let kind = flotilla_store::canonical_resource_kind(kind).unwrap_or(kind);
            places.entry((kind, namespace.as_str(), name.as_str())).or_default().push(place);
        }
    }
    let requires = declared.iter().map(|document| {
        let Ok(identity) = &document.identity else { return BTreeSet::new() };
        if spec.suspended.contains(&document.key) || adopting(&document.key) {
            return BTreeSet::new();
        }
        // One that does not decode is refused for that as it is applied.
        let required = flotilla_store::required_records(&document.document).unwrap_or_default();
        let declared = required.iter().filter_map(|(kind, name)| places.get(&(*kind, identity.namespace.as_str(), name.as_str())));
        declared.flatten().copied().collect()
    });
    apply_order(requires.collect())
}

impl fmt::Display for ObjectIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}/{}", self.kind, self.namespace, self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestDocumentError {
    pub path: PathBuf,
    pub reason: String,
}

impl fmt::Display for ManifestDocumentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path.display(), self.reason)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ManifestPassReport {
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub drifted: usize,
    pub unmanaged: usize,
    /// Documents no longer declared whose resources this pass deleted.
    pub deleted: usize,
    /// Documents no longer declared whose resources are kept for an operator.
    pub orphaned: usize,
    pub errors: Vec<ManifestDocumentError>,
}

/// Where a root's documents are read from.
enum RootOrigin {
    /// The root's own directory, applied as `revision` whatever it holds.
    Unbound {
        revision: String,
    },
    Charter {
        source: CharterSource,
        cache: PathBuf,
    },
}

/// The kinds a root's passes read, each followed from before it was first read.
#[derive(Default)]
struct RecordChanges {
    followed: BTreeSet<&'static str>,
    ticks: SelectAll<BoxStream<'static, ()>>,
}

impl RecordChanges {
    /// Follows each of `kinds` not followed yet.
    async fn follow(&mut self, reads: &ResourceReads, kinds: impl IntoIterator<Item = &'static str>) -> Result<(), String> {
        for kind in kinds {
            if !self.followed.contains(kind) {
                self.ticks.push(reads.ticks(kind).await.map_err(|error| format!("follow {kind} records: {error}"))?);
                self.followed.insert(kind);
            }
        }
        Ok(())
    }
}

pub struct ResourceManifestReconciler {
    reads: ResourceReads,
    roots: Arc<dyn ManifestRoots>,
    default_namespace: String,
    root: PathBuf,
    source: String,
    reconciler_root: String,
    binding: Option<CharterSource>,
    fixed_revision: Option<String>,
    vcs: Option<Arc<dyn Vcs>>,
    warned_unmanaged: HashSet<ObjectIdentity>,
    warned_drift: HashSet<(ObjectIdentity, String, Option<String>)>,
    follow_cache: Option<PathBuf>,
    /// The fleet this host belongs to, which a FleetDesignation document must name (#4980).
    fleet: Option<String>,
    /// Where a FleetDesignation's roster must be held before it is taken (#5370).
    people: Option<Arc<People>>,
    /// The daemon's charter-authoring locks, which its project registration and refresh share.
    authoring: AuthoringLocks,
    /// Sends the standing roles registered charters declare to their projects' homes (#5633).
    operations: Option<Arc<dyn ProjectOperations>>,
    /// Follows the sources this root is read from.
    heads: Arc<CharterHeads>,
}

/// The private cache unbound declared roots fetch their sources into, under the daemon's state
/// directory and never inside a development checkout (#4862).
pub(crate) fn manifest_follow_cache(state_dir: &Path) -> PathBuf {
    state_dir.join("manifest-sources")
}

/// `root`'s path below the top level of the Git checkout holding it, and the file naming that
/// checkout's branch, found from the filesystem.
fn checkout_place(root: &Path) -> Result<(String, PathBuf), String> {
    let root = std::fs::canonicalize(root).map_err(|error| format!("manifest checkout {}: {error}", root.display()))?;
    let top = root
        .ancestors()
        .find(|directory| directory.join(".git").exists())
        .ok_or_else(|| format!("manifest directory {} is not in a Git checkout", root.display()))?;
    let relative = root.strip_prefix(top).map_err(|error| error.to_string())?;
    let relative = relative.to_str().ok_or_else(|| format!("manifest directory {} is not UTF-8", root.display()))?;
    let record = top.join(".git");
    // A linked worktree's is a file saying where its own record is.
    let linked = std::fs::read_to_string(&record).ok();
    let record = match linked.as_deref().and_then(|link| link.trim().strip_prefix("gitdir: ")) {
        Some(linked) => top.join(linked),
        None => record,
    };
    Ok((relative.to_owned(), record.join("HEAD")))
}

pub(crate) fn manifest_root_name(host: &str, path: &Path, source: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(host.as_bytes());
    digest.update([0]);
    digest.update(source.as_bytes());
    digest.update([0]);
    digest.update(path.as_os_str().as_encoded_bytes());
    let digest = digest.finalize();
    format!("manifest-{}", hex::encode(&digest[..8]))
}

/// Declares this host's root for `path` and `source` through `roots`, refusing a root of that name
/// another host or source declares.
pub(crate) async fn materialize_manifest_root(
    roots: &dyn ManifestRoots,
    namespace: &str,
    path: &Path,
    source: &str,
    host: &str,
    binding: Option<CharterSource>,
) -> Result<RootView, String> {
    let declaration = RootDeclaration {
        host: host.to_string(),
        path: path.to_string_lossy().into_owned(),
        source: source.to_string(),
        binding,
        ops: false,
    };
    roots.declare(namespace, &manifest_root_name(host, path, source), declaration).await
}

pub(crate) async fn materialize_bound_manifest_root(
    roots: &dyn ManifestRoots,
    namespace: &str,
    config: &flotilla_config::ResourceManifestsConfig,
) -> Result<(), String> {
    if let Some(binding) = &config.binding {
        binding.validate()?;
    }
    materialize_manifest_root(roots, namespace, &config.dir, &config.source, &config.reconciler_root, config.binding.clone())
        .await
        .map(drop)
}

/// Logs what a pass over `root` refused, and what it wrote.
fn tell_pass(root: &Path, report: &ManifestPassReport) {
    for error in &report.errors {
        warn!(path = %error.path.display(), reason = %error.reason, "manifest document rejected");
    }
    if report.created > 0 || report.updated > 0 || report.deleted > 0 {
        info!(
            root = %root.display(),
            created = report.created,
            updated = report.updated,
            unchanged = report.unchanged,
            drifted = report.drifted,
            unmanaged = report.unmanaged,
            deleted = report.deleted,
            orphaned = report.orphaned,
            errors = report.errors.len(),
            "manifest reconciliation pass applied desired state"
        );
    }
}

impl ResourceManifestReconciler {
    /// A reconciler of the manifests under `root`, recording each pass through `roots` (the
    /// daemon's ManifestRoots) under `authoring` (the daemon's charter-authoring locks).
    pub(crate) fn new(
        reads: ResourceReads,
        roots: Arc<dyn ManifestRoots>,
        authoring: AuthoringLocks,
        default_namespace: impl Into<String>,
        root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            authoring,
            roots,
            reads,
            default_namespace: default_namespace.into(),
            root: root.into(),
            source: "local".to_string(),
            reconciler_root: "local".to_string(),
            binding: None,
            fixed_revision: Some("unversioned".to_string()),
            vcs: None,
            warned_unmanaged: HashSet::new(),
            warned_drift: HashSet::new(),
            follow_cache: None,
            fleet: None,
            people: None,
            operations: None,
            heads: Arc::default(),
        }
    }

    /// Sends the standing roles registered charters declare through `operations`.
    pub fn with_project_operations(mut self, operations: Arc<dyn ProjectOperations>) -> Self {
        self.operations = Some(operations);
        self
    }

    /// Sends `standing`, every role each registered project declares, to its project's home, unless
    /// that home holds the same already; whether each home holds its own now. Those not taken are
    /// sent again by the next pass, or as the home answers again.
    async fn declare_standing(&self, standing: BTreeMap<(String, String), Vec<DeclaredRole>>) -> bool {
        let Some(operations) = &self.operations else { return true };
        let mut taken = true;
        for ((namespace, project), roles) in standing {
            if operations.standing_roles_taken(&namespace, &project, &roles) {
                continue;
            }
            if let Err(reason) = operations.declare_standing_roles(&namespace, &project, roles).await {
                debug!(%project, %reason, "a registered project's standing roles were not taken by its home");
                taken = false;
            }
        }
        taken
    }

    /// Refuses a revision whose FleetDesignation names a fleet other than `fleet`, or none, or
    /// lists no homes, as the root's source failure (#4980).
    pub fn with_fleet(mut self, fleet: Option<String>) -> Self {
        self.fleet = fleet;
        self
    }

    /// Refuses a revision whose FleetDesignation names a roster `people` doesn't hold, until it does.
    pub fn with_people(mut self, people: Arc<People>) -> Self {
        self.people = Some(people);
        self
    }

    /// Why a FleetDesignation document of `files` is not one this host's fleet takes.
    fn fleet_refusal(&self, files: &[LoadedManifestFile]) -> Option<String> {
        let fleet = self.fleet.as_ref()?;
        files.iter().find_map(|(path, parsed)| {
            parsed
                .as_ref()
                .ok()?
                .iter()
                .filter(|document| document.get("kind").and_then(Value::as_str) == Some("FleetDesignation"))
                .find_map(|document| {
                    let roster = document.pointer("/spec/roster").and_then(Value::as_str);
                    let not_held = || self.people.as_ref().and_then(|people| people.charter_refusal(roster));
                    designation_refusal(document, Some(fleet)).or_else(not_held)
                })
                .map(|refusal| format!("{}: the charter's FleetDesignation {refusal}", path.display()))
        })
    }

    fn root_name(&self) -> String {
        manifest_root_name(&self.reconciler_root, &self.root, &self.source)
    }

    pub fn with_declared_source(mut self, source: impl Into<String>, reconciler_root: impl Into<String>) -> Self {
        self.source = source.into();
        self.reconciler_root = reconciler_root.into();
        self.fixed_revision = None;
        self
    }

    pub fn with_binding(mut self, binding: Option<CharterSource>) -> Self {
        self.binding = binding;
        self
    }

    pub fn with_vcs(mut self, vcs: Arc<dyn Vcs>) -> Self {
        self.vcs = Some(vcs);
        self
    }

    /// Follows this root's sources in `heads`, which the daemon observes.
    pub fn with_heads(mut self, heads: Arc<CharterHeads>) -> Self {
        self.heads = heads;
        self
    }

    /// The private object cache an unbound declared root fetches its source into (#4862).
    pub fn with_follow_cache(mut self, cache: impl Into<PathBuf>) -> Self {
        self.follow_cache = Some(cache.into());
        self
    }

    #[cfg(test)]
    fn with_revision(mut self, revision: impl Into<String>) -> Self {
        self.fixed_revision = Some(revision.into());
        self
    }

    /// Reconciles the root at the start, then as a source it is read from moves, a record of a
    /// kind it reads changes or the fleet's people do. Each is told again from the start by a reconciler started anew. A
    /// pass that left something undone is made again on a backoff.
    pub async fn run(mut self) -> Result<(), ResourceError> {
        let mut last_root_error = None;
        // A charter waiting for its fleet's roster is read again as the roster comes.
        let mut people = self.people.as_ref().map(|people| people.changes());
        let mut moves = self.heads.moves(Reader::Manifests);
        let mut changes = RecordChanges::default();
        let mut failures = 0;
        loop {
            if let Some(people) = &mut people {
                people.borrow_and_update();
            }
            // A deleted declaration is restored by the daemon materializer on
            // the next supervised start, not by the status-only reconciler.
            if self.roots.root(&self.default_namespace, &self.root_name()).await.map_err(ResourceError::other)?.is_none() {
                return Err(ResourceError::not_found(format!("ManifestRoot {}", self.root_name())));
            }
            let done = match self.reconcile_following(&mut changes).await {
                Ok((report, declared)) => {
                    if let Some(previous) = last_root_error.take() {
                        info!(root = %self.root.display(), %previous, "manifest directory recovered");
                    }
                    tell_pass(&self.root, &report);
                    report.errors.is_empty() && declared
                }
                Err(error) => {
                    if last_root_error.as_deref() != Some(error.as_str()) {
                        warn!(root = %self.root.display(), %error, "manifest directory unavailable; reconciliation will retry");
                        last_root_error = Some(error);
                    }
                    false
                }
            };
            failures = if done { 0 } else { failures + 1 };
            // The retry reads every record again: the failed pass's own writes call for nothing sooner.
            while failures > 0 && changes.ticks.next().now_or_never().flatten().is_some() {}
            tokio::select! {
                () = moves.next() => {}
                // The reconciler holds the sender.
                Ok(()) = async { people.as_mut().expect("the people a manifest root reads").changed().await }, if people.is_some() => {}
                changed = changes.ticks.next(), if !changes.followed.is_empty() => {
                    changed.ok_or_else(|| ResourceError::other("the records a manifest root reads can no longer be followed"))?;
                }
                () = tokio::time::sleep(LOCAL_RETRY_BACKOFF.delay(failures)), if failures > 0 => {}
            }
            moves.gathered().await;
            while let Some(Some(())) = changes.ticks.next().now_or_never() {}
        }
    }

    #[cfg(test)]
    async fn reconcile_once_for_test(&mut self) -> Result<ManifestPassReport, String> {
        materialize_bound_manifest_root(
            &*self.roots,
            &self.default_namespace,
            &flotilla_config::ResourceManifestsConfig {
                binding: self.binding.clone(),
                dir: self.root.clone(),
                source: self.source.clone(),
                reconciler_root: self.reconciler_root.clone(),
                git_credential: None,
            },
        )
        .await?;
        self.reconcile_once().await
    }

    /// One pass on its own.
    pub async fn reconcile_once(&mut self) -> Result<ManifestPassReport, String> {
        Ok(self.reconcile_following(&mut RecordChanges::default()).await?.0)
    }

    /// One pass, following in `changes` the kinds it reads; and whether every standing role it read
    /// was taken by its home.
    async fn reconcile_following(&mut self, changes: &mut RecordChanges) -> Result<(ManifestPassReport, bool), String> {
        let lock = self.authoring.namespace(&self.default_namespace);
        let guard = lock.lock().await;
        let result = self.reconcile_pass(changes).await;
        self.retire_unused_caches().await;
        // The home's own passes take the lock while they hold theirs.
        drop(guard);
        let (report, standing) = result?;
        let declared = self.declare_standing(standing).await;
        Ok((report, declared))
    }

    /// Retire this root's unused object caches (#2743). Retention is
    /// housekeeping: a failure is logged and never refuses the source.
    async fn retire_unused_caches(&self) {
        let Some(vcs) = self.vcs.as_deref() else {
            return;
        };
        let cache = match (&self.binding, &self.fixed_revision) {
            (Some(CharterSource::Repository { .. }), _) => Some(self.root.as_path()),
            (None, None) => self.follow_cache.as_deref(),
            _ => None,
        };
        if let Some(cache) = cache {
            if let Err(error) = flotilla_charter::charter_store::retire_unused_caches(cache, vcs).await {
                warn!(cache = %cache.display(), %error, "charter cache retention failed");
            }
        }
        let delegated = self.root.with_extension("charter-cache");
        if let Err(error) = BoundCharterReader::new(&delegated, Some(vcs)).retire_unused().await {
            warn!(cache = %delegated.display(), %error, "delegated charter cache retention failed");
        }
    }

    /// Applies the root's documents, returning with them the standing roles its registered projects
    /// declare.
    async fn reconcile_pass(
        &mut self,
        changes: &mut RecordChanges,
    ) -> Result<(ManifestPassReport, BTreeMap<(String, String), Vec<DeclaredRole>>), String> {
        // Followed before the records are read: a change during the pass calls for another.
        changes.follow(&self.reads, ["ManifestRoot", "Project", "FleetDesignation", "ImageLayer"]).await?;
        let root_resource = self
            .roots
            .root(&self.default_namespace, &self.root_name())
            .await
            .map_err(|error| format!("read ManifestRoot: {error}"))?
            .ok_or_else(|| format!("read ManifestRoot: {} is not declared", self.root_name()))?;
        let source = match self.locate_source().await {
            Ok(source) => source,
            Err(error) => {
                self.publish_source_failure(&error).await?;
                return Err(error);
            }
        };
        let delegated_cache = self.root.with_extension("charter-cache");
        let (revision, mut files) = match self.load_inputs(&source).await {
            Ok(inputs) => inputs,
            Err(error) => {
                self.publish_source_failure(&error).await?;
                return Err(error);
            }
        };
        let reader = BoundCharterReader::new(&delegated_cache, self.vcs.as_deref()).following(&self.heads);
        let mut standing = BTreeMap::new();
        let registered = match flotilla_charter::charter_store::source_read(crate::charter_delegation::expand_registered_charters(
            &files,
            &revision,
            &self.default_namespace,
            &crate::charter_delegation::CharterCatalogReads::of(&self.reads),
            &reader,
        ))
        .await
        {
            Ok(Some(expanded)) => {
                files = expanded.files;
                standing = expanded.standing;
                true
            }
            Ok(None) => false,
            Err(error) => {
                self.publish_source_failure(&error).await?;
                return Err(error);
            }
        };
        if registered {
            for (path, parsed) in &files {
                for document in parsed.as_ref().map_err(Clone::clone)? {
                    if document.get("kind").and_then(Value::as_str) != Some("Project") {
                        continue;
                    }
                    let identity = document_identity(document, &self.default_namespace)?;
                    match self.reads.get(&identity.namespace, &identity.kind, &identity.name).await {
                        Ok(existing) => {
                            let annotations = string_map(&existing.value, "annotations")?;
                            if let Some(other) =
                                annotations.get(MANIFEST_RECONCILER_ROOT_ANNOTATION).filter(|other| **other != self.root_name())
                            {
                                let error = format!(
                                    "Project `{identity}` claimed by two sources: ManifestRoot/{other} and ManifestRoot/{} ({})",
                                    self.root_name(),
                                    path.display()
                                );
                                self.publish_source_failure(&error).await?;
                                return Err(error);
                            }
                        }
                        Err(ResourceError::NotFound { .. }) => {}
                        Err(error) => return Err(error.to_string()),
                    }
                }
            }
        }
        // A charter of another fleet is refused whole, before any resource writes (#4980).
        if let Some(error) = self.fleet_refusal(&files) {
            self.publish_source_failure(&error).await?;
            return Err(error);
        }
        // A bound revision is accepted as a whole. Validate all documents before
        // any resource writes, including typed specs and duplicate identities.
        if self.binding.is_some() || registered {
            let mut identities = HashSet::new();
            let validation = files.iter().try_for_each(|(path, parsed)| {
                for document in parsed.as_ref().map_err(|error| format!("{}: {error}", path.display()))? {
                    read_resource_document(document).map(drop).map_err(|error| format!("{}: {error}", path.display()))?;
                    let identity = document_identity(document, &self.default_namespace)?;
                    if !identities.insert(identity.clone()) {
                        return Err(format!("duplicate charter document {identity}"));
                    }
                }
                Ok::<_, String>(())
            });
            if let Err(error) = validation {
                self.publish_source_failure(&error).await?;
                return Err(error);
            }
        }
        // Delegated project image layers are removed with their directory
        // (ADR 0062); collect this candidate's layers before applying it.
        let charter_layers = registered.then(|| {
            files
                .iter()
                .filter_map(|(_, parsed)| parsed.as_ref().ok())
                .flatten()
                .filter(|document| document.get("kind").and_then(Value::as_str) == Some("ImageLayer"))
                .filter_map(|document| document_identity(document, &self.default_namespace).ok())
                .map(|identity| (identity.namespace, identity.name))
                .collect::<BTreeSet<_>>()
        });
        let mut report = ManifestPassReport::default();
        let previous = root_resource.status.documents.clone();
        let declared = files.iter().filter_map(|(_, parsed)| parsed.as_ref().ok()).flatten();
        let declared = declared.filter_map(|document| document.get("kind").and_then(Value::as_str));
        let removed = previous.keys().map(|key| key.kind.as_str());
        let kinds: BTreeSet<_> = declared.chain(removed).filter_map(|kind| flotilla_store::canonical_resource_kind(kind).ok()).collect();
        changes.follow(&self.reads, kinds).await?;
        let mut documents = BTreeMap::new();
        // Files this revision holds but that did not yield every document's identity: they may
        // still declare a document the root applied, so none of theirs is judged removed.
        let mut unread = BTreeSet::new();
        let mut declared = Vec::new();
        for (path, parsed) in files {
            let relative = path.strip_prefix(&self.root).unwrap_or(&path).to_path_buf();
            let parsed = match parsed {
                Ok(parsed) => parsed,
                Err(reason) => {
                    unread.insert(relative.to_string_lossy().into_owned());
                    let key = DocumentKey {
                        path: relative.to_string_lossy().into_owned(),
                        kind: String::new(),
                        namespace: String::new(),
                        name: String::new(),
                    };
                    let state = refused_state(reason.clone(), previous.get(&key));
                    documents.insert(key, state);
                    report.errors.push(ManifestDocumentError { path: relative, reason });
                    continue;
                }
            };
            for (index, document) in parsed.into_iter().enumerate() {
                let identity = document_identity(&document, &self.default_namespace);
                let key = match &identity {
                    Ok(identity) => DocumentKey {
                        path: relative.to_string_lossy().into_owned(),
                        kind: identity.kind.clone(),
                        namespace: identity.namespace.clone(),
                        name: identity.name.clone(),
                    },
                    Err(_) => {
                        unread.insert(relative.to_string_lossy().into_owned());
                        DocumentKey {
                            path: relative.to_string_lossy().into_owned(),
                            kind: String::new(),
                            namespace: String::new(),
                            name: format!("#{}", index + 1),
                        }
                    }
                };
                declared.push(DeclaredDocument { path: relative.clone(), index, key, identity, document });
            }
        }
        let order = revision_order(&declared, &root_resource.spec, &previous);
        let keys: Vec<_> = declared.iter().map(|declared| declared.key.clone()).collect();
        let mut declared: Vec<_> = declared.into_iter().map(Some).collect();
        for Placed { document, circle } in order {
            let DeclaredDocument { path: relative, index, key, identity, document } =
                declared[document].take().expect("each document has one place");
            let document_revision = document
                .pointer("/metadata/annotations/flotilla.work~1charter-revision")
                .and_then(Value::as_str)
                .unwrap_or(&revision)
                .to_string();
            let result = match identity {
                Ok(identity) if !circle.is_empty() => {
                    let others =
                        circle.iter().map(|other| format!("{}/{}/{}", keys[*other].kind, keys[*other].namespace, keys[*other].name));
                    Err(format!(
                        "{identity} and {} refer to each other, so none of them can be applied first",
                        others.collect::<Vec<_>>().join(", ")
                    ))
                }
                Ok(identity) => {
                    self.reconcile_document(
                        ManifestDocumentContext { path: &relative, revision: &document_revision, key: &key, identity: &identity },
                        document,
                        &root_resource.spec,
                        previous.get(&key),
                        &mut report,
                    )
                    .await
                }
                Err(reason) => Err(reason),
            };
            match result {
                Ok(state) => {
                    documents.insert(key, state);
                }
                Err(reason) => {
                    let state = refused_state(reason.clone(), previous.get(&key));
                    documents.insert(key, state);
                    let path = if index == 0 { relative.clone() } else { PathBuf::from(format!("{}#{}", relative.display(), index + 1)) };
                    report.errors.push(ManifestDocumentError { path, reason });
                }
            }
        }
        if let Some(desired) = &charter_layers {
            self.prune_charter_image_layers(desired).await?;
        }
        // A resource still declared, under another path, is not removed.
        let declared: BTreeSet<_> = documents.keys().map(|key| (key.kind.clone(), key.namespace.clone(), key.name.clone())).collect();
        for (key, state) in &previous {
            if documents.contains_key(key) || declared.contains(&(key.kind.clone(), key.namespace.clone(), key.name.clone())) {
                continue;
            }
            if unread.contains(&key.path) {
                documents.insert(key.clone(), state.clone());
                continue;
            }
            match self.judge_removed(key, state, &root_resource.spec, &revision, &mut report).await {
                Ok(Some(judged)) => {
                    documents.insert(key.clone(), judged);
                }
                Ok(None) => {}
                Err(reason) => {
                    // Judged again by the next pass; until then its records stand.
                    documents.insert(key.clone(), state.clone());
                    report.errors.push(ManifestDocumentError { path: PathBuf::from(&key.path), reason });
                }
            }
        }
        // Every declared document has a state by now, refused or not, and every removed one the root
        // still reports: the pass is complete, so it advances the applied revision and prunes the
        // records of the documents it did not reach (the ManifestRoot spec's rule). Refusals, drift
        // and orphans are judged from the records it leaves.
        let pass = PassReport { revision, complete: true, documents, at: flotilla_resources::clock::now() };
        self.roots.record_pass(&self.default_namespace, &self.root_name(), pass).await?;
        self.heads.settle(Reader::Manifests);
        Ok((report, standing))
    }

    /// Finds where the root's documents are read from, and follows it.
    async fn locate_source(&self) -> Result<RootOrigin, String> {
        let (source, cache) = if let Some(binding) = &self.binding {
            (binding.clone(), self.root.clone())
        } else if let Some(revision) = &self.fixed_revision {
            self.heads.read(Reader::Manifests, Head::Local(self.root.clone()));
            return Ok(RootOrigin::Unbound { revision: revision.clone() });
        } else {
            // Shim `clean-checkout-manifest-fallback`: an unbound declared root follows its `source`
            // repository's branch itself (#4862), fetched into the daemon's private cache; its
            // checkout names only the branch and the path below its top level, and its working tree
            // and HEAD are never read. Retires when every declared manifest source has an explicit
            // binding; a local directory stays available only as an explicit `local_directory` pin.
            let cache = self.follow_cache.clone().ok_or("manifest source cache unavailable")?;
            (self.followed_source().await?, cache)
        };
        self.heads.read(Reader::Manifests, Head::of(&source));
        Ok(RootOrigin::Charter { source, cache })
    }

    async fn load_inputs(&self, source: &RootOrigin) -> Result<(String, Vec<LoadedManifestFile>), String> {
        let (charter, cache) = match source {
            RootOrigin::Unbound { revision } => {
                let root = self.root.clone();
                let files = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || load_manifest_files(&root)))
                    .await
                    .map_err(|error| format!("manifest file loading task failed: {error}"))??;
                return Ok((revision.clone(), files));
            }
            RootOrigin::Charter { source, cache } => (source, cache),
        };
        let snapshot = read_charter_source(charter, cache, self.vcs.as_deref()).await?;
        let files = snapshot
            .files
            .into_iter()
            .filter(|(path, _)| {
                Path::new(path)
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| matches!(extension, "json" | "yaml" | "yml"))
            })
            .map(|(path, contents)| {
                let path = self.root.join(path);
                let parsed = parse_document_contents(&path, &contents);
                (path, parsed)
            })
            .collect();
        Ok((snapshot.revision, files))
    }

    /// The repository source an unbound declared root follows: its `source` URL, at the branch
    /// its checkout has checked out, below the path of `root` within that checkout.
    async fn followed_source(&self) -> Result<CharterSource, String> {
        let vcs = self.vcs.as_ref().ok_or("manifest VCS provider unavailable")?;
        let (path, head) = checkout_place(&self.root)?;
        // The checkout naming another branch is a move too.
        self.heads.read(Reader::Manifests, Head::Local(head));
        let branch = vcs
            .current_branch()
            .await
            .map_err(|error| format!("manifest checkout {} has no branch to follow: {error}", self.root.display()))?;
        let source =
            CharterSource::Repository { repo: self.source.as_str().into(), branch: branch.trim().into(), path: path.as_str().into() };
        source.validate().map_err(|error| {
            format!(
                "manifest source {} cannot be followed: {error}; bind [manifests.binding] to a repository, \
                 or pin a local directory with kind = \"local_directory\"",
                self.source
            )
        })?;
        Ok(source)
    }

    /// Delete delegated-charter ImageLayers this root authored that the
    /// current candidate no longer contains. Other layers are never touched.
    async fn prune_charter_image_layers(&self, desired: &BTreeSet<(String, String)>) -> Result<(), String> {
        let mut namespaces = desired.iter().map(|(namespace, _)| namespace.clone()).collect::<BTreeSet<_>>();
        namespaces.insert(self.default_namespace.clone());
        let root = self.root_name();
        let layers = self.reads.listed::<flotilla_resources::ImageLayer>();
        for namespace in namespaces {
            for layer in layers.local(&namespace).await.map_err(|error| error.to_string())? {
                let annotations = &layer.metadata.annotations;
                let authored = annotations.get(MANIFEST_RECONCILER_ROOT_ANNOTATION) == Some(&root)
                    && annotations.contains_key(crate::charter_delegation::CHARTER_SCOPE);
                if authored
                    && layer.metadata.deletion_timestamp.is_none()
                    && !desired.contains(&(namespace.clone(), layer.metadata.name.clone()))
                {
                    match layers.delete(&namespace, &layer.metadata.name).await {
                        Ok(_) | Err(ResourceError::NotFound { .. }) => {}
                        Err(error) => return Err(format!("delete ImageLayer {}: {error}", layer.metadata.name)),
                    }
                }
            }
        }
        Ok(())
    }

    /// Judges `key`, which the root reached before (`previous`) and this revision no longer
    /// declares (#3992). Its resource, while this root still owns it at that path, is deleted
    /// through the kind's delete path when its live spec matches the root's baseline, and is
    /// otherwise kept and reported Orphaned with the reason; both carry the revision that removed
    /// it. A Deleted report stands until the document is declared again. A document whose resource
    /// is gone, or is no longer this root's at that path, is no longer the root's to report.
    async fn judge_removed(
        &self,
        key: &DocumentKey,
        previous: &DocumentState,
        spec: &ManifestRootSpec,
        revision: &str,
        report: &mut ManifestPassReport,
    ) -> Result<Option<DocumentState>, String> {
        if previous.phase == DocumentPhase::Deleted {
            return Ok(Some(previous.clone()));
        }
        if key.kind.is_empty() {
            // A document refused before its identity was read names no resource.
            return Ok(None);
        }
        if flotilla_store::canonical_resource_kind(&key.kind).is_err() {
            // Neither does one of a kind this build no longer has.
            return Ok(None);
        }
        let identity = ObjectIdentity { kind: key.kind.clone(), namespace: key.namespace.clone(), name: key.name.clone() };
        let live = match self.reads.get(&key.namespace, &key.kind, &key.name).await {
            Ok(live) => live.value,
            Err(ResourceError::NotFound { .. }) => return Ok(None),
            Err(error) => return Err(format!("{identity}: {error}")),
        };
        let annotations = string_map(&live, "annotations")?;
        if annotations.get(MANIFEST_RECONCILER_ROOT_ANNOTATION) != Some(&self.root_name())
            || annotations.get(MANIFEST_PATH_ANNOTATION) != Some(&key.path)
        {
            return Ok(None);
        }
        let removed_in = previous.removed_in.clone().unwrap_or_else(|| revision.to_owned());
        let removed = |phase, reason, live_hash, baseline| {
            let mut state = document_state(phase, reason, live_hash, None, baseline, Some(previous));
            state.removed_in = Some(removed_in.clone());
            state
        };
        if live.pointer("/metadata/deletionTimestamp").is_some_and(|stamp| !stamp.is_null()) {
            // Deleting already: its finalizers hold it until they finish.
            return Ok(Some(removed(DocumentPhase::Deleted, None, None, None)));
        }
        let live_hash = resource_document_spec_hash(&live).map_err(|error| format!("{identity}: {error}"))?;
        let baseline = previous.baseline_hash.clone();
        // Why the resource is kept: a stable cause (the event is recorded when it changes) and
        // the reason the root reports. An operator releases an orphan by deleting the resource,
        // by declaring the document again, or (for an edit) by restoring the applied spec.
        let kept = if spec.suspended.contains(key) {
            Some(("suspended", "suspended; resume it to delete the resource".to_owned()))
        } else if baseline.is_none() {
            Some(("unbaselined", "no baseline recorded for it, so its spec cannot be shown unchanged; the resource is kept".to_owned()))
        } else if baseline.as_deref() != Some(live_hash.as_str()) {
            Some(("edited", "live spec edited since its last apply; the resource is kept".to_owned()))
        } else {
            // Accepted race: the store's delete takes no version precondition, so an edit landing
            // between the read above and this delete is deleted rather than orphaned.
            match self.reads.delete(&key.namespace, &key.kind, &key.name).await {
                Ok(_) | Err(ResourceError::NotFound { .. }) => None,
                Err(error) => Some(("refused", format!("delete refused: {error}"))),
            }
        };
        let Some((cause, reason)) = kept else {
            info!(object = %identity, source = %self.source, path = %key.path, revision = %removed_in, "manifest document removed; deleted its resource");
            report.deleted += 1;
            return Ok(Some(removed(DocumentPhase::Deleted, None, None, None)));
        };
        let previous_cause = (previous.phase == DocumentPhase::Orphaned).then(|| previous.reason.as_deref().map(orphan_cause)).flatten();
        if previous_cause != Some(cause) {
            warn!(object = %identity, source = %self.source, path = %key.path, %reason, "manifest document removed; its resource is orphaned");
        }
        report.orphaned += 1;
        Ok(Some(removed(DocumentPhase::Orphaned, Some(reason), Some(live_hash), baseline)))
    }

    async fn publish_source_failure(&self, error: &str) -> Result<(), String> {
        self.roots.record_source(&self.default_namespace, &self.root_name(), None, Some(error)).await
    }

    async fn reconcile_document(
        &mut self,
        context: ManifestDocumentContext<'_>,
        mut document: Value,
        spec: &ManifestRootSpec,
        previous: Option<&DocumentState>,
        report: &mut ManifestPassReport,
    ) -> Result<DocumentState, String> {
        let ManifestDocumentContext { path, revision, key, identity } = context;
        let desired_hash = resource_document_spec_hash(&document).map_err(|error| format!("{identity}: {error}"))?;
        stamp_manifest_metadata(&mut document, &self.source, path, revision, &self.root_name(), &desired_hash)?;
        let existing = match self.reads.get(&identity.namespace, &identity.kind, &identity.name).await {
            Ok(existing) => Some(existing.value),
            Err(ResourceError::NotFound { .. }) => None,
            Err(error) => return Err(format!("{identity}: {error}")),
        };
        let resolution = pending_resolution(spec, key, previous);
        if spec.suspended.contains(key) {
            // Suspension is persistent operator intent. A resolution remains
            // pending until the operator removes this key from suspended.
            let live_hash =
                existing.as_ref().map(|object| resource_document_spec_hash(object).map_err(|error| error.to_string())).transpose()?;
            let baseline = existing
                .as_ref()
                .map(|object| string_map(object, "annotations"))
                .transpose()?
                .and_then(|annotations| baseline_annotation(&annotations))
                .or_else(|| previous.and_then(|state| state.baseline_hash.clone()));
            report.unchanged += 1;
            return Ok(document_state(DocumentPhase::Suspended, None, live_hash, Some(desired_hash), baseline, previous));
        }
        let Some(existing) = existing else {
            self.apply_manifest_document(document).await.map_err(|error| format!("{identity}: {error}"))?;
            report.created += 1;
            let actual_hash = self.stored_spec_hash(identity).await?;
            return Ok(document_state(
                DocumentPhase::Applied,
                None,
                Some(actual_hash.clone()),
                Some(desired_hash),
                Some(actual_hash),
                previous,
            ));
        };
        let annotations = string_map(&existing, "annotations")?;
        let labels = string_map(&existing, "labels")?;
        if identity.kind == "Project"
            && document.pointer("/spec/charter").is_some_and(|pointer| !pointer.is_null())
            && existing.pointer("/spec/charter").is_none_or(Value::is_null)
            && !annotations.contains_key(MANIFEST_RECONCILER_ROOT_ANNOTATION)
            && (annotations.contains_key(flotilla_charter::project_declaration::BOOTSTRAP_REPOSITORY_ANNOTATION)
                || labels.get(MANAGED_BY_LABEL).map(String::as_str)
                    == Some(flotilla_resources::definition_provenance::WHOLE_REPOSITORY_PROJECT_MANAGER))
        {
            // The explicit registration transfers a legacy-generated Project.
            // Unrelated unmanaged objects retain the ordinary adoption refusal.
            preserve_external_metadata(&mut document, &existing)?;
            self.apply_manifest_document(document).await?;
            report.updated += 1;
            let hash = self.stored_spec_hash(identity).await?;
            return Ok(document_state(DocumentPhase::Applied, None, Some(hash.clone()), Some(desired_hash), Some(hash), previous));
        }
        let live_hash = resource_document_spec_hash(&existing).map_err(|error| format!("{identity}: {error}"))?;
        let baseline = baseline_annotation(&annotations).or_else(|| previous.and_then(|state| state.baseline_hash.clone()));
        if let Some(resolution) = resolution.filter(|resolution| {
            resolution.action != ResolutionAction::Sync
                || labels.get(MANAGED_BY_LABEL).map(String::as_str) == Some(MANIFEST_MANAGED_BY_VALUE)
        }) {
            if self.roots.claim_resolution(&self.default_namespace, &self.root_name(), key, &resolution.token).await? {
                let action_result: Result<ResolutionOutcome, String> = async {
                    match resolution.action {
                        ResolutionAction::Sync => {
                            preserve_external_metadata(&mut document, &existing)?;
                            self.apply_manifest_document(document).await.map_err(|error| format!("{identity}: {error}"))?;
                            Ok(ResolutionOutcome::Synced)
                        }
                        ResolutionAction::Adopt => {
                            // Re-read before changing the source file and verify the
                            // live spec again afterward; adoption crosses an await.
                            let refreshed = self
                                .reads
                                .get(&identity.namespace, &identity.kind, &identity.name)
                                .await
                                .map_err(|error| format!("{identity}: refresh live spec for adoption: {error}"))?
                                .value;
                            let fresh_hash = resource_document_spec_hash(&refreshed).map_err(|error| error.to_string())?;
                            let root = self
                                .roots
                                .root(&self.default_namespace, &self.root_name())
                                .await?
                                .ok_or_else(|| format!("{identity}: ManifestRoot {} vanished while adopting", self.root_name()))?;
                            if root.spec.resolutions.get(key).map(|request| request.token.as_str()) != Some(resolution.token.as_str()) {
                                return Err(format!("{identity}: adopt resolution changed while reconciling"));
                            }
                            self.adopt_live_spec(path, identity, &refreshed).await?;
                            // The source may already be replaced if verification below fails.
                            // The claimed token then records Failed; an operator must inspect
                            // the file and issue a new token to retry.
                            let current = self
                                .reads
                                .get(&identity.namespace, &identity.kind, &identity.name)
                                .await
                                .map_err(|error| format!("{identity}: verify live spec after adoption: {error}"))?
                                .value;
                            let current_hash = resource_document_spec_hash(&current).map_err(|error| error.to_string())?;
                            if current_hash != fresh_hash {
                                return Err(format!("{identity}: live spec changed while adopting"));
                            }
                            let mut adopted = refreshed;
                            stamp_manifest_metadata(&mut adopted, &self.source, path, revision, &self.root_name(), &fresh_hash)?;
                            self.apply_manifest_document(adopted).await.map_err(|error| format!("{identity}: {error}"))?;
                            Ok(ResolutionOutcome::Adopted)
                        }
                    }
                }
                .await;
                let (phase, reason, outcome, actual_hash) = match action_result {
                    Ok(outcome) => {
                        report.updated += 1;
                        let applied =
                            self.reads.get(&identity.namespace, &identity.kind, &identity.name).await.map_err(|error| error.to_string())?;
                        let actual_hash = resource_document_spec_hash(&applied.value).map_err(|error| error.to_string())?;
                        (DocumentPhase::Applied, None, outcome, Some(actual_hash))
                    }
                    Err(error) => {
                        report.errors.push(ManifestDocumentError { path: path.to_path_buf(), reason: error.clone() });
                        (DocumentPhase::Refused, Some(error.clone()), ResolutionOutcome::Failed(error), Some(live_hash))
                    }
                };
                let effective_desired = if resolution.action == ResolutionAction::Adopt && phase == DocumentPhase::Applied {
                    actual_hash.clone()
                } else {
                    Some(desired_hash)
                };
                let mut state = document_state(phase, reason, actual_hash.clone(), effective_desired, actual_hash, previous);
                state.resolved_token = Some(resolution.token.clone());
                state.resolution_outcome = Some(outcome);
                state.observed_at = flotilla_resources::clock::now();
                self.clear_warnings(identity);
                return Ok(state);
            }
        }
        if live_hash == desired_hash {
            let stamped = || {
                labels.get(MANAGED_BY_LABEL).map(String::as_str) == Some(MANIFEST_MANAGED_BY_VALUE)
                && annotations.get(MANIFEST_SOURCE_ANNOTATION).map(String::as_str) == Some(self.source.as_str())
                && annotations.get(MANIFEST_PATH_ANNOTATION).map(String::as_str) == Some(path.to_string_lossy().as_ref())
                && annotations.contains_key(MANIFEST_REVISION_ANNOTATION)
                && [crate::charter_delegation::CHARTER_REVISION, crate::charter_delegation::CHARTER_SCOPE].iter().all(|key| {
                    document["metadata"]["annotations"].get(*key).and_then(Value::as_str) == annotations.get(*key).map(String::as_str)
                })
                // Where a charter was read is held by no engine change (#4024): a record there has
                // no charter source to compare. Its change holds the charter's revision, scope and,
                // for a repository's charter, the repository; a charter moved to another source at
                // the same revision and scope is not seen as a change through this stamp.
                && annotations.get(crate::charter_delegation::CHARTER_SOURCE).is_none_or(|stored| {
                    document["metadata"]["annotations"].get(crate::charter_delegation::CHARTER_SOURCE).and_then(Value::as_str)
                        == Some(stored.as_str())
                })
                && ((self.binding.is_none()
                    && document["metadata"]["annotations"].get(crate::charter_delegation::CHARTER_REVISION).is_none())
                    || annotations.get(MANIFEST_REVISION_ANNOTATION).map(String::as_str) == Some(revision))
                && annotations.get(MANIFEST_RECONCILER_ROOT_ANNOTATION).map(String::as_str) == Some(self.root_name().as_str())
            };
            let settled = baseline.as_deref() == Some(live_hash.as_str())
                && match self.reads.stamps(&identity.kind).map_err(|error| format!("{identity}: {error}"))? {
                    Stamps::Kept => stamped(),
                    // The root's baseline record alone says this home applied it.
                    Stamps::Dropped => self.held_here(identity).await?,
                };
            if settled {
                report.unchanged += 1;
            } else {
                preserve_external_metadata(&mut document, &existing)?;
                self.apply_manifest_document(document).await.map_err(|error| format!("{identity}: {error}"))?;
                report.updated += 1;
            }
            self.clear_warnings(identity);
            return Ok(document_state(
                DocumentPhase::Applied,
                None,
                Some(live_hash.clone()),
                Some(desired_hash),
                Some(live_hash),
                previous,
            ));
        }
        if labels.get(MANAGED_BY_LABEL).map(String::as_str) != Some(MANIFEST_MANAGED_BY_VALUE) {
            if self.warned_unmanaged.insert(identity.clone()) {
                warn!(object = %identity, source = %self.source, path = %path.display(), "manifest names an unmanaged object; refusing adoption");
            }
            report.unmanaged += 1;
            return Ok(document_state(
                DocumentPhase::Refused,
                Some("unmanaged object".into()),
                Some(live_hash),
                Some(desired_hash),
                baseline,
                previous,
            ));
        }
        self.warned_unmanaged.remove(identity);
        if baseline.as_deref() != Some(live_hash.as_str()) {
            if self.warned_drift.insert((identity.clone(), live_hash.clone(), baseline.clone())) {
                warn!(object = %identity, live_digest = %live_hash, "manifest-managed object has live drift; refusing overwrite");
            }
            report.drifted += 1;
            return Ok(document_state(
                DocumentPhase::Drifted,
                Some("live spec drift".into()),
                Some(live_hash),
                Some(desired_hash),
                baseline,
                previous,
            ));
        }
        if desired_hash == live_hash {
            report.unchanged += 1;
        } else {
            preserve_external_metadata(&mut document, &existing)?;
            self.apply_manifest_document(document).await.map_err(|error| format!("{identity}: {error}"))?;
            report.updated += 1;
        }
        self.clear_warnings(identity);
        let actual_hash = self.stored_spec_hash(identity).await?;
        Ok(document_state(DocumentPhase::Applied, None, Some(actual_hash.clone()), Some(desired_hash), Some(actual_hash), previous))
    }

    /// Whether the record `identity` reads as is this home's own, not another home's copy.
    async fn held_here(&self, identity: &ObjectIdentity) -> Result<bool, String> {
        let read = self.reads.get_including_replicas(&identity.namespace, &identity.kind, &identity.name).await;
        let read = read.map_err(|error| format!("{identity}: {error}"))?;
        Ok(!string_map(&read.value, "annotations")?.contains_key(ORIGIN_ROOT_ANNOTATION))
    }

    fn clear_warnings(&mut self, identity: &ObjectIdentity) {
        self.warned_unmanaged.remove(identity);
        self.warned_drift.retain(|(warned, _, _)| warned != identity);
    }

    async fn adopt_live_spec(&self, source: &Path, identity: &ObjectIdentity, existing: &Value) -> Result<(), String> {
        if existing.pointer("/metadata/annotations/flotilla.work~1charter-scope").is_some() {
            return Err(
                "adoption cannot write a registered charter; edit the declared inline inputs or commit to its repository branch".into()
            );
        }
        if matches!(self.binding, Some(CharterSource::Repository { .. })) {
            return Err("adoption cannot write a repository-bound charter; commit the desired change to its branch".into());
        }
        let root = match &self.binding {
            Some(CharterSource::LocalDirectory { directory }) => Path::new(directory.as_str()),
            _ => &self.root,
        };
        let path = root.join(source);
        let source = source.to_path_buf();
        let identity = identity.clone();
        let task_identity = identity.clone();
        let existing = existing.clone();
        let default_namespace = self.default_namespace.clone();
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            Self::adopt_live_spec_blocking(&path, &source, &task_identity, &existing, &default_namespace)
        }))
        .await
        .map_err(|error| format!("{identity}: manifest adoption task failed: {error}"))?
    }

    fn adopt_live_spec_blocking(
        path: &Path,
        source: &Path,
        identity: &ObjectIdentity,
        existing: &Value,
        default_namespace: &str,
    ) -> Result<(), String> {
        let mut documents = parse_documents(path).map_err(|error| format!("{identity}: {error}"))?;
        let document = documents
            .iter_mut()
            .find(|document| document_identity(document, default_namespace).as_ref() == Ok(identity))
            .ok_or_else(|| format!("{identity}: manifest source {} no longer contains the object", source.display()))?;
        document["spec"] = existing["spec"].clone();
        let rendered =
            if path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| extension.eq_ignore_ascii_case("json")) {
                serde_json::to_string_pretty(&documents[0]).map_err(|error| format!("serialize JSON: {error}"))? + "\n"
            } else {
                documents
                    .iter()
                    .map(|document| serde_yml::to_string(document).map_err(|error| format!("serialize YAML: {error}")))
                    .collect::<Result<Vec<_>, _>>()?
                    .join("---\n")
            };
        let mode = std::fs::metadata(path)
            .map_err(|error| format!("{identity}: inspect manifest {} permissions: {error}", source.display()))?
            .permissions()
            .mode();
        write_atomic(path, rendered.as_bytes(), Some(mode), Durability::Unsynced)
            .map_err(|error| format!("{identity}: replace manifest {}: {error}", source.display()))
    }

    async fn stored_spec_hash(&self, identity: &ObjectIdentity) -> Result<String, String> {
        let object = self.reads.get(&identity.namespace, &identity.kind, &identity.name).await.map_err(|error| error.to_string())?;
        resource_document_spec_hash(&object.value).map_err(|error| error.to_string())
    }

    /// Applies `document`. Ownership enforcement can preserve protected fields, so the stored spec
    /// may differ from the requested manifest: the root records the hash of what was persisted
    /// ([`Self::stored_spec_hash`]) as the baseline, so the next pass does not read that
    /// preservation as drift. Each field `document`, or the operational entry it was read from,
    /// holds and this build does not declare is logged as it is written.
    async fn apply_manifest_document(&self, mut document: Value) -> Result<(), String> {
        let carried = document
            .pointer_mut("/metadata/annotations")
            .and_then(Value::as_object_mut)
            .and_then(|annotations| annotations.remove(IGNORED_FIELDS_ANNOTATION));
        let undeclared = read_resource_document(&document).map_err(|error| error.to_string())?;
        let path = document.pointer("/metadata/annotations").and_then(|annotations| annotations.get(MANIFEST_PATH_ANNOTATION)).cloned();
        for field in carried
            .as_ref()
            .and_then(Value::as_str)
            .into_iter()
            .flat_map(|fields| fields.split(", "))
            .chain(undeclared.iter().map(String::as_str))
        {
            warn!(path = ?path, kind = ?document.get("kind"), name = ?document.pointer("/metadata/name"), field, "ignoring a manifest field this build does not declare");
        }
        self.reads.apply(&self.default_namespace, document).await.map_err(|error| error.to_string())?;
        Ok(())
    }
}

/// The cause an orphan's reason (as [`ResourceManifestReconciler::judge_removed`] writes it)
/// names, so a delete error whose text varies between passes is one cause.
fn orphan_cause(reason: &str) -> &'static str {
    if reason.starts_with("suspended") {
        "suspended"
    } else if reason.starts_with("no baseline") {
        "unbaselined"
    } else if reason.starts_with("live spec edited") {
        "edited"
    } else {
        "refused"
    }
}

/// A definition's baseline as its annotations record it. Shim `baseline-annotation-first`: the
/// annotations stay the first source while definitions carry them; the root's baseline record,
/// the same hash, answers for a definition without them. Retires when no definition carries them.
fn baseline_annotation(annotations: &BTreeMap<String, String>) -> Option<String> {
    annotations.get(MANIFEST_BASELINE_HASH_ANNOTATION).or_else(|| annotations.get(LAST_APPLIED_HASH_ANNOTATION)).cloned()
}

/// A document refused before it was judged: a refusal changes nothing live, so the baseline its
/// root recorded stands.
fn refused_state(reason: String, previous: Option<&DocumentState>) -> DocumentState {
    let baseline = previous.and_then(|state| state.baseline_hash.clone());
    document_state(DocumentPhase::Refused, Some(reason), None, None, baseline, previous)
}

fn document_state(
    phase: DocumentPhase,
    reason: Option<String>,
    live_hash: Option<String>,
    desired_hash: Option<String>,
    baseline_hash: Option<String>,
    previous: Option<&DocumentState>,
) -> DocumentState {
    let mut state = DocumentState {
        phase,
        reason,
        live_hash,
        desired_hash,
        baseline_hash,
        observed_at: flotilla_resources::clock::now(),
        resolved_token: previous.and_then(|state| state.resolved_token.clone()),
        resolution_outcome: previous.and_then(|state| state.resolution_outcome.clone()),
        removed_in: None,
    };
    if let Some(previous) = previous {
        if state.phase == previous.phase
            && state.reason == previous.reason
            && state.live_hash == previous.live_hash
            && state.desired_hash == previous.desired_hash
            && state.baseline_hash == previous.baseline_hash
        {
            state.observed_at = previous.observed_at;
        }
    }
    state
}

fn manifest_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
        let entries = std::fs::read_dir(dir).map_err(|error| format!("read manifest directory {}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("read manifest directory entry in {}: {error}", dir.display()))?;
            let file_type = entry.file_type().map_err(|error| format!("inspect manifest path {}: {error}", entry.path().display()))?;
            if file_type.is_dir() {
                collect(&entry.path(), files)?;
            } else if file_type.is_file()
                && entry
                    .path()
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| matches!(extension.to_ascii_lowercase().as_str(), "json" | "yaml" | "yml"))
            {
                files.push(entry.path());
            }
        }
        Ok(())
    }

    let mut files = Vec::new();
    collect(root, &mut files)?;
    files.sort();
    Ok(files)
}

fn load_manifest_files(root: &Path) -> Result<Vec<LoadedManifestFile>, String> {
    Ok(manifest_files(root)?
        .into_iter()
        .map(|path| {
            let documents = parse_documents(&path);
            (path, documents)
        })
        .collect())
}

fn parse_documents(path: &Path) -> Result<Vec<Value>, String> {
    let content = std::fs::read_to_string(path).map_err(|error| format!("read file: {error}"))?;
    parse_document_contents(path, &content)
}

pub(crate) fn parse_document_contents(path: &Path, content: &str) -> Result<Vec<Value>, String> {
    if path.extension().and_then(|extension| extension.to_str()).is_some_and(|extension| extension.eq_ignore_ascii_case("json")) {
        return serde_json::from_str(content).map(|document| vec![document]).map_err(|error| format!("parse JSON: {error}"));
    }

    let mut documents = Vec::new();
    for document in serde_yml::Deserializer::from_str(content) {
        let value = Value::deserialize(document).map_err(|error| format!("parse YAML: {error}"))?;
        if !value.is_null() {
            documents.push(value);
        }
    }
    if documents.is_empty() {
        return Err("parse YAML: file contains no resource documents".to_string());
    }
    Ok(documents)
}

fn document_identity(document: &Value, default_namespace: &str) -> Result<ObjectIdentity, String> {
    document.get("apiVersion").and_then(Value::as_str).ok_or_else(|| "missing or non-string apiVersion".to_string())?;
    let kind = document.get("kind").and_then(Value::as_str).ok_or_else(|| "missing or non-string kind".to_string())?.to_string();
    let metadata = document.get("metadata").and_then(Value::as_object).ok_or_else(|| "missing or non-object metadata".to_string())?;
    let name = metadata.get("name").and_then(Value::as_str).ok_or_else(|| "missing or non-string metadata.name".to_string())?.to_string();
    let namespace = metadata.get("namespace").and_then(Value::as_str).unwrap_or(default_namespace).to_string();
    Ok(ObjectIdentity { kind, namespace, name })
}

fn stamp_manifest_metadata(
    document: &mut Value,
    source: &str,
    path: &Path,
    revision: &str,
    reconciler_root: &str,
    hash: &str,
) -> Result<(), String> {
    let metadata =
        document.get_mut("metadata").and_then(Value::as_object_mut).ok_or_else(|| "missing or non-object metadata".to_string())?;
    insert_metadata_value(metadata, "labels", MANAGED_BY_LABEL, MANIFEST_MANAGED_BY_VALUE)?;
    insert_metadata_value(metadata, "annotations", MANIFEST_SOURCE_ANNOTATION, source)?;
    insert_metadata_value(metadata, "annotations", MANIFEST_PATH_ANNOTATION, &path.to_string_lossy())?;
    insert_metadata_value(metadata, "annotations", MANIFEST_REVISION_ANNOTATION, revision)?;
    insert_metadata_value(metadata, "annotations", MANIFEST_RECONCILER_ROOT_ANNOTATION, reconciler_root)?;
    insert_metadata_value(metadata, "annotations", MANIFEST_BASELINE_HASH_ANNOTATION, hash)?;
    insert_metadata_value(metadata, "annotations", LAST_APPLIED_HASH_ANNOTATION, hash)
}

fn insert_metadata_value(metadata: &mut Map<String, Value>, field: &str, key: &str, value: &str) -> Result<(), String> {
    let values = metadata.entry(field).or_insert_with(|| Value::Object(Map::new()));
    let values = values.as_object_mut().ok_or_else(|| format!("metadata.{field} must be an object"))?;
    values.insert(key.to_string(), Value::String(value.to_string()));
    Ok(())
}

fn preserve_external_metadata(document: &mut Value, existing: &Value) -> Result<(), String> {
    let desired =
        document.get_mut("metadata").and_then(Value::as_object_mut).ok_or_else(|| "missing or non-object metadata".to_string())?;
    let stored = existing
        .get("metadata")
        .and_then(Value::as_object)
        .ok_or_else(|| "stored object has missing or non-object metadata".to_string())?;
    for field in ["labels", "annotations"] {
        let desired_values = desired.entry(field).or_insert_with(|| Value::Object(Map::new()));
        let desired_values = desired_values.as_object_mut().ok_or_else(|| format!("metadata.{field} must be an object"))?;
        if let Some(stored_values) = stored.get(field).and_then(Value::as_object) {
            for (key, value) in stored_values {
                // Charter provenance is reconciler-owned, so removing a pointer
                // can clear it instead of preserving stale delegated authority.
                if field == "annotations"
                    && [
                        crate::charter_delegation::CHARTER_SOURCE,
                        crate::charter_delegation::CHARTER_REVISION,
                        crate::charter_delegation::CHARTER_SCOPE,
                    ]
                    .contains(&key.as_str())
                {
                    continue;
                }
                desired_values.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
    }
    Ok(())
}

fn string_map(document: &Value, field: &str) -> Result<BTreeMap<String, String>, String> {
    let value = document.get("metadata").and_then(|metadata| metadata.get(field)).cloned().unwrap_or_else(|| Value::Object(Map::new()));
    serde_json::from_value(value).map_err(|error| format!("stored metadata.{field} is invalid: {error}"))
}

#[cfg(test)]
mod tests {
    use std::{process::Command, time::Duration};

    use flotilla_resources::ManifestRoot;

    use flotilla_config::ConfigStore;
    use flotilla_core::in_process::InProcessDaemon;
    use flotilla_discovery_api::EnvironmentAssertion;
    use flotilla_discovery_api::EnvironmentBag;
    use flotilla_discovery_api::Factory;
    use flotilla_discovery_testkit::fake_discovery_with_provider_set;
    use flotilla_discovery_testkit::FakeDiscoveryProviders;
    use flotilla_paths::path_context::ExecutionEnvironmentPath;
    use flotilla_protocol::HostName;
    use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, ProcessCommandRunner};
    use flotilla_read_surface::ResourceReads;
    use flotilla_resources::{
        FleetDesignation, FulfilmentCostClass, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, InputMeta, WorkflowTemplate,
        FLEET_DESIGNATION_NAME,
    };
    use flotilla_vcs::factory::GitVcsFactory;

    use crate::testkits::engine::engine;
    use flotilla_provisioning_testkit::EngineReads;
    use futures::StreamExt;

    use super::*;

    const NAMESPACE: &str = "flotilla";
    /// The home these tests' engine stores are at.
    pub(super) const HOME: &str = "manifest-home";

    /// The roots these tests record passes in and read back: the engine's ManifestRoot records at
    /// `home`.
    pub(super) fn roots(home: &EngineReads) -> Arc<dyn ManifestRoots> {
        Arc::clone(&home.ports.manifest_roots)
    }

    // #2720: branch-head changes apply without updating a working tree. Invalid
    // heads and fetch failures retain every last-applied record and its revision.
    #[tokio::test]
    async fn bound_branch_heads_preserve_last_good_revision() {
        let repo = committed_manifest_repo();
        git(repo.path(), &["branch", "-M", "main"]);
        std::fs::create_dir(repo.path().join("charters")).expect("charter path");
        git(repo.path(), &["mv", "policy.yaml", "charters/policy.yaml"]);
        write(&repo.path().join("unrelated.yaml"), "invalid: [");
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-m", "charter subtree"]);
        let cache = tempfile::tempdir().expect("charter cache");
        let backend = EngineReads::open(HOME);
        let source = CharterSource::Repository {
            repo: repo.path().to_string_lossy().into_owned().into(),
            branch: "main".into(),
            path: "./charters".into(),
        };
        let mut reconciler = versioned_reconciler(repo.path(), &backend).await;
        reconciler.root = cache.path().to_path_buf();
        reconciler = reconciler.with_binding(Some(source));
        reconciler.reconcile_once_for_test().await.expect("apply first head");
        let first = test_root(&backend).await.status.expect("source status").applied_revision.expect("first revision");
        git(repo.path(), &["switch", "-c", "edit"]);
        write(&repo.path().join("charters/policy.yaml"), &manifest("versioned", "merged"));
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-m", "change"]);
        git(repo.path(), &["switch", "main"]);
        git(repo.path(), &["merge", "--ff-only", "edit"]);
        // Leave the source checkout on a different, dirty branch. Only main's
        // committed objects can affect the bound store.
        git(repo.path(), &["switch", "edit"]);
        write(&repo.path().join("charters/policy.yaml"), &manifest("versioned", "dirty"));
        reconciler.reconcile_once().await.expect("apply merged head");
        let merged = test_root(&backend).await.status.expect("status").applied_revision.expect("merged revision");
        assert_ne!(first, merged);
        let live = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "versioned").await.expect("policy");
        assert_eq!(live.spec.pool, "merged");
        assert_eq!(live.metadata.annotations[MANIFEST_REVISION_ANNOTATION], merged);
        git(repo.path(), &["restore", "charters/policy.yaml"]);
        git(repo.path(), &["switch", "main"]);
        write(&repo.path().join("charters/policy.yaml"), &manifest("versioned", "must-not-apply"));
        write(&repo.path().join("charters/z-bad.yaml"), "invalid: [");
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-m", "bad head"]);
        assert!(reconciler.reconcile_once().await.is_err());
        let status = test_root(&backend).await.status.expect("refusal status");
        assert_eq!(status.applied_revision.as_deref(), Some(merged.as_str()));
        assert!(status.source_error.as_deref().expect("parse reason").contains("z-bad.yaml"));
        assert!(status.stalled.is_some());
        assert_eq!(backend.keyed::<FulfilmentKind>().get(NAMESPACE, "versioned").await.expect("live policy").spec, live.spec);
        git(repo.path(), &["rm", "charters/z-bad.yaml"]);
        git(repo.path(), &["commit", "-m", "repair"]);
        reconciler.reconcile_once().await.expect("recover");
        let repaired = test_root(&backend).await.status.expect("recovered status");
        assert!(repaired.source_error.is_none());
        assert!(repaired.stalled.is_none());
        assert_ne!(repaired.applied_revision.as_deref(), Some(merged.as_str()));
        // Invalid blob bytes must not be silently replaced by string decoding.
        let mut blob = manifest("versioned", "invalid").into_bytes();
        let offset = blob.windows(7).position(|bytes| bytes == b"invalid").expect("pool value");
        blob[offset] = 0xff;
        std::fs::write(repo.path().join("charters/policy.yaml"), blob).expect("non-UTF8 charter");
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-m", "non-UTF8 charter"]);
        assert!(reconciler.reconcile_once().await.is_err());
        let invalid = test_root(&backend).await.status.expect("non-UTF8 status");
        assert_eq!(invalid.applied_revision, repaired.applied_revision);
        assert!(invalid.source_error.expect("non-UTF8 reason").contains("policy.yaml"));
        write(&repo.path().join("charters/policy.yaml"), &manifest("versioned", "must-not-apply"));
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-m", "restore text inputs"]);
        // A Git symlink refusal must reach source status without advancing it.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("policy.yaml", repo.path().join("charters/link.yaml")).expect("symlink");
            git(repo.path(), &["add", "."]);
            git(repo.path(), &["commit", "-m", "symlink charter"]);
            assert!(reconciler.reconcile_once().await.is_err());
            let refused = test_root(&backend).await.status.expect("symlink status");
            assert_eq!(refused.applied_revision, repaired.applied_revision);
            assert!(refused.source_error.expect("symlink reason").contains("link.yaml"));
        }
        reconciler.binding = Some(CharterSource::Repository {
            repo: repo.path().to_string_lossy().into_owned().into(),
            branch: "missing".into(),
            path: "./charters".into(),
        });
        assert!(reconciler.reconcile_once().await.is_err());
        let failed = test_root(&backend).await.status.expect("fetch status");
        assert_eq!(failed.applied_revision, repaired.applied_revision);
        assert!(failed.source_error.expect("fetch reason").contains("missing"));
    }

    // #2720: laptop stores apply the exact files hashed into a local revision,
    // retain the previous revision on parse refusal, and recover after repair.
    #[tokio::test]
    async fn bound_local_directory_applies_and_recovers() {
        let dir = tempfile::tempdir().expect("local source");
        let cache = tempfile::tempdir().expect("unused cache");
        write(&dir.path().join("policy.yaml"), &manifest("laptop", "local"));
        let backend = EngineReads::open(HOME);
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, cache.path())
            .with_binding(Some(CharterSource::LocalDirectory { directory: dir.path().to_string_lossy().into_owned().into() }));
        reconciler.reconcile_once_for_test().await.expect("apply directory");
        let first = test_root(&backend).await.status.expect("status").applied_revision.expect("revision");
        assert!(first.starts_with("local:"));
        let live = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "laptop").await.expect("policy");
        assert_eq!(live.metadata.annotations[MANIFEST_REVISION_ANNOTATION], first);
        write(&dir.path().join("policy.yaml"), "broken: [");
        assert!(reconciler.reconcile_once().await.is_err());
        assert_eq!(test_root(&backend).await.status.expect("status").applied_revision.as_deref(), Some(first.as_str()));
        write(&dir.path().join("policy.yaml"), &manifest("laptop", "repaired"));
        reconciler.reconcile_once().await.expect("repair");
        let status = test_root(&backend).await.status.expect("recovery");
        assert!(status.source_error.is_none());
        assert_ne!(status.applied_revision.as_deref(), Some(first.as_str()));
    }

    // #2743: a source growing past the size limits is refused like any other
    // source failure: its last applied revision and records stay in place, and
    // the source recovers once it shrinks again. Pinned for both source kinds.
    #[tokio::test]
    async fn oversized_bound_sources_keep_last_applied_records() {
        for repository in [false, true] {
            let repo = committed_manifest_repo();
            git(repo.path(), &["branch", "-M", "main"]);
            let cache = tempfile::tempdir().expect("charter cache");
            let backend = EngineReads::open(HOME);
            let binding = if repository {
                CharterSource::Repository {
                    repo: repo.path().to_string_lossy().into_owned().into(),
                    branch: "main".into(),
                    path: Default::default(),
                }
            } else {
                CharterSource::LocalDirectory { directory: repo.path().to_string_lossy().into_owned().into() }
            };
            let mut reconciler = versioned_reconciler(repo.path(), &backend).await;
            reconciler.root = cache.path().to_path_buf();
            reconciler = reconciler.with_binding(Some(binding));
            reconciler.reconcile_once_for_test().await.expect("apply source");
            let applied = test_root(&backend).await.status.expect("status").applied_revision.expect("revision");
            let live = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "versioned").await.expect("policy");

            let limit = flotilla_charter::charter_store::SOURCE_LIMITS.max_file_bytes as usize;
            write(&repo.path().join("policy.yaml"), &manifest("versioned", "must-not-apply"));
            write(&repo.path().join("large.yaml"), &format!("# {}\n", "x".repeat(limit)));
            git(repo.path(), &["add", "."]);
            git(repo.path(), &["commit", "-m", "oversized"]);
            let error = reconciler.reconcile_once().await.expect_err("oversized source refused");
            assert!(error.contains("large.yaml") && error.contains("byte file limit"), "{error}");
            let status = test_root(&backend).await.status.expect("refusal status");
            assert_eq!(status.applied_revision.as_deref(), Some(applied.as_str()));
            assert_eq!(status.source_error.as_deref(), Some(error.as_str()));
            assert!(status.stalled.is_some());
            let kept = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "versioned").await.expect("kept policy");
            assert_eq!((kept.spec, kept.metadata.annotations), (live.spec, live.metadata.annotations));

            git(repo.path(), &["rm", "-q", "large.yaml"]);
            git(repo.path(), &["commit", "-m", "shrink"]);
            reconciler.reconcile_once().await.expect("recovered source");
            let status = test_root(&backend).await.status.expect("recovered status");
            assert!(status.source_error.is_none() && status.applied_revision.as_deref() != Some(applied.as_str()));
            assert_eq!(backend.keyed::<FulfilmentKind>().get(NAMESPACE, "versioned").await.expect("policy").spec.pool, "must-not-apply");
        }
    }

    // #2743: each pass retires fleet and delegated object caches unused for
    // the retention window, keeps the bound source's live cache, and leaves
    // entries it did not create alone.
    #[tokio::test]
    async fn reconcile_retires_unused_charter_caches() {
        let repo = committed_manifest_repo();
        git(repo.path(), &["branch", "-M", "main"]);
        let retired = committed_manifest_repo();
        git(retired.path(), &["branch", "-M", "main"]);
        let state = tempfile::tempdir().expect("state");
        let cache = state.path().join("charter-stores");
        let backend = EngineReads::open(HOME);
        let repo_url = repo.path().to_string_lossy().into_owned();
        let mut reconciler = versioned_reconciler(repo.path(), &backend).await;
        reconciler.root = cache.clone();
        reconciler = reconciler.with_binding(Some(CharterSource::Repository {
            repo: repo_url.as_str().into(),
            branch: "main".into(),
            path: Default::default(),
        }));
        reconciler.reconcile_once_for_test().await.expect("apply source");
        let digest = |repo: &str| format!("{:x}", Sha256::digest(repo.as_bytes()));
        let live = cache.join(digest(&repo_url));
        let retired_url = retired.path().to_string_lossy().into_owned();
        let vcs = reconciler.vcs.clone().expect("vcs");
        let delegated = cache.with_extension("charter-cache");
        let wrapper = delegated.join(format!("charter-{}", "c".repeat(64)));
        let stale = [cache.join(digest(&retired_url)), wrapper.join(digest(&retired_url))];
        for root in [&cache, &wrapper] {
            vcs.fetch_revision(root, &retired_url, "main").await.expect("unused cache");
        }
        // The cache's age is its files' modification time, stamped by the filesystem from the real clock.
        let aged = std::time::SystemTime::now() - flotilla_charter::charter_store::CHARTER_CACHE_RETENTION - Duration::from_secs(60);
        for directory in &stale {
            std::fs::File::options().write(true).open(directory.join("FETCH_HEAD")).expect("FETCH_HEAD").set_modified(aged).expect("age");
        }
        let foreign = delegated.join("notes");
        std::fs::create_dir_all(&foreign).expect("foreign entry");

        reconciler.reconcile_once().await.expect("pass");
        assert!(stale.iter().all(|directory| !directory.exists()));
        assert!(!wrapper.exists(), "an emptied per-source directory is removed");
        assert!(live.join("FETCH_HEAD").is_file() && foreign.is_dir());
        assert!(test_root(&backend).await.status.expect("status").source_error.is_none());
    }

    // #2720: source-level failures expose their reason in fleet health even
    // before any charter document or host heartbeat has been applied.
    #[tokio::test]
    async fn bound_source_failure_reason_reaches_fleet_health() {
        let source = tempfile::tempdir().expect("source");
        let config = tempfile::tempdir().expect("config");
        write(&config.path().join("daemon.toml"), "machine_id = \"charter-health\"\n");
        let daemon = InProcessDaemon::new(
            Vec::new(),
            Arc::new(ConfigStore::with_base(config.path())),
            fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
            HostName::new("laptop"),
        )
        .await;
        // Composed with its engine, as the runtime composes a daemon.
        engine(&daemon);
        let backend = daemon.resource_reads();
        let mut reconciler =
            ResourceManifestReconciler::new(backend.clone(), daemon.manifest_roots(), daemon.charter_authoring(), NAMESPACE, source.path())
                .with_declared_source("laptop-charter", daemon.local_host_id().expect("host").to_string())
                .with_binding(Some(CharterSource::LocalDirectory { directory: source.path().to_string_lossy().into_owned().into() }));
        write(&source.path().join("policy.yaml"), "bad: [");
        assert!(reconciler.reconcile_once_for_test().await.is_err());
        let health = daemon.fleet_health_internal().await.expect("fleet health");
        let host = health.hosts.iter().find(|host| host.host == HostName::new("laptop")).expect("local host");
        assert!(host.surface_states.needs_you > 0);
        assert!(host.degraded_conditions.iter().any(|reason| reason.contains("policy.yaml")), "{host:?}");
        assert!(host.charter_refusals.iter().any(|reason| reason.contains("policy.yaml")), "{host:?}");
        write(&source.path().join("policy.yaml"), &manifest("healthy", "default"));
        reconciler.reconcile_once().await.expect("source recovers");
        let health = daemon.fleet_health_internal().await.expect("fleet health");
        let host = health.hosts.iter().find(|host| host.host == HostName::new("laptop")).expect("local host");
        assert!(!host.degraded_conditions.iter().any(|reason| reason.contains("ManifestRoot/")));
        assert!(host.charter_refusals.is_empty(), "{host:?}");
    }

    async fn test_root(backend: &ResourceReads) -> flotilla_resources::ResourceObject<ManifestRoot> {
        backend.listed::<ManifestRoot>().local(NAMESPACE).await.expect("list roots").into_iter().next().expect("root")
    }

    fn key(name: &str) -> DocumentKey {
        DocumentKey { path: "policy.yaml".into(), kind: "FulfilmentKind".into(), namespace: NAMESPACE.into(), name: name.into() }
    }

    /// The baseline the root records for `key`: an applied definition on the engine carries no
    /// baseline annotation (the 2026-10-26 ruling).
    async fn root_baseline(home: &EngineReads, key: &DocumentKey) -> Option<String> {
        let root = test_root(home).await;
        roots(home).root(NAMESPACE, &root.metadata.name).await.expect("read root").expect("root").baseline(key).map(str::to_owned)
    }

    /// Asserts the root holds `digest` as `key`'s baseline and the definition carries no
    /// baseline annotation.
    async fn assert_root_baseline(home: &EngineReads, key: &DocumentKey, object: &flotilla_resources::ObjectMeta, digest: &str) {
        assert_eq!(root_baseline(home, key).await.as_deref(), Some(digest), "the root's baseline for {key:?}");
        assert!(
            !object.annotations.contains_key(LAST_APPLIED_HASH_ANNOTATION)
                && !object.annotations.contains_key(MANIFEST_BASELINE_HASH_ANNOTATION),
            "the engine keeps no baseline annotation: {:?}",
            object.annotations
        );
    }

    /// Requests `action` for `key` on the root, as `flotilla manifest` does; returns its token.
    async fn set_resolution(home: &EngineReads, key: DocumentKey, action: ResolutionAction) -> String {
        let root = test_root(home).await;
        roots(home).request_resolution(NAMESPACE, &root.metadata.name, &key, action).await.expect("set resolution")
    }

    /// Suspends `key` on the root, or resumes it, as `flotilla manifest` does.
    async fn set_suspended(home: &EngineReads, key: DocumentKey, suspended: bool) {
        let root = test_root(home).await;
        roots(home).set_suspended(NAMESPACE, &root.metadata.name, &key, suspended).await.expect("set suspension");
    }

    fn write(path: &Path, content: &str) {
        std::fs::create_dir_all(path.parent().expect("manifest parent")).expect("manifest directory");
        std::fs::write(path, content).expect("write manifest");
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git").args(args).current_dir(dir).output().expect("run git fixture command");
        assert!(output.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).expect("git fixture output is UTF-8").trim().to_string()
    }

    fn committed_manifest_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("git tempdir");
        git(dir.path(), &["init"]);
        git(dir.path(), &["config", "user.name", "Manifest Test"]);
        git(dir.path(), &["config", "user.email", "manifest-test@example.com"]);
        write(&dir.path().join("policy.yaml"), &manifest("versioned", "current"));
        git(dir.path(), &["add", "policy.yaml"]);
        git(dir.path(), &["commit", "-m", "manifest"]);
        dir
    }

    async fn versioned_reconciler(dir: &Path, backend: &EngineReads) -> ResourceManifestReconciler {
        let runner = Arc::new(ProcessCommandRunner);
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("git", "/usr/bin/git"));
        let vcs = GitVcsFactory
            .probe(&bag, &ConfigStore::with_base(dir), &ExecutionEnvironmentPath::new(dir), runner)
            .await
            .expect("discover Git VCS");
        ResourceManifestReconciler::new(backend.reads.clone(), roots(backend), Default::default(), NAMESPACE, dir)
            .with_declared_source("project-map", "kiwi")
            .with_vcs(vcs)
    }

    fn manifest(name: &str, pool: &str) -> String {
        manifest_with_cost(name, pool, "owned_idle")
    }

    fn manifest_with_cost(name: &str, pool: &str, cost_class: &str) -> String {
        format!(
            "apiVersion: flotilla.work/v1\nkind: FulfilmentKind\nmetadata:\n  name: {name}\nspec:\n  host_ref: host\n  pool: {pool}\n  realisation: host_direct\n  cost_class: {cost_class}\n"
        )
    }

    fn kind_spec(pool: &str) -> FulfilmentKindSpec {
        FulfilmentKindSpec::builder().host_ref("host".into()).pool(pool.into()).realisation(FulfilmentRealisation::HostDirect).build()
    }

    #[tokio::test]
    async fn fresh_directory_applies_all_documents_with_ownership_and_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("nested");
        std::fs::create_dir(&nested).expect("nested manifest directory");
        write(&nested.join("policies.yaml"), &format!("{}---\n{}", manifest("alpha", "one"), manifest("gamma", "three")));
        write(
            &dir.path().join("beta.json"),
            r#"{"apiVersion":"flotilla.work/v1","kind":"FulfilmentKind","metadata":{"name":"beta"},"spec":{"host_ref":"host","pool":"two","cost_class":"metered","realisation":"host_direct"}}"#,
        );
        let backend = EngineReads::open(HOME);
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());

        let report = reconciler.reconcile_once_for_test().await.expect("manifest pass");

        assert_eq!(report.created, 3);
        let expected_root = manifest_root_name("local", dir.path(), "local");
        for (name, source) in [("alpha", "nested/policies.yaml"), ("gamma", "nested/policies.yaml"), ("beta", "beta.json")] {
            let object = backend.keyed::<FulfilmentKind>().get(NAMESPACE, name).await.expect("manifest object");
            assert_eq!(object.metadata.labels.get(MANAGED_BY_LABEL).map(String::as_str), Some(MANIFEST_MANAGED_BY_VALUE));
            assert_eq!(object.metadata.annotations.get(MANIFEST_SOURCE_ANNOTATION).map(String::as_str), Some("local"));
            assert_eq!(object.metadata.annotations.get(MANIFEST_PATH_ANNOTATION).map(String::as_str), Some(source));
            assert_eq!(object.metadata.annotations.get(MANIFEST_REVISION_ANNOTATION).map(String::as_str), Some("unversioned"));
            assert_eq!(
                object.metadata.annotations.get(MANIFEST_RECONCILER_ROOT_ANNOTATION).map(String::as_str),
                Some(expected_root.as_str())
            );
            let digest = resource_document_spec_hash(&serde_json::to_value(object.to_k8s_object()).expect("resource document"))
                .expect("spec digest");
            let key = DocumentKey { path: source.into(), kind: "FulfilmentKind".into(), namespace: NAMESPACE.into(), name: name.into() };
            assert_root_baseline(&backend, &key, &object.metadata, &digest).await;
        }
        assert_eq!(
            backend.keyed::<FulfilmentKind>().get(NAMESPACE, "beta").await.expect("beta kind").spec.cost_class,
            FulfilmentCostClass::Metered
        );
    }

    #[tokio::test]
    async fn divergent_trees_only_write_when_the_declared_root_runs() {
        let kiwi_dir = tempfile::tempdir().expect("kiwi tempdir");
        let feta_dir = tempfile::tempdir().expect("feta tempdir");
        write(&kiwi_dir.path().join("policy.yaml"), &manifest("shared", "current"));
        write(&feta_dir.path().join("policy.yaml"), &manifest("shared", "stale"));
        let backend = EngineReads::open(HOME);

        let mut kiwi = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, kiwi_dir.path())
            .with_declared_source("project-map", "kiwi")
            .with_revision("current-revision");
        kiwi.reconcile_once_for_test().await.expect("declared root pass");

        assert!(super::super::runtime::manifest_reconciler_enabled("kiwi", "kiwi"));
        assert!(!super::super::runtime::manifest_reconciler_enabled("kiwi", "feta"));
        // The false eligibility result means runtime never constructs or runs
        // a reconciler against feta_dir, regardless of its stale contents.
        let object = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "shared").await.expect("replicated manifest object");
        assert_eq!(object.spec.pool, "current");
        let expected_root = manifest_root_name("kiwi", kiwi_dir.path(), "project-map");
        assert_eq!(object.metadata.annotations.get(MANIFEST_RECONCILER_ROOT_ANNOTATION).map(String::as_str), Some(expected_root.as_str()));
        assert_eq!(object.metadata.annotations.get(MANIFEST_REVISION_ANNOTATION).map(String::as_str), Some("current-revision"));
    }

    // Behaviour (#4862): an unbound declared root follows its source repository's branch. A
    // commit pushed to the source reaches the store although its checkout was never pulled, and
    // the checkout's HEAD and uncommitted edits are never read.
    #[tokio::test]
    async fn an_unbound_root_follows_its_source_branch_not_its_checkout() {
        let source = tempfile::tempdir().expect("source repository");
        git(source.path(), &["init", "-b", "main"]);
        git(source.path(), &["config", "user.name", "Manifest Test"]);
        git(source.path(), &["config", "user.email", "manifest-test@example.com"]);
        write(&source.path().join("manifests/policy.yaml"), &manifest("followed", "first"));
        git(source.path(), &["add", "."]);
        git(source.path(), &["commit", "-m", "first"]);
        let checkout = tempfile::tempdir().expect("operator checkout");
        git(checkout.path(), &["clone", "--quiet", &source.path().to_string_lossy(), "."]);
        write(&checkout.path().join("manifests/policy.yaml"), &manifest("followed", "uncommitted"));
        let cache = tempfile::tempdir().expect("follow cache");
        let backend = EngineReads::open(HOME);
        let mut reconciler = versioned_reconciler(&checkout.path().join("manifests"), &backend).await;
        reconciler.source = source.path().to_string_lossy().into_owned();
        reconciler = reconciler.with_follow_cache(cache.path());
        let pool = || async { backend.keyed::<FulfilmentKind>().get(NAMESPACE, "followed").await.expect("applied").spec.pool };

        reconciler.reconcile_once_for_test().await.expect("first pass");
        assert_eq!(pool().await, "first");

        write(&source.path().join("manifests/policy.yaml"), &manifest("followed", "pushed"));
        git(source.path(), &["commit", "-am", "pushed"]);
        reconciler.reconcile_once_for_test().await.expect("second pass");
        assert_eq!(pool().await, "pushed");
        let applied = test_root(&backend).await.status.expect("status").applied_revision.expect("revision");
        assert_eq!(applied, git(source.path(), &["rev-parse", "HEAD"]));
        assert_ne!(applied, git(checkout.path(), &["rev-parse", "HEAD"]));
    }

    // Behaviour (#4980): a charter whose FleetDesignation names another fleet than this host's, or
    // none, is refused whole: nothing it declares is applied, and its root names both fleets until
    // a revision names this host's fleet, which then applies.
    #[tokio::test]
    async fn a_charter_of_another_fleet_is_refused_whole() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("beside", "one"));
        let designation = |fleet: &str| {
            format!("apiVersion: flotilla.work/v1\nkind: FleetDesignation\nmetadata:\n  name: fleet\nspec:\n{fleet}  project: fleet\n")
        };
        let backend = EngineReads::open(HOME);
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path())
            .with_fleet(Some("a".into()));
        let nothing_applied = || async {
            assert!(backend.keyed::<FulfilmentKind>().get(NAMESPACE, "beside").await.is_err(), "the refused charter's kind applied");
            assert!(
                backend.keyed::<FleetDesignation>().get(NAMESPACE, FLEET_DESIGNATION_NAME).await.is_err(),
                "the refused charter's designation applied"
            );
        };

        let home = format!("  homes: [{}]\n", "a".repeat(64));
        for (fleet, refused) in [
            (format!("  fleet: b\n{home}"), "names fleet `b`, and this host's fleet is `a`"),
            (home.clone(), "names no fleet, and this host's fleet is `a`"),
            ("  fleet: a\n".to_owned(), "for fleet `a` names no homes"),
        ] {
            write(&dir.path().join("fleet.yaml"), &designation(&fleet));
            let error = reconciler.reconcile_once_for_test().await.expect_err("another fleet's charter is refused");
            assert!(error.contains("fleet.yaml") && error.contains(refused), "{error}");
            nothing_applied().await;
            let status = test_root(&backend).await.status.expect("status");
            assert_eq!(status.source_error.as_deref(), Some(error.as_str()));
        }

        write(&dir.path().join("fleet.yaml"), &designation(&format!("  fleet: a\n{home}")));
        write(
            &dir.path().join("fleet-project.yaml"),
            "apiVersion: flotilla.work/v1\nkind: Project\nmetadata:\n  name: fleet\nspec:\n  display_name: Fleet\n  default_workflow_ref: work\n  repositories: []\n",
        );
        reconciler.reconcile_once_for_test().await.expect("this fleet's charter applies");
        assert_eq!(backend.keyed::<FulfilmentKind>().get(NAMESPACE, "beside").await.expect("applied").spec.pool, "one");
        assert_eq!(test_root(&backend).await.status.expect("status").source_error, None);

        // A later revision that is refused, or does not load, keeps the last good designation (#5372).
        for bad in [designation("  fleet: a\n"), designation(&home), "kind: [".to_owned()] {
            write(&dir.path().join("fleet.yaml"), &bad);
            let _refused = reconciler.reconcile_once_for_test().await;
            let held = backend.keyed::<FleetDesignation>().get(NAMESPACE, FLEET_DESIGNATION_NAME).await.expect("the last good designation");
            assert_eq!(held.spec.homes, ["a".repeat(64)], "{bad}");
        }
    }

    #[tokio::test]
    async fn an_unbound_root_outside_a_checkout_is_refused() {
        let dir = tempfile::tempdir_in("/tmp").expect("non-git tempdir");
        let cache = tempfile::tempdir().expect("follow cache");
        let backend = EngineReads::open(HOME);
        let mut reconciler = versioned_reconciler(dir.path(), &backend).await.with_follow_cache(cache.path());

        let error = reconciler.reconcile_once_for_test().await.expect_err("non-repository must be refused");

        assert!(error.contains("is not in a Git checkout"), "{error}");
    }

    #[tokio::test(start_paused = true)]
    async fn steady_state_and_restart_perform_no_writes_or_events() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("steady", "one"));
        let backend = EngineReads::open(HOME);
        let mut first = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        first.reconcile_once_for_test().await.expect("initial pass");
        let before = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "steady").await.expect("policy");

        let mut events = backend.listed::<FulfilmentKind>().watch(NAMESPACE).await.expect("watch");
        let mut restarted = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        let report = restarted.reconcile_once_for_test().await.expect("restart pass");
        let after = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "steady").await.expect("policy");

        assert_eq!(report.unchanged, 1);
        assert_eq!(before.metadata.resource_version, after.metadata.resource_version);
        assert!(tokio::time::timeout(Duration::from_millis(20), events.next()).await.is_err());
    }

    #[tokio::test]
    async fn unrelated_source_revision_does_not_rewrite_unchanged_object() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("steady-revision", "one"));
        let backend = EngineReads::open(HOME);
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path())
            .with_declared_source("project-map", "kiwi")
            .with_revision("revision-one");
        reconciler.reconcile_once_for_test().await.expect("initial pass");
        let before = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "steady-revision").await.expect("policy");

        reconciler.fixed_revision = Some("revision-two".to_string());
        let report = reconciler.reconcile_once_for_test().await.expect("unrelated revision pass");
        let after = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "steady-revision").await.expect("policy");

        assert_eq!(report.unchanged, 1);
        assert_eq!(report.updated, 0);
        assert_eq!(after.metadata.resource_version, before.metadata.resource_version);
        assert_eq!(after.metadata.annotations.get(MANIFEST_REVISION_ANNOTATION).map(String::as_str), Some("revision-one"));
    }

    /// `reconciler` running, as the daemon runs it.
    struct Running {
        tasks: [tokio::task::JoinHandle<()>; 2],
    }

    impl Running {
        fn start(reconciler: ResourceManifestReconciler) -> Self {
            let heads = Arc::clone(&reconciler.heads);
            Self {
                tasks: [
                    tokio::spawn(async move { reconciler.run().await.expect("its root stays declared") }),
                    tokio::spawn(async move { heads.watch_local(|head, error| panic!("{head}: {error}")).await }),
                ],
            }
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.tasks.iter().for_each(tokio::task::JoinHandle::abort);
        }
    }

    // Behaviour: the root is reconciled as its directory appears, as a file in it changes, and as
    // an operator asks something of a document.
    #[tokio::test]
    async fn a_running_root_follows_its_directory_and_its_records() {
        let parent = tempfile::tempdir().expect("tempdir");
        let root = parent.path().join("not-created-yet");
        let backend = EngineReads::open(HOME);
        materialize_manifest_root(&*roots(&backend), NAMESPACE, &root, "local", "local", None).await.expect("materialize root");
        let _running =
            Running::start(ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, root.clone()));
        let held = backend.listed::<FulfilmentKind>();
        let pool = async |expected: &str| {
            tokio::time::timeout(Duration::from_secs(20), async {
                while held.get(NAMESPACE, "followed").await.map_or(true, |policy| policy.spec.pool != expected) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("the policy's pool becomes {expected}"));
        };

        std::fs::create_dir(&root).expect("create manifest directory");
        write(&root.join("policy.yaml"), &manifest("followed", "one"));
        pool("one").await;
        write(&root.join("policy.yaml"), &manifest("followed", "two"));
        pool("two").await;

        let live = held.get(NAMESPACE, "followed").await.expect("policy");
        held.update(NAMESPACE, &InputMeta::from(&live.metadata), &live.metadata.resource_version, kind_spec("live"))
            .await
            .expect("live edit");
        set_resolution(&backend, key("followed"), ResolutionAction::Sync).await;
        pool("two").await;
    }

    #[tokio::test]
    async fn manifest_updates_all_declared_fields_and_then_settles() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("policy.yaml");
        write(&path, &manifest("moving", "one"));
        let backend = EngineReads::open(HOME);
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("initial pass");
        let resolver = backend.listed::<FulfilmentKind>();
        let applied = resolver.get(NAMESPACE, "moving").await.expect("policy");
        let mut live_meta = InputMeta::from(&applied.metadata);
        live_meta.labels.insert("another-controller/observation".to_string(), "kept".to_string());
        resolver
            .update(NAMESPACE, &live_meta, &applied.metadata.resource_version, applied.spec.clone())
            .await
            .expect("add external metadata");

        write(&path, &manifest_with_cost("moving", "two", "metered"));
        let report = reconciler.reconcile_once_for_test().await.expect("fast-forward pass");
        let object = resolver.get(NAMESPACE, "moving").await.expect("policy");

        assert_eq!(report.updated, 1);
        assert_eq!(object.spec.pool, "two");
        assert_eq!(object.spec.cost_class, FulfilmentCostClass::Metered);
        // The baseline describes the ownership-filtered spec.
        let digest = resource_document_spec_hash(&serde_json::to_value(object.to_k8s_object()).expect("resource document"))
            .expect("persisted spec digest");
        assert_root_baseline(&backend, &key("moving"), &object.metadata, &digest).await;

        let settled_version = object.metadata.resource_version;
        let settled = reconciler.reconcile_once_for_test().await.expect("settled pass");
        let object = resolver.get(NAMESPACE, "moving").await.expect("settled policy");

        assert_eq!(settled.unchanged, 1);
        assert_eq!(settled.updated, 0);
        assert_eq!(settled.drifted, 0);
        assert_eq!(object.metadata.resource_version, settled_version, "settled manifests must not keep writing");
    }

    #[tokio::test]
    async fn omitted_serde_defaults_remain_steady_and_can_fast_forward() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("workflow.yaml");
        let workflow = |command: &str| {
            format!(
                "apiVersion: flotilla.work/v1\nkind: WorkflowTemplate\nmetadata:\n  name: defaults\nspec:\n  vessels:\n    - name: work\n      crew:\n        - role: coder\n          command: {command}\n"
            )
        };
        write(&path, &workflow("echo-one"));
        let backend = EngineReads::open(HOME);
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("initial pass");

        let steady = reconciler.reconcile_once_for_test().await.expect("steady pass");
        write(&path, &workflow("echo-two"));
        let updated = reconciler.reconcile_once_for_test().await.expect("fast-forward pass");
        let object = backend.keyed::<WorkflowTemplate>().get(NAMESPACE, "defaults").await.expect("workflow");

        assert_eq!(steady.unchanged, 1);
        assert_eq!(steady.drifted, 0);
        assert_eq!(updated.updated, 1);
        assert_eq!(serde_json::to_value(&object.spec).expect("workflow spec")["vessels"][0]["crew"][0]["command"], "echo-two");
    }

    #[tokio::test]
    async fn in_process_daemon_exposes_refusal_and_stall_without_managed_state_annotations() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("colliding", "desired"));
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).expect("config dir");
        write(&config_dir.join("daemon.toml"), "machine_id = \"manifest-test\"\n");
        let daemon = InProcessDaemon::new(
            Vec::new(),
            Arc::new(ConfigStore::with_base(config_dir)),
            fake_discovery_with_provider_set(FakeDiscoveryProviders::new()),
            HostName::local(),
        )
        .await;
        let backend = daemon.resource_reads();
        let policies = backend.listed::<FulfilmentKind>();
        let unmanaged = policies
            .create(NAMESPACE, &InputMeta::builder().name("colliding".to_string()).build(), kind_spec("live"))
            .await
            .expect("create unmanaged object");
        let mut reconciler =
            ResourceManifestReconciler::new(backend.clone(), daemon.manifest_roots(), daemon.charter_authoring(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("reconcile");
        let root = test_root(&backend).await;
        let status = root.status.expect("status");
        assert_eq!(status.documents[&key("colliding")].phase, DocumentPhase::Refused);
        assert!(status.stalled.expect("stall").evidence.contains("policy.yaml"));
        let after = policies.get(NAMESPACE, "colliding").await.expect("managed object");
        assert_eq!(after.metadata.resource_version, unmanaged.metadata.resource_version);
    }

    #[tokio::test]
    async fn live_drift_is_left_untouched() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("policy.yaml");
        write(&path, &manifest("drifted", "one"));
        let backend = EngineReads::open(HOME);
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("initial pass");
        let resolver = backend.listed::<FulfilmentKind>();
        let applied = resolver.get(NAMESPACE, "drifted").await.expect("policy");
        resolver
            .update(NAMESPACE, &InputMeta::from(&applied.metadata), &applied.metadata.resource_version, kind_spec("live-edit"))
            .await
            .expect("edit live spec");

        write(&path, &manifest("drifted", "manifest-edit"));
        let report = reconciler.reconcile_once_for_test().await.expect("drift pass");
        let object = resolver.get(NAMESPACE, "drifted").await.expect("policy");

        assert_eq!(report.drifted, 1);
        assert_eq!(object.spec.pool, "live-edit");
        let root = test_root(&backend).await;
        let status = root.status.expect("status");
        assert_eq!(status.documents[&key("drifted")].phase, DocumentPhase::Drifted);
        assert!(status.documents[&key("drifted")].live_hash.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn drift_updates_root_status_without_mutating_managed_object() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("policy.yaml");
        write(&path, &manifest("atomic-refusal", "one"));
        let backend = EngineReads::open(HOME);
        let resolver = backend.listed::<FulfilmentKind>();
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("initial pass");
        let applied = resolver.get(NAMESPACE, "atomic-refusal").await.expect("policy");
        let edited = resolver
            .update(NAMESPACE, &InputMeta::from(&applied.metadata), &applied.metadata.resource_version, kind_spec("live-edit"))
            .await
            .expect("edit live spec");
        write(&path, &manifest("atomic-refusal", "manifest-edit"));
        let mut events = resolver.watch(NAMESPACE).await.expect("watch managed object");
        reconciler.reconcile_once_for_test().await.expect("drift pass");
        let root = test_root(&reconciler.reads).await;
        assert_eq!(root.status.expect("status").documents[&key("atomic-refusal")].phase, DocumentPhase::Drifted);
        assert_eq!(
            resolver.get(NAMESPACE, "atomic-refusal").await.expect("policy").metadata.resource_version,
            edited.metadata.resource_version
        );
        assert!(tokio::time::timeout(Duration::from_millis(20), events.next()).await.is_err(), "refusal changed managed object");
    }

    #[tokio::test]
    async fn convergent_live_spec_repairs_any_baseline_and_ownership() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("convergent", "same"));
        let backend = EngineReads::open(HOME);
        let resolver = backend.listed::<FulfilmentKind>();
        resolver
            .create(NAMESPACE, &InputMeta::builder().name("convergent".to_string()).build(), kind_spec("same"))
            .await
            .expect("unmanaged but convergent policy");
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());

        let report = reconciler.reconcile_once_for_test().await.expect("repair pass");
        let object = resolver.get(NAMESPACE, "convergent").await.expect("policy");
        let digest = resource_document_spec_hash(&serde_json::to_value(object.to_k8s_object()).expect("document")).expect("digest");

        assert_eq!(report.updated, 1);
        assert_eq!(report.drifted, 0);
        assert_eq!(report.unmanaged, 0);
        assert_eq!(object.metadata.labels.get(MANAGED_BY_LABEL).map(String::as_str), Some(MANIFEST_MANAGED_BY_VALUE));
        assert_root_baseline(&backend, &key("convergent"), &object.metadata, &digest).await;
    }

    #[tokio::test]
    async fn fresh_object_has_persisted_baseline_on_following_pass() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("fresh-baseline", "one"));
        let backend = EngineReads::open(HOME);
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());

        assert_eq!(reconciler.reconcile_once_for_test().await.expect("creation pass").created, 1);
        let next = reconciler.reconcile_once_for_test().await.expect("verification pass");
        let object = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "fresh-baseline").await.expect("policy");
        let digest = resource_document_spec_hash(&serde_json::to_value(object.to_k8s_object()).expect("document")).expect("digest");

        assert_eq!(next.unchanged, 1);
        assert_eq!(next.drifted, 0);
        assert_root_baseline(&backend, &key("fresh-baseline"), &object.metadata, &digest).await;
    }

    #[tokio::test]
    async fn suspended_object_is_untouched_and_resumes_after_unsuspension() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("policy.yaml");
        write(&path, &manifest("suspended", "manifest"));
        let backend = EngineReads::open(HOME);
        let resolver = backend.listed::<FulfilmentKind>();
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("creation");
        let applied = resolver.get(NAMESPACE, "suspended").await.expect("policy");
        set_suspended(&backend, key("suspended"), true).await;
        resolver
            .update(NAMESPACE, &InputMeta::from(&applied.metadata), &applied.metadata.resource_version, kind_spec("hotfix"))
            .await
            .expect("hotfix");
        write(&path, &manifest("suspended", "new-manifest"));
        set_resolution(&backend, key("suspended"), ResolutionAction::Sync).await;
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("suspended pass").unchanged, 1);
        assert_eq!(resolver.get(NAMESPACE, "suspended").await.expect("policy").spec.pool, "hotfix");
        let root = test_root(&reconciler.reads).await;
        let state = &root.status.expect("status").documents[&key("suspended")];
        assert_eq!(state.phase, DocumentPhase::Suspended);
        assert_eq!(state.resolved_token, None);
        set_suspended(&backend, key("suspended"), false).await;
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("sync pass").updated, 1);
        assert_eq!(resolver.get(NAMESPACE, "suspended").await.expect("policy").spec.pool, "new-manifest");
    }

    #[tokio::test]
    async fn sync_resolution_makes_manifest_win_at_reconciler_seam() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("policy.yaml");
        write(&path, &manifest("sync-me", "manifest"));
        let backend = EngineReads::open(HOME);
        let resolver = backend.listed::<FulfilmentKind>();
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("creation");
        let applied = resolver.get(NAMESPACE, "sync-me").await.expect("policy");
        resolver
            .update(NAMESPACE, &InputMeta::from(&applied.metadata), &applied.metadata.resource_version, kind_spec("live"))
            .await
            .expect("live edit");
        reconciler.reconcile_once_for_test().await.expect("refusal");
        let token = set_resolution(&backend, key("sync-me"), ResolutionAction::Sync).await;

        let report = reconciler.reconcile_once_for_test().await.expect("sync pass");
        let synced = resolver.get(NAMESPACE, "sync-me").await.expect("synced policy");
        assert!(report.errors.is_empty(), "sync errors: {:?}", report.errors);
        assert_eq!(report.updated, 1, "report={report:?}, synced={synced:?}");
        assert_eq!(synced.spec.pool, "manifest");
        assert_eq!(
            test_root(&reconciler.reads).await.status.expect("status").documents[&key("sync-me")].resolved_token.as_deref(),
            Some(token.as_str())
        );
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("same token pass").unchanged, 1);
        let edited = resolver.get(NAMESPACE, "sync-me").await.expect("policy");
        resolver
            .update(NAMESPACE, &InputMeta::from(&edited.metadata), &edited.metadata.resource_version, kind_spec("second-live-edit"))
            .await
            .expect("second live edit");
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("same token cannot resolve again").drifted, 1);
        assert_eq!(resolver.get(NAMESPACE, "sync-me").await.expect("policy").spec.pool, "second-live-edit");
        set_resolution(&backend, key("sync-me"), ResolutionAction::Sync).await;
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("new token pass").updated, 1);
        assert_eq!(resolver.get(NAMESPACE, "sync-me").await.expect("policy").spec.pool, "manifest");
    }

    // Behaviour (#3824 layer 2c, the 2026-10-26 ruling): over the engine's ManifestRoot, a pass
    // records each document's baseline on the root; drift is judged from that record for a
    // definition with no baseline annotation (as definitions on the engine will have none) and left
    // untouched; and a sync request settles once.
    #[tokio::test]
    async fn over_the_engine_roots_drift_is_judged_from_the_root_baseline_and_a_sync_settles_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("sync-me", "manifest"));
        let backend = EngineReads::open(HOME);
        let roots = roots(&backend);
        let resolver = backend.listed::<FulfilmentKind>();
        let mut reconciler =
            ResourceManifestReconciler::new(backend.reads.clone(), Arc::clone(&roots), Default::default(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("creation");
        let name = reconciler.root_name();
        let applied = resolver.get(NAMESPACE, "sync-me").await.expect("policy");
        let digest = resource_document_spec_hash(&serde_json::to_value(applied.to_k8s_object()).expect("document")).expect("digest");
        assert_root_baseline(&backend, &key("sync-me"), &applied.metadata, &digest).await;

        // With the baseline annotations gone, the live spec still matches the root's baseline, so a
        // source change applies rather than reading as drift.
        let strip = |metadata: &flotilla_resources::ObjectMeta| {
            let mut meta = InputMeta::from(metadata);
            meta.annotations.remove(MANIFEST_BASELINE_HASH_ANNOTATION);
            meta.annotations.remove(LAST_APPLIED_HASH_ANNOTATION);
            meta
        };
        resolver
            .update(NAMESPACE, &strip(&applied.metadata), &applied.metadata.resource_version, applied.spec.clone())
            .await
            .expect("strip annotations");
        write(&dir.path().join("policy.yaml"), &manifest("sync-me", "manifest-2"));
        let report = reconciler.reconcile_once_for_test().await.expect("source change");
        assert_eq!((report.updated, report.drifted), (1, 0), "{report:?}");
        assert_eq!(resolver.get(NAMESPACE, "sync-me").await.expect("policy").spec.pool, "manifest-2");

        // A live edit, with the annotations gone again: drift is judged from the root's record.
        let current = resolver.get(NAMESPACE, "sync-me").await.expect("policy");
        resolver
            .update(NAMESPACE, &strip(&current.metadata), &current.metadata.resource_version, kind_spec("live"))
            .await
            .expect("live edit");
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("drift pass").drifted, 1);
        assert_eq!(resolver.get(NAMESPACE, "sync-me").await.expect("policy").spec.pool, "live", "drift is left untouched");

        // A refused document's refusal makes the stall; removing the document clears it, though the
        // other document still drifts.
        write(&dir.path().join("bad.yaml"), "invalid: [");
        reconciler.reconcile_once_for_test().await.expect("refusal pass");
        let refused = roots.root(NAMESPACE, &name).await.expect("read").expect("root");
        assert!(refused.status.stalled.is_some());
        assert!(refused.charter_refusal().is_some_and(|reason| reason.contains("bad.yaml")), "{:?}", refused.status);
        std::fs::remove_file(dir.path().join("bad.yaml")).expect("remove refused document");
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("removal pass").drifted, 1);
        let root = roots.root(NAMESPACE, &name).await.expect("read").expect("root");
        assert!(root.status.stalled.is_none(), "{:?}", root.status.stalled);
        assert_eq!(root.charter_refusal(), None);
        assert_eq!(root.status.documents.keys().collect::<Vec<_>>(), [&key("sync-me")]);

        let token = roots.request_resolution(NAMESPACE, &name, &key("sync-me"), ResolutionAction::Sync).await.expect("request");
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("sync pass").updated, 1);
        assert_eq!(resolver.get(NAMESPACE, "sync-me").await.expect("policy").spec.pool, "manifest-2");
        let root = roots.root(NAMESPACE, &name).await.expect("read").expect("root");
        assert_eq!(root.status.documents[&key("sync-me")].resolved_token.as_deref(), Some(token.as_str()));
        assert_eq!(root.status.documents[&key("sync-me")].resolution_outcome, Some(ResolutionOutcome::Synced));
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("settled pass").unchanged, 1);
    }

    // Behaviour (#3824 layer 2b-ii): with the definition kinds and ManifestRoot both on the
    // engine, a manifest's definition is applied with the manifest's origin, a settled document is
    // not written again, a source change applies, and a live edit reads as drift and is left. The
    // engine keeps no hash annotations: the root's baseline record judges both.
    #[tokio::test]
    async fn over_the_engine_a_manifest_definition_settles_applies_changes_and_reads_drift() {
        use flotilla_resources::{definitions::DefinitionOrigin, Forge};
        let forge = |host: &str| {
            format!(
                "apiVersion: flotilla.work/v1\nkind: Forge\nmetadata:\n  name: lab\nspec:\n  forge_id: lab\n  kind: forgejo\n  hosts: [{host}]\n  https_url: https://lab.example\n  git_ssh_host: lab.example\n"
            )
        };
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("forge.yaml"), &forge("lab.example"));
        let backend = EngineReads::open(HOME);
        let roots = roots(&backend);
        let forges = backend.listed::<Forge>();
        let mut reconciler =
            ResourceManifestReconciler::new(backend.reads.clone(), Arc::clone(&roots), Default::default(), NAMESPACE, dir.path());

        assert_eq!(reconciler.reconcile_once_for_test().await.expect("creation").created, 1);
        let applied = forges.get(NAMESPACE, "lab").await.expect("forge");
        let origin = flotilla_resources::definitions::origin(&applied.metadata.labels, &applied.metadata.annotations).expect("origin");
        assert!(
            matches!(&origin, DefinitionOrigin::Manifest { root, path, .. } if *root == reconciler.root_name() && path.as_deref() == Some("forge.yaml"))
        );

        let settled = reconciler.reconcile_once_for_test().await.expect("settled pass");
        assert_eq!((settled.unchanged, settled.updated), (1, 0), "{settled:?}");
        assert_eq!(forges.get(NAMESPACE, "lab").await.expect("forge").metadata.resource_version, applied.metadata.resource_version);

        write(&dir.path().join("forge.yaml"), &forge("git.lab.example"));
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("source change").updated, 1);
        assert!(forges.get(NAMESPACE, "lab").await.expect("forge").spec.hosts.contains("git.lab.example"));

        let current = forges.get(NAMESPACE, "lab").await.expect("forge");
        let mut live = current.spec.clone();
        live.hosts.insert("live.example".into());
        forges
            .apply(NAMESPACE, flotilla_store::kind_ports::ApplyMeta::of(&InputMeta::from(&current.metadata)), live)
            .await
            .expect("live edit");
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("drift pass").drifted, 1);
        assert!(forges.get(NAMESPACE, "lab").await.expect("forge").spec.hosts.contains("live.example"), "drift is left untouched");
    }

    /// A manifest directory holding documents of each kind a fleet's charter declares, two of them
    /// repositories, written to `dir`; the kinds, one a document.
    fn write_charter_of_every_kind(dir: &Path) -> Vec<&'static str> {
        let repository = |remote: &str| {
            let spec = flotilla_resources::RepositorySpec::remote(remote).expect("repository");
            let document = serde_json::json!({
                "apiVersion": "flotilla.work/v1", "kind": "Repository", "metadata": { "name": spec.key() }, "spec": spec,
            });
            (spec.key(), document.to_string())
        };
        let (alpha, alpha_document) = repository("https://github.com/example/alpha");
        let (_, beta_document) = repository("https://github.com/example/beta");
        let document = |kind: &str, name: &str, spec: &str| {
            format!("apiVersion: flotilla.work/v1\nkind: {kind}\nmetadata: {{ name: {name} }}\nspec: {spec}\n")
        };
        let credential = "{ consumer: { adapter: gh }, source: { kind: file, path: /tokens/gh }, lifecycle: static }";
        let forge = "{ forge_id: lab, kind: forgejo, hosts: [lab.example], https_url: 'https://lab.example', git_ssh_host: lab.example }";
        let designation = format!("{{ fleet: a, project: alpha, homes: [{}] }}", "a".repeat(64));
        let project = format!("{{ display_name: Alpha, default_workflow_ref: work, repositories: [{{ repo: {alpha} }}] }}");
        let files = [
            ("credential.yaml", "CredentialSpec", document("CredentialSpec", "gh", credential)),
            ("grant.yaml", "CredentialGrant", document("CredentialGrant", "gh", "{ selector: { projects: [alpha] }, credentials: [gh] }")),
            ("crew.yaml", "CrewDefaults", document("CrewDefaults", "fleet", "{ skills: {} }")),
            ("the-fleet.yaml", "FleetDesignation", document("FleetDesignation", FLEET_DESIGNATION_NAME, &designation)),
            ("forge.yaml", "Forge", document("Forge", "lab", forge)),
            ("project.yaml", "Project", document("Project", "alpha", &project)),
            ("alpha.json", "Repository", alpha_document),
            ("beta.json", "Repository", beta_document),
        ];
        files
            .map(|(file, kind, document)| {
                write(&dir.join(file), &document);
                kind
            })
            .to_vec()
    }

    // Behaviour: once applied, no document of any kind a charter declares is applied again
    // while the directory stands, by this reconciler or the next daemon's, and nothing is logged.
    #[tokio::test]
    async fn an_unchanged_directory_of_every_kind_settles() {
        let dir = tempfile::tempdir().expect("tempdir");
        let kinds = write_charter_of_every_kind(dir.path());
        let backend = EngineReads::open(HOME);
        let reconciler =
            || ResourceManifestReconciler::new(backend.reads.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        let mut first = reconciler();
        let applied = first.reconcile_once_for_test().await.expect("first pass");
        assert_eq!((applied.created, applied.errors.len()), (kinds.len(), 0), "{applied:?}");
        let mut positions = Vec::new();
        for kind in &kinds {
            positions.push((*kind, backend.reads.log_position(kind).await.expect("position")));
        }

        for mut again in [first, reconciler()] {
            for _ in 0..2 {
                let report = again.reconcile_once_for_test().await.expect("later pass");
                assert_eq!(report, ManifestPassReport { unchanged: kinds.len(), ..Default::default() });
            }
        }

        for (kind, position) in positions {
            let since = backend.reads.changed_since(kind, &position).await.expect("changes");
            assert!(
                matches!(&since, flotilla_resources::engine_records::Since::Changed { changes, .. } if changes.is_empty()),
                "{kind}: {since:?}"
            );
        }
    }

    /// Runs Git, keeping each command's arguments.
    #[derive(Default)]
    struct KeptCommands(std::sync::Mutex<Vec<String>>);

    #[async_trait::async_trait]
    impl CommandRunner for KeptCommands {
        async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
            self.0.lock().expect("commands").push(args.join(" "));
            let _busy = rigging_process::busy::busy();
            ProcessCommandRunner.run(cmd, args, cwd, label).await
        }
        async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
            self.0.lock().expect("commands").push(args.join(" "));
            let _busy = rigging_process::busy::busy();
            ProcessCommandRunner.run_output(cmd, args, cwd, label).await
        }
        async fn run_to_file(&self, cmd: &str, args: &[&str], cwd: &Path, destination: &Path) -> Result<(), String> {
            self.0.lock().expect("commands").push(args.join(" "));
            let _busy = rigging_process::busy::busy();
            ProcessCommandRunner.run_to_file(cmd, args, cwd, destination).await
        }
        async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
            ProcessCommandRunner.exists(cmd, args).await
        }
    }

    // Behaviour: a root's branch is read as its head is told to have moved, and nothing is run for
    // one that has not, however long that is.
    #[tokio::test(start_paused = true)]
    async fn an_unmoved_branch_is_not_read_again() {
        let repo = committed_manifest_repo();
        git(repo.path(), &["branch", "-M", "main"]);
        let cache = tempfile::tempdir().expect("charter cache");
        let backend = EngineReads::open(HOME);
        let runner = Arc::new(KeptCommands::default());
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("git", "/usr/bin/git"));
        let root = ExecutionEnvironmentPath::new(repo.path());
        let vcs = GitVcsFactory.probe(&bag, &ConfigStore::with_base(repo.path()), &root, runner.clone()).await.expect("Git");
        let source = repo.path().to_string_lossy().into_owned();
        let binding = CharterSource::Repository { repo: source.as_str().into(), branch: "main".into(), path: Default::default() };
        let mut reconciler =
            ResourceManifestReconciler::new(backend.reads.clone(), roots(&backend), Default::default(), NAMESPACE, cache.path())
                .with_vcs(vcs.clone())
                .with_binding(Some(binding));
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("first pass").created, 1);
        let heads = Arc::clone(&reconciler.heads);
        let _running = Running::start(reconciler);
        assert!(heads.observe(cache.path(), &*vcs).await.is_empty());
        tokio::time::sleep(Duration::from_secs(60)).await;

        runner.0.lock().expect("commands").clear();
        tokio::time::sleep(Duration::from_secs(60 * 60)).await;
        assert_eq!(*runner.0.lock().expect("commands"), Vec::<String>::new());

        write(&repo.path().join("policy.yaml"), &manifest("versioned", "next"));
        git(repo.path(), &["commit", "-am", "next"]);
        assert!(heads.observe(cache.path(), &*vcs).await.is_empty());
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(backend.keyed::<FulfilmentKind>().get(NAMESPACE, "versioned").await.expect("policy").spec.pool, "next");
    }

    #[tokio::test]
    async fn claimed_resolution_is_not_replayed_after_reconciler_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("interrupted", "manifest"));
        let backend = EngineReads::open(HOME);
        let resolver = backend.listed::<FulfilmentKind>();
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("creation");
        let applied = resolver.get(NAMESPACE, "interrupted").await.expect("policy");
        resolver
            .update(NAMESPACE, &InputMeta::from(&applied.metadata), &applied.metadata.resource_version, kind_spec("live"))
            .await
            .expect("live edit");
        reconciler.reconcile_once_for_test().await.expect("drift pass");
        let token = set_resolution(&backend, key("interrupted"), ResolutionAction::Sync).await;
        assert!(reconciler.roots.claim_resolution(NAMESPACE, &reconciler.root_name(), &key("interrupted"), &token).await.expect("claim"));

        let mut restarted = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        assert_eq!(restarted.reconcile_once_for_test().await.expect("restart pass").drifted, 1);
        assert_eq!(resolver.get(NAMESPACE, "interrupted").await.expect("policy").spec.pool, "live");
        let root = test_root(&backend).await;
        let status = root.status.expect("status");
        let state = &status.documents[&key("interrupted")];
        assert_eq!(state.resolved_token.as_deref(), Some(token.as_str()));
        assert_eq!(state.resolution_outcome, Some(ResolutionOutcome::Started));

        set_resolution(&backend, key("interrupted"), ResolutionAction::Sync).await;
        assert_eq!(restarted.reconcile_once_for_test().await.expect("new token pass").updated, 1);
        assert_eq!(resolver.get(NAMESPACE, "interrupted").await.expect("policy").spec.pool, "manifest");
    }

    #[tokio::test]
    async fn adopt_resolution_writes_live_spec_to_manifest_at_reconciler_seam() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("policy.yaml");
        write(&path, &manifest("adopt-me", "manifest"));
        let backend = EngineReads::open(HOME);
        let resolver = backend.listed::<FulfilmentKind>();
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("creation");
        let applied = resolver.get(NAMESPACE, "adopt-me").await.expect("policy");
        resolver
            .update(NAMESPACE, &InputMeta::from(&applied.metadata), &applied.metadata.resource_version, kind_spec("live"))
            .await
            .expect("live edit");
        reconciler.reconcile_once_for_test().await.expect("refusal");
        set_resolution(&backend, key("adopt-me"), ResolutionAction::Adopt).await;

        let report = reconciler.reconcile_once_for_test().await.expect("adopt pass");
        let rendered = std::fs::read_to_string(path).expect("updated manifest");
        assert_eq!(report.updated, 1);
        assert!(rendered.contains("pool: live"));
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("settled pass").unchanged, 1);
    }

    #[tokio::test]
    async fn unmanaged_object_is_never_adopted() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("unmanaged", "manifest"));
        let backend = EngineReads::open(HOME);
        backend
            .keyed::<FulfilmentKind>()
            .create(NAMESPACE, &InputMeta::builder().name("unmanaged".to_string()).build(), kind_spec("live"))
            .await
            .expect("unmanaged policy");
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());

        let report = reconciler.reconcile_once_for_test().await.expect("manifest pass");
        let object = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "unmanaged").await.expect("policy");

        assert_eq!(report.unmanaged, 1);
        assert_eq!(object.spec.pool, "live");
        assert!(!object.metadata.labels.contains_key(MANAGED_BY_LABEL));
        let status = test_root(&backend).await.status.expect("status");
        assert_eq!(status.documents[&key("unmanaged")].phase, DocumentPhase::Refused);
        assert!(status.stalled.expect("stall").evidence.contains("unmanaged"));

        set_resolution(&backend, key("unmanaged"), ResolutionAction::Sync).await;
        let report = reconciler.reconcile_once_for_test().await.expect("unmanaged sync pass");
        let still_unmanaged = backend.keyed::<FulfilmentKind>().get(NAMESPACE, "unmanaged").await.expect("policy");
        let root = test_root(&backend).await;
        let status = root.status.expect("status");
        let state = &status.documents[&key("unmanaged")];
        assert_eq!(report.unmanaged, 1);
        assert_eq!(still_unmanaged.spec.pool, "live");
        assert_eq!(still_unmanaged.metadata.resource_version, object.metadata.resource_version);
        assert_eq!(state.phase, DocumentPhase::Refused);
        assert_eq!(state.resolved_token, None);
    }

    #[tokio::test]
    async fn unmanaged_warning_is_rearmed_after_ownership_is_restored() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("unmanaged", "manifest"));
        let backend = EngineReads::open(HOME);
        let resolver = backend.listed::<FulfilmentKind>();
        resolver
            .create(NAMESPACE, &InputMeta::builder().name("unmanaged".to_string()).build(), kind_spec("live"))
            .await
            .expect("unmanaged policy");
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        let identity =
            ObjectIdentity { kind: "FulfilmentKind".to_string(), namespace: NAMESPACE.to_string(), name: "unmanaged".to_string() };

        reconciler.reconcile_once_for_test().await.expect("initial unmanaged pass");
        assert!(reconciler.warned_unmanaged.contains(&identity));

        // Ownership is the definition's origin on the engine: the manifest takes over an
        // unmanaged definition whose live spec an operator brings to the declared one.
        let object = resolver.get(NAMESPACE, "unmanaged").await.expect("policy");
        resolver
            .update(NAMESPACE, &InputMeta::from(&object.metadata), &object.metadata.resource_version, kind_spec("manifest"))
            .await
            .expect("converge");
        reconciler.reconcile_once_for_test().await.expect("adopting pass");
        let object = resolver.get(NAMESPACE, "unmanaged").await.expect("policy");
        assert_eq!(object.metadata.labels.get(MANAGED_BY_LABEL).map(String::as_str), Some(MANIFEST_MANAGED_BY_VALUE));
        assert!(!reconciler.warned_unmanaged.contains(&identity));

        // An operator's apply without the manifest's stamps makes it the operator's again.
        let meta = InputMeta::builder().name("unmanaged".to_string()).build();
        resolver.update(NAMESPACE, &meta, &object.metadata.resource_version, kind_spec("live")).await.expect("remove ownership");
        let report = reconciler.reconcile_once_for_test().await.expect("unmanaged again");

        assert_eq!(report.unmanaged, 1);
        assert!(reconciler.warned_unmanaged.contains(&identity));
    }

    #[tokio::test]
    async fn malformed_document_reports_its_path_and_does_not_block_remaining_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("broken.yaml"), "kind: [");
        write(&dir.path().join("valid.yaml"), &manifest("valid", "one"));
        let backend = EngineReads::open(HOME);
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());

        let report = reconciler.reconcile_once_for_test().await.expect("manifest pass");

        assert_eq!(report.created, 1);
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.errors[0].path, PathBuf::from("broken.yaml"));
        assert!(report.errors[0].reason.contains("parse YAML"));
        backend.keyed::<FulfilmentKind>().get(NAMESPACE, "valid").await.expect("valid policy");
        let status = test_root(&backend).await.status.expect("status");
        let broken = DocumentKey { path: "broken.yaml".into(), kind: String::new(), namespace: String::new(), name: String::new() };
        assert_eq!(status.documents[&broken].phase, DocumentPhase::Refused);
        assert!(status.stalled.expect("stall").evidence.contains("broken.yaml"));
    }

    #[tokio::test]
    async fn deleting_a_root_does_not_prune_its_objects() {
        let dir = tempfile::tempdir().expect("tempdir");
        write(&dir.path().join("policy.yaml"), &manifest("retained", "one"));
        let backend = EngineReads::open(HOME);
        let mut reconciler = ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir.path());
        reconciler.reconcile_once_for_test().await.expect("initial pass");

        roots(&backend).retire(NAMESPACE, &reconciler.root_name()).await.expect("remove declared root");
        backend.keyed::<FulfilmentKind>().get(NAMESPACE, "retained").await.expect("root deletion must not prune object");
    }

    fn forge_manifest(host: &str) -> String {
        format!(
            "apiVersion: flotilla.work/v1\nkind: Forge\nmetadata:\n  name: lab\nspec:\n  forge_id: lab\n  kind: forgejo\n  hosts: [{host}]\n  https_url: https://lab.example\n  git_ssh_host: lab.example\n"
        )
    }

    /// A store a root's pruning runs over: its name, the engine home that holds it, and its
    /// backend and roots.
    type PruningStore = (&'static str, EngineReads, ResourceReads, Arc<dyn ManifestRoots>);

    /// The store a root's pruning runs over: the engine's roots and definitions.
    fn pruning_stores() -> Vec<PruningStore> {
        let home = EngineReads::open(HOME);
        let (backend, roots) = (home.reads.clone(), roots(&home));
        vec![("engine", home, backend, roots)]
    }

    fn forge_key() -> DocumentKey {
        DocumentKey { path: "forge.yaml".into(), kind: "Forge".into(), namespace: NAMESPACE.into(), name: "lab".into() }
    }

    // Behaviour (#3992): a revision that no longer declares a document the root applied deletes
    // the resource it owns, and the root reports the deletion with that revision; on both stores.
    #[tokio::test]
    async fn removing_a_document_deletes_its_resource_and_reports_the_revision() {
        for (store, _directory, backend, roots) in pruning_stores() {
            let dir = tempfile::tempdir().expect("tempdir");
            write(&dir.path().join("forge.yaml"), &forge_manifest("lab.example"));
            let forges = backend.listed::<flotilla_resources::Forge>();
            let mut reconciler =
                ResourceManifestReconciler::new(backend.clone(), Arc::clone(&roots), Default::default(), NAMESPACE, dir.path())
                    .with_revision("r1");
            reconciler.reconcile_once_for_test().await.expect("creation");
            forges.get(NAMESPACE, "lab").await.expect("applied");

            std::fs::remove_file(dir.path().join("forge.yaml")).expect("remove document");
            let mut reconciler = reconciler.with_revision("r2");
            let report = reconciler.reconcile_once_for_test().await.expect("removal pass");
            assert_eq!(report.deleted, 1, "{store}: {report:?}");
            assert!(matches!(forges.get(NAMESPACE, "lab").await, Err(ResourceError::NotFound { .. })), "{store}: the resource is deleted");
            let root = roots.root(NAMESPACE, &reconciler.root_name()).await.expect("read").expect("root");
            let state = &root.status.documents[&forge_key()];
            assert_eq!((state.phase, state.removed_in.as_deref()), (DocumentPhase::Deleted, Some("r2")), "{store}");
            assert!(root.status.stalled.is_none(), "{store}: {:?}", root.status.stalled);
        }
    }

    // Behaviour (#3992): a removed document whose resource was edited since the root last applied
    // it keeps the resource, and the root reports it orphaned, with the reason and the revision
    // that removed it, for an operator; on both stores.
    #[tokio::test]
    async fn removing_a_live_edited_document_keeps_its_resource_and_reports_it_orphaned() {
        for (store, _directory, backend, roots) in pruning_stores() {
            let dir = tempfile::tempdir().expect("tempdir");
            write(&dir.path().join("forge.yaml"), &forge_manifest("lab.example"));
            let forges = backend.listed::<flotilla_resources::Forge>();
            let mut reconciler =
                ResourceManifestReconciler::new(backend.clone(), Arc::clone(&roots), Default::default(), NAMESPACE, dir.path())
                    .with_revision("r1");
            reconciler.reconcile_once_for_test().await.expect("creation");
            let current = forges.get(NAMESPACE, "lab").await.expect("applied");
            let mut live = current.spec.clone();
            live.hosts.insert("live.example".into());
            forges
                .apply(NAMESPACE, flotilla_store::kind_ports::ApplyMeta::of(&InputMeta::from(&current.metadata)), live)
                .await
                .expect("live edit");

            std::fs::remove_file(dir.path().join("forge.yaml")).expect("remove document");
            let mut reconciler = reconciler.with_revision("r2");
            let report = reconciler.reconcile_once_for_test().await.expect("removal pass");
            assert_eq!((report.deleted, report.orphaned), (0, 1), "{store}: {report:?}");
            assert!(forges.get(NAMESPACE, "lab").await.expect("kept").spec.hosts.contains("live.example"), "{store}: the edit stands");
            let root = roots.root(NAMESPACE, &reconciler.root_name()).await.expect("read").expect("root");
            let state = &root.status.documents[&forge_key()];
            assert_eq!((state.phase, state.removed_in.as_deref()), (DocumentPhase::Orphaned, Some("r2")), "{store}");
            let reason = state.reason.as_deref().expect("reason");
            assert!(reason.contains("edited since its last apply"), "{store}: {reason}");
            assert!(root.status.stalled.as_ref().expect("stall").evidence.contains("forge.yaml"), "{store}");
        }
    }

    /// A reconciler over `dir` that has applied `policy.yaml` declaring `name`, and its backend.
    async fn applied_policy(dir: &Path, name: &str) -> (EngineReads, ResourceManifestReconciler) {
        write(&dir.join("policy.yaml"), &manifest(name, "one"));
        let backend = EngineReads::open(HOME);
        let mut reconciler =
            ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), NAMESPACE, dir).with_revision("r1");
        reconciler.reconcile_once_for_test().await.expect("creation");
        (backend, reconciler)
    }

    // Behaviour (#3992): a source that does not load is not a revision that removed its
    // documents: the pass is refused before any is judged, and nothing is deleted.
    #[tokio::test]
    async fn a_source_that_does_not_load_prunes_nothing() {
        let parent = tempfile::tempdir().expect("tempdir");
        let dir = parent.path().join("manifests");
        std::fs::create_dir(&dir).expect("manifest directory");
        let (backend, mut reconciler) = applied_policy(&dir, "kept").await;
        std::fs::remove_dir_all(&dir).expect("remove the source");

        reconciler.reconcile_once_for_test().await.expect_err("the source does not load");
        backend.keyed::<FulfilmentKind>().get(NAMESPACE, "kept").await.expect("nothing is pruned");
        assert_eq!(test_root(&backend).await.status.expect("status").documents[&key("kept")].phase, DocumentPhase::Applied);
    }

    // Behaviour (#3992): a file this revision holds but cannot parse may still declare its
    // documents, so their records stand and their resources are kept.
    #[tokio::test]
    async fn an_unparsed_file_keeps_its_documents_records_and_resources() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (backend, mut reconciler) = applied_policy(dir.path(), "kept").await;
        write(&dir.path().join("policy.yaml"), "invalid: [");

        let report = reconciler.reconcile_once_for_test().await.expect("refusal pass");
        assert_eq!((report.deleted, report.orphaned), (0, 0), "{report:?}");
        backend.keyed::<FulfilmentKind>().get(NAMESPACE, "kept").await.expect("nothing is pruned");
        let status = test_root(&backend).await.status.expect("status");
        assert!(status.documents[&key("kept")].baseline_hash.is_some(), "its baseline stands");
    }

    // Behaviour (#3992): a document moved to another file is still declared, so its resource is
    // not judged removed under the old path, even while the new path reads it as drift.
    #[tokio::test]
    async fn a_moved_document_is_not_pruned() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (backend, mut reconciler) = applied_policy(dir.path(), "moved").await;
        let policies = backend.listed::<FulfilmentKind>();
        let current = policies.get(NAMESPACE, "moved").await.expect("applied");
        let live = kind_spec("live");
        policies
            .update(NAMESPACE, &InputMeta::from(&current.metadata), &current.metadata.resource_version, live.clone())
            .await
            .expect("live edit");
        std::fs::rename(dir.path().join("policy.yaml"), dir.path().join("moved.yaml")).expect("move document");

        let report = reconciler.reconcile_once_for_test().await.expect("move pass");
        assert_eq!((report.drifted, report.deleted, report.orphaned), (1, 0, 0), "{report:?}");
        assert_eq!(policies.get(NAMESPACE, "moved").await.expect("nothing is pruned").spec.pool, "live");
        let documents = test_root(&backend).await.status.expect("status").documents;
        assert!(!documents.contains_key(&key("moved")), "the old key is dropped: {documents:?}");
    }

    // Behaviour (#3992): a suspended document that is removed is orphaned, not deleted; resuming
    // it lets the next pass delete its unchanged resource.
    #[tokio::test]
    async fn a_removed_suspended_document_is_deleted_once_resumed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (backend, reconciler) = applied_policy(dir.path(), "paused").await;
        set_suspended(&backend, key("paused"), true).await;
        std::fs::remove_file(dir.path().join("policy.yaml")).expect("remove document");
        let mut reconciler = reconciler.with_revision("r2");

        assert_eq!(reconciler.reconcile_once_for_test().await.expect("suspended pass").orphaned, 1);
        backend.keyed::<FulfilmentKind>().get(NAMESPACE, "paused").await.expect("kept while suspended");
        let state = test_root(&backend).await.status.expect("status").documents[&key("paused")].clone();
        assert_eq!(state.phase, DocumentPhase::Orphaned);
        assert!(state.reason.as_deref().is_some_and(|reason| reason.starts_with("suspended")), "{state:?}");

        set_suspended(&backend, key("paused"), false).await;
        assert_eq!(reconciler.reconcile_once_for_test().await.expect("resumed pass").deleted, 1);
        assert!(matches!(backend.keyed::<FulfilmentKind>().get(NAMESPACE, "paused").await, Err(ResourceError::NotFound { .. })));
        let state = &test_root(&backend).await.status.expect("status").documents[&key("paused")];
        assert_eq!((state.phase, state.removed_in.as_deref()), (DocumentPhase::Deleted, Some("r2")));
    }
}

#[cfg(test)]
mod registered_charter_tests {
    use std::time::Duration;

    use flotilla_config::ConfigStore;
    use flotilla_core::in_process::InProcessDaemon;
    use flotilla_discovery_testkit::fake_discovery;
    use flotilla_protocol::HostName;
    use flotilla_provisioning_testkit::EngineReads;
    use flotilla_resources::{
        CharterPointer, FulfilmentKind, Project, ProjectRepositoryRole, ProjectRepositorySpec, ProjectSpec, RepositoryKey,
        ResourceProvenance,
    };
    use flotilla_resources::{InputMeta, ManifestRoot};

    use super::tests::{roots, HOME};
    use super::*;
    use crate::testkits::server::spawn_in_memory_request_topology;

    fn project(pointer: CharterPointer) -> Value {
        let spec = ProjectSpec::builder()
            .display_name("App".into())
            .default_workflow_ref("single-agent".into())
            .charter(pointer)
            .repositories(vec![ProjectRepositorySpec::builder()
                .repo(RepositoryKey("app-repo".into()))
                .roles(std::collections::BTreeSet::from([ProjectRepositoryRole::Code]))
                .build()])
            .build();
        serde_json::json!({"apiVersion": "flotilla.work/v1", "kind": "Project", "metadata": {"name": "app"}, "spec": spec})
    }

    // #2721: scope refusal happens before any resource writes and preserves the
    // last applied revision and records. Fixing the source recovers its attention.
    #[tokio::test]
    async fn scope_refusal_preserves_the_entire_last_applied_candidate() {
        let directory = tempfile::tempdir().expect("fleet directory");
        let backend = EngineReads::open(HOME);
        let pointer = CharterPointer::Inline { documents: vec![], files: BTreeMap::new() };
        let good = project(pointer);
        std::fs::write(directory.path().join("project.json"), serde_json::to_string(&good).expect("encode")).expect("write");
        let mut reconciler =
            ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), "flotilla", directory.path())
                .with_binding(Some(CharterSource::LocalDirectory { directory: directory.path().to_string_lossy().into_owned().into() }));
        reconciler.reconcile_once_for_test().await.expect("initial apply");
        let initial_root = backend.listed::<ManifestRoot>().get("flotilla", &reconciler.root_name()).await.expect("root");
        let initial_project = backend.listed::<Project>().get("flotilla", "app").await.expect("project");
        let mut bad = good.clone();
        bad["spec"]["display_name"] = serde_json::json!("Must not apply");
        bad["spec"]["charter"]["documents"] = serde_json::json!([{"apiVersion": "flotilla.work/v1", "kind": "FulfilmentKind", "metadata": {"name": "escape"}, "spec": {"host_ref": "host", "pool": "other", "realisation": "host_direct"}}]);
        std::fs::write(directory.path().join("project.json"), serde_json::to_string(&bad).expect("encode")).expect("write refused head");
        let error = reconciler.reconcile_once().await.expect_err("refuse whole candidate");
        assert!(error.contains("delegated scope `flotilla/app`"), "{error}");
        assert_eq!(backend.listed::<Project>().get("flotilla", "app").await.expect("project").spec, initial_project.spec);
        assert!(backend.listed::<FulfilmentKind>().local("flotilla").await.expect("policies").is_empty());
        let refused =
            backend.listed::<ManifestRoot>().get("flotilla", &reconciler.root_name()).await.expect("refused root").status.expect("status");
        assert_eq!(refused.applied_revision, initial_root.status.expect("initial status").applied_revision);
        assert!(refused.source_error.is_some());
        assert!(refused.stalled.is_some());
        std::fs::write(directory.path().join("project.json"), serde_json::to_string(&good).expect("encode")).expect("restore");
        reconciler.reconcile_once().await.expect("recover");
        let recovered =
            backend.listed::<ManifestRoot>().get("flotilla", &reconciler.root_name()).await.expect("root").status.expect("status");
        assert!(recovered.source_error.is_none());
        assert!(recovered.stalled.is_none());
    }

    // #2721: even a legacy unbound fleet source stamps updated charter revisions
    // when resource specs are unchanged; pointer removal clears charter provenance.
    #[tokio::test]
    async fn unbound_source_refreshes_charter_provenance_and_can_return_to_legacy() {
        let directory = tempfile::tempdir().expect("fleet input");
        let backend = EngineReads::open(HOME);
        let workflow = serde_json::json!({"apiVersion": "flotilla.work/v1", "kind": "WorkflowTemplate", "metadata": {"name": "app--govern", "annotations": {flotilla_resources::definition_provenance::MATERIALIZED_PROJECT_ANNOTATION: "app"}}, "spec": {"repository_refs": ["app-repo"], "vessels": []}});
        let mut registration = project(CharterPointer::Inline { documents: vec![workflow.clone()], files: BTreeMap::new() });
        let mut legacy_spec: ProjectSpec = serde_json::from_value(registration["spec"].clone()).expect("legacy spec");
        legacy_spec.charter = None;
        backend
            .keyed::<Project>()
            .create(
                "flotilla",
                &InputMeta::builder()
                    .name("app".into())
                    .annotations(BTreeMap::from([
                        (flotilla_charter::project_declaration::BOOTSTRAP_REPOSITORY_ANNOTATION.into(), "app-repo".into()),
                        (flotilla_resources::definition_provenance::BOOTSTRAP_COMMIT_ANNOTATION.into(), "bootstrap".into()),
                    ]))
                    .build(),
                legacy_spec,
            )
            .await
            .expect("legacy bootstrap Project");
        let path = directory.path().join("project.json");
        std::fs::write(&path, serde_json::to_string(&registration).expect("encode")).expect("registration");
        let mut reconciler =
            ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), "flotilla", directory.path())
                .with_revision("first");
        let report = reconciler.reconcile_once_for_test().await.expect("first apply");
        assert!(report.errors.is_empty(), "{report:?}");
        let registered = backend.listed::<Project>().get("flotilla", "app").await.expect("transferred registration");
        assert!(registered.spec.charter.is_some());
        assert_eq!(registered.metadata.labels[MANAGED_BY_LABEL], MANIFEST_MANAGED_BY_VALUE);
        let workflows = backend.listed::<flotilla_resources::WorkflowTemplate>();
        assert_eq!(
            workflows.get("flotilla", "app--govern").await.expect("workflow").metadata.annotations[MANIFEST_REVISION_ANNOTATION],
            "first"
        );
        reconciler.fixed_revision = Some("second".into());
        reconciler.reconcile_once().await.expect("refresh same specs");
        let refreshed = workflows.get("flotilla", "app--govern").await.expect("workflow");
        assert_eq!(refreshed.metadata.annotations[MANIFEST_REVISION_ANNOTATION], "second");
        assert_eq!(refreshed.metadata.annotations[crate::charter_delegation::CHARTER_REVISION], "second");
        registration["spec"].as_object_mut().expect("spec").remove("charter");
        std::fs::write(&path, serde_json::to_string(&registration).expect("encode")).expect("remove pointer");
        std::fs::write(directory.path().join("workflow.json"), serde_json::to_string(&workflow).expect("encode")).expect("legacy document");
        reconciler.fixed_revision = Some("third".into());
        reconciler.reconcile_once().await.expect("return to legacy");
        let legacy = workflows.get("flotilla", "app--govern").await.expect("preserved workflow");
        assert!(!legacy.metadata.annotations.contains_key(crate::charter_delegation::CHARTER_SCOPE));
        assert!(!legacy.metadata.annotations.contains_key(crate::charter_delegation::CHARTER_REVISION));
        assert_eq!(legacy.spec, refreshed.spec);
    }

    // ADR 0062: a registered charter's `image/` applies as its
    // project's ImageLayer, and removing the directory removes the layer.
    // Layers the charter did not author are left alone.
    #[tokio::test]
    async fn registered_charter_layer_is_removed_with_its_directory() {
        let directory = tempfile::tempdir().expect("fleet input");
        let backend = EngineReads::open(HOME);
        let files = BTreeMap::from([
            (
                "image/layer.yaml".to_string(),
                "name: app-native\nversion: 1.0.0\ntier: project\nprovides: [project:app]\nprobe: \"true\"\n".to_string(),
            ),
            ("image/Dockerfile.fragment".to_string(), "FROM ${BASE}\nRUN true\n".to_string()),
        ]);
        let mut registration = project(CharterPointer::Inline { documents: vec![], files });
        let path = directory.path().join("project.json");
        std::fs::write(&path, serde_json::to_string(&registration).expect("encode")).expect("registration");
        let other = flotilla_resources::ImageLayerSpec::builder()
            .name("rust".into())
            .version("1.99.0".into())
            .tier(flotilla_resources::ImageLayerTier::Shared)
            .source(flotilla_resources::ImageLayerSource::Installation)
            .fragment("FROM ${BASE}\n".into())
            .probe("true".into())
            .build();
        let layers = backend.listed::<flotilla_resources::ImageLayer>();
        layers
            .apply("flotilla", flotilla_store::kind_ports::ApplyMeta::named(other.resource_name()), other.clone())
            .await
            .expect("other layer");
        let mut reconciler =
            ResourceManifestReconciler::new(backend.clone(), roots(&backend), Default::default(), "flotilla", directory.path())
                .with_revision("first");
        let report = reconciler.reconcile_once_for_test().await.expect("first apply");
        assert!(report.errors.is_empty(), "{report:?}");
        let name = layers
            .definitions("flotilla")
            .await
            .expect("layers")
            .into_iter()
            .map(|layer| layer.metadata.name)
            .find(|name| name.starts_with("project-app-app-native-1.0.0-"))
            .expect("project layer applied");
        let applied = layers.get("flotilla", &name).await.expect("project layer");
        assert_eq!(applied.spec.project.as_deref(), Some("app"));
        registration["spec"]["charter"]["files"] = serde_json::json!({});
        std::fs::write(&path, serde_json::to_string(&registration).expect("encode")).expect("remove layer");
        reconciler.reconcile_once().await.expect("opt out");
        // The shipped stdlib layers are always listed; only the stored layers are under test.
        let names = layers
            .definitions("flotilla")
            .await
            .expect("layers")
            .into_iter()
            .map(|layer| layer.metadata.name)
            .filter(|name| !flotilla_resources::builtins::is_builtin("ImageLayer", name))
            .collect::<Vec<_>>();
        assert_eq!(names, [other.resource_name()]);
    }

    // #2721: a fleet-repo policy federates to the host it targets alongside a
    // legacy locally authored policy; updates federate without altering local inputs.
    #[tokio::test(start_paused = true)]
    async fn fleet_placement_policy_federates_alongside_host_local_policy() {
        let directory = tempfile::tempdir().expect("fleet input");
        for (name, machine) in [("fleet-config", "fleet-root"), ("host-config", "host-root")] {
            let config = directory.path().join(name);
            std::fs::create_dir_all(&config).expect("config directory");
            std::fs::write(config.join("daemon.toml"), format!("machine_id = '{machine}'\n")).expect("machine identity");
        }
        let input = directory.path().join("input");
        std::fs::create_dir(&input).expect("input directory");
        let fleet = InProcessDaemon::new(
            vec![],
            Arc::new(ConfigStore::with_base(directory.path().join("fleet-config"))),
            fake_discovery(false),
            HostName::new("fleet-home"),
        )
        .await;
        let host = InProcessDaemon::new(
            vec![],
            Arc::new(ConfigStore::with_base(directory.path().join("host-config"))),
            fake_discovery(false),
            HostName::new("target-host"),
        )
        .await;
        let (fleet_reads, host_reads) = (fleet.resource_reads(), host.resource_reads());
        let host_ref = host.local_host_summary().await.environment_id.host_id().expect("host ID").to_string();
        let spec = flotilla_resources::FulfilmentKindSpec::builder()
            .host_ref(host_ref)
            .pool("fake-terminals".into())
            .realisation(flotilla_resources::FulfilmentRealisation::HostDirect)
            .build();
        host_reads
            .keyed::<FulfilmentKind>()
            .create("flotilla", &InputMeta::builder().name("legacy-local".into()).build(), spec.clone())
            .await
            .expect("legacy local policy");
        let path = input.join("placement.json");
        let mut document = serde_json::json!({"apiVersion": "flotilla.work/v1", "kind": "FulfilmentKind", "metadata": {"name": "fleet-target-host"}, "spec": spec});
        std::fs::write(&path, serde_json::to_string(&document).expect("encode")).expect("fleet policy");
        let mut reconciler =
            ResourceManifestReconciler::new(fleet_reads, fleet.manifest_roots(), fleet.charter_authoring(), "flotilla", &input)
                .with_binding(Some(CharterSource::LocalDirectory { directory: input.to_string_lossy().into_owned().into() }));
        reconciler.reconcile_once_for_test().await.expect("apply fleet policy");
        let topology = spawn_in_memory_request_topology(fleet, host).await.expect("connect daemon stores");
        for cost_class in [flotilla_resources::FulfilmentCostClass::OwnedIdle, flotilla_resources::FulfilmentCostClass::Metered] {
            if cost_class == flotilla_resources::FulfilmentCostClass::Metered {
                document["spec"]["cost_class"] = serde_json::json!(cost_class);
                std::fs::write(&path, serde_json::to_string(&document).expect("encode")).expect("update fleet policy");
                reconciler.reconcile_once().await.expect("apply policy update");
            }
            let replicated = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(policy) = host_reads.keyed::<FulfilmentKind>().get_read("flotilla", "fleet-target-host").await {
                        if policy.object.spec.cost_class == cost_class {
                            break policy;
                        }
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("policy federates to target host");
            assert!(matches!(replicated.provenance, ResourceProvenance::Replica { .. }));
            assert_eq!(replicated.object.spec.host_ref, spec.host_ref);
            assert_eq!(
                host_reads.keyed::<FulfilmentKind>().get("flotilla", "legacy-local").await.expect("local policy preserved").spec,
                spec
            );
        }
        drop(topology);
    }

    // Records name their root in an annotation, so its spelling is fixed (#5270).
    #[test]
    fn a_manifest_root_keeps_its_name() {
        assert_eq!(super::manifest_root_name("kiwi", std::path::Path::new("/manifests"), "charter"), "manifest-6c16dbcf1c02a24b");
    }
}
