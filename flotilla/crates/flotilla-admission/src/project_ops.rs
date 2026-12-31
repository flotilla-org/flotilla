//! Project registration, refresh, and operational entry materialization.

use crate::convoy_admission::{project_not_ready_error, ConvoyStartTask};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_charter::{
    ops_entry::{
        parse_operational_entry, OperationalEntryDefinition, IGNORED_FIELDS_ANNOTATION, MATERIALIZED_PROJECT_ANNOTATION,
        SOURCE_COMMIT_ANNOTATION, SOURCE_ENTRY_PATH_ANNOTATION, SOURCE_REPOSITORY_ANNOTATION, VERIFICATION_PROJECT_ANNOTATION,
        VERIFICATION_PROVENANCE_ANNOTATION,
    },
    project_declaration::{
        declaration_directory, parse_project_declaration, ProjectDeclaration, BOOTSTRAP_COMMIT_ANNOTATION, BOOTSTRAP_REPOSITORY_ANNOTATION,
        DECLARATION_FILE, DECLARATION_FILE_ANNOTATION,
    },
};
use flotilla_config::FollowedBootstrap;
use flotilla_protocol::{
    qualified_path::{HostId, QualifiedPath},
    ProviderData,
};
use flotilla_resources::unreadable;
use flotilla_resources::{
    checkout_path::checkout_path,
    default_branch_lookups::DefaultBranchLookups,
    definition_provenance::{MANIFEST_RECONCILER_ROOT_ANNOTATION, WHOLE_REPOSITORY_PROJECT_MANAGER},
    definitions::declares,
    discovered_checkouts::DiscoveredCheckouts,
};
use flotilla_resources::{
    normalize_project_spec, Clock, ConvoyRepositorySpec, DeclarationRefusedCondition, DeclaredRole, Forge, InputMeta, Project,
    ProjectRepositoryRole, ProjectRepositorySpec, ProjectSpec, ProjectStatusPatch, ReadResourceObject, Repository, RepositoryIdentity,
    RepositoryKey, RepositorySpec, ResourceError, ResourceObject, ResourceProvenance, StandingConfiguration, WorkflowTemplateSpec,
    MANAGED_BY_LABEL,
};
use flotilla_store::{
    apply_status_patch as apply_resource_status_patch, ensure_repository,
    kind_ports::{ApplyMeta, KindKeyed, KindQueried},
};
use tracing::debug;

use crate::kinds::{own_definition, selected_definitions, AdmissionKinds};
use crate::repository_inspection::{
    in_declaration_directory, LocalCheckoutInspection, OperationalEntriesInspection, ProjectDeclarationInspection, RepositoryInspection,
    RepositoryInspector,
};
use crate::support::{ensure_repository_and_default_project_workflow, repository_matches_target};

/// A refresh refusal preserves file identity independently of its display text.
struct OperationalEntryRefusal {
    entry_path: Option<String>,
    message: String,
}

/// What reading a project's operational entries gave.
struct OperationalEntries {
    changes: Vec<String>,
    outcomes: Vec<String>,
    /// Every standing role they declare; when they were not all read here, nothing is said of the
    /// roles, and this says why.
    standing: Result<Vec<DeclaredRole>, RolesOutcome>,
}

impl OperationalEntries {
    fn unread(outcome: String, roles: RolesOutcome) -> Self {
        Self { changes: Vec::new(), outcomes: vec![outcome], standing: Err(roles) }
    }
}

impl std::fmt::Display for OperationalEntryRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub fn validate_project_name(name: &str) -> Result<(), String> {
    let normalized = normalize_project_name(name)?;
    if normalized != name {
        return Err(format!("project name `{name}` is invalid; use `{normalized}`"));
    }
    Ok(())
}

/// Logs each field the entry behind `desired` holds and this build ignores, as its definition is
/// written.
fn log_ignored_fields(desired: &BTreeMap<String, String>) {
    let Some(ignored) = desired.get(IGNORED_FIELDS_ANNOTATION) else { return };
    let entry = desired.get(SOURCE_ENTRY_PATH_ANNOTATION).map(String::as_str).unwrap_or("operational entry");
    for field in ignored.split(", ") {
        tracing::warn!(entry, field, "ignoring an operational entry field this build does not declare");
    }
}

/// Whether a materialised definition already carries the stamps an operational entry gives it. The
/// entry's path and ignored fields are read with the entry, for its refusals and its write's log, and
/// a bound host stamps the root it read; the stored record's change holds none of them, so they are
/// left out of the comparison and a refresh that changes nothing writes nothing.
fn stamped_alike(stored: &BTreeMap<String, String>, desired: &BTreeMap<String, String>) -> bool {
    const UNHELD: [&str; 3] = [SOURCE_ENTRY_PATH_ANNOTATION, IGNORED_FIELDS_ANNOTATION, MANIFEST_RECONCILER_ROOT_ANNOTATION];
    let kept = |(key, _): &(&String, &String)| !UNHELD.contains(&key.as_str());
    stored.iter().filter(kept).eq(desired.iter().filter(kept))
}

/// Whether a member Repository already carries the annotations a refresh gives it. The stored
/// record keeps the verification commands' provenance as typed fields, not the JSON text written,
/// so it reads back with its fields in another order: that annotation is compared as JSON.
fn repository_stamped_alike(stored: &BTreeMap<String, String>, desired: &BTreeMap<String, String>) -> bool {
    let kept = |annotations: &BTreeMap<String, String>| {
        annotations
            .iter()
            .map(|(key, value)| {
                let value = match key.as_str() {
                    VERIFICATION_PROVENANCE_ANNOTATION => {
                        serde_json::from_str(value).unwrap_or_else(|_| serde_json::Value::String(value.clone()))
                    }
                    _ => serde_json::Value::String(value.clone()),
                };
                (key.clone(), value)
            })
            .collect::<BTreeMap<_, _>>()
    };
    kept(stored) == kept(desired)
}

fn normalize_project_name(name: &str) -> Result<String, String> {
    let normalized = flotilla_resources::kebab_slug(name);
    if normalized.is_empty() {
        return Err("project name must contain an alphanumeric character".to_string());
    }
    Ok(normalized)
}

fn whole_repository_project_spec(repository_key: RepositoryKey, display_name: String) -> Result<ProjectSpec, String> {
    normalize_project_spec(ProjectSpec {
        charter: None,
        role_definitions: BTreeMap::new(),
        charter_prose: BTreeMap::new(),
        parent: None,
        platform_matrix: Vec::new(),
        display_name,
        default_workflow_ref: String::new(),
        role_needs: BTreeMap::new(),
        skills: BTreeMap::new(),
        supervision: None,
        issue_source_bindings: Vec::new(),
        repositories: vec![ProjectRepositorySpec {
            charter_store: None,
            repo: repository_key,
            alias: None,
            roles: Default::default(),
            subpath: None,
            subpaths: Vec::new(),
            default_branch: None,
        }],
        image: None,
    })
}

fn whole_repository_project_meta(name: impl Into<String>) -> InputMeta {
    InputMeta::builder()
        .name(name.into())
        .labels(BTreeMap::from([(MANAGED_BY_LABEL.to_string(), WHOLE_REPOSITORY_PROJECT_MANAGER.to_string())]))
        .build()
}

/// Marks an existing whole-repository Project as generator-materialized without
/// changing its user-owned definition.
///
/// Materialization is intentionally one-way: it fills a missing Project, but a
/// later refresh must not reinterpret any part of an existing spec as
/// generator-owned. Explicit Project operations are the only way to refresh a
/// materialized definition.
async fn reconcile_whole_repository_project_definition(
    projects: &dyn KindKeyed<Project>,
    namespace: &str,
    existing: ResourceObject<Project>,
) -> Result<ResourceObject<Project>, String> {
    if is_declaration_backed_project(&existing) {
        return Ok(existing);
    }
    let managed_by_generator =
        existing.metadata.labels.get(MANAGED_BY_LABEL).is_some_and(|value| value == WHOLE_REPOSITORY_PROJECT_MANAGER);
    if managed_by_generator {
        return Ok(existing);
    }

    let mut meta = InputMeta::from(&existing.metadata);
    meta.labels.insert(MANAGED_BY_LABEL.to_string(), WHOLE_REPOSITORY_PROJECT_MANAGER.to_string());
    let reconciled = projects
        .update(namespace, &meta, &existing.metadata.resource_version, existing.spec.clone())
        .await
        .map_err(|error| format!("reconcile generated whole-repository Project {}: {error}", existing.metadata.name))?;
    Ok(reconciled)
}

/// Whether a declaration owns `project`: its repository's `project.yaml`, or a manifest, which on
/// the engine is its one origin once a manifest takes it over.
pub fn is_declaration_backed_project(project: &ResourceObject<Project>) -> bool {
    project.metadata.annotations.contains_key(BOOTSTRAP_REPOSITORY_ANNOTATION)
        || declares(&project.metadata.labels, &project.metadata.annotations)
}

/// The directory of its bootstrap repository whose `project.yaml` declares the Project stamped
/// with `annotations`, relative to the repository's root: none for the root's (#4792), as for a
/// stamp written before declarations could sit in a directory.
fn declared_directory(annotations: &BTreeMap<String, String>) -> Result<Option<String>, String> {
    annotations.get(DECLARATION_FILE_ANNOTATION).map(|file| declaration_directory(file)).transpose().map(Option::flatten)
}

/// The directory an unbound ops member `repository` of `project` holds its charter in: the
/// declaration's, when the member is the declaration's own repository and the declaration sits in
/// a directory (#4792); none reads the whole repository, as before.
pub fn charter_directory(project: &ResourceObject<Project>, repository: &RepositoryKey) -> Result<Option<String>, String> {
    let annotations = &project.metadata.annotations;
    if annotations.get(BOOTSTRAP_REPOSITORY_ANNOTATION) != Some(&repository.0) {
        return Ok(None);
    }
    declared_directory(annotations)
}

fn is_whole_repository_project(spec: &ProjectSpec, repository_key: &RepositoryKey) -> bool {
    matches!(
        spec.repositories.as_slice(),
        [entry] if &entry.repo == repository_key && entry.all_subpaths().is_empty()
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProjectTargetSyntax {
    ExplicitPath,
    QualifiedSlug,
    Ambiguous,
}

fn project_target_syntax(target: &str) -> ProjectTargetSyntax {
    let path = Path::new(target);
    if path.is_absolute() || target.starts_with("./") || target.starts_with("../") {
        ProjectTargetSyntax::ExplicitPath
    } else if target.contains('/') {
        ProjectTargetSyntax::QualifiedSlug
    } else {
        ProjectTargetSyntax::Ambiguous
    }
}

/// Local execution paths come from Checkout facts, joined by Repository key.
pub struct RepositoryIndex<'a> {
    pub lifecycle_reads: &'a dyn flotilla_resources::lifecycle_reads::LifecycleReads,
    pub discovered: &'a DiscoveredCheckouts,
    pub namespace: &'a std::sync::RwLock<String>,
    pub host: &'a str,
}

enum CheckoutSelection {
    Unavailable,
    Ambiguous,
    Selected(LocalCheckoutInspection),
}

impl RepositoryIndex<'_> {
    // A sole local checkout is usable even if it is a worktree; with multiple
    // candidates, require a unique main checkout without re-inspecting identity.
    async fn select_checkout(&self, key: &RepositoryKey) -> Result<CheckoutSelection, String> {
        let namespace = self.namespace.read().expect("namespace lock poisoned").clone();
        let checkouts = crate::repository_addressing::local_checkouts_with_lifecycle_reads(
            self.discovered,
            &namespace,
            self.host,
            self.lifecycle_reads,
        )
        .await?;
        let mut candidates = checkouts.iter().filter(|checkout| checkout.spec.repo_ref() == key).collect::<Vec<_>>();
        if candidates.is_empty() {
            return Ok(CheckoutSelection::Unavailable);
        }
        if candidates.len() > 1 {
            candidates.retain(|checkout| matches!(&checkout.spec, flotilla_resources::CheckoutSpec::Observed(spec) if spec.is_main));
        }
        match candidates.as_slice() {
            [checkout] => Ok(CheckoutSelection::Selected(
                LocalCheckoutInspection::builder()
                    .path(checkout_path(checkout).map(PathBuf::from).ok_or_else(|| format!("repository {key} has no local path"))?)
                    .host_ref(self.host.to_string())
                    .git_ref(checkout.spec.branch().to_string())
                    .is_main(matches!(&checkout.spec, flotilla_resources::CheckoutSpec::Observed(spec) if spec.is_main))
                    .build(),
            )),
            _ => Ok(CheckoutSelection::Ambiguous),
        }
    }

    async fn paths_for(&self, key: &RepositoryKey) -> Result<Vec<PathBuf>, String> {
        let namespace = self.namespace.read().expect("namespace lock poisoned").clone();
        Ok(crate::repository_addressing::local_checkouts_with_lifecycle_reads(self.discovered, &namespace, self.host, self.lifecycle_reads)
            .await?
            .into_iter()
            .filter(|checkout| checkout.spec.repo_ref() == key)
            .filter_map(|checkout| checkout_path(&checkout).map(PathBuf::from))
            .collect())
    }
}

/// What `project register` did: the Project's name and member count, and the clone it followed
/// before this registration moved it to another (#4798).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRegistration {
    pub name: String,
    pub members: usize,
    pub moved_from: Option<PathBuf>,
}

