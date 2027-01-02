//! Convoy admission state and transaction boundary.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(test)]
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use flotilla_agent::adapter::{minimum_harness_version, required_agent_adapters, AgentRequirement, BriefShape, CrewBriefTemplateResolver};
use flotilla_agent::brief_artifact::BriefArtifactWriter;
use flotilla_agent_connector::{valid_model, valid_token, ChosenSegments};
use flotilla_ai_utility::{AiUtility, ConvoyNames};
use flotilla_change_request::observation::{ChangeRequestKey, ChangeRequestObservationSource};
use flotilla_change_request::ChangeRequestTracker;
use flotilla_charter::ops_entry::MATERIALIZED_PROJECT_ANNOTATION;
use flotilla_config::ConfigStore;
use flotilla_discovery::{
    environments::Environments,
    observation_credentials::{GithubReader, ObservationCredentials, ReadSubject},
    AiUtilityFactory, DiscoveryRuntime,
};
use flotilla_discovery_api::{provider_config::ProviderConfigView, EnvironmentBag};
use flotilla_messaging::CrewAddressBooks;
use flotilla_observation::sources::{ChangeRequestQueryPort, IssueQueryPort, ProviderChangeRequestObservationSource};
#[cfg(test)]
use flotilla_paths::path_context::DaemonHostPath;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::agent_choice::{fed_shape, segments_of, FEARNOUGHT_NEED};
use flotilla_protocol::provider::{PublicationId, Room, RoomAsk, VesselAsk};
use flotilla_protocol::result_set::ConvoyChangeRequest;
use flotilla_protocol::NodeId;
use flotilla_protocol::{
    AgentOverride, CanonicalHostId, CommandValue, ConvoyNaming, ConvoyStartIntent, EnvironmentId, FulfilmentAllocation,
    FulfilmentAllocationCandidate, LifecycleReading, PlacementDecision, PlacementRefusal, PlacementTargetHost, PlacementViableCandidate,
    SourceKind, ViewAddress,
};
use flotilla_provider_runtime::{CommandRunner, ObservationError};
use flotilla_resources::account_access::PendingBinding;
use flotilla_resources::address::{record_name, remote_change_request_address};
use flotilla_resources::checkout_path::checkout_path;
use flotilla_resources::clone_records;
use flotilla_resources::convoy::engine::{split_launch, EngineConvoyPath};
use flotilla_resources::convoy::reconcile::{admitted_snapshot, SnapshotRefusal};
use flotilla_resources::convoy_address::{convoy_address, convoy_invocation_record_name, convoy_record_name};
use flotilla_resources::default_branch_lookups::DefaultBranchLookups;
use flotilla_resources::discovered_checkouts::DiscoveredCheckouts;
use flotilla_resources::unreadable;
use flotilla_resources::{
    capped_github_app_permissions, is_prepared_snapshot, normalize_issue_source, promises::PromiseKind, read_only_github_app_permissions,
    AllocationDecision, BoundChangeRequest, CapabilityFinding, CapabilityNeed, ChangeRequest as ResourceChangeRequest, Clock, ConvoyIssue,
    ConvoyRepositorySpec, ConvoySpec, CredentialConsumer, CredentialGrant, CredentialSpec, CrewSource, CrewSpec, Forge, FulfilmentFacts,
    FulfilmentGrant, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, Host as ResourceHost, InputValue, IssueSnapshot,
    IssueSourceResolution, IssueSourceUnavailable, ObservedChangeRequestState, Platform, Project, ProjectSpec, Repository, RepositoryKey,
    RepositoryTrust, ResourceError, ResourceObject, ResourceProvenance, RoleHandoff, StandingAdmission, SupervisionTarget,
    TerminalCrewContext, VesselRequirement, WorkflowTemplate, WorkflowTemplateSpec, PLACEMENT_SNAPSHOT_KIND, TASK_WORKFLOW,
};
use flotilla_resources::{
    convoy_reads::{self, ConvoyRead},
    convoy_records::ConvoyRecord,
    AdmissionDocument, ReadResourceList, VesselPlacementPin,
};
#[cfg(test)]
use flotilla_resources::{HoldAct, InputMeta, RepositorySpec};
use flotilla_store::{
    kind_ports::{KindKeyed, KindListed, KindQueried},
    resolve_project_issue_sources, PlacementImageSourceStoreExt, PreparedSnapshotGarbageCollector, PreparedSnapshots, RequestSnapshot,
    StoreQuery, ViewSnapshot,
};
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

use crate::account_access::AccountAccessReads;
use crate::kinds::{selected_definitions, AdmissionKinds};
use crate::placement_wait::{self, AwaitedLook};
use crate::preview::{Machine, MachineClashes, PreviewLog};
use crate::project_ops::{self, RepositoriesNotReady};
use crate::rooms::DrydockRooms;
use crate::support::{
    authoritative_placement_host, ensure_prepared_placement_snapshot, ensure_prepared_workflow_snapshot, home_copy_wins_by_name,
    host_generation, is_ssh_host, missing_agents_refusal, named_placement_host, placement_host_not_ready_reason, placement_target_host,
    prepared_snapshot_name, resolve_placement_provider, unready_placement_refusal, SSH_HOST_PIN_ONLY,
};
use crate::vessel_clones::{CloneReads, VesselClones};
use flotilla_agent::account_access::AccountDeclarations;
use flotilla_resources::{capabilities::CapabilityDeclarations, vessel_records::UNITS_UNLESS_SAID};
use flotilla_store::occupancy::{host_occupancies, host_occupancy};

/// Routing uses replicated observations as hints; only admission may refuse on
/// destination-owned facts, credentials, or the installed skill catalog.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlacementPurpose {
    Routing,
    Admission,
}

#[derive(Clone, Copy)]
struct PlacementContext<'a> {
    namespace: &'a str,
    project_ref: &'a str,
    repositories: &'a [ConvoyRepositorySpec],
    /// Those of `repositories` whose checkout the convoy adopts, and works in where it is. A vessel
    /// that clones inside itself still clones them.
    adopted: &'a BTreeMap<RepositoryKey, String>,
    intent: &'a flotilla_protocol::ConvoyStartIntent,
    /// How far its crews' grants will reach on GitHub.
    github: GithubAccess,
    purpose: PlacementPurpose,
}

/// How far a convoy's grants reach on GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GithubAccess {
    /// As its grants say.
    AsGranted,
    /// Reading alone, whatever its grants say.
    ReadOnly,
}

impl GithubAccess {
    /// A `task` crew delivers a report, so it reads GitHub and writes nothing there (#5468), unless
    /// its start promises a pull request.
    pub fn of(workflow_ref: &str, promises: &[flotilla_protocol::DispatchPromiseRequest]) -> Self {
        let pull_request = PromiseKind::Pr.as_str();
        if workflow_ref == TASK_WORKFLOW && promises.iter().all(|promise| promise.kind != pull_request) {
            Self::ReadOnly
        } else {
            Self::AsGranted
        }
    }
}

#[derive(bon::Builder)]
pub struct ConvoyCreateAdmission<'a> {
    namespace: &'a str,
    name: &'a str,
    role: &'a str,
    workflow_ref: &'a str,
    workflow: &'a WorkflowTemplateSpec,
    placement: PlacementResolution,
    placement_decision: Option<PlacementDecision>,
    inputs: &'a [(String, String)],
    repositories: Vec<ConvoyRepositorySpec>,
    source_ref: Option<String>,
    project_ref: String,
    adopted_checkout_refs: BTreeMap<RepositoryKey, String>,
    /// The checkout the convoy adopts, recorded on it for its vessel to request (#3108).
    adopted_checkout: Option<flotilla_resources::ObservedCheckoutSpec>,
    /// Per-vessel composed-image pins when vessels resolve to different images.
    #[builder(default)]
    vessel_placements: BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>,
    /// Builds for the composed images, created with the convoy.
    #[builder(default)]
    image_builds: Vec<crate::image_build::PlannedImageBuild>,
}

#[derive(bon::Builder)]
pub struct ConvoyAdmission {
    /// The kinds admission reads and writes.
    kinds: AdmissionKinds,
    /// This home, which request snapshots read at and admission's own snapshots are named for.
    home: NodeId,
    /// The checkouts this host's refresh discovered.
    discovered_checkouts: DiscoveredCheckouts,
    /// What this home's lookups of default branches came to where they read none.
    #[builder(default)]
    default_branch_lookups: DefaultBranchLookups,
    lifecycle_reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
    /// The account kinds' records.
    accounts: Arc<dyn flotilla_resources::account_access::AccountRecords>,
    config: Arc<ConfigStore>,
    discovery: Arc<DiscoveryRuntime>,
    environments: Arc<dyn Environments>,
    local_environment_id: EnvironmentId,
    provisioning_namespace: Arc<std::sync::RwLock<String>>,
    repository_change_requests: Arc<RwLock<HashMap<RepositoryKey, RepositoryChangeRequestProvider>>>,
    change_request_port: Arc<dyn ChangeRequestQueryPort>,
    /// The change requests the forge observers' branch probes recorded (#3108), installed with the
    /// engine.
    #[builder(default)]
    change_request_branches: std::sync::OnceLock<Arc<dyn flotilla_resources::engine_records::ChangeRequestBranches>>,
    issue_port: Arc<dyn IssueQueryPort>,
    change_request_observation_source: Arc<ProviderChangeRequestObservationSource>,
    brief_artifact_writer: Arc<RwLock<Option<Arc<dyn BriefArtifactWriter>>>>,
    admission_free_space_path: Arc<std::sync::RwLock<PathBuf>>,
    clock: Arc<dyn Clock>,
    /// The draw that selects a requester's account (#3884); tests fix the seed.
    #[builder(default = std::sync::RwLock::new(Arc::new(crate::random::SeededRandom::from_entropy())))]
    random: std::sync::RwLock<Arc<dyn crate::random::RandomSource>>,
    /// The accounts' usage readings the account draw judges pace and reserve by (#5046): none
    /// until composition installs this host's, and with a metrics query every host's.
    #[builder(default = std::sync::RwLock::new(Arc::new(flotilla_resources::account_usage::NoReadings)))]
    usage_readings: std::sync::RwLock<Arc<dyn flotilla_resources::account_usage::UsageReadings>>,
    /// Where a crew stopped at its account's limit is told to a person (#5046); none tells no one.
    attentions: Option<Arc<dyn flotilla_resources::attentions::Attentions>>,
    /// Where each launch's decision document is written (#5047): none kept until composition
    /// installs the fleet's blob stores.
    #[builder(default = std::sync::RwLock::new(Arc::new(flotilla_resources::decision_documents::NoDecisionDocuments)))]
    decision_documents: std::sync::RwLock<Arc<dyn flotilla_resources::decision_documents::DecisionDocuments>>,
    fulfilment_decider: Arc<dyn FulfilmentDecider>,
    /// Where each drydock candidate is asked whether it has room.
    #[builder(default = Arc::new(crate::rooms::NoRooms))]
    rooms: Arc<dyn DrydockRooms>,
    /// The engine's convoys, which admission reserves and creates launches on.
    convoys: EngineConvoyPath,
    /// One lock per invocation id a start is keyed by, held across its admission, so repeats of
    /// one invocation on this home are admitted one after another and the later finds the
    /// earlier's launch (#4968).
    #[builder(default)]
    invocations: std::sync::Mutex<HashMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>,
}

/// The projects that need each program on their home.
#[derive(Debug, Default)]
pub struct NeededPrograms {
    /// Those with a repository.
    pub git: BTreeSet<String>,
    /// Those with a repository, or issues, on GitHub.
    pub gh: BTreeSet<String>,
}

/// Each GitHub service `project` reads with `gh`, and the repositories it reads there: of those
/// named `repositories`, their code and issues, and its other issue sources.
async fn github_reads(
    kinds: &AdmissionKinds,
    config: &ConfigStore,
    namespace: &str,
    project: &ProjectSpec,
    repositories: BTreeSet<String>,
) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let forges = kinds.forges.definitions(namespace).await.map_err(|error| error.to_string())?;
    let forges = forges.into_iter().map(|forge| forge.spec).collect::<Vec<_>>();
    let repositories =
        kinds.repositories.query(namespace, &StoreQuery::names(repositories, true)).await.map_err(|error| error.to_string())?;
    let specs = || repositories.iter().map(|repository| &repository.object.spec);
    let mut reads = BTreeMap::<String, BTreeSet<String>>::new();
    for service in ObservationCredentials::repository_services(specs(), &forges)? {
        let service = service.trim_end_matches('/').to_owned();
        let read = ObservationCredentials::repositories_of(specs(), &service);
        reads.entry(service).or_default().extend(read);
    }
    if let IssueSourceResolution::Available { bindings } = resolve_project_issue_sources(&*kinds.repositories, namespace, project).await {
        for source in bindings.into_iter().map(|binding| binding.source) {
            reads.entry(source.service.trim_end_matches('/').to_owned()).or_default().insert(source.scope);
        }
    }
    let overrides = config.load_daemon_config()?.forge_overrides;
    reads.retain(|service, _| !overrides.contains_key(service) && ObservationCredentials::github_service(service, &forges));
    Ok(reads)
}

/// Decisions use one explicit inventory per participating kind. Runtime
/// observations and selected build joins are separate, explicit dependencies.
struct AdmissionReadContext<'a> {
    runtime: AdmissionRuntime<'a>,
    kinds: AdmissionKinds,
    /// Capped SSH hosts' occupancy, counted from the live store when a
    /// request snapshot (which copies no convoys or vessels) is loaded.
    occupancy: BTreeMap<String, flotilla_resources::HostOccupancy>,
    /// Vessels this admission has already placed on each capped host: a
    /// convoy's vessels are placed one at a time and must fit together.
    placed_here: std::sync::Mutex<BTreeMap<String, u32>>,
    /// The units those vessels hold, by host.
    units_here: std::sync::Mutex<BTreeMap<String, BTreeMap<String, u32>>>,
    /// What those vessels ask of the drydock instances they are placed on, which drydockd cannot
    /// know of yet.
    drydock_here: std::sync::Mutex<Vec<(PublicationId, String, VesselAsk)>>,
    /// The looks at hosts that its last refused placement waits for.
    looks: std::sync::Mutex<Vec<AwaitedLook>>,
    /// What the start asked for that changes nothing, which its answer says.
    notes: std::sync::Mutex<Vec<String>>,
    /// Present while this resolution is a preview: it draws nothing, waits for nothing, reads no
    /// forge and asks no model, and keeps what it worked out here.
    preview: Option<std::sync::Mutex<crate::preview::PreviewLog>>,
}

/// Where a start's vessels go: the first one's placement and the kinds as little privileged, each
/// vessel's own by name, and the builds of their images.
type VesselPlacements = (
    PlacementResolution,
    Vec<String>,
    BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>,
    Vec<crate::image_build::PlannedImageBuild>,
);

/// What the vessels on each capped one of `hosts` hold, counted from the live store.
fn capped_occupancy(
    live: &AdmissionKinds,
    hosts: &[flotilla_resources::ReadResourceObject<ResourceHost>],
) -> Result<BTreeMap<String, flotilla_resources::HostOccupancy>, String> {
    let capped = hosts.iter().filter(|host| host.object.spec.max_vessels.is_some()).map(|host| host.object.metadata.name.clone()).collect();
    host_occupancies(live.crews.as_ref(), &capped)
}

impl AdmissionReadContext<'_> {
    fn previewing(&self) -> bool {
        self.preview.is_some()
    }

    /// Records, in a preview, what it does not check.
    fn unchecked(&self, what: &str) {
        self.with_preview(|log| log.unchecked(what));
    }

    fn with_preview(&self, record: impl FnOnce(&mut crate::preview::PreviewLog)) {
        if let Some(log) = &self.preview {
            record(&mut log.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        }
    }

    fn note(&self, note: String) {
        let mut notes = self.notes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
}

/// External observations and actions available during planning. No admission
/// owner, mutation store, identity guard or pending-start registry is exposed.
struct AdmissionRuntime<'a> {
    home: &'a NodeId,
    default_branch_lookups: &'a DefaultBranchLookups,
    lifecycle_reads: &'a Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
    config: &'a ConfigStore,
    discovery: &'a DiscoveryRuntime,
    environments: &'a dyn Environments,
    local_environment_id: &'a EnvironmentId,
    namespace: String,
    repository_change_requests: &'a RwLock<HashMap<RepositoryKey, RepositoryChangeRequestProvider>>,
    change_request_port: &'a dyn ChangeRequestQueryPort,
    issue_port: &'a dyn IssueQueryPort,
    clock: &'a dyn Clock,
    fulfilment_decider: &'a dyn FulfilmentDecider,
    rooms: &'a dyn DrydockRooms,
    builds: PlacementBuildJoiner<'a>,
    /// The draws admission makes: accounts, and each role's model and harness (#4783).
    random: Arc<dyn crate::random::RandomSource>,
    /// The account records: the usage limits the accounts-first step reads (#5044).
    accounts: &'a dyn flotilla_resources::account_access::AccountRecords,
    /// The accounts' usage readings (#5046).
    usage_readings: Arc<dyn flotilla_resources::account_usage::UsageReadings>,
    /// The agent decisions the last agent draw of this admission made (#5047), taken into the
    /// prepared admission for the launch's decision document.
    agent_decisions: std::sync::Mutex<Option<AgentDecisions>>,
}

/// The only store-writing action allowed during planning: get-or-creating the
/// ImageBuild for each selected vessel's composed image.
struct PlacementBuildJoiner<'a> {
    kinds: &'a AdmissionKinds,
    capabilities: &'a CapabilityDeclarations,
}

struct AdmissionLookupFailure {
    context: Option<String>,
    error: ObservationError,
}

impl AdmissionLookupFailure {
    fn diagnostic(self) -> String {
        match self.context {
            Some(context) => format!("{context}: {}", self.error),
            None => self.error.to_string(),
        }
    }
}

impl ConvoyAdmission {
    pub fn repository_change_requests(&self) -> &Arc<RwLock<HashMap<RepositoryKey, RepositoryChangeRequestProvider>>> {
        &self.repository_change_requests
    }

    /// The kinds admission reads and writes.
    pub fn kinds(&self) -> &AdmissionKinds {
        &self.kinds
    }

    /// The account access each harness registered here declares.
    pub(crate) fn account_declarations(&self) -> AccountDeclarations {
        self.discovery.account_declarations()
    }

    /// What account access is resolved from, for the harnesses registered here.
    fn account_access(&self) -> AccountAccessReads {
        self.kinds.account_access(self.account_declarations())
    }

    fn reads(&self, kinds: AdmissionKinds) -> AdmissionReadContext<'_> {
        AdmissionReadContext {
            kinds,
            occupancy: BTreeMap::new(),
            placed_here: Default::default(),
            units_here: Default::default(),
            drydock_here: Default::default(),
            looks: Default::default(),
            notes: Default::default(),
            preview: None,
            runtime: AdmissionRuntime {
                home: &self.home,
                default_branch_lookups: &self.default_branch_lookups,
                lifecycle_reads: &self.lifecycle_reads,
                config: &self.config,
                discovery: &self.discovery,
                environments: self.environments.as_ref(),
                local_environment_id: &self.local_environment_id,
                namespace: self.provisioning_namespace.read().expect("provisioning namespace lock poisoned").clone(),
                repository_change_requests: &self.repository_change_requests,
                change_request_port: self.change_request_port.as_ref(),
                issue_port: self.issue_port.as_ref(),
                clock: self.clock.as_ref(),
                fulfilment_decider: self.fulfilment_decider.as_ref(),
                rooms: self.rooms.as_ref(),
                builds: PlacementBuildJoiner { kinds: &self.kinds, capabilities: &self.discovery.capabilities },
                random: self.account_random(),
                accounts: &*self.accounts,
                usage_readings: self.usage_readings(),
                agent_decisions: std::sync::Mutex::default(),
            },
        }
    }

    pub fn set_free_space_path(&self, path: PathBuf) {
        *self.admission_free_space_path.write().expect("admission free-space path lock poisoned") = path;
    }

    pub async fn free_space_bytes(&self) -> Result<Option<u64>, String> {
        let path = self.admission_free_space_path.read().expect("admission free-space path lock poisoned").clone();
        let probe = Arc::clone(&self.discovery.available_space_probe);
        self.discovery
            .blocking_probe
            .run("available disk space", flotilla_provider_runtime::probe::PROBE_TIMEOUT, move || Ok(probe.measure(&path)))
            .await
    }

    async fn provisioning_namespace(&self) -> String {
        self.provisioning_namespace.read().expect("provisioning namespace lock poisoned").clone()
    }

    /// The projects held here that need each program on this host.
    pub async fn needed_programs(&self, namespace: &str) -> Result<NeededPrograms, String> {
        let mut needed = NeededPrograms::default();
        let projects = self.kinds.projects.listed(namespace).await.map_err(|error| error.to_string())?;
        for project in projects.into_iter().filter(|project| matches!(project.provenance, ResourceProvenance::Local)) {
            let ResourceObject { metadata, spec, .. } = &project.object;
            if spec.repositories.is_empty() {
                continue;
            }
            needed.git.insert(metadata.name.clone());
            let names = spec.repositories.iter().map(|repository| repository.repo.to_string()).collect();
            match github_reads(&self.kinds, &self.config, namespace, spec, names).await {
                Ok(reads) if reads.is_empty() => {}
                Ok(_) => drop(needed.gh.insert(metadata.name.clone())),
                // A start in the project is refused for the same reason.
                Err(error) => warn!(project = %metadata.name, %error, "could not tell whether the project reads GitHub"),
            }
        }
        Ok(needed)
    }

    /// The repositories a convoy of project `project_ref` is admitted with, as they stand now.
    pub async fn snapshot_project_repositories(
        &self,
        namespace: &str,
        project_ref: &str,
        selected: Option<&[RepositoryKey]>,
    ) -> Result<Vec<ConvoyRepositorySpec>, RepositoriesNotReady> {
        project_ops::snapshot_named_project_repositories(
            &*self.kinds.projects,
            &*self.kinds.repositories,
            &*self.kinds.forges,
            &self.default_branch_lookups,
            namespace,
            project_ref,
            selected,
        )
        .await
    }

    /// Whether all that keeps project `project_ref` from admitting a convoy is default branches
    /// this home is still looking up.
    pub async fn awaits_default_branches(&self, namespace: &str, project_ref: &str, selected: Option<&[RepositoryKey]>) -> bool {
        self.snapshot_project_repositories(namespace, project_ref, selected)
            .await
            .is_err_and(|refusal| refusal.lacks == project_ops::Lack::Lookups)
    }

    /// Waits while [`Self::awaits_default_branches`]: woken by the repositories' records, which the
    /// branches are written on, and by the lookups that fail. No deadline ends it, as each lookup
    /// ends in one or the other.
    pub async fn default_branches_looked_up(&self, namespace: &str, project_ref: &str, selected: Option<&[RepositoryKey]>) {
        use futures::StreamExt;

        if !self.awaits_default_branches(namespace, project_ref, selected).await {
            return;
        }
        // Followed before the look that decides to wait, so nothing is missed between them.
        let mut failures = self.default_branch_lookups.changes();
        let Ok(mut records) = self.kinds.repositories.record_changes(namespace).await else { return };
        while self.awaits_default_branches(namespace, project_ref, selected).await {
            tracing::debug!(%project_ref, "a convoy waits for its repositories' default branches to be looked up");
            // An expired watch missed changes, which the next look reads.
            let followed = tokio::select! {
                change = records.next() => change.is_some(),
                failure = failures.next() => failure.is_some(),
            };
            if !followed {
                return;
            }
        }
    }
}

impl ConvoyAdmission {
    /// Resolve explicit continuation with fresh forge facts. Absence is allowed
    /// for branch-only work; terminal requests are never silently adopted.
    #[doc(hidden)]
    pub async fn resolve_continuation(
        &self,
        repositories: &[ConvoyRepositorySpec],
        continuation: &flotilla_protocol::ConvoyContinuation,
    ) -> Result<(RepositoryKey, String, Option<ResolvedConvoyChangeRequestAdmission>), String> {
        self.reads(self.kinds.clone()).resolve_continuation(repositories, continuation).await
    }

    #[doc(hidden)]
    pub async fn resolve_convoy_change_request_admission(
        &self,
        repository_keys: &[RepositoryKey],
        requested_id: &str,
    ) -> Result<ResolvedConvoyChangeRequestAdmission, String> {
        self.reads(self.kinds.clone()).resolve_convoy_change_request_admission(repository_keys, requested_id).await
    }

    pub async fn repository_change_request_candidates(
        &self,
        repository_keys: &[RepositoryKey],
    ) -> (Vec<(RepositoryKey, String, Arc<dyn ChangeRequestTracker>)>, Vec<String>) {
        let namespace = self.provisioning_namespace().await;
        let repositories = match self
            .kinds
            .repositories
            .query(&namespace, &StoreQuery::names(repository_keys.iter().map(ToString::to_string), true))
            .await
        {
            Ok(repositories) => repositories,
            Err(error) => return (Vec::new(), vec![error.to_string()]),
        };
        let mut snapshot = ViewSnapshot::new(Some(self.home.clone()));
        if let Err(error) = snapshot.insert::<Repository>(&namespace, ReadResourceList { items: repositories }) {
            return (Vec::new(), vec![error.to_string()]);
        }
        self.reads(AdmissionKinds::of_snapshot(&snapshot, Arc::clone(&self.kinds.crews)))
            .repository_change_request_candidates(repository_keys, false)
            .await
    }

    pub async fn resolve_convoy_change_request(
        &self,
        repository_keys: &[RepositoryKey],
        branch: &str,
        change_request_id: Option<&str>,
    ) -> Result<Option<ConvoyChangeRequest>, String> {
        match change_request_id {
            Some(id) => self.resolve_bound_convoy_change_request(repository_keys, id).await,
            None => self.branch_change_request(repository_keys, branch).await,
        }
    }

    async fn resolve_bound_convoy_change_request(
        &self,
        repository_keys: &[RepositoryKey],
        id: &str,
    ) -> Result<Option<ConvoyChangeRequest>, String> {
        let namespace = self.provisioning_namespace().await;
        let reads = self.change_request_read_inventory(&namespace, repository_keys, id).await?;
        self.resolve_bound_convoy_change_request_from_inventory(&reads, &namespace, repository_keys, id).await
    }

    async fn resolve_bound_convoy_change_request_from_inventory(
        &self,
        reads: &AdmissionKinds,
        namespace: &str,
        repository_keys: &[RepositoryKey],
        id: &str,
    ) -> Result<Option<ConvoyChangeRequest>, String> {
        if let Some(change_request) =
            self.resolve_observed_convoy_change_request_from_inventory(reads, namespace, repository_keys, id).await?
        {
            return Ok(Some(change_request));
        }
        let forges = reads.forges.definitions(namespace).await.map_err(|error| error.to_string())?;
        let forges = forges.into_iter().map(|forge| forge.spec).collect::<Vec<_>>();
        let mut failures = Vec::new();
        for repository_key in repository_keys {
            let repository = match reads.repositories.get_read(namespace, &repository_key.to_string()).await {
                Ok(repository) => repository,
                Err(error) => {
                    failures.push(ObservationError::Failed(error.to_string()));
                    continue;
                }
            };
            let Some(remote) = repository.object.spec.live_remote() else { continue };
            let subject = id
                .parse::<u64>()
                .map_err(|_| format!("change request id `{id}` is not a numeric forge number"))
                .and_then(|number| remote_change_request_address(remote, number, &forges))
                .and_then(|address| ChangeRequestKey::new(namespace, address));
            let subject = match subject {
                Ok(subject) => subject,
                Err(error) => {
                    failures.push(ObservationError::Failed(error));
                    continue;
                }
            };
            match self.change_request_observation_source.observe(&subject).await {
                Ok(observation) => {
                    let status = match observation.state.value {
                        Some(ObservedChangeRequestState::Open) => flotilla_protocol::ChangeRequestStatus::Open,
                        Some(ObservedChangeRequestState::Draft) => flotilla_protocol::ChangeRequestStatus::Draft,
                        Some(ObservedChangeRequestState::Merged) => flotilla_protocol::ChangeRequestStatus::Merged,
                        Some(ObservedChangeRequestState::Closed) => flotilla_protocol::ChangeRequestStatus::Closed,
                        None => continue,
                    };
                    return Ok(Some(ConvoyChangeRequest { id: id.to_string(), status, repository_key: repository_key.clone() }));
                }
                Err(error) => failures.push(error),
            }
        }
        // Preserve classification until the final admission diagnostic, including
        // classified limits with no retry deadline. Display wording is not policy.
        if let Some(error) = failures.iter().find(|error| matches!(error, ObservationError::RateLimited { .. })) {
            return Err(error.to_string());
        }
        failures.into_iter().next().map_or(Ok(None), |error| Err(error.to_string()))
    }

    /// The first change request the forge observers recorded on `branch` across the repositories
    /// of `repository_keys`, in their order; with none, the first read that failed.
    async fn branch_change_request(&self, repository_keys: &[RepositoryKey], branch: &str) -> Result<Option<ConvoyChangeRequest>, String> {
        let namespace = self.provisioning_namespace().await;
        let mut failures = Vec::new();
        let mut seen = BTreeSet::new();
        for key in repository_keys {
            if !seen.insert(key.clone()) {
                continue;
            }
            match self.recorded_branch_change_request(&namespace, key, branch).await {
                Ok(Some(request)) => return Ok(Some(request)),
                Ok(None) => {}
                Err(error) => failures.push(error),
            }
        }
        failures.into_iter().next().map_or(Ok(None), Err)
    }

    /// Installs the forge observers' branch records with the engine (#3108).
    pub fn install_change_request_branches(
        &self,
        branches: Arc<dyn flotilla_resources::engine_records::ChangeRequestBranches>,
    ) -> Result<(), String> {
        self.change_request_branches.set(branches).map_err(|_| "the change request branch records are already installed".to_owned())
    }

    /// The newest change request the forge observers recorded merging from `branch` of repository
    /// `key`'s own repository (#3108). Their branch probes look the branch up on the forge; this
    /// reads only their records, from every home.
    async fn recorded_branch_change_request(
        &self,
        namespace: &str,
        key: &RepositoryKey,
        branch: &str,
    ) -> Result<Option<ConvoyChangeRequest>, String> {
        let branches = self.change_request_branches.get().ok_or("the change request branch records are not installed")?;
        let repository = self.kinds.repositories.get_read(namespace, &key.to_string()).await.map_err(|error| error.to_string())?;
        // A remote's host resolves through the Forge it names.
        let remotes = repository.object.spec.remotes();
        let forges = flotilla_store::forge_definitions_named(&*self.kinds.forges, namespace, remotes.iter().map(|remote| remote.as_str()))
            .await
            .map_err(|error| error.to_string())?;
        let forges = forges.into_iter().map(|forge| forge.spec).collect::<Vec<_>>();
        let address = remotes
            .iter()
            .find_map(|remote| flotilla_resources::address::repository_address(remote, &forges).ok())
            .ok_or_else(|| format!("repository {key} has no remote a Forge names"))?;
        let (service, scope) =
            flotilla_resources::address::stored_service_scope(&address).ok_or_else(|| format!("{address} names no forge repository"))?;
        let found = branches.on_branch(&service, &scope, branch).await?;
        Ok(found.into_iter().filter_map(|copy| Some((copy.number, copy.state?))).max_by_key(|(number, _)| *number).map(
            |(number, state)| ConvoyChangeRequest { id: number.to_string(), status: protocol_status(state), repository_key: key.clone() },
        ))
    }

    #[doc(hidden)]
    pub async fn resolve_observed_convoy_change_request(
        &self,
        repository_keys: &[RepositoryKey],
        change_request_id: Option<&str>,
    ) -> Result<Option<ConvoyChangeRequest>, String> {
        let Some(change_request_id) = change_request_id else { return Ok(None) };
        if change_request_id.parse::<u64>().is_err() {
            return Ok(None);
        }
        let namespace = self.provisioning_namespace().await;
        let reads = self.change_request_read_inventory(&namespace, repository_keys, change_request_id).await?;
        self.resolve_observed_convoy_change_request_from_inventory(&reads, &namespace, repository_keys, change_request_id).await
    }

    async fn change_request_read_inventory(
        &self,
        namespace: &str,
        repository_keys: &[RepositoryKey],
        id: &str,
    ) -> Result<AdmissionKinds, String> {
        let repositories = self
            .kinds
            .repositories
            .query(namespace, &StoreQuery::names(repository_keys.iter().map(ToString::to_string), true))
            .await
            .map_err(|error| error.to_string())?;
        // A remote's host resolves through the Forge it names.
        let remotes = repositories.iter().flat_map(|source| source.object.spec.remotes()).collect::<Vec<_>>();
        let forges = flotilla_store::forge_definitions_named(&*self.kinds.forges, namespace, remotes.iter().map(|remote| remote.as_str()))
            .await
            .map_err(|error| error.to_string())?;
        let forge_specs = forges.iter().map(|forge| forge.spec.clone()).collect::<Vec<_>>();
        let mut names = BTreeSet::new();
        if let Ok(number) = id.parse::<u64>() {
            for source in &repositories {
                names.extend(
                    source
                        .object
                        .spec
                        .live_remote()
                        .and_then(|remote| remote_change_request_address(remote, number, &forge_specs).ok())
                        .and_then(|address| record_name(&address)),
                );
            }
        }
        let observations =
            self.kinds.change_requests.query(namespace, &StoreQuery::names(names, true)).await.map_err(|error| error.to_string())?;
        let mut snapshot = RequestSnapshot::new(self.home.clone(), namespace);
        snapshot.insert::<Repository>(ReadResourceList { items: repositories })?;
        snapshot.insert::<ResourceChangeRequest>(ReadResourceList { items: observations })?;
        snapshot.insert_definitions::<Forge>(forges)?;
        snapshot.copy_unreadable(&*self.kinds.repositories).await?;
        snapshot.copy_unreadable(&*self.kinds.change_requests).await?;
        snapshot.copy_unreadable(&*self.kinds.forges).await?;
        Ok(AdmissionKinds::of_snapshot(&snapshot.finish(), Arc::clone(&self.kinds.crews)))
    }

    async fn resolve_observed_convoy_change_request_from_inventory(
        &self,
        reads: &AdmissionKinds,
        namespace: &str,
        repository_keys: &[RepositoryKey],
        change_request_id: &str,
    ) -> Result<Option<ConvoyChangeRequest>, String> {
        let Ok(number) = change_request_id.parse::<u64>() else { return Ok(None) };
        let forges = reads.forges.definitions(namespace).await.map_err(|error| error.to_string())?;
        let forges = forges.into_iter().map(|forge| forge.spec).collect::<Vec<_>>();

        for repository_key in repository_keys {
            let repository = match reads.repositories.get_read(namespace, &repository_key.to_string()).await {
                Ok(repository) => repository,
                Err(ResourceError::NotFound { .. }) => continue,
                Err(error) => return Err(error.to_string()),
            };
            let Some(live_remote) = repository.object.spec.live_remote() else {
                continue;
            };
            // A remote no Forge declares names no change request record.
            let Some(name) = remote_change_request_address(live_remote, number, &forges).ok().and_then(|address| record_name(&address))
            else {
                continue;
            };
            let observation = match reads.change_requests.get_read(namespace, &name).await {
                Ok(observation) => observation,
                Err(ResourceError::NotFound { .. }) => continue,
                Err(error) => return Err(error.to_string()),
            };
            let Some(state) = observation.object.status.as_ref().and_then(|status| status.state.value) else { continue };
            let status = protocol_status(state);
            return Ok(Some(ConvoyChangeRequest { id: change_request_id.to_string(), status, repository_key: repository_key.clone() }));
        }
        Ok(None)
    }
}

fn protocol_status(state: ObservedChangeRequestState) -> flotilla_protocol::ChangeRequestStatus {
    match state {
        ObservedChangeRequestState::Open => flotilla_protocol::ChangeRequestStatus::Open,
        ObservedChangeRequestState::Draft => flotilla_protocol::ChangeRequestStatus::Draft,
        ObservedChangeRequestState::Merged => flotilla_protocol::ChangeRequestStatus::Merged,
        ObservedChangeRequestState::Closed => flotilla_protocol::ChangeRequestStatus::Closed,
    }
}

impl ConvoyAdmission {
    pub async fn prepare_convoy_admission(
        &self,
        namespace: &str,
        intent: &flotilla_protocol::ConvoyStartIntent,
    ) -> Result<PreparedConvoyAdmission, String> {
        self.prepare_convoy_admission_with_preferences(namespace, intent, None).await
    }

    /// The harness adapters the project's default workflow's agent roles
    /// resolve to, through the same cascade and workflow lookup admission
    /// uses (`flotilla image check` without `--agent`).
    pub async fn default_workflow_harness_adapters(
        &self,
        namespace: &str,
        project_ref: &str,
        project: &ProjectSpec,
    ) -> Result<BTreeSet<String>, String> {
        let intent =
            flotilla_protocol::ConvoyStartIntent::builder().project_ref(project_ref.to_string()).namespace(namespace.to_string()).build();
        let (workflow_ref, workflow) = self
            .reads(self.kinds.clone())
            .load_placement_workflow(
                &PlacementContext {
                    namespace,
                    project_ref,
                    repositories: &[],
                    adopted: &BTreeMap::new(),
                    intent: &intent,
                    github: GithubAccess::AsGranted,
                    purpose: PlacementPurpose::Routing,
                },
                project,
                &[],
            )
            .await?;
        flotilla_agent::adapter::required_agent_adapters(
            workflow
                .roles
                .iter()
                .chain(workflow.vessels.iter().flat_map(|vessel| &vessel.crew))
                .filter(|crew| matches!(crew.source, CrewSource::Agent { .. })),
        )
        .map_err(|error| format!("workflow `{workflow_ref}`: {error}"))
    }

    #[doc(hidden)]
    pub async fn resolve_workflow(
        &self,
        namespace: &str,
        project_ref: &str,
        project: &ProjectSpec,
        repositories: &[ConvoyRepositorySpec],
        intent: &flotilla_protocol::ConvoyStartIntent,
    ) -> Result<(String, WorkflowTemplateSpec), String> {
        self.reads(self.kinds.clone()).resolve_workflow(namespace, project_ref, project, repositories, intent, &[]).await
    }

    #[doc(hidden)]
    pub async fn compose_convoy_needs(
        &self,
        namespace: &str,
        project: &ProjectSpec,
        issues: &[ConvoyIssue],
        intent: &flotilla_protocol::ConvoyStartIntent,
        workflow: &mut WorkflowTemplateSpec,
    ) -> Result<BTreeSet<CapabilityNeed>, String> {
        self.reads(self.kinds.clone()).compose_convoy_needs(namespace, project, issues, intent, workflow).await
    }

    #[doc(hidden)]
    pub async fn resolve_capability_placement(
        &self,
        namespace: &str,
        project_ref: &str,
        repositories: &[ConvoyRepositorySpec],
        workflow: &WorkflowTemplateSpec,
        needs: &BTreeSet<CapabilityNeed>,
        intent: &flotilla_protocol::ConvoyStartIntent,
    ) -> Result<(PlacementResolution, Vec<String>), String> {
        self.decide_capability_placement(
            &PlacementContext {
                namespace,
                project_ref,
                repositories,
                adopted: &BTreeMap::new(),
                intent,
                github: GithubAccess::AsGranted,
                purpose: PlacementPurpose::Admission,
            },
            workflow,
            needs,
        )
        .await
    }

    async fn decide_capability_placement(
        &self,
        context: &PlacementContext<'_>,
        workflow: &WorkflowTemplateSpec,
        needs: &BTreeSet<CapabilityNeed>,
    ) -> Result<(PlacementResolution, Vec<String>), String> {
        self.reads(self.kinds.clone()).decide_capability_placement(context, workflow, needs).await
    }

    pub async fn prepare_convoy_admission_with_preferences(
        &self,
        namespace: &str,
        intent: &flotilla_protocol::ConvoyStartIntent,
        repositories: Option<&[RepositoryKey]>,
    ) -> Result<PreparedConvoyAdmission, String> {
        let mut reads = AdmissionReadContext::load(self, namespace, intent, repositories, false).await?;
        reads.prepare_convoy_admission_with_preferences(namespace, intent, repositories).await
    }

    /// What a start of `intent` would use now, where each value comes from, and what it would
    /// refuse, worked out by the start's own resolution stopped before anything is reserved,
    /// drawn or written. It reads no forge, asks no model and waits for nothing; what that leaves
    /// unchecked it lists.
    pub async fn preview_convoy_start(
        &self,
        namespace: &str,
        intent: &flotilla_protocol::ConvoyStartIntent,
    ) -> flotilla_protocol::ConvoyPreview {
        let projects = flotilla_store::read_definition_catalog(&*self.kinds.projects, namespace).await.unwrap_or_default();
        let mut project_source = SourceKind::Request;
        let mut named = intent.clone();
        if named.project_ref.is_empty() {
            project_source = SourceKind::Unset;
            if let Some(fleet) = fleet_designations(&*self.kinds.designations, namespace).await.unwrap_or_default().first() {
                named.project_ref.clone_from(&fleet.spec.project);
                project_source = SourceKind::Fleet;
            }
        }
        let intent = &named;
        let (log, notes, prepared) = self.resolve_preview(namespace, intent, None).await;
        let mut accounts = None;
        let mut open = Vec::new();
        match &prepared {
            Ok(admission) => {
                accounts = Some(self.preview_accounts(namespace, intent, admission).await);
                open = self.judge_open_harnesses(namespace, intent, &log, admission).await;
            }
            // Resolved without its account pins, a start they refuse still shows the accounts there are.
            Err(_) if !intent.account_pins.is_empty() => {
                let unpinned = ConvoyStartIntent { account_pins: Vec::new(), ..intent.clone() };
                if let (_, _, Ok(admission)) = self.resolve_preview(namespace, &unpinned, None).await {
                    accounts = Some(self.preview_accounts(namespace, intent, &admission).await);
                }
            }
            Err(_) => {}
        }
        let clashes = self.judge_machine_choices(namespace, intent, &log).await;
        crate::preview::document(crate::preview::Resolved {
            intent,
            project_source,
            projects: &projects,
            log,
            notes,
            prepared: prepared.as_ref(),
            accounts,
            templates: &*self.kinds.workflow_templates,
            namespace,
            open,
            clashes,
        })
        .await
    }

    /// One preview's resolution of `intent`, its draw for a role settled on a harness when
    /// `supposed` names one: what it kept, its notes, and the start it prepared or the refusal.
    fn resolve_preview<'a>(
        &'a self,
        namespace: &'a str,
        intent: &'a ConvoyStartIntent,
        supposed: Option<(&'a str, &'a str)>,
    ) -> futures::future::BoxFuture<'a, (PreviewLog, Vec<String>, Result<PreparedConvoyAdmission, String>)> {
        // Boxed: a preview resolves its start several times over, and each is a deep future.
        Box::pin(async move {
            let mut reads = match AdmissionReadContext::load(self, namespace, intent, None, true).await {
                Ok(reads) => reads,
                Err(reason) => return (PreviewLog::default(), Vec::new(), Err(reason)),
            };
            reads.with_preview(|log| {
                log.stage(crate::preview::Stage::Workflow);
                if let Some((role, harness)) = supposed {
                    log.suppose(role, harness);
                }
            });
            let prepared = reads.prepare_convoy_admission_with_preferences(namespace, intent, None).await;
            let notes = reads.notes.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
            let log = reads.preview.expect("a preview's resolution keeps its log");
            (log.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner()), notes, prepared)
        })
    }

    /// Which machines and agents do not go together, among what the request chose: each machine
    /// the chosen agents rule out, and each harness the chosen machine rules out, told by the same
    /// resolution made without the choice, or with the other one.
    async fn judge_machine_choices(&self, namespace: &str, intent: &ConvoyStartIntent, log: &PreviewLog) -> MachineClashes {
        let mut clashes = MachineClashes::default();
        let unplaced = ConvoyStartIntent { placement_policy: None, escalation_reason: None, ..intent.clone() };
        let machines = log.all_machines();
        let refused: Vec<(&String, &String)> =
            machines.iter().filter_map(|(kind, machine)| Some((kind, machine.refused.as_ref()?))).collect();
        // The harnesses alone first: with one freed, the chosen model may still run elsewhere.
        for freed in [["harness", ""], ["harness", "model"]] {
            let chosen = |field: &str, choice: &AgentOverride| match field {
                "harness" => choice.adapter.is_some(),
                "model" => choice.model.is_some(),
                _ => false,
            };
            let names: Vec<(&str, &str)> = freed
                .iter()
                .flat_map(|field| {
                    intent.agent_overrides.iter().filter(|choice| chosen(field, choice)).map(|choice| (*field, &*choice.capability))
                })
                .collect();
            if refused.iter().all(|(kind, _)| clashes.machines.contains_key(*kind)) || names.is_empty() {
                continue;
            }
            let mut without = unplaced.clone();
            for choice in &mut without.agent_overrides {
                choice.adapter = None;
                choice.shape = None;
                if freed.contains(&"model") {
                    choice.model = None;
                }
            }
            without.agent_overrides.retain(|choice| choice.model.is_some());
            let (freed_log, _, _) = self.resolve_preview(namespace, &without, None).await;
            let freed_machines = freed_log.all_machines();
            for (kind, reason) in &refused {
                if freed_machines.get(*kind).is_some_and(|machine| machine.refused.is_none()) && !clashes.machines.contains_key(*kind) {
                    let named = names.iter().map(|(field, capability)| (field.to_string(), capability.to_string())).collect();
                    clashes.machines.insert((*kind).clone(), (named, (*reason).clone()));
                }
            }
        }
        if let Some(pinned) = intent.placement_policy.as_deref() {
            for (capability, harness) in log.harness_choices(intent) {
                let mut with = unplaced.clone();
                match with.agent_overrides.iter_mut().find(|choice| choice.capability == capability) {
                    Some(choice) => {
                        choice.adapter = Some(harness.clone());
                        choice.shape = None;
                    }
                    None => with.agent_overrides.push(AgentOverride {
                        capability: capability.clone(),
                        adapter: Some(harness.clone()),
                        model: None,
                        shape: None,
                    }),
                }
                let (with_log, _, _) = self.resolve_preview(namespace, &with, None).await;
                if let Some(reason) = with_log.all_machines().remove(pinned).and_then(|machine| machine.refused) {
                    clashes.harnesses.insert((capability, harness), reason);
                }
            }
        }
        clashes
    }

    /// Each harness the preview's draw left open, judged by the same resolution settled on it: a
    /// start that drew it may be refused, or placed elsewhere, where the likeliest is not.
    async fn judge_open_harnesses(
        &self,
        namespace: &str,
        intent: &flotilla_protocol::ConvoyStartIntent,
        log: &crate::preview::PreviewLog,
        admission: &PreparedConvoyAdmission,
    ) -> Vec<crate::preview::OpenHarness> {
        let placed = |admission: &PreparedConvoyAdmission| {
            admission
                .placement_decision
                .as_ref()
                .or(admission.vessel_placements.values().next().map(|(_, decision)| decision))
                .map(|decision| decision.kind.clone())
        };
        let mut open = log.open_harnesses(&admission.workflow);
        for harness in &mut open {
            let supposed = Some((&*harness.role, &*harness.harness));
            let (_, _, other) = self.resolve_preview(namespace, intent, supposed).await;
            harness.outcome = other.map(|other| Some(placed(&other)).filter(|other| *other != placed(admission)).flatten());
        }
        open
    }

    pub async fn admit_convoy_start(
        &self,
        namespace: &str,
        intent: &flotilla_protocol::ConvoyStartIntent,
    ) -> Result<(String, String, Option<ConvoyNaming>, Vec<String>), String> {
        // A start keyed by an invocation reserves under a name the invocation fixes, and a repeat
        // answers with the launch the first admitted, admitting nothing (#4968).
        let keyed = match intent.invocation.as_deref().filter(|invocation| !invocation.is_empty()) {
            Some(invocation) => {
                let launch_of = convoy_invocation_record_name(namespace, &intent.project_ref, invocation);
                let lock = self.invocation_lock(&launch_of).lock_owned();
                Some((placement_wait::told(lock, "the first start of this invocation").await?, launch_of))
            }
            None => None,
        };
        if let Some((_, launch_of)) = &keyed {
            if let Some(existing) = self.invoked_launch(&intent.project_ref, launch_of)? {
                let address = convoy_address(existing.role(), &existing.project);
                return Ok((existing.name, address, None, Vec::new()));
            }
        }
        let mut admission = self.prepare_convoy_admission(namespace, intent).await?;
        let launch_of = keyed.as_ref().map_or_else(convoy_record_name, |(_, launch_of)| launch_of.clone());
        admission.name = self.reserve_launch(&launch_of).await?;
        let bindings = self
            .choose_account_bindings(
                namespace,
                &admission.name,
                &admission.spec,
                &admission.workflow,
                AdmittedPlacements {
                    vessels: &admission.vessel_placements,
                    convoy: admission.placement_kind.as_ref().zip(admission.placement_decision.as_ref()),
                },
                &intent.account_pins,
            )
            .await?;
        self.create_convoy_with_workflow_snapshot(
            namespace,
            &admission.name,
            ConvoySnapshotBundle {
                evidence: &admission.evidence,
                spec: &admission.spec,
                workflow: &admission.workflow,
                placement: admission.placement_kind.as_ref(),
                placement_decision: admission.placement_decision,
                vessel_placements: Some(&admission.vessel_placements),
                image_builds: &admission.image_builds,
                adopted_checkout: None,
                naming: admission.naming.clone(),
                standing: None,
            },
            &bindings.pending,
        )
        .await?;
        self.keep_decisions(&admission.name, admission.agent_decisions.as_ref(), &bindings);
        let address = convoy_address(&admission.spec.role, &admission.spec.project_ref);
        let warnings = admission.spec.issues().flat_map(|issue| issue.placement_needs().1).chain(admission.notes).collect();
        Ok((admission.name, address, admission.naming, warnings))
    }

    pub fn admission_free_space_floor_bytes(&self) -> Result<u64, String> {
        let floor_gib = self.config.load_daemon_config()?.admission.free_space_floor_gib;
        crate::admission::free_space_floor_bytes(floor_gib)
    }

    /// A convoy's own snapshot of `kind`, at its own origin: one shared with another convoy would
    /// be released by whichever convoy ended first, and its change names the one Convoy it was
    /// frozen for.
    fn snapshot_name(&self, kind: &str, convoy: &str, spec: impl serde::Serialize) -> Result<String, String> {
        let root = &self.home;
        let spec = serde_json::to_value(spec).map_err(|error| error.to_string())?;
        prepared_snapshot_name(kind, &serde_json::json!({ "origin": root, "convoy": convoy, "spec": spec }))
    }

    fn placement_snapshot_name(&self, convoy: &str, spec: &FulfilmentKindSpec) -> Result<String, String> {
        self.snapshot_name("placement", convoy, spec)
    }

    /// The names of the snapshots convoy `name` admitted so is written with.
    fn snapshots_of(
        &self,
        name: &str,
        workflow: &WorkflowTemplateSpec,
        placement: Option<&FulfilmentKindSpec>,
        vessel_placements: Option<&BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>>,
    ) -> Result<PreparedSnapshots, String> {
        let placements = placement.into_iter().chain(vessel_placements.into_iter().flat_map(BTreeMap::values).map(|(kind, _)| kind));
        Ok(PreparedSnapshots {
            workflows: BTreeSet::from([self.snapshot_name("workflow", name, workflow)?]),
            placements: placements.map(|kind| self.placement_snapshot_name(name, kind)).collect::<Result<_, _>>()?,
        })
    }

    /// The snapshots this home's convoy `name` runs by; none where it holds no such convoy.
    fn held_snapshots(&self, name: &str) -> Result<PreparedSnapshots, String> {
        let convoy = self.kinds.crews.convoys()?.get(name, None)?;
        Ok(convoy.and_then(|convoy| convoy.admission.as_ref().map(|admission| PreparedSnapshots::of(admission))).unwrap_or_default())
    }

    /// Releases those of `snapshots`, `convoy`'s own, that it does not run by now. One it could not
    /// release is left behind, and said.
    async fn release_unheld(&self, namespace: &str, convoy: &str, snapshots: PreparedSnapshots, replaced: PreparedSnapshots) {
        let collector = PreparedSnapshotGarbageCollector::new(
            Arc::clone(&self.kinds.workflow_templates) as Arc<dyn KindKeyed<WorkflowTemplate>>,
            Arc::clone(&self.kinds.fulfilment_kinds) as Arc<dyn KindKeyed<FulfilmentKind>>,
            namespace,
        );
        let released = match self.held_snapshots(convoy) {
            Ok(held) => collector.release(convoy, &snapshots.with(replaced, &held)).await.map(drop).map_err(|error| error.to_string()),
            Err(error) => Err(error),
        };
        if let Err(error) = released {
            warn!(%convoy, %error, "could not release the prepared snapshots a convoy does not run by");
        }
    }

    async fn write_placement_snapshot(&self, namespace: &str, convoy: &str, spec: &FulfilmentKindSpec) -> Result<String, String> {
        let name = self.placement_snapshot_name(convoy, spec)?;
        ensure_prepared_placement_snapshot(&*self.kinds.fulfilment_kinds, namespace, &name, convoy, spec).await?;
        Ok(name)
    }

    /// Admits launch `name` as `bundle` froze it, its requesters' account `bindings` opening in
    /// the launch's own write (#5052).
    async fn create_convoy_with_workflow_snapshot(
        &self,
        namespace: &str,
        name: &str,
        bundle: ConvoySnapshotBundle<'_>,
        bindings: &[PendingBinding],
    ) -> Result<(), String> {
        self.write_launch(namespace, name, bundle, LaunchCommit::Admit, bindings).await.map(|_| ())
    }

    /// Writes what admission froze for launch `name` (its briefs, workflow and placement
    /// snapshots, image builds) and commits it as `commit` says: admitted as a reserved launch, an
    /// open standing convoy's crew started (#5633), or its crew relaunched in place under its
    /// configuration (#4957), which returns the crew launches it started. Either way the account `bindings` admission chose commit in
    /// that same write (#5052): the home's binding pass, woken by the launch, never finds its
    /// requesters unbound and draws over them. The snapshots of a launch never admitted are
    /// released, as are those a relaunch replaces, or a refused one wrote: its convoy's teardown
    /// knows only those it runs by.
    async fn write_launch(
        &self,
        namespace: &str,
        name: &str,
        bundle: ConvoySnapshotBundle<'_>,
        commit: LaunchCommit<'_>,
        bindings: &[PendingBinding],
    ) -> Result<Vec<String>, String> {
        let ConvoySnapshotBundle {
            spec,
            workflow,
            placement,
            placement_decision,
            vessel_placements,
            image_builds,
            adopted_checkout,
            naming,
            standing,
            evidence,
        } = bundle;
        let (_, generation) = split_launch(name).ok_or_else(|| format!("`{name}` names no reserved launch"))?;
        let workflow_snapshot = admitted_snapshot(name, namespace, spec, workflow).map_err(|refusal| match refusal {
            SnapshotRefusal::Invalid(errors) => format!("workflow `{}` is invalid: {errors:?}", spec.workflow_ref),
            SnapshotRefusal::MissingInput(input) => format!("workflow `{}` input `{input}` has no value", spec.workflow_ref),
        })?;
        let document = AdmissionDocument {
            placement_decision,
            naming,
            standing: standing.cloned(),
            adopted_checkout: adopted_checkout.cloned(),
            provenance: standing.map(ensured_from).unwrap_or_default(),
            ..AdmissionDocument::of(name, spec, workflow_snapshot)
        };
        let mut convoy =
            ConvoyRecord::admitting(name, &self.home.to_string(), ConvoySpec { generation, ..spec.clone() }, document, self.clock.now())?;
        let brief_artifacts = self.write_briefs(namespace, &convoy, workflow, Some(evidence)).await?;
        let written = self.snapshots_of(name, workflow, placement, vessel_placements)?;
        let replaced = match commit {
            LaunchCommit::Admit | LaunchCommit::Start { .. } => PreparedSnapshots::default(),
            LaunchCommit::Relaunch { .. } => self.held_snapshots(name)?,
        };
        let result = async {
            let workflow_name = self.snapshot_name("workflow", name, workflow)?;
            ensure_prepared_workflow_snapshot(&*self.kinds.workflow_templates, namespace, &workflow_name, name, workflow).await?;
            let placement_snapshot = match placement {
                Some(placement) => Some(self.write_placement_snapshot(namespace, name, placement).await?),
                None => None,
            };
            let vessel_placements = match vessel_placements {
                Some(vessel_placements) => self.write_vessel_placements(namespace, name, vessel_placements).await?,
                None => BTreeMap::new(),
            };
            if let Some(admission) = convoy.admission_mut() {
                admission.brief_artifacts = brief_artifacts;
                admission.workflow_template = Some(workflow_name);
                admission.placement_snapshot = placement_snapshot;
                admission.vessel_placements = vessel_placements;
            }
            let created = crate::image_build::demand_planned_builds(Arc::clone(&self.lifecycle_reads), image_builds).await?;
            let result = match commit {
                LaunchCommit::Admit => self.convoys.admit_reserved(&convoy, bindings).await.map(|()| Vec::new()),
                LaunchCommit::Start { convoy: open } => self.convoys.start(open, &convoy, bindings).await.map(|()| Vec::new()),
                LaunchCommit::Relaunch { reason } => {
                    let works: Vec<String> = workflow.vessels.iter().map(|vessel| vessel.name.clone()).collect();
                    let cause = flotilla_resources::convoy::engine::RelaunchCause::Roll;
                    self.convoys.relaunch(&convoy, &works, cause, reason, Some(&convoy), bindings).await
                }
            };
            if result.is_err() {
                crate::image_build::withdraw_demanded_builds(Arc::clone(&self.lifecycle_reads), &created).await;
            }
            result
        }
        .await;
        if result.is_err() || matches!(commit, LaunchCommit::Relaunch { .. }) {
            self.release_unheld(namespace, name, written, replaced).await;
        }
        result
    }

    /// Reserves the next launch of `launch_of` on the engine. The launch's name keys everything
    /// admission writes for it; a reservation never admitted is a gap in the launch numbers.
    /// The lock serializing starts keyed by `launch_of`'s invocation on this home.
    fn invocation_lock(&self, launch_of: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.invocations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(launch_of).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(launch_of.to_owned(), Arc::downgrade(&lock));
        lock
    }

    /// The launch of `launch_of` this home admitted, if any: a repeat of an invocation's start.
    /// A launch reserved by an attempt that was then refused was never created, so it is no
    /// answer, and the repeat admits afresh.
    fn invoked_launch(&self, project: &str, launch_of: &str) -> Result<Option<ConvoyRecord>, String> {
        let convoys = self.kinds.crews.convoys()?;
        let mut launches = convoys.launches_of(launch_of, project)?.records;
        launches.retain(|launch| launch.home == convoys.home());
        Ok(launches.into_iter().min_by_key(|launch| launch.launch))
    }

    pub async fn reserve_launch(&self, launch_of: &str) -> Result<String, String> {
        self.convoys.reserve(launch_of).await
    }

    async fn load_brief_definitions(
        &self,
        namespace: &str,
        repositories: &[ConvoyRepositorySpec],
        workflow: &WorkflowTemplateSpec,
    ) -> Result<AdmissionKinds, String> {
        use flotilla_resources::{CrewDefaults, FleetDesignation};
        if self.brief_artifact_writer.read().await.is_none()
            || !workflow.vessels.iter().flat_map(|vessel| &vessel.crew).any(|crew| matches!(crew.source, CrewSource::Agent { .. }))
        {
            return Ok(AdmissionKinds::of_snapshot(&ViewSnapshot::default(), Arc::clone(&self.kinds.crews)));
        }
        let mut snapshot = RequestSnapshot::new(self.home.clone(), namespace);
        let names = repositories
            .iter()
            .map(|repository| repository.repo_ref.to_string())
            .chain(workflow.vessels.iter().flat_map(|vessel| vessel.repository_refs.iter().flatten().map(ToString::to_string)));
        snapshot.insert::<Repository>(ReadResourceList {
            items: self.kinds.repositories.query(namespace, &StoreQuery::names(names, false)).await.map_err(|error| error.to_string())?,
        })?;
        // Every graph/default layer participates in cascade/topic refusal.
        snapshot.insert_definitions::<Project>(flotilla_store::read_definition_catalog(&*self.kinds.projects, namespace).await?)?;
        snapshot
            .insert_definitions::<CrewDefaults>(flotilla_store::read_definition_catalog(&*self.kinds.crew_defaults, namespace).await?)?;
        snapshot.insert_definitions::<FleetDesignation>(fleet_designations(&*self.kinds.designations, namespace).await?)?;
        snapshot.copy_unreadable(&*self.kinds.repositories).await?;
        snapshot.copy_unreadable(&*self.kinds.projects).await?;
        snapshot.copy_unreadable(&*self.kinds.crew_defaults).await?;
        snapshot.copy_unreadable(&*self.kinds.designations).await?;
        Ok(AdmissionKinds::of_snapshot(&snapshot.finish(), Arc::clone(&self.kinds.crews)))
    }

    /// Writes the brief artifacts of `convoy`'s crews, seated as `workflow` declares; whether it has
    /// any, which it has only where briefs are written.
    pub async fn write_admission_briefs(
        &self,
        namespace: &str,
        convoy: &ConvoyRecord,
        workflow: &WorkflowTemplateSpec,
    ) -> Result<bool, String> {
        self.write_briefs(namespace, convoy, workflow, None).await
    }

    /// [`Self::write_admission_briefs`], from the `definitions` an admission read, or read now.
    async fn write_briefs(
        &self,
        namespace: &str,
        convoy: &ConvoyRecord,
        workflow: &WorkflowTemplateSpec,
        definitions: Option<&AdmissionKinds>,
    ) -> Result<bool, String> {
        let (name, project) = (convoy.name.as_str(), convoy.project.as_str());
        let Some(admission) = convoy.admission.as_deref() else { return Ok(false) };
        let Some(writer) = self.brief_artifact_writer.read().await.clone() else { return Ok(false) };
        // Admission brief addresses use (convoy, role, "brief", convoy). Role
        // reuse across vessels would replace a different vessel's body.
        let mut agent_roles = BTreeMap::<&str, &str>::new();
        for vessel in &workflow.vessels {
            for process in &vessel.crew {
                if matches!(process.source, CrewSource::Agent { .. }) {
                    if let Some(previous) = agent_roles.insert(&process.role, &vessel.name) {
                        return Err(format!(
                            "agent role `{}` occurs in vessels `{previous}` and `{}`; brief artifact addresses require convoy-wide unique roles",
                            process.role, vessel.name
                        ));
                    }
                }
            }
        }
        if agent_roles.is_empty() {
            return Ok(true);
        }
        let loaded;
        let reads = match definitions {
            Some(definitions) => definitions,
            None => {
                loaded = self.load_brief_definitions(namespace, &admission.repositories, workflow).await?;
                &loaded
            }
        };
        let books = CrewAddressBooks::load(self.kinds.crews.as_ref(), &reads.cascade_catalog(), namespace, project)
            .await
            .map_err(|error| error.to_string())?;
        let templates = CrewBriefTemplateResolver::with_config_dir(self.config.base_path().as_path());
        let local_checkouts = crate::repository_addressing::local_checkouts_with_lifecycle_reads(
            &self.discovered_checkouts,
            namespace,
            self.environments.local_host_id().as_str(),
            self.lifecycle_reads.as_ref(),
        )
        .await?;
        for requirement in &workflow.vessels {
            let repository_refs = requirement
                .repository_refs
                .clone()
                .unwrap_or_else(|| admission.repositories.iter().map(|repository| repository.repo_ref.clone()).collect::<Vec<_>>());
            let mut fork_stance = false;
            let mut roots = Vec::new();
            for repository_ref in &repository_refs {
                let mut source_roots = local_checkouts
                    .iter()
                    .filter(|checkout| checkout.spec.repo_ref() == repository_ref)
                    .filter_map(|checkout| checkout_path(checkout).map(PathBuf::from))
                    .collect::<Vec<_>>();
                source_roots.sort();
                roots.extend(source_roots);
                if let Ok(repository) = reads.repositories.get(namespace, &repository_ref.to_string()).await {
                    fork_stance |= repository.spec.is_fork();
                }
                if let Some(checkout_ref) = admission.adopted_checkout_refs.get(repository_ref) {
                    // The adopted checkout, as admission found it or as the engine holds it.
                    let path = match admission.adopted_checkout.as_ref().filter(|adopted| &adopted.repo_ref == repository_ref) {
                        Some(adopted) => Some(adopted.path.clone()),
                        None => self
                            .lifecycle_reads
                            .checkouts()
                            .and_then(|checkouts| checkouts.get(checkout_ref, None))
                            .ok()
                            .flatten()
                            .and_then(|record| record.path().map(str::to_owned)),
                    };
                    roots.extend(path.map(PathBuf::from));
                }
            }
            roots.sort();
            roots.dedup();
            let members = flotilla_agent::adapter::seat_members(Some(requirement), &requirement.name, &workflow.vessels, &|index, _| {
                requirement.starts_eagerly(index)
            });
            for process in &requirement.crew {
                let CrewSource::Agent { prompt, brief_template, .. } = &process.source else { continue };
                // A whole prompt says where its crew was placed, so it is rendered as the crew is seated.
                if BriefShape::of_template(brief_template.as_deref()) == BriefShape::Whole {
                    continue;
                }
                let mut options =
                    templates.render_options_with_fork_stance(brief_template.as_deref(), Some(project), roots.clone(), fork_stance);
                options.apply_cascade(workflow.cascade.as_deref(), &process.role);
                options.has_credential_scope = !requirement.credential_scopes.is_empty();
                let context = TerminalCrewContext {
                    namespace: namespace.to_string(),
                    convoy: name.to_string(),
                    vessel_ref: format!("{name}-{}", requirement.name),
                };
                let address = flotilla_resources::crew_role_address(project, name, &requirement.name, &process.role);
                let mut book = books.of(&address).map_err(|error| error.to_string())?;
                for peer_vessel in &workflow.vessels {
                    for peer in &peer_vessel.crew {
                        let peer_address = flotilla_resources::crew_role_address(project, name, &peer_vessel.name, &peer.role);
                        if peer_address != address {
                            book.contacts.push(flotilla_messaging::RoleContact {
                                address: peer_address,
                                relation: flotilla_resources::MessageRelation::Peer,
                                project: project.into(),
                                terminal: None,
                            });
                        }
                    }
                }
                book.contacts.sort_by(|a, b| a.address.cmp(&b.address));
                book.contacts.dedup_by(|a, b| a.address == b.address);
                let brief = flotilla_agent::adapter::SeatBrief {
                    convoy,
                    context: &context,
                    vessel: &requirement.name,
                    role: &process.role,
                    prompt: prompt.as_deref(),
                    members: &members,
                    options: &options,
                    repository_refs: &repository_refs,
                    credential_scopes: &requirement.credential_scopes,
                    work_dir: None,
                    place: None,
                }
                .render(&book)?;
                writer.put_brief(namespace, name, &process.role, name, brief.content.as_bytes(), options.charter_commit.as_deref()).await?;
            }
        }
        Ok(true)
    }

    /// Writes the placement snapshot of each vessel of `placements`; returns its pin.
    async fn write_vessel_placements(
        &self,
        namespace: &str,
        convoy: &str,
        placements: &BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>,
    ) -> Result<BTreeMap<String, VesselPlacementPin>, String> {
        let mut pins = BTreeMap::new();
        for (vessel, (kind, decision)) in placements {
            let name = self.write_placement_snapshot(namespace, convoy, kind).await?;
            pins.insert(vessel.clone(), VesselPlacementPin { kind_ref: name, decision: decision.clone() });
        }
        Ok(pins)
    }

    /// Freeze each vessel's composed image for a ConvoyCreate placement. The
    /// returned per-vessel pins are non-empty only when vessels resolve to
    /// different images.
    pub async fn join_convoy_placement_builds(
        &self,
        namespace: &str,
        project_ref: &str,
        workflow: &WorkflowTemplateSpec,
        placement: &mut PlacementResolution,
        decision: Option<&PlacementDecision>,
    ) -> Result<(BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>, Vec<crate::image_build::PlannedImageBuild>), String> {
        let joiner = PlacementBuildJoiner { kinds: &self.kinds, capabilities: &self.discovery.capabilities };
        let (images, builds) = joiner.compose_placement_images(namespace, project_ref, workflow, placement).await?;
        Ok((apply_vessel_images(placement, images, decision)?, builds))
    }

    /// `convoy create`'s placement: the capability path over the workflow's own needs. Its pin
    /// is the operator's explicit choice, so it needs no further escalation reason.
    #[allow(clippy::too_many_arguments)]
    pub async fn resolve_created_convoy_placement(
        &self,
        namespace: &str,
        project_ref: &str,
        repositories: &[ConvoyRepositorySpec],
        adopted: &BTreeMap<RepositoryKey, String>,
        workflow: &WorkflowTemplateSpec,
        pin: Option<&str>,
        github: GithubAccess,
    ) -> Result<PlacementResolution, String> {
        let intent = flotilla_protocol::ConvoyStartIntent::builder()
            .project_ref(project_ref.to_string())
            .namespace(namespace.to_string())
            .maybe_placement_policy(pin.map(str::to_owned))
            .maybe_escalation_reason(pin.map(|pin| format!("convoy create pins `{pin}`")))
            .build();
        let needs = workflow.vessels.iter().flat_map(VesselRequirement::every_need).cloned().collect();
        let context = PlacementContext {
            namespace,
            project_ref,
            repositories,
            adopted,
            intent: &intent,
            github,
            purpose: PlacementPurpose::Admission,
        };
        self.decide_capability_placement(&context, workflow, &needs).await.map(|(placement, _)| placement)
    }
}

impl ConvoyAdmission {
    /// Starts the crew of standing convoy `convoy`, which has none, as `admission` was prepared for
    /// `standing` (#5633).
    pub async fn start_standing_convoy(
        &self,
        namespace: &str,
        convoy: &ConvoyRecord,
        standing: &StandingAdmission,
        admission: PreparedConvoyAdmission,
    ) -> Result<(), String> {
        self.write_standing(namespace, convoy, standing, admission, LaunchCommit::Start { convoy }).await.map(drop)
    }

    /// Rolls standing convoy `convoy` onto `admission`, prepared for `standing` (#4957): what
    /// admission freezes is written under the convoy's own name, and its crew is relaunched in place
    /// under it, for the `changes` listed. Returns the crew launches started.
    pub async fn roll_standing_convoy(
        &self,
        namespace: &str,
        convoy: &ConvoyRecord,
        standing: &StandingAdmission,
        admission: PreparedConvoyAdmission,
        changes: &str,
    ) -> Result<Vec<String>, String> {
        self.write_standing(namespace, convoy, standing, admission, LaunchCommit::Relaunch { reason: changes }).await
    }

    async fn write_standing(
        &self,
        namespace: &str,
        convoy: &ConvoyRecord,
        standing: &StandingAdmission,
        mut admission: PreparedConvoyAdmission,
        commit: LaunchCommit<'_>,
    ) -> Result<Vec<String>, String> {
        admission.name.clone_from(&convoy.name);
        let bindings = self
            .choose_account_bindings(
                namespace,
                &admission.name,
                &admission.spec,
                &admission.workflow,
                AdmittedPlacements {
                    vessels: &admission.vessel_placements,
                    convoy: admission.placement_kind.as_ref().zip(admission.placement_decision.as_ref()),
                },
                &[],
            )
            .await?;
        let launches = self
            .write_launch(
                namespace,
                &admission.name,
                ConvoySnapshotBundle {
                    evidence: &admission.evidence,
                    spec: &admission.spec,
                    workflow: &admission.workflow,
                    placement: admission.placement_kind.as_ref(),
                    placement_decision: admission.placement_decision.clone(),
                    vessel_placements: Some(&admission.vessel_placements),
                    image_builds: &admission.image_builds,
                    adopted_checkout: None,
                    naming: admission.naming.clone(),
                    standing: Some(standing),
                },
                commit,
                &bindings.pending,
            )
            .await?;
        // The convoy keeps one launch name through every start and roll: its document is the one
        // for the crew that runs now.
        self.keep_decisions(&admission.name, admission.agent_decisions.as_ref(), &bindings);
        Ok(launches)
    }
}

/// The provenance an earlier build tells a standing convoy by: the name of the declaration it kept
/// for `standing`'s role.
///
/// Shim `standing-ensured-from`: written for hosts still on that build, and read by nothing here.
fn ensured_from(standing: &StandingAdmission) -> BTreeMap<String, String> {
    let digest = Sha256::digest(format!("{}\0{}", standing.project_ref, standing.role).as_bytes());
    BTreeMap::from([("flotilla.work/ensured-from".into(), format!("ensure-{digest:x}"))])
}

impl ConvoyAdmission {
    /// The caller holds this guard from the identity check through any adopted
    /// checkout writes, and transfers it here through the final Convoy commit.
    pub async fn admit_created_convoy(&self, request: ConvoyCreateAdmission<'_>) -> CommandValue {
        let ConvoyCreateAdmission {
            namespace,
            name,
            role,
            workflow_ref,
            workflow,
            placement,
            placement_decision,
            inputs,
            repositories,
            source_ref,
            project_ref,
            adopted_checkout_refs,
            adopted_checkout,
            vessel_placements,
            image_builds,
        } = request;
        // The caller is told the launch it admitted, by its address.
        let address = match flotilla_address::Address::project(&project_ref)
            .map_err(|error| error.to_string())
            .and_then(|project| flotilla_resources::convoy::engine::launch_address(&project, name))
        {
            Ok(address) => address.to_string(),
            Err(message) => return CommandValue::Error { message },
        };
        let inputs = match admitted_inputs(workflow, inputs) {
            Ok(inputs) => inputs,
            Err(message) => return CommandValue::Error { message },
        };
        let spec = ConvoySpec {
            title: None,
            continuation: None,
            workflow_ref: workflow_ref.to_string(),
            role: role.to_string(),
            generation: 0,
            inputs,
            placement_policy: placement.selected.as_ref().map(|placement| placement.metadata.name.clone()),
            repositories,
            r#ref: source_ref,
            project_ref,
            adopted_checkout_refs,
            subjects: Vec::new(),
            instruction: None,
            promises: Vec::new(),
            features: Default::default(),
        };
        let read_snapshot = match self.load_brief_definitions(namespace, &spec.repositories, workflow).await {
            Ok(reads) => reads,
            Err(message) => return CommandValue::Error { message },
        };
        let bindings = match self
            .choose_account_bindings(
                namespace,
                name,
                &spec,
                workflow,
                AdmittedPlacements {
                    vessels: &vessel_placements,
                    convoy: placement.selected.as_ref().map(|placement| &placement.spec).zip(placement_decision.as_ref()),
                },
                &[],
            )
            .await
        {
            Ok(bindings) => bindings,
            Err(message) => return CommandValue::Error { message },
        };
        match self
            .create_convoy_with_workflow_snapshot(
                namespace,
                name,
                ConvoySnapshotBundle {
                    evidence: &read_snapshot,
                    spec: &spec,
                    workflow,
                    placement: placement.selected.as_ref().map(|placement| &placement.spec),
                    placement_decision,
                    vessel_placements: (!vessel_placements.is_empty()).then_some(&vessel_placements),
                    image_builds: &image_builds,
                    adopted_checkout: adopted_checkout.as_ref(),
                    // `convoy NAME create` always names its convoy.
                    naming: Some(ConvoyNaming::Explicit),
                    standing: None,
                },
                &bindings.pending,
            )
            .await
        {
            Ok(()) => {
                self.keep_decisions(name, None, &bindings);
                CommandValue::ConvoyCreated { name: address }
            }
            Err(message) => CommandValue::Error { message },
        }
    }

    /// Choose each requester's account binding at the admitted placements, before the convoy
    /// is written: an unauthorized pin or an unusable requirement refuses admission (#3907).
    async fn choose_account_bindings(
        &self,
        namespace: &str,
        convoy: &str,
        spec: &ConvoySpec,
        workflow: &WorkflowTemplateSpec,
        placements: AdmittedPlacements<'_>,
        pins: &[(String, String)],
    ) -> Result<crate::account_access::ChosenBindings, String> {
        let by_role = account_pins(pins)?;
        let weights = self.fleet_weights(namespace).await?;
        let readings = self.usage_readings();
        let usage = crate::account_access::Usage { readings: &*readings, reserve: weights.reserve_percent.map(|reserve| reserve.0) };
        crate::account_access::choose_bindings(
            &self.account_access(),
            &*self.accounts,
            namespace,
            Some(&spec.project_ref),
            &spec.repositories,
            convoy,
            workflow,
            placements.vessels,
            placements.convoy,
            &by_role,
            usage,
            &*self.account_random(),
            flotilla_schema::Timestamp::from_datetime(&self.clock.now()),
        )
        .await
    }

    fn account_random(&self) -> Arc<dyn crate::random::RandomSource> {
        Arc::clone(&self.random.read().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// Replace the account draw's random source; tests fix its seed (#3884).
    pub fn set_account_random(&self, random: Arc<dyn crate::random::RandomSource>) {
        *self.random.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = random;
    }

    /// Where each launch's decision document is written and read (#5047).
    pub fn decision_documents(&self) -> Arc<dyn flotilla_resources::decision_documents::DecisionDocuments> {
        Arc::clone(&self.decision_documents.read().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// Replace where decision documents are kept: composition installs the fleet's blob stores.
    pub fn set_decision_documents(&self, documents: Arc<dyn flotilla_resources::decision_documents::DecisionDocuments>) {
        *self.decision_documents.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = documents;
    }

    /// Writes launch `launch`'s decision document (#5047) from what its agent draw decided and its
    /// account draws' workings, in a task of its own: a failed or slow write never holds or fails
    /// the start. A failure is reported here; the `dispatch.draw` and `dispatch.account` spans
    /// still carry the working.
    fn keep_decisions(&self, launch: &str, agents: Option<&AgentDecisions>, chosen: &crate::account_access::ChosenBindings) {
        let documents = self.decision_documents();
        if !documents.keeps() {
            debug!(convoy = %launch, "no decision document is kept: this host has no blob store");
            return;
        }
        let document = decision_document(launch, agents, chosen, self.account_random().seed(), self.clock.now());
        let launch = launch.to_owned();
        tokio::spawn(flotilla_schema::reads::inherit(async move {
            match tokio::time::timeout(DECISION_WRITE_BOUND, documents.write(&document)).await {
                Ok(Ok(())) => info!(convoy = %launch, "kept the launch's decision document"),
                Ok(Err(error)) => {
                    warn!(convoy = %launch, %error, "the launch's decision document was not written; its draws' spans carry the working")
                }
                Err(_) => warn!(
                    convoy = %launch,
                    bound_secs = DECISION_WRITE_BOUND.as_secs(),
                    "the launch's decision document was not written in time; its draws' spans carry the working"
                ),
            }
        }));
    }

    /// The accounts a start of `admission` would draw among at its placements, as the start's own
    /// account step judges them, and the start's account pins.
    async fn preview_accounts(
        &self,
        namespace: &str,
        intent: &flotilla_protocol::ConvoyStartIntent,
        admission: &PreparedConvoyAdmission,
    ) -> Result<crate::preview::AccountAlternatives, String> {
        let weights = self.fleet_weights(namespace).await?;
        let readings = self.usage_readings();
        let usage = crate::account_access::Usage { readings: &*readings, reserve: weights.reserve_percent.map(|reserve| reserve.0) };
        let pins = account_pins(&intent.account_pins)?;
        let (alternatives, judged) = crate::account_access::account_alternatives(
            &self.account_access(),
            &*self.accounts,
            namespace,
            Some(&admission.spec.project_ref),
            &admission.spec.repositories,
            &admission.workflow,
            &admission.vessel_placements,
            admission.placement_kind.as_ref().zip(admission.placement_decision.as_ref()),
            &pins,
            usage,
            flotilla_schema::Timestamp::from_datetime(&self.clock.now()),
        )
        .await?;
        Ok(crate::preview::AccountAlternatives { alternatives, judged, pins })
    }

    fn usage_readings(&self) -> Arc<dyn flotilla_resources::account_usage::UsageReadings> {
        Arc::clone(&self.usage_readings.read().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// Replace where the account draw reads usage from (#5046): composition installs this host's
    /// readings, and with a metrics query every host's.
    pub fn set_usage_readings(&self, readings: Arc<dyn flotilla_resources::account_usage::UsageReadings>) {
        *self.usage_readings.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = readings;
    }

    /// The fleet's dispatch weights: its DispatchWeights record, else the built-in weights.
    async fn fleet_weights(&self, namespace: &str) -> Result<flotilla_resources::DispatchWeightsSpec, String> {
        match self.kinds.dispatch_weights.get(namespace, flotilla_resources::dispatch_weights::FLEET_WEIGHTS).await {
            Ok(record) => Ok(record.spec),
            Err(ResourceError::NotFound { .. }) => Ok(flotilla_resources::DispatchWeightsSpec::builtin()),
            Err(error) => Err(format!("dispatch weights: {error}")),
        }
    }

    /// The home pass over one convoy's account bindings (#3882 lifecycle). It binds only a
    /// requester that truly has none: the bindings admission chose are written with the launch
    /// itself (#5052), so the pass, woken by the launch, never finds them missing. Each usage limit
    /// it records on an open binding is acted on once, as the fleet's `at_limit` says (#5046):
    /// recording it is the edge, and the same notice again records nothing.
    pub async fn reconcile_convoy_accounts(
        &self,
        namespace: &str,
        convoy: &str,
    ) -> Result<Vec<(String, crate::account_access::BindingChange)>, String> {
        // Refused where it cannot be read: neither its requesters nor whether it ended is known.
        let Some(convoy) = convoy_reads::here(self.kinds.crews.as_ref(), convoy)? else { return Ok(Vec::new()) };
        let now = flotilla_schema::Timestamp::from_datetime(&self.clock.now());
        let weights = self.fleet_weights(namespace).await?;
        let readings = self.usage_readings();
        let usage = crate::account_access::Usage { readings: &*readings, reserve: weights.reserve_percent.map(|reserve| reserve.0) };
        let (mut changes, unbound) =
            crate::account_access::reconcile_convoy_bindings(&self.account_access(), &*self.accounts, namespace, &convoy, usage, now)
                .await?;
        let limited: Vec<(String, String)> = changes
            .iter()
            .filter_map(|(binding, change)| match change {
                crate::account_access::BindingChange::LimitObserved(notice) => Some((binding.clone(), notice.clone())),
                _ => None,
            })
            .collect();
        for (binding, notice) in limited {
            changes.extend(self.act_at_limit(namespace, &convoy, &binding, &notice, weights.at_limit, usage, now).await?);
        }
        if !unbound.is_empty() {
            // Re-read: the convoy may have ended since. A requester another path (admission, a
            // rebind) bound meanwhile keeps that binding: `open` keeps an open one.
            let Some(convoy) = convoy_reads::here(self.kinds.crews.as_ref(), convoy.name())?.filter(|convoy| !convoy.is_over()) else {
                return Ok(changes);
            };
            changes.extend(
                crate::account_access::bind_unbound(&*self.accounts, namespace, &convoy, unbound, &*self.account_random(), now).await?,
            );
        }
        Ok(changes)
    }

    /// Acts on a usage limit just recorded on open binding `binding` (#5046). Under `move` another
    /// usable account is drawn and the crew rebound to it, the closed binding recording why; with
    /// none usable, and under `ask`, the crew stays stopped and a person is told once: the reset,
    /// the accounts usable now, and the one action that moves it.
    #[allow(clippy::too_many_arguments)]
    async fn act_at_limit(
        &self,
        namespace: &str,
        convoy: &ConvoyRead,
        binding: &str,
        notice: &str,
        at_limit: flotilla_resources::AtLimit,
        usage: crate::account_access::Usage<'_>,
        now: flotilla_schema::Timestamp,
    ) -> Result<Vec<(String, crate::account_access::BindingChange)>, String> {
        use crate::account_access::BindingChange;
        let Some(record) = self.accounts.binding(namespace, binding).await? else { return Ok(Vec::new()) };
        let Some((_, role)) = flotilla_resources::account_access::requester_parts(&record.spec.requester) else { return Ok(Vec::new()) };
        let credential = record.spec.credential.0.to_string();
        let limit = self.accounts.credential_limits(namespace).await?.remove(&record.spec.credential);
        let resets = limit.as_ref().map(|limit| crate::account_access::rfc3339(limit.resets_at));
        let mut fell_back = None;
        let pinned = matches!(record.spec.selection, flotilla_resources::account_access::Selection::Pin { .. });
        if at_limit == flotilla_resources::AtLimit::Move && pinned {
            // A pinned account is a person's choice: only a person moves it.
            fell_back = Some(format!("the role's account is pinned to `{credential}`"));
        } else if at_limit == flotilla_resources::AtLimit::Move {
            let reason = format!("moved at its usage limit (at_limit: move): {notice}");
            match crate::account_access::rebind(
                &self.account_access(),
                self.kinds.crews.as_ref(),
                &*self.accounts,
                namespace,
                convoy.name(),
                &role,
                None,
                usage,
                &*self.account_random(),
                now,
                &reason,
            )
            .await
            {
                Ok(opened) => {
                    tracing::info!(convoy = %convoy.name(), %role, from = %credential, to = %opened.credential, %reason, "crew moved to another account at its usage limit");
                    return Ok(vec![(binding.to_owned(), BindingChange::Moved { to: opened.credential.0.to_string(), reason })]);
                }
                Err(error) => fell_back = Some(error),
            }
        }
        // Asking: the accounts usable now, judged only here, as a move judged its own.
        let (_, accounts) = crate::account_access::role_accounts(
            &self.account_access(),
            self.kinds.crews.as_ref(),
            &*self.accounts,
            namespace,
            convoy.name(),
            &role,
            usage,
            now,
        )
        .await?;
        let usable: Vec<String> = accounts.alternative.usable().into_iter().map(|name| name.0.to_string()).collect();
        let mut told = format!("`{role}` stopped at its account's usage limit: {notice}\n");
        match &resets {
            Some(resets) => told.push_str(&format!("Account `{credential}` resets at {resets}.\n")),
            None => told.push_str(&format!("Account `{credential}` states no reset.\n")),
        }
        if usable.is_empty() {
            let why = accounts.alternative.exclusions.iter().map(|(name, why)| format!("`{name}`: {why}")).collect::<Vec<_>>().join("; ");
            told.push_str(&format!("No other account is usable now ({why}).\n"));
        } else {
            let names = usable.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ");
            told.push_str(&format!("Usable accounts now: {names}.\n"));
        }
        if let Some(error) = &fell_back {
            told.push_str(&format!("at_limit is `move`, but it could not move: {error}\n"));
        }
        told.push_str(&format!("To move it: flotilla convoy rebind {} --role {role}", convoy.name()));
        let Some(attentions) = &self.attentions else {
            tracing::warn!(convoy = %convoy.name(), %role, reason = %told, "a crew at its usage limit has no one to tell");
            return Ok(vec![(binding.to_owned(), BindingChange::Asked(told))]);
        };
        let began_at = limit.as_ref().and_then(|limit| limit.observed_at.to_datetime()).unwrap_or_else(|| self.clock.now());
        let fact = flotilla_resources::attentions::Fact::AccountLimit { convoy: convoy.name().to_owned(), role: role.clone() };
        attentions.raise(namespace, &flotilla_resources::attentions::Attention::new(fact, told.clone(), began_at)).await?;
        Ok(vec![(binding.to_owned(), BindingChange::Asked(told))])
    }

    /// An explicit rebind of one requester's account (#3882). A person told the crew stopped at its
    /// limit (#5046) is told no more: the action was taken.
    pub async fn rebind_account(
        &self,
        namespace: &str,
        convoy: &str,
        role: &str,
        pin: Option<&str>,
    ) -> Result<flotilla_resources::AccountBindingSpec, String> {
        let now = flotilla_schema::Timestamp::from_datetime(&self.clock.now());
        let weights = self.fleet_weights(namespace).await?;
        let readings = self.usage_readings();
        let usage = crate::account_access::Usage { readings: &*readings, reserve: weights.reserve_percent.map(|reserve| reserve.0) };
        let opened = crate::account_access::rebind(
            &self.account_access(),
            self.kinds.crews.as_ref(),
            &*self.accounts,
            namespace,
            convoy,
            role,
            pin,
            usage,
            &*self.account_random(),
            now,
            flotilla_resources::account_access::REBIND_REASON,
        )
        .await?;
        if let Some(attentions) = &self.attentions {
            let subject = flotilla_resources::attentions::Subject::ConvoyRole { convoy: convoy.to_owned(), role: role.to_owned() };
            if let Err(error) = attentions.clear(namespace, flotilla_resources::attentions::Sender::Capabilities, &subject).await {
                tracing::warn!(%convoy, %role, %error, "the rebound crew's usage-limit message could not be withdrawn");
            }
        }
        Ok(opened)
    }
}

/// The placements a convoy was admitted at: per vessel, or one for the whole convoy.
struct AdmittedPlacements<'a> {
    vessels: &'a BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>,
    convoy: Option<(&'a FulfilmentKindSpec, &'a PlacementDecision)>,
}

impl PlacementBuildJoiner<'_> {
    /// Admission only. For a docker-per-vessel or cloud kind that omits the
    /// image, resolve every vessel's composition against the replica-inclusive
    /// catalogue, plan its ImageBuild (for the placement host's architecture,
    /// or the cloud platform through the image cache), and return the kind
    /// each vessel runs (`Built`) with the builds to create once admission
    /// commits. A literal image returns no entries. Nothing is written here.
    async fn compose_placement_images(
        &self,
        namespace: &str,
        project_ref: &str,
        workflow: &WorkflowTemplateSpec,
        placement: &PlacementResolution,
    ) -> Result<(BTreeMap<String, FulfilmentKindSpec>, Vec<crate::image_build::PlannedImageBuild>), String> {
        let Some(kind) = placement.selected.as_ref() else { return Ok(Default::default()) };
        let cloud = match &kind.spec.realisation {
            FulfilmentRealisation::DockerPerVessel { image: None } => false,
            FulfilmentRealisation::Drydock { image: None, .. } => true,
            _ => return Ok(Default::default()),
        };
        let resolved = resolve_vessel_images(self.kinds, namespace, project_ref, workflow, self.capabilities).await?;
        let mut images = BTreeMap::new();
        let mut builds = Vec::new();
        for (vessel, image) in resolved {
            let planned = if cloud {
                crate::image_build::plan_cloud_image_build(&*self.kinds.hosts, &*self.kinds.designations, namespace, &image).await?
            } else {
                crate::image_build::plan_image_build(&*self.kinds.hosts, &*self.kinds.designations, namespace, &image, &kind.spec.host_ref)
                    .await?
            };
            let built = flotilla_resources::PlacementImageSource::Built { identity: image.identity, image_build_ref: planned.name.clone() };
            let mut spec = kind.spec.clone();
            spec.realisation = match &kind.spec.realisation {
                FulfilmentRealisation::Drydock { drydock, provider, size, .. } => FulfilmentRealisation::Drydock {
                    drydock: drydock.clone(),
                    provider: provider.clone(),
                    image: Some(built),
                    size: size.clone(),
                },
                _ => FulfilmentRealisation::DockerPerVessel { image: Some(built) },
            };
            images.insert(vessel, spec);
            builds.push(planned);
        }
        Ok((images, builds))
    }
}

/// Write composed images into the placement: the convoy-level kind carries
/// the first vessel's image, and when vessels differ every vessel gets its own
/// pinned snapshot (identical values share one snapshot by content).
/// The convoy-level kind takes the first vessel's image (map order) only so
/// it holds a valid spec; when vessels' images differ, the returned per-vessel
/// placement pins are authoritative and every vessel reads its own snapshot.
fn apply_vessel_images(
    placement: &mut PlacementResolution,
    images: BTreeMap<String, FulfilmentKindSpec>,
    decision: Option<&PlacementDecision>,
) -> Result<BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>, String> {
    let Some(first) = images.values().next().cloned() else { return Ok(BTreeMap::new()) };
    if let Some(selected) = placement.selected.as_mut() {
        selected.spec = first.clone();
    }
    if images.values().all(|spec| *spec == first) {
        return Ok(BTreeMap::new());
    }
    let decision = decision.ok_or("vessels with different composed images need a placement decision")?;
    Ok(images.into_iter().map(|(vessel, spec)| (vessel, (spec, decision.clone()))).collect())
}

/// Resolve each vessel's composed image (ADR 0062): the project's `image:`
/// (else the cascaded installation defaults), the vessel's image needs and the
/// harness layers its crew roles use. Refusals name the vessel and the need.
async fn resolve_vessel_images(
    kinds: &AdmissionKinds,
    namespace: &str,
    project_ref: &str,
    workflow: &WorkflowTemplateSpec,
    declared: &CapabilityDeclarations,
) -> Result<BTreeMap<String, flotilla_resources::ResolvedImage>, String> {
    let selection = match kinds.projects.get_read(namespace, project_ref).await {
        Ok(project) => project.object.spec.image,
        // A named project that is absent must not silently compose from
        // installation defaults: that would build an image the project
        // never selected.
        Err(ResourceError::NotFound { .. }) => {
            return Err(format!("composed image: project `{project_ref}` is not defined, so its image selection is unknown"))
        }
        Err(error) => return Err(error.to_string()),
    };
    let defaults = match workflow.cascade.as_deref() {
        Some(cascade) => cascade.image_defaults.clone(),
        None => installation_image_defaults(&kinds.cascade(), namespace, Some(project_ref)).await?,
    };
    let catalogue = crate::image_build::read_image_catalogue(&*kinds.image_layers, namespace).await?;
    let mut resolved = BTreeMap::new();
    for vessel in &workflow.vessels {
        let request = crate::image_build::vessel_image_request(project_ref, selection.as_ref(), defaults.as_ref(), vessel, declared)?;
        let image = flotilla_resources::resolve_image(&catalogue, &request)
            .map_err(|error| format!("vessel `{}` composed image: {error}", vessel.name))?;
        resolved.insert(vessel.name.clone(), image);
    }
    Ok(resolved)
}

/// Installation image defaults outside a resolved workflow cascade: the
/// project's cascade when it is declared, else the fleet-root CrewDefaults.
pub async fn installation_image_defaults(
    sources: &flotilla_store::CascadeSources,
    namespace: &str,
    project_ref: Option<&str>,
) -> Result<Option<flotilla_resources::ImageSelection>, String> {
    if let Some(name) = project_ref {
        let declarations = sources.chain(namespace, name).await.map_err(|error| error.to_string())?;
        if let Some(project) = declarations.projects().iter().find(|project| project.metadata.name == name) {
            return declarations.resolve(name, &project.spec).map(|cascade| cascade.image_defaults).map_err(|error| error.to_string());
        }
    }
    let unread = sources.crew_defaults.unreadable().await.map_err(|error| error.to_string())?;
    unreadable::none(unread.into_iter().filter(|defaults| !defaults.texts.contains_key("project_ref")))?;
    let fleet_root = StoreQuery { missing_fields: BTreeSet::from(["spec.project_ref".to_owned()]), ..Default::default() };
    let defaults =
        flotilla_store::selected_definitions(&*sources.crew_defaults, namespace, fleet_root).await.map_err(|error| error.to_string())?;
    Ok(defaults.into_iter().find_map(|defaults| defaults.spec.image))
}

/// The skill a whole prompt points its crew to.
const PROMPT_SKILL: &str = "flotilla-org/flotilla@flotilla-commands";

impl AdmissionRuntime<'_> {
    async fn resolve_convoy_skills(
        &self,
        cascade: &flotilla_resources::ResolvedCascade,
        intent: &flotilla_protocol::ConvoyStartIntent,
        workflow: &mut WorkflowTemplateSpec,
    ) -> Result<(), String> {
        use flotilla_resources::{resolve_skills, SkillCatalogEntry, SkillLayer};
        // A whole prompt names the skill that explains what it leaves out. Below every declared
        // layer, so a fleet or project may still take it away.
        let explained = |crew: &CrewSpec| {
            let CrewSource::Agent { brief_template, .. } = &crew.source else { return None };
            let whole = BriefShape::of_template(brief_template.as_deref()) == BriefShape::Whole;
            let layer = SkillLayer::Cascade { project: "builtin".into(), role: crew.role.clone() };
            whole.then(|| (layer, vec![PROMPT_SKILL.to_owned()]))
        };
        let mut crews = workflow.roles.iter().chain(workflow.vessels.iter().flat_map(|vessel| &vessel.crew));
        let required = crews.any(|crew| explained(crew).is_some())
            || cascade.skill_layers.iter().any(|(_, refs)| !refs.is_empty())
            || !intent.skills.is_empty();
        let catalog: Vec<SkillCatalogEntry> = if required {
            let bundle =
                self.discovery.env.get("FLOTILLA_SKILLS_DIR").ok_or_else(|| "skill admission requires FLOTILLA_SKILLS_DIR".to_string())?;
            let path = PathBuf::from(bundle).join(".flotilla-skill-catalog.json");
            let contents =
                tokio::fs::read_to_string(&path).await.map_err(|error| format!("read pinned skill catalog {}: {error}", path.display()))?;
            let catalog: Vec<SkillCatalogEntry> =
                serde_json::from_str(&contents).map_err(|error| format!("decode pinned skill catalog: {error}"))?;
            let manifest = tokio::fs::read_to_string(path.with_file_name(".flotilla-sources.json"))
                .await
                .map_err(|error| format!("read pinned skill sources: {error}"))?;
            flotilla_resources::crew_defaults::validate_catalog(
                &catalog,
                &serde_json::from_str(&manifest).map_err(|error| format!("decode pinned skill sources: {error}"))?,
            )?;
            catalog
        } else {
            Vec::new()
        };
        for crew in workflow.roles.iter_mut().chain(workflow.vessels.iter_mut().flat_map(|vessel| &mut vessel.crew)) {
            if matches!(crew.source, CrewSource::Agent { .. }) {
                let layers = explained(crew).into_iter().chain(cascade.skills_for(&crew.role, &intent.skills)).collect::<Vec<_>>();
                crew.skills = resolve_skills(&catalog, &layers).map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }

    async fn resolve_convoy_issue_snapshot(&self, reference: &flotilla_protocol::IssueRef) -> Result<flotilla_protocol::Issue, String> {
        let issue = self.issue_port.fetch_issue_by_ref(reference).await?;
        if issue_snapshot_is_fresh(&issue) {
            Ok(issue)
        } else {
            Err(format!("issue {} snapshot is too stale to admit", reference.id))
        }
    }

    async fn admission_ai_utility(&self) -> Result<ProbedNamingUtility, String> {
        let environment = self.environments.environment_bag(self.local_environment_id);
        let runner = self.environments.environment_runner(self.local_environment_id);
        let probe_root = ExecutionEnvironmentPath::new(self.config.base_path().as_ref());
        probe_admission_ai_utility(&self.discovery.factories.ai_utilities, environment.as_ref(), self.config, &probe_root, runner).await
    }
}

impl AdmissionReadContext<'_> {
    /// What account access is resolved from, for the harnesses registered here.
    fn account_access(&self) -> AccountAccessReads {
        self.kinds.account_access(self.runtime.discovery.account_declarations())
    }

    /// The first of `guess`, `guess-2`, `guess-3`, ... that nothing holds (#4840): admission's own
    /// guess is a function of its issue or name, so another convoy may have worked on it already.
    async fn fresh_branch(&self, project_ref: &str, repositories: &[ConvoyRepositorySpec], guess: &str) -> Result<String, String> {
        let mut held = Vec::new();
        for attempt in 1..=MAX_BRANCH_GUESSES {
            let candidate = if attempt == 1 { guess.to_owned() } else { format!("{guess}-{attempt}") };
            let keys = repositories.iter().map(|repository| repository.repo_ref.clone()).collect::<Vec<_>>();
            let holder = match self.local_branch_holder(project_ref, repositories, &candidate, true).await? {
                Some(holder) => Some(holder),
                None => self.forge_branch_holder(&keys, &candidate).await,
            };
            match holder {
                None => return Ok(candidate),
                Some(holder) => held.push(format!("`{candidate}` ({holder})")),
            }
        }
        Err(format!(
            "no fresh branch from `{guess}`: each of {MAX_BRANCH_GUESSES} guesses is held: {}; choose a branch with --branch",
            held.join(", ")
        ))
    }

    /// What this home holds `branch` with in any of `repositories`, as a refusal names it: a
    /// checkout of it that has not ended, unless the convoy it was held for has; one that this build
    /// cannot read; and, when `open_convoys`, an open convoy of the project working on it.
    async fn local_branch_holder(
        &self,
        project_ref: &str,
        repositories: &[ConvoyRepositorySpec],
        branch: &str,
        open_convoys: bool,
    ) -> Result<Option<String>, String> {
        let keys = repositories.iter().map(|repository| &repository.repo_ref).collect::<BTreeSet<_>>();
        // Checkouts of it that have not ended, read before any convoy is.
        let checkouts = self.runtime.lifecycle_reads.checkouts()?;
        let mut live = Vec::new();
        for key in &keys {
            let launches = checkouts.live_of(key, Some(branch))?;
            // One that does not read may hold it, whoever it is held for.
            if let Some(held) = launches.unreadable.first() {
                return Ok(Some(format!(
                    "Checkout {} of repository {key} at home {} (this build cannot read it: {})",
                    held.name, held.home, held.reason
                )));
            }
            live.extend(
                flotilla_resources::checkout_records::latest_launches(launches.found)
                    .into_values()
                    .filter(|checkout| !checkout.reading.ended())
                    .map(|checkout| (*key, checkout)),
            );
        }
        // The project's convoys are read only when a convoy's hold is in question: an explicit
        // branch's open holder is refused as the convoy is created.
        let convoys = if open_convoys || live.iter().any(|(_, checkout)| checkout.holder.is_some()) {
            let crews = self.kinds.crews.as_ref();
            crews
                .convoys()
                .and_then(|records| convoy_reads::of(crews, records.of_project(project_ref)?))
                .map_err(|error| format!("read the convoys of project {project_ref}: {error}"))?
                .convoys
        } else {
            Vec::new()
        };
        if open_convoys {
            if let Some(convoy) = convoys.iter().find(|convoy| {
                !convoy.is_over()
                    && convoy.launch.branch() == Some(branch)
                    && convoy.launch.repositories().iter().any(|repository| keys.contains(&repository.repo_ref))
            }) {
                return Ok(Some(format!("live convoy {}", convoy_address(convoy.role(), &convoy.launch.project))));
            }
        }
        // A checkout held for a convoy that has ended holds nothing, as its checkout's own check
        // counts it. One held for an open convoy is that convoy's hold: an explicit branch's is
        // refused as the convoy is created, naming the convoy, and a guess has passed it over
        // above. One held for a convoy not read here is counted.
        let passed_over = convoys
            .iter()
            .filter(|convoy| !open_convoys || convoy.is_over())
            .map(flotilla_resources::convoy::engine::checkout_holder)
            .collect::<BTreeSet<_>>();
        if let Some((key, checkout)) =
            live.iter().find(|(_, checkout)| checkout.holder.as_ref().is_none_or(|holder| !passed_over.contains(holder)))
        {
            return Ok(Some(format!("Checkout {} of repository {key}", checkout.checkout_name())));
        }
        Ok(None)
    }

    /// The change request, in any state, made from `branch` of any of `keys`' repositories on a
    /// network forge, looked up afresh on that forge (#4840). A repository whose change requests
    /// this host cannot look up is passed over, warned of: its checkout's own check asks the home
    /// that observes them, and a convoy that fails there is listed with why.
    async fn forge_branch_holder(&self, keys: &[RepositoryKey], branch: &str) -> Option<String> {
        let (candidates, failures) = self.repository_change_request_candidates(keys, true).await;
        for failure in failures {
            warn!(%branch, %failure, "convoy start could not check the branch against a repository's change requests");
        }
        for (key, repository, provider) in candidates {
            match provider.find_change_request_by_branch_for_admission(branch).await {
                Ok(Some((id, request))) => return Some(format!("{} change request #{id} of {repository}", request.status)),
                Ok(None) => {}
                Err(error) => {
                    warn!(%branch, %repository, repository_key = %key, %error, "convoy start could not look the branch up on its forge")
                }
            }
        }
        None
    }

    async fn load<'a>(
        owner: &'a ConvoyAdmission,
        namespace: &str,
        intent: &flotilla_protocol::ConvoyStartIntent,
        selected: Option<&[RepositoryKey]>,
        preview: bool,
    ) -> Result<AdmissionReadContext<'a>, String> {
        use flotilla_resources::{CrewDefaults, FleetDesignation, ImageLayer};
        use flotilla_store::StoreQuery;
        let kinds = &owner.kinds;
        let project_ref = required_admission_value(&intent.project_ref, "project")?;
        // All graph declarations participate in ancestor/cycle validation. Load
        // once and reuse the exact merged catalog for every decision in this request.
        let projects = flotilla_store::read_definition_catalog(&*kinds.projects, namespace).await?;
        let unread = kinds.projects.unreadable().await.map_err(|error| error.to_string())?;
        unreadable::none(unread.into_iter().filter(|project| project.name == project_ref))?;
        let project = projects
            .iter()
            .find(|project| project.metadata.name == project_ref)
            .ok_or_else(|| project_not_ready_error(namespace, project_ref, ResourceError::not_found(project_ref)))?;
        let fleet = fleet_designations(&*kinds.designations, namespace).await?;
        let defaults = flotilla_store::read_definition_catalog(&*kinds.crew_defaults, namespace).await?;
        let hierarchy = flotilla_resources::ProjectHierarchy::from_declared(
            projects.iter().map(|project| (project.metadata.name.clone(), project.spec.parent.clone())).collect(),
            fleet.first().map(|designation| designation.spec.project.clone()),
        );
        let unread = flotilla_store::UnreadableLayers::read(&*kinds.projects, &*kinds.crew_defaults).await.map_err(|e| e.to_string())?;
        unread.refuse(&hierarchy, project_ref, &project.spec)?;
        let specs = projects.iter().map(|project| (project.metadata.name.clone(), project.spec.clone())).collect();
        let layers = defaults.iter().map(|defaults| (defaults.metadata.name.clone(), defaults.spec.clone())).collect::<Vec<_>>();
        let cascade = flotilla_resources::ResolvedCascade::from_specs(&hierarchy, &specs, &layers, project_ref, &project.spec)
            .map_err(|error| error.to_string())?;
        let repository_sources = kinds
            .repositories
            .query(namespace, &StoreQuery::names(project.spec.repositories.iter().map(|repository| repository.repo.to_string()), true))
            .await
            .map_err(|error| error.to_string())?;
        let forge_names = repository_sources
            .iter()
            .filter_map(|source| match source.object.spec.identity() {
                flotilla_resources::RepositoryIdentity::Forge { forge_ref, .. } => Some(forge_ref.clone()),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        let remote_hosts = repository_sources
            .iter()
            .filter_map(|source| source.object.spec.forge())
            .filter_map(|identity| flotilla_resources::canonicalize_repo_url(&identity.url()).ok())
            .filter_map(|remote| remote.split_once("://").and_then(|(_, rest)| rest.split('/').next()).map(str::to_ascii_lowercase))
            .chain(project.spec.issue_source_bindings.iter().filter_map(|binding| {
                binding.source.service.split_once("://").and_then(|(_, rest)| rest.split('/').next()).map(str::to_ascii_lowercase)
            }))
            .collect();
        let forges = selected_definitions(
            &*kinds.forges,
            namespace,
            StoreQuery {
                any_of: Some(vec![
                    StoreQuery::names(forge_names, true),
                    StoreQuery { field_values: BTreeMap::from([("spec.remote_hosts.*".into(), remote_hosts)]), ..Default::default() },
                ]),
                include_replicas: true,
                ..Default::default()
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        let inherited = cascade.workflow(intent.standing_role.as_deref()).value.clone();
        let refs = [intent.workflow_ref.clone().unwrap_or(inherited), "single-agent-shepherd".into()];
        let mut workflow_names = BTreeSet::new();
        for reference in refs {
            workflow_names.insert(reference.clone());
            for project in &cascade.project_chain {
                workflow_names.insert(flotilla_charter::ops_entry::materialized_workflow_name(project, &reference));
            }
        }
        let workflows = named_definitions(&*kinds.workflow_templates, namespace, &workflow_names).await?;
        // An explicit new branch is looked up on its forges here, before the hosts are read: a
        // forge may be slow to answer, and placement judges the hosts' heartbeats by the time it
        // places (#4840).
        if let (Some(branch), None, None, false) = (intent.branch.as_deref(), &intent.continuation, &intent.change_request, preview) {
            let branch = required_admission_value(branch, "branch")?;
            validate_convoy_branch(branch)?;
            let keys = project
                .spec
                .repositories
                .iter()
                .map(|repository| repository.repo.clone())
                .filter(|key| selected.is_none_or(|selected| selected.contains(key)))
                .collect::<Vec<_>>();
            let mut found = RequestSnapshot::new(owner.home.clone(), namespace);
            found.insert::<Repository>(ReadResourceList { items: repository_sources.clone() })?;
            if let Some(holder) = owner
                .reads(AdmissionKinds::of_snapshot(&found.finish(), Arc::clone(&owner.kinds.crews)))
                .forge_branch_holder(&keys, branch)
                .await
            {
                return Err(format!("branch `{branch}` is already held by {holder}; choose another branch"));
            }
        }
        // Every kind is a placement candidate or a reported refusal;
        // every host supplies model/fulfilment facts for those candidate decisions.
        // Reuse these complete candidate catalogs across roles and vessels.
        let fulfilment_kinds = kinds
            .fulfilment_kinds
            .query(namespace, &StoreQuery { include_replicas: true, ..Default::default() })
            .await
            .map_err(|error| error.to_string())?;
        let hosts = kinds
            .hosts
            .query(namespace, &StoreQuery { include_replicas: true, ..Default::default() })
            .await
            .map_err(|error| error.to_string())?;
        let roles = workflows
            .iter()
            .flat_map(|workflow| workflow.spec.roles.iter().chain(workflow.spec.vessels.iter().flat_map(|vessel| &vessel.crew)))
            .map(|crew| crew.role.clone())
            .collect::<BTreeSet<_>>();
        let mut role_values = roles;
        role_values.insert(String::new());
        // A grant that does not read may give this convoy's crews a credential (#5339): admission
        // freezes what they have, so it waits.
        let unread = kinds.credential_grants.unreadable().await.map_err(|error| error.to_string())?;
        unreadable::none(unread.into_iter().filter(|grant| {
            !grant.texts.contains_key("host_action")
                && grant.may_select("projects", project_ref)
                && role_values.iter().any(|role| grant.may_select("roles", role))
        }))?;
        let grant_query = credential_grant_query(Some(project_ref), role_values);
        let grants = kinds.credential_grants.query(namespace, &grant_query).await.map_err(|error| error.to_string())?;
        let credential_names = grants
            .iter()
            .flat_map(|grant| grant.object.spec.credentials.iter().cloned())
            .chain(owner.config.load_daemon_config()?.credentials.forgejo.into_values())
            .collect::<BTreeSet<_>>();
        // Every consumer is selected by the name a grant references (#3907):
        // no adapter list decides which declarations admission reads.
        let credentials =
            kinds.credentials.query(namespace, &StoreQuery::names(credential_names, true)).await.map_err(|error| error.to_string())?;
        // Composed images resolve against every layer definition; their placement cost reads
        // the per-identity builds from the engine.
        let image_layers = flotilla_store::read_definition_catalog(&*kinds.image_layers, namespace).await?;
        let mut snapshot = RequestSnapshot::new(owner.home.clone(), namespace);
        snapshot.insert_definitions::<Project>(projects)?;
        snapshot.insert_definitions::<FleetDesignation>(fleet)?;
        snapshot.insert_definitions::<CrewDefaults>(defaults)?;
        snapshot.insert_definitions::<Forge>(forges)?;
        snapshot.insert_definitions::<WorkflowTemplate>(workflows)?;
        snapshot.insert_definitions::<ImageLayer>(image_layers)?;
        // The weights each role's agent is drawn from (#4783).
        snapshot.insert_definitions::<flotilla_resources::DispatchWeights>(
            flotilla_store::read_definition_catalog(&*kinds.dispatch_weights, namespace).await?,
        )?;
        snapshot.insert::<Repository>(ReadResourceList { items: repository_sources })?;
        snapshot.insert::<FulfilmentKind>(ReadResourceList { items: fulfilment_kinds })?;
        snapshot.insert::<CredentialGrant>(ReadResourceList { items: grants })?;
        snapshot.insert::<CredentialSpec>(ReadResourceList { items: credentials })?;
        let occupancy = capped_occupancy(kinds, &hosts)?;
        snapshot.insert::<ResourceHost>(ReadResourceList { items: hosts })?;
        // What reads found absent below is told apart from what is held and does not read (#5339).
        snapshot.copy_unreadable(&*kinds.projects).await?;
        snapshot.copy_unreadable(&*kinds.crew_defaults).await?;
        snapshot.copy_unreadable(&*kinds.forges).await?;
        snapshot.copy_unreadable(&*kinds.workflow_templates).await?;
        snapshot.copy_unreadable(&*kinds.image_layers).await?;
        snapshot.copy_unreadable(&*kinds.dispatch_weights).await?;
        snapshot.copy_unreadable(&*kinds.repositories).await?;
        snapshot.copy_unreadable(&*kinds.fulfilment_kinds).await?;
        snapshot.copy_unreadable(&*kinds.credential_grants).await?;
        snapshot.copy_unreadable(&*kinds.credentials).await?;
        snapshot.copy_unreadable(&*kinds.hosts).await?;
        snapshot.copy_unreadable(&*kinds.designations).await?;
        let mut reads = owner.reads(AdmissionKinds::of_snapshot(&snapshot.finish(), Arc::clone(&kinds.crews)));
        reads.occupancy = occupancy;
        reads.preview = preview.then(Default::default);
        Ok(reads)
    }

    fn awaits_looks(&self) -> bool {
        !self.looks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty()
    }

    fn placed_here(&self, host: &str) -> u32 {
        self.placed_here.lock().expect("admission placement count lock poisoned").get(host).copied().unwrap_or(0)
    }

    /// The first unit the vessels of `workflow`, with those already placed on `host_ref`, hold more
    /// of than its host allows, with how many they need and how many it allows: they could only
    /// wait for one another.
    fn units_past_host(
        &self,
        declared: &CapabilityDeclarations,
        workflow: &WorkflowTemplateSpec,
        host_ref: &str,
        host: Option<&flotilla_resources::HostSpec>,
    ) -> Option<(String, u32, u32)> {
        let mut needed = self.units_here.lock().expect("admission unit count lock poisoned").get(host_ref).cloned().unwrap_or_default();
        let wanted = workflow.vessels.iter().map(|vessel| declared.units(vessel.every_need())).collect::<Vec<_>>();
        for (unit, count) in wanted.iter().flatten() {
            *needed.entry(unit.clone()).or_default() += count;
        }
        wanted.iter().flat_map(BTreeMap::keys).find_map(|unit| {
            let allowed = host.and_then(|host| host.units.get(unit)).copied().unwrap_or(UNITS_UNLESS_SAID);
            (needed[unit] > allowed).then(|| (unit.clone(), needed[unit], allowed))
        })
    }

    /// Record a vessel this admission placed, so its later vessels count it.
    /// Both sides key by the chosen kind's canonical `host_ref`, the field
    /// the candidate loop reads, so they cannot drift apart.
    fn record_placed_vessel(&self, vessel: &VesselRequirement, kind: &FulfilmentKindSpec, decision: &PlacementDecision) {
        let units = self.runtime.discovery.capabilities.units(vessel.every_need());
        // Its lease counts against its host's cap too, which bounds the host's other vessels.
        let drydock = match &kind.realisation {
            FulfilmentRealisation::Drydock { drydock, provider, size, .. } => {
                let ask = vessel_ask(self.runtime.discovery.capabilities.as_ref(), vessel, size);
                let mut placed = self.drydock_here.lock().expect("admission drydock lock poisoned");
                placed.push((drydock.clone(), provider.clone(), ask));
                true
            }
            _ => false,
        };
        if !units.is_empty() {
            let mut held = self.units_here.lock().expect("admission unit count lock poisoned");
            let held = held.entry(decision.target_host.reference.to_string()).or_default();
            for (unit, count) in units {
                *held.entry(unit).or_default() += count;
            }
        }
        let Some(chosen) = decision.allocation.as_ref().and_then(|allocation| {
            allocation
                .candidates
                .iter()
                .find(|candidate| candidate.kind == allocation.chosen_kind && (drydock || candidate.max_vessels.is_some()))
        }) else {
            return;
        };
        *self.placed_here.lock().expect("admission placement count lock poisoned").entry(chosen.host.clone()).or_default() += 1;
    }

    /// Asks the drydockd of each drydock kind among `candidates` whether it has room for the vessels
    /// of `workflow`, with those this admission has already placed there, all at once.
    async fn ask_rooms(&self, candidates: &mut [KindCandidate], workflow: &WorkflowTemplateSpec) {
        let declared = self.runtime.discovery.capabilities.as_ref();
        let asks = candidates.iter().map(|candidate| {
            let FulfilmentRealisation::Drydock { drydock, provider, size, .. } = &candidate.kind.spec.realisation else { return None };
            let mut wanted = workflow.vessels.iter().map(|vessel| vessel_ask(declared, vessel, size)).collect::<Vec<_>>();
            let placed = self.drydock_here.lock().expect("admission drydock lock poisoned");
            wanted.extend(placed.iter().filter(|(at, instance, _)| at == drydock && instance == provider).map(|(_, _, ask)| ask.clone()));
            let mut wanted = wanted.into_iter();
            Some((candidate.host_ref.clone(), provider.clone(), RoomAsk { vessel: wanted.next()?, beside: wanted.collect() }))
        });
        let asks = asks.collect::<Vec<_>>();
        let rooms = futures::future::join_all(asks.into_iter().map(|ask| async move {
            let (host, provider, ask) = ask?;
            Some(self.runtime.rooms.room(&host, &provider, ask).await)
        }));
        for (candidate, room) in candidates.iter_mut().zip(rooms.await) {
            candidate.room = room;
        }
    }

    fn vessel_occupancy(&self, host: &str) -> Result<flotilla_resources::HostOccupancy, String> {
        match self.occupancy.get(host) {
            Some(occupancy) => Ok(occupancy.clone()),
            None => host_occupancy(self.kinds.crews.as_ref(), host),
        }
    }

    async fn resolve_continuation(
        &self,
        repositories: &[ConvoyRepositorySpec],
        continuation: &flotilla_protocol::ConvoyContinuation,
    ) -> Result<(RepositoryKey, String, Option<ResolvedConvoyChangeRequestAdmission>), String> {
        use flotilla_protocol::ConvoyContinuation;
        let keys = repositories.iter().map(|repo| repo.repo_ref.clone()).collect::<Vec<_>>();
        let (key, branch, id) = match continuation {
            ConvoyContinuation::ChangeRequest(id) => {
                let resolved = self.resolve_change_request_admission(&keys, required_admission_value(id, "change request")?, true).await?;
                return Ok((resolved.binding.repository_ref.clone(), resolved.branch.clone(), Some(resolved)));
            }
            ConvoyContinuation::Branch(branch) => {
                let [repository] = repositories else {
                    return Err(
                        "--continue-branch requires a single-repository project; use --continue-pr for an unambiguous repository".into()
                    );
                };
                validate_convoy_branch(branch)?;
                let (candidates, failures) = self.repository_change_request_candidates(&keys, false).await;
                if !failures.is_empty() {
                    return Err(failures.join("; "));
                }
                let mut id = None;
                for (_, _, provider) in candidates {
                    if let Some((found, request)) =
                        provider.find_change_request_by_branch(branch).await.map_err(|error| error.to_string())?
                    {
                        require_open_continuation(&request.status, &found)?;
                        id = Some(found);
                        break;
                    }
                }
                (repository.repo_ref.clone(), branch.clone(), id)
            }
        };
        let resolved = match id {
            Some(id) => {
                let resolved = self.resolve_change_request_admission(std::slice::from_ref(&key), &id, true).await?;
                if resolved.branch != branch {
                    return Err("change request head changed during continuation admission; retry".into());
                }
                Some(resolved)
            }
            None => None,
        };
        Ok((key, branch, resolved))
    }

    async fn resolve_convoy_change_request_admission(
        &self,
        repository_keys: &[RepositoryKey],
        requested_id: &str,
    ) -> Result<ResolvedConvoyChangeRequestAdmission, String> {
        self.resolve_change_request_admission(repository_keys, requested_id, false).await
    }

    async fn resolve_change_request_admission(
        &self,
        repository_keys: &[RepositoryKey],
        requested_id: &str,
        require_open: bool,
    ) -> Result<ResolvedConvoyChangeRequestAdmission, String> {
        let (candidates, setup_failures) = self.repository_change_request_candidates(repository_keys, false).await;
        let mut failures = setup_failures
            .into_iter()
            .map(|error| AdmissionLookupFailure { context: None, error: ObservationError::Failed(error) })
            .collect::<Vec<_>>();
        let consulted = candidates.iter().map(|(_, scope, _)| scope.clone()).collect::<Vec<_>>();

        let mut matches = Vec::new();
        let mut matched_repositories = Vec::new();
        for (repository, scope, provider) in candidates {
            match provider.get_change_request_for_admission(requested_id).await {
                Ok(admission) => {
                    if require_open {
                        if let Err(error) = require_open_continuation(&admission.change_request.status, &admission.id) {
                            failures.push(AdmissionLookupFailure {
                                context: Some(format!("repository {scope}")),
                                error: ObservationError::Failed(error),
                            });
                            continue;
                        }
                    }
                    let Some(base_ref) = admission.base_ref else {
                        failures.push(AdmissionLookupFailure {
                            context: Some(format!("repository {scope}")),
                            error: ObservationError::Failed(format!("change request {} did not report a base ref", admission.id)),
                        });
                        continue;
                    };
                    matches.push(ResolvedConvoyChangeRequestAdmission {
                        binding: BoundChangeRequest { id: admission.id, repository_ref: repository, title: admission.change_request.title },
                        branch: admission.change_request.branch,
                        base_ref,
                    });
                    matched_repositories.push(scope);
                }
                Err(error) => failures.push(AdmissionLookupFailure { context: Some(format!("repository {scope}")), error }),
            }
        }

        let limited = failures.iter().any(|failure| matches!(failure.error, ObservationError::RateLimited { .. }));
        let failures = failures.into_iter().map(AdmissionLookupFailure::diagnostic).collect::<Vec<_>>();
        match matches.len() {
            1 => Ok(matches.remove(0)),
            0 if limited => Err(format!("change request {requested_id} lookup was rate limited: {}", failures.join("; "))),
            0 if consulted.is_empty() => Err(format!(
                "change request {requested_id} could not be resolved because no project repository could be consulted{}",
                if failures.is_empty() { String::new() } else { format!(": {}", failures.join("; ")) }
            )),
            0 => Err(format!(
                "change request {requested_id} was not found in consulted repositories [{}]{}",
                consulted.join(", "),
                if failures.is_empty() { String::new() } else { format!(": {}", failures.join("; ")) }
            )),
            count => Err(format!(
                "change request {requested_id} is ambiguous across {count} consulted repositories [{}]",
                matched_repositories.join(", ")
            )),
        }
    }

    /// The change request providers of `repository_keys`' repositories, with why each other one
    /// has none. With `network_only`, a repository on no network forge has no change requests to
    /// look up and is passed over without a word.
    async fn repository_change_request_candidates(
        &self,
        repository_keys: &[RepositoryKey],
        network_only: bool,
    ) -> (Vec<(RepositoryKey, String, Arc<dyn ChangeRequestTracker>)>, Vec<String>) {
        let namespace = self.runtime.namespace.clone();
        let mut candidates = Vec::new();
        let mut failures = Vec::new();
        for repository_key in repository_keys {
            let repository = match self.kinds.repositories.get_read(&namespace, &repository_key.to_string()).await {
                Ok(repository) => repository.object,
                Err(error) => {
                    failures.push(format!("repository {repository_key}: {error}"));
                    continue;
                }
            };
            let networked = repository
                .spec
                .forge()
                .is_some_and(|identity| identity.service_url.starts_with("https://") || identity.service_url.starts_with("http://"));
            if network_only && !networked {
                continue;
            }
            let Some(identity) = repository.spec.forge() else {
                failures.push(format!("repository {repository_key}: no forge identity"));
                continue;
            };
            if let Some(cached) = self.runtime.repository_change_requests.read().await.get(repository_key) {
                if cached.service_url == identity.service_url && cached.repository == identity.repository {
                    candidates.push((repository_key.clone(), identity.repository.clone(), Arc::clone(&cached.provider)));
                    continue;
                }
            }
            let provider = match self.runtime.change_request_port.discover_repository_change_request(&namespace, &repository.spec).await {
                Ok(provider) => provider,
                Err(error) => {
                    failures.push(format!("repository {}: {error}", identity.repository));
                    continue;
                }
            };
            self.runtime.repository_change_requests.write().await.insert(
                repository_key.clone(),
                RepositoryChangeRequestProvider {
                    service_url: identity.service_url.clone(),
                    repository: identity.repository.clone(),
                    provider: Arc::clone(&provider),
                },
            );
            candidates.push((repository_key.clone(), identity.repository.clone(), provider));
        }
        (candidates, failures)
    }

    async fn resolve_convoy_issue(
        &self,
        namespace: &str,
        project: &ResourceObject<Project>,
        selector: &flotilla_protocol::IssueSelector,
    ) -> Result<ConvoyIssue, String> {
        let sources = match resolve_project_issue_sources(&*self.kinds.repositories, namespace, &project.spec).await {
            IssueSourceResolution::Available { bindings } => bindings,
            IssueSourceResolution::Unavailable(IssueSourceUnavailable::RepositoryUnavailable { repository, message }) => {
                return Err(format!("repository {repository}: {message}"));
            }
            IssueSourceResolution::Unavailable(IssueSourceUnavailable::InvalidBindings { message }) => return Err(message),
            IssueSourceResolution::Unavailable(IssueSourceUnavailable::NoIssueSource) => {
                return Err(format!("project {} has no issue source", project.metadata.name));
            }
        };
        let issue = match selector {
            flotilla_protocol::IssueSelector::Reference(reference) => {
                let source = normalize_issue_source(&reference.source);
                let Some(binding) = sources.iter().find(|binding| binding.source == source) else {
                    let available = sources
                        .iter()
                        .map(|binding| format!("{} {}", binding.source.service, binding.source.scope))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let requested_host = source.service.split_once("://").map_or(source.service.as_str(), |(_, host)| host);
                    let suggestion = sources.iter().find(|binding| {
                        binding.source.scope == source.scope
                            && binding.source.service.split_once("://").map_or(binding.source.service.as_str(), |(_, host)| host)
                                == requested_host
                    });
                    let hint = suggestion.map_or_else(String::new, |binding| format!("; did you mean `{}`?", binding.source.service));
                    return Err(format!(
                        "issue source {} {} is not part of project {}; available issue sources: {available}{hint}",
                        reference.source.service, reference.source.scope, project.metadata.name
                    ));
                };
                self.runtime
                    .resolve_convoy_issue_snapshot(&flotilla_protocol::IssueRef {
                        source: binding.source.clone(),
                        id: reference.id.clone(),
                    })
                    .await?
            }
            flotilla_protocol::IssueSelector::Alias { alias, id } => {
                let binding = sources
                    .iter()
                    .find(|binding| binding.alias == *alias)
                    .ok_or_else(|| format!("project {} has no issue source alias `{alias}`", project.metadata.name))?;
                self.runtime
                    .resolve_convoy_issue_snapshot(&flotilla_protocol::IssueRef { source: binding.source.clone(), id: id.clone() })
                    .await?
            }
            flotilla_protocol::IssueSelector::Id(id) => {
                if sources.len() != 1 {
                    return Err(format!(
                        "issue {id} requires an alias because project {} has {} issue sources",
                        project.metadata.name,
                        sources.len()
                    ));
                }
                self.runtime
                    .resolve_convoy_issue_snapshot(&flotilla_protocol::IssueRef { source: sources[0].source.clone(), id: id.clone() })
                    .await?
            }
        };

        let mut matching_repositories = Vec::new();
        for project_repository in &project.spec.repositories {
            let repository = self
                .kinds
                .repositories
                .get_read(namespace, &project_repository.repo.to_string())
                .await
                .map_err(|error| format!("repository {}: {error}", project_repository.repo))?;
            if repository.object.spec.issue_source_forge().is_some_and(|forge| {
                forge.service_url == issue.reference.source.service && forge.repository == issue.reference.source.scope
            }) {
                matching_repositories.push(project_repository.repo.clone());
            }
        }
        let repository_ref = match matching_repositories.as_slice() {
            [repository] => Some(repository.clone()),
            [] if project.spec.repositories.len() == 1 => Some(project.spec.repositories[0].repo.clone()),
            _ => None,
        };

        Ok(ConvoyIssue {
            reference: issue.reference,
            repository_ref,
            snapshot: IssueSnapshot {
                title: issue.title,
                body: issue.body,
                state: issue.state,
                labels: issue.labels,
                as_of: issue.observed_at.expect("admission only accepts observed issue snapshots"),
            },
        })
    }

    async fn resolve_workflow(
        &self,
        namespace: &str,
        project_ref: &str,
        project: &ProjectSpec,
        repositories: &[ConvoyRepositorySpec],
        intent: &flotilla_protocol::ConvoyStartIntent,
        labels: &[String],
    ) -> Result<(String, WorkflowTemplateSpec), String> {
        let context = PlacementContext {
            namespace,
            project_ref,
            repositories,
            adopted: &BTreeMap::new(),
            intent,
            github: GithubAccess::AsGranted,
            purpose: PlacementPurpose::Admission,
        };
        self.load_placement_workflow(&context, project, labels).await
    }

    /// The fleet's dispatch weights and their version: its DispatchWeights record, else the
    /// built-in weights (#4783).
    async fn dispatch_weights(&self, namespace: &str) -> Result<(flotilla_resources::DispatchWeightsSpec, String), String> {
        use flotilla_resources::dispatch_weights::FLEET_WEIGHTS;
        match self.kinds.dispatch_weights.get(namespace, FLEET_WEIGHTS).await {
            Ok(record) => Ok((record.spec, format!("{FLEET_WEIGHTS}@{}", record.metadata.resource_version))),
            Err(ResourceError::NotFound { .. }) => Ok((flotilla_resources::DispatchWeightsSpec::builtin(), "builtin".to_owned())),
            Err(error) => Err(format!("dispatch weights: {error}")),
        }
    }

    /// `labels` are the convoy's issues' labels, its label features (#4783).
    async fn load_placement_workflow(
        &self,
        context: &PlacementContext<'_>,
        project: &ProjectSpec,
        labels: &[String],
    ) -> Result<(String, WorkflowTemplateSpec), String> {
        let PlacementContext { namespace, project_ref, repositories, intent, purpose, .. } = *context;
        let mut cascade = self.kinds.cascade().cascade(namespace, project_ref, project).await.map_err(|error| error.to_string())?;
        let inherited = cascade.workflow(intent.standing_role.as_deref()).clone();
        let workflow_ref = match intent.workflow_ref.as_deref() {
            Some(workflow_ref) => required_admission_value(workflow_ref, "workflow")?.to_string(),
            None if intent.change_request.is_some() => "single-agent-shepherd".to_string(),
            None => inherited.value.clone(),
        };
        let override_layer = if intent.standing_role.is_some() { "convoy:standing" } else { "dispatch" };
        cascade.set(
            "workflow",
            &workflow_ref,
            if intent.workflow_ref.is_some() {
                override_layer
            } else if intent.change_request.is_some() {
                "change-request"
            } else {
                &inherited.layer
            },
        );
        let templates = &self.kinds.workflow_templates;
        let owners = cascade.project_chain.iter().rev();
        let mut found = None;
        for owner in owners {
            let scoped = flotilla_charter::ops_entry::materialized_workflow_name(owner, &workflow_ref);
            match templates.get(namespace, &scoped).await {
                Ok(workflow) => {
                    if workflow.metadata.annotations.get(MATERIALIZED_PROJECT_ANNOTATION).is_some_and(|declared| declared != owner) {
                        return Err(format!("workflow template {scoped} is materialized by another project"));
                    }
                    found = Some(workflow);
                    break;
                }
                Err(ResourceError::NotFound { .. }) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        let mut workflow = match found {
            Some(workflow) => workflow,
            None => templates
                .get(namespace, &workflow_ref)
                .await
                .map_err(|error| format!("workflow template {workflow_ref} for project {project_ref}: {error}"))?,
        };
        if workflow.metadata.annotations.get(MATERIALIZED_PROJECT_ANNOTATION).is_some_and(|owner| !cascade.project_chain.contains(owner)) {
            return Err(format!("workflow template {workflow_ref} is materialized by another project"));
        }
        let (weights, version) = self.dispatch_weights(namespace).await?;
        let features = flotilla_resources::convoy_features(labels.iter().map(String::as_str), &intent.features);
        // `--surface` first, then the workflow's own (a conversation's agent view, #4958); without
        // either the draw takes the weights' default.
        let surface = intent.surface.as_deref().map(flotilla_resources::DispatchSurface::parse).transpose()?.or(workflow.spec.surface);
        // Accounts first (#5044): what no usable account can run is dropped before the draw, and
        // the account itself is drawn once the work is placed.
        let pins = account_pins(&intent.account_pins)?;
        for (role, credential) in &pins {
            cascade.set(&format!("roles.{role}.{ACCOUNT_SETTING}"), credential, override_layer);
        }
        let harnesses: Vec<&str> = weights.harnesses.keys().map(String::as_str).collect();
        let usage = crate::account_access::Usage {
            readings: &*self.runtime.usage_readings,
            reserve: weights.reserve_percent.map(|reserve| reserve.0),
        };
        let accounts = crate::account_access::usable_accounts(
            &self.account_access(),
            self.runtime.accounts,
            namespace,
            Some(project_ref),
            repositories,
            &workflow.spec,
            &harnesses,
            &pins,
            usage,
            flotilla_schema::Timestamp::from_datetime(&self.runtime.clock.now()),
        )
        .await?;
        for feature in &intent.features {
            if !weights.features.contains_key(feature) {
                self.note(format!("feature `{feature}` has no row in the dispatch weights, so it changes no odds"));
            }
        }
        let weights_layer = if version == "builtin" { "builtin" } else { "fleet:DispatchWeights" };
        let random = Arc::clone(&self.runtime.random);
        let pick = match self.previewing() {
            true => crate::agent_draw::Pick::Likeliest,
            false => crate::agent_draw::Pick::Random(&*random),
        };
        let mut supposed = BTreeMap::new();
        self.with_preview(|log| supposed = log.supposed().clone());
        let draw = AgentDraw {
            supposed: &supposed,
            weights: &weights,
            version,
            features: &features,
            surface,
            surface_requested: intent.surface.is_some(),
            accounts: &accounts,
            pick,
        };
        self.with_preview(|log| {
            log.drawing(crate::preview::Drawing {
                workflow: workflow.spec.clone(),
                cascade: cascade.clone(),
                weights: weights.clone(),
                surface: surface.unwrap_or(weights.surface_default),
                surface_layer: match (intent.surface.is_some(), workflow.spec.surface.is_some()) {
                    (true, _) => override_layer.to_owned(),
                    (false, true) => "convoy:workflow".to_owned(),
                    (false, false) => weights_layer.to_owned(),
                },
                features: features.clone(),
                accounts: accounts.clone(),
            });
            log.stage(crate::preview::Stage::Agents);
        });
        let decisions = choose_agents(&mut workflow.spec, &mut cascade, &intent.agent_overrides, override_layer, &draw)?;
        for note in &decisions.notes {
            self.note(note.clone());
        }
        self.with_preview(|log| {
            log.workings(decisions.roles.iter().filter_map(|(role, decision)| Some((role.clone(), decision.agent.clone()?))).collect())
        });
        *self.runtime.agent_decisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(decisions);
        if purpose == PlacementPurpose::Admission {
            self.runtime.resolve_convoy_skills(&cascade, intent, &mut workflow.spec).await?;
            validate_fork_workflow_admission(&*self.kinds.repositories, namespace, repositories, &workflow_ref, &workflow.spec).await?;
        }
        workflow.spec.cascade = Some(Box::new(cascade));
        Ok((workflow_ref, workflow.spec))
    }

    async fn compose_convoy_needs(
        &self,
        namespace: &str,
        project: &ProjectSpec,
        issues: &[ConvoyIssue],
        intent: &flotilla_protocol::ConvoyStartIntent,
        workflow: &mut WorkflowTemplateSpec,
    ) -> Result<BTreeSet<CapabilityNeed>, String> {
        self.compose_placement_needs(namespace, project, issues, intent, workflow, PlacementPurpose::Admission).await
    }

    async fn compose_placement_needs(
        &self,
        _namespace: &str,
        project: &ProjectSpec,
        issues: &[ConvoyIssue],
        intent: &flotilla_protocol::ConvoyStartIntent,
        workflow: &mut WorkflowTemplateSpec,
        purpose: PlacementPurpose,
    ) -> Result<BTreeSet<CapabilityNeed>, String> {
        let mut common = BTreeSet::new();
        for issue in issues {
            common.extend(issue.placement_needs().0);
        }
        for value in &intent.needs {
            common.insert(parse_ad_hoc_capability_need(value)?);
        }
        let mut union = BTreeSet::new();
        for vessel in &mut workflow.vessels {
            let mut vessel_needs = BTreeSet::new();
            for crew in &mut vessel.crew {
                crew.needs.extend(common.iter().cloned());
                if let Some(standing) = project.role_needs.get(&crew.role) {
                    crew.needs.extend(standing.iter().filter(|need| **need != CapabilityNeed::matrix_placeholder()).cloned());
                }
                if let CrewSource::Agent { selector, .. } = &crew.source {
                    if purpose == PlacementPurpose::Routing {
                        vessel_needs.extend(crew.needs.iter().cloned());
                        continue;
                    }
                    let requirement = AgentRequirement::of_selector(selector)?;
                    if let Some(minimum) = minimum_harness_version(&requirement.adapter) {
                        crew.needs
                            .insert(CapabilityNeed::Harness { adapter: requirement.adapter.clone(), minimum_version: minimum.to_string() });
                    }
                    if fed_shape(&requirement.adapter, selector.shape.as_deref()).is_some() {
                        crew.needs.insert(CapabilityNeed::Capability(FEARNOUGHT_NEED.to_owned()));
                    }
                    // Account/model entitlement is unknown. Host login probes,
                    // including persisted results, cannot authorize or refuse
                    // work using the credential selected by its actual grant.
                }
                vessel_needs.extend(crew.needs.iter().cloned());
            }
            for left in &vessel_needs {
                for right in &vessel_needs {
                    if left.conflicts_with(right) {
                        return Err(format!("vessel {} has conflicting needs `{left}` and `{right}`", vessel.name));
                    }
                }
            }
            union.extend(vessel_needs);
        }
        Ok(union)
    }

    /// Decide placement. A refusal while a candidate's host has yet to publish facts for a kind it
    /// was just given (#4899), or its look at one got no answer (#6152), means not yet placeable, not
    /// unplaceable: wait for the host to publish, following its changes, and decide again. A start
    /// within [`placement_wait::telling`] waits for as long as the host is there.
    async fn decide_capability_placement(
        &self,
        context: &PlacementContext<'_>,
        workflow: &WorkflowTemplateSpec,
        needs: &BTreeSet<CapabilityNeed>,
    ) -> Result<(PlacementResolution, Vec<String>), String> {
        if context.purpose != PlacementPurpose::Admission || self.previewing() {
            return self.decide_capability_placement_once(context, workflow, needs, &mut Vec::new()).await;
        }
        // Following begins before the decision, so a publication during it is not missed. A start
        // decides on its request's snapshot, which nothing changes: the start waits, and takes a
        // new one (`decide_awaited_placements`).
        let mut wait = placement_wait::LookWait::following(&*self.kinds.hosts, context.namespace).await;
        loop {
            let mut looks = Vec::new();
            let refused = match Box::pin(self.decide_capability_placement_once(context, workflow, needs, &mut looks)).await {
                Ok(placed) => return Ok(placed),
                Err(refused) => refused,
            };
            match &mut wait {
                Ok(wait) => {
                    if !wait.goes_on(&looks, self.runtime.clock).await {
                        return Err(refused);
                    }
                }
                Err(_) => {
                    *self.looks.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = looks;
                    return Err(refused);
                }
            }
        }
    }

    /// [`Self::decide_vessel_placements`] for a start, on its request's snapshot. While that is
    /// refused for want of looks at hosts, waits for them, and decides on the hosts and kinds as
    /// they then are.
    async fn decide_awaited_placements(
        &mut self,
        context: &PlacementContext<'_>,
        workflow: &mut WorkflowTemplateSpec,
    ) -> Result<VesselPlacements, String> {
        let live = self.runtime.builds.kinds;
        let mut wait = None;
        loop {
            // A decision may split vessels before it is refused.
            let mut decided = workflow.clone();
            let refused = match Box::pin(self.decide_vessel_placements(context, &mut decided)).await {
                Ok(placements) => {
                    *workflow = decided;
                    return Ok(placements);
                }
                Err(refused) => refused,
            };
            let looks = std::mem::take(&mut *self.looks.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            if looks.is_empty() {
                return Err(refused);
            }
            match &mut wait {
                // What was published since the snapshot was taken is read before any wait.
                None => {
                    let following = placement_wait::LookWait::following(&*live.hosts, context.namespace).await;
                    wait = Some(following.map_err(|error| format!("{refused}: {error}"))?);
                }
                Some(wait) => {
                    if !wait.goes_on(&looks, self.runtime.clock).await {
                        return Err(refused);
                    }
                }
            }
            self.read_hosts_again(live, context.namespace).await?;
        }
    }

    /// Takes the hosts and fulfilment kinds as they now are, with none of its vessels placed.
    async fn read_hosts_again(&mut self, live: &AdmissionKinds, namespace: &str) -> Result<(), String> {
        let every = StoreQuery { include_replicas: true, ..Default::default() };
        let hosts = live.hosts.query(namespace, &every).await.map_err(|error| error.to_string())?;
        let kinds = live.fulfilment_kinds.query(namespace, &every).await.map_err(|error| error.to_string())?;
        self.occupancy = capped_occupancy(live, &hosts)?;
        let mut snapshot = RequestSnapshot::new(self.runtime.home.clone(), namespace);
        snapshot.insert::<ResourceHost>(ReadResourceList { items: hosts })?;
        snapshot.insert::<FulfilmentKind>(ReadResourceList { items: kinds })?;
        snapshot.copy_unreadable(&*live.hosts).await?;
        snapshot.copy_unreadable(&*live.fulfilment_kinds).await?;
        let read = AdmissionKinds::of_snapshot(&snapshot.finish(), Arc::clone(&live.crews));
        (self.kinds.hosts, self.kinds.fulfilment_kinds) = (read.hosts, read.fulfilment_kinds);
        (self.placed_here, self.units_here, self.drydock_here) = Default::default();
        Ok(())
    }

    /// The looks awaited at candidate kinds on ready hosts that have no facts yet. A pin narrows the
    /// candidates to the kind it names.
    async fn facts_awaited(&self, context: &PlacementContext<'_>) -> Result<Vec<AwaitedLook>, String> {
        let PlacementContext { namespace, intent, .. } = *context;
        let pin = intent.placement_policy.as_deref();
        let kinds = self.kinds.fulfilment_kinds.query(namespace, &StoreQuery { include_replicas: true, ..Default::default() }).await;
        let mut looks = Vec::new();
        for kind in home_copy_wins_by_name(kinds.map_err(|error| error.to_string())?) {
            if pin.is_some_and(|pin| pin != kind.metadata.name) || is_prepared_snapshot(&kind.metadata.labels, PLACEMENT_SNAPSHOT_KIND) {
                continue;
            }
            // Only realisations whose host probes them publish facts a request can wait for.
            let probed = matches!(
                kind.spec.realisation,
                FulfilmentRealisation::HostDirect
                    | FulfilmentRealisation::DockerPerVessel { image: Some(flotilla_resources::PlacementImageSource::Literal(_)) }
            );
            if !probed {
                continue;
            }
            let hosts: &dyn KindQueried<ResourceHost> = &*self.kinds.hosts;
            let Ok(target) = named_placement_host(hosts, namespace, &kind).await else { continue };
            let Ok(host) = authoritative_placement_host(hosts, namespace, &target, &kind.metadata.name).await else { continue };
            // An SSH host's facts are not published by a pass of its own, so none is awaited.
            if is_ssh_host(&host) || host.status.as_ref().is_none_or(|status| status.fulfilment_facts.contains_key(&kind.metadata.name)) {
                continue;
            }
            let what = format!("host `{}` to look at placement `{}` for the first time", target.display_name, kind.metadata.name);
            looks.extend(AwaitedLook::at(&host, self.runtime.clock.now(), what));
        }
        Ok(looks)
    }

    /// The refused clones still standing of the repositories `workflow`'s vessels work in, by the
    /// environment each is in: its host cannot make a checkout of one.
    async fn refused_clones(
        &self,
        context: &PlacementContext<'_>,
        workflow: &WorkflowTemplateSpec,
    ) -> Result<BTreeMap<String, clone_records::CloneRecord>, String> {
        let needed = context.repositories.iter().map(|repository| &repository.repo_ref).filter(|key| !context.adopted.contains_key(key));
        let needed = needed.filter(|key| {
            workflow.vessels.is_empty()
                || workflow.vessels.iter().any(|vessel| vessel.repository_refs.as_ref().is_none_or(|refs| refs.contains(key)))
        });
        let needed = needed.cloned().collect::<BTreeSet<_>>();
        if needed.is_empty() {
            return Ok(BTreeMap::new());
        }
        let reads = Arc::clone(self.runtime.lifecycle_reads);
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            let clones = reads.clones()?;
            let mut refused = BTreeMap::new();
            for repository in needed {
                refused.extend(clone_records::standing_refusals(clones.of_repository(&repository)?));
            }
            Ok(refused)
        }))
        .await
        .map_err(|error| format!("read refused clones: {error}"))?
    }

    /// What `workflow`'s vessels would clone inside themselves, with the grants they would have.
    async fn vessel_clones(&self, context: &PlacementContext<'_>, workflow: &WorkflowTemplateSpec) -> Result<VesselClones, String> {
        let PlacementContext { namespace, project_ref, repositories, github, .. } = *context;
        let access = self.account_access();
        let mut workflow = workflow.clone();
        // Credentials that do not resolve fail the start on any kind, once one is chosen, which says why.
        if resolve_workflow_credentials(&access, namespace, Some(project_ref), repositories, &mut workflow, github).await.is_err() {
            return Ok(VesselClones::default());
        }
        let discovery = self.runtime.discovery;
        let reads = CloneReads {
            namespace,
            credentials: &*access.credentials,
            forges: &*self.kinds.forges,
            lifecycle: self.runtime.lifecycle_reads,
            anonymous: &discovery.anonymous_reads,
            runner: (!self.previewing()).then_some(&*discovery.runner),
        };
        VesselClones::read(reads, repositories, &workflow).await
    }

    /// Why fulfilment kind `pin` was not found.
    async fn kind_not_found(&self, pin: &str) -> Result<String, String> {
        let unread = self.kinds.fulfilment_kinds.unreadable().await.map_err(|error| error.to_string())?;
        Ok(unreadable::not_found(&unread, pin, format!("fulfilment kind `{pin}` does not exist")))
    }

    /// Decides placement on what is known now. `looks` is given each look at a host without which a
    /// kind was refused.
    async fn decide_capability_placement_once(
        &self,
        context: &PlacementContext<'_>,
        workflow: &WorkflowTemplateSpec,
        needs: &BTreeSet<CapabilityNeed>,
        looks: &mut Vec<AwaitedLook>,
    ) -> Result<(PlacementResolution, Vec<String>), String> {
        let PlacementContext { namespace, project_ref, intent, purpose, .. } = *context;
        let pin = intent.placement_policy.as_deref();
        let escalation_reason = intent.escalation_reason.as_deref();
        // Admission's own snapshots are kinds too, frozen for their convoys; none is a candidate.
        let kinds = home_copy_wins_by_name(
            self.kinds
                .fulfilment_kinds
                .query(namespace, &StoreQuery { include_replicas: true, ..Default::default() })
                .await
                .map_err(|error| error.to_string())?,
        )
        .into_iter()
        .filter(|kind| !is_prepared_snapshot(&kind.metadata.labels, PLACEMENT_SNAPSHOT_KIND))
        .collect::<Vec<_>>();
        let hosts = home_copy_wins_by_name(
            self.kinds
                .hosts
                .query(namespace, &StoreQuery { include_replicas: true, ..Default::default() })
                .await
                .map_err(|error| error.to_string())?,
        );
        let mut rejected = crate::support::closed_host_refusals(&hosts, &kinds);
        let on_host: BTreeSet<String> = kinds
            .iter()
            .filter(|kind| kind.spec.realisation == FulfilmentRealisation::HostDirect)
            .map(|kind| kind.metadata.name.clone())
            .collect();
        if purpose == PlacementPurpose::Routing {
            if let Some(pin) = pin {
                if let Some(closed) = rejected.iter().find(|refusal| refusal.kind == pin) {
                    return Err(format!("fulfilment kind `{pin}` is not offered: {}", closed.reason));
                }
                let kind = kinds.into_iter().find(|kind| kind.metadata.name == pin);
                let Some(kind) = kind else { return Err(self.kind_not_found(pin).await?) };
                return Ok((PlacementResolution::selected(kind), Vec::new()));
            }
            if kinds.is_empty() {
                return Ok((PlacementResolution::none(), Vec::new()));
            }
        }
        if kinds.is_empty() && rejected.is_empty() {
            unreadable::none(self.kinds.fulfilment_kinds.unreadable().await.map_err(|error| error.to_string())?)?;
            return Err(match needs.iter().next() {
                Some(need) => format!("no fulfilment kind covers role need `{need}`"),
                None => "no fulfilment kind is registered".to_string(),
            });
        }
        if let Some(pin) = pin {
            if !kinds.iter().any(|kind| kind.metadata.name == pin) && !rejected.iter().any(|refusal| refusal.kind == pin) {
                return Err(self.kind_not_found(pin).await?);
            }
        }
        // Routing takes the records of another home as hints, and refuses on none of them.
        let refused_clones =
            if purpose == PlacementPurpose::Admission { self.refused_clones(context, workflow).await? } else { BTreeMap::new() };
        let vessel_clones = tokio::sync::OnceCell::new();
        // The kinds whose vessels clone inside themselves what it is not known they can, and why.
        let mut clones_not_known = BTreeMap::new();
        let mut candidates = Vec::new();
        let composed_images = tokio::sync::OnceCell::new();
        let declared = self.runtime.discovery.capabilities.as_ref();
        // An agent no kind could run is the workflow's fault, never each kind's.
        let requesters = crate::account_access::requesters(&self.runtime.discovery.account_declarations(), workflow)?;
        if purpose == PlacementPurpose::Admission {
            looks.extend(self.facts_awaited(context).await?);
        }
        for mut kind in kinds {
            // A drydock kind places on the host driving its drydockd; one no host drives is unmet.
            let host_ref = match &kind.spec.realisation {
                FulfilmentRealisation::Drydock { drydock, .. } => crate::support::drydock_driver(hosts.iter(), drydock),
                FulfilmentRealisation::RetiredCloudSandbox => Err("a retired cloud sandbox kind is never selected".to_string()),
                _ => Ok(kind.spec.host_ref.clone()),
            };
            let host_ref = match host_ref {
                Ok(host_ref) => host_ref,
                Err(reason) => {
                    let target_host =
                        PlacementTargetHost { reference: CanonicalHostId::resolved(String::new()), display_name: String::new() };
                    if let FulfilmentRealisation::Drydock { drydock, .. } = &kind.spec.realisation {
                        // A pinned start is not helped by what another kind turns out to have.
                        let eligible = purpose == PlacementPurpose::Admission && pin.is_none_or(|pin| pin == kind.metadata.name);
                        looks.extend(hosts.iter().filter(|_| eligible).filter_map(|host| {
                            let why = crate::support::drydockd_away(host, drydock)?;
                            let what = format!("host `{}` to reach drydockd `{drydock}`: {why}", host.spec.display_name);
                            AwaitedLook::at(host, self.runtime.clock.now(), what)
                        }));
                    }
                    rejected.push(PlacementRefusal { kind: kind.metadata.name.clone(), target_host, reason });
                    continue;
                }
            };
            let canonical_kind_host = flotilla_resources::canonical_host_id(hosts.iter(), &host_ref);
            let target_ref =
                canonical_kind_host.as_ref().ok().and_then(Clone::clone).unwrap_or_else(|| CanonicalHostId::resolved(host_ref.clone()));
            let host = hosts.iter().find(|host| host.metadata.name == target_ref.as_str());
            let target_host = PlacementTargetHost {
                reference: target_ref,
                display_name: host
                    .map(|host| host.spec.display_name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| host_ref.clone()),
            };
            let kind_name = kind.metadata.name.clone();
            let refusal = |reason: String| PlacementRefusal { kind: kind_name.clone(), target_host: target_host.clone(), reason };
            if host.is_some_and(|host| crate::account_access::captures(&kind.spec.realisation, host)) {
                if let Some(reason) = crate::account_access::capture_refusal(&requesters) {
                    rejected.push(refusal(reason));
                    continue;
                }
            }
            let canonical_kind_host = match canonical_kind_host {
                Ok(host) => host,
                Err(error) => {
                    rejected.push(refusal(error));
                    continue;
                }
            };
            let host_ref = canonical_kind_host.as_ref().map(ToString::to_string).unwrap_or(host_ref);
            if !kind.spec.host_ref.is_empty() {
                kind.spec.host_ref.clone_from(&host_ref);
            }
            // Whether a drydock has room is its drydockd's to say, and it is asked below (#6076).
            let drydock = matches!(kind.spec.realisation, FulfilmentRealisation::Drydock { .. });
            let vessel_cap = host.filter(|_| !drydock).and_then(|host| host.spec.vessel_cap(&kind.spec.realisation));
            let single_tenant = host.is_some_and(|host| host.spec.single_tenant);
            if host.is_some_and(is_ssh_host) && vessel_cap.is_none() && pin != Some(kind.metadata.name.as_str()) {
                rejected.push(refusal(SSH_HOST_PIN_ONLY.to_string()));
                continue;
            }
            // A convoy waits until all its vessels on a host fit, so one
            // that needs more vessels there than the cap could never start.
            let placed_here = self.placed_here(&host_ref);
            let needed = workflow.vessels.len().max(1) as u32 + placed_here;
            if let Some(cap) = vessel_cap.filter(|cap| needed > *cap) {
                rejected.push(refusal(format!("convoy needs {needed} vessels here, more than the host's cap of {cap}")));
                continue;
            }
            // As its vessels, so the units they hold for as long as they live.
            if let Some((unit, needed, allowed)) = self.units_past_host(declared, workflow, &host_ref, host.map(|host| &host.spec)) {
                rejected.push(refusal(format!("convoy needs {needed} of {unit} here, more than the {allowed} its host allows")));
                continue;
            }
            let facts = host.and_then(|host| host.status.as_ref()).and_then(|status| status.fulfilment_facts.get(&kind.metadata.name));
            // A kind that omits its image realises each vessel's composed
            // image: resolution provides every image need or refuses, naming it.
            let composed = match &kind.spec.realisation {
                FulfilmentRealisation::Drydock { image: None, .. }
                    if crate::image_build::fleet_image_cache(&*self.kinds.designations, namespace).await?.is_none() =>
                {
                    rejected.push(refusal(crate::image_build::CLOUD_IMAGE_CACHE_MISSING.to_string()));
                    continue;
                }
                FulfilmentRealisation::DockerPerVessel { image: None } | FulfilmentRealisation::Drydock { image: None, .. } => {
                    match composed_images
                        .get_or_init(|| resolve_vessel_images(&self.kinds, namespace, project_ref, workflow, declared))
                        .await
                    {
                        Ok(images) => Some(images),
                        Err(error) => {
                            rejected.push(refusal(error.clone()));
                            continue;
                        }
                    }
                }
                _ => None,
            };
            // Remote image testimony is checked inside the actual sandbox before
            // crew launch. Host privileges and other grants are never deferred.
            let cloud_probe = drydock;
            let image_covers = |need: &CapabilityNeed| {
                !declared.host_gives(need)
                    && (composed.is_some() && declared.image_gives(need) || cloud_probe && need.requires_guest_probe())
            };
            let unknown = |need: &CapabilityNeed| facts.and_then(|facts| need.unknown_in(declared, facts));
            // A pinned start is not helped by what another kind turns out to have.
            let eligible = pin.is_none_or(|pin| pin == kind_name);
            let mut await_look = |what: String| {
                let what = format!("host `{}` {what}", target_host.display_name);
                looks.extend(host.filter(|_| eligible).and_then(|host| AwaitedLook::at(host, self.runtime.clock.now(), what)));
            };
            let sought = |item: String, message: &str| {
                format!("to look for {item} in placement `{kind_name}`, as its last look did not say: {message}")
            };
            let structurally_missing = needs
                .iter()
                .filter(|need| {
                    !image_covers(need)
                        && !declared.host_gives(need)
                        && unknown(need).is_none()
                        && match need {
                            CapabilityNeed::GuiSession => !kind.spec.grants.contains(&FulfilmentGrant::gui_session()),
                            CapabilityNeed::Toolchain(_) | CapabilityNeed::Harness { .. } => false,
                            _ => !need.covered_by(declared, &kind.spec.grants, None),
                        }
                })
                .collect::<Vec<_>>();
            if !structurally_missing.is_empty() {
                rejected.push(refusal(format!(
                    "uncovered {}",
                    structurally_missing.iter().map(|need| format!("`{need}`")).collect::<Vec<_>>().join(", ")
                )));
                continue;
            }
            if purpose == PlacementPurpose::Admission
                && facts.is_none()
                && composed.is_none()
                && !cloud_probe
                && needs
                    .iter()
                    .any(|need| matches!(need, CapabilityNeed::GuiSession | CapabilityNeed::Toolchain(_) | CapabilityNeed::Harness { .. }))
            {
                rejected.push(refusal(format!("facts not yet observed for kind {}", kind.metadata.name)));
                continue;
            }
            let missing =
                needs.iter().filter(|need| !image_covers(need) && !need.covered_by(declared, &kind.spec.grants, facts)).collect::<Vec<_>>();
            if purpose == PlacementPurpose::Admission && !missing.is_empty() {
                if missing.iter().all(|need| unknown(need).is_some_and(CapabilityFinding::is_awaited)) {
                    for need in &missing {
                        await_look(sought(format!("`{need}`"), unknown(need).map_or("", |finding| finding.message.as_str())));
                    }
                }
                rejected.push(refusal(format!(
                    "uncovered {}",
                    missing
                        .iter()
                        .map(|need| {
                            match need {
                                _ if unknown(need).is_some() && !declared.host_gives(need) => {
                                    format!("`{need}` (not known: {})", unknown(need).map_or("", |finding| finding.message.as_str()))
                                }
                                CapabilityNeed::Harness { adapter, .. } => {
                                    let observed = facts.and_then(|facts| facts.harnesses.get(adapter));
                                    format!(
                                        "`{need}` (observed {adapter} {})",
                                        observed.map_or("unknown", |harness| harness.version.as_str())
                                    )
                                }
                                _ if declared.host_gives(need) => format!("`{need}` ({})", declared.unmet(need, facts)),
                                _ => format!("`{need}`"),
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
                continue;
            }
            let mut selected = kind.clone();
            if purpose == PlacementPurpose::Admission {
                let unready = host.and_then(|host| crate::support::provider_readiness_unknown(host, &kind));
                if let Some(reason) = &unready {
                    await_look(format!("to say whether its provider for placement `{kind_name}` is ready: {reason}"));
                }
                let unknown_agents =
                    unknown_agent_adapters(&*self.kinds.hosts, namespace, workflow, &kind, facts).await.unwrap_or_default();
                let checked = async {
                    let provider = resolve_placement_provider(&*self.kinds.hosts, namespace, &mut selected).await?;
                    // A drydock's vessel works in the host's clones only where its provider stores there.
                    let host_clones = match &selected.spec.realisation {
                        FulfilmentRealisation::HostDirect | FulfilmentRealisation::DockerPerVessel { .. } => true,
                        FulfilmentRealisation::Drydock { .. } => provider.storage_host.as_deref() == Some(target_host.reference.as_str()),
                        FulfilmentRealisation::RetiredCloudSandbox => false,
                    };
                    if let Some(clone) = refused_clones
                        .get(&flotilla_resources::host_direct_environment_name(target_host.reference.as_str()))
                        .filter(|_| host_clones)
                    {
                        let LifecycleReading::GaveUp { cause, .. } = &clone.reading else { unreachable!("a refused clone gave up") };
                        return Err(format!(
                            "{}; `flotilla reconcile clone {}` there tries it again",
                            clone_records::gave_up(&clone.name, &clone.spec.url, &target_host.display_name, cause),
                            clone.clone_name()
                        ));
                    }
                    if drydock {
                        let clones = vessel_clones.get_or_try_init(|| self.vessel_clones(context, workflow)).await?;
                        if let Some(reason) = clones.refusal(&kind_name, !host_clones) {
                            return Err(reason);
                        }
                        if let Some(unknown) = clones.not_known().filter(|_| !host_clones) {
                            clones_not_known.insert(kind_name.clone(), unknown);
                        }
                    }
                    // A literal image is checked now; composed images freeze per vessel once the
                    // placement is final.
                    if let FulfilmentRealisation::DockerPerVessel {
                        image: Some(image @ flotilla_resources::PlacementImageSource::Literal(_)),
                    } = &selected.spec.realisation
                    {
                        image.resolve()?;
                    }
                    Ok(())
                };
                let checked: Result<(), String> = checked.await;
                // No look helps one its provider is known to refuse.
                if checked.is_ok() || unready.is_some() {
                    for (adapter, why) in &unknown_agents {
                        await_look(sought(format!("agent `{adapter}`"), why));
                    }
                }
                let agents = async {
                    if unknown_agents.is_empty() {
                        return validate_workflow_agent_adapters(&*self.kinds.hosts, namespace, workflow, Some(&selected), true).await;
                    }
                    let unknown =
                        |(adapter, why): &(String, String)| format!("agent adapter `{adapter}` is not known yet to be there: {why}");
                    Err(unknown_agents.iter().map(unknown).collect::<Vec<_>>().join("; "))
                };
                let checked = match checked {
                    Ok(()) => agents.await,
                    refused => refused,
                };
                if let Err(reason) = checked {
                    rejected.push(refusal(reason));
                    continue;
                }
            }
            let free_slots = match (vessel_cap, host) {
                (Some(cap), Some(host)) => {
                    Some(self.vessel_occupancy(&host.metadata.name)?.free_slots(cap).saturating_sub(self.placed_here(&host_ref)))
                }
                _ => None,
            };
            let crew_pool_missing = facts.is_some_and(|facts| facts.crew_pool_missing == Some(true));
            let missing_agents = host
                .and_then(|host| host.status.as_ref())
                .filter(|status| status.sleeping_until.is_none_or(|until| until <= self.runtime.clock.now()))
                .and_then(|status| missing_agents_refusal(&kind, &host_ref, status));
            let host_ready = host.and_then(|host| host.status.as_ref()).is_some_and(|status| {
                let mut status = status.clone();
                status.apply_heartbeat_readiness(self.runtime.clock.now());
                status.ready && missing_agents.is_none()
            });
            let sleeping_until = host.and_then(|host| host.status.as_ref()).and_then(|status| status.sleeping_until);
            // A sleeping host may queue work for its wake-up time, when its agents are judged. A host
            // that is simply not ready cannot be admitted, even when it
            // is the only fulfilment that covers the requested needs.
            if purpose == PlacementPurpose::Admission {
                if let Some(reason) = unready_placement_refusal(
                    &kind.metadata.name,
                    &host_ref,
                    host.and_then(|host| host.status.as_ref()),
                    self.runtime.clock.now(),
                )
                .or(missing_agents)
                {
                    rejected.push(refusal(reason));
                    continue;
                }
            }
            let image_cost = image_placement_cost(
                &*self.kinds.designations,
                namespace,
                host,
                crate::support::provider_instance(&selected),
                &kind.spec.realisation,
                composed.map(|images| images.values().map(|image| image.identity.as_str()).collect::<BTreeSet<_>>()),
                Arc::clone(self.runtime.lifecycle_reads),
            )
            .await?;
            candidates.push(KindCandidate {
                kind,
                host_ref,
                placement: PlacementResolution::selected(selected),
                free_slots,
                crew_pool_missing,
                vessel_cap,
                single_tenant,
                host_ready,
                sleeping_until,
                image_cost,
                room: None,
            });
        }
        if purpose == PlacementPurpose::Admission {
            self.ask_rooms(&mut candidates, workflow).await;
            // What will never fit is refused here; what is full now may have room by its turn.
            candidates.retain(|candidate| {
                let Some(Room::No { reason, lasting: true }) = &candidate.room else { return true };
                let host = hosts.iter().find(|host| host.metadata.name == candidate.host_ref);
                let display_name = host.map(|host| host.spec.display_name.clone()).filter(|name| !name.is_empty());
                rejected.push(PlacementRefusal {
                    kind: candidate.kind.metadata.name.clone(),
                    target_host: PlacementTargetHost {
                        reference: CanonicalHostId::resolved(candidate.host_ref.clone()),
                        display_name: display_name.unwrap_or_else(|| candidate.host_ref.clone()),
                    },
                    reason: reason.clone(),
                });
                false
            });
            self.with_preview(|log| {
                let vessel = workflow.vessels.first().map_or("", |vessel| vessel.name.as_str());
                let viable = candidates.iter().map(|candidate| {
                    let host = hosts.iter().find(|host| host.metadata.name == candidate.host_ref);
                    let host = host.map(|host| host.spec.display_name.clone()).filter(|name| !name.is_empty());
                    let name = candidate.kind.metadata.name.clone();
                    let host = host.unwrap_or_else(|| candidate.host_ref.clone());
                    let mut machine = Machine::new(&name, &candidate.host_ref, host, !on_host.contains(&name));
                    machine.room = candidate.room.clone();
                    (name, machine)
                });
                let refused = rejected.iter().map(|refusal| {
                    let host = &refusal.target_host;
                    let mut machine =
                        Machine::new(&refusal.kind, host.reference.as_str(), host.display_name.clone(), !on_host.contains(&refusal.kind));
                    // One taken only when it is pinned can still be chosen.
                    match refusal.reason == SSH_HOST_PIN_ONLY {
                        true => machine.condition = Some(refusal.reason.clone()),
                        false => machine.refused = Some(refusal.reason.clone()),
                    }
                    (refusal.kind.clone(), machine)
                });
                log.machines(vessel, viable.chain(refused).collect());
            });
        }
        if candidates.is_empty() {
            let role_needs = workflow
                .vessels
                .iter()
                .flat_map(|vessel| vessel.crew.iter())
                .flat_map(|crew| crew.needs.iter().map(move |need| format!("role {} need `{need}`", crew.role)))
                .collect::<Vec<_>>();
            let covered = if role_needs.is_empty() { "the workflow".to_string() } else { role_needs.join(", ") };
            return Err(format!(
                "no fulfilment kind covers {covered}; candidates: {}",
                rejected.iter().map(|refusal| format!("{}: {}", refusal.kind, refusal.reason)).collect::<Vec<_>>().join("; ")
            ));
        }
        let placement_tiebreak = self.runtime.fulfilment_decider.for_admission(needs, self.runtime.clock.now());
        // Hold scarce platform capacity only when unreserved capacity also covers the needs.
        let has_unreserved = candidates.iter().any(|candidate| !placement_tiebreak.reserved(candidate));
        let mut reserved = Vec::new();
        if pin.is_none() && has_unreserved {
            (candidates, reserved) = candidates.into_iter().partition(|candidate| !placement_tiebreak.reserved(candidate));
        }
        // A single-tenant host's reach ranks as contained (#4002).
        let ranked =
            |candidate: &KindCandidate| flotilla_resources::least_privilege_grants(&candidate.kind.spec.grants, candidate.single_tenant);
        let minimal = candidates
            .iter()
            .filter(|candidate| {
                let grants = ranked(candidate);
                !candidates.iter().any(|other| {
                    let other_grants = ranked(other);
                    other.kind.metadata.name != candidate.kind.metadata.name && other_grants.is_subset(&grants) && other_grants != grants
                })
            })
            .map(|candidate| candidate.kind.metadata.name.clone())
            .collect::<BTreeSet<_>>();
        candidates.sort_by(|left, right| placement_tiebreak.compare(left, right));
        let index = match pin {
            Some(pin) => candidates.iter().position(|candidate| candidate.kind.metadata.name == pin).ok_or_else(|| {
                format!(
                    "pinned fulfilment `{pin}` cannot cover vessel needs; candidates: {}",
                    rejected.iter().map(|refusal| format!("{}: {}", refusal.kind, refusal.reason)).collect::<Vec<_>>().join("; ")
                )
            })?,
            None => candidates.iter().position(|candidate| minimal.contains(&candidate.kind.metadata.name)).expect("nonempty minimal set"),
        };
        let chosen_kind = candidates[index].kind.metadata.name.clone();
        let selected_reserved = placement_tiebreak.reserved(&candidates[index]);
        let allocation = FulfilmentAllocation {
            chosen_kind,
            reservation_reason: (selected_reserved && !has_unreserved).then(|| "no unreserved capacity covers the needs".to_string()),
            candidates: candidates
                .iter()
                .chain(reserved.iter())
                .map(|candidate| FulfilmentAllocationCandidate {
                    kind: candidate.kind.metadata.name.clone(),
                    host: candidate.host_ref.clone(),
                    cost_class: candidate.kind.spec.cost_class.to_string(),
                    host_ready: candidate.host_ready,
                    sleeping_until: candidate.sleeping_until,
                    free_vessel_slots: candidate.free_slots,
                    max_vessels: candidate.vessel_cap,
                    single_tenant: candidate.single_tenant,
                    reserved_for_platform: placement_tiebreak.reserved(candidate),
                    minimal: minimal.contains(&candidate.kind.metadata.name),
                    available: placement_tiebreak.available(candidate),
                })
                .collect(),
        };
        // One kind covers the needs, so what is refused from here on no look changes.
        looks.clear();
        let mut selected = candidates.remove(index);
        if purpose == PlacementPurpose::Admission
            && selected_reserved
            && has_unreserved
            && escalation_reason.is_none_or(|reason| reason.trim().is_empty())
        {
            self.with_preview(crate::preview::PreviewLog::escalates);
            return Err(format!(
                "fulfilment `{}` reserves scarce platform capacity; supply --escalation-reason to pin it for work without a platform need",
                selected.kind.metadata.name
            ));
        }
        if purpose == PlacementPurpose::Admission
            && !minimal.contains(&selected.kind.metadata.name)
            && escalation_reason.is_none_or(|reason| reason.trim().is_empty())
        {
            self.with_preview(crate::preview::PreviewLog::escalates);
            return Err(format!(
                "fulfilment `{}` exceeds minimal alternatives {}; supply --escalation-reason",
                selected.kind.metadata.name,
                minimal.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ")
            ));
        }
        if let Some(unknown) = clones_not_known.remove(&selected.kind.metadata.name) {
            match self.previewing() {
                true => self.unchecked(&unknown),
                false => self.note(unknown),
            }
        }
        let alternatives = minimal.iter().filter(|name| **name != selected.kind.metadata.name).cloned().collect::<Vec<_>>();
        for candidate in candidates {
            let policy = candidate.placement.selected.as_ref().expect("validated candidate has policy");
            let target_host = placement_target_host(&*self.kinds.hosts, namespace, policy).await?;
            let rank = if minimal.contains(&candidate.kind.metadata.name) { "minimal alternative" } else { "grants a strict superset" };
            let caveats = [
                Some(rank.to_owned()),
                // It decides before the cost class and the room that the allocation lists.
                Some(format!("{}, for {} {}", candidate.image(), selected.kind.metadata.name, selected.image())),
                candidate.room.as_ref().and_then(Room::why_not).map(|room| room.to_string()),
                clones_not_known.remove(&candidate.kind.metadata.name),
            ];
            selected.placement.viable_not_selected.push(PlacementViableCandidate {
                kind: candidate.kind.metadata.name.clone(),
                target_host,
                reason: caveats.into_iter().flatten().collect::<Vec<_>>().join("; "),
            });
        }
        selected.placement.refused_candidates.extend(rejected);
        selected.placement.allocation = Some(allocation);
        Ok((selected.placement, alternatives))
    }

    async fn decide_vessel_placements(
        &self,
        context: &PlacementContext<'_>,
        workflow: &mut WorkflowTemplateSpec,
    ) -> Result<VesselPlacements, String> {
        let PlacementContext { namespace, project_ref, repositories, intent, github, purpose, .. } = *context;
        let mut vessel_placements = BTreeMap::new();
        let mut image_builds = Vec::new();
        let (placement, minimal_alternatives) = if !workflow.vessels.is_empty() {
            let mut first = None;
            let mut index = 0;
            while index < workflow.vessels.len() {
                let vessel = workflow.vessels[index].clone();
                let needs = vessel.every_need().cloned().collect::<BTreeSet<_>>();
                let mut one = WorkflowTemplateSpec { vessels: vec![vessel.clone()], ..workflow.clone() };
                let (mut resolution, alternatives) = match self.decide_capability_placement(context, &one, &needs).await {
                    Ok(result) => result,
                    // Its parts are placed apart only once what its host has for them all is known.
                    Err(error) if vessel.crew.len() > 1 && !self.awaits_looks() => {
                        let split = vessel
                            .crew
                            .iter()
                            .map(|crew| VesselRequirement {
                                name: format!("{}[{}]", vessel.name, crew.role),
                                crew: vec![crew.clone()],
                                ..vessel.clone()
                            })
                            .collect::<Vec<_>>();
                        let split_names = split.iter().map(|part| part.name.clone()).collect::<Vec<_>>();
                        for other in &mut workflow.vessels {
                            if other.depends_on.iter().any(|dependency| dependency == &vessel.name) {
                                other.depends_on.retain(|dependency| dependency != &vessel.name);
                                other.depends_on.extend(split_names.iter().cloned());
                            }
                        }
                        for rule in workflow.turn_delivery.values_mut() {
                            if rule.to.vessel == vessel.name {
                                if let Some(part) = split.iter().find(|part| part.crew[0].role == rule.to.role) {
                                    rule.to.vessel = part.name.clone();
                                }
                            }
                        }
                        for part in &split {
                            if let Some(policy) = workflow.stall_nudges.shift_remove(&format!("{}/{}", vessel.name, part.crew[0].role)) {
                                workflow.stall_nudges.insert(format!("{}/{}", part.name, part.crew[0].role), policy);
                            }
                        }
                        if let Some(targets) = &mut workflow.supervision {
                            for target in targets {
                                if let SupervisionTarget::ConvoyCrew { vessel: target_vessel, role } = target {
                                    if *target_vessel == vessel.name {
                                        if let Some(part) = split.iter().find(|part| part.crew[0].role == *role) {
                                            *target_vessel = part.name.clone();
                                        }
                                    }
                                }
                            }
                        }
                        self.with_preview(|log| log.split(&vessel.name));
                        workflow.vessels.splice(index..=index, split.clone());
                        workflow.allocation.retain(|decision| decision.vessel != vessel.name);
                        workflow.allocation.extend(split.iter().map(|part| AllocationDecision {
                            vessel: part.name.clone(),
                            roles: vec![part.crew[0].role.clone()],
                            reason: format!("split after placement could not cover union: {error}"),
                            crossed_handoffs: Vec::new(),
                        }));
                        continue;
                    }
                    Err(error) => {
                        return Err(format!(
                            "no fulfilment covers role `{}` need {}: {error}",
                            vessel.crew.first().map_or(vessel.name.as_str(), |crew| crew.role.as_str()),
                            needs.iter().map(ToString::to_string).collect::<Vec<_>>().join(" + ")
                        ));
                    }
                };
                if purpose == PlacementPurpose::Admission {
                    resolve_and_validate_workflow_credentials_for_capability_admission(
                        &self.account_access(),
                        namespace,
                        Some(project_ref),
                        repositories,
                        resolution.selected.as_ref(),
                        &mut one,
                        github,
                    )
                    .await?;
                    let (images, builds) = self.runtime.builds.compose_placement_images(namespace, project_ref, &one, &resolution).await?;
                    apply_vessel_images(&mut resolution, images, None)?;
                    image_builds.extend(builds);
                }
                workflow.vessels[index] = one.vessels.remove(0);
                if let Some(selected) = resolution.selected.as_ref() {
                    let frozen = crate::support::frozen_provider(&*self.kinds.hosts, namespace, selected).await?;
                    let decision = PlacementDecision {
                        provider_instance: crate::support::provider_instance(selected).map(str::to_owned),
                        provider_workspace_root: frozen.workspace_root,
                        provider_storage_host: frozen.storage_host,
                        provider_capture: frozen.capture,
                        minimal_alternatives: alternatives.clone(),
                        escalation_reason: intent.escalation_reason.clone(),
                        kind: selected.metadata.name.clone(),
                        target_host: placement_target_host(&*self.kinds.hosts, namespace, selected).await?,
                        refused_candidates: resolution.refused_candidates.clone(),
                        viable_not_selected: resolution.viable_not_selected.clone(),
                        allocation: resolution.allocation.clone(),
                    };
                    self.record_placed_vessel(&vessel, &selected.spec, &decision);
                    vessel_placements.insert(vessel.name.clone(), (selected.spec.clone(), decision));
                }
                if first.is_none() {
                    first = Some((resolution, alternatives));
                }
                index += 1;
            }
            first.expect("nonempty vessels")
        } else {
            let needs = workflow.vessels.iter().flat_map(VesselRequirement::every_need).cloned().collect();
            let mut result = self.decide_capability_placement(context, workflow, &needs).await?;
            if purpose == PlacementPurpose::Admission {
                resolve_and_validate_workflow_credentials_for_capability_admission(
                    &self.account_access(),
                    namespace,
                    Some(project_ref),
                    repositories,
                    result.0.selected.as_ref(),
                    workflow,
                    github,
                )
                .await?;
                let (images, builds) = self.runtime.builds.compose_placement_images(namespace, project_ref, workflow, &result.0).await?;
                image_builds.extend(builds);
                let frozen = match result.0.selected.as_ref() {
                    Some(selected) => crate::support::frozen_provider(&*self.kinds.hosts, namespace, selected).await?,
                    None => Default::default(),
                };
                let decision = match result.0.selected.as_ref() {
                    Some(selected) => Some(PlacementDecision {
                        provider_instance: crate::support::provider_instance(selected).map(str::to_owned),
                        provider_workspace_root: frozen.workspace_root,
                        provider_storage_host: frozen.storage_host,
                        provider_capture: frozen.capture,
                        minimal_alternatives: result.1.clone(),
                        escalation_reason: intent.escalation_reason.clone(),
                        kind: selected.metadata.name.clone(),
                        target_host: placement_target_host(&*self.kinds.hosts, namespace, selected).await?,
                        refused_candidates: result.0.refused_candidates.clone(),
                        viable_not_selected: result.0.viable_not_selected.clone(),
                        allocation: result.0.allocation.clone(),
                    }),
                    None => None,
                };
                vessel_placements.extend(apply_vessel_images(&mut result.0, images, decision.as_ref())?);
            }
            result
        };
        Ok((placement, minimal_alternatives, vessel_placements, image_builds))
    }

    /// Refuses unless each forge the project's `repositories` and issue sources are read from can be
    /// read now, each with the credential that reads it for this project.
    async fn require_forge_credentials(
        &self,
        namespace: &str,
        project: &ResourceObject<Project>,
        repositories: BTreeSet<String>,
    ) -> Result<(), String> {
        let reads = github_reads(&self.kinds, self.runtime.config, namespace, &project.spec, repositories).await?;
        if self.previewing() && !reads.is_empty() {
            self.unchecked("the forge credentials are checked at start");
        }
        let credentials = &self.runtime.discovery.observation_credentials;
        let host = self.runtime.discovery.runner.as_ref();
        for (service, read) in &reads {
            let mut readers = BTreeMap::new();
            for repository in read {
                let subject = ReadSubject::builder()
                    .namespace(namespace)
                    .project(&project.metadata.name)
                    .service(service)
                    .repository(repository)
                    .build();
                let reader = credentials.reader(&subject).await?;
                readers.entry(reader.credential().map(str::to_owned)).or_insert_with(Vec::new).push(reader);
            }
            if readers.is_empty() {
                readers.insert(None, vec![GithubReader::HostLogin]);
            }
            // The host login is one check however many repositories it reads.
            if let Some(host) = readers.get_mut(&None) {
                host.truncate(1);
            }
            for reader in readers.into_values().flatten() {
                match (&reader, self.previewing()) {
                    (_, false) => credentials.require(host, service, &reader).await?,
                    (GithubReader::HostLogin, true) => ObservationCredentials::require_gh(host, service).await?,
                    (GithubReader::Credential(_), true) => {}
                }
            }
        }
        Ok(())
    }

    async fn prepare_convoy_admission_with_preferences(
        &mut self,
        namespace: &str,
        intent: &flotilla_protocol::ConvoyStartIntent,
        repositories: Option<&[RepositoryKey]>,
    ) -> Result<PreparedConvoyAdmission, String> {
        let project_ref = required_admission_value(&intent.project_ref, "project")?;
        let project = self
            .kinds
            .projects
            .get_read(namespace, project_ref)
            .await
            .map(|project| project.object)
            .map_err(|error| project_not_ready_error(namespace, project_ref, error))?;
        let snapshot = project_ops::snapshot_project_repositories_from_project(
            &*self.kinds.repositories,
            &*self.kinds.forges,
            self.runtime.default_branch_lookups,
            namespace,
            &project,
            repositories,
        )
        .await;
        let mut repositories_snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            // What the repositories lack is read from their forges: a credential that cannot read
            // them is why.
            Err(RepositoriesNotReady { message: error, .. }) => {
                let named = project.spec.repositories.iter().map(|repository| repository.repo.to_string()).collect();
                return Err(match self.require_forge_credentials(namespace, &project, named).await {
                    Ok(()) => error,
                    Err(credential) => format!("{error}: {credential}"),
                });
            }
        };
        if let Some(selected) = repositories {
            let available = repositories_snapshot.iter().map(|repository| &repository.repo_ref).collect::<BTreeSet<_>>();
            if let Some(missing) = selected.iter().find(|repository| !available.contains(repository)) {
                return Err(format!("standing convoy selects repository {missing} outside project {project_ref}"));
            }
            repositories_snapshot.retain(|repository| selected.contains(&repository.repo_ref));
            // A project with no repositories has none to select: its standing role runs with no
            // checkout, as its ad hoc conversations do (#4958).
            if repositories_snapshot.is_empty() && !project.spec.repositories.is_empty() {
                return Err("standing convoy must select at least one project repository".to_string());
            }
        }
        self.require_forge_credentials(
            namespace,
            &project,
            repositories_snapshot.iter().map(|repository| repository.repo_ref.to_string()).collect(),
        )
        .await?;
        let mut normalized_intent = intent.clone();
        let mut continued_request = None;
        let continuation = if let Some(continuation) = &intent.continuation {
            if intent.branch.is_some() || intent.change_request.is_some() {
                return Err("continuation cannot be combined with --branch or --pr".into());
            }
            if self.previewing() {
                self.unchecked("the branch or pull request continued is read from the forge at start");
                None
            } else {
                let (repository, branch, request) = self.resolve_continuation(&repositories_snapshot, continuation).await?;
                normalized_intent.branch = request.is_none().then_some(branch);
                normalized_intent.change_request = request.as_ref().map(|request| request.binding.id.clone());
                continued_request = request;
                Some(repository)
            }
        } else {
            None
        };
        let intent = &normalized_intent;
        if intent.change_request.is_some() && intent.branch.is_some() {
            return Err("change request adoption derives the branch from --pr; do not also provide a branch".to_string());
        }
        if intent.change_request.is_some() && !intent.issues.is_empty() {
            return Err("change request adoption is PR-first; do not also provide issues".to_string());
        }
        let change_request = match intent.change_request.as_deref() {
            Some(_) if self.previewing() => {
                self.unchecked("the pull request is read from the forge at start");
                None
            }
            Some(id) => {
                let id = required_admission_value(id, "change request")?;
                let resolved = match continued_request.take() {
                    Some(resolved) => resolved,
                    None => {
                        self.resolve_convoy_change_request_admission(
                            &repositories_snapshot.iter().map(|repository| repository.repo_ref.clone()).collect::<Vec<_>>(),
                            id,
                        )
                        .await?
                    }
                };
                let repository = repositories_snapshot
                    .iter_mut()
                    .find(|repository| repository.repo_ref == resolved.binding.repository_ref)
                    .expect("admission resolution only returns project repositories");
                repository.source_ref = resolved.base_ref.clone();
                repository.target_ref = resolved.base_ref.clone();
                Some(resolved)
            }
            None => None,
        };
        let mut seen_issue_selectors = HashSet::new();
        let mut issues = Vec::with_capacity(intent.issues.len());
        if self.previewing() && !intent.issues.is_empty() {
            self.unchecked("the issue is read from the forge at start, with the features its labels add");
        }
        for selector in intent.issues.iter().filter(|_| !self.previewing()) {
            if seen_issue_selectors.insert(selector.clone()) {
                issues.push(self.resolve_convoy_issue(namespace, &project, selector).await?);
            }
        }
        let labels = issue_labels(&issues);
        let (workflow_ref, mut workflow) =
            self.resolve_workflow(namespace, project_ref, &project.spec, &repositories_snapshot, intent, &labels).await?;
        let inputs = match &self.preview {
            Some(log) => {
                let (values, refusals) = flotilla_resources::resolve_inputs(&workflow, &intent.inputs);
                log.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).inputs(refusals);
                values.into_iter().map(|(name, value)| (name, InputValue::String(value))).collect()
            }
            None => admitted_inputs(&workflow, &intent.inputs)?,
        };
        let exclusions = intent
            .promise_exclusions
            .iter()
            .map(|(owner, kind)| Ok(flotilla_resources::TemplatePromise { owner: owner.clone(), kind: kind.parse()? }))
            .collect::<Result<Vec<_>, String>>()?;
        workflow.exclude_template_promises(&exclusions)?;
        // Dispatchers name owners in the workflow they can read; allocation may
        // regroup or rename those vessels below.
        let authored_owners = flotilla_resources::promises::authored_owners(&workflow);
        let mut allocation_roles = expand_allocation_roles(&mut workflow, &project.spec)?;
        self.compose_convoy_needs(namespace, &project.spec, &issues, intent, &mut workflow).await?;
        refresh_allocation_role_crews(&workflow, &mut allocation_roles)?;
        let github = GithubAccess::of(&workflow_ref, &intent.promises);
        let grant_sets =
            allocation_credential_grants(&self.account_access(), namespace, project_ref, &repositories_snapshot, &workflow.vessels).await?;
        for ((role, vessel), grant_set) in allocation_roles.iter_mut().zip(&workflow.vessels).zip(grant_sets) {
            let mut one = WorkflowTemplateSpec { vessels: vec![vessel.clone()], ..workflow.clone() };
            resolve_workflow_credentials(&self.account_access(), namespace, Some(project_ref), &repositories_snapshot, &mut one, github)
                .await?;
            let resolved = &one.vessels[0];
            role.credential_signature = serde_json::to_string(&(
                grant_set,
                &resolved.credential_refs,
                &resolved.credential_scopes,
                &resolved.credential_permissions,
            ))
            .map_err(|error| error.to_string())?;
        }
        allocate_roles(&mut workflow, &allocation_roles)?;
        if intent.placement_policy.is_none() && intent.escalation_reason.is_some() {
            return Err("--escalation-reason requires --fulfilment".to_string());
        }

        let fallback_slug = change_request
            .as_ref()
            .map(|change_request| convoy_fallback_slug(&change_request.binding.title, &change_request.binding.id))
            .unwrap_or_else(|| match intent.name.as_deref().filter(|_| issues.is_empty()) {
                Some(name) => convoy_fallback_slug(name, "").trim_end_matches('-').to_string(),
                None => convoy_issues_fallback_slug(&issues, &project.spec.display_name, project_ref),
            });
        let generated = if self.previewing() {
            Some(Err("a preview asks no model for names".to_owned()))
        } else if change_request.is_none() && (intent.name.is_none() || intent.branch.is_none()) {
            let issue_context = (!issues.is_empty()).then(|| issues.iter().map(convoy_issue_name_context).collect::<Vec<_>>().join("\n\n"));
            let context = [
                Some(format!("Project: {}", project.spec.display_name)),
                issue_context,
                intent.instruction.as_ref().map(|instruction| format!("Instruction: {instruction}")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n");
            Some(match self.runtime.admission_ai_utility().await {
                Ok(ProbedNamingUtility { name, utility }) => utility
                    .generate_convoy_names(&context)
                    .await
                    .map(|names| (name.clone(), names))
                    .map_err(|error| naming_failure_summary(&name, &error)),
                Err(reason) => Err(reason),
            })
        } else {
            None
        };
        let (generated, naming) = resolve_admission_names(
            generated,
            &fallback_slug,
            intent.name.is_some(),
            if change_request.is_some() {
                "change-request admission uses deterministic naming"
            } else {
                "explicit name and branch supplied"
            },
        );

        let role = intent
            .name
            .as_deref()
            .map(|name| required_admission_value(name, "name").map(str::to_string))
            .transpose()?
            .unwrap_or_else(|| convoy_fallback_slug(&generated.name, "").trim_end_matches('-').to_string());
        validate_convoy_name(&role)?;
        let branch = match (change_request.as_ref(), intent.branch.as_deref()) {
            (Some(change_request), None) => change_request.branch.clone(),
            (Some(_), Some(_)) => unreachable!("change request plus branch was rejected"),
            // A continued branch keeps its meaning: its change request and checkouts are its own.
            (None, Some(branch)) if continuation.is_some() => required_admission_value(branch, "branch")?.to_string(),
            // Its forges were asked before this request's snapshot was read; an open convoy's hold
            // on it is refused, naming the convoy, as the convoy is created.
            (None, Some(branch)) if self.previewing() => {
                self.unchecked("whether the branch is free is checked at start");
                required_admission_value(branch, "branch")?.to_string()
            }
            (None, Some(branch)) => {
                let branch = required_admission_value(branch, "branch")?.to_string();
                if let Some(holder) = self.local_branch_holder(project_ref, &repositories_snapshot, &branch, false).await? {
                    return Err(format!("branch `{branch}` is already held by {holder}; choose another branch"));
                }
                branch
            }
            (None, None) if self.previewing() => required_admission_value(&generated.branch, "generated branch")?.to_string(),
            (None, None) => {
                let guess = required_admission_value(&generated.branch, "generated branch")?.to_string();
                validate_convoy_branch(&guess)?;
                self.fresh_branch(project_ref, &repositories_snapshot, &guess).await?
            }
        };
        validate_convoy_branch(&branch)?;
        self.with_preview(|log| log.stage(crate::preview::Stage::Placement));
        let (placement, minimal_alternatives, vessel_placements, image_builds) = self
            .decide_awaited_placements(
                &PlacementContext {
                    namespace,
                    project_ref,
                    repositories: &repositories_snapshot,
                    adopted: &BTreeMap::new(),
                    intent,
                    github,
                    purpose: PlacementPurpose::Admission,
                },
                &mut workflow,
            )
            .await?;
        refresh_crossed_handoffs(&mut workflow);
        flotilla_resources::validate(&workflow).map_err(|errors| {
            format!("allocated workflow invalid: {}", errors.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))
        })?;
        // ADR 0061: dispatch promises freeze owners in the final, allocated
        // workflow, which is the snapshot Bootstrap freezes and seeds from.
        let promises = flotilla_resources::promises::resolve_dispatch_promises(&workflow, &authored_owners, &intent.promises)?;
        let placement_policy = placement.selected.as_ref().map(|placement| placement.metadata.name.clone());
        let frozen = match placement.selected.as_ref() {
            Some(selected) => crate::support::frozen_provider(&*self.kinds.hosts, namespace, selected).await?,
            None => Default::default(),
        };
        let placement_decision = match placement.selected.as_ref() {
            Some(selected) => Some(PlacementDecision {
                provider_instance: crate::support::provider_instance(selected).map(str::to_owned),
                provider_workspace_root: frozen.workspace_root,
                provider_storage_host: frozen.storage_host,
                provider_capture: frozen.capture,
                minimal_alternatives,
                escalation_reason: intent.escalation_reason.clone(),
                kind: selected.metadata.name.clone(),
                target_host: placement_target_host(&*self.kinds.hosts, namespace, selected).await?,
                refused_candidates: placement.refused_candidates,
                viable_not_selected: placement.viable_not_selected,
                allocation: placement.allocation,
            }),
            None => None,
        };
        let mut spec = ConvoySpec {
            title: (intent.title.clone().filter(|title| !title.trim().is_empty()))
                .or_else(|| crate::convoy_title::default_title(&issues, intent.instruction.as_deref())),
            continuation,
            workflow_ref,
            role,
            generation: 0,
            inputs,
            placement_policy,
            repositories: repositories_snapshot,
            r#ref: Some(branch),
            project_ref: project_ref.to_string(),
            adopted_checkout_refs: BTreeMap::new(),
            subjects: Vec::new(),
            instruction: intent.instruction.clone(),
            promises,
            features: flotilla_resources::convoy_features(labels.iter().map(String::as_str), &intent.features),
        };
        spec.declare_subjects(issues, change_request.map(|change_request| change_request.binding))?;
        Ok(PreparedConvoyAdmission::builder()
            .evidence(self.kinds.clone())
            .name(String::new())
            .maybe_naming(naming)
            .spec(spec)
            .workflow(workflow)
            .maybe_placement_kind(placement.selected.map(|placement| placement.spec))
            .maybe_placement_decision(placement_decision)
            .vessel_placements(vessel_placements)
            .image_builds(image_builds)
            .maybe_agent_decisions(self.runtime.agent_decisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take())
            .notes(self.notes.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone())
            .build())
    }
}

#[derive(bon::Builder)]
pub struct ConvoyStartTask {
    pub command_id: u64,
    pub intent: flotilla_protocol::ConvoyStartIntent,
}

#[derive(bon::Builder)]
pub struct PreparedConvoyAdmission {
    pub naming: Option<ConvoyNaming>,
    // Reuse the exact host/policy evidence of this request through final capacity
    // validation; it is neither stored nor reused by another request.
    evidence: AdmissionKinds,

    pub name: String,
    pub spec: ConvoySpec,
    pub workflow: WorkflowTemplateSpec,
    pub placement_kind: Option<FulfilmentKindSpec>,
    pub placement_decision: Option<PlacementDecision>,
    #[builder(default)]
    pub vessel_placements: BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>,
    /// Builds for the composed images, created with the convoy.
    #[builder(default)]
    pub image_builds: Vec<crate::image_build::PlannedImageBuild>,
    /// What the agent draw decided, for the launch's decision document (#5047).
    pub agent_decisions: Option<AgentDecisions>,
    /// What the start asked for that changes nothing.
    #[builder(default)]
    pub notes: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct AllocationRole {
    pub crew: CrewSpec,
    pub hint: String,
    pub repository_refs: Option<Vec<RepositoryKey>>,
    pub depends_on: Vec<String>,
    pub credential_signature: String,
    /// The authored leg's needs (ADR 0062); roles only share a vessel with
    /// roles from legs with equal needs.
    pub leg_needs: BTreeSet<CapabilityNeed>,
}

fn refresh_allocation_role_crews(workflow: &WorkflowTemplateSpec, roles: &mut [AllocationRole]) -> Result<(), String> {
    if roles.len() != workflow.vessels.len() {
        return Err("expanded roles and vessels must have the same count".to_string());
    }
    for (role, vessel) in roles.iter_mut().zip(&workflow.vessels) {
        role.crew = vessel.crew.first().ok_or_else(|| format!("vessel `{}` has no crew", vessel.name))?.clone();
    }
    Ok(())
}

pub fn expand_allocation_roles(workflow: &mut WorkflowTemplateSpec, project: &ProjectSpec) -> Result<Vec<AllocationRole>, String> {
    let mut roles = Vec::new();
    if !workflow.roles.is_empty() {
        let mut declared = BTreeSet::new();
        for crew in &workflow.roles {
            if !declared.insert(crew.role.as_str()) {
                return Err(format!("workflow roles declare `{}` more than once", crew.role));
            }
        }
        let mut hinted = BTreeSet::new();
        for crew in workflow.vessels.iter().flat_map(|vessel| &vessel.crew) {
            if !declared.contains(crew.role.as_str()) {
                return Err(format!("vessel hint includes role `{}` absent from workflow roles", crew.role));
            }
            if !hinted.insert(crew.role.as_str()) {
                return Err(format!("more than one vessel hint includes role `{}`", crew.role));
            }
        }
    }
    let authored = if workflow.roles.is_empty() {
        workflow.vessels.clone()
    } else {
        workflow
            .roles
            .iter()
            .map(|crew| {
                workflow.vessels.iter().find(|hint| hint.crew.iter().any(|member| member.role == crew.role)).map_or_else(
                    || VesselRequirement::builder().name(crew.role.clone()).crew(vec![crew.clone()]).build(),
                    |hint| VesselRequirement { crew: vec![crew.clone()], ..hint.clone() },
                )
            })
            .collect()
    };
    for vessel in authored {
        for crew in vessel.crew {
            let matrix = crew.needs.contains(&CapabilityNeed::matrix_placeholder())
                || project.role_needs.get(&crew.role).is_some_and(|needs| needs.contains(&CapabilityNeed::matrix_placeholder()));
            if matrix {
                if project.platform_matrix.is_empty() {
                    return Err(format!("role `{}` needs platform:$matrix but Project has no platform_matrix", crew.role));
                }
                let mut seen = BTreeSet::new();
                for platform in &project.platform_matrix {
                    let need = format!("platform:{platform}").parse::<CapabilityNeed>()?;
                    if !seen.insert(platform) {
                        continue;
                    }
                    let mut expanded = crew.clone();
                    expanded.needs.remove(&CapabilityNeed::matrix_placeholder());
                    expanded.needs.insert(need);
                    if let Some(standing) = project.role_needs.get(&crew.role) {
                        expanded.needs.extend(standing.iter().filter(|need| **need != CapabilityNeed::matrix_placeholder()).cloned());
                    }
                    roles.push(AllocationRole {
                        crew: expanded,
                        hint: format!("{}[{platform}]", crew.role),
                        repository_refs: vessel.repository_refs.clone().or_else(|| workflow.repository_refs.clone()),
                        depends_on: vessel.depends_on.clone(),
                        credential_signature: String::new(),
                        leg_needs: vessel.needs.clone(),
                    });
                }
            } else {
                roles.push(AllocationRole {
                    crew,
                    hint: vessel.name.clone(),
                    repository_refs: vessel.repository_refs.clone().or_else(|| workflow.repository_refs.clone()),
                    depends_on: vessel.depends_on.clone(),
                    credential_signature: String::new(),
                    leg_needs: vessel.needs.clone(),
                });
            }
        }
    }
    workflow.roles.clear();
    workflow.vessels = roles
        .iter()
        .map(|role| {
            VesselRequirement::builder()
                .name(role.hint.clone())
                .crew(vec![role.crew.clone()])
                .maybe_repository_refs(role.repository_refs.clone())
                .needs(role.leg_needs.clone())
                .build()
        })
        .collect();
    Ok(roles)
}

pub fn allocate_roles(workflow: &mut WorkflowTemplateSpec, roles: &[AllocationRole]) -> Result<(), String> {
    let mut groups: Vec<Vec<&AllocationRole>> = Vec::new();
    for role in roles {
        let group = groups.iter_mut().find(|group| {
            let first = group[0];
            (first.crew.needs == role.crew.needs
                || (first.hint == role.hint
                    && first.crew.needs.iter().any(|need| role.crew.needs.iter().any(|other| need.conflicts_with(other)))))
                && first.credential_signature == role.credential_signature
                && first.repository_refs == role.repository_refs
                && first.leg_needs == role.leg_needs
                && !group.iter().any(|other| other.crew.role == role.crew.role)
        });
        if let Some(group) = group {
            group.push(role);
        } else {
            groups.push(vec![role]);
        }
    }
    let mut used_names = BTreeSet::new();
    let mut vessels = Vec::new();
    let mut allocation = Vec::new();
    let mut hint_to_vessels = BTreeMap::<String, BTreeSet<String>>::new();
    let mut role_to_vessels = BTreeMap::<String, BTreeSet<String>>::new();
    for group in &groups {
        let shared_hint = group.iter().all(|role| role.hint == group[0].hint);
        let mut name = if shared_hint { group[0].hint.clone() } else { group[0].crew.role.clone() };
        if used_names.contains(&name) {
            let base = name.clone();
            let mut index = 2;
            while used_names.contains(&name) {
                name = format!("{base}-{index}");
                index += 1;
            }
        }
        used_names.insert(name.clone());
        for role in group {
            hint_to_vessels.entry(role.hint.clone()).or_default().insert(name.clone());
            role_to_vessels.entry(role.crew.role.clone()).or_default().insert(name.clone());
        }
        vessels.push(
            VesselRequirement::builder()
                .name(name.clone())
                .crew(group.iter().map(|role| role.crew.clone()).collect())
                .maybe_repository_refs(group[0].repository_refs.clone())
                .needs(group[0].leg_needs.clone())
                .build(),
        );
        allocation.push(AllocationDecision {
            vessel: name,
            roles: group.iter().map(|role| role.crew.role.clone()).collect(),
            reason: if group.len() > 1 && group.iter().any(|role| role.crew.needs != group[0].crew.needs) {
                "legacy grouping hint retained for placement; split if its needs cannot be covered".to_string()
            } else if group.len() > 1 {
                "equal needs and credential grants; sharing reduces vessel and handoff cost".to_string()
            } else {
                "separate needs, credential grants, or platform matrix".to_string()
            },
            crossed_handoffs: Vec::new(),
        });
    }
    let mut add_edge = |from: &str, to: &str, label: &str| {
        if from == to {
            return;
        }
        if let Some(vessel) = vessels.iter_mut().find(|vessel| vessel.name == to) {
            if !vessel.depends_on.iter().any(|dependency| dependency == from) {
                vessel.depends_on.push(from.to_string());
            }
        }
        if let Some(decision) = allocation.iter_mut().find(|decision| decision.vessel == to) {
            decision.crossed_handoffs.push(label.to_string());
        }
    };
    for role in roles {
        for dependency in &role.depends_on {
            if let (Some(from), Some(to)) = (hint_to_vessels.get(dependency), hint_to_vessels.get(&role.hint)) {
                for from in from {
                    for to in to {
                        add_edge(from, to, &format!("{dependency} -> {}", role.hint));
                    }
                }
            }
        }
    }
    for RoleHandoff { from, to } in &workflow.handoffs {
        let sources = role_to_vessels.get(from).ok_or_else(|| format!("handoff source role `{from}` is absent"))?;
        let targets = role_to_vessels.get(to).ok_or_else(|| format!("handoff target role `{to}` is absent"))?;
        for source in sources {
            for target in targets {
                if source != target {
                    if let Some(decision) = allocation.iter_mut().find(|decision| decision.vessel == *target) {
                        decision.crossed_handoffs.push(format!("{from} -> {to}"));
                    }
                }
            }
        }
    }
    for (source, rule) in &mut workflow.turn_delivery {
        if let Some(names) = role_to_vessels.get(&rule.to.role) {
            let name = names
                .iter()
                .find(|name| *name == &rule.to.vessel)
                .or_else(|| (names.len() == 1).then(|| names.iter().next()).flatten())
                .ok_or_else(|| {
                    format!(
                        "turn delivery `{source}` targets role `{}` in multiple vessels ({}); name one concrete vessel",
                        rule.to.role,
                        names.iter().cloned().collect::<Vec<_>>().join(", ")
                    )
                })?;
            rule.to.vessel = name.clone();
        }
    }
    if let Some(targets) = &mut workflow.supervision {
        *targets = targets
            .iter()
            .flat_map(|target| match target {
                SupervisionTarget::ConvoyCrew { role, .. } => role_to_vessels
                    .get(role)
                    .into_iter()
                    .flat_map(|names| names.iter())
                    .map(|name| SupervisionTarget::ConvoyCrew { vessel: name.clone(), role: role.clone() })
                    .collect::<Vec<_>>(),
                _ => vec![target.clone()],
            })
            .collect();
    }
    let nudges = std::mem::take(&mut workflow.stall_nudges);
    for (address, policy) in nudges {
        if let Some((_, role)) = address.split_once('/') {
            if let Some(names) = role_to_vessels.get(role) {
                for name in names {
                    workflow.stall_nudges.insert(format!("{name}/{role}"), policy.clone());
                }
                continue;
            }
        }
        workflow.stall_nudges.insert(address, policy);
    }
    workflow.vessels = vessels;
    workflow.allocation = allocation;
    refresh_crossed_handoffs(workflow);
    Ok(())
}

pub fn refresh_crossed_handoffs(workflow: &mut WorkflowTemplateSpec) {
    let mut crossed = BTreeMap::<String, BTreeSet<String>>::new();
    for vessel in &workflow.vessels {
        for dependency in &vessel.depends_on {
            if dependency != &vessel.name {
                crossed.entry(vessel.name.clone()).or_default().insert(format!("{dependency} -> {}", vessel.name));
            }
        }
    }
    for handoff in &workflow.handoffs {
        for source in workflow.vessels.iter().filter(|vessel| vessel.crew.iter().any(|crew| crew.role == handoff.from)) {
            for target in workflow.vessels.iter().filter(|vessel| vessel.crew.iter().any(|crew| crew.role == handoff.to)) {
                if source.name != target.name {
                    crossed.entry(target.name.clone()).or_default().insert(format!("{} -> {}", handoff.from, handoff.to));
                }
            }
        }
    }
    for decision in &mut workflow.allocation {
        decision.crossed_handoffs = crossed.remove(&decision.vessel).unwrap_or_default().into_iter().collect();
    }
}

pub async fn allocation_credential_grants(
    reads: &AccountAccessReads,
    namespace: &str,
    project_ref: &str,
    repositories: &[ConvoyRepositorySpec],
    vessels: &[VesselRequirement],
) -> Result<Vec<BTreeSet<String>>, String> {
    let grants = reads
        .grants
        .query(
            namespace,
            &credential_grant_query(
                Some(project_ref),
                vessels.iter().flat_map(|vessel| vessel.crew.iter().map(|crew| crew.role.clone())).chain([String::new()]).collect(),
            ),
        )
        .await
        .map_err(|error| format!("list credential grants: {error}"))?;
    let repository_trust = reads
        .repositories
        .query(
            namespace,
            &StoreQuery::names(
                repositories
                    .iter()
                    .map(|repository| repository.repo_ref.to_string())
                    .chain(vessels.iter().flat_map(|vessel| vessel.repository_refs.iter().flatten().map(ToString::to_string))),
                true,
            ),
        )
        .await
        .map_err(|error| format!("list repositories for credential grants: {error}"))?
        .into_iter()
        .map(|source| {
            (
                RepositoryKey(source.object.metadata.name),
                if source.object.spec.is_fork() { RepositoryTrust::Fork } else { RepositoryTrust::Own },
            )
        })
        .collect::<BTreeMap<_, _>>();
    let all_repositories = repositories.iter().map(|repository| repository.repo_ref.clone()).collect::<BTreeSet<_>>();
    vessels
        .iter()
        .map(|vessel| {
            let keys = vessel
                .repository_refs
                .as_ref()
                .map(|keys| keys.iter().cloned().collect::<BTreeSet<_>>())
                .unwrap_or_else(|| all_repositories.clone());
            let trust = keys
                .iter()
                .map(|key| {
                    repository_trust
                        .get(key)
                        .copied()
                        .map(|trust| (key.clone(), trust))
                        .ok_or_else(|| format!("repository `{key}` unavailable for credential grant selection"))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            Ok(grants
                .iter()
                .filter(|source| source.object.spec.selector.matches(Some(project_ref), &trust, &vessel.crew[0].role))
                .map(|source| source.object.metadata.name.clone())
                .collect())
        })
        .collect()
}

/// How [`ConvoyAdmission::write_launch`] commits what admission froze.
#[derive(Clone, Copy)]
enum LaunchCommit<'a> {
    /// Admitted as its reserved launch.
    Admit,
    /// The crew of `convoy`, open without one, started (#5633).
    Start { convoy: &'a ConvoyRecord },
    /// A standing convoy's roll: its crew relaunched in place under it, for what changed.
    Relaunch { reason: &'a str },
}

struct ConvoySnapshotBundle<'a> {
    pub spec: &'a ConvoySpec,
    pub workflow: &'a WorkflowTemplateSpec,
    pub placement: Option<&'a FulfilmentKindSpec>,
    pub placement_decision: Option<PlacementDecision>,
    pub vessel_placements: Option<&'a BTreeMap<String, (FulfilmentKindSpec, PlacementDecision)>>,
    /// Composed images' builds, demanded only with the convoy (refusals before
    /// this point never leave demands behind).
    pub image_builds: &'a [crate::image_build::PlannedImageBuild],
    /// The checkout the convoy adopts, recorded on it (#3108).
    pub adopted_checkout: Option<&'a flotilla_resources::ObservedCheckoutSpec>,
    /// How the convoy's name was chosen.
    pub naming: Option<ConvoyNaming>,
    /// The standing role the convoy holds, and the configuration its crew is started with.
    pub standing: Option<&'a StandingAdmission>,
    /// The definitions admission read, which its briefs are written from.
    evidence: &'a AdmissionKinds,
}

/// An issue body is the crew's contract, so admission may only reuse a
/// recently observed snapshot. Keep this deliberately fixed until an
/// operational need establishes that it should be configurable.
const ISSUE_SNAPSHOT_FRESHNESS: ChronoDuration = ChronoDuration::minutes(5);
pub fn issue_snapshot_is_fresh(issue: &flotilla_protocol::Issue) -> bool {
    let Some(observed_at) = issue.observed_at else { return false };
    let age = flotilla_resources::clock::now().signed_duration_since(observed_at);
    (ChronoDuration::zero()..=ISSUE_SNAPSHOT_FRESHNESS).contains(&age)
}

pub struct ResolvedConvoyChangeRequestAdmission {
    pub binding: BoundChangeRequest,
    pub branch: String,
    pub base_ref: String,
}

pub struct RepositoryChangeRequestProvider {
    pub service_url: String,
    pub repository: String,
    pub provider: Arc<dyn ChangeRequestTracker>,
}

#[derive(Debug)]
pub struct PlacementResolution {
    pub selected: Option<ResourceObject<FulfilmentKind>>,
    pub refused_candidates: Vec<PlacementRefusal>,
    pub viable_not_selected: Vec<PlacementViableCandidate>,
    pub allocation: Option<FulfilmentAllocation>,
}

impl PlacementResolution {
    pub fn none() -> Self {
        Self { selected: None, refused_candidates: Vec::new(), viable_not_selected: Vec::new(), allocation: None }
    }

    pub fn selected(kind: ResourceObject<FulfilmentKind>) -> Self {
        Self { selected: Some(kind), ..Self::none() }
    }
}

pub struct KindCandidate {
    pub kind: ResourceObject<FulfilmentKind>,
    /// The canonical host it places on: its own, or the one driving its drydockd.
    pub host_ref: String,
    pub placement: PlacementResolution,
    /// Its host's cap less what the host holds, counted for this admission; none without a cap.
    pub free_slots: Option<u32>,
    /// Its crew terminal pool was found missing on the host, so its crews cannot start.
    pub crew_pool_missing: bool,
    /// The host's declared vessel cap for this kind's realisation (#3793, #4002).
    pub vessel_cap: Option<u32>,
    /// The host is declared dedicated and single-tenant (#4002).
    pub single_tenant: bool,
    pub host_ready: bool,
    pub sleeping_until: Option<DateTime<Utc>>,
    pub image_cost: flotilla_resources::ImageAcquisitionCost,
    /// What its drydockd said of its room; none for a kind no drydockd makes, and none in routing.
    pub room: Option<Room>,
}

impl KindCandidate {
    /// What getting its vessels' image costs, in words.
    fn image(&self) -> &'static str {
        match self.kind.spec.realisation {
            FulfilmentRealisation::HostDirect => "no image needed",
            _ => self.image_cost.describe(),
        }
    }
}

/// What `vessel` asks of a drydock that makes it of `size`.
fn vessel_ask(declared: &CapabilityDeclarations, vessel: &VesselRequirement, size: &flotilla_resources::CloudSandboxSize) -> VesselAsk {
    VesselAsk {
        cpus: size.cpus,
        memory_bytes: size.memory_bytes,
        disk_bytes: size.disk_bytes,
        devices: declared.devices(declared.units(vessel.every_need()).keys()),
    }
}

pub trait PlacementCandidateOrder: Send + Sync {
    fn compare(&self, left: &KindCandidate, right: &KindCandidate) -> std::cmp::Ordering;
    fn reserved(&self, candidate: &KindCandidate) -> bool;
    fn available(&self, candidate: &KindCandidate) -> bool;
}

pub trait FulfilmentDecider: Send + Sync {
    fn for_admission<'a>(&'a self, needs: &'a BTreeSet<CapabilityNeed>, now: DateTime<Utc>) -> Box<dyn PlacementCandidateOrder + 'a>;
}

pub struct StaticFulfilmentDecider;

impl FulfilmentDecider for StaticFulfilmentDecider {
    fn for_admission<'a>(&'a self, needs: &'a BTreeSet<CapabilityNeed>, now: DateTime<Utc>) -> Box<dyn PlacementCandidateOrder + 'a> {
        Box::new(PlacementTieBreak { needs, now })
    }
}

pub struct PlacementTieBreak<'a> {
    pub needs: &'a BTreeSet<CapabilityNeed>,
    pub now: DateTime<Utc>,
}

/// Free share of a host's vessel cap; uncapped hosts count as fully free.
#[derive(Clone, Copy, Eq)]
struct FreeFraction {
    free: u64,
    cap: u64,
}

impl FreeFraction {
    fn of(candidate: &KindCandidate) -> Self {
        match candidate.vessel_cap.zip(candidate.free_slots) {
            Some((cap, free)) => Self { free: u64::from(free.min(cap)), cap: u64::from(cap.max(1)) },
            None => Self { free: 1, cap: 1 },
        }
    }
}

impl PartialEq for FreeFraction {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Ord for FreeFraction {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.free * other.cap).cmp(&(other.free * self.cap))
    }
}

impl PartialOrd for FreeFraction {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PlacementTieBreak<'_> {
    pub fn reserved(&self, candidate: &KindCandidate) -> bool {
        candidate.kind.spec.grants.iter().any(|grant| {
            let Some(platform) = grant.0.strip_prefix("platform:") else { return false };
            platform.parse::<Platform>().is_ok_and(Platform::is_reserved)
                && !self.needs.contains(&CapabilityNeed::Platform(platform.to_string()))
        })
    }

    fn available(&self, candidate: &KindCandidate) -> bool {
        candidate.host_ready
            && candidate.sleeping_until.is_none_or(|until| until <= self.now)
            && !candidate.crew_pool_missing
            && candidate.free_slots.is_none_or(|slots| slots > 0)
            && !matches!(candidate.room, Some(Room::No { .. }))
    }
}

impl PlacementCandidateOrder for PlacementTieBreak<'_> {
    fn reserved(&self, candidate: &KindCandidate) -> bool {
        PlacementTieBreak::reserved(self, candidate)
    }

    fn available(&self, candidate: &KindCandidate) -> bool {
        PlacementTieBreak::available(self, candidate)
    }

    fn compare(&self, left: &KindCandidate, right: &KindCandidate) -> std::cmp::Ordering {
        let key = |candidate: &KindCandidate| {
            (
                !self.available(candidate),
                candidate.image_cost.rank(),
                candidate.kind.spec.cost_class,
                // Room that is not known may be there, so it is not refused; known room goes first.
                matches!(candidate.room, Some(Room::Unknown { .. })),
                Reverse(FreeFraction::of(candidate)),
                candidate.kind.metadata.name.clone(),
            )
        };
        key(left).cmp(&key(right))
    }
}

pub fn required_admission_value<'a>(value: &'a str, field: &str) -> Result<&'a str, String> {
    let value = value.trim();
    if value.is_empty() {
        Err(format!("{field} cannot be empty"))
    } else {
        Ok(value)
    }
}

pub fn resolve_project_ref(default_namespace: &str, value: &str) -> Result<(String, String), String> {
    let value = required_admission_value(value, "project")?;
    let address_value = value.strip_prefix(flotilla_protocol::view_address::SCHEME_PREFIX).unwrap_or(value);
    let has_scheme = address_value != value;
    if has_scheme || (address_value.starts_with("project/") && address_value.split('/').count() != 2) {
        return match value.parse::<ViewAddress>() {
            Ok(ViewAddress::Project { namespace, name }) => Ok((namespace, name)),
            Ok(address) => Err(format!("invalid project reference {value}: expected a project address, got {}", address.kind_name())),
            Err(error) => Err(format!("invalid project reference {value}: {error}")),
        };
    }
    match value.split('/').collect::<Vec<_>>().as_slice() {
        [name] => Ok((default_namespace.to_string(), (*name).to_string())),
        [namespace, name] if !namespace.is_empty() && !name.is_empty() => Ok(((*namespace).to_string(), (*name).to_string())),
        _ => Err(format!("invalid project reference {value}: expected <name>, <namespace>/<name>, or project/<namespace>/<name>")),
    }
}

pub fn normalize_convoy_start_intent(
    default_namespace: &str,
    intent: &flotilla_protocol::ConvoyStartIntent,
) -> Result<flotilla_protocol::ConvoyStartIntent, String> {
    let (namespace, project_ref) = resolve_project_ref(default_namespace, &intent.project_ref)?;
    let mut intent = intent.clone();
    intent.namespace = Some(namespace);
    intent.project_ref = project_ref;
    Ok(intent)
}

pub fn project_not_ready_error(namespace: &str, project_ref: &str, error: ResourceError) -> String {
    match error {
        ResourceError::NotFound { name } => {
            format!("project {namespace}/{project_ref} is not ready: resource not found: {name} (tried {namespace}/{project_ref})")
        }
        error => format!("project {project_ref} is not ready: {error}"),
    }
}

pub fn workflow_has_in_crew_review(workflow: &WorkflowTemplateSpec) -> bool {
    workflow.vessels.iter().any(|vessel| {
        let agent_count = vessel.crew.iter().filter(|crew| matches!(crew.source, CrewSource::Agent { .. })).count();
        agent_count > 1
            && vessel.crew.iter().any(|crew| {
                matches!(
                    &crew.source,
                    CrewSource::Agent { selector, .. } if matches!(selector.capability.as_str(), "review" | "code-review")
                )
            })
    })
}

pub async fn validate_fork_workflow_admission(
    repository_records: &dyn KindKeyed<Repository>,
    namespace: &str,
    repositories: &[ConvoyRepositorySpec],
    workflow_ref: &str,
    workflow: &WorkflowTemplateSpec,
) -> Result<(), String> {
    if workflow_has_in_crew_review(workflow) {
        return Ok(());
    }
    for repository in repositories {
        let repository = repository_records
            .get_read(namespace, &repository.repo_ref.to_string())
            .await
            .map_err(|error| format!("repository {}: {error}", repository.repo_ref))?;
        if repository.object.spec.is_fork() && !repository.object.spec.allows_reviewless_workflows() {
            return Err(format!("workflow {workflow_ref} not permitted for fork-stance repository — use implement-review"));
        }
    }
    Ok(())
}

pub async fn validate_workflow_agent_adapters(
    hosts: &dyn KindListed<ResourceHost>,
    namespace: &str,
    workflow: &WorkflowTemplateSpec,
    placement: Option<&ResourceObject<FulfilmentKind>>,
    allow_unready: bool,
) -> Result<(), String> {
    let required_adapters = required_workflow_agent_adapters(workflow)?;
    // Cloud images are verified through interior discovery before crew launch.
    // The controller cannot run an image-local probe for a remote sandbox.
    if placement.is_some_and(|kind| matches!(kind.spec.realisation, FulfilmentRealisation::Drydock { .. })) {
        return Ok(());
    }
    // A composed image derives its harness layers from these same roles.
    if placement.is_some_and(|kind| {
        matches!(
            kind.spec.realisation,
            FulfilmentRealisation::DockerPerVessel { image: None | Some(flotilla_resources::PlacementImageSource::Built { .. }) }
        )
    }) {
        return Ok(());
    }
    // Validate each candidate's literal image once, even for tool-only workflows.
    let capabilities = match placement {
        Some(policy)
            if !required_adapters.is_empty() || matches!(policy.spec.realisation, FulfilmentRealisation::DockerPerVessel { .. }) =>
        {
            Some(placement_agent_adapters(hosts, namespace, policy, allow_unready).await?)
        }
        _ => None,
    };
    for adapter in required_adapters {
        let Some((available_adapters, detail)) = &capabilities else {
            return Err(format!("workflow requires agent adapter `{adapter}`, but no placement is available"));
        };
        if available_adapters.contains(&adapter) {
            continue;
        }
        return Err(format!(
            "workflow requires agent adapter `{adapter}`, which is not available in placement `{}` ({detail})",
            placement.expect("capabilities came from a placement").metadata.name
        ));
    }

    Ok(())
}

/// The agents `workflow` requires of `placement` that its host looks for again, as its last look
/// did not say whether they are there, each with why; none where one it requires is known to be
/// missing, as no look helps then.
async fn unknown_agent_adapters(
    hosts: &dyn KindListed<ResourceHost>,
    namespace: &str,
    workflow: &WorkflowTemplateSpec,
    placement: &ResourceObject<FulfilmentKind>,
    facts: Option<&FulfilmentFacts>,
) -> Result<Vec<(String, String)>, String> {
    let literal_or_host = matches!(
        placement.spec.realisation,
        FulfilmentRealisation::HostDirect
            | FulfilmentRealisation::DockerPerVessel { image: Some(flotilla_resources::PlacementImageSource::Literal(_)) }
    );
    let Some(facts) = facts.filter(|_| literal_or_host) else { return Ok(Vec::new()) };
    let (available, _) = placement_agent_adapters(hosts, namespace, placement, true).await?;
    let missing = required_workflow_agent_adapters(workflow)?.into_iter().filter(|adapter| !available.contains(adapter));
    let unknown = missing.map(|adapter| {
        let finding = facts.unknown(&format!("harness:{adapter}")).filter(|finding| finding.is_awaited())?;
        Some((adapter, finding.message.clone()))
    });
    Ok(unknown.collect::<Option<Vec<_>>>().unwrap_or_default())
}

/// One declared candidate query shared by admission and credential resolution.
/// Empty selector sets are wildcards; detailed repository trust remains a join.
pub(crate) fn credential_grant_query(project: Option<&str>, roles: BTreeSet<String>) -> StoreQuery {
    let mut projects = vec![StoreQuery { missing_fields: ["spec.selector.projects.*".into()].into(), ..Default::default() }];
    if let Some(project) = project {
        projects.push(StoreQuery { fields: BTreeMap::from([("spec.selector.projects.*".into(), project.into())]), ..Default::default() });
    }
    let roles = [
        StoreQuery { missing_fields: ["spec.selector.roles.*".into()].into(), ..Default::default() },
        StoreQuery { field_values: BTreeMap::from([("spec.selector.roles.*".into(), roles.into_iter().collect())]), ..Default::default() },
    ];
    let mut alternatives = Vec::new();
    for project in projects {
        for role in &roles {
            let mut query = project.clone();
            query.missing_fields.extend(role.missing_fields.clone());
            query.field_values.extend(role.field_values.clone());
            alternatives.push(query);
        }
    }
    StoreQuery {
        missing_fields: ["spec.selector.host_action".into()].into(),
        any_of: (!alternatives.is_empty()).then_some(alternatives),
        include_replicas: true,
        ..Default::default()
    }
}

pub async fn resolve_workflow_credentials(
    reads: &AccountAccessReads,
    namespace: &str,
    project_ref: Option<&str>,
    repositories: &[ConvoyRepositorySpec],
    workflow: &mut WorkflowTemplateSpec,
    github: GithubAccess,
) -> Result<(), String> {
    let grants = reads
        .grants
        .query(
            namespace,
            &credential_grant_query(
                project_ref,
                workflow
                    .vessels
                    .iter()
                    .flat_map(|vessel| vessel.crew.iter().map(|crew| crew.role.clone()))
                    .chain([String::new()])
                    .collect(),
            ),
        )
        .await
        .map_err(|error| format!("list credential grants: {error}"))?;
    let specs = reads
        .credentials
        .query(
            namespace,
            &StoreQuery::names(
                grants
                    .iter()
                    .flat_map(|grant| grant.object.spec.credentials.iter().cloned())
                    .chain(workflow.vessels.iter().flat_map(|vessel| vessel.credential_refs.iter().cloned())),
                true,
            ),
        )
        .await
        .map_err(|error| format!("list credential specs: {error}"))?
        .into_iter()
        .map(|source| (source.object.metadata.name, source.object.spec.consumer))
        .collect::<BTreeMap<_, _>>();
    let all_repositories = repositories.iter().map(|repository| repository.repo_ref.clone()).collect::<BTreeSet<_>>();
    let repository_definitions = reads
        .repositories
        .query(
            namespace,
            &StoreQuery::names(
                repositories
                    .iter()
                    .map(|repository| repository.repo_ref.to_string())
                    .chain(workflow.vessels.iter().flat_map(|vessel| vessel.repository_refs.iter().flatten().map(ToString::to_string))),
                true,
            ),
        )
        .await
        .map_err(|error| format!("list repositories for credential grants: {error}"))?
        .into_iter()
        .map(|source| {
            (
                RepositoryKey(source.object.metadata.name),
                if source.object.spec.is_fork() { RepositoryTrust::Fork } else { RepositoryTrust::Own },
            )
        })
        .collect::<BTreeMap<_, _>>();

    for vessel in &mut workflow.vessels {
        let vessel_repositories = vessel
            .repository_refs
            .as_ref()
            .map(|repositories| repositories.iter().cloned().collect())
            .unwrap_or_else(|| all_repositories.clone());
        let repository_trust = vessel_repositories
            .iter()
            .map(|key| {
                repository_definitions
                    .get(key)
                    .copied()
                    .map(|trust| (key.clone(), trust))
                    .ok_or_else(|| format!("repository `{key}` unavailable for credential grant selection"))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        let matching_grants = grants
            .iter()
            .filter(|source| {
                (vessel.crew.is_empty() && source.object.spec.selector.matches(project_ref, &repository_trust, ""))
                    || vessel.crew.iter().any(|crew| source.object.spec.selector.matches(project_ref, &repository_trust, &crew.role))
            })
            .collect::<Vec<_>>();
        flotilla_resources::validate_matching_grant_permissions(
            matching_grants.iter().map(|grant| (grant.object.metadata.name.as_str(), &grant.object.spec)),
        )
        .map_err(|error| format!("vessel `{}`: {error}", vessel.name))?;
        if vessel.crew.len() > 1 {
            let grant_sets = vessel
                .crew
                .iter()
                .map(|crew| {
                    grants
                        .iter()
                        .filter(|source| source.object.spec.selector.matches(project_ref, &repository_trust, &crew.role))
                        .map(|source| source.object.metadata.name.clone())
                        .collect::<BTreeSet<_>>()
                })
                .collect::<BTreeSet<_>>();
            if grant_sets.len() > 1 {
                return Err(format!(
                    "vessel `{}` has crew roles with different credential grants; place those roles in separate vessels",
                    vessel.name
                ));
            }
        }
        let mut granted = matching_grants.iter().flat_map(|grant| grant.object.spec.credentials.iter().cloned()).collect::<BTreeSet<_>>();
        if let Some(missing) = granted.iter().find(|name| !specs.contains_key(*name)) {
            return Err(format!("credential grant references missing credential `{missing}`"));
        }
        // A harness-bound credential (claude-max, codex) is delivered only to a
        // vessel whose agents use that harness: a grant selects whole projects
        // and roles, and its other vessels' images lack the consumer binary.
        let vessel_adapters =
            flotilla_agent::adapter::required_agent_adapters(&vessel.crew).map_err(|error| format!("vessel `{}`: {error}", vessel.name))?;
        // A credential that supplies a registered account access (a Claude
        // subscription) reaches a requester only through its binding (#3907),
        // never as a vessel-wide reference.
        let account_access = flotilla_agent::account_access::AccountProvisioners::seeded();
        granted.retain(|name| {
            specs.get(name).is_some_and(|consumer| !account_access.supplies_any(consumer))
                // Nothing narrows such a token to reading, so a crew that only reads is not given it.
                && !(github == GithubAccess::ReadOnly && specs.get(name).is_some_and(CredentialConsumer::is_unscoped_github))
                && specs.get(name).and_then(CredentialConsumer::harness_adapter).is_none_or(|adapter| vessel_adapters.contains(adapter))
        });
        let mut credential_scopes = BTreeMap::<String, BTreeSet<_>>::new();
        let mut credential_permissions = BTreeMap::<String, BTreeMap<String, String>>::new();
        for grant in matching_grants {
            for name in grant.object.spec.permissions.keys() {
                if !grant.object.spec.credentials.contains(name) {
                    return Err(format!("grant permissions reference ungranted credential `{name}`"));
                }
                if !matches!(specs.get(name), Some(CredentialConsumer::GithubApp { .. })) {
                    return Err(format!("grant permissions require GitHub App credential `{name}`"));
                }
            }
            let covered_repositories = if grant.object.spec.selector.repositories.is_empty() {
                vessel_repositories.clone()
            } else {
                grant.object.spec.selector.repositories.intersection(&vessel_repositories).cloned().collect()
            };
            for credential in grant.object.spec.credentials.iter().filter(|credential| granted.contains(*credential)) {
                credential_scopes.entry(credential.clone()).or_default().extend(covered_repositories.iter().cloned());
                if let Some(permissions) = grant.object.spec.permissions.get(credential) {
                    let resolved = credential_permissions.entry(credential.clone()).or_default();
                    for (name, level) in permissions {
                        let current = resolved.entry(name.clone()).or_insert_with(|| level.clone());
                        if flotilla_resources::permission_level_rank(level)? > flotilla_resources::permission_level_rank(current)? {
                            *current = level.clone();
                        }
                    }
                }
            }
        }
        for name in &granted {
            if let Some(CredentialConsumer::GithubApp { permissions: declaration, .. }) = specs.get(name) {
                let resolved = capped_github_app_permissions(credential_permissions.get(name), declaration.as_ref())?;
                let resolved = match github {
                    GithubAccess::ReadOnly => Some(read_only_github_app_permissions(resolved.as_ref())),
                    GithubAccess::AsGranted => resolved,
                };
                if let Some(resolved) = resolved {
                    credential_permissions.insert(name.clone(), resolved);
                }
            }
        }
        vessel.credential_refs = granted;
        vessel.credential_scopes = credential_scopes;
        vessel.credential_permissions = credential_permissions;
    }
    Ok(())
}

pub async fn resolve_and_validate_workflow_credentials(
    reads: &AccountAccessReads,
    namespace: &str,
    project_ref: Option<&str>,
    repositories: &[ConvoyRepositorySpec],
    placement: Option<&ResourceObject<FulfilmentKind>>,
    workflow: &mut WorkflowTemplateSpec,
    github: GithubAccess,
) -> Result<(), String> {
    resolve_workflow_credentials(reads, namespace, project_ref, repositories, workflow, github).await?;
    validate_workflow_credentials(&*reads.hosts, namespace, workflow, placement).await?;
    crate::account_access::validate_account_access(reads, namespace, project_ref, repositories, workflow, placement).await.map(|_| ())
}

pub async fn resolve_and_validate_workflow_credentials_for_capability_admission(
    reads: &AccountAccessReads,
    namespace: &str,
    project_ref: Option<&str>,
    repositories: &[ConvoyRepositorySpec],
    placement: Option<&ResourceObject<FulfilmentKind>>,
    workflow: &mut WorkflowTemplateSpec,
    github: GithubAccess,
) -> Result<(), String> {
    resolve_workflow_credentials(reads, namespace, project_ref, repositories, workflow, github).await?;
    validate_workflow_credentials_for_admission(&*reads.hosts, namespace, workflow, placement, true).await?;
    crate::account_access::validate_account_access(reads, namespace, project_ref, repositories, workflow, placement).await.map(|_| ())
}

pub async fn validate_workflow_credentials(
    hosts: &dyn KindListed<ResourceHost>,
    namespace: &str,
    workflow: &WorkflowTemplateSpec,
    placement: Option<&ResourceObject<FulfilmentKind>>,
) -> Result<(), String> {
    validate_workflow_credentials_for_admission(hosts, namespace, workflow, placement, false).await
}

pub async fn validate_workflow_credentials_for_admission(
    hosts: &dyn KindListed<ResourceHost>,
    namespace: &str,
    workflow: &WorkflowTemplateSpec,
    placement: Option<&ResourceObject<FulfilmentKind>>,
    allow_unready: bool,
) -> Result<(), String> {
    let required = workflow.vessels.iter().flat_map(|vessel| vessel.credential_refs.iter().cloned()).collect::<BTreeSet<_>>();
    let Some(first) = required.first() else { return Ok(()) };
    let Some(placement) = placement else {
        return Err(format!("workflow requires credential `{first}`, but no placement is available"));
    };
    let target_host = placement_target_host(hosts, namespace, placement).await?;
    let host = authoritative_placement_host(hosts, namespace, &target_host, &placement.metadata.name).await?;
    let host_label = target_host.display_name;
    let generation = host_generation(host.status.as_ref()).to_string();
    let Some(mut status) = host.status else {
        return Err(format!(
            "placement `{}` host `{host_label}` generation `{generation}` has no observed status",
            placement.metadata.name
        ));
    };
    status.apply_heartbeat_readiness(flotilla_resources::clock::now());
    if !status.ready && !allow_unready {
        return Err(placement_host_not_ready_reason(&placement.metadata.name, &host_label, &generation, &status));
    }
    if let Some(refusal) = missing_agents_refusal(placement, &host_label, &status).filter(|_| !allow_unready) {
        return Err(refusal);
    }
    let held = status.held_credentials().map_err(|error| {
        format!(
            "placement `{}` host `{host_label}` generation `{generation}` has invalid held-credential capability: {error}",
            placement.metadata.name
        )
    })?;
    if let Some(missing) = required.iter().find(|credential| !held.contains(*credential)) {
        return Err(format!(
            "workflow requires credential `{missing}`, which placement `{}` host `{host_label}` generation `{generation}` does not hold",
            placement.metadata.name
        ));
    }
    let expiry = status.credential_expiry().map_err(|error| {
        format!("placement `{}` host `{host_label}` has invalid credential expiry capability: {error}", placement.metadata.name)
    })?;
    let now = flotilla_resources::clock::now();
    for credential in &required {
        if let Some(expired_at) = expiry.get(credential).and_then(|entry| entry.expired_at(now)) {
            return Err(format!(
                "credential `{credential}` expired on host `{host_label}` on {} — refresh its material before dispatching",
                expired_at.format("%Y-%m-%d")
            ));
        }
    }
    Ok(())
}

/// Write dispatch-time agent choices into the workflow spec that is about to
/// be snapshotted, so every downstream consumer — placement validation, the
/// vessel reconciler, terminal launch — reads the effective requirement from
/// the selector itself. Loud on anything that cannot take effect: a
/// capability named twice, or one no agent selector in the workflow carries.
/// Dispatch overrides cross the protocol boundary from arbitrary clients, but
/// adapter ids and model names land in fields the launch layer treats as
/// resolver-trusted (`Arg`'s safety invariant). Constrain them to the token
/// charset real harness and model names use before they enter the snapshot.
pub fn apply_agent_overrides(workflow: &mut WorkflowTemplateSpec, overrides: &[flotilla_protocol::AgentOverride]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for choice in overrides {
        if !seen.insert(choice.capability.as_str()) {
            return Err(format!("duplicate --agent override for capability `{}`", choice.capability));
        }
        if let Some(adapter) = choice.adapter.as_ref().filter(|adapter| !valid_token(adapter)) {
            return Err(format!("agent adapter `{adapter}` may only contain alphanumerics, `.`, `_`, and `-`"));
        }
        if let Some(model) = &choice.model {
            if !valid_model(model) {
                return Err(format!("agent model `{model}` may only contain alphanumerics, `.`, `_`, `-`, and `/` between them"));
            }
        }
        if choice.adapter.is_none() && choice.model.is_none() {
            return Err(format!("--agent override for capability `{}` names neither a harness nor a model", choice.capability));
        }
        let mut matched = false;
        for crew in workflow.roles.iter_mut().chain(workflow.vessels.iter_mut().flat_map(|vessel| &mut vessel.crew)) {
            if let CrewSource::Agent { selector, .. } = &mut crew.source {
                if selector.capability == choice.capability {
                    selector.adapter = choice.adapter.clone();
                    selector.model = choice.model.clone();
                    selector.shape = choice.shape.clone();
                    matched = true;
                }
            }
        }
        if !matched {
            let available = workflow
                .roles
                .iter()
                .chain(workflow.vessels.iter().flat_map(|vessel| &vessel.crew))
                .filter_map(|crew| match &crew.source {
                    CrewSource::Agent { selector, .. } => Some(selector.capability.as_str()),
                    CrewSource::Tool { .. } => None,
                })
                .collect::<BTreeSet<_>>();
            if available.is_empty() {
                return Err(format!(
                    "--agent override names capability `{}`, but this workflow has no agent crew to override",
                    choice.capability
                ));
            }
            return Err(format!(
                "--agent override names capability `{}`, but this workflow's agent capabilities are: {}",
                choice.capability,
                available.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    Ok(())
}

/// What admission draws each role's agent with (#4783): the fleet's dispatch weights, the
/// convoy's features, the surface, the accounts usable for this start (#5044) and how each choice
/// is settled.
pub struct AgentDraw<'a> {
    pub weights: &'a flotilla_resources::DispatchWeightsSpec,
    /// The weights' version: `<record>@<revision>`, or `builtin` when the fleet holds none.
    pub version: String,
    pub features: &'a [flotilla_resources::ConvoyFeature],
    /// The start's or the workflow's surface; none takes the weights' default.
    pub surface: Option<flotilla_resources::DispatchSurface>,
    /// Whether the surface is the start's own choice, which a harness the start pins must fit.
    pub surface_requested: bool,
    /// Per role, the accounts each harness that declares account access could use for this start
    /// ([`crate::account_access::usable_accounts`]). A harness a role's map leaves out is never
    /// dropped for want of an account.
    pub accounts: &'a BTreeMap<String, BTreeMap<String, crate::agent_draw::AccountsFor>>,
    pub pick: crate::agent_draw::Pick<'a>,
    /// Per role, the harness a preview settles its draw on, as though drawn.
    pub supposed: &'a BTreeMap<String, String>,
}

/// The shapes `harness`'s connector declares, its default first; none for a harness without one.
pub fn declared_shapes(harness: &str) -> Vec<String> {
    use flotilla_agent_connector::{SegmentKind, SegmentValues};
    let segments = segments_of(harness);
    let Some(declaration) = segments.declarations().iter().find(|declaration| declaration.kind == SegmentKind::Shape) else {
        return Vec::new();
    };
    let SegmentValues::Named(values) = &declaration.values else { return Vec::new() };
    let mut shapes = values.clone();
    if let Some(position) = declaration.default.as_ref().and_then(|default| shapes.iter().position(|shape| shape == default)) {
        let default = shapes.remove(position);
        shapes.insert(0, default);
    }
    shapes
}

/// Each agent role's choice, by precedence: a convoy-start override replaces the capability's
/// harness, model and shape; otherwise the workflow's selector, each field it leaves out taken from
/// the role's definition. What neither fixes is drawn from the dispatch weights among what the
/// fixed fields allow (#4783). A harness and a model the start pins, or a harness and the surface
/// it pins, that the weights say do not go together refuse the start. A role drawn once keeps its
/// draw wherever it appears in the workflow. Records where each setting came from in `cascade`: a
/// drawn one as `sampled`, with its probability and the weights' version.
/// Returns each agent role's decisions for the launch's decision document (#5047): the features,
/// the pins with where each came from, and the draw's working, the one its span logs.
pub fn choose_agents(
    workflow: &mut WorkflowTemplateSpec,
    cascade: &mut flotilla_resources::ResolvedCascade,
    overrides: &[flotilla_protocol::AgentOverride],
    override_layer: &str,
    draw: &AgentDraw<'_>,
) -> Result<AgentDecisions, String> {
    use flotilla_protocol::decisions::{DecidedFeature, DecidedPin, RoleDecision};
    apply_agent_overrides(workflow, overrides)?;
    let features: Vec<String> = draw.features.iter().map(|feature| feature.name.clone()).collect();
    let decided_features: Vec<DecidedFeature> = draw
        .features
        .iter()
        .map(|feature| DecidedFeature { name: feature.name.clone(), source: feature_source(feature.source).to_owned() })
        .collect();
    let seed = match draw.pick {
        crate::agent_draw::Pick::Random(random) => random.seed(),
        crate::agent_draw::Pick::Likeliest => 0,
    };
    let mut decisions = AgentDecisions { weights_version: draw.version.clone(), seed, ..AgentDecisions::default() };
    let surface = draw.surface.unwrap_or(draw.weights.surface_default);
    let mut drawn: BTreeMap<String, Option<crate::agent_draw::Drawn>> = BTreeMap::new();
    for crew in workflow.roles.iter_mut().chain(workflow.vessels.iter_mut().flat_map(|vessel| &mut vessel.crew)) {
        if let CrewSource::Agent { selector, brief_template, .. } = &mut crew.source {
            let overridden = overrides.iter().any(|choice| choice.capability == selector.capability);
            let definition = cascade.roles.get(&crew.role).cloned().unwrap_or_default();
            let mut pinned = BTreeMap::new();
            for (field, target, default) in [
                ("agent", &mut selector.adapter, &definition.agent),
                ("model", &mut selector.model, &definition.model),
                ("shape", &mut selector.shape, &definition.shape),
            ] {
                let key = format!("roles.{}.{field}", crew.role);
                match (overridden, target.as_ref()) {
                    (true, Some(value)) => {
                        cascade.set(&key, value, override_layer);
                        pinned.insert(field.to_owned(), DecidedPin { value: value.clone(), from: override_layer.to_owned() });
                    }
                    (true, None) => drop(cascade.settings.remove(&key)),
                    (false, Some(value)) => {
                        cascade.set(&key, value, "convoy:workflow");
                        pinned.insert(field.to_owned(), DecidedPin { value: value.clone(), from: "workflow".to_owned() });
                    }
                    (false, None) => {
                        *target = default.as_deref().map(String::from);
                        if let Some(value) = target.as_ref() {
                            pinned.insert(field.to_owned(), DecidedPin { value: value.clone(), from: "role definition".to_owned() });
                        }
                    }
                }
            }
            let decision = decisions.roles.entry(crew.role.clone()).or_insert_with(|| RoleDecision {
                features: decided_features.clone(),
                pins: pinned.clone(),
                ..RoleDecision::default()
            });
            if let Some(template) = brief_template {
                cascade.set(&format!("roles.{}.brief_template", crew.role), template, "convoy:workflow");
                cascade.roles.entry(crew.role.clone()).or_default().brief_template = None;
            }
            if let (true, Some(harness)) = (overridden, &selector.adapter) {
                let requested = draw.surface_requested.then_some(surface);
                if let Some(reason) =
                    crate::agent_draw::clash(draw.weights, harness, selector.model.as_deref(), requested, &declared_shapes)
                {
                    return Err(format!("role `{}`: {reason}", crew.role));
                }
            }
            // A model the weights don't name rides on whichever harness is drawn, as a model
            // without a harness always reskinned the capability's harness.
            let pins = crate::agent_draw::Pins {
                harness: selector.adapter.clone().or_else(|| draw.supposed.get(&crew.role).cloned()),
                model: selector.model.clone().filter(|model| crate::agent_draw::known_model(draw.weights, model)),
                shape: selector.shape.clone(),
            };
            // A harness the weights don't name keeps its configured choice whole. Every other role
            // draws, even one pinning harness, model and shape: the draw is then certain, and it
            // spells the pinned model for the harness.
            if let Some(harness) = pins.harness.as_ref().filter(|harness| !draw.weights.harnesses.contains_key(*harness)) {
                if overridden && draw.surface_requested {
                    let note =
                        format!("role `{}`: the dispatch weights do not name {harness}, so the surface does not narrow it", crew.role);
                    if !decisions.notes.contains(&note) {
                        decisions.notes.push(note);
                    }
                }
                continue;
            }
            let choice = match drawn.get(&crew.role) {
                Some(choice) => choice.clone(),
                None => {
                    let none = BTreeMap::new();
                    let (working, result) = crate::agent_draw::draw(
                        draw.weights,
                        &selector.capability,
                        &features,
                        surface,
                        &pins,
                        &declared_shapes,
                        draw.accounts.get(&crew.role).unwrap_or(&none),
                        draw.pick,
                    );
                    if let crate::agent_draw::Pick::Random(_) = draw.pick {
                        log_draw(&crew.role, &draw.version, decisions.seed, &working, result.as_ref().err());
                    }
                    decision.agent = Some(working);
                    let choice = match result {
                        Ok(choice) => Some(choice),
                        // A role whose harness is fixed keeps that choice when the weights offer
                        // it nothing: the connector's defaults reach the rest, as before.
                        Err(_) if pins.harness.is_some() => None,
                        Err(reason) => return Err(format!("role `{}`: {reason}", crew.role)),
                    };
                    drawn.insert(crew.role.clone(), choice.clone());
                    choice
                }
            };
            let Some(choice) = choice else {
                // Nothing drawn for a pinned harness: a pinned model it runs still reaches it in
                // its spelling.
                if let (Some(harness), Some(model)) = (&pins.harness, &pins.model) {
                    let names = draw.weights.harnesses.get(harness).and_then(|harness| harness.runs(model));
                    if let Some(spelling) = names.and_then(|names| names.likeliest()) {
                        selector.model = (!spelling.is_empty()).then(|| spelling.to_owned());
                    }
                }
                continue;
            };
            let sampled = |value: &str, probability: f64| flotilla_resources::ResolvedSetting {
                value: value.to_owned(),
                layer: SAMPLED_LAYER.to_owned(),
                probability: Some(flotilla_resources::Weight(probability)),
                weights_version: Some(draw.version.clone()),
            };
            if selector.adapter.is_none() {
                selector.adapter = Some(choice.harness.clone());
                cascade.settings.insert(format!("roles.{}.agent", crew.role), sampled(&choice.harness, choice.harness_p));
            }
            // The name drawn within the family is recorded beside it when the family was drawn or
            // pinned by its own id (#5044); a pinned name is the pin's, not drawn.
            let version_drawn = match &selector.model {
                None => true,
                Some(_) => pins.model.as_deref() == Some(choice.model.as_str()),
            };
            if selector.model.is_none() {
                selector.model = choice.spelling.clone();
                cascade.settings.insert(format!("roles.{}.model", crew.role), sampled(&choice.model, choice.model_p));
            } else if pins.model.is_some() {
                // A model the weights name, pinned by its family or one of a harness's names for
                // it, reaches the drawn harness as the name drawn.
                selector.model = choice.spelling.clone();
            }
            if let (true, Some(name)) = (version_drawn, &choice.spelling) {
                cascade.settings.insert(format!("roles.{}.{VERSION_SETTING}", crew.role), sampled(name, choice.version_p));
            }
            if selector.shape.is_none() {
                if let Some(shape) = &choice.shape {
                    selector.shape = Some(shape.clone());
                    // The shape follows the harness and the surface: it is certain once they are.
                    cascade.settings.insert(format!("roles.{}.shape", crew.role), sampled(shape, 1.0));
                }
            }
        }
    }
    validate_agent_choices(workflow)?;
    Ok(decisions)
}

/// What admission decided for a launch's agents before its accounts were drawn (#5047): the
/// weights' version, the random source's seed, and each agent role's decisions.
#[derive(Debug, Clone, Default)]
pub struct AgentDecisions {
    pub weights_version: String,
    pub seed: u64,
    pub roles: BTreeMap<String, flotilla_protocol::decisions::RoleDecision>,
    /// What the start asked for that changes nothing.
    pub notes: Vec<String>,
}

/// How long a launch's decision document is given to be written before the write is reported as
/// not done (#5047). The start never waits for it.
pub const DECISION_WRITE_BOUND: std::time::Duration = std::time::Duration::from_secs(30);

/// Launch `launch`'s decision document: its agent roles' decisions with each role's account draws
/// beside them, at `now`. A launch with no agent draw (`convoy create`, or every role pinned)
/// takes `seed`, its random source's, and records no weights version.
pub fn decision_document(
    launch: &str,
    agents: Option<&AgentDecisions>,
    chosen: &crate::account_access::ChosenBindings,
    seed: u64,
    now: chrono::DateTime<chrono::Utc>,
) -> flotilla_protocol::decisions::DecisionDocument {
    use flotilla_protocol::decisions::{DecidedPin, DecisionDocument, DECISION_FORMAT};
    let mut roles = agents.map(|agents| agents.roles.clone()).unwrap_or_default();
    for (role, working) in &chosen.workings {
        let decision = roles.entry(role.clone()).or_default();
        if let Some(pinned_by) = &working.pinned_by {
            let credential = working.drawn.clone().unwrap_or_default();
            decision.pins.insert(ACCOUNT_SETTING.to_owned(), DecidedPin { value: credential, from: pinned_by.clone() });
        }
        decision.accounts.push(working.clone());
    }
    DecisionDocument {
        format: DECISION_FORMAT,
        launch: launch.to_owned(),
        decided_at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        weights_version: agents.map(|agents| agents.weights_version.clone()),
        seed: agents.map_or(seed, |agents| agents.seed),
        roles,
    }
}

/// Where a feature came from, as the decision document says it.
fn feature_source(source: flotilla_resources::FeatureSource) -> &'static str {
    match source {
        flotilla_resources::FeatureSource::Label => "issue label",
        flotilla_resources::FeatureSource::Dispatcher => "convoy start --feature",
    }
}

/// The inputs a convoy is admitted with: each declared input's value, given or defaulted. A start
/// whose inputs the workflow refuses is refused, naming each.
fn admitted_inputs(workflow: &WorkflowTemplateSpec, given: &[(String, String)]) -> Result<BTreeMap<String, InputValue>, String> {
    let (values, refusals) = flotilla_resources::resolve_inputs(workflow, given);
    if !refusals.is_empty() {
        return Err(refusals.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "));
    }
    Ok(values.into_iter().map(|(name, value)| (name, InputValue::String(value))).collect())
}

/// The labels of a convoy's issues at dispatch, each once, in order: its label features (#4783).
fn issue_labels(issues: &[ConvoyIssue]) -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    for label in issues.iter().flat_map(|issue| &issue.snapshot.labels) {
        if !labels.contains(label) {
            labels.push(label.clone());
        }
    }
    labels
}

/// The cascade layer of a value the weighted draw chose (#4783).
pub const SAMPLED_LAYER: &str = "sampled";

/// The role setting recording the harness's name drawn within the model family (#5044), beside
/// `model`, the family.
pub const VERSION_SETTING: &str = "version";

/// `convoy start --account` pins by role, refusing a role pinned twice.
fn account_pins(pins: &[(String, String)]) -> Result<BTreeMap<String, String>, String> {
    let mut by_role = BTreeMap::new();
    for (role, credential) in pins {
        if by_role.insert(role.clone(), credential.clone()).is_some() {
            return Err(format!("duplicate --account pin for role `{role}`"));
        }
    }
    Ok(by_role)
}

/// The role setting recording a `convoy start --account` pin (#5044).
pub const ACCOUNT_SETTING: &str = "account";

/// The draw's working, on the `dispatch.draw` span the OpenTelemetry path exports: the base row,
/// the multipliers, what was dropped and why, the distributions, and the seed.
fn log_draw(role: &str, version: &str, seed: u64, working: &crate::agent_draw::Working, refusal: Option<&String>) {
    let working = serde_json::to_string(working).unwrap_or_else(|error| format!("unencodable working: {error}"));
    let span = tracing::info_span!("dispatch.draw", role, weights_version = version, seed, working = %working);
    let _entered = span.enter();
    match refusal {
        Some(reason) => tracing::warn!(role, %reason, "no agent could be drawn"),
        None => tracing::info!(role, "drew the role's agent"),
    }
}

/// Refuses a role whose choice names a model or shape its harness's connector does not declare,
/// such as `codex:sdk`, which a role's harness and shape from different layers can make.
pub fn validate_agent_choices(workflow: &WorkflowTemplateSpec) -> Result<(), String> {
    for crew in workflow.roles.iter().chain(workflow.vessels.iter().flat_map(|vessel| &vessel.crew)) {
        if let CrewSource::Agent { selector, .. } = &crew.source {
            let adapter = AgentRequirement::of_selector(selector)?.adapter;
            let chosen = ChosenSegments { model: selector.model.clone(), shape: selector.shape.clone() };
            chosen.check(&segments_of(&adapter)).map_err(|reason| format!("role `{}` chooses {adapter}: {reason}", crew.role))?;
        }
    }
    Ok(())
}

pub fn required_workflow_agent_adapters(workflow: &WorkflowTemplateSpec) -> Result<BTreeSet<String>, String> {
    required_agent_adapters(workflow.vessels.iter().flat_map(|vessel| &vessel.crew))
}

pub async fn placement_agent_adapters(
    hosts: &dyn KindQueried<ResourceHost>,
    namespace: &str,
    placement: &ResourceObject<FulfilmentKind>,
    allow_unready: bool,
) -> Result<(BTreeSet<String>, String), String> {
    if let FulfilmentRealisation::DockerPerVessel { image } = &placement.spec.realisation {
        // A composed image carries exactly the harness layers its vessels' roles
        // resolve to (resolution refuses otherwise); a literal image's are what
        // its host probed it for.
        match image {
            None | Some(flotilla_resources::PlacementImageSource::Built { .. }) => Ok((BTreeSet::new(), "composed image".to_string())),
            Some(image) => {
                let detail = format!("image `{}`", image.resolve()?);
                let target_host = named_placement_host(hosts, namespace, placement).await?;
                let host = authoritative_placement_host(hosts, namespace, &target_host, &placement.metadata.name).await?;
                let probed = host
                    .status
                    .as_ref()
                    .and_then(|status| status.fulfilment_facts.get(&placement.metadata.name))
                    .map(|facts| facts.harnesses.keys().cloned().collect())
                    .unwrap_or_default();
                Ok((probed, detail))
            }
        }
    } else if placement.spec.realisation == FulfilmentRealisation::HostDirect {
        let target_host = named_placement_host(hosts, namespace, placement).await?;
        let host = authoritative_placement_host(hosts, namespace, &target_host, &placement.metadata.name).await?;
        let host_label = target_host.display_name;
        let ssh_host = is_ssh_host(&host);
        let generation = host_generation(host.status.as_ref()).to_string();
        let mut status = host.status.ok_or_else(|| {
            format!("placement `{}` host `{host_label}` generation `{generation}` has no observed status", placement.metadata.name)
        })?;
        status.apply_heartbeat_readiness(flotilla_resources::clock::now());
        if !status.ready && !allow_unready {
            return Err(placement_host_not_ready_reason(&placement.metadata.name, &host_label, &generation, &status));
        }
        if let Some(refusal) = missing_agents_refusal(placement, &host_label, &status).filter(|_| !allow_unready) {
            return Err(refusal);
        }
        let mut available_adapters = status.agent_adapters().map_err(|error| {
            format!(
                "placement `{}` host `{}` generation `{generation}` has invalid agent adapter capabilities: {error}",
                placement.metadata.name, host_label
            )
        })?;
        // #4093: an SSH host's crews run the pinned harness delivered to them, so the host
        // offers each pinned adapter whatever its PATH holds.
        if ssh_host {
            available_adapters.extend(flotilla_resources::stdlib::stdlib_harness_pins().keys().cloned());
        }
        Ok((available_adapters, format!("host `{host_label}`")))
    } else {
        Ok((BTreeSet::new(), "unknown target environment".to_string()))
    }
}

pub fn convoy_fallback_slug(title: &str, id: &str) -> String {
    let slug = flotilla_resources::kebab_slug(&format!("{title}-{id}"));
    let slug = if slug.is_empty() { "convoy".to_string() } else { slug };
    const MAX_CONVOY_NAME_LEN: usize = 63;
    if slug.len() <= MAX_CONVOY_NAME_LEN {
        return slug;
    }
    let digest = format!("{:x}", Sha256::digest(slug.as_bytes()));
    let suffix = &digest[..8];
    let max_base_len = MAX_CONVOY_NAME_LEN - suffix.len() - 1;
    let base = slug.chars().take(max_base_len).collect::<String>().trim_matches('-').to_string();
    format!("{base}-{suffix}")
}

/// How many branches a generated guess tries, counting the guess itself (#4840).
const MAX_BRANCH_GUESSES: u32 = 50;

pub fn convoy_issues_fallback_slug(issues: &[ConvoyIssue], project_display_name: &str, project_ref: &str) -> String {
    match issues {
        [] => convoy_fallback_slug(project_display_name, project_ref),
        [issue] => convoy_fallback_slug(&issue.snapshot.title, &issue.reference.id),
        issues => {
            let issue_ids = issues.iter().map(|issue| issue.reference.id.as_str()).collect::<Vec<_>>().join("-");
            convoy_fallback_slug("batch-issues", &issue_ids)
        }
    }
}

pub fn convoy_issue_name_context(issue: &ConvoyIssue) -> String {
    format!("Issue {}: {}\n{}", issue.reference.id, issue.snapshot.title, issue.snapshot.body.as_deref().unwrap_or_default())
}

pub fn validate_convoy_name(name: &str) -> Result<(), String> {
    if name.len() > 63
        || !name.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || !name.bytes().next().is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        || !name.bytes().last().is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    {
        return Err(format!("convoy name `{name}` must be a lowercase DNS label of at most 63 characters"));
    }
    Ok(())
}

pub fn validate_convoy_branch(branch: &str) -> Result<(), String> {
    let invalid_character =
        branch.bytes().any(|byte| byte <= b' ' || byte == 0x7f || matches!(byte, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\'));
    let invalid_component =
        branch.split('/').any(|component| component.is_empty() || component.starts_with('.') || component.ends_with(".lock"));
    if branch.len() > 1024
        || branch == "@"
        || branch.starts_with('-')
        || branch.starts_with("refs/")
        || branch.ends_with('.')
        || branch.contains("..")
        || branch.contains("@{")
        || invalid_character
        || invalid_component
    {
        return Err(format!("branch `{branch}` is not a valid git branch name"));
    }
    Ok(())
}

pub fn parse_ad_hoc_capability_need(value: &str) -> Result<CapabilityNeed, String> {
    CapabilityNeed::parse_ad_hoc(value)
}

/// Image acquisition is a placement cost, after host liveness and before other
/// economic tie breaks. Host inventories are hints; delivery verifies identity.
/// A composed placement costs its most expensive vessel image: Held when the
/// host's inventory holds the Built digest, RegistryPull when the build was
/// pushed to the registry, otherwise Build. A drydock's provider instance that
/// has published no inventory is NotKnown.
async fn image_placement_cost(
    designations: &dyn KindKeyed<flotilla_resources::FleetDesignation>,
    namespace: &str,
    host: Option<&ResourceObject<ResourceHost>>,
    provider_instance: Option<&str>,
    realisation: &flotilla_resources::FulfilmentRealisation,
    composed: Option<BTreeSet<&str>>,
    lifecycle_reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>,
) -> Result<flotilla_resources::ImageAcquisitionCost, String> {
    use flotilla_resources::{
        FulfilmentRealisation, ImageAcquisitionCost, PlacementImageSource, FLEET_DESIGNATION_NAME, IMAGE_DIGESTS_CAPABILITY,
    };
    let image = match realisation {
        FulfilmentRealisation::HostDirect | FulfilmentRealisation::RetiredCloudSandbox => return Ok(ImageAcquisitionCost::Held),
        FulfilmentRealisation::DockerPerVessel { image } | FulfilmentRealisation::Drydock { image, .. } => image,
    };
    let held = host
        .and_then(|host| host.status.as_ref())
        .and_then(|status| status.capabilities.get(IMAGE_DIGESTS_CAPABILITY))
        .and_then(|value| serde_json::from_value::<flotilla_resources::LocalImageInventories>(value.clone()).ok())
        .unwrap_or_default();
    let held = held.held(provider_instance);
    if held.is_none() && matches!(realisation, FulfilmentRealisation::Drydock { .. }) {
        return Ok(ImageAcquisitionCost::NotKnown);
    }
    let is_held = |image: &str| {
        held.is_some_and(|held| held.contains(image) || image.rsplit_once('@').is_some_and(|(_, digest)| held.contains(digest)))
    };
    if let Some(identities) = composed {
        let architecture = host.and_then(flotilla_resources::image_architecture::host_architecture);
        let image_cache = crate::image_build::fleet_image_cache(designations, namespace).await?;
        let mut cost = ImageAcquisitionCost::Held;
        for identity in identities {
            let digest = match (&architecture, host) {
                (Some(architecture), Some(host)) => {
                    let name = crate::image_build::expected_build_name(identity, architecture, image_cache.as_ref(), &host.metadata.name);
                    let reads = Arc::clone(&lifecycle_reads);
                    tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.image_builds()?.get(&name)))
                        .await
                        .map_err(|error| format!("read image build: {error}"))??
                        .and_then(|build| build.digest().map(str::to_owned))
                }
                _ => None,
            };
            let vessel = match digest {
                Some(digest) if is_held(&digest) => ImageAcquisitionCost::Held,
                Some(digest) if digest.contains('@') => ImageAcquisitionCost::RegistryPull,
                _ => ImageAcquisitionCost::Build,
            };
            cost = cost.max(vessel);
        }
        return Ok(cost);
    }
    let image = match image {
        Some(PlacementImageSource::Literal(image)) => Some(image.as_str()),
        _ => None,
    };
    if image.is_some_and(is_held) {
        return Ok(ImageAcquisitionCost::Held);
    }
    let cache = match designations.get(namespace, FLEET_DESIGNATION_NAME).await {
        Ok(fleet) => fleet.spec.image_cache,
        Err(ResourceError::NotFound { .. }) => None,
        Err(error) => return Err(error.to_string()),
    };
    let registry = cache.as_ref().is_some_and(|cache| {
        image.is_some_and(|reference| {
            reference
                .rsplit_once('@')
                .is_some_and(|(repository, digest)| repository == cache.repository && flotilla_resources::is_image_digest(digest))
        })
    });
    Ok(if registry { ImageAcquisitionCost::RegistryPull } else { ImageAcquisitionCost::Build })
}

/// The FleetDesignation, as the one-entry catalog the cascade readers take; empty before the fleet
/// is designated.
async fn fleet_designations(
    designations: &dyn KindKeyed<flotilla_resources::FleetDesignation>,
    namespace: &str,
) -> Result<Vec<ResourceObject<flotilla_resources::FleetDesignation>>, String> {
    match designations.get(namespace, flotilla_resources::FLEET_DESIGNATION_NAME).await {
        Ok(designation) => Ok(vec![designation]),
        Err(ResourceError::NotFound { .. }) => Ok(Vec::new()),
        Err(error) => Err(error.to_string()),
    }
}

/// The definitions of `records` named in `names`, built-ins included.
async fn named_definitions<R: flotilla_resources::Resource>(
    records: &dyn KindListed<R>,
    namespace: &str,
    names: &BTreeSet<String>,
) -> Result<Vec<ResourceObject<R>>, String> {
    Ok(records
        .definitions(namespace)
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|definition| names.contains(&definition.metadata.name))
        .collect())
}

fn require_open_continuation(status: &flotilla_protocol::ChangeRequestStatus, id: &str) -> Result<(), String> {
    if matches!(status, flotilla_protocol::ChangeRequestStatus::Open | flotilla_protocol::ChangeRequestStatus::Draft) {
        Ok(())
    } else {
        Err(format!("cannot continue {status:?} change request #{id}; reopen it explicitly first"))
    }
}

#[cfg(test)]
pub async fn handler_contract_fixture() -> HandlerContractFixture {
    handler_contract_fixture_with(|path| path).await
}

/// [`handler_contract_fixture`], admission writing its convoys through `wrap` of the engine's path.
#[cfg(test)]
pub async fn handler_contract_fixture_with(wrap: impl FnOnce(EngineConvoyPath) -> EngineConvoyPath) -> HandlerContractFixture {
    use flotilla_discovery_testkit::fake_discovery;

    // Discovery stands in for host/subprocess I/O; orchestration and stores are real.
    let temp = tempfile::tempdir().expect("config");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let discovery = Arc::new(fake_discovery(false));
    let local_environment_id = EnvironmentId::new("local");
    let environments: Arc<dyn Environments> = Arc::new(FixtureEnvironment {
        host: flotilla_protocol::qualified_path::HostId::new("host"),
        runner: discovery.runner.clone(),
        bag: flotilla_discovery::run_host_detectors(&discovery.host_detectors, &*discovery.runner, &*discovery.env).await,
    });
    // Every kind is the engine's, its Convoy path over the same decided store.
    let engine = flotilla_engine_convoys_testkit::EngineHome::open("host");
    let provisioning_namespace = Arc::new(std::sync::RwLock::new("flotilla".into()));
    let query_port: Arc<dyn ChangeRequestQueryPort> = Arc::new(FixtureQueries);
    let issue_query_port: Arc<dyn IssueQueryPort> = Arc::new(FixtureQueries);
    let observation_source = Arc::new(ProviderChangeRequestObservationSource::new(source_reads(&engine), query_port.clone()));
    let repository_change_requests = Arc::new(RwLock::new(HashMap::new()));
    let brief_artifact_writer = Arc::new(RwLock::new(None));
    let admission_free_space_path = Arc::new(std::sync::RwLock::new(temp.path().to_path_buf()));
    let clock: Arc<dyn Clock> = Arc::new(flotilla_store_testkit::PausedClock::start());
    let admission = ConvoyAdmission::builder()
        .kinds(crate::test_support::home_kinds(&engine))
        .home(NodeId::new(engine.engine.home()))
        .convoys(wrap(engine.convoys.path()))
        .accounts(Arc::clone(&engine.engine.ports.accounts))
        .discovered_checkouts(DiscoveredCheckouts::default())
        .config(Arc::clone(&config))
        .discovery(Arc::clone(&discovery))
        .environments(Arc::clone(&environments))
        .local_environment_id(local_environment_id.clone())
        .provisioning_namespace(Arc::clone(&provisioning_namespace))
        .repository_change_requests(Arc::clone(&repository_change_requests))
        .change_request_port(query_port)
        .issue_port(issue_query_port)
        .change_request_observation_source(Arc::clone(&observation_source))
        .brief_artifact_writer(Arc::clone(&brief_artifact_writer))
        .admission_free_space_path(Arc::clone(&admission_free_space_path))
        .clock(Arc::clone(&clock))
        .fulfilment_decider(Arc::new(StaticFulfilmentDecider))
        // The engine's readings, as composition installs them; none is held here.
        .lifecycle_reads(Arc::clone(crate::test_support::no_held_checkouts()))
        .attentions(engine.messages.attentions())
        .build();
    HandlerContractFixture { owner: admission, namespace: provisioning_namespace, temp, engine }
}

/// What the change-request observation source reads, from `engine`'s surface.
#[cfg(test)]
fn source_reads(engine: &flotilla_engine_convoys_testkit::EngineHome) -> flotilla_observation::sources::ChangeRequestSourceReads {
    flotilla_observation::sources::ChangeRequestSourceReads {
        change_requests: engine.reads().listed(),
        repositories: engine.reads().listed(),
        crews: Arc::default(),
        credentials: engine.reads().listed(),
    }
}

/// Registers a ready host advertising one host-direct provider and the
/// host-direct kind admission places onto it.
#[cfg(test)]
pub async fn register_host_direct_kind(engine: &flotilla_provisioning_testkit::EngineReads, host: &str) {
    register_host_direct_kind_with(engine, host, BTreeSet::new(), |_| {}).await
}

/// [`register_host_direct_kind`], its kind granting `grants` and its status as `observe` leaves it.
#[cfg(test)]
pub async fn register_host_direct_kind_with(
    engine: &flotilla_provisioning_testkit::EngineReads,
    host: &str,
    grants: BTreeSet<FulfilmentGrant>,
    observe: impl FnOnce(&mut flotilla_resources::HostStatus),
) {
    use flotilla_protocol::provider::{
        CheckoutStrategy, EnvironmentClass, MaterialMode, ProviderAdvertisement, ProviderCapabilities, ProviderKind, ProviderReadiness,
    };
    let hosts = engine.keyed::<ResourceHost>();
    let created = hosts
        .create(
            "flotilla",
            &InputMeta::builder().name(host.into()).build(),
            flotilla_resources::HostSpec { display_name: host.into(), ..Default::default() },
        )
        .await
        .expect("host");
    let providers = vec![ProviderAdvertisement {
        instance: format!("{host}-direct"),
        kind: Some(ProviderKind::new(EnvironmentClass::HostDirect, "fixture")),
        readiness: ProviderReadiness::Ready,
        drydock: None,
        capture: None,
        capabilities: ProviderCapabilities {
            material_modes: vec![MaterialMode::Shared],
            checkout_strategies: vec![CheckoutStrategy::HostWorktree],
            ..Default::default()
        },
    }];
    let mut status = flotilla_resources::HostStatus {
        capabilities: [(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(), serde_json::json!(providers))].into_iter().collect(),
        heartbeat_at: Some(flotilla_resources::clock::now()),
        ready: true,
        disk_free_bytes: Some(u64::MAX),
        admission_free_space_floor_bytes: Some(0),
        ..Default::default()
    };
    observe(&mut status);
    hosts.set_status("flotilla", host, &created.metadata.resource_version, &status).await.expect("host status");
    engine
        .keyed::<FulfilmentKind>()
        .create(
            "flotilla",
            &InputMeta::builder().name(format!("host-direct-{host}")).build(),
            FulfilmentKindSpec::builder()
                .host_ref(host.into())
                .pool("fake-terminals".into())
                .grants(grants)
                .realisation(flotilla_resources::FulfilmentRealisation::HostDirect)
                .build(),
        )
        .await
        .expect("kind");
}

#[cfg(test)]
pub struct HandlerContractFixture {
    pub owner: ConvoyAdmission,
    pub namespace: Arc<std::sync::RwLock<String>>,
    pub temp: tempfile::TempDir,
    /// The engine every kind is served from, which keeps its decided store open.
    pub engine: flotilla_engine_convoys_testkit::EngineHome,
}

struct ProbedNamingUtility {
    name: String,
    utility: Arc<dyn AiUtility>,
}

/// Stderr and API error bodies are untrusted and may contain credentials.
/// Persist only fixed diagnostic categories, never arbitrary utility output.
fn naming_failure_summary(utility: &str, error: &str) -> String {
    let lower = error.chars().take(1024).collect::<String>().to_ascii_lowercase();
    // Keep identifier separators inside tokens: request_id=req-401 must not
    // resemble the HTTP status phrase "HTTP 401".
    let words =
        lower.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-').filter(|word| !word.is_empty()).collect::<Vec<_>>();
    let has = |phrase: &[&str]| words.windows(phrase.len()).any(|window| window == phrase);
    let summary = if has(&["invalid", "convoy", "names", "response"]) {
        "invalid convoy names response"
    } else if has(&["empty", "convoy", "or", "branch", "name"]) {
        "empty convoy or branch name"
    } else if has(&["oauth", "session", "expired"]) {
        "authentication failed: OAuth session expired and could not be refreshed"
    } else if has(&["authenticate"])
        || has(&["authentication"])
        || has(&["unauthorized"])
        || has(&["http", "401"])
        || has(&["status", "401"])
    {
        "authentication failed"
    } else if has(&["timed", "out"]) || has(&["timeout"]) {
        "name generation timed out"
    } else if has(&["offline"])
        || has(&["connection", "refused"])
        || has(&["connection", "reset"])
        || has(&["could", "not", "connect"])
        || has(&["failed", "to", "connect"])
    {
        "utility unavailable"
    } else if has(&["permission", "denied"]) {
        "utility permission denied"
    } else if has(&["no", "such", "file"]) || has(&["not", "found"]) {
        "utility command unavailable"
    } else if has(&["http", "429"]) || has(&["status", "429"]) || has(&["rate", "limit"]) {
        "utility rate limited"
    } else {
        "utility command or API request failed (unrecognized diagnostic)"
    };
    // Factory identifiers are configuration-owned, not stderr. Bound them too.
    let utility = utility.chars().take(80).collect::<String>();
    format!("{utility}: {summary}")
}

fn resolve_admission_names(
    generated: Option<Result<(String, ConvoyNames), String>>,
    fallback: &str,
    explicit: bool,
    not_attempted_reason: &str,
) -> (ConvoyNames, Option<ConvoyNaming>) {
    let (names, naming) = match generated {
        Some(Ok((utility, names))) => (names, ConvoyNaming::AiUtility { utility }),
        None => (
            ConvoyNames { name: fallback.to_string(), branch: fallback.to_string() },
            ConvoyNaming::DeterministicFallback { reason: not_attempted_reason.to_string() },
        ),
        Some(Err(reason)) => {
            warn!(%reason, "convoy AI naming unavailable; deterministic fallback used");
            (ConvoyNames { name: fallback.to_string(), branch: fallback.to_string() }, ConvoyNaming::DeterministicFallback { reason })
        }
    };
    (names, Some(if explicit { ConvoyNaming::Explicit } else { naming }))
}

async fn probe_admission_ai_utility(
    factories: &[Box<AiUtilityFactory>],
    environment: Option<&EnvironmentBag>,
    config: &dyn ProviderConfigView,
    probe_root: &ExecutionEnvironmentPath,
    runner: Option<Arc<dyn CommandRunner>>,
) -> Result<ProbedNamingUtility, String> {
    let environment = environment.ok_or_else(|| "AI utilities: admitting environment unavailable".to_string())?;
    let runner = runner.ok_or_else(|| "AI utilities: admitting runner unavailable".to_string())?;
    let mut failures = Vec::new();
    for factory in factories {
        let utility_name = factory.descriptor().display_name.chars().take(80).collect::<String>();
        match factory.probe(environment, config, probe_root, Arc::clone(&runner)).await {
            Ok(utility) => return Ok(ProbedNamingUtility { name: utility_name, utility }),
            Err(unmet) => failures.push(format!(
                "{utility_name}: unmet probe requirements: {}",
                unmet.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
            )),
        }
    }
    Err(if failures.is_empty() { "no AI utility factories configured".to_string() } else { failures.join("; ") })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use flotilla_resources::{FulfilmentCostClass, FulfilmentKindSpec, FulfilmentRealisation};

    use super::*;
    use flotilla_store_testkit::cr_name;

    use flotilla_discovery_testkit::FakeChangeRequest;
    use flotilla_protocol::ChangeRequest;

    // Artifact storage is the process boundary; read inventories and rendering
    // use real collaborators. Multiple vessels must not reread a kind.
    #[derive(Default)]
    struct CapturedBriefs(RwLock<Vec<String>>);
    #[async_trait]
    impl BriefArtifactWriter for CapturedBriefs {
        async fn put_brief(
            &self,
            _namespace: &str,
            _convoy: &str,
            _role: &str,
            _subject: &str,
            content: &[u8],
            _charter_commit: Option<&str>,
        ) -> Result<String, String> {
            self.0.write().await.push(String::from_utf8(content.to_vec()).unwrap());
            Ok("digest".into())
        }
    }

    /// `work`'s output, its reads through the engine's ports per kind (keyed, index and whole-kind reads
    /// together) and the records those reads returned per kind, as the engine's ports count them.
    async fn engine_reads<T>(work: impl std::future::Future<Output = T>) -> (T, BTreeMap<String, u64>, BTreeMap<String, u64>) {
        let (output, counts) = flotilla_store::load_metrics::measure(work).await;
        let (reads, returned) = port_reads(&counts);
        (output, reads, returned)
    }

    /// The reads through the engine's ports per kind and the records they returned, from the engine's
    /// counts: a port's counts are under its kind's name with " port" after it.
    fn port_reads(counts: &flotilla_store::load_metrics::ReadCounts) -> (BTreeMap<String, u64>, BTreeMap<String, u64>) {
        let ports = || counts.iter().filter_map(|(kind, c)| kind.strip_suffix(" port").map(|kind| (kind.to_owned(), c)));
        let reads = ports().map(|(kind, c)| (kind, c.keyed + c.index + c.whole_kind)).filter(|(_, n)| *n > 0).collect();
        let returned = ports().map(|(kind, c)| (kind, c.rows)).filter(|(_, n)| *n > 0).collect();
        (reads, returned)
    }

    /// Admits an unrelated system message on the fixture's engine, as the system sends one.
    async fn unrelated_message(fixture: &HandlerContractFixture, name: &str, receiver: String) {
        let intent = flotilla_engine_messages_testkit::intent(
            "system:turn-rules",
            &receiver,
            flotilla_resources::MessageRelation::System,
            "unrelated",
        );
        fixture.engine.messages.primitives().admit(name, &intent).await.expect("admit the message");
    }

    // Repository and cached request joins are one inventory read each; a missing
    // observation on the first repository must not cause point reads per member.
    #[tokio::test(start_paused = true)]
    async fn observed_request_reads_are_bounded_across_repositories() {
        use flotilla_resources::{ChangeRequestSpec, RepositorySpec};
        let mut outcomes = Vec::new();
        for n in [0, 200] {
            let fixture = handler_contract_fixture().await;
            flotilla_engine_messages_testkit::designate_fleet(fixture.engine.reads(), "flotilla").await;
            let mut keys = Vec::new();
            for name in ["first", "second"] {
                let spec = RepositorySpec::remote(format!("https://github.com/acme/{name}")).unwrap();
                keys.push(spec.key());
                fixture
                    .engine
                    .reads()
                    .listed::<Repository>()
                    .create("flotilla", &InputMeta::builder().name(spec.key().to_string()).build(), spec.clone())
                    .await
                    .unwrap();
            }
            let record = ChangeRequestSpec::builder()
                .service("github.com".into())
                .scope("acme/second".into())
                .number(42)
                .observing_authority("root".into())
                .build();
            fixture
                .engine
                .reads()
                .listed::<ResourceChangeRequest>()
                .create(
                    "flotilla",
                    &InputMeta::builder().name(cr_name(&record.service, &record.scope, record.number)).build(),
                    record.clone(),
                )
                .await
                .unwrap();
            for index in 0..n {
                // An unrelated launch on the engine, as admission admits one.
                flotilla_engine_convoys_testkit::launch(
                    &fixture.owner.convoys,
                    flotilla_engine_convoys_testkit::convoy(
                        &format!("unrelated-{index}"),
                        ConvoySpec::builder().workflow_ref("scratch".into()).project_ref("flotilla".into()).build(),
                        flotilla_engine_convoys_testkit::single_agent("coder"),
                    ),
                )
                .await;
                unrelated_message(&fixture, &format!("message-{index}"), "other/unrelated/work/coder".into()).await;
            }
            let (resolved, reads, decoded) = engine_reads(fixture.owner.resolve_observed_convoy_change_request(&keys, Some("42"))).await;
            assert!(resolved.unwrap().is_none());
            for (kind, count) in &reads {
                assert!(*count <= 1, "{kind}: {count} reads");
            }
            assert_eq!(reads.get("Repository"), Some(&1));
            assert_eq!(reads.get("ChangeRequest"), Some(&1));
            assert_eq!(decoded.get("Repository"), Some(&2));
            assert_eq!(decoded.get("ChangeRequest"), Some(&1));
            outcomes.push((reads, decoded));
        }
        assert_eq!(outcomes[0], outcomes[1]);
    }

    #[tokio::test(start_paused = true)]
    async fn admission_brief_reads_are_bounded_across_vessels() {
        let mut outcomes = Vec::new();
        for (reuse, n) in [(false, 2), (false, 200), (true, 2), (true, 200)] {
            let fixture = handler_contract_fixture().await;
            flotilla_engine_messages_testkit::designate_fleet(fixture.engine.reads(), "flotilla").await;
            let writer = Arc::new(CapturedBriefs::default());
            *fixture.owner.brief_artifact_writer.write().await = Some(writer.clone());
            fixture
                .engine
                .reads()
                .listed::<Project>()
                .create(
                    "flotilla",
                    &InputMeta::builder().name("project".into()).build(),
                    ProjectSpec::builder().display_name("Project".into()).build(),
                )
                .await
                .unwrap();
            for index in 0..n {
                // An unrelated launch on the engine, as admission admits one.
                flotilla_engine_convoys_testkit::launch(
                    &fixture.owner.convoys,
                    flotilla_engine_convoys_testkit::convoy(
                        &format!("unrelated-{index}"),
                        ConvoySpec::builder().workflow_ref("scratch".into()).project_ref("project".into()).build(),
                        flotilla_engine_convoys_testkit::single_agent("coder"),
                    ),
                )
                .await;
                unrelated_message(&fixture, &format!("message-{index}"), format!("other/convoy-{index}/work/coder")).await;
            }
            let workflow = WorkflowTemplateSpec::builder()
                .vessels(
                    ["coder", "tester"]
                        .into_iter()
                        .map(|role| {
                            VesselRequirement::builder()
                                .name(role.into())
                                .crew(vec![CrewSpec::builder()
                                    .role(role.into())
                                    .source(CrewSource::Agent {
                                        selector: flotilla_resources::Selector::for_capability("coding"),
                                        prompt: Some("test".into()),
                                        brief_template: None,
                                    })
                                    .build()])
                                .build()
                        })
                        .collect(),
                )
                .build();
            let spec = ConvoySpec::builder().workflow_ref("scratch".into()).project_ref("project".into()).build();
            let convoy = flotilla_engine_convoys_testkit::convoy("target", spec, flotilla_engine_convoys_testkit::single_agent("coder"));
            let listings = fixture.engine.convoys.convoy_listings();
            let ((), counts) = flotilla_store::load_metrics::measure(async {
                if reuse {
                    let snapshot = fixture.owner.load_brief_definitions("flotilla", convoy.repositories(), &workflow).await.unwrap();
                    // Incomplete prepared evidence must refuse, never fall back to native reads.
                    let missing =
                        AdmissionKinds::of_snapshot(&flotilla_store::ViewSnapshot::default(), Arc::clone(fixture.engine.convoys.reads()));
                    let error = fixture
                        .owner
                        .write_briefs("flotilla", &convoy, &workflow, Some(&missing))
                        .await
                        .expect_err("missing prepared evidence");
                    assert!(error.contains("kind Project missing from view snapshot"), "{error}");
                    assert!(fixture
                        .owner
                        .write_briefs("flotilla", &convoy, &workflow, Some(&snapshot))
                        .await
                        .expect("render reused briefs"));
                } else {
                    assert!(fixture.owner.write_admission_briefs("flotilla", &convoy, &workflow).await.expect("render briefs"));
                }
            })
            .await;
            // The brief reads the convoys it may show: no home's convoys are listed.
            assert_eq!(fixture.engine.convoys.convoy_listings(), listings, "{n} launches held");
            assert_eq!(writer.0.read().await.len(), 2);
            let (reads, _) = port_reads(&counts);
            for (kind, count) in &reads {
                assert!(*count <= 1, "{kind}: {count} reads");
            }
            let mut decoded: BTreeMap<String, u64> =
                counts.iter().map(|(kind, c)| (kind.clone(), c.decoded)).filter(|(kind, n)| *n > 0 && !kind.ends_with(" port")).collect();
            // Its address book is made from the project's open convoys, each read whole: once, however
            // many vessels are briefed.
            assert_eq!(decoded.remove("Convoy"), Some(n), "each open convoy is decoded once");
            outcomes.push((reads, decoded));
        }
        assert_eq!(outcomes[0], outcomes[1]);
        assert_eq!(outcomes[2], outcomes[3]);
    }

    // Admission's frozen snapshot kinds live beside the live kinds but are never
    // candidates, even when one would be the minimal choice, nor pinnable.
    fn lab() -> flotilla_resources::PublicationId {
        flotilla_resources::PublicationId { scope: "drydock:lab".into(), name: "drydock/api".into() }
    }

    /// A ready host whose flotillad drives drydockd `lab`, advertising its provider `feta-docker`,
    /// which stores on host `storage`.
    async fn register_drydock_host(engine: &flotilla_provisioning_testkit::EngineReads, host: &str, storage: &str) {
        use flotilla_protocol::provider::{
            CheckoutStrategy, EnvironmentClass, MaterialMode, ProviderAdvertisement, ProviderCapabilities, ProviderKind, ProviderReadiness,
        };
        let hosts = engine.keyed::<ResourceHost>();
        let created = hosts
            .create(
                "flotilla",
                &InputMeta::builder().name(host.into()).build(),
                flotilla_resources::HostSpec { display_name: host.into(), ..Default::default() },
            )
            .await
            .expect("host");
        let providers = vec![ProviderAdvertisement {
            instance: "feta-docker".into(),
            kind: Some(ProviderKind::new(EnvironmentClass::CloudSandbox, "docker_engine")),
            readiness: ProviderReadiness::Ready,
            drydock: Some(lab()),
            capture: None,
            capabilities: ProviderCapabilities {
                material_modes: vec![MaterialMode::Frozen, MaterialMode::Pushed],
                checkout_strategies: vec![CheckoutStrategy::CloneInVessel],
                workspace_root: "/workspace".into(),
                storage_host: Some(storage.into()),
                ..Default::default()
            },
        }];
        let status = flotilla_resources::HostStatus {
            capabilities: [
                (flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(), serde_json::json!(providers)),
                (flotilla_resources::AGENT_ADAPTERS_CAPABILITY.into(), serde_json::json!(["opencode"])),
                (flotilla_resources::HELD_CREDENTIALS_CAPABILITY.into(), serde_json::json!(["go-key"])),
            ]
            .into_iter()
            .collect(),
            heartbeat_at: Some(flotilla_resources::clock::now()),
            ready: true,
            disk_free_bytes: Some(u64::MAX),
            admission_free_space_floor_bytes: Some(0),
            ..Default::default()
        };
        hosts.set_status("flotilla", host, &created.metadata.resource_version, &status).await.expect("host status");
    }

    fn drydock_kind(drydock: flotilla_resources::PublicationId, provider: &str) -> FulfilmentKindSpec {
        FulfilmentKindSpec::builder()
            .host_ref(String::new())
            .pool("cleat".into())
            .realisation(FulfilmentRealisation::Drydock {
                drydock,
                provider: provider.into(),
                image: Some(format!("registry.test/crew@sha256:{}", "a".repeat(64)).into()),
                size: flotilla_resources::CloudSandboxSize { cpus: 2, memory_bytes: 4 << 30, disk_bytes: None },
            })
            .build()
    }

    fn tool_workflow() -> WorkflowTemplateSpec {
        WorkflowTemplateSpec::builder()
            .vessels(vec![VesselRequirement::builder()
                .name("work".into())
                .crew(vec![CrewSpec::builder().role("tool".into()).source(CrewSource::Tool { command: "true".into() }).build()])
                .build()])
            .build()
    }

    // A drydock kind names no host: admission places it on the one host whose flotillad drives
    // its drydockd, and freezes the provider it names, that provider's guest root and its storage
    // host.
    #[tokio::test(start_paused = true)]
    async fn a_drydock_kind_places_on_the_host_driving_its_drydockd() {
        let fixture = handler_contract_fixture().await;
        register_drydock_host(&fixture.engine.engine, "host", "host").await;
        let kinds = fixture.engine.reads().listed::<FulfilmentKind>();
        kinds.create("flotilla", &InputMeta::builder().name("drydock".into()).build(), drydock_kind(lab(), "feta-docker")).await.unwrap();
        let placement = fixture
            .owner
            .resolve_created_convoy_placement(
                "flotilla",
                "flotilla",
                &[],
                &BTreeMap::new(),
                &tool_workflow(),
                None,
                GithubAccess::AsGranted,
            )
            .await
            .expect("placed");
        let selected = placement.selected.expect("the drydock kind");
        assert_eq!((selected.metadata.name.as_str(), selected.spec.host_ref.as_str()), ("drydock", ""));
        let hosts = fixture.engine.reads().listed::<ResourceHost>();
        let target = crate::support::placement_target_host(&*hosts, "flotilla", &selected).await.expect("target");
        assert_eq!(target.reference.as_str(), "host");
        assert_eq!(crate::support::provider_instance(&selected), Some("feta-docker"));
        let frozen = crate::support::frozen_provider(&*hosts, "flotilla", &selected).await.expect("frozen");
        assert_eq!(
            frozen,
            crate::support::FrozenProvider {
                workspace_root: Some("/workspace".to_string()),
                storage_host: Some("host".to_string()),
                capture: None
            }
        );
        assert!(!selected.metadata.labels.contains_key(flotilla_environment::environment::ENVIRONMENT_PROVIDER_INSTANCE_LABEL));
    }

    // Behaviour (#5945): an OpenCode crew is placed on a drydock kind, and a granted Go key is usable
    // there.
    #[tokio::test(start_paused = true)]
    async fn an_opencode_crew_is_admitted_on_a_drydock_kind() {
        let fixture = handler_contract_fixture().await;
        register_drydock_host(&fixture.engine.engine, "host", "host").await;
        let reads = fixture.engine.reads();
        let kinds = reads.listed::<FulfilmentKind>();
        kinds
            .create("flotilla", &InputMeta::builder().name("drydock".into()).build(), drydock_kind(lab(), "feta-docker"))
            .await
            .expect("kind");
        let key = serde_json::json!({
            "consumer": { "adapter": "agent-service-key", "service": "opencode-go", "account": "ops@example.invalid" },
            "lifecycle": "static",
            "source": { "kind": "env", "name": "GO_KEY" },
        });
        reads
            .keyed::<flotilla_resources::CredentialSpec>()
            .create("flotilla", &InputMeta::builder().name("go-key".into()).build(), serde_json::from_value(key).expect("credential"))
            .await
            .expect("credential");
        let grant = serde_json::json!({ "credentials": ["go-key"], "selector": { "projects": ["project"] } });
        reads
            .keyed::<flotilla_resources::CredentialGrant>()
            .create("flotilla", &InputMeta::builder().name("go-key".into()).build(), serde_json::from_value(grant).expect("grant"))
            .await
            .expect("grant");
        let selector =
            flotilla_resources::Selector { capability: "code".into(), adapter: Some("opencode".into()), model: None, shape: None };
        let mut workflow = tool_workflow();
        workflow.vessels[0].crew[0].source = CrewSource::Agent { selector, prompt: Some("work".into()), brief_template: None };

        let placement = fixture
            .owner
            .resolve_created_convoy_placement("flotilla", "flotilla", &[], &BTreeMap::new(), &workflow, None, GithubAccess::AsGranted)
            .await
            .expect("placed");
        let selected = placement.selected.expect("the drydock kind");
        assert_eq!(selected.metadata.name, "drydock");
        let accounts = fixture.owner.kinds.account_access(fixture.owner.discovery.account_declarations());
        let usable =
            crate::account_access::validate_account_access(&accounts, "flotilla", Some("project"), &[], &workflow, Some(&selected))
                .await
                .expect("a usable account");
        let [coder] = usable.as_slice() else { panic!("one requester: {usable:?}") };
        assert_eq!(coder.usable().iter().map(|name| &*name.0).collect::<Vec<_>>(), ["go-key"]);
    }

    /// Fails every clone with one error.
    struct FailingClones(&'static str);

    #[async_trait]
    impl flotilla_provisioning::reconcilers::CloneRuntime for FailingClones {
        async fn clone_and_inspect(&self, _: &str, _: &str) -> Result<Option<String>, String> {
            Err(self.0.into())
        }
        async fn inspect_existing(&self, _: &str) -> Result<Option<String>, String> {
            Ok(None)
        }
    }

    // A host whose clone gave up is refused only when its remote refused it access, and only to a
    // vessel that works in the host's clone of that repository: not one whose drydock stores
    // elsewhere, so clones in itself, nor one scoped to another repository.
    #[tokio::test(start_paused = true)]
    async fn a_refused_clone_refuses_only_a_vessel_that_would_work_in_it() {
        use flotilla_resources::clone_records::CloneRecords as _;
        const REFUSED: &str = "fatal: Authentication failed for 'https://git.example/acme/private'";
        const MISPLACED: &str = "clone target /work/private already exists with origin x, expected y";
        let repository = RepositorySpec::remote("https://git.example/acme/private").expect("repository");
        let other = RepositorySpec::remote("https://git.example/acme/other").expect("repository").key();
        for (error, storage, scope, adopted, refused) in [
            (REFUSED, "host", repository.key(), false, true),
            (REFUSED, "host", repository.key(), true, false),
            (MISPLACED, "host", repository.key(), false, false),
            (REFUSED, "elsewhere", repository.key(), false, false),
            (REFUSED, "host", other, false, false),
        ] {
            let mut fixture = handler_contract_fixture().await;
            register_drydock_host(&fixture.engine.engine, "host", storage).await;
            let kinds = fixture.engine.reads().listed::<FulfilmentKind>();
            kinds
                .create("flotilla", &InputMeta::builder().name("drydock".into()).build(), drydock_kind(lab(), "feta-docker"))
                .await
                .unwrap();

            let clones = flotilla_provisioning_testkit::clones::RunningClones::start("host", Arc::new(FailingClones(error)));
            let environment = flotilla_resources::host_direct_environment_name("host");
            let host_direct = flotilla_resources::HostDirectEnvironmentSpec { host_ref: "host".into(), repo_default_dir: "/work".into() };
            let spec = flotilla_resources::EnvironmentSpec { host_direct: Some(host_direct), ..Default::default() };
            clones.environments.put_ready(&environment, &spec, None, "/work", Default::default());
            let clone = flotilla_resources::CloneSpec::builder()
                .repo_ref(repository.key())
                .url("https://git.example/acme/private".into())
                .env_ref(environment)
                .path("/work/private".into())
                .build();
            let launch = clones.clones.request(&repository, &clone, false).expect("requested");
            let ended = async {
                while !clones.clones.get(&launch, None).expect("read").expect("held").reading.ended() {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            };
            tokio::time::timeout(std::time::Duration::from_secs(60), ended).await.expect("the clone gives up");
            fixture.owner.lifecycle_reads = Arc::clone(&clones.reads);

            let mut workflow = tool_workflow();
            workflow.vessels[0].repository_refs = Some(vec![scope.clone()]);
            let needed = ConvoyRepositorySpec {
                url: "https://git.example/acme/private".into(),
                repo_ref: repository.key(),
                source_ref: "work".into(),
                target_ref: "main".into(),
                workspace_slug: "private".into(),
                subpaths: Vec::new(),
            };
            let adopted = adopted.then(|| (repository.key(), "checkout".to_owned())).into_iter().collect();
            let placed = fixture
                .owner
                .resolve_created_convoy_placement("flotilla", "flotilla", &[needed], &adopted, &workflow, None, GithubAccess::AsGranted)
                .await;
            match placed {
                Ok(_) => assert!(!refused, "{error}, stored at {storage}, scoped to {scope}: placed"),
                Err(why) => assert!(refused && why.contains(REFUSED), "{error}, stored at {storage}, scoped to {scope}: {why}"),
            }
        }
    }

    // Behaviour: a kind whose vessels clone inside themselves is refused to a crew no
    // credential of which signs in to a private repository's own server and may read code there.
    #[tokio::test(start_paused = true)]
    async fn a_vessel_that_clones_itself_needs_a_credential_that_signs_in_to_a_private_repository() {
        use flotilla_replay_testkit::testing::MockRunner;
        use flotilla_resources::{
            CredentialGrantSelector, CredentialGrantSpec, CredentialLifecycle, CredentialSource, CredentialSpecSpec, ForgeKind, ForgeSpec,
        };
        const HUB: &str = "https://github.com/acme/private";
        const LAB: &str = "https://lab.example:8443/acme/private";
        let app = |permissions: Option<&[&str]>| CredentialConsumer::GithubApp {
            actor_login: None,
            installation_id: Some(1),
            installation_repository: None,
            permissions: permissions.map(|names| names.iter().map(|name| ((*name).to_owned(), "read".to_owned())).collect()),
        };
        let token = |host: &str| CredentialConsumer::GitHttpToken { host: host.into(), username: "crew".into() };
        let registry = CredentialConsumer::DockerRegistry { registry: "github.com".into(), username: "crew".into() };
        let forgejo = CredentialConsumer::Forgejo { forge_ref: "lab".into(), username: "crew".into() };
        for (url, consumer, placed) in [
            (HUB, CredentialConsumer::Gh, true),
            (HUB, app(None), true),
            (HUB, app(Some(&["contents", "metadata"])), true),
            (HUB, app(Some(&["issues", "metadata"])), false),
            (HUB, registry, false),
            (HUB, forgejo.clone(), false),
            (LAB, forgejo, true),
            (LAB, token("lab.example:8443"), true),
            (LAB, token("lab.example"), false),
            (LAB, CredentialConsumer::Gh, false),
        ] {
            let fixture = handler_contract_fixture().await;
            register_drydock_host(&fixture.engine.engine, "host", "elsewhere").await;
            let reads = fixture.engine.reads();
            let meta = |name: &str| InputMeta::builder().name(name.into()).build();
            let kinds = reads.listed::<FulfilmentKind>();
            kinds.create("flotilla", &meta("drydock"), drydock_kind(lab(), "feta-docker")).await.expect("kind");
            let forge = ForgeSpec::builder()
                .forge_id("lab".into())
                .kind(ForgeKind::Forgejo)
                .hosts(BTreeSet::from(["lab.example".into()]))
                .https_url("https://lab.example:8443".into())
                .git_ssh_host("lab.example".into())
                .build();
            reads.keyed::<Forge>().create("flotilla", &meta("lab"), forge).await.expect("forge");
            let repository = RepositorySpec::remote(url).expect("repository");
            let key = repository.key();
            reads.keyed::<Repository>().create("flotilla", &meta(&key.to_string()), repository).await.expect("repository");
            let credential = CredentialSpecSpec::builder()
                .consumer(consumer.clone())
                .source(CredentialSource::File { path: "/token".into() })
                .lifecycle(CredentialLifecycle::Static)
                .build();
            reads.keyed::<CredentialSpec>().create("flotilla", &meta("crew"), credential).await.expect("credential");
            let grant = CredentialGrantSpec::builder()
                .selector(CredentialGrantSelector::builder().build())
                .credentials(BTreeSet::from(["crew".to_owned()]))
                .build();
            reads.keyed::<CredentialGrant>().create("flotilla", &meta("crew"), grant).await.expect("grant");
            let server = MockRunner::new(vec![Err("fatal: could not read Username".into())]);
            fixture.owner.discovery.anonymous_reads.ask(&server, url).await;

            let needed = ConvoyRepositorySpec {
                url: url.into(),
                repo_ref: key,
                source_ref: "work".into(),
                target_ref: "main".into(),
                workspace_slug: "private".into(),
                subpaths: Vec::new(),
            };
            // An adopted checkout is on the host: the vessel clones its repository all the same.
            let adopted = BTreeMap::from([(needed.repo_ref.clone(), "checkout".to_owned())]);
            let decided = fixture
                .owner
                .resolve_created_convoy_placement(
                    "flotilla",
                    "flotilla",
                    &[needed],
                    &adopted,
                    &tool_workflow(),
                    None,
                    GithubAccess::AsGranted,
                )
                .await;
            match decided {
                Ok(_) => assert!(placed, "{consumer:?} for {url}: placed"),
                Err(why) => assert!(!placed && why.contains(url) && why.contains("only `crew`"), "{consumer:?} for {url}: {why}"),
            }
        }
    }

    // A kind naming a drydockd no flotillad drives, or a provider its drydockd does not list, is
    // unmet: refused with that reason and never selected.
    #[tokio::test(start_paused = true)]
    async fn a_kind_naming_an_unreached_drydockd_or_provider_is_unmet() {
        let fixture = handler_contract_fixture().await;
        register_drydock_host(&fixture.engine.engine, "host", "host").await;
        let kinds = fixture.engine.reads().listed::<FulfilmentKind>();
        let elsewhere = flotilla_resources::PublicationId { scope: "drydock:lab".into(), name: "drydock/elsewhere".into() };
        kinds
            .create("flotilla", &InputMeta::builder().name("elsewhere".into()).build(), drydock_kind(elsewhere, "feta-docker"))
            .await
            .unwrap();
        kinds.create("flotilla", &InputMeta::builder().name("absent".into()).build(), drydock_kind(lab(), "absent")).await.unwrap();
        kinds.create("flotilla", &InputMeta::builder().name("reached".into()).build(), drydock_kind(lab(), "feta-docker")).await.unwrap();
        let placement = fixture
            .owner
            .resolve_created_convoy_placement(
                "flotilla",
                "flotilla",
                &[],
                &BTreeMap::new(),
                &tool_workflow(),
                None,
                GithubAccess::AsGranted,
            )
            .await
            .expect("placed");
        assert_eq!(placement.selected.map(|kind| kind.metadata.name), Some("reached".to_string()));
        let refused = placement.refused_candidates.into_iter().map(|refusal| (refusal.kind, refusal.reason)).collect::<BTreeMap<_, _>>();
        assert!(refused["elsewhere"].contains("drydockd `drydock:lab:drydock/elsewhere` is driven by no flotillad"), "{refused:?}");
        assert!(refused["absent"].contains("drydockd `drydock:lab:drydock/api` advertises no provider `absent`"), "{refused:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn placement_snapshot_kinds_are_never_candidates() {
        let fixture = handler_contract_fixture().await;
        register_host_direct_kind(&fixture.engine.engine, "host").await;
        let kinds = fixture.engine.reads().listed::<FulfilmentKind>();
        let mut live = kinds.get("flotilla", "host-direct-host").await.unwrap();
        live.spec.grants = BTreeSet::from([flotilla_resources::FulfilmentGrant::network("host".into())]);
        kinds.update("flotilla", &InputMeta::from(&live.metadata), &live.metadata.resource_version, live.spec.clone()).await.unwrap();
        let minimal = FulfilmentKindSpec::builder()
            .host_ref("host".into())
            .pool("fake-terminals".into())
            .realisation(FulfilmentRealisation::HostDirect)
            .build();
        let labelled = BTreeMap::from([(flotilla_resources::PREPARED_SNAPSHOT_LABEL.to_string(), "placement".to_string())]);
        kinds
            .create("flotilla", &InputMeta::builder().name("frozen-by-label".into()).labels(labelled).build(), minimal.clone())
            .await
            .unwrap();
        let workflow = WorkflowTemplateSpec::builder()
            .vessels(vec![VesselRequirement::builder()
                .name("work".into())
                .crew(vec![CrewSpec::builder().role("tool".into()).source(CrewSource::Tool { command: "true".into() }).build()])
                .build()])
            .build();
        let placement = fixture
            .owner
            .resolve_created_convoy_placement("flotilla", "flotilla", &[], &BTreeMap::new(), &workflow, None, GithubAccess::AsGranted)
            .await
            .expect("live kind places");
        assert_eq!(placement.selected.as_ref().map(|kind| kind.metadata.name.as_str()), Some("host-direct-host"));
        let considered = placement
            .refused_candidates
            .iter()
            .map(|refusal| refusal.kind.as_str())
            .chain(placement.viable_not_selected.iter().map(|viable| viable.kind.as_str()))
            .chain(placement.allocation.iter().flat_map(|allocation| allocation.candidates.iter().map(|candidate| candidate.kind.as_str())))
            .collect::<Vec<_>>();
        assert!(!considered.contains(&"frozen-by-label"), "snapshots must not be considered: {considered:?}");
        let error = fixture
            .owner
            .resolve_created_convoy_placement(
                "flotilla",
                "flotilla",
                &[],
                &BTreeMap::new(),
                &workflow,
                Some("frozen-by-label"),
                GithubAccess::AsGranted,
            )
            .await
            .err();
        assert_eq!(error, Some("fulfilment kind `frozen-by-label` does not exist".to_owned()));
    }

    // A host whose Docker provider is not ready names why in the refusal of its Docker kinds.
    #[tokio::test(start_paused = true)]
    async fn an_unready_docker_provider_refuses_its_kinds_with_the_reason() {
        use flotilla_protocol::provider::{
            CheckoutStrategy, EnvironmentClass, MaterialMode, ProviderAdvertisement, ProviderCapabilities, ProviderKind, ProviderReadiness,
        };
        let fixture = handler_contract_fixture().await;
        register_host_direct_kind(&fixture.engine.engine, "host").await;
        let kinds = fixture.engine.reads().listed::<FulfilmentKind>();
        kinds.delete("flotilla", "host-direct-host").await.unwrap();
        let docker = FulfilmentKindSpec::builder()
            .host_ref("host".into())
            .pool("cleat".into())
            .grants(BTreeSet::from([flotilla_resources::FulfilmentGrant::network("scoped".into())]))
            .realisation(FulfilmentRealisation::DockerPerVessel {
                image: Some(flotilla_resources::PlacementImageSource::Literal("ubuntu:24.04".into())),
            })
            .build();
        kinds.create("flotilla", &InputMeta::builder().name("docker-on-host".into()).build(), docker.clone()).await.unwrap();
        let workflow = WorkflowTemplateSpec::builder()
            .vessels(vec![VesselRequirement::builder()
                .name("work".into())
                .crew(vec![CrewSpec::builder().role("tool".into()).source(CrewSource::Tool { command: "true".into() }).build()])
                .build()])
            .build();
        let hosts = fixture.engine.reads().listed::<ResourceHost>();
        let reason = "[docker_vessels] is not set in daemon.toml, so nothing bounds a Docker vessel's memory";
        for readiness in [ProviderReadiness::MissingTool { reason: reason.into() }, ProviderReadiness::Ready] {
            let host = hosts.get("flotilla", "host").await.unwrap();
            let mut status = host.status.clone().unwrap();
            let providers = vec![ProviderAdvertisement {
                instance: "docker".into(),
                kind: Some(ProviderKind::new(EnvironmentClass::Container, "docker")),
                readiness: readiness.clone(),
                drydock: None,
                capture: None,
                capabilities: ProviderCapabilities {
                    material_modes: vec![MaterialMode::Shared],
                    checkout_strategies: vec![CheckoutStrategy::HostWorktree],
                    ..Default::default()
                },
            }];
            status.capabilities.insert(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(), serde_json::json!(providers));
            hosts.set_status("flotilla", "host", &host.metadata.resource_version, &status).await.unwrap();
            let placement = fixture
                .owner
                .resolve_created_convoy_placement("flotilla", "flotilla", &[], &BTreeMap::new(), &workflow, None, GithubAccess::AsGranted)
                .await;
            match readiness {
                ProviderReadiness::Ready => {
                    let placement = placement.expect("a ready Docker provider places");
                    assert_eq!(placement.selected.as_ref().map(|kind| kind.metadata.name.as_str()), Some("docker-on-host"));
                }
                _ => {
                    let error = placement.expect_err("refused");
                    assert!(error.contains("docker-on-host") && error.contains(reason), "{error}");
                }
            }
        }
    }

    // A public, grant-free GitHub project must be refused before creating work
    // when its controller has no observation credential.
    #[tokio::test(start_paused = true)]
    async fn github_observation_credential_gates_grant_free_admission() {
        let mut fixture = handler_contract_fixture().await;
        let runner = flotilla_discovery_testkit::DiscoveryMockRunner::builder()
            .on_run("gh", &["auth", "status", "--hostname", "github.com"], Err("please run gh auth login; secret diagnostic".into()))
            .on_run("gh", &["auth", "status", "--hostname", "github.com"], Ok("authenticated".into()))
            .build();
        Arc::get_mut(&mut fixture.owner.discovery).expect("fixture discovery").runner = Arc::new(runner);
        Arc::get_mut(&mut fixture.owner.discovery).expect("fixture discovery").observation_credentials = Default::default();
        register_host_direct_kind(&fixture.engine.engine, "host").await;
        let repository = flotilla_resources::RepositorySpec::remote("https://github.com/example/public").expect("repository");
        let key = repository.key();
        fixture
            .engine
            .reads()
            .listed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(key.to_string()).build(), repository.clone())
            .await
            .expect("repository");
        let workflow = WorkflowTemplateSpec::builder()
            .vessels(vec![VesselRequirement::builder()
                .name("work".into())
                .crew(vec![CrewSpec::builder().role("tool".into()).source(CrewSource::Tool { command: "true".into() }).build()])
                .build()])
            .build();
        fixture
            .engine
            .reads()
            .listed::<WorkflowTemplate>()
            .create("flotilla", &InputMeta::builder().name("work".into()).build(), workflow.clone())
            .await
            .expect("workflow");
        fixture
            .engine
            .reads()
            .listed::<Project>()
            .create(
                "flotilla",
                &InputMeta::builder().name("public".into()).build(),
                ProjectSpec::builder()
                    .display_name("Public".into())
                    .default_workflow_ref("work".into())
                    .repositories(vec![flotilla_resources::ProjectRepositorySpec::builder()
                        .repo(key)
                        .default_branch("main".into())
                        .build()])
                    .build(),
            )
            .await
            .expect("project");
        let intent = flotilla_protocol::ConvoyStartIntent::builder()
            .project_ref("public".into())
            .name("public-work".into())
            .branch("public-work".into())
            .build();
        let result = fixture.owner.prepare_convoy_admission("flotilla", &intent).await;
        let error = result.err().expect("missing controller credential must refuse admission");
        assert!(error.contains("GitHub observation credential"), "{error}");
        assert!(error.contains("https://github.com"), "{error}");
        assert!(!error.contains("secret diagnostic"), "subprocess diagnostics must not leak");
        assert!(fixture.engine.convoys.listed().is_empty());
        tokio::time::advance(std::time::Duration::from_secs(31)).await;
        assert!(fixture.owner.prepare_convoy_admission("flotilla", &intent).await.is_ok());
        assert!(fixture.owner.discovery.observation_credentials.failures().is_empty());
    }

    // Admission prepares multiple vessels from one selected inventory per kind;
    // unrelated convoys/messages cannot add reads or decoded objects.
    #[tokio::test(start_paused = true)]
    async fn admission_reads_and_decodes_stay_bounded() {
        use flotilla_resources::{ProjectRepositoryRole, ProjectRepositorySpec, RepositorySpec};
        let mut outcomes = Vec::new();
        for n in [0, 200] {
            let fixture = handler_contract_fixture().await;
            flotilla_engine_messages_testkit::designate_fleet(fixture.engine.reads(), "flotilla").await;
            register_host_direct_kind(&fixture.engine.engine, "host").await;
            let repository = RepositorySpec::remote("https://example.com/owner/repo").expect("remote identity");
            let key = repository.key();
            fixture
                .engine
                .reads()
                .listed::<Repository>()
                .create("flotilla", &InputMeta::builder().name(key.to_string()).build(), repository.clone())
                .await
                .unwrap();
            let workflow = WorkflowTemplateSpec::builder()
                .vessels(
                    ["first", "second"]
                        .map(|name| {
                            VesselRequirement::builder()
                                .name(name.into())
                                .crew(vec![CrewSpec::builder()
                                    .role("tool".into())
                                    .source(CrewSource::Tool { command: "true".into() })
                                    .build()])
                                .build()
                        })
                        .to_vec(),
                )
                .build();
            fixture
                .engine
                .reads()
                .listed::<WorkflowTemplate>()
                .create("flotilla", &InputMeta::builder().name("bounded".into()).build(), workflow.clone())
                .await
                .unwrap();
            fixture
                .engine
                .reads()
                .listed::<Project>()
                .create(
                    "flotilla",
                    &InputMeta::builder().name("project".into()).build(),
                    ProjectSpec::builder()
                        .display_name("Project".into())
                        .default_workflow_ref("bounded".into())
                        .repositories(vec![ProjectRepositorySpec::builder()
                            .repo(key)
                            .roles([ProjectRepositoryRole::Code].into())
                            .default_branch("main".into())
                            .build()])
                        .build(),
                )
                .await
                .unwrap();
            for index in 0..n {
                // An unrelated launch on the engine, as admission admits one.
                flotilla_engine_convoys_testkit::launch(
                    &fixture.owner.convoys,
                    flotilla_engine_convoys_testkit::convoy(
                        &format!("unrelated-{index}"),
                        ConvoySpec::builder().workflow_ref("unrelated".into()).project_ref("flotilla".into()).build(),
                        flotilla_engine_convoys_testkit::single_agent("coder"),
                    ),
                )
                .await;
                unrelated_message(&fixture, &format!("message-{index}"), format!("other/convoy-{index}/work/tool")).await;
            }
            let intent = flotilla_protocol::ConvoyStartIntent::builder()
                .project_ref("project".into())
                .name("bounded".into())
                .branch("bounded".into())
                .build();
            let listings = fixture.engine.convoys.convoy_listings();
            let (prepared, reads, decoded) = engine_reads(fixture.owner.prepare_convoy_admission("flotilla", &intent)).await;
            let prepared = prepared.expect("prepare");
            assert_eq!(prepared.workflow.vessels.len(), 2);
            for (kind, count) in &reads {
                assert!(*count <= 1, "{kind}: {count} admission reads");
            }
            assert_eq!(reads.get("Repository"), Some(&1));
            assert_eq!(decoded.get("Repository"), Some(&1));
            assert_eq!(fixture.engine.convoys.convoy_listings(), listings, "no home's convoys are listed");
            assert!(!reads.contains_key("Message"));
            outcomes.push((reads, decoded));
        }
        assert_eq!(outcomes[0], outcomes[1]);
    }

    #[test]
    fn role_refresh_preserves_composed_needs_and_refuses_missing_crew() {
        // Behaviour: routing and admission must allocate the composed crew needs;
        // a missing expanded crew is an error rather than a panic. This is glue:
        // one workflow exercises the copy, empty-crew, and count-mismatch cases.
        let mut workflow = flotilla_resources::single_agent_workflow_spec();
        let project = ProjectSpec::builder().display_name("example".into()).default_workflow_ref("single-agent".into()).build();
        let mut roles = expand_allocation_roles(&mut workflow, &project).expect("expand one role");
        workflow.vessels[0].crew[0].needs.insert(CapabilityNeed::Gpu);
        refresh_allocation_role_crews(&workflow, &mut roles).expect("refresh composed crew");
        assert_eq!(roles[0].crew, workflow.vessels[0].crew[0]);
        workflow.vessels[0].crew.clear();
        assert_eq!(refresh_allocation_role_crews(&workflow, &mut roles).expect_err("empty crew must refuse"), "vessel `work` has no crew");
        workflow.vessels.clear();
        assert_eq!(
            refresh_allocation_role_crews(&workflow, &mut roles).expect_err("unpaired roles must refuse"),
            "expanded roles and vessels must have the same count"
        );
        roles.clear();
        refresh_allocation_role_crews(&workflow, &mut roles).expect("empty workflow has no roles to refresh");
    }

    struct FakeQueryPort {
        tracker: Arc<dyn ChangeRequestTracker>,
        discoveries: AtomicUsize,
    }

    #[async_trait]
    impl ChangeRequestQueryPort for FakeQueryPort {
        async fn discover_repository_change_request(
            &self,
            _namespace: &str,
            _repository: &RepositorySpec,
        ) -> Result<Arc<dyn ChangeRequestTracker>, String> {
            self.discoveries.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::clone(&self.tracker))
        }
        fn merge_check(&self, _repository: &RepositorySpec) -> Arc<dyn flotilla_change_request::MergeCheck> {
            Arc::new(flotilla_change_request::NoMergeCheck)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn observed_change_request_uses_injected_repository_query() {
        let engine = flotilla_engine_convoys_testkit::EngineHome::open("host");
        let repository = RepositorySpec::remote("https://github.com/acme/repo").expect("repository");
        let key = repository.key();
        engine
            .reads()
            .keyed::<Repository>()
            .create("flotilla", &InputMeta::builder().name(key.to_string()).build(), repository.clone())
            .await
            .expect("repository declaration");
        let tracker = Arc::new(FakeChangeRequest::new());
        tracker
            .add_change_requests(vec![(
                "7".to_string(),
                ChangeRequest {
                    title: "Ready".to_string(),
                    branch: "feature".to_string(),
                    status: flotilla_protocol::ChangeRequestStatus::Open,
                    body: None,
                    provider_name: "fake".to_string(),
                    provider_display_name: "Fake".to_string(),
                },
            )])
            .await;
        let port = Arc::new(FakeQueryPort { tracker, discoveries: AtomicUsize::new(0) });
        let source = ProviderChangeRequestObservationSource::new(source_reads(&engine), port.clone());
        let subject = ChangeRequestKey::new(
            "flotilla",
            flotilla_resources::address::stored_change_request_address("github.com", "acme/repo", 7, &[]).expect("address"),
        )
        .expect("key");

        let status = source.observe(&subject).await.expect("observed change request");
        assert_eq!(status.state.value, Some(ObservedChangeRequestState::Open));
        assert_eq!(port.discoveries.load(Ordering::SeqCst), 1);
    }

    // #2972: frozen provider-instance labels must not borrow another instance's digest on the
    // same host.
    #[hegel::test]
    fn image_placement_cost_respects_frozen_instance(tc: hegel::TestCase) {
        // Covers present and missing selected instances.
        let other_instance = tc.draw(hegel::generators::booleans());
        tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime").block_on(async {
            let engine = flotilla_provisioning_testkit::EngineReads::open("host");
            let hosts = engine.keyed::<ResourceHost>();
            let host = hosts
                .create("flotilla", &InputMeta::builder().name("host".into()).build(), flotilla_resources::HostSpec::default())
                .await
                .expect("host");
            let digest = format!("sha256:{}", "1".repeat(64));
            let inventory = serde_json::json!({"cache-a": [digest]});
            let mut status = flotilla_resources::HostStatus::default();
            status.capabilities.insert(flotilla_resources::IMAGE_DIGESTS_CAPABILITY.into(), inventory);
            hosts.set_status("flotilla", "host", &host.metadata.resource_version, &status).await.expect("inventory");
            let host = hosts.get("flotilla", "host").await.expect("host");
            let instance = if other_instance { "cache-b" } else { "cache-a" };
            let realisation = flotilla_resources::FulfilmentRealisation::DockerPerVessel {
                image: Some(flotilla_resources::PlacementImageSource::Literal(digest)),
            };
            let cost = image_placement_cost(
                &*engine.keyed::<flotilla_resources::FleetDesignation>(),
                "flotilla",
                Some(&host),
                Some(instance),
                &realisation,
                None,
                Arc::new(flotilla_resources::lifecycle_reads::NoLifecycleReads),
            )
            .await
            .expect("cost");
            assert_eq!(
                cost,
                if !other_instance {
                    flotilla_resources::ImageAcquisitionCost::Held
                } else {
                    flotilla_resources::ImageAcquisitionCost::Build
                }
            );
        });
    }

    // A drydock kind's image cost is what is known of its own provider instance's images,
    // and not known where that instance published none, whatever another instance holds.
    #[tokio::test]
    async fn a_drydock_kinds_image_cost_is_what_is_known_of_its_instance() {
        use flotilla_resources::ImageAcquisitionCost;
        let engine = flotilla_provisioning_testkit::EngineReads::open("host");
        let hosts = engine.keyed::<ResourceHost>();
        let created = hosts
            .create("flotilla", &InputMeta::builder().name("host".into()).build(), flotilla_resources::HostSpec::default())
            .await
            .expect("host");
        let [held, other] = ["1", "2"].map(|digit| format!("sha256:{}", digit.repeat(64)));
        let mut status = flotilla_resources::HostStatus::default();
        let inventory = serde_json::json!({"docker": [other], "feta-docker": [held]});
        status.capabilities.insert(flotilla_resources::IMAGE_DIGESTS_CAPABILITY.into(), inventory);
        hosts.set_status("flotilla", "host", &created.metadata.resource_version, &status).await.expect("inventory");
        let host = hosts.get("flotilla", "host").await.expect("host");
        for (instance, image, expected) in [
            ("feta-docker", &held, ImageAcquisitionCost::Held),
            ("feta-docker", &other, ImageAcquisitionCost::Build),
            ("cloud", &held, ImageAcquisitionCost::NotKnown),
        ] {
            let mut kind = drydock_kind(lab(), instance);
            let FulfilmentRealisation::Drydock { image: source, .. } = &mut kind.realisation else { unreachable!("a drydock kind") };
            *source = Some(flotilla_resources::PlacementImageSource::Literal(image.clone()));
            let cost = image_placement_cost(
                &*engine.keyed::<flotilla_resources::FleetDesignation>(),
                "flotilla",
                Some(&host),
                Some(instance),
                &kind.realisation,
                None,
                Arc::new(flotilla_resources::lifecycle_reads::NoLifecycleReads),
            )
            .await;
            assert_eq!(cost.expect("cost"), expected, "{instance} {image}");
        }
    }

    // ADR 0062: a composed placement costs Held when the host inventory holds
    // the identity's built digest, RegistryPull when the build was pushed,
    // and Build while the build is absent, unfinished or lost.
    #[tokio::test(start_paused = true)]
    async fn composed_image_cost_follows_the_identity_build() {
        use flotilla_provisioning_testkit::{image_build::ImageBuildFixture, Ending};
        use flotilla_resources::{ImageAcquisitionCost, ImageDelivery, ImageLayerSource, ImageLayerSpec, ImageLayerTier};
        let engine = flotilla_provisioning_testkit::EngineReads::open("host");
        let hosts = engine.keyed::<ResourceHost>();
        let designations = engine.keyed::<flotilla_resources::FleetDesignation>();
        let host = hosts
            .create("flotilla", &InputMeta::builder().name("host".into()).build(), flotilla_resources::HostSpec::default())
            .await
            .expect("host");
        let local_id = format!("sha256:{}", "1".repeat(64));
        let mut status = flotilla_resources::HostStatus {
            description: Some(
                flotilla_protocol::HostSummary::builder()
                    .environment_id(flotilla_protocol::EnvironmentId::new("host"))
                    .node(flotilla_protocol::NodeInfo::new(flotilla_protocol::NodeId::new("host"), "host".to_string()))
                    .system(flotilla_protocol::SystemInfo { arch: Some("x86_64".into()), ..Default::default() })
                    .build(),
            ),
            ..Default::default()
        };
        status.capabilities.insert(flotilla_resources::IMAGE_DIGESTS_CAPABILITY.into(), serde_json::json!({"cache": [local_id]}));
        hosts.set_status("flotilla", "host", &host.metadata.resource_version, &status).await.expect("inventory");
        let host = hosts.get("flotilla", "host").await.expect("host");
        let layers = vec![ImageLayerSpec::builder()
            .name("base".into())
            .version("1".into())
            .tier(ImageLayerTier::Base)
            .source(ImageLayerSource::Stdlib)
            .from(format!("ubuntu@sha256:{}", "a".repeat(64)))
            .fragment("FROM ${BASE}\n".into())
            .probe("true".into())
            .build()];
        let identity = flotilla_resources::image_identity(&layers);
        let realisation = flotilla_resources::FulfilmentRealisation::DockerPerVessel { image: None };
        let fixture = ImageBuildFixture::at("home");
        fixture.host("host", "amd64");
        let cost = |host: ResourceObject<ResourceHost>| {
            let (designations, realisation, reads, identity) = (&designations, &realisation, fixture.reads.clone(), identity.clone());
            async move {
                image_placement_cost(
                    &**designations,
                    "flotilla",
                    Some(&host),
                    Some("cache"),
                    realisation,
                    Some(BTreeSet::from([identity.as_str()])),
                    reads,
                )
                .await
            }
        };
        assert_eq!(cost(host.clone()).await.expect("cost"), ImageAcquisitionCost::Build, "no build yet");
        let spec = flotilla_resources::ImageBuildSpec::builder()
            .identity(identity.clone())
            .architecture("amd64".into())
            .layers(layers)
            .host_ref("host".into())
            .delivery(ImageDelivery::Local)
            .reservation(flotilla_resources::ImageBuildReservation { cpu: 1, disk_bytes: 1 })
            .build();
        let name = fixture.put(&spec);
        assert_eq!(cost(host.clone()).await.expect("cost"), ImageAcquisitionCost::Build, "unfinished build");
        let manifest = format!("sha256:{}", "2".repeat(64));
        fixture.finish(&name, Ending::Ready(&format!("registry.test/crew@{manifest}")));
        assert_eq!(cost(host.clone()).await.expect("cost"), ImageAcquisitionCost::RegistryPull);
        status.capabilities.insert(flotilla_resources::IMAGE_DIGESTS_CAPABILITY.into(), serde_json::json!({"cache": [local_id, manifest]}));
        hosts.set_status("flotilla", "host", &host.metadata.resource_version, &status).await.expect("pulled inventory");
        let host = hosts.get("flotilla", "host").await.expect("host");
        assert_eq!(cost(host.clone()).await.expect("cost"), ImageAcquisitionCost::Held);
        fixture.finish(&name, Ending::Lost(&manifest));
        assert_eq!(cost(host.clone()).await.expect("lost"), ImageAcquisitionCost::Build);
    }

    #[test]
    fn placement_tiebreak_orders_live_minimal_candidates_by_availability_then_cost() {
        let now = flotilla_store_testkit::fixed_now();
        let needs = BTreeSet::new();
        let placement_tiebreak = PlacementTieBreak { needs: &needs, now };
        let candidate = |name: &str, cost_class, ready, sleeping_until, slots| {
            let metadata = flotilla_resources::ObjectMeta {
                name: name.to_string(),
                namespace: "flotilla".to_string(),
                resource_version: "1".to_string(),
                labels: BTreeMap::new(),
                annotations: BTreeMap::new(),
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: now,
                merge: None,
            };
            let kind = ResourceObject::<FulfilmentKind> {
                metadata,
                spec: FulfilmentKindSpec::builder()
                    .host_ref("host".to_string())
                    .pool("test".to_string())
                    .cost_class(cost_class)
                    .realisation(FulfilmentRealisation::HostDirect)
                    .build(),
                status: None,
            };
            KindCandidate {
                image_cost: flotilla_resources::ImageAcquisitionCost::Held,
                room: None,
                host_ref: "host".into(),
                kind: kind.clone(),
                placement: PlacementResolution::selected(kind),
                free_slots: slots,
                crew_pool_missing: false,
                vessel_cap: None,
                single_tenant: false,
                host_ready: ready,
                sleeping_until,
            }
        };
        // #2729: exact-held beats pull, and pull beats build/transfer even
        // when another economic class would prefer the more expensive image.
        for (left_cost, right_cost) in [
            (flotilla_resources::ImageAcquisitionCost::Held, flotilla_resources::ImageAcquisitionCost::RegistryPull),
            (flotilla_resources::ImageAcquisitionCost::RegistryPull, flotilla_resources::ImageAcquisitionCost::Build),
        ] {
            let mut left = candidate("left", FulfilmentCostClass::Metered, true, None, Some(1));
            let mut right = candidate("right", FulfilmentCostClass::OwnedIdle, true, None, Some(1));
            left.image_cost = left_cost;
            right.image_cost = right_cost;
            assert!(placement_tiebreak.compare(&left, &right).is_lt());
            left.host_ready = false;
            assert!(placement_tiebreak.compare(&left, &right).is_gt(), "host liveness comes before image cost");
        }
        // An image not known to be held is no advantage over one a host must build, so the
        // cost class decides, and a known pull goes first.
        for (known, drydock_class, host_class, host_first) in [
            (
                flotilla_resources::ImageAcquisitionCost::Build,
                FulfilmentCostClass::SubscriptionIncluded,
                FulfilmentCostClass::OwnedIdle,
                true,
            ),
            (flotilla_resources::ImageAcquisitionCost::Build, FulfilmentCostClass::OwnedIdle, FulfilmentCostClass::Metered, false),
            (flotilla_resources::ImageAcquisitionCost::RegistryPull, FulfilmentCostClass::OwnedIdle, FulfilmentCostClass::Metered, true),
        ] {
            let mut drydock = candidate("a-drydock", drydock_class, true, None, Some(1));
            let mut host = candidate("host", host_class, true, None, Some(1));
            drydock.image_cost = flotilla_resources::ImageAcquisitionCost::NotKnown;
            host.image_cost = known;
            assert_eq!(placement_tiebreak.compare(&host, &drydock).is_lt(), host_first, "{known:?}");
        }
        let cases = [
            (
                "owned available beats metered",
                (true, None, Some(1), FulfilmentCostClass::OwnedIdle),
                (true, None, Some(1), FulfilmentCostClass::Metered),
                true,
            ),
            (
                "available metered beats full owned",
                (true, None, Some(0), FulfilmentCostClass::OwnedIdle),
                (true, None, Some(1), FulfilmentCostClass::Metered),
                false,
            ),
            (
                "awake beats sleeping",
                (true, Some(now + ChronoDuration::hours(1)), Some(1), FulfilmentCostClass::OwnedIdle),
                (true, None, Some(1), FulfilmentCostClass::Metered),
                false,
            ),
            (
                "ready beats unready",
                (false, None, Some(1), FulfilmentCostClass::OwnedIdle),
                (true, None, Some(1), FulfilmentCostClass::SubscriptionIncluded),
                false,
            ),
            (
                "subscription beats metered",
                (true, None, None, FulfilmentCostClass::SubscriptionIncluded),
                (true, None, None, FulfilmentCostClass::Metered),
                true,
            ),
        ];
        for (label, left, right, left_wins) in cases {
            let left = candidate("left", left.3, left.0, left.1, left.2);
            let right = candidate("right", right.3, right.0, right.1, right.2);
            assert_eq!(placement_tiebreak.compare(&left, &right).is_lt(), left_wins, "{label}");
        }
        let mut fuller = candidate("a-fuller", FulfilmentCostClass::OwnedIdle, true, None, Some(1));
        let mut emptier = candidate("b-emptier", FulfilmentCostClass::OwnedIdle, true, None, Some(3));
        assert!(placement_tiebreak.compare(&fuller, &emptier).is_lt(), "uncapped kinds are not spread by free slots");
        fuller.vessel_cap = Some(4);
        emptier.vessel_cap = Some(4);
        assert!(placement_tiebreak.compare(&fuller, &emptier).is_gt(), "capped hosts spread to the most free slots");

        let mut idle_box = candidate("b-idle-box", FulfilmentCostClass::OwnedIdle, true, None, Some(1));
        let mut big_host = candidate("a-big-host", FulfilmentCostClass::OwnedIdle, true, None, Some(14));
        idle_box.vessel_cap = Some(1);
        big_host.vessel_cap = Some(20);
        assert!(
            placement_tiebreak.compare(&idle_box, &big_host).is_lt(),
            "an idle single-tenant host beats a larger host with a smaller free fraction"
        );
        big_host.vessel_cap = Some(14);
        assert!(placement_tiebreak.compare(&big_host, &idle_box).is_lt(), "equal fractions fall back to name");
        let mut over_reported = candidate("c-over", FulfilmentCostClass::OwnedIdle, true, None, Some(9));
        over_reported.vessel_cap = Some(2);
        big_host.vessel_cap = Some(20);
        assert!(placement_tiebreak.compare(&over_reported, &big_host).is_lt(), "free slots above the cap count as fully free");
        let mut zero_cap = candidate("a-zero", FulfilmentCostClass::OwnedIdle, true, None, Some(0));
        zero_cap.vessel_cap = Some(0);
        assert!(placement_tiebreak.compare(&zero_cap, &big_host).is_gt(), "a zero cap ranks last");
        let uncapped = candidate("c-uncapped", FulfilmentCostClass::OwnedIdle, true, None, Some(2));
        big_host.vessel_cap = Some(20);
        assert!(placement_tiebreak.compare(&uncapped, &big_host).is_lt(), "uncapped ranks fully free, ahead of a partly used capped host");
        let mut without_pool = candidate("a-no-pool", FulfilmentCostClass::OwnedIdle, true, None, Some(3));
        without_pool.vessel_cap = Some(4);
        without_pool.crew_pool_missing = true;
        assert!(!placement_tiebreak.available(&without_pool), "its crews cannot start, whatever its host has free");
        assert!(placement_tiebreak.compare(&fuller, &without_pool).is_lt(), "a missing terminal pool ranks last");
    }

    // Issue #3645: tracker labels are untrusted hints; malformed needs must
    // leave placement unchanged, while the same explicit --need is refused.
    #[tokio::test(start_paused = true)]
    async fn invalid_issue_need_does_not_refuse_admission() {
        let fixture = handler_contract_fixture().await;
        let project = ProjectSpec::builder().display_name("Example".into()).build();
        let mut intent = flotilla_protocol::ConvoyStartIntent::builder().project_ref("example".into()).build();
        let workflow = WorkflowTemplateSpec::builder()
            .vessels(vec![VesselRequirement::builder()
                .name("work".into())
                .crew(vec![CrewSpec::builder()
                    .role("coder".into())
                    .source(CrewSource::Tool { command: "true".into() })
                    .needs(BTreeSet::from([CapabilityNeed::Gpu]))
                    .build()])
                .build()])
            .build();
        let mut issue = ConvoyIssue {
            reference: flotilla_protocol::IssueRef {
                source: flotilla_protocol::IssueSource { service: "https://github.com".into(), scope: "flotilla-org/flotilla".into() },
                id: "3397".into(),
            },
            repository_ref: None,
            snapshot: flotilla_resources::IssueSnapshot {
                title: "Example".into(),
                body: None,
                state: flotilla_protocol::IssueState::Open,
                labels: vec!["needs:multi-host".into()],
                as_of: flotilla_resources::clock::now(),
            },
        };
        let mut composed = workflow.clone();
        let needs = fixture
            .owner
            .compose_convoy_needs("flotilla", &project, &[issue.clone()], &intent, &mut composed)
            .await
            .expect("tracker label cannot refuse admission");
        assert_eq!(needs, BTreeSet::from([CapabilityNeed::Gpu]));
        assert_eq!(composed, workflow);
        issue.snapshot.labels = vec!["needs:platform:windows".into()];
        let needs = fixture.owner.compose_convoy_needs("flotilla", &project, &[issue], &intent, &mut composed).await.expect("valid label");
        assert_eq!(needs, BTreeSet::from([CapabilityNeed::Gpu, CapabilityNeed::Platform("windows".into())]));
        intent.needs.push("multi-host".into());
        assert!(fixture
            .owner
            .compose_convoy_needs("flotilla", &project, &[], &intent, &mut composed)
            .await
            .unwrap_err()
            .contains("invalid namespaced capability `multi-host`"));
    }

    // Placement matches every vessel's crew needs and policy independently.
    // Reversing vessel order cannot lend one vessel's provider to another.
    #[tokio::test(start_paused = true)]
    async fn distinct_vessel_needs_freeze_distinct_provider_instances() {
        use flotilla_protocol::provider::{
            CheckoutStrategy, EgressEnforcement, EnvironmentClass, MaterialMode, ProviderAdvertisement, ProviderCapabilities, ProviderKind,
            ProviderReadiness,
        };
        use flotilla_resources::{HostSpec, HostStatus};
        for reverse in [false, true] {
            let fixture = handler_contract_fixture().await;
            for platform in ["linux", "macos"] {
                let providers = vec![ProviderAdvertisement {
                    instance: format!("{platform}-instance"),
                    kind: Some(ProviderKind::new(EnvironmentClass::HostDirect, "fixture")),
                    readiness: ProviderReadiness::Ready,
                    drydock: None,
                    capture: None,
                    capabilities: ProviderCapabilities {
                        material_modes: vec![MaterialMode::Shared],
                        checkout_strategies: vec![CheckoutStrategy::HostWorktree],
                        egress_enforcement: EgressEnforcement::Enforced,
                        ..Default::default()
                    },
                }];
                // Each host is written at its own home, as its daemon publishes it.
                fixture
                    .engine
                    .put_host_at_its_home(
                        platform,
                        &HostSpec { display_name: platform.into(), ..Default::default() },
                        Some(&HostStatus {
                            capabilities: [(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(), serde_json::json!(providers))]
                                .into_iter()
                                .collect(),
                            heartbeat_at: Some(flotilla_resources::clock::now()),
                            ready: true,
                            ..Default::default()
                        }),
                    )
                    .await;
                fixture
                    .engine
                    .reads()
                    .listed::<FulfilmentKind>()
                    .create(
                        "flotilla",
                        &InputMeta::builder().name(platform.into()).build(),
                        FulfilmentKindSpec::builder()
                            .host_ref(platform.into())
                            .pool("fake-terminals".into())
                            .grants(BTreeSet::from([flotilla_resources::FulfilmentGrant::platform(platform.to_string())]))
                            .realisation(FulfilmentRealisation::HostDirect)
                            .build(),
                    )
                    .await
                    .unwrap();
            }
            let mut workflow = WorkflowTemplateSpec::builder()
                .vessels(
                    ["linux", "macos"]
                        .into_iter()
                        .map(|platform| {
                            VesselRequirement::builder()
                                .name(platform.into())
                                .crew(vec![CrewSpec::builder()
                                    .role(platform.into())
                                    .source(CrewSource::Tool { command: "true".into() })
                                    .needs(BTreeSet::from([CapabilityNeed::Platform(platform.into())]))
                                    .build()])
                                .build()
                        })
                        .collect(),
                )
                .build();
            if reverse {
                workflow.vessels.reverse();
            }
            let intent = flotilla_protocol::ConvoyStartIntent::builder().project_ref("project".into()).build();
            let context = PlacementContext {
                namespace: "flotilla",
                project_ref: "project",
                repositories: &[],
                adopted: &BTreeMap::new(),
                intent: &intent,
                github: GithubAccess::AsGranted,
                purpose: PlacementPurpose::Admission,
            };
            let reads = fixture.owner.reads(crate::test_support::home_kinds(&fixture.engine));
            let (_, _, placements, _) = reads.decide_vessel_placements(&context, &mut workflow).await.unwrap();
            for platform in ["linux", "macos"] {
                assert_eq!(placements[platform].1.provider_instance.as_deref(), Some(format!("{platform}-instance").as_str()));
                assert_eq!(placements[platform].1.target_host.reference.as_str(), platform);
            }
        }
    }

    // ADR 0062: a workflow template leg's `needs` survive role expansion and
    // allocation onto the allocated vessel, and roles from legs with different
    // needs never share a vessel.
    #[test]
    fn leg_needs_survive_allocation() {
        let crew = |role: &str| CrewSpec::builder().role(role.to_string()).source(CrewSource::Tool { command: "true".into() }).build();
        let display: BTreeSet<CapabilityNeed> = BTreeSet::from(["display:x11".parse().expect("need")]);
        let mut workflow = WorkflowTemplateSpec::builder()
            .vessels(vec![
                VesselRequirement::builder().name("demo".to_string()).crew(vec![crew("coder")]).needs(display.clone()).build(),
                VesselRequirement::builder().name("review".to_string()).crew(vec![crew("reviewer")]).build(),
            ])
            .build();
        let project = ProjectSpec::builder().display_name("flotilla".into()).build();
        let roles = expand_allocation_roles(&mut workflow, &project).expect("expand");
        assert_eq!(workflow.vessels[0].needs, display, "expanded vessels keep their leg needs");
        allocate_roles(&mut workflow, &roles).expect("allocate");
        assert_eq!(workflow.vessels.len(), 2, "different leg needs keep roles apart");
        let demo = workflow.vessels.iter().find(|vessel| vessel.crew[0].role == "coder").expect("coder vessel");
        assert_eq!(demo.needs, display);
        let review = workflow.vessels.iter().find(|vessel| vessel.crew[0].role == "reviewer").expect("reviewer vessel");
        assert!(review.needs.is_empty());
    }

    #[test]
    fn allocation_groups_by_needs_and_credential_environment() {
        let cases = [
            (vec![("coder", vec!["platform:linux"], "write"), ("reviewer", vec!["platform:linux"], "write")], 1),
            (vec![("coder", vec!["platform:linux"], "write"), ("verifier", vec!["gui_session"], "write")], 2),
            (vec![("coder", vec![], "write"), ("reviewer", vec!["host_account_reach"], "write")], 2),
            (vec![("coder", vec![], "write"), ("reviewer", vec![], "read")], 2),
        ];
        for (case, expected_count) in cases {
            let roles = case
                .into_iter()
                .map(|(name, needs, grants)| AllocationRole {
                    crew: CrewSpec::builder()
                        .role(name.to_string())
                        .needs(needs.into_iter().map(|need| need.parse().expect("valid need")).collect())
                        .source(CrewSource::Tool { command: "true".to_string() })
                        .build(),
                    hint: name.to_string(),
                    repository_refs: None,
                    depends_on: Vec::new(),
                    credential_signature: grants.to_string(),
                    leg_needs: BTreeSet::new(),
                })
                .collect::<Vec<_>>();
            let mut workflow = WorkflowTemplateSpec::builder()
                .handoffs(vec![RoleHandoff { from: "coder".to_string(), to: roles[1].crew.role.clone() }])
                .build();
            allocate_roles(&mut workflow, &roles).expect("allocation");
            assert_eq!(workflow.vessels.len(), expected_count);
            assert_eq!(workflow.allocation.len(), expected_count);
            if expected_count == 1 {
                assert!(workflow.allocation[0].crossed_handoffs.is_empty());
            } else {
                assert!(workflow.allocation.iter().any(|decision| !decision.crossed_handoffs.is_empty()));
            }
        }
    }

    #[test]
    fn platform_matrix_expands_into_named_vessels() {
        let project = ProjectSpec::builder()
            .display_name("example".to_string())
            .default_workflow_ref("verify".to_string())
            .platform_matrix(vec!["macos".to_string(), "windows".to_string()])
            .build();
        let verifier = CrewSpec::builder()
            .role("verify".to_string())
            .needs(BTreeSet::from(["platform:$matrix".parse().expect("matrix need")]))
            .source(CrewSource::Tool { command: "true".to_string() })
            .build();
        let mut workflow = WorkflowTemplateSpec::builder().roles(vec![verifier]).build();
        workflow.repository_refs = Some(vec![RepositoryKey("scoped-repository".to_string())]);
        let roles = expand_allocation_roles(&mut workflow, &project).expect("expand matrix");
        assert_eq!(roles.iter().map(|role| role.hint.as_str()).collect::<Vec<_>>(), ["verify[macos]", "verify[windows]"]);
        assert_eq!(roles[0].crew.needs.iter().map(ToString::to_string).collect::<Vec<_>>(), ["platform:macos"]);
        assert_eq!(roles[0].repository_refs, workflow.repository_refs);
    }

    #[test]
    fn dual_authored_template_refuses_a_role_only_in_the_vessel_hint() {
        let project = ProjectSpec::builder().display_name("example".to_string()).default_workflow_ref("work".to_string()).build();
        let crew = |role: &str| CrewSpec::builder().role(role.to_string()).source(CrewSource::Tool { command: "true".to_string() }).build();
        let mut workflow = WorkflowTemplateSpec::builder()
            .roles(vec![crew("coder")])
            .vessels(vec![VesselRequirement::builder().name("work".to_string()).crew(vec![crew("reviewer")]).build()])
            .build();
        let error = expand_allocation_roles(&mut workflow, &project).expect_err("missing role must refuse");
        assert!(error.contains("reviewer"), "{error}");
    }

    #[test]
    fn matrix_turn_delivery_requires_a_concrete_vessel() {
        let roles = ["macos", "windows"]
            .into_iter()
            .map(|platform| AllocationRole {
                crew: CrewSpec::builder()
                    .role("verify".to_string())
                    .needs(BTreeSet::from([CapabilityNeed::Platform(platform.to_string())]))
                    .source(CrewSource::Tool { command: "true".to_string() })
                    .build(),
                hint: format!("verify[{platform}]"),
                repository_refs: None,
                depends_on: Vec::new(),
                credential_signature: String::new(),
                leg_needs: BTreeSet::new(),
            })
            .collect::<Vec<_>>();
        let rule = flotilla_resources::TurnDeliveryRule::builder()
            .on(flotilla_resources::parse_leaf_template("$cr.mergeable == conflicting").expect("leaf"))
            .to(flotilla_resources::TurnDeliveryTarget::builder().vessel("verify".to_string()).role("verify".to_string()).build())
            .brief("Verify the result".to_string())
            .hold(HoldAct::State)
            .build();
        let mut workflow = WorkflowTemplateSpec::builder().turn_delivery(indexmap::IndexMap::from([("verify".to_string(), rule)])).build();
        let error = allocate_roles(&mut workflow, &roles).expect_err("ambiguous delivery must refuse");
        assert!(error.contains("multiple vessels"), "{error}");
        workflow.turn_delivery["verify"].to.vessel = "verify[macos]".to_string();
        allocate_roles(&mut workflow, &roles).expect("explicit concrete target");
        assert_eq!(workflow.turn_delivery["verify"].to.vessel, "verify[macos]");
    }
}

#[cfg(test)]
mod naming_tests {
    use super::*;
    use flotilla_ai_utility::factories::claude::{ClaudeApiAiUtilityFactory, ClaudeCliAiUtilityFactory};
    use flotilla_discovery_api::EnvironmentAssertion;
    use flotilla_provider_runtime::{ChannelLabel, CommandOutput};
    use flotilla_replay_testkit::testing::capture_logs;

    // Double at the Claude subprocess boundary; all probes and parsing are real.
    struct NamingRunner(Result<String, String>);
    #[async_trait::async_trait]
    impl CommandRunner for NamingRunner {
        async fn run(&self, _: &str, _: &[&str], _: &std::path::Path, _: &ChannelLabel) -> Result<String, String> {
            self.0.clone()
        }
        async fn run_output(&self, _: &str, _: &[&str], _: &std::path::Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
            self.0.clone().map(|stdout| CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
        }
        async fn exists(&self, _: &str, _: &[&str]) -> bool {
            false
        }
    }

    async fn naming(environment: EnvironmentBag, response: Result<String, String>, explicit: bool) -> (ConvoyNames, Option<ConvoyNaming>) {
        let config = ConfigStore::new(DaemonHostPath::new("/unused"), DaemonHostPath::new("/unused-state"));
        let factories: Vec<Box<AiUtilityFactory>> = vec![Box::new(ClaudeApiAiUtilityFactory), Box::new(ClaudeCliAiUtilityFactory)];
        let generated = match probe_admission_ai_utility(
            &factories,
            Some(&environment),
            &config,
            &ExecutionEnvironmentPath::new("/unused"),
            Some(Arc::new(NamingRunner(response))),
        )
        .await
        {
            Ok(ProbedNamingUtility { name: utility, utility: provider }) => provider
                .generate_convoy_names("issue")
                .await
                .map(|names| (utility.clone(), names))
                .map_err(|error| naming_failure_summary(&utility, &error)),
            Err(reason) => Err(reason),
        };
        resolve_admission_names(Some(generated), "repair-widget-3062", explicit, "not attempted")
    }

    // Provenance does not alter fallback names or coupled AI names for any explicit/source combination.
    #[hegel::test]
    fn provenance_preserves_generated_names(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Covers zero/upper-bound IDs and both explicit and generated provenance.
        let id = tc.draw(gs::integers::<usize>().min_value(0).max_value(9999));
        let explicit = tc.draw(gs::booleans());
        let success = tc.draw(gs::booleans());
        let fallback = convoy_fallback_slug("Repair widget", &id.to_string());
        let generated_names = ConvoyNames { name: format!("repair-{id}"), branch: format!("fix/repair-{id}") };
        let generated = if success { Ok(("utility".to_string(), generated_names.clone())) } else { Err("failure".to_string()) };
        let (names, source) = resolve_admission_names(Some(generated), &fallback, explicit, "not attempted");
        assert_eq!(names, if success { generated_names } else { ConvoyNames { name: fallback.clone(), branch: fallback } });
        let expected = if explicit {
            ConvoyNaming::Explicit
        } else if success {
            ConvoyNaming::AiUtility { utility: "utility".into() }
        } else {
            ConvoyNaming::DeterministicFallback { reason: "failure".into() }
        };
        assert_eq!(source, Some(expected));
    }

    // Explicit refers to the convoy name, even when its missing branch uses the fallback.
    #[tokio::test(start_paused = true)]
    async fn explicit_name_with_failed_branch_generation_remains_explicit() {
        let environment = EnvironmentBag::new().with(EnvironmentAssertion::binary("claude", "/bin/claude"));
        let ((names, source), logs) =
            capture_logs(tracing::Level::WARN, naming(environment, Err("OAuth session expired token=never-store-this".into()), true)).await;
        assert_eq!(source, Some(ConvoyNaming::Explicit));
        assert_eq!(names.branch, "repair-widget-3062");
        assert!(logs.contains("OAuth session expired") && !logs.contains("never-store-this"), "{logs}");
    }

    // Stderr/API bodies may contain secrets: only bounded fixed summaries reach durable evidence.
    #[test]
    fn diagnostics_do_not_copy_raw_utility_output() {
        let secret = "sk-ant-private-token";
        for error in [
            format!("OAuth session expired token={secret}"),
            format!("invalid convoy names response: {secret}"),
            format!("arbitrary sensitive body {secret} {}", "x".repeat(10000)),
            format!("401 api_key={secret}"),
        ] {
            let summary = naming_failure_summary(&"u".repeat(10000), &error);
            assert!(!summary.contains(secret), "{summary}");
            assert!(summary.len() <= 200, "{summary}");
        }
        let (_, naming) = resolve_admission_names(None, "fallback", false, "caller supplied reason");
        assert_eq!(naming, Some(ConvoyNaming::DeterministicFallback { reason: "caller supplied reason".into() }));
    }

    // Identifiers containing status digits or diagnostic fragments are not failure categories.
    #[test]
    fn diagnostic_categories_match_words_and_http_context() {
        for error in ["request_id=req401", "request_id=401", "connecticut", "unknown_not_found", "request-id=req-429"] {
            assert_eq!(
                naming_failure_summary("Claude API", error),
                "Claude API: utility command or API request failed (unrecognized diagnostic)"
            );
        }
        for (error, expected) in [
            ("Anthropic API error (HTTP 401): private body", "authentication failed"),
            ("HTTP 429", "utility rate limited"),
            ("connection refused", "utility unavailable"),
            ("binary not found", "utility command unavailable"),
            ("invalid convoy names response: request_id=401", "invalid convoy names response"),
        ] {
            assert_eq!(naming_failure_summary("Claude API", error), format!("Claude API: {expected}"));
        }
    }

    // Missing admission collaborators report the specific availability reason and use fallback naming.
    #[tokio::test(start_paused = true)]
    async fn unavailable_environment_and_runner_keep_their_reasons() {
        let environment = EnvironmentBag::new();
        let config = ConfigStore::new(DaemonHostPath::new("/unused"), DaemonHostPath::new("/unused-state"));
        for (bag, runner, expected) in [
            (
                None,
                Some(Arc::new(NamingRunner(Ok(String::new()))) as Arc<dyn CommandRunner>),
                "AI utilities: admitting environment unavailable",
            ),
            (Some(&environment), None, "AI utilities: admitting runner unavailable"),
            (None, None, "AI utilities: admitting environment unavailable"),
        ] {
            let result = probe_admission_ai_utility(&[], bag, &config, &ExecutionEnvironmentPath::new("/unused"), runner).await;
            let reason = result.err().expect("missing collaborator refuses probing");
            assert_eq!(reason, expected);
            let ((names, source), logs) = capture_logs(tracing::Level::WARN, async {
                resolve_admission_names(Some(Err(reason)), "fallback", false, "not attempted")
            })
            .await;
            assert_eq!(names, ConvoyNames { name: "fallback".into(), branch: "fallback".into() });
            assert_eq!(source, Some(ConvoyNaming::DeterministicFallback { reason: expected.into() }));
            assert!(logs.contains(expected) && logs.contains("WARN"), "{logs}");
        }
    }

    // Contract: missing API key and binary retain every factory's unmet requirements.
    #[tokio::test(start_paused = true)]
    async fn missing_requirements_keep_all_probe_outcomes() {
        let ((names, source), logs) = capture_logs(tracing::Level::WARN, naming(EnvironmentBag::new(), Ok(String::new()), false)).await;
        assert!(logs.contains("WARN") && logs.contains("deterministic fallback used"), "{logs}");
        assert_eq!(names.name, "repair-widget-3062");
        assert_eq!(names.branch, names.name);
        let Some(ConvoyNaming::DeterministicFallback { reason }) = source else { panic!("fallback provenance") };
        for expected in ["Claude API", "ANTHROPIC_API_KEY", "Claude CLI", "claude", "missing binary", "missing environment variable"] {
            assert!(reason.contains(expected), "{reason}");
        }
    }

    // Contract: CLI failures and invalid responses keep the utility and diagnostic; success and explicit names keep their source.
    #[tokio::test(start_paused = true)]
    async fn cli_generation_records_failures_and_sources() {
        let environment = EnvironmentBag::new().with(EnvironmentAssertion::binary("claude", "/bin/claude"));
        for (response, expected) in [
            (Err("Failed to authenticate: OAuth session expired and could not be refreshed".to_string()), "OAuth session expired"),
            (Ok("not json".to_string()), "invalid convoy names response"),
            (Ok(r#"{"name":"","branch":"fix/widget"}"#.to_string()), "empty convoy or branch name"),
        ] {
            let ((names, source), logs) = capture_logs(tracing::Level::WARN, naming(environment.clone(), response, false)).await;
            assert!(
                logs.contains("WARN")
                    && logs.contains("Claude CLI")
                    && logs.contains(expected)
                    && logs.contains("deterministic fallback used"),
                "{logs}"
            );
            assert_eq!(names.name, "repair-widget-3062");
            assert_eq!(names.branch, names.name);
            let Some(ConvoyNaming::DeterministicFallback { reason }) = source else { panic!("fallback provenance") };
            assert!(reason.contains("Claude CLI"), "{reason}");
            assert!(reason.contains(expected), "{reason}");
        }
        let response = Ok(r#"{"name":"repair-widget","branch":"fix/widget"}"#.to_string());
        let (names, source) = naming(environment.clone(), response.clone(), false).await;
        assert_eq!(names.name, "repair-widget");
        assert_eq!(source, Some(ConvoyNaming::AiUtility { utility: "Claude CLI".to_string() }));
        assert_eq!(naming(environment, response, true).await.1, Some(ConvoyNaming::Explicit));
    }
}

impl ConvoyAdmission {
    /// What starting `standing`'s crew now would use. Each of its repositories is taken onto its
    /// forge identity first, and the configuration returned names them by it.
    pub async fn prepare_standing_convoy(
        &self,
        repository_port: &dyn crate::project_ops::ProjectOperations,
        namespace: &str,
        standing: &StandingAdmission,
    ) -> Result<(StandingAdmission, PreparedConvoyAdmission), String> {
        let mut repositories = Vec::with_capacity(standing.configuration.repositories.len());
        for key in &standing.configuration.repositories {
            repositories.push(match self.kinds.repositories.get_read(namespace, &key.to_string()).await {
                Ok(repository) => repository_port
                    .resolve_forge_identity_in(namespace, repository.object.spec)
                    .await
                    .map_err(|error| format!("repository {key}: {error}"))?
                    .key(),
                Err(ResourceError::NotFound { .. }) => key.clone(),
                Err(error) => return Err(error.to_string()),
            });
        }
        let mut standing = standing.clone();
        standing.configuration.repositories = flotilla_resources::distinct_repositories(repositories);
        let configuration = &standing.configuration;
        let intent = flotilla_protocol::ConvoyStartIntent::builder()
            .namespace(namespace.to_string())
            .project_ref(standing.project_ref.clone())
            .name(standing.role.clone())
            .branch(flotilla_resources::standing_branch(&standing.project_ref, &standing.role))
            .standing_role(standing.role.clone())
            .maybe_workflow_ref((!configuration.workflow_ref.is_empty()).then(|| configuration.workflow_ref.clone()))
            .maybe_placement_policy(configuration.placement_policy.clone())
            .maybe_escalation_reason(configuration.escalation_reason.clone())
            .agent_overrides(configuration.agent_overrides.clone())
            .auto_attach(flotilla_protocol::ConvoyAutoAttach::Never)
            .build();
        let mut admission = self.prepare_convoy_admission_with_preferences(namespace, &intent, Some(&configuration.repositories)).await?;
        match admission.workflow.exit {
            Some(flotilla_resources::ExitDeclaration::Table(_)) => {
                return Err(format!(
                    "workflow template {} declares an exit table; standing convoys require no exit declaration",
                    configuration.workflow_ref
                ));
            }
            // A claim exit lands a convoy once its promises are kept; its role keeps a standing
            // convoy whatever they are, so it freezes none, as a conversation promoted to standing
            // does (#4958).
            Some(flotilla_resources::ExitDeclaration::Claim(_)) => admission.workflow.exit = None,
            None => {}
        }
        Ok((standing, admission))
    }
}

#[cfg(test)]
struct FixtureEnvironment {
    host: flotilla_protocol::qualified_path::HostId,
    runner: Arc<dyn CommandRunner>,
    bag: EnvironmentBag,
}
#[cfg(test)]
impl Environments for FixtureEnvironment {
    fn local_host_id(&self) -> &flotilla_protocol::qualified_path::HostId {
        &self.host
    }
    fn environment_bag(&self, _: &EnvironmentId) -> Option<EnvironmentBag> {
        Some(self.bag.clone())
    }
    fn environment_runner(&self, _: &EnvironmentId) -> Option<Arc<dyn CommandRunner>> {
        Some(self.runner.clone())
    }
    fn environment_registry(&self, _: &EnvironmentId) -> Option<Arc<flotilla_discovery::registry::ProviderRegistry>> {
        None
    }
    fn host_id_for_environment(&self, _: &EnvironmentId) -> Option<flotilla_protocol::qualified_path::HostId> {
        Some(self.host.clone())
    }
}
#[cfg(test)]
struct FixtureQueries;
#[cfg(test)]
#[async_trait]
impl ChangeRequestQueryPort for FixtureQueries {
    async fn discover_repository_change_request(&self, _: &str, _: &RepositorySpec) -> Result<Arc<dyn ChangeRequestTracker>, String> {
        Ok(Arc::new(flotilla_discovery_testkit::FakeChangeRequest::default()))
    }
    fn merge_check(&self, _: &RepositorySpec) -> Arc<dyn flotilla_change_request::MergeCheck> {
        Arc::new(flotilla_change_request::NoMergeCheck)
    }
}
#[cfg(test)]
#[async_trait]
impl IssueQueryPort for FixtureQueries {
    async fn provider_for_source(
        &self,
        _: &flotilla_protocol::IssueSource,
    ) -> Result<Arc<dyn flotilla_issue_tracker::IssueProvider>, String> {
        Ok(Arc::new(flotilla_discovery_testkit::FakeIssueProvider::default()))
    }
}