/// Host repository/project integration, inspection, image checks and worker submission.
#[async_trait]
pub trait ProjectOperations: Send + Sync {
    fn remember_bootstrap_checkout(&self, inspection: &RepositoryInspection) -> Result<(), String>;
    /// The clones of their bootstrap repositories that Projects follow on this host (#4798).
    fn followed_bootstraps(&self) -> Result<Vec<FollowedBootstrap>, String>;
    /// Records the clone a Project follows on this host, replacing the one it followed.
    fn follow_bootstrap(&self, followed: FollowedBootstrap) -> Result<(), String>;
    /// This host's observation roots: where a Project registered before it recorded a followed
    /// clone finds one.
    fn observation_roots(&self) -> Result<Vec<PathBuf>, String>;
    async fn repository_inspector(&self) -> Result<Arc<dyn RepositoryInspector>, String>;
    async fn inspect_repository_path(&self, path: &Path, remote: Option<&str>) -> Result<RepositoryInspection, String>;
    /// The Repository a project member's `remote` names, on its Forge; nothing is written.
    async fn resolve_repository_remote(&self, remote: &str) -> Result<RepositorySpec, String>;
    /// `spec` on its Forge, with the Repositories split from it moved onto it at this home.
    async fn resolve_forge_identity_in(&self, namespace: &str, spec: RepositorySpec) -> Result<RepositorySpec, String>;
    /// `spec` on its Forge, as [`Self::resolve_forge_identity_in`] resolves it, writing nothing.
    async fn forge_identity_in(&self, namespace: &str, spec: RepositorySpec) -> Result<RepositorySpec, String>;
    async fn image_check(
        &self,
        request: &flotilla_protocol::image_check::ImageCheckRequest,
    ) -> Result<flotilla_protocol::image_check::ImageCheckReport, String>;
    /// Launches given-up image build `name` again here, its builder, returning the launch.
    async fn image_build_retry(&self, name: &str) -> Result<String, String>;
    fn spawn_convoy_start(&self, task: ConvoyStartTask) -> bool;
    /// Tells `project`'s home every standing role its git declares now, read here (#5633), and
    /// returns what that changed. The home applies the set whole, so a set that was not delivered
    /// is made good by the next one.
    async fn declare_standing_roles(
        &self,
        namespace: &str,
        project: &str,
        roles: Vec<DeclaredRole>,
    ) -> Result<RolesTaken, StandingRolesNotDeclared>;
    /// Whether `project`'s home took just these roles, and has answered as the same run since.
    fn standing_roles_taken(&self, namespace: &str, project: &str, roles: &[DeclaredRole]) -> bool;
    /// Has the other host that reads `project`'s git read it again and send its roles here: each
    /// host asked and what came of it; empty when none is known to read it.
    async fn read_roles_elsewhere(&self, namespace: &str, project: &str) -> Result<Vec<RolesReadAt>, String>;
    /// How a person knows `home`: its host's name, or the home itself when that is not known here.
    async fn home_named(&self, home: &str) -> String;
}

/// What a project's home made of the standing roles it was sent (#5633).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RolesTaken {
    /// What they changed, one line each.
    pub changes: Vec<String>,
    /// The roles whose open convoy lives at another home, which this one cannot change: a line for
    /// each convoy git now says otherwise of, with what to do.
    pub unapplied: Vec<String>,
}

/// What came of asking `host` to read a project's standing roles again: what they changed at the
/// project's home, or why they did not reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolesReadAt {
    pub host: String,
    pub read: Result<RolesTaken, String>,
}

/// Why a project's standing roles were not applied at its home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StandingRolesNotDeclared {
    /// The home refused them.
    Refused(String),
    /// The home was not reached, or runs a build that does not take them. They are sent again when
    /// it is linked again.
    NotSent(String),
}

impl std::fmt::Display for StandingRolesNotDeclared {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(reason) | Self::NotSent(reason) => formatter.write_str(reason),
        }
    }
}

/// What a read of a project's operational entries here made of the standing roles they declare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RolesOutcome {
    /// The project's home took them, and holds them as git declares them but for the ones these
    /// lines tell of.
    Taken {
        unapplied: Vec<String>,
    },
    /// Not every ops member is read on this host.
    ReadElsewhere(String),
    Unapplied(String),
}

/// What a refresh of a project did.
pub struct Refreshed {
    pub members: usize,
    pub converged: bool,
    pub changes: Vec<String>,
    pub operational_entries: Vec<String>,
    pub roles: RolesOutcome,
}

/// What materializing a declaration, or its operational entries, did.
pub struct Materialized {
    pub changes: Vec<String>,
    pub outcomes: Vec<String>,
    pub roles: RolesOutcome,
}

impl Materialized {
    /// Nothing, since a registered charter's manifest pass reads the project.
    fn by_registered_charter() -> Self {
        Self { changes: Vec::new(), outcomes: vec!["project managed by registered charter".into()], roles: by_manifest_pass() }
    }
}

fn by_manifest_pass() -> RolesOutcome {
    RolesOutcome::Unapplied("a refresh reads no standing roles of a project its manifests declare".into())
}

/// A declared member as registration plans it: the Repository the Project names, and the remote
/// that Repository must declare.
struct PlannedMember {
    key: RepositoryKey,
    declared_spec: RepositorySpec,
    live_remote: String,
}

pub struct ProjectService<'a> {
    pub image_layer_refresh: Arc<tokio::sync::Mutex<crate::project_image_layers::LayerRefreshState>>,
    pub kinds: &'a AdmissionKinds,
    /// The ops roots of this host's project charter bindings (#3824 layer 2c).
    pub manifest_roots: &'a dyn flotilla_resources::manifest_roots::ManifestRoots,
    pub discovered_checkouts: &'a DiscoveredCheckouts,
    pub clock: &'a Arc<dyn Clock>,
    pub namespace: &'a std::sync::RwLock<String>,
    /// This daemon's charter-authoring locks, shared with its manifest reconciliation.
    pub authoring: flotilla_charter::charter_store::AuthoringLocks,
    pub repository_index: RepositoryIndex<'a>,
    pub operations: &'a dyn ProjectOperations,
}

impl ProjectService<'_> {
    fn provisioning_namespace(&self) -> String {
        self.namespace.read().expect("provisioning namespace lock poisoned").clone()
    }

    /// The clone Project `name` follows on this host, if recorded (#4798).
    fn followed_bootstrap(&self, namespace: &str, name: &str) -> Result<Option<FollowedBootstrap>, String> {
        Ok(self.operations.followed_bootstraps()?.into_iter().find(|followed| followed.namespace == namespace && followed.name == name))
    }

    pub async fn project_register(&self, target: &str) -> Result<ProjectRegistration, String> {
        let namespace = self.provisioning_namespace();
        let path = if Path::new(target).exists() {
            PathBuf::from(target)
        } else {
            let matches = self
                .kinds
                .repositories
                .query(&namespace, &repository_catalog_query(target))
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .map(|source| source.object)
                .filter(|repository| repository_matches_target(repository, target))
                .collect::<Vec<_>>();
            let [repository] = matches.as_slice() else {
                return Err(match matches.len() {
                    0 => format!("`{target}` is neither a bootstrap repository path nor a repository catalog slug"),
                    _ => format!("bootstrap repository slug `{target}` is ambiguous"),
                });
            };
            let key = RepositoryKey(repository.metadata.name.clone());
            // The clone Projects of this repository already follow here, when they agree on one
            // that is still present (#4798): a slug never moves them to another clone.
            let followed = self
                .operations
                .followed_bootstraps()?
                .into_iter()
                .filter(|followed| followed.namespace == namespace && followed.repository == key.0 && followed.checkout.exists())
                .map(|followed| followed.checkout)
                .collect::<BTreeSet<_>>();
            if let [path] = Vec::from_iter(followed).as_slice() {
                path.clone()
            } else {
                let mut paths = self.repository_index.paths_for(&key).await?;
                paths.sort();
                match paths.as_slice() {
                    [] => return Err(format!("bootstrap repository `{target}` has no local checkout on this host")),
                    [path] => path.clone(),
                    _ => {
                        let inspector = self.operations.repository_inspector().await?;
                        let mut main_paths = Vec::new();
                        for path in paths {
                            if inspector.inspect_path(&path, None).await?.checkout.is_main {
                                main_paths.push(path);
                            }
                        }
                        match main_paths.as_slice() {
                            [path] => path.clone(),
                            _ => {
                                return Err(format!(
                                    "bootstrap repository `{target}` has multiple local checkouts; pass the intended checkout path explicitly"
                                ));
                            }
                        }
                    }
                }
            }
        };
        let inspection = self.operations.repository_inspector().await?.inspect_project_declaration(&path).await?;
        let declaration = parse_project_declaration(&inspection.yaml)?;
        // Registering is authoring: a field this build does not know is refused where it is
        // written. A refresh rereads what was registered, perhaps for a later build, and logs it.
        if !declaration.unknown_fields.is_empty() {
            let fields = declaration.unknown_fields.iter().map(|field| format!("unknown field `{field}`")).collect::<Vec<_>>();
            return Err(format!("invalid {DECLARATION_FILE}: {}", fields.join(", ")));
        }
        let name = declaration.name.clone();
        let followed_before = self.followed_bootstrap(&namespace, &name)?;
        self.materialize_project_declaration(declaration, inspection).await?;
        let project = own_definition(&*self.kinds.projects, &namespace, &name)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("project {name} is homed by another root; register it at its home"))?;
        // Registering from another clone is the operator's act of moving the Project to it, and
        // the reply says so (#4798).
        let followed_after = self.followed_bootstrap(&namespace, &name)?;
        let moved_from = followed_before
            .filter(|before| followed_after.as_ref().is_some_and(|after| after.checkout != before.checkout))
            .map(|before| before.checkout);
        Ok(ProjectRegistration { name, members: project.spec.repositories.len(), moved_from })
    }

    /// The clone of `bootstrap` that Project `name` follows on this host (#4798): the one recorded
    /// when it was registered, and no other, however many clones of the repository the host holds
    /// or how their paths sort. A Project registered before the host recorded one follows the one
    /// clone of its repository among the host's observation roots, preferring a unique main
    /// checkout; it is recorded once the refresh reads it.
    async fn followed_checkout(&self, namespace: &str, name: &str, bootstrap: &RepositoryKey) -> Result<PathBuf, String> {
        if let Some(followed) = self.followed_bootstrap(namespace, name)? {
            if !followed.checkout.exists() {
                return Err(format!(
                    "project {name} follows clone {} of bootstrap repository {bootstrap} on this host, which is missing; \
                     register the project again from the clone it should follow",
                    followed.checkout.display()
                ));
            }
            return Ok(followed.checkout);
        }
        // Shim `unrecorded-followed-bootstrap`: a Project registered before its host recorded the
        // clone it follows resolves to the one clone among the observation roots, and is recorded
        // once read; retires when every Project on each host has a record.
        let inspector = self.operations.repository_inspector().await?;
        let mut candidates = BTreeMap::new();
        for root in self.operations.observation_roots()? {
            if !root.exists() {
                continue;
            }
            let inspection = match inspector.inspect_path(&root, None).await {
                Ok(inspection) => inspection,
                Err(error) => {
                    debug!(root = %root.display(), %error, "skipping an observation root that cannot be inspected");
                    continue;
                }
            };
            if self.operations.forge_identity_in(namespace, inspection.spec.clone()).await?.key() == *bootstrap {
                candidates.insert(inspection.checkout.path, inspection.checkout.is_main);
            }
        }
        if candidates.len() > 1 && candidates.values().filter(|is_main| **is_main).count() == 1 {
            candidates.retain(|_, is_main| *is_main);
        }
        let mut candidates = candidates.into_keys();
        match (candidates.next(), candidates.next()) {
            (Some(path), None) => Ok(path),
            (None, _) => Err(format!(
                "project {name} has no local bootstrap checkout on this host; re-register it with `flotilla project register /path/to/bootstrap`"
            )),
            (Some(first), Some(second)) => {
                let clones = [first, second].into_iter().chain(candidates).map(|path| path.display().to_string()).collect::<Vec<_>>();
                Err(format!(
                    "project {name} has no recorded clone of bootstrap repository {bootstrap} on this host, which holds several: {}; \
                     register the project again from the clone it should follow",
                    clones.join(", ")
                ))
            }
        }
    }

    /// The commit `project` is declared at (#4293): the head of `declaring`'s default branch, as
    /// `checkout` last fetched it. Refused, naming the repository, while either is unknown.
    async fn declaring_head(
        &self,
        namespace: &str,
        project: &ResourceObject<Project>,
        declaring: &RepositoryKey,
        inspector: &dyn RepositoryInspector,
        checkout: &Path,
    ) -> Result<String, String> {
        let repository = self
            .kinds
            .repositories
            .get_read(namespace, &declaring.to_string())
            .await
            .map_err(|error| format!("declaring repository {declaring}: {error}"))?
            .object;
        let named = match repository.spec.live_remote() {
            Some(remote) => format!("project {}, declared by {remote}", project.metadata.name),
            None => format!("project {}", project.metadata.name),
        };
        let branch = crate::project_image_layers::declaring_branch(project, &repository)
            .ok_or_else(|| format!("{named}: {}", crate::project_image_layers::no_declaring_branch(&repository)))?;
        inspector
            .fetched_head(checkout, &branch)
            .await
            .map_err(|error| format!("{named}: the head of declaring repository {declaring}'s default branch is unknown: {error}"))
    }

    /// Refreshes project `name` at its home: its declaration and operational entries read again
    /// here, and those entries another host reads read again there, which sends their standing roles.
    pub async fn refresh_at_home(&self, name: &str) -> Result<Refreshed, String> {
        let mut refreshed = self.project_refresh(name).await?;
        let RolesOutcome::ReadElsewhere(unread) = &refreshed.roles else { return Ok(refreshed) };
        let asked = self.operations.read_roles_elsewhere(&self.provisioning_namespace(), name).await?;
        if asked.is_empty() {
            return Ok(refreshed);
        }
        refreshed.operational_entries.retain(|outcome| outcome != unread);
        let mut unapplied = Vec::new();
        let mut taken = None;
        for RolesReadAt { host, read } in asked {
            match read {
                Ok(read) => {
                    refreshed.converged |= !read.changes.is_empty();
                    refreshed.changes.extend(read.changes);
                    let applied = if read.unapplied.is_empty() { " and applied" } else { "" };
                    refreshed.operational_entries.push(format!("standing roles read again on {host}{applied}"));
                    taken = Some(read.unapplied);
                }
                Err(reason) => unapplied.push(format!("standing roles not sent by {host}, which reads them: {reason}")),
            }
        }
        refreshed.operational_entries.extend(unapplied.iter().cloned());
        refreshed.roles = match taken {
            Some(unapplied) => RolesOutcome::Taken { unapplied },
            None => RolesOutcome::Unapplied(unapplied.join("; ")),
        };
        Ok(refreshed)
    }

    /// Reads project `name`'s git again here, for its home, and sends the home the standing roles it
    /// declares: what they changed there, and which it could not apply.
    pub async fn read_standing_roles(&self, name: &str) -> Result<RolesTaken, String> {
        let namespace = self.provisioning_namespace();
        let project = self.kinds.projects.get(&namespace, name).await.map_err(|error| error.to_string())?;
        let read = if self.reads_charter_of(&project.spec) {
            self.materialize_project_operational_entries(name, None).await.map_err(|error| error.to_string())?
        } else {
            let Refreshed { changes, operational_entries: outcomes, roles, .. } = self.project_refresh(name).await?;
            Materialized { changes, outcomes, roles }
        };
        match read.roles {
            RolesOutcome::Taken { unapplied } => Ok(RolesTaken { changes: read.changes, unapplied }),
            RolesOutcome::ReadElsewhere(reason) | RolesOutcome::Unapplied(reason) => Err(reason),
        }
    }

    /// Whether an ops member of `project` is bound to this host's charter store.
    fn reads_charter_of(&self, project: &ProjectSpec) -> bool {
        let mut bindings = project.repositories.iter().filter_map(|member| member.charter_store.as_ref());
        bindings.any(|binding| binding.host == self.repository_index.host)
    }

    pub async fn project_refresh(&self, name: &str) -> Result<Refreshed, String> {
        validate_project_name(name)?;
        let namespace = self.provisioning_namespace();
        let project = self.kinds.projects.get(&namespace, name).await.map_err(|error| error.to_string())?;
        // A manifest that took the project over is its declaration: its root's reconciler applies
        // it, so there is nothing for its bootstrap repository to refresh.
        if declares(&project.metadata.labels, &project.metadata.annotations) {
            let managed = match (&project.spec.charter, project.metadata.annotations.get(MANIFEST_RECONCILER_ROOT_ANNOTATION)) {
                (Some(_), _) => "project managed by registered charter".to_owned(),
                (None, Some(root)) => format!("project managed by manifest root {root}"),
                (None, None) => "project managed by a manifest".to_owned(),
            };
            let mut refreshed = Refreshed {
                members: project.spec.repositories.len(),
                converged: false,
                changes: Vec::new(),
                operational_entries: vec![managed],
                roles: by_manifest_pass(),
            };
            // Ops members its manifest binds to a host are read there, by no pass over the manifest.
            if project.spec.charter.is_none() {
                if self.reads_charter_of(&project.spec) {
                    let read = self.materialize_project_operational_entries(name, None).await.map_err(|error| error.to_string())?;
                    refreshed.converged = !read.changes.is_empty();
                    refreshed.changes = read.changes;
                    refreshed.operational_entries.extend(read.outcomes);
                    refreshed.roles = read.roles;
                } else if project.spec.repositories.iter().any(|member| member.charter_store.is_some()) {
                    refreshed.roles = RolesOutcome::ReadElsewhere("its standing roles are read on another host".into());
                }
            }
            return Ok(refreshed);
        }
        let bootstrap_key = RepositoryKey(
            project
                .metadata
                .annotations
                .get(BOOTSTRAP_REPOSITORY_ANNOTATION)
                .ok_or_else(|| format!("project {name} was registered without a declaration"))?
                .clone(),
        );
        // Definitions includes merged replicas; using reads only this root's
        // primary record, so a merged Project alone does not establish homing.
        if own_definition(&*self.kinds.projects, &namespace, name).await.map_err(|error| error.to_string())?.is_none() {
            return Err(format!("project {name} is not homed here; it is refreshed at its home"));
        }
        let bootstrap_path = self.followed_checkout(&namespace, name, &bootstrap_key).await?;
        // The declaration in the directory it was registered from (#4792); a Project stamped
        // before then names none and reads the root's.
        let directory = declared_directory(&project.metadata.annotations)?;
        let inspector = self.operations.repository_inspector().await?;
        let commit = self.declaring_head(&namespace, &project, &bootstrap_key, &*inspector, &bootstrap_path).await?;
        let inspection = inspector.project_declaration_at(&bootstrap_path, directory.as_deref(), &commit).await?;
        // The clone's repository, as materialization will key it, is still the bootstrap's.
        let followed_key = self.operations.forge_identity_in(&namespace, inspection.repository.spec.clone()).await?.key();
        if followed_key != bootstrap_key {
            return Err(format!(
                "clone {} that project {name} follows no longer holds its bootstrap repository {bootstrap_key}; \
                 register the project again from the clone it should follow",
                bootstrap_path.display()
            ));
        }
        let declaration = parse_project_declaration(&inspection.yaml)?;
        if declaration.name != name {
            return Err(format!(
                "{} now declares project `{}` instead of `{name}`",
                inspection.repository.checkout.path.join(inspection.file()).display(),
                declaration.name
            ));
        }
        let Materialized { changes, outcomes, roles } = self.materialize_project_declaration(declaration, inspection).await?;
        let members = self.kinds.projects.get(&namespace, name).await.map_err(|error| error.to_string())?.spec.repositories.len();
        Ok(Refreshed { members, converged: !changes.is_empty(), changes, operational_entries: outcomes, roles })
    }

    pub async fn materialize_project_declaration(
        &self,
        declaration: ProjectDeclaration,
        mut inspection: ProjectDeclarationInspection,
    ) -> Result<Materialized, String> {
        validate_project_name(&declaration.name)?;
        for field in &declaration.unknown_fields {
            tracing::warn!(project = %declaration.name, field, "ignoring a {DECLARATION_FILE} field this build does not declare");
        }
        let namespace = self.provisioning_namespace();
        let authoring_lock = self.authoring.namespace(&namespace);
        let authoring_guard = authoring_lock.lock().await;
        let projects = &self.kinds.projects;
        let repositories = &self.kinds.repositories;
        // Registration is planned whole before its first write (#4809): every refusal below is
        // met while nothing has been written, and every write after the plan is this home's own.
        let existing_project = match projects.get(&namespace, &declaration.name).await {
            Ok(project) => Some(project),
            Err(ResourceError::NotFound { .. }) => None,
            Err(error) => return Err(error.to_string()),
        };
        if existing_project.as_ref().is_some_and(|project| project.spec.charter.is_some()) {
            debug!(project = %declaration.name, "leaving registered charter authoritative during legacy bootstrap refresh");
            return Ok(Materialized::by_registered_charter());
        }
        let locally_homed = own_definition(&**projects, &namespace, &declaration.name).await.map_err(|error| error.to_string())?.is_some();
        if existing_project.is_some() && !locally_homed {
            debug!(project = %declaration.name, "skipping project materialization away from its home");
            let roles = RolesOutcome::Unapplied("the project is not homed here".into());
            return Ok(Materialized { changes: Vec::new(), outcomes: Vec::new(), roles });
        }
        inspection.repository.spec = self.operations.forge_identity_in(&namespace, inspection.repository.spec).await?;
        let bootstrap_key = inspection.repository.key();
        // One declaration backs one Project (#4792): several Projects may share a repository, each
        // from its own directory, but never one file.
        let file = inspection.file();
        if existing_project.is_none() {
            // One that does not read may be backed by this file (#5339).
            unreadable::none(projects.unreadable().await.map_err(|error| error.to_string())?)?;
        }
        let holders = projects.definitions(&namespace).await.map_err(|error| error.to_string())?;
        for holder in holders.iter().filter(|holder| holder.metadata.name != declaration.name) {
            let annotations = &holder.metadata.annotations;
            if annotations.get(BOOTSTRAP_REPOSITORY_ANNOTATION) == Some(&bootstrap_key.to_string())
                && declared_directory(annotations).is_ok_and(|directory| directory == inspection.directory)
            {
                return Err(format!(
                    "{file} of repository {bootstrap_key} already backs project `{}`; it cannot also declare project `{}`",
                    holder.metadata.name, declaration.name
                ));
            }
        }
        if let Ok(existing) = repositories.get(&namespace, &bootstrap_key.to_string()).await {
            if existing.spec.identity() != inspection.repository.spec.identity() {
                return Err(format!("repository key {bootstrap_key} already refers to a different canonical identity"));
            }
        }
        let aliases = existing_project
            .as_ref()
            .into_iter()
            .flat_map(|project| &project.spec.repositories)
            .filter_map(|member| member.alias.as_ref().map(|alias| (alias.clone(), member.repo.clone())))
            .collect::<BTreeMap<_, _>>();
        let bootstrap_inspection = inspection.clone();
        let provenance = BTreeMap::from([
            (BOOTSTRAP_REPOSITORY_ANNOTATION.to_string(), bootstrap_key.to_string()),
            (BOOTSTRAP_COMMIT_ANNOTATION.to_string(), inspection.commit.clone()),
            (DECLARATION_FILE_ANNOTATION.to_string(), file),
        ]);
        let mut planned_members = Vec::with_capacity(declaration.members.len());
        let mut members = Vec::with_capacity(declaration.members.len());
        for member in declaration.members {
            let declared_spec = self.operations.resolve_repository_remote(&member.url).await?;
            let live_remote = declared_spec.live_remote().expect("remote RepositorySpec has a live remote").to_owned();
            let declared_key = declared_spec.key();
            // An alias keeps the Repository it names while that still declares the member's remote,
            // unless that Repository is a record split from the member's forge identity: the
            // Project then moves onto the forge identity here, at its home (#4809).
            let key = match aliases.get(&member.alias) {
                Some(existing_key) if *existing_key != declared_key => {
                    match repositories.get(&namespace, &existing_key.to_string()).await {
                        Ok(existing) if existing.spec.declares_remote(&live_remote) => {
                            if self.operations.forge_identity_in(&namespace, existing.spec.clone()).await?.key() == declared_key {
                                declared_key.clone()
                            } else {
                                existing_key.clone()
                            }
                        }
                        Ok(_) | Err(ResourceError::NotFound { .. }) => declared_key.clone(),
                        Err(error) => return Err(error.to_string()),
                    }
                }
                _ => declared_key.clone(),
            };
            let stored = match repositories.get(&namespace, &key.to_string()).await {
                Ok(stored) => Some(stored.spec),
                Err(ResourceError::NotFound { .. }) if key == declared_key => None,
                Err(error) => {
                    return Err(format!("project member alias `{}` refers to unavailable repository {key}: {error}", member.alias))
                }
            };
            if let Some(stored) = &stored {
                if key == declared_key && stored.identity() != declared_spec.identity() {
                    return Err(format!("repository key {key} already refers to a different canonical identity"));
                }
            }
            stored
                .clone()
                .unwrap_or_else(|| declared_spec.clone())
                .update_remotes(&live_remote)?
                .verify_key(&key)
                .map_err(|error| format!("project member alias `{}` resolved to invalid repository {key}: {error}", member.alias))?;
            // The declaration's own repository, as an ops member, holds its charter beside the
            // declaration (#4792): a binding naming no path of that repository reads the
            // declaration's directory. One unbound reads it from the checkout, by the same rule.
            let subpaths = member.declared_subpaths();
            let mut charter_store = member.charter_store;
            if let (Some(directory), true) = (&inspection.directory, key == bootstrap_key) {
                if let Some(flotilla_resources::CharterStoreBinding {
                    source: flotilla_resources::CharterSource::Repository { path, .. },
                    ..
                }) = &mut charter_store
                {
                    if path.trim().is_empty() {
                        *path = directory.as_str().into();
                    }
                }
            }
            planned_members.push(PlannedMember { key: key.clone(), declared_spec, live_remote });
            members.push(ProjectRepositorySpec {
                charter_store,
                repo: key,
                alias: Some(member.alias),
                // #4847: the member's subpaths; normalization writes one in `subpath`.
                subpath: None,
                subpaths,
                roles: member.roles,
                default_branch: None,
            });
        }
        let spec = normalize_project_spec(ProjectSpec {
            charter: None,
            role_definitions: declaration.role_definitions,
            charter_prose: declaration.charter_prose,
            parent: declaration.parent.clone(),
            display_name: declaration.name.clone(),
            default_workflow_ref: declaration.default_workflow.unwrap_or_default(),
            role_needs: declaration.role_needs,
            skills: declaration.skills,
            platform_matrix: declaration.platform_matrix,
            supervision: existing_project.as_ref().and_then(|project| project.spec.supervision.clone()),
            issue_source_bindings: declaration
                .issue_source_bindings
                .or_else(|| existing_project.as_ref().map(|project| project.spec.issue_source_bindings.clone()))
                .unwrap_or_default(),
            repositories: members,
            image: declaration.image,
        })?;
        let mut meta = existing_project
            .as_ref()
            .map_or_else(|| InputMeta::builder().name(declaration.name.clone()).build(), |project| InputMeta::from(&project.metadata));
        for (annotation, value) in provenance {
            meta.annotations.insert(annotation, value);
        }
        let mut converged =
            existing_project.as_ref().is_none_or(|project| project.spec != spec || project.metadata.annotations != meta.annotations);
        // The Project's own admission is the one refusal a write can still meet, so it is written
        // first: refused, nothing else is.
        projects.apply(&namespace, ApplyMeta::of(&meta), spec).await.map_err(|error| error.to_string())?;
        // Adoption is intentional before materialization, like repo add: an
        // explicitly registered bootstrap remains discoverable after a later
        // ops refusal so the operator can repair it and retry.
        self.operations.remember_bootstrap_checkout(&inspection.repository)?;
        // The Project follows this clone on this host from now on (#4798).
        self.operations.follow_bootstrap(FollowedBootstrap {
            namespace: namespace.clone(),
            name: declaration.name.clone(),
            repository: bootstrap_key.to_string(),
            checkout: inspection.repository.checkout.path.clone(),
        })?;
        // Each Repository split from a forge identity this Project names moves onto it at this
        // home; another home's definitions move at theirs.
        self.operations.resolve_forge_identity_in(&namespace, inspection.repository.spec.clone()).await?;
        for planned in &planned_members {
            self.operations.resolve_forge_identity_in(&namespace, planned.declared_spec.clone()).await?;
        }
        ensure_repository(&**repositories, &namespace, &bootstrap_key, &inspection.repository.spec)
            .await
            .map_err(|error| error.to_string())?;
        self.reconcile_project_checkouts(&namespace, &bootstrap_key, &inspection.repository.spec, inspection.repository.checkout.clone())
            .await?;
        for PlannedMember { key, declared_spec, live_remote } in planned_members {
            converged |= self.write_member_repository(&namespace, &key, &declared_spec, &live_remote).await?;
        }
        let mut changes = if converged { vec![format!("Project/{}", declaration.name)] } else { Vec::new() };
        drop(authoring_guard);
        let operational = match self.materialize_project_operational_entries(&declaration.name, Some(&bootstrap_inspection)).await {
            Ok(outcome) => outcome,
            Err(error) => {
                self.patch_project_operational_entries(&namespace, &declaration.name, false, error.entry_path.as_deref(), &error.message)
                    .await?;
                return Err(format!("operational entry refused: {error}"));
            }
        };
        changes.extend(operational.changes);
        Ok(Materialized { changes, ..operational })
    }

    /// Writes this home's record of member Repository `key` so it declares `live_remote`: its own
    /// record updated, or, when only another home holds one, a record of its own made from that.
    /// Whether an existing record of this home's changed.
    async fn write_member_repository(
        &self,
        namespace: &str,
        key: &RepositoryKey,
        declared_spec: &RepositorySpec,
        live_remote: &str,
    ) -> Result<bool, String> {
        let repositories = &self.kinds.repositories;
        let mut backoff = std::time::Duration::from_millis(10);
        let mut attempts = 0;
        // A member Repository carries no bootstrap stamp: the declaration's provenance is the
        // Project's, read there.
        loop {
            attempts += 1;
            let written = match own_definition(&**repositories, namespace, &key.to_string()).await.map_err(|error| error.to_string())? {
                Some(own) => {
                    let updated_spec = own.spec.clone().update_remotes(live_remote)?;
                    if updated_spec == own.spec {
                        return Ok(false);
                    }
                    // Status and spec share a version. Rebase this narrow declaration change onto
                    // the latest object without replaying registration.
                    repositories
                        .update(namespace, &InputMeta::from(&own.metadata), &own.metadata.resource_version, updated_spec)
                        .await
                        .map(|_| true)
                }
                None => {
                    let held = match repositories.get(namespace, &key.to_string()).await {
                        Ok(held) => held.spec,
                        Err(ResourceError::NotFound { .. }) => declared_spec.clone(),
                        Err(error) => return Err(error.to_string()),
                    };
                    let spec = held.update_remotes(live_remote)?;
                    repositories.create(namespace, &InputMeta::builder().name(key.to_string()).build(), spec).await.map(|_| false)
                }
            };
            match written {
                Ok(changed) => return Ok(changed),
                Err(error @ ResourceError::Conflict { .. }) => {
                    // Other charter writers share the namespace lock held here.
                    // Bound this episode even when the client has disconnected.
                    if attempts >= 5 {
                        return Err(format!(
                            "repository {key} remains busy after {attempts} update attempts; retry project register: {error}"
                        ));
                    }
                    tokio::time::sleep(backoff).await;
                    backoff *= 2;
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    pub async fn reconcile_bound_charters(&self) -> Result<(), String> {
        let namespace = self.provisioning_namespace();
        let projects = selected_definitions(
            &*self.kinds.projects,
            &namespace,
            flotilla_store::StoreQuery {
                any_of: Some(vec![
                    flotilla_store::StoreQuery {
                        field_prefixes: BTreeMap::from([("spec.charter".into(), "{".into())]),
                        ..Default::default()
                    },
                    flotilla_store::StoreQuery {
                        fields: BTreeMap::from([("spec.repositories.*.charter_store.host".into(), self.repository_index.host.to_string())]),
                        ..Default::default()
                    },
                ]),
                ..Default::default()
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        let desired = projects
            .iter()
            .filter(|project| project.spec.charter.is_none())
            .flat_map(|project| {
                project.spec.repositories.iter().filter_map(|member| {
                    member
                        .charter_store
                        .as_ref()
                        .filter(|binding| binding.host == self.repository_index.host)
                        .map(|binding| flotilla_charter::charter_store::ops_root_name(&project.metadata.name, member, &binding.host))
                })
            })
            .collect::<BTreeSet<_>>();
        for root in self.manifest_roots.roots(&namespace).await? {
            if root.local && root.name.starts_with("ops-") && root.spec.host == self.repository_index.host && !desired.contains(&root.name)
            {
                // Removing a source retires its health, not the records it authored.
                self.manifest_roots.retire(&namespace, &root.name).await?;
            }
        }
        for project in projects {
            if project.spec.charter.is_some() {
                self.patch_project_operational_entries(
                    &namespace,
                    &project.metadata.name,
                    true,
                    None,
                    "operational entries managed by registered charter",
                )
                .await?;
                continue;
            }
            if !self.reads_charter_of(&project.spec) {
                continue;
            }
            if let Err(error) = self.materialize_project_operational_entries(&project.metadata.name, None).await {
                self.patch_project_operational_entries(
                    &namespace,
                    &project.metadata.name,
                    false,
                    error.entry_path.as_deref(),
                    &error.message,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn materialize_project_operational_entries(
        &self,
        project_name: &str,
        bootstrap: Option<&ProjectDeclarationInspection>,
    ) -> Result<Materialized, OperationalEntryRefusal> {
        let mut entry_path = None;
        let read = self.reconcile_operational_stores(project_name, bootstrap, &mut entry_path).await;
        let mut read = read.map_err(|message| OperationalEntryRefusal { entry_path, message })?;
        // Sent once the authoring lock is released: the home's passes take it while they hold their
        // own.
        let roles = match read.standing {
            Ok(roles) => match self.operations.declare_standing_roles(&self.provisioning_namespace(), project_name, roles).await {
                Ok(taken) => {
                    read.changes.extend(taken.changes);
                    RolesOutcome::Taken { unapplied: taken.unapplied }
                }
                Err(StandingRolesNotDeclared::Refused(message)) => return Err(OperationalEntryRefusal { entry_path: None, message }),
                Err(StandingRolesNotDeclared::NotSent(reason)) => {
                    let outcome = format!("standing roles not sent to the project's home yet: {reason}");
                    read.outcomes.push(outcome.clone());
                    RolesOutcome::Unapplied(outcome)
                }
            },
            Err(unread) => unread,
        };
        Ok(Materialized { changes: read.changes, outcomes: read.outcomes, roles })
    }

    async fn reconcile_operational_stores(
        &self,
        project_name: &str,
        bootstrap: Option<&ProjectDeclarationInspection>,
        entry_path: &mut Option<String>,
    ) -> Result<OperationalEntries, String> {
        use flotilla_resources::{manifest_roots::RootDeclaration, CharterSource};
        let namespace = self.provisioning_namespace();
        let lock = self.authoring.namespace(&namespace);
        let _guard = lock.lock().await;
        let project = self.kinds.projects.get(&namespace, project_name).await.map_err(|error| error.to_string())?;
        if project.spec.charter.is_some() {
            // Registration delegates reconciliation to the fleet store. Do not
            // continue authoring or pruning through previous ops member bindings.
            return Ok(OperationalEntries::unread("operational entries managed by registered charter".into(), by_manifest_pass()));
        }
        let mut names = Vec::new();
        for member in &project.spec.repositories {
            let Some(binding) = &member.charter_store else {
                continue;
            };
            if binding.host != self.repository_index.host {
                continue;
            }
            let name = flotilla_charter::charter_store::ops_root_name(project_name, member, &binding.host);
            let (source, path) = match &binding.source {
                CharterSource::Repository { repo, path, .. } => (repo.clone(), path.clone()),
                CharterSource::LocalDirectory { directory } => ("local".into(), directory.clone()),
            };
            let declaration = RootDeclaration {
                host: binding.host.clone(),
                path: path.into(),
                source: source.into(),
                binding: Some(binding.source.clone()),
                ops: true,
            };
            self.manifest_roots.declare(&namespace, &name, declaration).await?;
            names.push(name);
        }
        let mut revisions = BTreeMap::new();
        let result = self.materialize_project_operational_entries_inner(project_name, bootstrap, entry_path, &mut revisions).await;
        for name in names {
            let error = result.as_ref().err().map(String::as_str);
            self.manifest_roots.record_source(&namespace, &name, revisions.remove(&name), error).await.map_err(
                |publication| match &result {
                    Err(source_error) => format!("{source_error}; publish ManifestRoot/{name} status: {publication}"),
                    Ok(_) => format!("publish ManifestRoot/{name} status: {publication}"),
                },
            )?;
        }
        result
    }

    async fn materialize_project_operational_entries_inner(
        &self,
        project_name: &str,
        bootstrap: Option<&ProjectDeclarationInspection>,
        refused_entry_path: &mut Option<String>,
        bound_revisions: &mut BTreeMap<String, String>,
    ) -> Result<OperationalEntries, String> {
        let namespace = self.provisioning_namespace();
        let project = self.kinds.projects.get(&namespace, project_name).await.map_err(|e| e.to_string())?;
        let aliases = project
            .spec
            .repositories
            .iter()
            .filter_map(|member| member.alias.as_ref().map(|alias| (alias.clone(), member.repo.clone())))
            .collect::<BTreeMap<_, _>>();
        let all_code = project
            .spec
            .repositories
            .iter()
            .filter(|member| member.roles.contains(&ProjectRepositoryRole::Code))
            .map(|member| member.repo.clone())
            .collect::<Vec<_>>();
        let inspector = self.operations.repository_inspector().await?;
        let mut sources = Vec::new();
        let mut unavailable_source = false;
        for member in project.spec.repositories.iter().filter(|member| member.roles.contains(&ProjectRepositoryRole::Ops)) {
            if let Some(binding) = &member.charter_store {
                if binding.host != self.repository_index.host {
                    unavailable_source = true;
                    continue;
                }
                let snapshot = flotilla_charter::charter_store::source_read(inspector.charter_snapshot(&binding.source)).await?;
                let spec = self
                    .kinds
                    .repositories
                    .get_read(&namespace, &member.repo.to_string())
                    .await
                    .map_err(|error| error.to_string())?
                    .object
                    .spec;
                let source_root = flotilla_charter::charter_store::ops_root_name(project_name, member, &binding.host);
                bound_revisions.insert(source_root.clone(), snapshot.revision.clone());
                let files = snapshot
                    .files
                    .into_iter()
                    .map(|(path, contents)| flotilla_charter::ops_entry::OperationalEntryFile { path, contents })
                    .collect();
                sources.push(OperationalEntriesInspection {
                    source_root: Some(source_root),
                    repository: RepositoryInspection {
                        spec,
                        checkout: LocalCheckoutInspection::builder()
                            .path(PathBuf::from("/"))
                            .host_ref(binding.host.clone())
                            .git_ref(snapshot.revision.clone())
                            .is_main(true)
                            .build(),
                        transport_url: None,
                        replaces_prior_repository: false,
                    },
                    commit: snapshot.revision,
                    files,
                });
                continue;
            }
            // Shim `incidental-checkout-loading`: an ops member without an explicit charter binding
            // loads from a local checkout. Retires when every Project's ops members are bound.
            let repository = if let Some(bootstrap) = bootstrap.filter(|bootstrap| member.repo == bootstrap.repository.key()) {
                bootstrap.repository.clone()
            } else {
                let checkout = match self.repository_index.select_checkout(&member.repo).await? {
                    CheckoutSelection::Selected(checkout) => checkout,
                    CheckoutSelection::Unavailable => {
                        unavailable_source = true;
                        continue;
                    }
                    CheckoutSelection::Ambiguous => {
                        return Err(format!(
                            "ops member {} has multiple local checkouts; its main checkout cannot be selected unambiguously",
                            member.alias.as_deref().unwrap_or(&member.repo.0)
                        ))
                    }
                };
                let spec = self.kinds.repositories.get(&namespace, &member.repo.to_string()).await.map_err(|error| error.to_string())?.spec;
                RepositoryInspection { spec, checkout, transport_url: None, replaces_prior_repository: false }
            };
            // The declaring repository's entries are read at its declaration's commit: the one just
            // read, or, between refreshes, the one the Project records (#4293). A later fetch
            // changes nothing until a refresh.
            let checkout = &repository.checkout.path;
            let annotations = &project.metadata.annotations;
            let declared_at = match bootstrap {
                Some(bootstrap) if member.repo == bootstrap.repository.key() => Some(bootstrap.commit.clone()),
                None if annotations.get(BOOTSTRAP_REPOSITORY_ANNOTATION) == Some(&member.repo.0) => {
                    let commit = annotations
                        .get(BOOTSTRAP_COMMIT_ANNOTATION)
                        .ok_or_else(|| format!("project {project_name} does not record the commit it was declared at; refresh it"))?;
                    Some(commit.clone())
                }
                _ => None,
            };
            let (commit, mut files) = flotilla_charter::charter_store::source_read(async {
                match declared_at {
                    Some(commit) => {
                        let files = inspector.operational_entry_files_of(checkout, &commit).await?;
                        Ok((commit, files))
                    }
                    None => inspector.operational_entry_files_at(checkout).await,
                }
            })
            .await?;
            if let Some(directory) = charter_directory(&project, &member.repo)? {
                files.retain(|file| in_declaration_directory(Some(&directory), &file.path));
            }
            let source = OperationalEntriesInspection { source_root: None, repository, commit, files };
            sources.push(source);
        }
        // Registration remains possible from a bootstrap repository that does
        // not host every ops member. Never infer an empty desired set from an
        // unavailable source: that could erase definitions materialized by a
        // previous refresh on a host that had the checkout.
        if unavailable_source {
            let message = "operational entries refused: an ops member has no local checkout on this host".to_string();
            self.patch_project_operational_entries(&namespace, project_name, false, None, &message).await?;
            if !bound_revisions.is_empty() {
                return Err(message);
            }
            return Ok(OperationalEntries::unread(message.clone(), RolesOutcome::ReadElsewhere(message)));
        }

        let mut workflows = BTreeMap::new();
        let mut standing = BTreeMap::new();
        let mut commands = BTreeMap::<RepositoryKey, BTreeMap<String, String>>::new();
        let mut command_provenance = BTreeMap::<RepositoryKey, Vec<serde_json::Value>>::new();
        let mut outcomes = Vec::new();
        for source in sources {
            Self::collect_operational_entries(
                project_name,
                &aliases,
                &all_code,
                source,
                &mut workflows,
                &mut standing,
                &mut commands,
                &mut command_provenance,
                &mut outcomes,
                refused_entry_path,
            )?;
        }

        let templates = &self.kinds.workflow_templates;
        let mut changes = Vec::new();
        for (name, (meta, spec)) in &workflows {
            *refused_entry_path = meta.annotations.get(SOURCE_ENTRY_PATH_ANNOTATION).cloned();
            let stored_name = flotilla_charter::ops_entry::materialized_workflow_name(project_name, name);
            let mut stored_meta = meta.clone();
            stored_meta.name.clone_from(&stored_name);
            let current = match templates.get(&namespace, &stored_name).await {
                Ok(current) => Some(current),
                Err(ResourceError::NotFound { .. }) => None,
                Err(error) => return Err(error.to_string()),
            };
            if let Some(current) = &current {
                match current.metadata.annotations.get(MATERIALIZED_PROJECT_ANNOTATION) {
                    Some(owner) if owner == project_name => {}
                    Some(owner) => return Err(format!("WorkflowTemplate `{name}` is materialized by project `{owner}`")),
                    None => return Err(format!("WorkflowTemplate `{name}` already exists and is not materialized by a project")),
                }
            }
            if current
                .as_ref()
                .is_none_or(|current| current.spec != *spec || !stamped_alike(&current.metadata.annotations, &meta.annotations))
            {
                if let Err(error) = templates.apply(&namespace, ApplyMeta::of(&stored_meta), spec.clone()).await {
                    return Err(self.template_not_written(&namespace, project_name, &stored_name, error).await);
                }
                log_ignored_fields(&meta.annotations);
                changes.push(format!("WorkflowTemplate/{name}"));
            }
        }
        *refused_entry_path = None;
        let desired_workflow_names = workflows
            .keys()
            .map(|name| flotilla_charter::ops_entry::materialized_workflow_name(project_name, name))
            .collect::<BTreeSet<_>>();
        let project_workflow_prefix = format!("{project_name}--");
        for stale in selected_definitions(
            &**templates,
            &namespace,
            flotilla_store::StoreQuery {
                fields: BTreeMap::from([("metadata.annotations.\"flotilla.work/materialized-project\"".into(), project_name.into())]),
                ..Default::default()
            },
        )
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|template| {
            template.metadata.annotations.get(MATERIALIZED_PROJECT_ANNOTATION).map(String::as_str) == Some(project_name)
                && !desired_workflow_names.contains(&template.metadata.name)
        }) {
            if let Err(error) = templates.delete(&namespace, &stale.metadata.name).await {
                return Err(self.template_not_written(&namespace, project_name, &stale.metadata.name, error).await);
            }
            let logical_name = stale.metadata.name.strip_prefix(&project_workflow_prefix).unwrap_or(&stale.metadata.name);
            changes.push(format!("deleted WorkflowTemplate/{logical_name}"));
        }

        for (path, declared) in standing.values() {
            let (name, configuration) = (&declared.role, &declared.configuration);
            // Its role's parent chain gives a workflow the entry leaves out, resolved as it starts.
            if configuration.workflow_ref.is_empty() {
                continue;
            }
            *refused_entry_path = Some(path.clone());
            let stored_workflow_ref = flotilla_charter::ops_entry::materialized_workflow_name(project_name, &configuration.workflow_ref);
            let workflow = match templates.get(&namespace, &stored_workflow_ref).await {
                Ok(workflow) => Ok(workflow),
                Err(ResourceError::NotFound { .. }) => templates.get(&namespace, &configuration.workflow_ref).await,
                Err(error) => Err(error),
            }
            .map_err(|error| {
                format!("{path} standing role `{name}` references workflow template {}: {error}", configuration.workflow_ref)
            })?;
            if workflow.metadata.annotations.get(MATERIALIZED_PROJECT_ANNOTATION).is_some_and(|owner| owner != project_name) {
                return Err(format!(
                    "{path} standing role `{name}` references workflow template {} materialized by project {}",
                    configuration.workflow_ref, workflow.metadata.annotations[MATERIALIZED_PROJECT_ANNOTATION]
                ));
            }
            if workflow.spec.exit.is_some() {
                return Err(format!(
                    "{path} standing role `{name}` references workflow template {} with an exit declaration",
                    configuration.workflow_ref
                ));
            }
        }
        *refused_entry_path = None;

        let repositories = &self.kinds.repositories;
        let current_code_members = project
            .spec
            .repositories
            .iter()
            .filter(|member| member.roles.contains(&ProjectRepositoryRole::Code))
            .map(|member| member.repo.clone())
            .collect::<BTreeSet<_>>();
        for member in project.spec.repositories.iter().filter(|member| member.roles.contains(&ProjectRepositoryRole::Code)) {
            let current = match repositories.get(&namespace, &member.repo.to_string()).await {
                Ok(current) => current,
                Err(ResourceError::NotFound { .. }) => {
                    let remote =
                        repositories.get_read(&namespace, &member.repo.to_string()).await.map_err(|error| error.to_string())?.object;
                    // Repository is a convergent fact, not a Definition. The
                    // source home authors its local record before adding ops data.
                    repositories
                        .create(&namespace, &InputMeta::from(&remote.metadata), remote.spec)
                        .await
                        .map_err(|error| error.to_string())?
                }
                Err(error) => return Err(error.to_string()),
            };
            let desired_commands = commands.remove(&member.repo).unwrap_or_default();
            let owner = current.metadata.annotations.get(VERIFICATION_PROJECT_ANNOTATION).map(String::as_str);
            match owner {
                Some(owner) if owner == project_name => {}
                Some(owner) if !desired_commands.is_empty() => {
                    return Err(format!("Repository {} verification commands are materialized by project `{owner}`", member.repo));
                }
                None if !desired_commands.is_empty() && !current.spec.verification_commands().is_empty() => {
                    return Err(format!(
                        "Repository {} already has verification commands that are not materialized by a project",
                        member.repo
                    ));
                }
                None if !desired_commands.is_empty() => {}
                _ => continue,
            }
            let desired_spec = current.spec.clone().with_verification_commands(desired_commands);
            let mut meta = InputMeta::from(&current.metadata);
            match command_provenance.remove(&member.repo) {
                Some(provenance) => {
                    meta.annotations.insert(VERIFICATION_PROJECT_ANNOTATION.to_string(), project_name.to_string());
                    meta.annotations.insert(
                        VERIFICATION_PROVENANCE_ANNOTATION.to_string(),
                        serde_json::to_string(&provenance).expect("JSON provenance values serialize"),
                    );
                }
                None => {
                    meta.annotations.remove(VERIFICATION_PROJECT_ANNOTATION);
                    meta.annotations.remove(VERIFICATION_PROVENANCE_ANNOTATION);
                }
            }
            if current.spec != desired_spec || !repository_stamped_alike(&current.metadata.annotations, &meta.annotations) {
                repositories
                    .update(&namespace, &meta, &current.metadata.resource_version, desired_spec)
                    .await
                    .map_err(|error| error.to_string())?;
                changes.push(format!("Repository/{} verification commands", member.repo));
            }
        }
        for stale in repositories
            .query(
                &namespace,
                &flotilla_store::StoreQuery {
                    fields: BTreeMap::from([(
                        "metadata.annotations.\"flotilla.work/verification-command-project\"".into(),
                        project_name.into(),
                    )]),
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|source| source.object)
            .filter(|repository| {
                repository.metadata.annotations.get(VERIFICATION_PROJECT_ANNOTATION).map(String::as_str) == Some(project_name)
                    && !current_code_members.contains(&RepositoryKey(repository.metadata.name.clone()))
            })
        {
            let mut meta = InputMeta::from(&stale.metadata);
            meta.annotations.remove(VERIFICATION_PROJECT_ANNOTATION);
            meta.annotations.remove(VERIFICATION_PROVENANCE_ANNOTATION);
            let spec = stale.spec.clone().with_verification_commands(BTreeMap::new());
            repositories.update(&namespace, &meta, &stale.metadata.resource_version, spec).await.map_err(|error| error.to_string())?;
            changes.push(format!("Repository/{} verification commands", stale.metadata.name));
        }
        changes.sort();
        self.patch_project_operational_entries(&namespace, project_name, true, None, &outcomes.join("; ")).await?;
        let standing = standing.into_values().map(|(_, declared)| declared).collect();
        Ok(OperationalEntries { changes, outcomes, standing: Ok(standing) })
    }

    /// Why `project`'s workflow template `name` was not written or removed here, for `error`: one
    /// that only the host which read the project's git before holds is that host's, and what to do.
    async fn template_not_written(&self, namespace: &str, project: &str, name: &str, error: ResourceError) -> String {
        let held = self.kinds.workflow_templates.get_read(namespace, name).await;
        let (ResourceError::Conflict { .. }, Ok(ReadResourceObject { provenance: ResourceProvenance::Replica { origin_root, .. }, .. })) =
            (&error, held)
        else {
            return error.to_string();
        };
        let host = self.operations.home_named(origin_root.as_str()).await;
        format!(
            "WorkflowTemplate {name} is written only on {host}, which read project {project}'s entries before this host: run \
             `flotilla manifest delete WorkflowTemplate {name}`, then `flotilla project refresh {project}`"
        )
    }

    async fn patch_project_operational_entries(
        &self,
        namespace: &str,
        project_name: &str,
        ready: bool,
        entry_path: Option<&str>,
        message: &str,
    ) -> Result<(), String> {
        let project = match own_definition(&*self.kinds.projects, namespace, project_name).await {
            Ok(Some(project)) => project,
            // A bound ops store may live away from the Project's author. Its
            // own ManifestRoot carries health; never write another home's status.
            Ok(None) => return Ok(()),
            Err(error) => return Err(error.to_string()),
        };
        let now = self.clock.now();
        let condition = (!ready).then(|| DeclarationRefusedCondition {
            // Source-level refusals have no entry; never manufacture a path from prose.
            entry_path: entry_path.unwrap_or_default().to_string(),
            message: message.to_string(),
            since: project.status.as_ref().and_then(|status| status.declaration_refused.as_ref()).map_or(now, |old| old.since),
            observed_at: now,
        });
        let mut errors = Vec::new();
        for patch in [
            ProjectStatusPatch::ReplaceOperationalEntries { ready, message: message.to_string() },
            ProjectStatusPatch::DeclarationRefused { condition },
        ] {
            if let Err(error) = apply_resource_status_patch(&*self.kinds.projects, namespace, project_name, &patch).await {
                errors.push(error.to_string());
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_operational_entries(
        project_name: &str,
        aliases: &BTreeMap<String, RepositoryKey>,
        all_code: &[RepositoryKey],
        source: OperationalEntriesInspection,
        workflows: &mut BTreeMap<String, (InputMeta, WorkflowTemplateSpec)>,
        standing: &mut BTreeMap<String, (String, DeclaredRole)>,
        commands: &mut BTreeMap<RepositoryKey, BTreeMap<String, String>>,
        command_provenance: &mut BTreeMap<RepositoryKey, Vec<serde_json::Value>>,
        outcomes: &mut Vec<String>,
        refused_entry_path: &mut Option<String>,
    ) -> Result<(), String> {
        let source_repository = source.repository.key();
        for file in source.files {
            *refused_entry_path = Some(file.path.clone());
            let Some(entry) = parse_operational_entry(&file.contents).map_err(|error| format!("{}: {error}", file.path))? else {
                *refused_entry_path = None;
                continue;
            };
            let requires_code_role = matches!(&entry.definition, OperationalEntryDefinition::VerificationCommand { .. });
            let targets = match entry.repos {
                Some(repo_aliases) => repo_aliases
                    .into_iter()
                    .map(|alias| {
                        let target = aliases
                            .get(&alias)
                            .cloned()
                            .ok_or_else(|| format!("{} names unknown repository alias `{alias}`", file.path))?;
                        if requires_code_role && !all_code.contains(&target) {
                            return Err(format!(
                                "{} operational entry `{}` targets repository alias `{alias}` without the code role",
                                file.path, entry.name
                            ));
                        }
                        Ok(target)
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                None => all_code.to_vec(),
            };
            // #4847: aliases bound at subpaths of one repository name it once.
            let targets = flotilla_resources::distinct_repositories(targets);
            if targets.is_empty() {
                return Err(format!("{} has no code-role repositories to target", file.path));
            }
            let mut provenance = serde_json::json!({
                "sourceRepository": source_repository,
                "sourceCommit": source.commit,
                "entryPath": file.path,
            });
            if let Some(root) = &source.source_root {
                provenance["manifestRoot"] = serde_json::json!(root);
            }
            let ignored =
                (!entry.unknown_fields.is_empty()).then(|| (IGNORED_FIELDS_ANNOTATION.to_string(), entry.unknown_fields.join(", ")));
            match entry.definition {
                OperationalEntryDefinition::WorkflowTemplate(mut spec) => {
                    outcomes.push(format!("{}: WorkflowTemplate/{} accepted", file.path, entry.name));
                    spec.repository_refs = Some(targets.clone());
                    for vessel in &mut spec.vessels {
                        vessel.repository_refs = Some(targets.clone());
                    }
                    flotilla_resources::validate(&spec).map_err(|errors| {
                        let errors = errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ");
                        format!("{} contains invalid workflow template `{}`: {errors}", file.path, entry.name)
                    })?;
                    let meta = InputMeta::builder()
                        .name(entry.name.clone())
                        .annotations(
                            BTreeMap::from([
                                (MATERIALIZED_PROJECT_ANNOTATION.to_string(), project_name.to_string()),
                                (SOURCE_REPOSITORY_ANNOTATION.to_string(), source_repository.to_string()),
                                (SOURCE_COMMIT_ANNOTATION.to_string(), source.commit.clone()),
                                (SOURCE_ENTRY_PATH_ANNOTATION.to_string(), file.path.clone()),
                            ])
                            .into_iter()
                            .chain(source.source_root.as_ref().map(|root| ("flotilla.work/manifest-reconciler-root".into(), root.clone())))
                            .chain(ignored.clone())
                            .collect(),
                        )
                        .build();
                    if workflows.insert(entry.name.clone(), (meta, *spec)).is_some() {
                        return Err(format!("duplicate materialized WorkflowTemplate `{}`", entry.name));
                    }
                }
                OperationalEntryDefinition::VerificationCommand { command } => {
                    outcomes.push(format!("{}: verification command `{}` accepted", file.path, entry.name));
                    // A Repository's stored provenance has no room for them, so they are logged as read.
                    for field in &entry.unknown_fields {
                        tracing::warn!(entry = file.path, field, "ignoring an operational entry field this build does not declare");
                    }
                    for target in targets {
                        if commands.entry(target.clone()).or_default().insert(entry.name.clone(), command.clone()).is_some() {
                            return Err(format!("duplicate verification command `{}` for repository {target}", entry.name));
                        }
                        command_provenance.entry(target).or_default().push(provenance.clone());
                    }
                }
                OperationalEntryDefinition::Ensure(ensure) => {
                    let role = entry.name;
                    outcomes.push(format!("{}: standing role `{role}` accepted", file.path));
                    for field in &entry.unknown_fields {
                        tracing::warn!(entry = file.path, field, "ignoring an operational entry field this build does not declare");
                    }
                    let configuration = StandingConfiguration {
                        workflow_ref: ensure.workflow,
                        placement_policy: ensure.placement,
                        escalation_reason: ensure.escalation_reason,
                        repositories: targets,
                        agent_overrides: ensure.agent_overrides,
                    };
                    let declared = DeclaredRole { role: role.clone(), title: ensure.presents_as, configuration };
                    if standing.insert(role.clone(), (file.path.clone(), declared)).is_some() {
                        return Err(format!("duplicate standing convoy role `{role}` in project `{project_name}`"));
                    }
                }
            }
        }
        *refused_entry_path = None;
        Ok(())
    }

    pub async fn project_add(
        &self,
        target: &str,
        explicit_name: Option<&str>,
        explicit_display_name: Option<&str>,
        remote: Option<&str>,
    ) -> Result<String, String> {
        let namespace = self.provisioning_namespace();
        let repositories = &self.kinds.repositories;
        let target_path = Path::new(target);
        let target_syntax = project_target_syntax(target);
        let path_is_explicit = target_syntax == ProjectTargetSyntax::ExplicitPath;
        let qualified_slug = target_syntax == ProjectTargetSyntax::QualifiedSlug;
        let path_candidate = if !qualified_slug && target_path.exists() {
            Some(self.operations.inspect_repository_path(target_path, remote).await?)
        } else if path_is_explicit {
            return Err(format!("repository path {} does not exist", target_path.display()));
        } else {
            None
        };

        let catalog_matches = if path_is_explicit {
            Vec::new()
        } else {
            repositories
                .query(
                    &namespace,
                    &flotilla_store::StoreQuery {
                        any_of: Some(vec![
                            flotilla_store::StoreQuery {
                                fields: BTreeMap::from([("metadata.name".into(), target.into())]),
                                ..Default::default()
                            },
                            flotilla_store::StoreQuery {
                                fields: BTreeMap::from([("spec.catalog_targets.*".into(), target.into())]),
                                ..Default::default()
                            },
                        ]),
                        ..Default::default()
                    },
                )
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .map(|source| source.object)
                .filter(|repository| repository_matches_target(repository, target))
                .collect::<Vec<_>>()
        };
        let mut catalog_by_key = BTreeMap::new();
        for repository in catalog_matches {
            let key = RepositoryKey(repository.metadata.name.clone());
            repository.spec.verify_key(&key)?;
            catalog_by_key.insert(key, repository.spec);
        }
        if catalog_by_key.len() > 1 {
            return Err(format!(
                "repository slug `{target}` is ambiguous: {}",
                catalog_by_key.keys().map(ToString::to_string).collect::<Vec<_>>().join(", ")
            ));
        }
        let catalog_candidate = catalog_by_key.into_iter().next();
        if remote.is_some() && path_candidate.is_none() && catalog_candidate.is_some() {
            return Err("--remote can only select identity while inspecting a local repository path".to_string());
        }

        let (key, repository_spec, checkout) = match (path_candidate, catalog_candidate) {
            (Some(inspection), Some((catalog_key, _))) if inspection.key() != catalog_key => {
                return Err(format!(
                    "`{target}` resolves to different path and catalog repositories: {} and {catalog_key}",
                    inspection.key()
                ));
            }
            (Some(inspection), _) => (inspection.key(), inspection.spec, Some(inspection.checkout)),
            (None, Some((key, spec))) => (key, spec, None),
            (None, None) => return Err(format!("`{target}` is neither a repository path nor a repository catalog slug")),
        };

        ensure_repository_and_default_project_workflow(&**repositories, &namespace, &key, &repository_spec).await?;
        if let Some(checkout) = checkout {
            self.reconcile_project_checkouts(&namespace, &key, &repository_spec, checkout).await?;
        }

        let default_name = normalize_project_name(&repository_spec.leaf_slug())?;
        let project_name = explicit_name.map(str::to_string).unwrap_or(default_name.clone());
        validate_project_name(&project_name)?;
        let projects = &self.kinds.projects;
        match projects.get(&namespace, &project_name).await {
            Ok(existing) => {
                if is_declaration_backed_project(&existing) {
                    return Err(format!("project {project_name} is managed by a declaration; use project refresh to update it"));
                }
                if !is_whole_repository_project(&existing.spec, &key) {
                    return Err(format!("project {project_name} already exists with a different repository definition"));
                }
                if explicit_display_name.is_some_and(|display_name| display_name != existing.spec.display_name) {
                    return Err(format!(
                        "project {project_name} already exists with display name `{}`; use project apply to change it",
                        existing.spec.display_name
                    ));
                }
                reconcile_whole_repository_project_definition(&**projects, &namespace, existing).await?;
                return Ok(project_name);
            }
            Err(ResourceError::NotFound { .. }) => {}
            Err(error) => return Err(error.to_string()),
        }

        let spec = whole_repository_project_spec(key, explicit_display_name.map(str::to_string).unwrap_or(default_name))?;
        projects
            .apply(&namespace, ApplyMeta::of(&whole_repository_project_meta(project_name.clone())), spec)
            .await
            .map_err(|error| error.to_string())?;
        Ok(project_name)
    }

    pub async fn reconcile_project_checkouts(
        &self,
        namespace: &str,
        repository_key: &RepositoryKey,
        repository_spec: &RepositorySpec,
        checkout: crate::repository_inspection::LocalCheckoutInspection,
    ) -> Result<(), String> {
        let inspection =
            RepositoryInspection { spec: repository_spec.clone(), checkout, transport_url: None, replaces_prior_repository: false };
        let inspector = self.operations.repository_inspector().await?;
        let mut providers = ProviderData::default();
        // Each main Checkout is an independent observation producer. Gather
        // their inventories before reconciling the Repository/host scope so
        // refreshing one clone cannot erase a sibling clone's identity facts.
        let mut inspections = vec![inspection.clone()];
        for known in crate::repository_addressing::local_checkouts_with_lifecycle_reads(
            self.discovered_checkouts,
            namespace,
            &inspection.checkout.host_ref,
            self.repository_index.lifecycle_reads,
        )
        .await?
        {
            if let flotilla_resources::CheckoutSpec::Observed(known) = known.spec {
                if known.repo_ref == *repository_key && known.is_main && Path::new(&known.path) != inspection.checkout.path {
                    inspections.push(RepositoryInspection {
                        spec: repository_spec.clone(),
                        checkout: crate::repository_inspection::LocalCheckoutInspection {
                            path: PathBuf::from(known.path),
                            host_ref: known.host_ref,
                            git_ref: known.r#ref,
                            is_main: true,
                        },
                        transport_url: None,
                        replaces_prior_repository: false,
                    });
                }
            }
        }
        for inspection in inspections {
            for checkout in inspector.inspect_checkouts(&inspection).await? {
                providers.checkouts.insert(
                    QualifiedPath::host(HostId::new(checkout.host_ref), checkout.path),
                    flotilla_protocol::Checkout {
                        branch: checkout.git_ref,
                        is_main: checkout.is_main,
                        trunk_ahead_behind: None,
                        remote_ahead_behind: None,
                        working_tree: None,
                        last_commit: None,
                        host_name: None,
                        environment_id: None,
                    },
                );
            }
        }
        flotilla_observation::observed_resources::reconcile_checkouts(
            self.discovered_checkouts,
            repository_key,
            &repository_spec.catalog_slug(),
            &providers,
            &inspection.checkout.host_ref,
        );
        Ok(())
    }
}

/// Read a complete participating definition catalog in one store operation,
/// merging authors and tombstones before the request performs in-memory joins.
fn repository_catalog_query(target: &str) -> flotilla_store::StoreQuery {
    flotilla_store::StoreQuery {
        any_of: Some(vec![
            flotilla_store::StoreQuery { fields: BTreeMap::from([("metadata.name".into(), target.into())]), ..Default::default() },
            flotilla_store::StoreQuery { fields: BTreeMap::from([("spec.catalog_targets.*".into(), target.into())]), ..Default::default() },
        ]),
        ..Default::default()
    }
}

pub async fn repository_transport_url(
    forges: &dyn KindKeyed<Forge>,
    namespace: &str,
    repository: &RepositorySpec,
) -> Result<String, String> {
    match repository.identity() {
        RepositoryIdentity::Forge { forge_ref, owner, repo_name } => {
            let forge = forges.get_read(namespace, forge_ref).await.map_err(|error| format!("Forge {forge_ref}: {error}"))?;
            Ok(format!("{}/{owner}/{repo_name}", forge.object.spec.https_url.trim_end_matches('/')))
        }
        RepositoryIdentity::Remote { .. } => repository.live_remote().map(str::to_string).ok_or("no transport remote".to_string()),
        RepositoryIdentity::Local { .. } => Err("local Repository has no transport URL".to_string()),
    }
}

/// Why a project's repositories cannot be snapshotted now.
#[derive(Debug)]
pub struct RepositoriesNotReady {
    pub message: String,
    pub lacks: Lack,
}

/// What a project's repositories lack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lack {
    /// Only default branches this home is still looking up.
    Lookups,
    /// Something no lookup under way will bring.
    Other,
}

impl From<String> for RepositoriesNotReady {
    fn from(message: String) -> Self {
        Self { message, lacks: Lack::Other }
    }
}

pub async fn snapshot_named_project_repositories(
    projects: &dyn KindKeyed<Project>,
    repositories: &dyn KindQueried<Repository>,
    forges: &dyn KindQueried<Forge>,
    lookups: &DefaultBranchLookups,
    namespace: &str,
    project_ref: &str,
    selected: Option<&[RepositoryKey]>,
) -> Result<Vec<ConvoyRepositorySpec>, RepositoriesNotReady> {
    let project = projects
        .get_read(namespace, project_ref)
        .await
        .map(|project| project.object)
        .map_err(|error| project_not_ready_error(namespace, project_ref, error))?;
    snapshot_project_repositories_from_project(repositories, forges, lookups, namespace, &project, selected).await
}

pub async fn snapshot_project_repositories_from_project(
    repository_records: &dyn KindQueried<Repository>,
    forge_records: &dyn KindQueried<Forge>,
    lookups: &DefaultBranchLookups,
    namespace: &str,
    project: &ResourceObject<Project>,
    selected: Option<&[RepositoryKey]>,
) -> Result<Vec<ConvoyRepositorySpec>, RepositoriesNotReady> {
    let project_ref = &project.metadata.name;
    let entries = project
        .spec
        .repositories
        .iter()
        .filter(|entry| {
            entry.roles.is_empty()
                || entry.roles.contains(&ProjectRepositoryRole::Code)
                || selected.is_some_and(|selected| selected.contains(&entry.repo))
        })
        .collect::<Vec<_>>();
    let repository_sources = repository_records
        .query(namespace, &flotilla_store::StoreQuery::names(entries.iter().map(|entry| entry.repo.to_string()), true))
        .await
        .map_err(|error| error.to_string())?;
    let mut repositories = BTreeMap::new();
    for source in &repository_sources {
        // Declared results sort local before replicas, matching point-read precedence.
        repositories.entry(source.object.metadata.name.clone()).or_insert(&source.object);
    }
    let forge_names = repositories
        .values()
        .filter_map(|repository| match repository.spec.identity() {
            RepositoryIdentity::Forge { forge_ref, .. } => Some(forge_ref.clone()),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let forges = selected_definitions(forge_records, namespace, flotilla_store::StoreQuery::names(forge_names, true))
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|forge| (forge.metadata.name, forge.spec))
        .collect::<BTreeMap<_, _>>();
    let unread_forges = forge_records.unreadable().await.map_err(|error| error.to_string())?;
    let unread_repositories = repository_records.unreadable().await.map_err(|error| error.to_string())?;
    let mut unresolved = Vec::new();
    // The repositories whose lack of a default branch is said already.
    let mut disagreeing = BTreeSet::new();
    let mut snapshots = BTreeMap::<RepositoryKey, (String, RepositorySpec, Option<String>, BTreeSet<String>)>::new();
    for entry in entries {
        match repositories.get(&entry.repo.to_string()) {
            Some(repository) => {
                if let Err(error) = repository.spec.verify_key(&entry.repo) {
                    unresolved.push(error);
                    continue;
                }
                let url = match repository.spec.identity() {
                    RepositoryIdentity::Forge { forge_ref, owner, repo_name } => match forges.get(forge_ref) {
                        Some(forge) => format!("{}/{owner}/{repo_name}", forge.https_url.trim_end_matches('/')),
                        None => {
                            let why = unreadable::not_found(&unread_forges, forge_ref, format!("Forge {forge_ref} unavailable"));
                            unresolved.push(format!("repository {}: {why}", entry.repo));
                            continue;
                        }
                    },
                    RepositoryIdentity::Remote { .. } => match repository.spec.live_remote() {
                        Some(remote) => remote.to_string(),
                        None => {
                            unresolved.push(format!("repository {}: no transport remote", entry.repo));
                            continue;
                        }
                    },
                    RepositoryIdentity::Local { .. } => {
                        unresolved.push(format!("repository {}: local Repository has no transport URL", entry.repo));
                        continue;
                    }
                };
                let observed_default_refs = repository_sources
                    .iter()
                    .filter(|source| source.object.metadata.name == entry.repo.to_string())
                    .filter_map(|source| source.object.status.as_ref()?.default_branch.clone())
                    .collect::<BTreeSet<_>>();
                let default_ref = if let Some(default_branch) = &entry.default_branch {
                    Some(default_branch.clone())
                } else if observed_default_refs.len() == 1 {
                    observed_default_refs.into_iter().next()
                } else {
                    if observed_default_refs.len() > 1 {
                        unresolved.push(format!("repository {url} has conflicting observed default branches"));
                        disagreeing.insert(entry.repo.clone());
                    }
                    None
                };
                let snapshot = snapshots
                    .entry(entry.repo.clone())
                    .or_insert_with(|| (url, repository.spec.clone(), default_ref.clone(), BTreeSet::new()));
                if snapshot.2 != default_ref {
                    unresolved.push(format!("repository {} has conflicting project default branches", snapshot.0));
                    disagreeing.insert(entry.repo.clone());
                }
                snapshot.3.extend(entry.all_subpaths());
            }
            None => {
                let why = unreadable::not_found(&unread_repositories, &entry.repo.to_string(), "unavailable");
                unresolved.push(format!("repository {}: {why}", entry.repo));
            }
        }
    }
    let mut looking = Vec::new();
    for (repo_ref, (url, _, default_ref, _)) in &snapshots {
        if default_ref.is_some() || disagreeing.contains(repo_ref) {
            continue;
        }
        let name = repo_ref.to_string();
        // Each home looks up the repositories it holds, and only this home's lookups are known here.
        let here = repository_sources
            .iter()
            .find(|source| source.object.metadata.name == name && matches!(source.provenance, ResourceProvenance::Local));
        match here.map(|here| lookups.failure(&name, &here.object.metadata.resource_version)) {
            Some(None) => looking.push(format!("the default branch of repository {url} is still being looked up")),
            Some(Some(reason)) => unresolved.push(format!("the default branch of repository {url} could not be read: {reason}")),
            None => unresolved.push(format!(
                "the default branch of repository {url} is not known here: only other hosts hold the repository, and none has read it"
            )),
        }
    }
    if !unresolved.is_empty() || !looking.is_empty() {
        let lacks = if unresolved.is_empty() { Lack::Lookups } else { Lack::Other };
        unresolved.append(&mut looking);
        return Err(RepositoriesNotReady { message: format!("project {project_ref} is not ready: {}", unresolved.join("; ")), lacks });
    }

    let workspace_slugs = flotilla_resources::repository_workspace_slugs(snapshots.iter().map(|(key, (_, spec, _, _))| (key, spec)));
    let mut repositories = snapshots
        .into_iter()
        .map(|(repo_ref, (url, _, default_ref, subpaths))| {
            let default_ref = default_ref.expect("missing default refs were rejected");
            ConvoyRepositorySpec {
                url,
                workspace_slug: workspace_slugs[&repo_ref].clone(),
                repo_ref,
                source_ref: default_ref.clone(),
                target_ref: default_ref,
                subpaths: subpaths.into_iter().collect(),
            }
        })
        .collect::<Vec<_>>();
    repositories.sort_by(|left, right| left.workspace_slug.cmp(&right.workspace_slug).then_with(|| left.repo_ref.cmp(&right.repo_ref)));
    Ok(repositories)
}

#[cfg(test)]
mod registration_race;

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use flotilla_resources::discovered_checkouts::DiscoveredCheckout;

    use super::*;
    use flotilla_charter::ops_entry::OperationalEntryFile;
    use flotilla_resources::WorkflowTemplate;
    use flotilla_store::kind_ports::ApplyMeta;

    // The inspector boundary supplies real charter snapshots without the core Git adapter.
    struct CharterSourceInspector {
        runner: Arc<dyn flotilla_provider_runtime::CommandRunner>,
        cache: PathBuf,
    }
    #[async_trait]
    impl RepositoryInspector for CharterSourceInspector {
        async fn inspect_path(&self, _: &Path, _: Option<&str>) -> Result<RepositoryInspection, String> {
            Err("unexpected checkout inspection".into())
        }
        async fn charter_snapshot(
            &self,
            source: &flotilla_resources::CharterSource,
        ) -> Result<flotilla_charter::charter_store::CharterSnapshot, String> {
            let vcs = flotilla_vcs::vcs::FlotillaVcs::object_cache(self.runner.clone());
            flotilla_charter::charter_store::read_charter_source(source, &self.cache, Some(&vcs)).await
        }
    }
    struct FakeRepositoryInspector {
        inspection: ProjectDeclarationInspection,
    }

    #[async_trait]
    impl RepositoryInspector for FakeRepositoryInspector {
        async fn inspect_path(&self, _: &Path, _: Option<&str>) -> Result<RepositoryInspection, String> {
            Ok(self.inspection.repository.clone())
        }

        async fn inspect_project_declaration(&self, _: &Path) -> Result<ProjectDeclarationInspection, String> {
            Ok(self.inspection.clone())
        }
    }

    use crate::test_support::TestProjectOperations as FakeProjectOperations;

    // #2720: both store adapters feed the same operational materializer, without
    // checkout facts. A bad revision cannot replace its last-good workflow.
    // Real time: the charter source is read by a real git subprocess, which a paused clock would time out on.
    #[tokio::test]
    async fn bound_ops_sources_apply_without_checkouts_and_preserve_last_good() {
        use flotilla_resources::{CharterSource, CharterStoreBinding, ManifestRoot};

        use flotilla_provider_runtime::ProcessCommandRunner;
        for local in [false, true] {
            let source_dir = tempfile::tempdir().expect("source");
            let cache = tempfile::tempdir().expect("cache");
            let git = |args: &[&str]| {
                let output = std::process::Command::new("git").args(args).current_dir(source_dir.path()).output().expect("fixture git");
                assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            };
            let entry =
                |vessel: &str| format!("---\nkind: workflow_template\nname: review\n---\nvessels:\n  - name: {vessel}\n    crew: []\n");
            std::fs::write(source_dir.path().join("review.md"), entry("first")).expect("entry");
            if !local {
                git(&["init", "-b", "main"]);
                git(&["config", "user.name", "Test"]);
                git(&["config", "user.email", "test@example.com"]);
                git(&["add", "."]);
                git(&["commit", "-m", "initial"]);
            }
            let source = if local {
                CharterSource::LocalDirectory { directory: source_dir.path().to_string_lossy().into_owned().into() }
            } else {
                CharterSource::Repository {
                    repo: source_dir.path().to_string_lossy().into_owned().into(),
                    branch: "main".into(),
                    path: Default::default(),
                }
            };
            let runner: Arc<dyn flotilla_provider_runtime::CommandRunner> = Arc::new(ProcessCommandRunner);
            let inspector = Arc::new(CharterSourceInspector { runner, cache: cache.path().to_path_buf() });
            let operations = FakeProjectOperations::with_inspector(inspector.clone());
            let engine = flotilla_provisioning_testkit::EngineReads::open("local-host");
            let kinds = crate::test_support::kinds_of(&engine);
            let discovered = DiscoveredCheckouts::default();
            let clock: Arc<dyn Clock> = Arc::new(flotilla_store_testkit::PausedClock::start());
            let namespace = std::sync::RwLock::new("flotilla".to_string());
            let service = ProjectService {
                image_layer_refresh: Default::default(),
                kinds: &kinds,
                manifest_roots: engine.ports.manifest_roots.as_ref(),
                discovered_checkouts: &discovered,
                clock: &clock,
                namespace: &namespace,
                authoring: Default::default(),
                repository_index: RepositoryIndex {
                    lifecycle_reads: crate::test_support::no_held_checkouts().as_ref(),
                    discovered: &discovered,
                    namespace: &namespace,
                    host: "local-host",
                },
                operations: &operations,
            };
            let repository = RepositorySpec::remote("https://github.com/example/ops").expect("repository");
            engine
                .keyed::<Repository>()
                .create("flotilla", &InputMeta::builder().name(repository.key().0.clone()).build(), repository.clone())
                .await
                .expect("repository record");
            let mut spec = whole_repository_project_spec(repository.key(), "app".into()).expect("project spec");
            spec.repositories[0].roles.extend([ProjectRepositoryRole::Ops, ProjectRepositoryRole::Code]);
            spec.repositories[0].charter_store = Some(CharterStoreBinding { host: "local-host".into(), source });
            // The source home can receive its Project from the fleet store, which authors every
            // edit of it; the source home owns the source status, not that Project's status.
            let fleet = local.then(|| engine.other_home("fleet-store"));
            let author = |spec: ProjectSpec| {
                let (fleet, engine) = (fleet.clone(), &engine);
                async move {
                    match fleet {
                        Some(fleet) => {
                            fleet.project("app", &BTreeMap::new(), &BTreeMap::new(), &spec).await;
                            engine.receive(&fleet);
                        }
                        None => {
                            engine
                                .keyed::<Project>()
                                .apply("flotilla", ApplyMeta::of(&InputMeta::builder().name("app".into()).build()), spec)
                                .await
                                .expect("project");
                        }
                    }
                }
            };
            author(spec.clone()).await;
            service.reconcile_bound_charters().await.expect("first pass");
            let root_name = flotilla_charter::charter_store::ops_root_name("app", &spec.repositories[0], "local-host");
            let roots = engine.keyed::<ManifestRoot>();
            let first_status = roots.get("flotilla", &root_name).await.expect("root").status.expect("status");
            assert!(first_status.source_error.is_none(), "{first_status:?}");
            let first = first_status.applied_revision.expect("revision");
            let workflows = engine.keyed::<WorkflowTemplate>();
            let workflow = workflows.get("flotilla", "app--review").await.expect("workflow");
            assert_eq!(workflow.spec.vessels[0].name, "first");
            assert_eq!(workflow.metadata.annotations[SOURCE_COMMIT_ANNOTATION], first);
            // Re-reading an identical revision must not publish another source
            // status or rewrite its authored definitions.
            let settled_root = roots.get("flotilla", &root_name).await.expect("settled source");
            service.reconcile_bound_charters().await.expect("unchanged pass");
            assert_eq!(
                roots.get("flotilla", &root_name).await.expect("source").metadata.resource_version,
                settled_root.metadata.resource_version
            );
            assert_eq!(
                workflows.get("flotilla", "app--review").await.expect("workflow").metadata.resource_version,
                workflow.metadata.resource_version
            );
            // Candidate inventory reads the same bound head, despite no checkout.
            let projects = engine.listed::<Project>().resolved("flotilla").await.expect("projects");
            let inventory = crate::repository_inspection::inspect_project_ops_entries(&projects, &BTreeMap::new(), &*inspector)
                .await
                .expect("inventory");
            assert!(inventory.entries.iter().any(|file| file.contents == entry("first")));
            std::fs::write(source_dir.path().join("review.md"), entry("second")).expect("edit");
            std::fs::write(source_dir.path().join("bad.md"), "---\nkind: workflow_template\nname: bad\n---\nvessels: [")
                .expect("bad entry");
            if !local {
                git(&["add", "."]);
                git(&["commit", "-m", "bad revision"]);
            }
            service.reconcile_bound_charters().await.expect("refusal published");
            let status = roots.get("flotilla", &root_name).await.expect("root").status.expect("status");
            assert_eq!(status.applied_revision.as_deref(), Some(first.as_str()));
            assert!(status.source_error.as_deref().expect("reason").contains("bad.md"));
            assert!(status.stalled.is_some());
            assert_eq!(workflows.get("flotilla", "app--review").await.expect("last live").spec, workflow.spec);
            std::fs::remove_file(source_dir.path().join("bad.md")).expect("repair");
            if !local {
                git(&["add", "."]);
                git(&["commit", "-m", "repair"]);
            }
            service.reconcile_bound_charters().await.expect("recovery");
            let status = roots.get("flotilla", &root_name).await.expect("root").status.expect("status");
            assert!(status.source_error.is_none());
            assert!(status.stalled.is_none());
            assert_ne!(status.applied_revision.as_deref(), Some(first.as_str()));
            assert_eq!(workflows.get("flotilla", "app--review").await.expect("updated").spec.vessels[0].name, "second");
            let projects = engine.keyed::<Project>();
            let project = projects.get("flotilla", "app").await.expect("project definition");
            let mut spec = project.spec.clone();
            let mut unavailable = spec.repositories[0].clone();
            unavailable.repo = RepositoryKey("missing-ops".into());
            unavailable.charter_store = None;
            spec.repositories.push(unavailable);
            author(spec.clone()).await;
            service.reconcile_bound_charters().await.expect("partial-source refusal");
            let refused = roots.get("flotilla", &root_name).await.expect("root").status.expect("status");
            assert_eq!(refused.applied_revision, status.applied_revision);
            assert!(refused.source_error.expect("missing source reason").contains("no local checkout"));
            assert_eq!(workflows.get("flotilla", "app--review").await.expect("retained workflow").spec.vessels[0].name, "second");
            // #2721: declaring a registration pointer retires old-source health
            // and stops its reads/pruning while preserving materialized records.
            spec.repositories.pop();
            spec.charter = Some(flotilla_resources::CharterPointer::Inline { documents: Vec::new(), files: BTreeMap::new() });
            author(spec.clone()).await;
            service.reconcile_bound_charters().await.expect("registered charter supersedes legacy ops");
            assert!(matches!(roots.get("flotilla", &root_name).await, Err(ResourceError::NotFound { .. })));
            let registered = projects.get("flotilla", "app").await.expect("registered Project");
            if local {
                // The engine reads a Project with no status written as an empty one.
                assert_eq!(
                    registered.status.unwrap_or_default(),
                    flotilla_resources::ProjectStatus::default(),
                    "replicated Project status remains owned by the fleet home"
                );
            } else {
                let status = registered.status.expect("Project status");
                assert!(status.declaration_refused.is_none());
                assert!(status.operational_entries.expect("operational health").ready);
            }
            assert_eq!(
                workflows.get("flotilla", "app--review").await.expect("charter transition retains workflow").spec.vessels[0].name,
                "second"
            );
            spec.charter = None;
            spec.repositories[0].charter_store = None;
            author(spec.clone()).await;
            service.reconcile_bound_charters().await.expect("retire source");
            assert!(matches!(roots.get("flotilla", &root_name).await, Err(ResourceError::NotFound { .. })));
            assert_eq!(workflows.get("flotilla", "app--review").await.expect("retained authored record").spec.vessels[0].name, "second");
        }
    }

    // Registration must survive a startup status write between its Repository read and spec write.
    #[tokio::test(start_paused = true)]
    async fn project_registration_uses_injected_inspection_and_identity_resolution() {
        registration_scenario(super::registration_race::Contention::Once).await;
    }

    // Persistent Repository contention must release the namespace lock so unrelated authoring can proceed.
    #[tokio::test(start_paused = true)]
    async fn persistent_registration_contention_releases_authoring_lock() {
        registration_scenario(super::registration_race::Contention::Persistent).await;
    }

    async fn registration_scenario(contention: super::registration_race::Contention) {
        // Each scenario's authoring locks are its own daemon's (#4807), so both scenarios share a
        // namespace without waiting on each other.
        let test_namespace = "flotilla";
        let authoring = flotilla_charter::charter_store::AuthoringLocks::default();
        let temp = tempfile::tempdir().expect("checkout directory");
        let remote = "https://github.com/example/app";
        let repository_spec = RepositorySpec::remote(remote).expect("repository spec");
        let operations = FakeProjectOperations {
            inspector: Some(Arc::new(FakeRepositoryInspector {
                inspection: ProjectDeclarationInspection {
                    repository: RepositoryInspection {
                        spec: repository_spec.clone(),
                        checkout: crate::repository_inspection::LocalCheckoutInspection::builder()
                            .path(temp.path().to_path_buf())
                            .host_ref("local-host".to_string())
                            .git_ref("main".to_string())
                            .is_main(true)
                            .build(),
                        transport_url: Some(remote.to_string()),
                        replaces_prior_repository: false,
                    },
                    yaml: format!("name: app\nmembers:\n  - alias: app\n    url: {remote}\n    roles: [code]\n"),
                    commit: "abc123".into(),
                    directory: None,
                },
            })),
            ..Default::default()
        };
        let discovered = DiscoveredCheckouts::default();
        let engine = flotilla_provisioning_testkit::EngineReads::open_in("local-host", test_namespace);
        // The Repository was first seen through a transport alias, so registering its declared
        // remote is a real spec edit: the declared remote goes first.
        engine
            .keyed::<Repository>()
            .create(
                test_namespace,
                &InputMeta::builder().name(repository_spec.key().to_string()).build(),
                repository_spec.clone().update_remotes("https://github-alias.example/example/app").expect("alias remote"),
            )
            .await
            .expect("repository seen through its alias");
        // From here the startup Repository controller races registration.
        let armed = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let repositories = engine.repository_port();
        engine.install::<Repository>(Arc::new(super::registration_race::RacingRepositories {
            inner: Arc::new(repositories),
            repositories: engine.keyed::<Repository>(),
            namespace: test_namespace.to_owned(),
            armed: Arc::clone(&armed),
            discovered: discovered.clone(),
            contention,
            racing: Default::default(),
        }));
        let clock: Arc<dyn Clock> = Arc::new(flotilla_store_testkit::PausedClock::start());
        let namespace = std::sync::RwLock::new(test_namespace.to_string());
        let kinds = crate::test_support::kinds_of(&engine);
        let service = ProjectService {
            image_layer_refresh: Default::default(),
            kinds: &kinds,
            manifest_roots: engine.ports.manifest_roots.as_ref(),
            discovered_checkouts: &discovered,
            clock: &clock,
            namespace: &namespace,
            authoring: authoring.clone(),
            repository_index: RepositoryIndex {
                lifecycle_reads: crate::test_support::no_held_checkouts().as_ref(),
                discovered: &discovered,
                namespace: &namespace,
                host: "local-host",
            },
            operations: &operations,
        };

        // #2777 review: exercise bootstrap's handoff to ops materialization
        // while the fleet writer's namespace critical section contends. A
        // retained non-reentrant guard must fail this deadline, not hang CI.
        let fleet_lock = authoring.namespace(test_namespace);
        if matches!(contention, super::registration_race::Contention::Persistent) {
            let registration = service.project_register(temp.path().to_str().expect("checkout path"));
            tokio::pin!(registration);
            assert!(futures::poll!(registration.as_mut()).is_pending(), "registration must encounter a conflict and back off");
            let unrelated_author = fleet_lock.lock();
            tokio::pin!(unrelated_author);
            assert!(futures::poll!(unrelated_author.as_mut()).is_pending(), "the retry episode holds the authoring lock");
            let (failure, _guard) =
                tokio::time::timeout(std::time::Duration::from_secs(1), async { tokio::join!(registration, unrelated_author) })
                    .await
                    .expect("persistent contention must release unrelated authoring within the retry budget");
            assert!(failure.expect_err("contention must return a retryable refusal").contains("retry project register"));
            assert!(!armed.load(Ordering::SeqCst), "the real startup writer must also have raced registration");
            return;
        }
        let fleet_guard = fleet_lock.lock().await;
        let (registration, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(service.project_register(temp.path().to_str().expect("UTF-8 checkout path")), async {
                tokio::task::yield_now().await;
                drop(fleet_guard);
            })
        })
        .await
        .expect("bootstrap and fleet authoring must not deadlock");
        assert_eq!(registration.expect("register"), ProjectRegistration { name: "app".into(), members: 1, moved_from: None });
        assert!(!armed.load(Ordering::SeqCst), "startup reconciler must have raced registration");
        let repository = engine.keyed::<Repository>().get(test_namespace, &repository_spec.key().to_string()).await.expect("repository");
        assert_eq!(repository.status.expect("controller status must survive registration").default_branch.as_deref(), Some("main"));
        assert!(
            !repository.metadata.annotations.contains_key(BOOTSTRAP_COMMIT_ANNOTATION),
            "the declaration's provenance is the Project's, not its member Repository's"
        );
        // Resolved once while registration is planned, then moved once for the bootstrap and once
        // for its one member, the same repository (#4809).
        assert_eq!(operations.identity_resolutions.load(Ordering::SeqCst), 3);
        let project = engine.keyed::<Project>().get(test_namespace, "app").await.expect("registered project");
        assert_eq!(project.spec.repositories[0].repo, repository_spec.key());
        assert_eq!(project.metadata.annotations[BOOTSTRAP_COMMIT_ANNOTATION], "abc123");
        service
            .patch_project_operational_entries(test_namespace, "app", false, None, "source unavailable: no checkout")
            .await
            .expect("source-level refusal");
        let refused = engine
            .keyed::<Project>()
            .get(test_namespace, "app")
            .await
            .expect("project")
            .status
            .expect("status")
            .declaration_refused
            .expect("refusal");
        assert!(refused.entry_path.is_empty(), "a source error must not invent an entry path");
    }

    // Selection is a host-local fact: foreign-host and unrelated-repository
    // checkouts do not participate. A sole checkout is usable; among multiple
    // candidates only a unique main is selectable, otherwise refuse ambiguity.
    // Pinned equivalence classes guarantee boundary coverage.
    #[tokio::test(start_paused = true)]
    async fn checkout_selection_boundary_classes() {
        for facts in [
            vec![],
            vec![(true, true, true)],
            vec![(true, false, true)],
            vec![(true, true, true), (true, false, true)],
            vec![(true, true, true), (true, true, true)],
            vec![(true, false, true), (true, false, true)],
            vec![(false, true, true), (true, false, true)],
            vec![(true, true, false), (true, false, true)],
        ] {
            checkout_selection_case(facts).await;
        }
    }

    #[hegel::test]
    fn checkout_selection_uses_local_facts_and_refuses_ambiguity(tc: hegel::TestCase) {
        use hegel::generators as gs;

        // Generate 0–8 facts spanning both hosts, repository membership and main/
        // worktree state.
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
        let generated = (0..count).map(|_| (tc.draw(gs::booleans()), tc.draw(gs::booleans()), tc.draw(gs::booleans()))).collect();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(checkout_selection_case(generated));
    }

    /// Checks selection over checkout facts, each (local host, main, repository member).
    async fn checkout_selection_case(facts: Vec<(bool, bool, bool)>) {
        use flotilla_resources::ObservedCheckoutSpec;
        let temp = tempfile::tempdir().expect("checkout paths");
        let root = temp.path().canonicalize().expect("physical checkout paths");
        let discovered = DiscoveredCheckouts::default();
        let namespace = std::sync::RwLock::new("flotilla".to_string());
        let key = RepositorySpec::remote("https://github.com/example/ops").expect("repository").key();
        let mut found = BTreeMap::<RepositoryKey, Vec<_>>::new();
        for (index, (local, main, member)) in facts.iter().enumerate() {
            let repo_ref = if *member { key.clone() } else { RepositoryKey("other-repository".into()) };
            found.entry(repo_ref.clone()).or_default().push(DiscoveredCheckout {
                name: format!("checkout-{index}"),
                repo_slug: repo_ref.0.clone(),
                spec: ObservedCheckoutSpec::builder()
                    .path(root.join(index.to_string()).to_string_lossy().into_owned())
                    .host_ref(if *local { "local-host" } else { "foreign-host" }.to_string())
                    .repo_ref(repo_ref)
                    .r#ref(if *main { "main" } else { "convoy/work" }.to_string())
                    .is_main(*main)
                    .build(),
            });
        }
        for (repository, checkouts) in found {
            discovered.replace(&repository, checkouts);
        }
        let local = facts.iter().enumerate().filter(|(_, (local, _, member))| *local && *member).collect::<Vec<_>>();
        let mains = local.iter().filter(|(_, (_, main, _))| *main).collect::<Vec<_>>();
        let selected = if local.len() == 1 {
            Some(local[0].0)
        } else if mains.len() == 1 {
            Some(mains[0].0)
        } else {
            None
        };
        let index = RepositoryIndex {
            lifecycle_reads: crate::test_support::no_held_checkouts().as_ref(),
            discovered: &discovered,
            namespace: &namespace,
            host: "local-host",
        };
        match index.select_checkout(&key).await.expect("selection") {
            CheckoutSelection::Unavailable => assert!(local.is_empty(), "available local facts must not be lost"),
            CheckoutSelection::Ambiguous => assert!(!local.is_empty() && selected.is_none(), "a unique checkout must be usable"),
            CheckoutSelection::Selected(checkout) => {
                let expected = selected.expect("ambiguous facts must never select an arbitrary checkout");
                assert_eq!(checkout.path, root.join(expected.to_string()));
                assert_eq!(checkout.is_main, facts[expected].1);
                assert_eq!(checkout.git_ref, if facts[expected].1 { "main" } else { "convoy/work" });
            }
        }
    }

    #[test]
    fn omitted_repos_expand_to_current_code_members_on_each_collection() {
        let source_spec = RepositorySpec::remote("https://github.com/example/ops").expect("ops repository");
        let first = RepositorySpec::remote("https://github.com/example/app").expect("first code repository").key();
        let second = RepositorySpec::remote("https://github.com/example/lib").expect("second code repository").key();
        let source = OperationalEntriesInspection {
            source_root: None,
            repository: RepositoryInspection {
                spec: source_spec,
                checkout: crate::repository_inspection::LocalCheckoutInspection::builder()
                    .path(PathBuf::from("/ops"))
                    .host_ref("host".to_string())
                    .git_ref("main".to_string())
                    .is_main(true)
                    .build(),
                transport_url: None,
                replaces_prior_repository: false,
            },
            commit: "abc123".to_string(),
            files: vec![
                OperationalEntryFile {
                    path: "verify.md".to_string(),
                    contents: "---\nkind: verification_command\nname: test\n---\ncommand: cargo test\n".to_string(),
                },
                OperationalEntryFile {
                    path: "ensure.md".to_string(),
                    contents: "---\nkind: ensure\nrole: coder\n---\nworkflow: default\n".to_string(),
                },
            ],
        };

        for members in [vec![first.clone()], vec![first.clone(), second.clone()]] {
            let mut workflows = BTreeMap::new();
            let mut ensures = BTreeMap::new();
            let mut commands = BTreeMap::new();
            let mut provenance = BTreeMap::new();
            let mut outcomes = Vec::new();
            ProjectService::collect_operational_entries(
                "demo",
                &BTreeMap::new(),
                &members,
                source.clone(),
                &mut workflows,
                &mut ensures,
                &mut commands,
                &mut provenance,
                &mut outcomes,
                &mut None,
            )
            .expect("collect operational entries");
            assert_eq!(commands.keys().cloned().collect::<Vec<_>>(), members);
            assert_eq!(ensures.values().next().expect("ensure").1.configuration.repositories, members);
        }
    }
}
