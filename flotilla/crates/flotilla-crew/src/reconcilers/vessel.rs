use flotilla_resources::account_access::{AccountChange, AccountRecords};
use flotilla_resources::artifact_records::{ArtifactChange, ArtifactChanges};
use flotilla_resources::checkout_path::checkout_path_component;
use flotilla_resources::checkout_records::{CheckoutRecords, HOLDER_ENDED, HOLDER_NOT_OPEN};
use flotilla_resources::crew_sessions::{self, CrewLaunch};
use flotilla_resources::environment_records::{EnvironmentRecord, EnvironmentRecords};
use flotilla_resources::lifecycle_reads::{LifecycleReads, NoLifecycleReads, RequestError, TerminalsOnly};
use flotilla_resources::vessel_planning::{Held, HeldKind, VesselPlan, VesselPlanner};
use flotilla_resources::vessel_records::VesselRecord;
use flotilla_store::PlacementImageSourceStoreExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

use crate::seat_place::PlaceReads;
use flotilla_agent::account_access::AccountDeclarations;
use flotilla_agent::adapter::{adapter_enabling_env, required_agent_adapters, CrewBriefTemplateResolver};
use flotilla_environment::environment::ENVIRONMENT_PROVIDER_INSTANCE_LABEL;
use flotilla_protocol::{CanonicalHostId, LifecycleReading, PlacementDecision};
use flotilla_resources::{
    canonicalize_repo_url,
    convoy_reads::{self, ConvoyRead},
    host_direct_environment_name, is_prepared_snapshot, repository_workspace_slugs,
    terminal_records::TerminalRecords,
    vessel_reads::{self, VesselRead},
    AdmissionDocument, Artifact, CheckoutSpec, CheckoutWorktreeSpec, CloneSpec, CrewSource, DockerEnvironmentSpec, EnvironmentMount,
    EnvironmentMountMode, EnvironmentSpec, FreshCloneCheckoutSpec, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation,
    ObservedCheckoutSpec, PlacementImageSource, Repository, RepositorySpec, Resource, ResourceError, ResourceObject, ResourceProvenance,
    CREDENTIAL_PERMISSIONS_ENV, CREDENTIAL_REFS_ENV, CREDENTIAL_SCOPES_ENV, PLACEMENT_SNAPSHOT_KIND,
};
use flotilla_resources::{
    checkout_path::{checkout_name, checkout_placement_scope, environment_name, vessel_launch_slug},
    clone_records::CloneRecords,
    realisation_settings,
};
use flotilla_store::{kind_ports::KindKeyed, load_metrics::carry, CascadeCatalog};
use tracing::{debug, error, warn};

// Compare the grants we own, independent of serialization order and unrelated
// policy mounts. Legacy config/hooks overlays identify old shared roots too, so
// removing an entire repository still detects its stale writable grants.
fn git_mounts_match(existing: &[EnvironmentMount], desired: &[EnvironmentMount]) -> bool {
    let roots = existing
        .iter()
        .chain(desired)
        .filter(|mount| {
            mount.mode == EnvironmentMountMode::Ro
                && mount.source_path == mount.target_path
                && PathBuf::from(&mount.source_path).file_name().is_some_and(|name| name == "config" || name == "hooks")
        })
        .filter_map(|mount| PathBuf::from(&mount.source_path).parent().map(PathBuf::from))
        .collect::<BTreeSet<_>>();
    let grants = |mounts: &[EnvironmentMount]| {
        mounts
            .iter()
            .filter(|mount| {
                roots
                    .iter()
                    .any(|root| PathBuf::from(&mount.source_path).starts_with(root) || PathBuf::from(&mount.target_path).starts_with(root))
            })
            .map(|mount| (mount.source_path.clone(), mount.target_path.clone(), mount.mode == EnvironmentMountMode::Rw))
            .collect::<BTreeSet<_>>()
    };
    grants(existing) == grants(desired)
}

/// Environment-scoped VCS inspection used to plan contained Git mounts.
#[async_trait::async_trait]
pub trait WorktreeMetadataResolver: Send + Sync {
    async fn worktree_metadata(&self, env_ref: &str, target: &str) -> Result<flotilla_vcs::vcs::WorktreeMetadata, String>;
    /// Who owns `target` in environment `env_ref`.
    async fn owner(&self, env_ref: &str, target: &str) -> Result<flotilla_resources::EnvironmentUser, String>;
}

/// The records the Vessel controller reads and writes by name, and what a crew's brief reads.
#[derive(Clone)]
pub struct VesselPlanningReads {
    /// The write path: a repository a convoy names that no record yet declares is created here.
    pub repositories: Arc<dyn KindKeyed<Repository>>,
    pub kinds: Arc<dyn KindKeyed<FulfilmentKind>>,
    /// A crew's brief artifact, read wherever it was recorded.
    pub artifacts: Arc<dyn KindKeyed<Artifact>>,
    /// A seated agent's brief carries its crew's address book, which names each project's roles.
    pub cascade: CascadeCatalog,
    pub place: PlaceReads,
}

pub struct VesselPlanning {
    reads: VesselPlanningReads,
    lifecycle_reads: Arc<dyn LifecycleReads>,
    /// The account kinds' records: a crew whose binding ended waits.
    accounts: Arc<dyn AccountRecords>,
    /// The account access each registered harness declares.
    account_declarations: AccountDeclarations,
    /// Keyed and indexed reads of the repositories, the engine's: no pass lists the kind.
    repository_records: Arc<dyn flotilla_resources::repository_records::RepositoryRecords>,
    /// Set once a vessel's dependencies may be read from the home that placed it.
    local_host_ref: Option<CanonicalHostId>,
    /// The hosts this home actuates for beside its own, as they are now.
    additional_host_refs: Arc<dyn Fn() -> std::collections::BTreeSet<CanonicalHostId> + Send + Sync>,
    namespace: String,
    worktree_metadata: Option<Arc<dyn WorktreeMetadataResolver>>,
    brief_templates: CrewBriefTemplateResolver,
}

struct EnvironmentDependency {
    ready: bool,
    waiting: Option<String>,
    unavailable: Option<VesselPrepared>,
}

impl VesselPlanning {
    pub fn new(
        reads: VesselPlanningReads,
        namespace: &str,
        accounts: Arc<dyn AccountRecords>,
        account_declarations: AccountDeclarations,
        repository_records: Arc<dyn flotilla_resources::repository_records::RepositoryRecords>,
    ) -> Self {
        Self {
            reads,
            lifecycle_reads: Arc::new(NoLifecycleReads),
            accounts,
            account_declarations,
            repository_records,
            local_host_ref: None,
            additional_host_refs: Arc::new(Default::default),
            namespace: namespace.to_string(),
            worktree_metadata: None,
            brief_templates: CrewBriefTemplateResolver::default(),
        }
    }

    /// The repositories other than `repository_key` that could share `spec`'s workspace slug, each
    /// read from the engine's records.
    async fn slug_peers(
        &self,
        spec: &RepositorySpec,
    ) -> Result<BTreeMap<flotilla_resources::RepositoryKey, RepositorySpec>, ResourceError> {
        let peers = self.repository_records.workspace_slug_peers(spec).await.map_err(ResourceError::other)?;
        Ok(peers.into_iter().map(|record| (record.spec.key(), record.spec)).collect())
    }

    /// Why an agent crew must not start yet: its account binding is no longer open.
    async fn account_wait(&self, convoy: &str, process: &flotilla_resources::CrewSpec) -> Result<Option<String>, ResourceError> {
        let CrewSource::Agent { selector, .. } = &process.source else { return Ok(None) };
        let Some(access) = flotilla_agent::adapter::AgentRequirement::of_selector(selector)
            .ok()
            .and_then(|requirement| self.account_declarations.access(&requirement.adapter))
        else {
            return Ok(None);
        };
        let binding =
            self.accounts.requester_binding(&self.namespace, convoy, &process.role, access).await.map_err(ResourceError::other)?;
        Ok(binding.and_then(|binding| {
            binding
                .spec
                .state
                .value
                .reason()
                .map(|reason| format!("crew `{}` waits: {reason}; `flotilla convoy rebind` opens a new binding", process.role))
        }))
    }

    pub fn with_lifecycle_reads(mut self, reads: Arc<dyn LifecycleReads>) -> Self {
        self.lifecycle_reads = reads;
        self
    }

    /// The engine's checkouts (#3108).
    fn checkouts(&self) -> Result<&dyn CheckoutRecords, ResourceError> {
        self.lifecycle_reads.checkouts().map_err(ResourceError::other)
    }

    /// The engine's environments (#3108).
    fn environments(&self) -> Result<&dyn EnvironmentRecords, ResourceError> {
        self.lifecycle_reads.environments().map_err(ResourceError::other)
    }

    /// The engine's clones (#3108).
    fn clones(&self) -> Result<&dyn CloneRecords, ResourceError> {
        self.lifecycle_reads.clones().map_err(ResourceError::other)
    }

    /// The engine's terminal records, to launch in one.
    fn terminals(&self) -> Result<&dyn TerminalRecords, ResourceError> {
        self.lifecycle_reads.terminals(TerminalsOnly::LAUNCH).map_err(ResourceError::other)
    }

    /// The engine's feeder processes.
    fn feeders(&self) -> Result<&dyn flotilla_resources::feeder_records::FeederRecords, ResourceError> {
        self.lifecycle_reads.feeders().map_err(ResourceError::other)
    }

    /// The environment `name`, at whichever home holds it: environment names are fleet-unique.
    fn environment(&self, name: &str) -> Result<Option<EnvironmentRecord>, ResourceError> {
        self.environments()?.find(name).map_err(ResourceError::other)
    }

    /// The environment launch `obj` runs in: the one its home holds for it, a live one first, else
    /// the one it would request. One held is found whatever it is called, so a launch whose
    /// environment an earlier or later build named is given no second.
    fn own_environment_name(&self, obj: &VesselRead) -> Result<String, ResourceError> {
        let launch = &obj.launch;
        let mut held = self.environments()?.held(&launch.name).map_err(ResourceError::other)?;
        held.retain(|environment| environment.home == launch.home);
        held.sort_by_key(|environment| environment.reading.ended());
        Ok(held.into_iter().next().map_or_else(|| environment_name(&launch.name, &launch.home), |held| held.name))
    }

    /// Requests the vessel's environment, held for its lease: the environment's launch waits on
    /// the lease and ends with it. `Some` says what the request waits for first.
    fn request_environment(&self, obj: &VesselRead, name: &str, spec: &EnvironmentSpec) -> Result<Option<String>, ResourceError> {
        let vessel = &obj.launch.name;
        if self.lifecycle_reads.vessels().and_then(|vessels| vessels.get(vessel, None)).map_err(ResourceError::other)?.is_none() {
            return Ok(Some(format!("vessel {vessel}'s lease, which holds environment {name}")));
        }
        self.environments()?.request(name, spec, Some(vessel)).map_err(ResourceError::other)?;
        Ok(None)
    }

    pub fn new_with_config_dir(
        reads: VesselPlanningReads,
        namespace: &str,
        accounts: Arc<dyn AccountRecords>,
        account_declarations: AccountDeclarations,
        repository_records: Arc<dyn flotilla_resources::repository_records::RepositoryRecords>,
        config_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            brief_templates: CrewBriefTemplateResolver::with_config_dir(config_dir),
            ..Self::new(reads, namespace, accounts, account_declarations, repository_records)
        }
    }

    pub fn with_worktree_metadata(mut self, resolver: Arc<dyn WorktreeMetadataResolver>) -> Self {
        self.worktree_metadata = Some(resolver);
        self
    }

    /// The Git directories `checkouts` need beside them: each main repository's, writable but for
    /// its config, hooks and worktree registrations, and each checkout's own registration. Only a
    /// drydock vessel works in an adopted worktree.
    async fn contained_git_mounts(
        &self,
        checkouts: &[(String, CheckoutSpec, String)],
        mount: CheckoutMount,
    ) -> Result<Vec<EnvironmentMount>, ResourceError> {
        let mut directories = BTreeMap::<PathBuf, BTreeSet<PathBuf>>::new();
        for (checkout_name, spec, path) in checkouts {
            let env_ref = match spec {
                CheckoutSpec::Worktree(spec) => {
                    if self.clones()?.get(&spec.clone_ref, None).map_err(ResourceError::other)?.is_none() {
                        return Err(ResourceError::invalid(format!(
                            "contained worktree checkout {checkout_name} refers to missing clone {}",
                            spec.clone_ref
                        )));
                    }
                    spec.env_ref.clone()
                }
                CheckoutSpec::Observed(spec) if mount == CheckoutMount::Drydock => host_direct_environment_name(&spec.host_ref),
                CheckoutSpec::Observed(_) | CheckoutSpec::FreshClone(_) => {
                    return Err(ResourceError::invalid(format!(
                        "contained worktree placement requires checkout {checkout_name} to be a managed worktree"
                    )))
                }
            };
            let resolver = self.worktree_metadata.as_ref().ok_or_else(|| ResourceError::other("worktree metadata resolver unavailable"))?;
            let metadata = resolver.worktree_metadata(&env_ref, path).await.map_err(ResourceError::other)?;
            // A main checkout carries its Git directory inside it.
            if matches!(spec, CheckoutSpec::Observed(_)) && metadata.common_dir.starts_with(path) {
                continue;
            }
            // Only direct registration children may override the read-only parent.
            // Reject unrelated paths rather than granting a broader writable mount.
            if !metadata.common_dir.is_absolute()
                || !metadata.admin_dir.is_absolute()
                || metadata.admin_dir.parent() != Some(metadata.common_dir.join("worktrees").as_path())
            {
                return Err(ResourceError::invalid(format!("checkout {checkout_name} has an invalid Git administration directory")));
            }
            directories.entry(metadata.common_dir).or_default().insert(metadata.admin_dir);
        }
        let mut mounts = Vec::new();
        for (common, admins) in directories {
            let mount = |path: PathBuf, mode| {
                let path = path.to_string_lossy().into_owned();
                EnvironmentMount { source_path: path.clone(), target_path: path, mode }
            };
            mounts.push(mount(common.clone(), EnvironmentMountMode::Rw));
            for protected in ["config", "hooks", "worktrees"] {
                mounts.push(mount(common.join(protected), EnvironmentMountMode::Ro));
            }
            for admin in admins {
                mounts.push(mount(admin, EnvironmentMountMode::Rw));
            }
        }
        Ok(mounts)
    }

    /// Who owns every one of `checkouts`, whom the vessel's processes run as; none without any.
    async fn checkouts_owner(
        &self,
        checkouts: &[(String, CheckoutSpec, String)],
    ) -> Result<Option<flotilla_resources::EnvironmentUser>, ResourceError> {
        let resolver = self.worktree_metadata.as_ref().ok_or_else(|| ResourceError::other("worktree metadata resolver unavailable"))?;
        let mut owners = BTreeMap::new();
        for (checkout_name, spec, path) in checkouts {
            let env_ref = match spec {
                CheckoutSpec::Worktree(spec) => spec.env_ref.clone(),
                CheckoutSpec::Observed(spec) => host_direct_environment_name(&spec.host_ref),
                CheckoutSpec::FreshClone(_) => continue,
            };
            let owner = resolver.owner(&env_ref, path).await.map_err(ResourceError::other)?;
            owners.insert((owner.uid, owner.gid), checkout_name.as_str());
        }
        match owners.len() {
            0 | 1 => Ok(owners.into_keys().next().map(|(uid, gid)| flotilla_resources::EnvironmentUser { uid, gid })),
            _ => Err(ResourceError::invalid(format!(
                "checkouts {} have different owners",
                owners.into_values().collect::<Vec<_>>().join(", ")
            ))),
        }
    }

    /// Whether `vessel`'s drydock environment was made without host mounts: it asked for none, as
    /// one made to clone in, or its provider could not mount them as their owner.
    fn mounts_refused(&self, vessel: &VesselRead) -> Result<bool, ResourceError> {
        let Some(environment) = self.environment(&self.own_environment_name(vessel)?)? else {
            return Ok(false);
        };
        let descriptor = environment.launch.as_ref().and_then(|launch| launch.provider_descriptor.as_ref());
        Ok(descriptor.is_some_and(|descriptor| descriptor.mounted.is_empty()))
    }

    pub fn with_federated_dependencies(mut self, local_host_ref: CanonicalHostId) -> Self {
        self.local_host_ref = Some(local_host_ref);
        self
    }

    pub fn with_additional_host_refs(
        mut self,
        host_refs: impl Fn() -> std::collections::BTreeSet<CanonicalHostId> + Send + Sync + 'static,
    ) -> Self {
        self.additional_host_refs = Arc::new(host_refs);
        self
    }

    /// `name` as `vessel` reads it: this home's, or the copy of the home that placed it when the
    /// reads are `federated`.
    async fn dependency<T: Resource>(
        records: &dyn KindKeyed<T>,
        namespace: &str,
        federated: bool,
        vessel: &VesselRead,
        name: &str,
    ) -> Result<ResourceObject<T>, ResourceError> {
        if !vessel.launch.away_from_convoy() {
            return records.get(namespace, name).await;
        }
        let origin = vessel.launch.convoy_home.as_str();
        if !federated {
            return Err(ResourceError::not_found(name));
        }
        // Every home's copy of the name, by its key; the origin's is the one read.
        records
            .get_all(namespace, name)
            .await?
            .into_iter()
            .find(|source| {
                matches!(
                    &source.provenance,
                    ResourceProvenance::Replica { origin_root, .. } if origin_root.as_str() == origin
                )
            })
            .map(|source| source.object)
            .ok_or_else(|| ResourceError::not_found(name))
    }

    /// `name` as this vessel reads it, or, as a placement snapshot, from whichever origin wrote it.
    async fn snapshot_dependency<T: Resource>(
        records: &dyn KindKeyed<T>,
        namespace: &str,
        federated: bool,
        vessel: &VesselRead,
        name: &str,
    ) -> Result<ResourceObject<T>, ResourceError> {
        match Self::dependency(records, namespace, federated, vessel, name).await {
            Err(ResourceError::NotFound { .. }) => {
                if !federated {
                    return Err(ResourceError::not_found(name));
                }
                let source = records.get_read(namespace, name).await?;
                if is_prepared_snapshot(&source.object.metadata.labels, PLACEMENT_SNAPSHOT_KIND) {
                    Ok(source.object)
                } else {
                    Err(ResourceError::not_found(name))
                }
            }
            result => result,
        }
    }

    /// The kind `vessel` is realised from and the provider instance admission froze for it.
    /// Admission freezes one for every placement but a host-direct one, which needs none.
    async fn placement_dependency(
        &self,
        vessel: &VesselRead,
        name: &str,
        decision: Option<&PlacementDecision>,
    ) -> Result<Placement, ResourceError> {
        let kind = Self::snapshot_dependency(&*self.reads.kinds, &self.namespace, self.local_host_ref.is_some(), vessel, name).await?;
        Ok(Placement {
            kind,
            instance: decision.and_then(|decision| decision.provider_instance.clone()),
            capture: decision.and_then(|decision| decision.provider_capture.clone()),
        })
    }

    /// What `environment` means for `vessel`. A lost one names the vessel's checkouts that are
    /// still present, where its work can be recovered.
    async fn environment_dependency(
        &self,
        vessel: &VesselRead,
        environment: &EnvironmentRecord,
    ) -> Result<EnvironmentDependency, ResourceError> {
        let retained = match environment.reading {
            LifecycleReading::Lost { .. } => self.retained_checkout_paths(vessel).await?,
            _ => Vec::new(),
        };
        Ok(environment_dependency(environment, &retained))
    }

    /// The paths of `vessel`'s checkouts that are still present, sorted: those of its checkout
    /// refs whose latest launch is ready.
    async fn retained_checkout_paths(&self, vessel: &VesselRead) -> Result<Vec<String>, ResourceError> {
        let mut paths = Vec::new();
        for checkout in vessel.checkouts.values() {
            if let Some(record) = self.checkouts()?.get(checkout, None).map_err(ResourceError::other)? {
                paths.extend(record.ready_path().map(str::to_owned));
            }
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    fn missing_host_local_environment(&self, environment_ref: &str, placement_host_ref: &str) -> String {
        let reconciler_host_ref = self.local_host_ref.as_ref().map_or("unknown", CanonicalHostId::as_str);
        let message = format!(
            "host-local Environment {environment_ref} for placement host {placement_host_ref} was not found in the resource store for reconciler host {reconciler_host_ref}"
        );
        warn!(
            %environment_ref,
            %placement_host_ref,
            %reconciler_host_ref,
            "host-local Environment lookup failed in Vessel reconciliation"
        );
        message
    }
}

/// What a vessel is realised from: its kind, and the provider instance admission froze for it.
struct Placement {
    kind: ResourceObject<FulfilmentKind>,
    instance: Option<String>,
    /// The purser scope admission froze for a captured instance.
    capture: Option<String>,
}

#[derive(Debug, Clone)]
enum PlacementStrategy {
    HostDirect {
        host_ref: String,
        pool: String,
    },
    /// Checkouts made on the placement host and mounted into the vessel.
    HostCheckoutAndMount {
        host_ref: String,
        pool: String,
        image: Option<PlacementImageSource>,
        mount: CheckoutMount,
    },
    CloneInVessel {
        host_ref: String,
        pool: String,
        image: Option<PlacementImageSource>,
        clone_path: String,
    },
}

/// How host checkouts reach the vessel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckoutMount {
    /// Docker bind mounts: the workspace at [`realisation_settings::DOCKER_WORKSPACE`].
    Docker,
    /// Drydock `host_path` mounts, each at its own path, run as the checkouts' owner.
    Drydock,
}

impl PlacementStrategy {
    fn canonicalize_host_ref(&mut self, host_ref: &str) {
        match self {
            Self::HostDirect { host_ref: strategy_host_ref, .. }
            | Self::HostCheckoutAndMount { host_ref: strategy_host_ref, .. }
            | Self::CloneInVessel { host_ref: strategy_host_ref, .. } => host_ref.clone_into(strategy_host_ref),
        }
    }
}

/// What a pass found its launch to be, which its home writes as the launch's edge.
#[derive(Debug, Clone)]
enum PlannedPatch {
    /// Nothing to do: its convoy has ended.
    None,
    /// It waits for what `reason` names; that dependency's change wakes it.
    Waiting { reason: String },
    /// Ready, in the environment named; its crews are seated there.
    Ready { environment_ref: String, seating: Box<Seating> },
    /// What it was given went, or could not be made for a cause that may pass: its next launch
    /// replaces it.
    Lost { environment: String, message: String },
    /// It cannot be realised. A `retryable` failure is one try, which the kind's policy repeats up
    /// to its limit; any other is final.
    Failed { message: String, retryable: bool },
}

/// Whether `placement` runs an image composed at admission (ADR 0062).
fn composed_image(placement: &Placement) -> bool {
    matches!(
        &placement.kind.spec.realisation,
        FulfilmentRealisation::DockerPerVessel { image: Some(PlacementImageSource::Built { .. }) }
            | FulfilmentRealisation::Drydock { image: Some(PlacementImageSource::Built { .. }), .. }
    )
}

/// The Environment's image fields: a composed image names its per-identity
/// ImageBuild and receives the build's digest from the Environment reconciler;
/// a literal image resolves now.
fn environment_image(image: &Option<PlacementImageSource>) -> Result<(String, Option<String>), String> {
    match image {
        None => Err("composed image was not frozen at admission; readmit the convoy".into()),
        Some(PlacementImageSource::Built { image_build_ref, .. }) => Ok((String::new(), Some(image_build_ref.clone()))),
        Some(image) => image.resolve().map(|image| (image, None)),
    }
}

/// What a pass found its launch to be, and what it holds so far.
#[derive(Debug, Clone)]
struct VesselPrepared {
    patch: PlannedPatch,
    held: Vec<Held>,
}

impl VesselPrepared {
    fn none() -> Self {
        Self { patch: PlannedPatch::None, held: Vec::new() }
    }

    fn provisioning(
        _placement: &Placement,
        placement_decision: Option<PlacementDecision>,
        waiting_for: impl Into<String>,
        held: &[Held],
    ) -> Self {
        let reason = legible_waiting_for(waiting_for.into(), placement_decision.as_ref());
        Self { patch: PlannedPatch::Waiting { reason }, held: held.to_vec() }
    }

    fn waiting_for(reason: &str) -> Self {
        Self { patch: PlannedPatch::Waiting { reason: reason.into() }, held: Vec::new() }
    }

    /// It cannot be realised: what it needs has failed for good, or was never there to use.
    fn failed(message: impl Into<String>) -> Self {
        Self { patch: PlannedPatch::Failed { message: message.into(), retryable: false }, held: Vec::new() }
    }

    /// A failed try: what it needs is not here yet, as when a replica of its convoy or fulfilment
    /// kind has not arrived.
    fn failed_try(message: impl Into<String>) -> Self {
        Self { patch: PlannedPatch::Failed { message: message.into(), retryable: true }, held: Vec::new() }
    }
}

/// Checkout launch `checkout` as a holding.
fn held_checkout(checkout: &flotilla_resources::checkout_records::CheckoutRecord) -> Held {
    Held {
        kind: HeldKind::Checkout,
        launch: checkout.name.clone(),
        home: checkout.home.clone(),
        ready: matches!(checkout.reading, LifecycleReading::Ready { .. }),
    }
}

/// Environment `environment` as a holding.
fn held_environment(environment: &EnvironmentRecord) -> Held {
    Held {
        kind: HeldKind::Environment,
        launch: environment.name.clone(),
        home: environment.home.clone(),
        ready: environment.reading.is_ready(),
    }
}

/// What a ready vessel's crews are seated with: read by the pass that found it ready.
#[derive(Debug, Clone)]
pub(crate) struct Seating {
    convoy: ConvoyRead,
    requirement: flotilla_resources::VesselRequirement,
    environment: String,
    pool: String,
    terminal_cwd: String,
    brief_copies: Vec<String>,
    checkout_paths: Vec<String>,
    repository_refs: Vec<flotilla_resources::RepositoryKey>,
    fork_stance: bool,
    placement_decision: Option<PlacementDecision>,
}

mod seats;
pub(crate) use seats::{feeder_choice, feeder_name, FeederChoice};

impl VesselPlanning {
    /// `launch`'s convoy, at the home that holds it: this one's, or the one that placed `launch` here.
    fn convoy(&self, launch: &VesselRecord) -> Result<Option<ConvoyRead>, String> {
        let reads = self.lifecycle_reads.as_ref();
        let home = match launch.away_from_convoy() {
            true if self.local_host_ref.is_none() => return Ok(None),
            true => launch.convoy_home.as_str(),
            false => reads.convoys()?.home(),
        };
        let named = convoy_reads::named(reads, &launch.convoy, Some(home))?;
        match named.unreadable.first() {
            Some(unread) => Err(format!("convoy {} at {home} cannot be read: {}", launch.convoy, unread.reason)),
            None => Ok(named.convoys.into_iter().next()),
        }
    }

    /// The plan of `obj`, whose convoy reads as `convoy`; none is held where it is not.
    async fn prepare_plan(&self, obj: &VesselRead, convoy: Option<ConvoyRead>) -> Result<VesselPrepared, ResourceError> {
        // A placed vessel is realised away from its convoy's home, and reads a replica of it.
        let placed = obj.launch.away_from_convoy();
        let convoy = match convoy {
            Some(convoy) => convoy,
            // A placed vessel's convoy replicates apart from the vessel, so it may not be here yet;
            // the convoy's changes wake the vessel. On the convoy's own host it is a failed try.
            None if placed => return Ok(VesselPrepared::waiting_for("its convoy")),
            None => return Ok(VesselPrepared::failed_try(format!("convoy {} not found", obj.launch.convoy))),
        };
        // Convoy cleanup owns terminal vessels and their checkouts. A vessel
        // awaiting finalization must not provision a child that checkout
        // reconciliation will immediately collect again.
        if convoy.is_over() {
            return Ok(VesselPrepared::none());
        }
        let placement_decision = flotilla_resources::vessel_placement_decision(&convoy, obj.work()).cloned();
        if self.local_host_ref.as_ref().zip(placement_decision.as_ref()).is_some_and(|(local_host_ref, decision)| {
            &decision.target_host.reference != local_host_ref && !(self.additional_host_refs)().contains(&decision.target_host.reference)
        }) {
            return Ok(VesselPrepared::none());
        }
        // Once backing is known, its failure takes precedence over planning
        // dependencies: retain the recorded death cause and recovery paths.
        if let Some(environment_ref) = obj.environment_name() {
            if let Some(environment) = self.environment(environment_ref)? {
                if let Some(prepared) = self.environment_dependency(obj, &environment).await?.unavailable {
                    return Ok(prepared);
                }
            }
        }

        let kind_ref = flotilla_resources::convoy::vessel_fulfilment_kind(&convoy, obj.work());
        let placement = match self.placement_dependency(obj, &kind_ref, placement_decision.as_ref()).await {
            Ok(placement) => placement,
            Err(ResourceError::NotFound { .. }) => return Ok(VesselPrepared::failed_try(format!("fulfilment kind {kind_ref} not found"))),
            Err(err) => return Err(err),
        };
        let mut strategy = placement_strategy(&placement.kind.spec);
        // A drydock vessel works in host checkouts where its provider stores on its placement host,
        // unless its environment was made without them; otherwise it clones.
        if let (PlacementStrategy::CloneInVessel { pool, image, .. }, FulfilmentRealisation::Drydock { .. }, Some(decision)) =
            (&strategy, &placement.kind.spec.realisation, placement_decision.as_ref())
        {
            if decision.provider_storage_host.as_deref() == Some(decision.target_host.reference.as_str()) && !self.mounts_refused(obj)? {
                strategy = PlacementStrategy::HostCheckoutAndMount {
                    host_ref: String::new(),
                    pool: pool.clone(),
                    image: image.clone(),
                    mount: CheckoutMount::Drydock,
                };
            }
        }
        if let PlacementStrategy::CloneInVessel { clone_path, .. } = &mut strategy {
            let Some(root) = placement_decision.as_ref().and_then(|decision| decision.provider_workspace_root.as_ref()) else {
                return Ok(VesselPrepared::failed("cloud provider workspace root missing from frozen placement"));
            };
            *clone_path = vessel_clone_path(root, &vessel_launch_slug(&obj.launch.name));
        }
        if let Some(decision) = placement_decision.as_ref() {
            strategy.canonicalize_host_ref(decision.target_host.reference.as_str());
        }
        let mut declared_agent_adapters = BTreeSet::new();

        let Some(requirement) = convoy.workflow().vessels.iter().find(|vessel| vessel.name == obj.work()) else {
            return Ok(VesselPrepared::failed(format!("vessel {} missing from convoy snapshot", obj.work())));
        };
        let required_adapters = match required_agent_adapters(&requirement.crew) {
            Ok(adapters) => adapters,
            Err(message) => return Ok(VesselPrepared::failed(message)),
        };
        // A composed image installs exactly the harnesses its roles resolve
        // to; interior discovery verifies them.
        if composed_image(&placement) {
            declared_agent_adapters.clone_from(&required_adapters);
        }

        let repository_refs = requirement
            .repository_refs
            .clone()
            .unwrap_or_else(|| convoy.launch.repositories().iter().map(|repository| repository.repo_ref.clone()).collect());
        if repository_refs.is_empty() && requirement.repository_refs.is_some() {
            return Ok(VesselPrepared::failed(format!("vessel {} has an empty repository scope", obj.work())));
        }
        let adopted_checkout_refs: BTreeMap<_, _> =
            convoy.launch.adopted_checkouts().iter().filter(|(repo_ref, _)| repository_refs.contains(repo_ref)).collect();
        let git_ref = if repository_refs.is_empty() {
            None
        } else {
            match convoy.launch.branch().map(str::to_owned) {
                Some(git_ref) => Some(git_ref),
                None => return Ok(VesselPrepared::failed("convoy ref is missing".to_string())),
            }
        };
        let checkout_slug = git_ref.as_deref().map(checkout_path_component);
        let convoy_checkout_slug = checkout_path_component(convoy.name());
        // Only checkouts mounted each at its own path can sit apart from the vessel's workspace.
        if repository_refs.len() > 1
            && !adopted_checkout_refs.is_empty()
            && !matches!(strategy, PlacementStrategy::HostCheckoutAndMount { mount: CheckoutMount::Drydock, .. })
        {
            return Ok(VesselPrepared::failed("adopted checkouts are not supported for multi-repository vessel workspaces".to_string()));
        }
        let mut convoy_repositories = Vec::new();
        for repo_ref in &repository_refs {
            let Some(repository) = convoy.launch.repositories().iter().find(|repository| &repository.repo_ref == repo_ref) else {
                return Ok(VesselPrepared::failed(format!("vessel {} references repository {repo_ref} outside its convoy", obj.work())));
            };
            if convoy_repositories.iter().any(|existing: &&flotilla_resources::ConvoyRepositorySpec| existing.repo_ref == *repo_ref) {
                return Ok(VesselPrepared::failed(format!("vessel {} repository scope contains duplicate {repo_ref}", obj.work())));
            }
            convoy_repositories.push(repository);
        }
        let multi_repository = convoy.launch.repositories().len() > 1;
        let workspace_slugs = convoy_repositories
            .iter()
            .map(|repository| (repository.repo_ref.clone(), repository.workspace_slug.clone()))
            .collect::<BTreeMap<_, _>>();

        let clone_env_ref = host_direct_environment_name(strategy.host_ref());
        let mut held: Vec<Held> = Vec::new();
        let shared_clone_root = if strategy.needs_shared_clone() {
            let Some(clone_env) = self.environment(&clone_env_ref)? else {
                return Ok(VesselPrepared::failed(self.missing_host_local_environment(&clone_env_ref, strategy.host_ref())));
            };
            let clone_env_spec = match clone_env.spec.host_direct.as_ref() {
                Some(spec) => spec,
                None => return Ok(VesselPrepared::failed(format!("environment {clone_env_ref} is not a host_direct environment"))),
            };
            held.push(held_environment(&clone_env));
            if !clone_env.reading.is_ready() {
                return Ok(VesselPrepared::provisioning(
                    &placement,
                    placement_decision.clone(),
                    format!("environment {clone_env_ref} to become ready"),
                    &held,
                ));
            }
            Some(clone_env_spec.repo_default_dir.clone())
        } else {
            None
        };

        let precreated_environment = match &strategy {
            PlacementStrategy::CloneInVessel { image, .. } => {
                let env_name = self.own_environment_name(obj)?;
                match self.environment(&env_name)? {
                    Some(existing) => {
                        held.push(held_environment(&existing));
                        let dependency = self.environment_dependency(obj, &existing).await?;
                        if let Some(prepared) = dependency.unavailable {
                            return Ok(prepared);
                        }
                        if !dependency.ready {
                            let waiting_for = dependency.waiting.unwrap_or_else(|| format!("environment {env_name} to become ready"));
                            return Ok(VesselPrepared::provisioning(&placement, placement_decision.clone(), waiting_for, &held));
                        }
                        if let Err(message) = image_shown(&existing) {
                            return Ok(VesselPrepared::failed(message));
                        }
                    }
                    None => {
                        let spec = match cloud_environment_spec(&placement, image, probe_needs(requirement), &required_adapters) {
                            Ok(spec) => spec,
                            Err(message) => return Ok(VesselPrepared::failed(message)),
                        };
                        let waiting_for = self
                            .request_environment(obj, &env_name, &spec)?
                            .unwrap_or_else(|| format!("environment {env_name} to become ready"));
                        held.extend(self.environment(&env_name)?.as_ref().map(held_environment));
                        return Ok(VesselPrepared::provisioning(&placement, placement_decision.clone(), waiting_for, &held));
                    }
                };
                Some(env_name)
            }
            _ => None,
        };

        let workspace_convoy_slug = convoy_checkout_slug.as_str();
        let workspace_root = if multi_repository {
            match &strategy {
                PlacementStrategy::HostDirect { .. } | PlacementStrategy::HostCheckoutAndMount { .. } => {
                    format!(
                        "{}/{}/{}",
                        shared_clone_root.as_deref().expect("shared-clone placement has a root").trim_end_matches('/'),
                        workspace_convoy_slug,
                        checkout_slug.as_deref().expect("repository workspace requires a branch")
                    )
                }
                PlacementStrategy::CloneInVessel { clone_path, .. } => clone_path.clone(),
            }
        } else {
            String::new()
        };
        let mut checkout_refs = BTreeMap::new();
        let mut degraded = BTreeMap::new();
        let mut checkout_paths = BTreeMap::new();
        let mut contained_worktree_checkouts = Vec::new();
        // The vessel shares one environment; Git ignores tracking entries for branches absent from a checkout.
        let mut contained_branches = BTreeSet::new();
        let mut waiting_for_checkouts = Vec::new();
        let mut fork_stance = false;
        for convoy_repository in convoy_repositories {
            let declared =
                self.repository_records.repository(&convoy_repository.repo_ref.to_string()).await.map_err(ResourceError::other)?;
            let repository_spec = match declared {
                Some(repository) => repository.spec,
                None => {
                    // Convoy URLs are clone transports and may use SCP-like SSH syntax.
                    // Pre-canonicalize them before constructing the identity-bearing spec.
                    let repository_spec = match canonicalize_repo_url(&convoy_repository.url).and_then(RepositorySpec::remote) {
                        Ok(spec) => spec,
                        Err(message) => {
                            return Ok(VesselPrepared::failed(format!(
                                "convoy repository {} has invalid URL: {message}",
                                convoy_repository.repo_ref
                            )))
                        }
                    };
                    if let Err(message) = repository_spec.verify_key(&convoy_repository.repo_ref) {
                        return Ok(VesselPrepared::failed(message));
                    }
                    match flotilla_store::ensure_repository(
                        &*self.reads.repositories,
                        &self.namespace,
                        &convoy_repository.repo_ref,
                        &repository_spec,
                    )
                    .await
                    {
                        Ok(_) => {}
                        Err(ResourceError::Invalid { message }) => return Ok(VesselPrepared::failed(message)),
                        Err(error) => return Err(error),
                    }
                    repository_spec
                }
            };
            if let Err(message) = repository_spec.verify_key(&convoy_repository.repo_ref) {
                return Ok(VesselPrepared::failed(message));
            }
            fork_stance |= repository_spec.is_fork();
            let clone_name = match flotilla_resources::clone_records::clone_name(&repository_spec, &clone_env_ref) {
                Ok(name) => name,
                Err(error) => return Ok(VesselPrepared::failed(error)),
            };
            let repository_key = convoy_repository.repo_ref.clone();
            // A vessel cloning in itself clones the repository its convoy adopted a checkout of.
            let adopted_checkout_ref = match &strategy {
                PlacementStrategy::CloneInVessel { .. } => None,
                _ => adopted_checkout_refs.get(&repository_key).map(|checkout| checkout.to_string()),
            };
            // The shared clone a worktree checkout is made from: its name and the spec a request
            // for it makes. The checkout names the launch serving that request when it is made.
            let shared_clone = if adopted_checkout_ref.is_none() && strategy.needs_shared_clone() {
                let clone_path = match self.clones()?.get(&clone_name, None).map_err(ResourceError::other)? {
                    Some(existing) => {
                        if existing.spec.repo_ref != repository_key || existing.spec.env_ref != clone_env_ref {
                            return Ok(VesselPrepared::failed(format!("clone {clone_name} does not match expected repo/env tuple")));
                        }
                        existing.spec.path
                    }
                    None => {
                        let peers = self.slug_peers(&repository_spec).await?;
                        let keyed_repositories = peers
                            .iter()
                            .map(|(key, spec)| (key.clone(), spec))
                            .chain(std::iter::once((repository_key.clone(), &repository_spec)))
                            .collect::<Vec<_>>();
                        let clone_directory_slug = repository_workspace_slugs(keyed_repositories.iter().map(|(key, spec)| (key, *spec)))
                            .remove(&repository_key)
                            .expect("the current repository was included in slug allocation");
                        format!(
                            "{}/{}",
                            shared_clone_root.as_deref().expect("shared-clone placement has a root").trim_end_matches('/'),
                            clone_directory_slug
                        )
                    }
                };
                let spec = CloneSpec {
                    repo_ref: repository_key.clone(),
                    url: convoy_repository.url.clone(),
                    env_ref: clone_env_ref.clone(),
                    path: clone_path,
                };
                Some(spec)
            } else {
                None
            };
            let checkout_name = adopted_checkout_ref.clone().unwrap_or_else(|| match &strategy {
                PlacementStrategy::HostDirect { .. } | PlacementStrategy::HostCheckoutAndMount { .. } => checkout_name(
                    convoy.name(),
                    &convoy_repository.workspace_slug,
                    multi_repository,
                    checkout_placement_scope(&convoy, self.local_host_ref.as_ref().map(|_| strategy.host_ref())).as_deref(),
                ),
                PlacementStrategy::CloneInVessel { .. } => checkout_name(
                    &vessel_launch_slug(&obj.launch.name),
                    &convoy_repository.workspace_slug,
                    multi_repository,
                    checkout_placement_scope(&convoy, self.local_host_ref.as_ref().map(|_| strategy.host_ref())).as_deref(),
                ),
            });
            let checkout_target_path = match &strategy {
                PlacementStrategy::HostDirect { .. } | PlacementStrategy::HostCheckoutAndMount { .. } => {
                    if multi_repository {
                        format!("{workspace_root}/{}", convoy_repository.workspace_slug)
                    } else {
                        checkout_target_path(
                            shared_clone_root.as_deref().expect("shared-clone placement has a root"),
                            workspace_convoy_slug,
                            &convoy_repository.workspace_slug,
                            checkout_slug.as_deref().expect("repository checkout requires a branch"),
                        )
                    }
                }
                PlacementStrategy::CloneInVessel { clone_path, .. } => {
                    if multi_repository {
                        format!("{}/{}", clone_path.trim_end_matches('/'), convoy_repository.workspace_slug)
                    } else {
                        clone_path.clone()
                    }
                }
            };
            // The checkout's latest launch here, if any: a live one is the checkout, whatever this
            // pass would request; an ended one is followed by the next launch a request starts.
            let existing = self.checkouts()?.get(&checkout_name, None).map_err(ResourceError::other)?;
            if let Some(existing) = &existing {
                if existing.spec.repo_ref() != &repository_key {
                    return Ok(VesselPrepared::failed(format!("checkout {checkout_name} belongs to a different repository")));
                }
                if adopted_checkout_ref.is_some() != matches!(existing.spec, CheckoutSpec::Observed(_)) {
                    let what = if adopted_checkout_ref.is_some() { "is not adopted" } else { "is adopted" };
                    return Ok(VesselPrepared::failed(format!("checkout {checkout_name} {what}")));
                }
                match &existing.reading {
                    LifecycleReading::Ready { identity } => {
                        held.push(held_checkout(existing));
                        if let Some(message) = &existing.degraded {
                            degraded.insert(checkout_name.clone(), message.clone());
                        }
                        if matches!(&strategy, PlacementStrategy::HostCheckoutAndMount { .. }) {
                            if let CheckoutSpec::Worktree(CheckoutWorktreeSpec { r#ref, .. })
                            | CheckoutSpec::Observed(ObservedCheckoutSpec { r#ref, .. }) = &existing.spec
                            {
                                contained_branches.insert(r#ref.strip_prefix("refs/heads/").unwrap_or(r#ref).to_string());
                            }
                            contained_worktree_checkouts.push((checkout_name.clone(), existing.spec.clone(), identity.clone()));
                        }
                        checkout_refs.insert(repository_key.clone(), checkout_name);
                        checkout_paths.insert(repository_key, identity.clone());
                        continue;
                    }
                    // Made in a vessel's own environment, it goes with that: another launch makes both.
                    LifecycleReading::GaveUp { cause, may_pass: true } | LifecycleReading::Exhausted { cause, may_pass: true }
                        if matches!(&strategy, PlacementStrategy::CloneInVessel { .. }) =>
                    {
                        let environment = precreated_environment.clone().expect("fresh-clone strategy should precreate environment");
                        let message = not_made(&format!("checkout {checkout_name}"), cause);
                        return Ok(VesselPrepared { patch: PlannedPatch::Lost { environment, message }, held: Vec::new() });
                    }
                    LifecycleReading::Failed { reason: cause }
                    | LifecycleReading::GaveUp { cause, .. }
                    | LifecycleReading::Exhausted { cause, .. } => {
                        return Ok(VesselPrepared::failed(cause.clone()));
                    }
                    LifecycleReading::Lost { .. } | LifecycleReading::Released if adopted_checkout_ref.is_some() => {
                        return Ok(VesselPrepared::failed(format!("adopted checkout {checkout_name} is gone")));
                    }
                    // Gone: the request below starts its next launch.
                    LifecycleReading::Lost { .. } | LifecycleReading::Released => {}
                    LifecycleReading::InProgress | LifecycleReading::Retrying { .. } => {
                        held.push(held_checkout(existing));
                        waiting_for_checkouts.push(checkout_name);
                        continue;
                    }
                }
            }
            let spec = if adopted_checkout_ref.is_some() {
                // The checkout the convoy adopts, as admission recorded it on the convoy.
                match flotilla_resources::convoy::adopted_checkout(&convoy) {
                    Some(spec) if spec.repo_ref() == &repository_key => spec,
                    _ => return Ok(VesselPrepared::failed(format!("adopted checkout {checkout_name} not found"))),
                }
            } else {
                match &strategy {
                    PlacementStrategy::HostDirect { .. } | PlacementStrategy::HostCheckoutAndMount { .. } => {
                        let clone_spec = shared_clone.expect("shared-clone strategy requires a clone");
                        let clone_launch = match self.clones()?.request(&repository_spec, &clone_spec, false) {
                            Ok(launch) => launch,
                            // Its environment changed meanwhile: as for the checkout's own request below.
                            Err(RequestError::Moved(moved)) => {
                                debug!(vessel = %obj.launch.name, clone = %clone_name, %moved, "a clone's environment changed as it was requested");
                                waiting_for_checkouts.push(checkout_name);
                                continue;
                            }
                            Err(RequestError::Failed(error)) => return Ok(VesselPrepared::failed(error)),
                        };
                        let clone = self.clones()?.get(&clone_name, None).map_err(ResourceError::other)?;
                        held.extend(clone.filter(|clone| clone.name == clone_launch).map(|clone| Held {
                            kind: HeldKind::Clone,
                            ready: matches!(clone.reading, LifecycleReading::Ready { .. }),
                            launch: clone.name,
                            home: clone.home,
                        }));
                        CheckoutSpec::Worktree(CheckoutWorktreeSpec {
                            repo_ref: repository_key.clone(),
                            env_ref: clone_env_ref.clone(),
                            r#ref: git_ref.clone().expect("repository checkout requires a convoy ref"),
                            base_ref: Some(convoy_repository.source_ref.clone()),
                            target_path: checkout_target_path,
                            clone_ref: clone_launch,
                        })
                    }
                    PlacementStrategy::CloneInVessel { .. } => CheckoutSpec::FreshClone(FreshCloneCheckoutSpec {
                        source_clone_ref: None,
                        repo_ref: repository_key.clone(),
                        env_ref: precreated_environment.clone().expect("fresh-clone strategy should precreate environment"),
                        r#ref: git_ref.clone().expect("repository checkout requires a convoy ref"),
                        base_ref: Some(convoy_repository.source_ref.clone()),
                        target_path: checkout_target_path,
                        url: convoy_repository.url.clone(),
                    }),
                }
            };
            // Held for the engine launch the convoy's generation became: the Checkout controller
            // releases it once that launch has ended. The convoy supplies its inputs (branch policy,
            // credentials) too. Until the engine admits it, its checkouts wait.
            let holder = flotilla_resources::convoy::engine::checkout_holder(&convoy);
            match self.checkouts()?.request(&checkout_name, &spec, Some(&holder)) {
                // Where its environment changed meanwhile, as one killed while it was set up ends, this
                // vessel holds that environment: its change plans the vessel again, on what it is now.
                Err(RequestError::Moved(moved)) => {
                    debug!(vessel = %obj.launch.name, checkout = %checkout_name, %moved, "a checkout's environment changed as it was requested");
                    waiting_for_checkouts.push(checkout_name);
                }
                Ok(_) => {
                    held.extend(self.checkouts()?.get(&checkout_name, None).map_err(ResourceError::other)?.as_ref().map(held_checkout));
                    waiting_for_checkouts.push(checkout_name);
                }
                // The engine has not admitted the convoy yet: its checkouts wait for it.
                Err(RequestError::Failed(error)) if error.contains(HOLDER_NOT_OPEN) => {
                    waiting_for_checkouts.push(format!("{checkout_name} ({error})"))
                }
                // The engine ended the convoy before its old record says so: the launch is
                // released by its requester, never failed.
                Err(RequestError::Failed(error)) if error.contains(HOLDER_ENDED) => {
                    debug!(vessel = %obj.launch.name, %error, "the vessel's convoy has ended; it waits for its release");
                    return Ok(VesselPrepared::none());
                }
                Err(RequestError::Failed(error)) => return Ok(VesselPrepared::failed(error)),
            }
        }
        if !waiting_for_checkouts.is_empty() {
            let checkout_label = if waiting_for_checkouts.len() == 1 { "checkout" } else { "checkouts" };
            return Ok(VesselPrepared::provisioning(
                &placement,
                placement_decision.clone(),
                format!("{checkout_label} {} to become ready", waiting_for_checkouts.join(", ")),
                &held,
            ));
        }
        let has_repositories = !repository_refs.is_empty();
        let workspace_root = if multi_repository {
            match &strategy {
                // A vessel's clones stay where they were made, whatever the layout
                // says now (a vessel cloned at its provider's root before #4165).
                PlacementStrategy::CloneInVessel { .. } => recorded_workspace_root(checkout_paths.values()).unwrap_or(workspace_root),
                _ => workspace_root,
            }
        } else if let Some(path) = checkout_paths.values().next() {
            path.clone()
        } else {
            shared_clone_root.clone().unwrap_or_default()
        };
        let resolved_environment_ref = match &strategy {
            PlacementStrategy::HostDirect { host_ref, .. } => {
                let env_name = host_direct_environment_name(host_ref);
                let Some(environment) = self.environment(&env_name)? else {
                    return Ok(VesselPrepared::failed(self.missing_host_local_environment(&env_name, host_ref)));
                };
                held.push(held_environment(&environment));
                let dependency = self.environment_dependency(obj, &environment).await?;
                if let Some(prepared) = dependency.unavailable {
                    return Ok(prepared);
                }
                if !dependency.ready {
                    return Ok(VesselPrepared::provisioning(
                        &placement,
                        placement_decision.clone(),
                        format!("environment {env_name} to become ready"),
                        &held,
                    ));
                }
                env_name
            }
            PlacementStrategy::HostCheckoutAndMount { host_ref, image, mount, .. } => {
                let mount_path = realisation_settings::DOCKER_WORKSPACE;
                let git_mounts = match self.contained_git_mounts(&contained_worktree_checkouts, *mount).await {
                    Ok(mounts) => mounts,
                    Err(ResourceError::Invalid { message }) => return Ok(VesselPrepared::failed(message)),
                    Err(error) => return Err(error),
                };
                let env_name = self.own_environment_name(obj)?;
                match self.environment(&env_name)? {
                    Some(existing) => {
                        held.push(held_environment(&existing));
                        // Mounts cannot change in place. Refuse a stale grant set until the
                        // environment is explicitly recreated.
                        let existing_mounts = match (&existing.spec.docker, &existing.spec.cloud_sandbox) {
                            (Some(docker), _) => docker.mounts.as_slice(),
                            (None, Some(drydock)) => drydock.mounts.as_slice(),
                            (None, None) => &[],
                        };
                        let existing_git_mounts =
                            existing_mounts.iter().filter(|mount| mount.target_path != mount_path).cloned().collect::<Vec<_>>();
                        if !git_mounts_match(&existing_git_mounts, &git_mounts) {
                            // Recreation is derived where the vessel is read; it waits here.
                            return Ok(VesselPrepared::provisioning(
                                &placement,
                                placement_decision.clone(),
                                format!(
                                    "environment {env_name} Git checkout membership or protection mounts changed; \
                                     stop crews and recreate the environment before launching crews"
                                ),
                                &held,
                            ));
                        }

                        let dependency = self.environment_dependency(obj, &existing).await?;
                        if let Some(prepared) = dependency.unavailable {
                            return Ok(prepared);
                        }
                        if !dependency.ready {
                            let waiting_for = dependency.waiting.unwrap_or_else(|| format!("environment {env_name} to become ready"));
                            return Ok(VesselPrepared::provisioning(&placement, placement_decision.clone(), waiting_for, &held));
                        }
                        if let Err(message) = image_shown(&existing) {
                            return Ok(VesselPrepared::failed(message));
                        }
                    }
                    None => {
                        let mut env = enabling_env(&required_adapters);
                        if let Err(message) = configure_contained_tracking(&mut env, &contained_branches) {
                            return Ok(VesselPrepared::failed(message));
                        }
                        let spec = match mount {
                            CheckoutMount::Docker => {
                                let mut mounts = has_repositories
                                    .then(|| EnvironmentMount {
                                        source_path: workspace_root.clone(),
                                        target_path: mount_path.to_owned(),
                                        mode: EnvironmentMountMode::Rw,
                                    })
                                    .into_iter()
                                    .collect::<Vec<_>>();
                                // Preserve absolute host paths in both mount domains so
                                // .git pointers and host registration backlinks remain valid.
                                mounts.extend(git_mounts);
                                let (image_ref, image_build_ref) = match environment_image(image) {
                                    Ok(image) => image,
                                    Err(message) => return Ok(VesselPrepared::failed(message)),
                                };
                                EnvironmentSpec {
                                    cloud_sandbox: None,
                                    provider_address: Some(
                                        flotilla_address::Address::root(flotilla_address::Kind::Host, host_ref)
                                            .and_then(|place| {
                                                place.child(
                                                    flotilla_address::Kind::Provider,
                                                    environment_provider_labels(&placement)
                                                        .get(ENVIRONMENT_PROVIDER_INSTANCE_LABEL)
                                                        .map(String::as_str)
                                                        .unwrap_or("docker"),
                                                )
                                            })
                                            .map_err(|error| ResourceError::other(error.to_string()))?,
                                    ),
                                    host_direct: None,
                                    docker: Some(DockerEnvironmentSpec {
                                        image_build_ref,
                                        host_ref: host_ref.clone(),
                                        image: image_ref.clone(),
                                        declared_agent_adapters: declared_agent_adapters.clone(),
                                        required_agent_adapters: required_adapters.clone(),
                                        pull_policy: realisation_settings::DOCKER_PULL_POLICY,
                                        mounts,
                                        // The crew's skills and credential grants are composed at
                                        // launch ([`launch_env`]), never stored.
                                        env,
                                        devices: Vec::new(),
                                    }),
                                }
                            }
                            CheckoutMount::Drydock => {
                                let user = match self.checkouts_owner(&contained_worktree_checkouts).await {
                                    Ok(user) => user,
                                    Err(ResourceError::Invalid { message }) => return Ok(VesselPrepared::failed(message)),
                                    Err(error) => return Err(error),
                                };
                                // The workspace and any checkout outside it, each at its own path.
                                let at_own_path = |path: &String| EnvironmentMount {
                                    source_path: path.clone(),
                                    target_path: path.clone(),
                                    mode: EnvironmentMountMode::Rw,
                                };
                                let mut mounts = has_repositories.then(|| at_own_path(&workspace_root)).into_iter().collect::<Vec<_>>();
                                mounts.extend(
                                    contained_worktree_checkouts
                                        .iter()
                                        .map(|(_, _, path)| path)
                                        .filter(|path| !std::path::Path::new(path).starts_with(&workspace_root))
                                        .map(at_own_path),
                                );
                                mounts.extend(git_mounts);
                                let mut spec = match cloud_environment_spec(&placement, image, probe_needs(requirement), &required_adapters)
                                {
                                    Ok(spec) => spec,
                                    Err(message) => return Ok(VesselPrepared::failed(message)),
                                };
                                let drydock = spec.cloud_sandbox.as_mut().expect("a drydock spec");
                                drydock.env = env;
                                drydock.mounts = mounts;
                                drydock.user = user;
                                spec
                            }
                        };
                        let waiting_for = self
                            .request_environment(obj, &env_name, &spec)?
                            .unwrap_or_else(|| format!("environment {env_name} to become ready"));
                        held.extend(self.environment(&env_name)?.as_ref().map(held_environment));
                        return Ok(VesselPrepared::provisioning(&placement, placement_decision.clone(), waiting_for, &held));
                    }
                };
                env_name
            }
            PlacementStrategy::CloneInVessel { .. } => precreated_environment.expect("a cloning strategy resolves its environment first"),
        };
        let terminal_cwd = strategy.terminal_cwd(&workspace_root, has_repositories);
        let issue_repository_refs = convoy.launch.issues().map(|issue| issue.repository_ref.as_ref()).collect::<Vec<_>>();
        let copy_to_all_repositories = issue_repository_refs.iter().any(|repository_ref| repository_ref.is_none());
        let brief_copies = checkout_paths
            .iter()
            .filter(|(repo_ref, _)| {
                copy_to_all_repositories
                    || issue_repository_refs.is_empty()
                    || issue_repository_refs.iter().flatten().any(|relevant| *relevant == *repo_ref)
            })
            .map(|(repo_ref, path)| match &strategy {
                PlacementStrategy::HostCheckoutAndMount { mount: CheckoutMount::Docker, .. } => {
                    let mount_path = realisation_settings::DOCKER_WORKSPACE;
                    if multi_repository {
                        format!("{}/{}", mount_path.trim_end_matches('/'), workspace_slugs[repo_ref])
                    } else {
                        mount_path.to_owned()
                    }
                }
                PlacementStrategy::HostDirect { .. }
                | PlacementStrategy::HostCheckoutAndMount { mount: CheckoutMount::Drydock, .. }
                | PlacementStrategy::CloneInVessel { .. } => path.clone(),
            })
            .collect::<Vec<_>>();

        let seating = Seating {
            requirement: requirement.clone(),
            convoy,
            environment: resolved_environment_ref.clone(),
            pool: strategy.pool().to_owned(),
            terminal_cwd,
            brief_copies,
            checkout_paths: checkout_paths.into_values().collect(),
            repository_refs,
            fork_stance,
            placement_decision,
        };
        Ok(VesselPrepared { patch: PlannedPatch::Ready { environment_ref: resolved_environment_ref, seating: Box::new(seating) }, held })
    }
}

#[async_trait::async_trait]
impl VesselPlanner for VesselPlanning {
    /// Launch `launch` at this home as its pass finds it: what it holds, and whether it is realised
    /// in its environment. A ready launch is checked for a crew that cannot be seated, which breaks
    /// it; once realised, its crews are seated ([`seats`]), and their sessions are holdings too.
    async fn plan(&self, launch: &str) -> Result<VesselPlan, String> {
        let reads = self.lifecycle_reads.as_ref();
        let not_held = || format!("vessel launch {launch} is not held here");
        let record = reads.vessels()?.find(launch)?.ok_or_else(not_held)?;
        let convoy = self.convoy(&record)?;
        let obj = vessel_reads::of_launches(reads, vec![record], &convoy)?.pop().ok_or_else(not_held)?;
        let realised_in = obj.launch.environment().map(str::to_owned);
        let prepared = self.prepare_plan(&obj, convoy).await.map_err(|error| error.to_string())?;
        Ok(match prepared.patch {
            // Its convoy has ended, or placed it elsewhere: its requester releases it.
            PlannedPatch::None => VesselPlan::Waiting { reason: "its release".into(), held: prepared.held, realised_in },
            PlannedPatch::Waiting { reason } => {
                debug!(vessel = %launch, %reason, "vessel waiting");
                VesselPlan::Waiting { reason, held: prepared.held, realised_in }
            }
            PlannedPatch::Ready { environment_ref, seating } => {
                // Each home seats its own realised launches' crews; before that, it only reads
                // whether they could be seated.
                let mut held = prepared.held;
                let seated = self.seat(&obj, &seating, realised_in.is_some(), &mut held).await.map_err(|error| error.to_string())?;
                match seated {
                    seats::Seated::Failed(cause) => VesselPlan::Failed { cause, retryable: false },
                    seats::Seated::Waiting(reason) => {
                        debug!(vessel = %launch, %reason, "crew waiting");
                        VesselPlan::Ready { environment: environment_ref, held }
                    }
                    seats::Seated::All => VesselPlan::Ready { environment: environment_ref, held },
                }
            }
            PlannedPatch::Lost { environment, message } => VesselPlan::Lost { environment, reason: message },
            PlannedPatch::Failed { message, retryable } => VesselPlan::Failed { cause: message, retryable },
        })
    }
}

/// Why a vessel is replaced when `what` could not be made in it, for a `cause` that may pass.
fn not_made(what: &str, cause: &str) -> String {
    format!("{what} could not be made: {cause}; its next launch replaces it")
}

/// What `environment` means for a vessel whose checkouts still present are at `retained`.
fn environment_dependency(environment: &EnvironmentRecord, retained: &[String]) -> EnvironmentDependency {
    let reading = &environment.reading;
    let unavailable = match reading {
        LifecycleReading::Exhausted { cause, may_pass: true } | LifecycleReading::GaveUp { cause, may_pass: true } => {
            let message = not_made(&format!("environment {}", environment.name), cause);
            Some(VesselPrepared { patch: PlannedPatch::Lost { environment: environment.name.clone(), message }, held: Vec::new() })
        }
        LifecycleReading::Failed { reason: cause } | LifecycleReading::Exhausted { cause, .. } | LifecycleReading::GaveUp { cause, .. } => {
            Some(VesselPrepared::failed(cause.clone()))
        }
        // Lost is recoverable: its cause, as the backing reported it, and where the work is.
        LifecycleReading::Lost { reason } => {
            let cause = reason.clone().unwrap_or_else(|| format!("environment {} disappeared", environment.name));
            let mut message = format!("lost: {cause}; its next launch replaces it");
            if !retained.is_empty() {
                message = format!("{message}; recover work from retained checkout(s): {}", retained.join(", "));
            }
            Some(VesselPrepared { patch: PlannedPatch::Lost { environment: environment.name.clone(), message }, held: Vec::new() })
        }
        LifecycleReading::Released => Some(VesselPrepared {
            patch: PlannedPatch::Lost {
                environment: environment.name.clone(),
                message: format!("environment {} {}", environment.name, reading.reason().unwrap_or_default()),
            },
            held: Vec::new(),
        }),
        _ => None,
    };
    EnvironmentDependency { ready: matches!(reading, LifecycleReading::Ready { .. }), waiting: reading.reason(), unavailable }
}

/// Whether a ready environment shows the image it was made from, as readers of its vessel take it.
fn image_shown(environment: &EnvironmentRecord) -> Result<(), String> {
    let launch = environment.launch.as_ref().ok_or_else(|| format!("environment {} awaiting image observations", environment.name))?;
    launch.image_ref.as_ref().ok_or_else(|| format!("environment {} is missing its image ref", environment.name))?;
    launch.local_image_id.as_ref().ok_or_else(|| format!("environment {} is missing its image digest", environment.name))?;
    Ok(())
}

/// Git's ordinary upstream writes target the common config, even with
/// extensions.worktreeConfig. Supply branch tracking at process scope instead:
/// plain push publishes the current branch and pull follows that same branch.
/// This leaves the host-owned remotes, hooks, and config overlays untouched and
/// does not enable an extension that would make vessel-writable files host config.
fn configure_contained_tracking(env: &mut BTreeMap<String, String>, branches: &BTreeSet<String>) -> Result<(), String> {
    if branches.is_empty() {
        return Ok(());
    }
    let mut count = env
        .get("GIT_CONFIG_COUNT")
        .map_or(Ok(0), |value| value.parse::<usize>())
        .map_err(|_| "invalid GIT_CONFIG_COUNT in contained vessel environment".to_string())?;
    let mut settings = vec![("push.default".to_string(), "current".to_string())];
    for branch in branches {
        settings.push((format!("branch.{branch}.remote"), "origin".to_string()));
        settings.push((format!("branch.{branch}.merge"), format!("refs/heads/{branch}")));
    }
    for (key, value) in settings {
        let next = count.checked_add(1).ok_or("GIT_CONFIG_COUNT overflow in contained vessel environment")?;
        env.insert(format!("GIT_CONFIG_KEY_{count}"), key);
        env.insert(format!("GIT_CONFIG_VALUE_{count}"), value);
        count = next;
    }
    env.insert("GIT_CONFIG_COUNT".to_string(), count.to_string());
    Ok(())
}

/// What a vessel's environment is launched with beyond its stored recipe: its agent crews' skills
/// and its credential grants, from its convoy's frozen requirement. Never stored (#3719 ruling 5).
pub fn launch_env(requirement: &flotilla_resources::VesselRequirement) -> BTreeMap<String, String> {
    let skills = requirement
        .crew
        .iter()
        .filter(|crew| matches!(crew.source, CrewSource::Agent { .. }))
        .map(|crew| (&crew.role, &crew.skills.selected))
        .collect::<BTreeMap<_, _>>();
    let env = BTreeMap::from([(
        flotilla_resources::CREW_SKILLS_ENV.to_string(),
        serde_json::to_string(&skills).expect("serialize resolved skills"),
    )]);
    environment_with_credentials(env, &requirement.credential_refs, &requirement.credential_scopes, &requirement.credential_permissions)
}

/// The launch env of vessel `vessel`'s environment ([`launch_env`]), read from its convoy's
/// frozen requirement.
pub fn vessel_launch_env(reads: &dyn LifecycleReads, vessel: &str) -> Result<BTreeMap<String, String>, String> {
    Ok(launch_env(&vessel_reads::requirement(reads, vessel)?))
}

fn environment_with_credentials(
    mut env: BTreeMap<String, String>,
    credentials: &std::collections::BTreeSet<String>,
    scopes: &BTreeMap<String, BTreeSet<flotilla_resources::RepositoryKey>>,
    permissions: &BTreeMap<String, BTreeMap<String, String>>,
) -> BTreeMap<String, String> {
    if !credentials.is_empty() {
        env.insert(CREDENTIAL_REFS_ENV.to_string(), serde_json::to_string(credentials).expect("credential names serialize"));
    }
    if !scopes.is_empty() {
        env.insert(CREDENTIAL_SCOPES_ENV.to_string(), serde_json::to_string(scopes).expect("credential scopes serialize"));
    }
    if !permissions.is_empty() {
        env.insert(CREDENTIAL_PERMISSIONS_ENV.to_string(), serde_json::to_string(permissions).expect("credential permissions serialize"));
    }
    env
}

fn placement_strategy(spec: &FulfilmentKindSpec) -> PlacementStrategy {
    let (host_ref, pool) = (spec.host_ref.clone(), spec.pool.clone());
    match &spec.realisation {
        FulfilmentRealisation::HostDirect => PlacementStrategy::HostDirect { host_ref, pool },
        FulfilmentRealisation::DockerPerVessel { image } => {
            PlacementStrategy::HostCheckoutAndMount { host_ref, pool, image: image.clone(), mount: CheckoutMount::Docker }
        }
        // The guest's root comes from the frozen decision. A retired kind's vessel fails on its
        // missing provider instead.
        FulfilmentRealisation::Drydock { image, .. } => {
            PlacementStrategy::CloneInVessel { host_ref: String::new(), pool, image: image.clone(), clone_path: String::new() }
        }
        FulfilmentRealisation::RetiredCloudSandbox => {
            PlacementStrategy::CloneInVessel { host_ref: String::new(), pool, image: None, clone_path: String::new() }
        }
    }
}

fn legible_waiting_for(mut waiting_for: String, placement_decision: Option<&PlacementDecision>) -> String {
    if let Some(decision) = placement_decision {
        let target_environment = host_direct_environment_name(decision.target_host.reference.as_str());
        let display_environment = host_direct_environment_name(&decision.target_host.display_name);
        waiting_for = waiting_for.replace(&target_environment, &display_environment);
    }
    waiting_for
}

/// What woke [`ConvoyVesselWake`].
enum ConvoyWoken {
    /// Convoy `0` changed what its vessels plan on: they plan again.
    Convoy(String),
    /// A brief artifact of convoy `0` was written, or one of its crews' account bindings changed:
    /// its vessels plan, and seat their crews, again. Admission writes both before the convoy, when
    /// nothing waits for them: the vessels it then requests plan once they are made.
    Beside(String),
    /// A launch, or a record it is read with (a vessel launch of its
    /// works, a session of its crews), changed: read to judge whether what its vessels' plans read
    /// of it moved.
    Launch(Composed),
    /// What changed is unknown: every vessel plans again.
    Every,
}

/// A record a convoy is read from, as a change names it.
enum Composed {
    Convoy { name: String, home: String },
    Vessel { name: String, home: String },
    Session { name: String, home: String },
}

/// What a vessel's plan reads of its convoy to decide what to do next: what admission froze
/// for it, its phase, and each work's and crew's phase. A change of
/// anything else, such as a promise, a stall reading or a note, gives no vessel plan anything
/// new; a brief written when a crew starts reads the convoy as it is then.
#[derive(Debug, PartialEq)]
struct PlanningFacts {
    admission: Option<Arc<AdmissionDocument>>,
    phase: flotilla_resources::ConvoyPhase,
    work: BTreeMap<String, flotilla_resources::WorkPhase>,
    crew: BTreeMap<String, BTreeMap<String, flotilla_resources::CrewWorkPhase>>,
}

impl PlanningFacts {
    fn of(convoy: ConvoyRead) -> Box<Self> {
        let crew = convoy.crew.into_iter().map(|(work, crew)| (work, crew.into_iter().map(|(role, state)| (role, state.phase)).collect()));
        Box::new(PlanningFacts {
            admission: convoy.launch.admission,
            phase: convoy.phase,
            work: convoy.work.into_iter().map(|(work, state)| (work, state.phase)).collect(),
            crew: crew.collect(),
        })
    }
}

/// Wakes a convoy's vessel launches at this home when what their planning reads beside the
/// engine's records changes: the convoy (its snapshot, placement and phase, read from its launch,
/// its works' vessel launches and its crews' sessions), its crews' account bindings, and, for
/// seating their crews, the brief artifacts a crew waits for (#3108). It follows the engine's
/// changes of each and reads what changed by key. Its wakes are the Vessel controller's rechecks;
/// it sets no timers.
#[derive(Clone)]
pub struct ConvoyVesselWake {
    reads: Arc<dyn LifecycleReads>,
    artifacts: Arc<dyn ArtifactChanges>,
    accounts: Arc<dyn AccountRecords>,
}

/// A change broadcast as wakes: each change mapped by `named`, and a lag or rescan as every
/// vessel. The channel closes only with its store.
fn broadcast_wakes<T: Clone + Send + 'static>(
    receiver: tokio::sync::broadcast::Receiver<T>,
    named: impl Fn(T) -> Option<ConvoyWoken> + Clone + Send + Sync + 'static,
) -> futures::stream::BoxStream<'static, ConvoyWoken> {
    use futures::StreamExt;
    futures::stream::unfold(Some(receiver), move |receiver| {
        let named = named.clone();
        async move {
            let mut receiver = receiver?;
            loop {
                match receiver.recv().await {
                    Ok(change) => match named(change) {
                        Some(woken) => return Some((woken, Some(receiver))),
                        None => continue,
                    },
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => return Some((ConvoyWoken::Every, Some(receiver))),
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        }
    })
    .boxed()
}

impl ConvoyVesselWake {
    pub fn new(reads: Arc<dyn LifecycleReads>, artifacts: Arc<dyn ArtifactChanges>, accounts: Arc<dyn AccountRecords>) -> Self {
        Self { reads, artifacts, accounts }
    }

    /// Every source of wakes, merged. A source that fails to read a change reads it again at its
    /// store's next commit, so none ends while its store is open.
    async fn woken(&self, namespace: &str) -> Result<futures::stream::BoxStream<'static, ConvoyWoken>, ResourceError> {
        use flotilla_resources::lifecycle_reads::RecordChange;
        use futures::StreamExt;

        let records = self.reads.convoys().map_err(ResourceError::other)?;
        // This home's notes on its launches are part of what they read as, and are logged nowhere.
        let here = records.home().to_owned();
        let notes = broadcast_wakes(records.memory().subscribe(), move |name| {
            Some(ConvoyWoken::Launch(Composed::Convoy { name, home: here.clone() }))
        });
        let convoys = broadcast_wakes(records.changes(), |change| {
            Some(match change {
                RecordChange::Changed { name, home } => ConvoyWoken::Launch(Composed::Convoy { name, home }),
                RecordChange::Rescanned => ConvoyWoken::Every,
            })
        });
        let vessels = broadcast_wakes(self.reads.vessels().map_err(ResourceError::other)?.changes(), |change| {
            Some(match change {
                RecordChange::Changed { name, home } => ConvoyWoken::Launch(Composed::Vessel { name, home }),
                RecordChange::Rescanned => ConvoyWoken::Every,
            })
        });
        let sessions = crew_sessions::changes(self.reads.as_ref())
            .map_err(ResourceError::other)?
            .map(|change| match change {
                RecordChange::Changed { name, home } => ConvoyWoken::Launch(Composed::Session { name, home }),
                RecordChange::Rescanned => ConvoyWoken::Every,
            })
            .boxed();
        // An artifact wakes the vessels of the convoy it belongs to: a crew's brief it waits for.
        let artifacts = self
            .artifacts
            .changes()
            .map_err(ResourceError::other)?
            .filter_map(|change| async move {
                match change {
                    Ok(ArtifactChange::Convoy(convoy)) => Some(ConvoyWoken::Beside(convoy)),
                    Ok(ArtifactChange::Rescanned) => Some(ConvoyWoken::Every),
                    Err(error) => {
                        warn!(%error, "the vessels' brief artifacts could not be read");
                        None
                    }
                }
            })
            .boxed();
        let accounts = self
            .accounts
            .changes(namespace)
            .await
            .map_err(ResourceError::other)?
            .filter_map(|change| async move {
                match change {
                    Ok(AccountChange::Binding { convoy, .. } | AccountChange::Provision { convoy, .. }) => convoy.map(ConvoyWoken::Beside),
                    // A reported limit is recorded on a binding, whose change wakes the vessel.
                    Ok(AccountChange::Limit { .. }) => None,
                    Err(error) => {
                        warn!(%error, "the vessels' account bindings could not be read");
                        None
                    }
                }
            })
            .boxed();
        Ok(futures::stream::select_all([convoys, notes, vessels, sessions, artifacts, accounts]).boxed())
    }

    /// The convoy, and what its vessels' plans read of it now, that changed record `composed`
    /// names; none when it names no convoy, and no facts when the convoy is gone or has no live
    /// launch here.
    async fn planning(&self, composed: Composed) -> Result<Option<(String, Option<Box<PlanningFacts>>)>, String> {
        let reads = Arc::clone(&self.reads);
        tokio::task::spawn_blocking(carry(move || {
            let (convoy, home) = match composed {
                Composed::Convoy { name, home } => (name, home),
                Composed::Vessel { name, home } => match reads.vessels()?.get(&name, Some(&home))? {
                    Some(vessel) => (vessel.convoy, vessel.convoy_home),
                    None => return Ok(None),
                },
                Composed::Session { name, home } => {
                    let launch = crew_sessions::launch(reads.as_ref(), &name, Some(&home))?;
                    let Some(vessel) = launch.as_ref().and_then(CrewLaunch::vessel) else { return Ok(None) };
                    match reads.vessels()?.get(vessel, Some(&home))? {
                        Some(vessel) => (vessel.convoy, vessel.convoy_home),
                        None => return Ok(None),
                    }
                }
            };
            // Nothing here plans for a convoy with no live launch here, whatever it reads as.
            let vessels = reads.vessels()?;
            let serves = |vessel: &VesselRecord| vessel.home == vessels.home() && !vessel.reading.ended();
            if !vessels.of_convoy(&convoy)?.iter().any(serves) {
                return Ok(Some((convoy, None)));
            }
            let read = convoy_reads::named(reads.as_ref(), &convoy, Some(&home))?;
            if let Some(launch) = read.unreadable.first() {
                return Err(format!("convoy {convoy} at {home} cannot be read: {}", launch.reason));
            }
            Ok(Some((convoy, read.convoys.into_iter().next().map(PlanningFacts::of))))
        }))
        .await
        .map_err(|error| error.to_string())?
    }

    /// This home's live vessel launches `woken` names.
    async fn launches(&self, woken: &ConvoyWoken) -> Result<Vec<String>, String> {
        let reads = Arc::clone(&self.reads);
        let (convoy, beside) = match woken {
            ConvoyWoken::Convoy(convoy) => (Some(convoy.clone()), false),
            ConvoyWoken::Beside(convoy) => (Some(convoy.clone()), true),
            ConvoyWoken::Launch(_) | ConvoyWoken::Every => (None, false),
        };
        tokio::task::spawn_blocking(carry(move || {
            let vessels = reads.vessels()?;
            // One that does not read is held: only a name no home holds has no vessels yet.
            if let Some(convoy) = convoy.as_ref().filter(|_| beside) {
                if matches!(reads.convoys()?.over(convoy), Ok(None)) {
                    return Ok(Vec::new());
                }
            }
            let here = vessels.home().to_owned();
            let records = match &convoy {
                Some(convoy) => vessels.of_convoy(convoy)?,
                // One that does not read is not planned; the others are.
                None => vessels.every()?,
            };
            Ok(records.into_iter().filter(|record| record.home == here && !record.reading.ended()).collect::<Vec<_>>())
        }))
        .await
        .map_err(|error| error.to_string())?
        .map(|records: Vec<VesselRecord>| records.into_iter().map(|record| record.name).collect())
    }

    /// Whether convoy `name`'s change gives its vessels' plans anything new: what they read of it
    /// moved since it last did. `facts` is the convoy as the change read it, none once deleted.
    fn moved(seen: &mut BTreeMap<String, Box<PlanningFacts>>, name: &str, facts: Option<Box<PlanningFacts>>) -> bool {
        match facts {
            Some(facts) if seen.get(name) == Some(&facts) => false,
            Some(facts) => {
                seen.insert(name.to_owned(), facts);
                true
            }
            None => {
                seen.remove(name);
                true
            }
        }
    }

    /// Names to the Vessel controller each launch to plan again, until it stops listening or the
    /// stores close. Wakes that cannot be followed at all stop the rechecks, with the reason.
    pub async fn recheck(self, namespace: String, rechecks: tokio::sync::mpsc::Sender<String>) {
        use futures::StreamExt;

        // What each convoy's vessels last planned on, as the wakes read it.
        let mut seen: BTreeMap<String, Box<PlanningFacts>> = BTreeMap::new();
        let mut woken = match self.woken(&namespace).await {
            Ok(woken) => woken,
            Err(error) => {
                error!(%error, "the vessel rechecks could not follow their convoys; vessels plan only on their own records' changes");
                return;
            }
        };
        while let Some(woken) = woken.next().await {
            let (woken, moved) = match woken {
                ConvoyWoken::Launch(composed) => match self.planning(composed).await {
                    Ok(Some((name, facts))) => {
                        let moved = Self::moved(&mut seen, &name, facts);
                        (ConvoyWoken::Convoy(name), moved)
                    }
                    Ok(None) => continue,
                    Err(error) => {
                        warn!(%error, "a changed convoy could not be read; every vessel plans again");
                        seen.clear();
                        (ConvoyWoken::Every, true)
                    }
                },
                ConvoyWoken::Every => {
                    seen.clear();
                    (ConvoyWoken::Every, true)
                }
                woken @ (ConvoyWoken::Convoy(_) | ConvoyWoken::Beside(_)) => (woken, true),
            };
            if !moved {
                continue;
            }
            match self.launches(&woken).await {
                Ok(launches) => {
                    for launch in launches {
                        if rechecks.send(launch).await.is_err() {
                            return;
                        }
                    }
                }
                Err(error) => warn!(%error, "the vessel rechecks could not read this home's launches"),
            }
        }
    }
}

fn checkout_target_path(repo_default_dir: &str, convoy_slug: &str, repo_slug: &str, branch_slug: &str) -> String {
    format!("{}/{}/{}.{}", repo_default_dir.trim_end_matches('/'), convoy_slug, repo_slug, branch_slug)
}

/// A cloud sandbox is provisioned by its own provider instance from typed
/// inputs alone: no Docker spec, and nothing smuggled through its env (#3981).
/// The variables that enable the crew's adapters in its vessel, as each place's discovery reads them.
fn enabling_env(required_adapters: &BTreeSet<String>) -> BTreeMap<String, String> {
    required_adapters
        .iter()
        .filter_map(|adapter| adapter_enabling_env(adapter))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

/// The capability needs of `requirement`'s crews that only a probe in the guest can answer.
fn probe_needs(requirement: &flotilla_resources::VesselRequirement) -> BTreeSet<flotilla_resources::CapabilityNeed> {
    requirement.crew.iter().flat_map(|crew| &crew.needs).filter(|need| need.requires_guest_probe()).cloned().collect()
}

fn cloud_environment_spec(
    placement: &Placement,
    image: &Option<PlacementImageSource>,
    probe_needs: BTreeSet<flotilla_resources::CapabilityNeed>,
    required_adapters: &BTreeSet<String>,
) -> Result<EnvironmentSpec, String> {
    let instance = placement
        .instance
        .as_ref()
        .ok_or_else(|| format!("drydock placement {} names no provider instance", placement.kind.metadata.name))?;
    let address = flotilla_address::Address::root(flotilla_address::Kind::Account, instance)
        .and_then(|account| account.child(flotilla_address::Kind::Provider, instance))
        .map_err(|error| error.to_string())?;
    let FulfilmentRealisation::Drydock { size, .. } = &placement.kind.spec.realisation else {
        return Err(format!("placement {} is not a drydock kind", placement.kind.metadata.name));
    };
    let size = size.clone();
    let (image, image_build_ref) = environment_image(image)?;
    Ok(EnvironmentSpec {
        provider_address: Some(address),
        cloud_sandbox: Some(flotilla_resources::CloudSandboxEnvironmentSpec {
            devices: Vec::new(),
            image,
            image_build_ref,
            size,
            lifetime_cap_seconds: None,
            probe_needs,
            env: enabling_env(required_adapters),
            mounts: Vec::new(),
            user: None,
            capture: placement.capture.clone(),
        }),
        ..EnvironmentSpec::default()
    })
}

/// The directory a vessel's recorded checkouts sit side by side in, when they
/// all share one; otherwise the layout's own root stands.
fn recorded_workspace_root<'a>(paths: impl IntoIterator<Item = &'a String>) -> Option<String> {
    let mut parents = paths.into_iter().map(|path| std::path::Path::new(path).parent());
    let first = parents.next()??;
    parents.all(|parent| parent == Some(first)).then(|| first.to_string_lossy().into_owned())
}

/// Where a vessel clones below its provider's workspace root: a directory of
/// its own, since where vessels share one filesystem (drydock's `local`) the
/// root is theirs together.
fn vessel_clone_path(workspace_root: &str, vessel: &str) -> String {
    format!("{}/{vessel}", workspace_root.trim_end_matches('/'))
}

fn environment_provider_labels(placement: &Placement) -> BTreeMap<String, String> {
    placement.instance.iter().map(|instance| (ENVIRONMENT_PROVIDER_INSTANCE_LABEL.into(), instance.clone())).collect()
}

impl PlacementStrategy {
    fn host_ref(&self) -> &str {
        match self {
            Self::HostDirect { host_ref, .. } | Self::HostCheckoutAndMount { host_ref, .. } | Self::CloneInVessel { host_ref, .. } => {
                host_ref
            }
        }
    }

    fn pool(&self) -> &str {
        match self {
            Self::HostDirect { pool, .. } | Self::HostCheckoutAndMount { pool, .. } | Self::CloneInVessel { pool, .. } => pool,
        }
    }

    fn needs_shared_clone(&self) -> bool {
        !matches!(self, Self::CloneInVessel { .. })
    }

    fn terminal_cwd(&self, workspace_root: &str, has_repositories: bool) -> String {
        match self {
            Self::HostDirect { .. } | Self::HostCheckoutAndMount { mount: CheckoutMount::Drydock, .. } => workspace_root.to_string(),
            Self::HostCheckoutAndMount { mount: CheckoutMount::Docker, .. } => realisation_settings::DOCKER_WORKSPACE.to_string(),
            // Where the vessel's checkouts are recorded: one checkout's path, or several's parent.
            Self::CloneInVessel { .. } if has_repositories => workspace_root.to_string(),
            // Where they would be: a directory of its own, which its launch makes.
            Self::CloneInVessel { clone_path, .. } => clone_path.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, BTreeSet},
        sync::Arc,
    };

    use flotilla_protocol::{PlacementDecision, PlacementTargetHost};
    use flotilla_provisioning_testkit::EngineReads;
    use flotilla_resources::{
        vessel_reads, vessel_records::VesselLaunchRequest, ConvoySpec, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation,
        ResourceError, PLACEMENT_SNAPSHOT_KIND, PREPARED_SNAPSHOT_LABEL,
    };

    use flotilla_resources::checkout_path::{checkout_name, checkout_placement_scope};

    use super::{
        configure_contained_tracking, environment_provider_labels, environment_with_credentials, legible_waiting_for, placement_strategy,
        CheckoutMount, PlacementStrategy, VesselPlanning,
    };

    /// A planner over `engine`'s kinds in `namespace`, as the composition root hands them.
    fn planning(engine: &EngineReads, namespace: &str) -> VesselPlanning {
        let reads = super::VesselPlanningReads {
            repositories: engine.keyed(),
            kinds: engine.keyed(),
            artifacts: engine.keyed(),
            cascade: flotilla_store::CascadeCatalog {
                projects: engine.listed(),
                designations: engine.keyed(),
                crew_defaults: engine.listed(),
            },
            place: super::PlaceReads { credentials: engine.keyed(), forges: Arc::clone(&engine.ports.forges) },
        };
        VesselPlanning::new(
            reads,
            namespace,
            Arc::clone(&engine.ports.accounts),
            flotilla_agent::account_access::AccountDeclarations::of(flotilla_agent::adapter::PROBED_HARNESSES),
            Arc::clone(&engine.ports.repositories),
        )
    }

    // #2682: deduplicate shared parents, retain every own-admin overlay, and
    // refuse invalid/unavailable metadata instead of granting writable siblings.
    #[tokio::test(start_paused = true)]
    async fn contained_mounts_cover_empty_duplicate_and_invalid_metadata() {
        use flotilla_resources::{CheckoutSpec, CheckoutWorktreeSpec, CloneSpec, EnvironmentMountMode, RepositoryKey};
        use flotilla_vcs::vcs::WorktreeMetadata;
        struct Metadata(Result<WorktreeMetadata, String>);
        // VCS process boundary fake; stores and mount planning are real.
        #[async_trait::async_trait]
        impl super::WorktreeMetadataResolver for Metadata {
            async fn worktree_metadata(&self, _env_ref: &str, _target: &str) -> Result<WorktreeMetadata, String> {
                self.0.clone()
            }
            async fn owner(&self, _env_ref: &str, _target: &str) -> Result<flotilla_resources::EnvironmentUser, String> {
                Err("contained mounts read no owner".into())
            }
        }
        let namespace = "test-mounts";
        let engine = EngineReads::open_in("home", namespace);
        let repo_ref = RepositoryKey("test-repo".into());
        let clones = flotilla_provisioning_testkit::CloneFixture::default();
        clones.put_named(
            "clone",
            &CloneSpec {
                repo_ref: repo_ref.clone(),
                url: "https://example.com/repo".into(),
                env_ref: "host".into(),
                path: "/clone".into(),
            },
        );
        // The engine holds the worktree, beside its clone.
        let checkouts = flotilla_provisioning_testkit::CheckoutFixture::over("home", Arc::clone(&clones.store)).serving(
            Arc::clone(&flotilla_provisioning_testkit::EnvironmentFixture::over("home", Arc::clone(&clones.store)).environments) as _,
            Arc::clone(&clones.clones) as _,
        );
        let spec = CheckoutSpec::Worktree(CheckoutWorktreeSpec {
            repo_ref,
            env_ref: "host".into(),
            r#ref: "branch".into(),
            base_ref: None,
            target_path: "/own".into(),
            clone_ref: "clone".into(),
        });
        checkouts.put_ready("own", &spec, None);
        let valid = WorktreeMetadata { common_dir: "/clone/.git".into(), admin_dir: "/clone/.git/worktrees/actual".into() };
        let reconciler = planning(&engine, namespace)
            .with_lifecycle_reads(checkouts.reads.clone())
            .with_worktree_metadata(Arc::new(Metadata(Ok(valid.clone()))));
        assert!(reconciler.contained_git_mounts(&[], CheckoutMount::Docker).await.expect("empty").is_empty());
        let own = ("own".to_string(), spec, "/own".to_string());
        let one = reconciler.contained_git_mounts(std::slice::from_ref(&own), CheckoutMount::Docker).await.expect("own mounts");
        let repeated = reconciler.contained_git_mounts(&[own.clone(), own.clone()], CheckoutMount::Docker).await.expect("duplicate");
        assert_eq!(one, repeated, "duplicate checkout membership must not duplicate grants");
        assert_eq!(one.len(), 5);
        assert_eq!(one[3].source_path, "/clone/.git/worktrees");
        assert_eq!(one[3].mode, EnvironmentMountMode::Ro);
        assert_eq!(one[4].source_path, "/clone/.git/worktrees/actual");
        assert_eq!(one[4].mode, EnvironmentMountMode::Rw);
        for metadata in [
            Err("transport unavailable".into()),
            Ok(WorktreeMetadata { common_dir: "relative/.git".into(), ..valid.clone() }),
            Ok(WorktreeMetadata { admin_dir: "/clone/.git".into(), ..valid.clone() }),
            Ok(WorktreeMetadata { admin_dir: "/sibling".into(), ..valid.clone() }),
            Ok(WorktreeMetadata { admin_dir: "/clone/.git/worktrees/own/nested".into(), ..valid.clone() }),
        ] {
            let refusing = planning(&engine, namespace)
                .with_lifecycle_reads(checkouts.reads.clone())
                .with_worktree_metadata(Arc::new(Metadata(metadata)));
            assert!(
                refusing.contained_git_mounts(std::slice::from_ref(&own), CheckoutMount::Docker).await.is_err(),
                "invalid metadata must fail closed"
            );
        }
        let unavailable = planning(&engine, namespace).with_lifecycle_reads(checkouts.reads.clone());
        assert!(
            matches!(unavailable.contained_git_mounts(&[own], CheckoutMount::Docker).await, Err(ResourceError::Other { .. })),
            "missing resolver must retry without guessing paths or failing the vessel"
        );
    }

    // Glue: append Git's fixed settings without replacing policy or credential environment.
    #[test]
    fn contained_tracking_appends_policy_config_and_deduplicates_branches() {
        let mut env = BTreeMap::from([
            ("GIT_CONFIG_COUNT".into(), "1".into()),
            ("GIT_CONFIG_KEY_0".into(), "pull.ff".into()),
            ("GIT_CONFIG_VALUE_0".into(), "only".into()),
            ("GIT_CONFIG_GLOBAL".into(), "/credentials/gitconfig".into()),
        ]);
        configure_contained_tracking(&mut env, &BTreeSet::from(["fix/a".into(), "fix/b".into(), "fix/a".into()])).expect("tracking config");
        assert_eq!(env["GIT_CONFIG_COUNT"], "6");
        assert_eq!(env["GIT_CONFIG_KEY_0"], "pull.ff");
        assert_eq!(env["GIT_CONFIG_VALUE_0"], "only");
        assert_eq!(env["GIT_CONFIG_GLOBAL"], "/credentials/gitconfig");
        assert_eq!(env["GIT_CONFIG_KEY_2"], "branch.fix/a.remote");
        assert_eq!(env["GIT_CONFIG_VALUE_3"], "refs/heads/fix/a");
        assert_eq!(env["GIT_CONFIG_KEY_4"], "branch.fix/b.remote");
        assert_eq!(env["GIT_CONFIG_VALUE_5"], "refs/heads/fix/b");
    }

    // Empty vessels keep their environment; malformed/overflowing policy counts fail closed.
    #[test]
    fn contained_tracking_handles_empty_and_invalid_config_counts() {
        let mut env = BTreeMap::new();
        configure_contained_tracking(&mut env, &BTreeSet::new()).expect("empty vessel");
        assert!(env.is_empty());
        for count in ["", "-1", "invalid", &usize::MAX.to_string()] {
            let mut env = BTreeMap::from([("GIT_CONFIG_COUNT".into(), count.into())]);
            assert!(configure_contained_tracking(&mut env, &BTreeSet::from(["main".into()])).is_err());
        }
    }

    fn decision(provider_instance: Option<&str>) -> PlacementDecision {
        PlacementDecision {
            provider_instance: provider_instance.map(str::to_owned),
            provider_workspace_root: None,
            provider_storage_host: None,
            provider_capture: None,
            minimal_alternatives: Vec::new(),
            escalation_reason: None,
            kind: "kind".to_string(),
            target_host: PlacementTargetHost {
                reference: flotilla_protocol::CanonicalHostId::resolved("host"),
                display_name: "host".into(),
            },
            refused_candidates: Vec::new(),
            viable_not_selected: Vec::new(),
            allocation: None,
        }
    }

    // A vessel reads its placement snapshot from whichever origin froze it. Only snapshots are
    // read from another origin. The provider instance is the decision's.
    #[tokio::test(start_paused = true)]
    async fn vessel_resolves_prepared_placement_snapshot_from_a_third_origin() {
        use flotilla_resources::engine_records::KindRecords;
        let home = flotilla_engine_convoys_testkit::EngineHome::open("driver");
        let driver = &home.engine;
        let author = driver.other_home("author");
        let kind_snapshot = "placement-snapshot-012345abcdef";
        let kind = |pool: &str| {
            FulfilmentKindSpec::builder().host_ref("h".into()).pool(pool.into()).realisation(FulfilmentRealisation::HostDirect).build()
        };
        let kinds = flotilla_provisioning::engine::kinds::EngineKinds::open(
            Arc::clone(author.service()),
            Arc::new(flotilla_store_testkit::PausedClock::start()),
        )
        .expect("author kinds");
        let snapshot = BTreeMap::from([(PREPARED_SNAPSHOT_LABEL.to_string(), PLACEMENT_SNAPSHOT_KIND.to_string())]);
        KindRecords::<FulfilmentKind>::apply(&kinds, kind_snapshot, None, &snapshot, &BTreeMap::new(), &kind("fake-terminals"))
            .await
            .expect("author kind snapshot");
        author.kind("ordinary-kind", &kind("cleat")).await;
        driver.receive(&author);
        let reconciler =
            planning(driver, "flotilla").with_federated_dependencies(flotilla_protocol::CanonicalHostId::resolved("driver-host"));
        let engine_reads = home.convoys.reads();
        for convoy_home in ["driver", "convoy-origin"] {
            // The vessel is only the planner's input: which home its convoy is at.
            let launch = driver.engine.vessels.request_for(&VesselLaunchRequest {
                convoy: "convoy".into(),
                convoy_home: convoy_home.into(),
                work: "work".into(),
                host: "driver-host".into(),
                realisation: None,
                cap: None,
                units: Default::default(),
            });
            let record = engine_reads.vessels().expect("vessels").get(&launch, None).expect("read").expect("held");
            let vessel = vessel_reads::of_launches(engine_reads.as_ref(), vec![record], []).expect("read").remove(0);
            let resolve = |name: &'static str, decision: Option<PlacementDecision>| {
                let (reconciler, vessel) = (&reconciler, &vessel);
                async move { reconciler.placement_dependency(vessel, name, decision.as_ref()).await }
            };
            let placement = resolve(kind_snapshot, Some(decision(Some("decided")))).await.expect("kind snapshot");
            assert_eq!((placement.kind.spec.pool.as_str(), placement.instance.as_deref()), ("fake-terminals", Some("decided")));
            assert!(matches!(resolve("ordinary-kind", None).await, Err(ResourceError::NotFound { .. })));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn managed_checkout_names_are_scoped_by_placement_and_dispatch_attempt() {
        let home = flotilla_engine_convoys_testkit::EngineHome::open("driver");
        let spec = ConvoySpec::builder().project_ref("flotilla".into()).workflow_ref("scratch".into()).build();
        let launch = home.admit("same-name", spec, flotilla_engine_convoys_testkit::single_agent("coder")).await;
        let convoy = home.convoy(&launch);
        let mut later_attempt = convoy.clone();
        later_attempt.launch.admitted_at += chrono::Duration::seconds(1);

        let feta = checkout_placement_scope(&convoy, Some("feta-host")).expect("feta scope");
        let kiwi = checkout_placement_scope(&convoy, Some("kiwi-host")).expect("kiwi scope");
        let later_feta = checkout_placement_scope(&later_attempt, Some("feta-host")).expect("later feta scope");

        assert_ne!(checkout_name("same-name", "flotilla", false, Some(&feta)), checkout_name("same-name", "flotilla", false, Some(&kiwi)));
        assert_ne!(
            checkout_name("same-name", "flotilla", false, Some(&feta)),
            checkout_name("same-name", "flotilla", false, Some(&later_feta))
        );
    }

    const IMAGE: &str = "image@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn size() -> flotilla_resources::CloudSandboxSize {
        flotilla_resources::CloudSandboxSize { cpus: 4, memory_bytes: 8 << 30, disk_bytes: None }
    }

    fn drydock(image: Option<flotilla_resources::PlacementImageSource>) -> FulfilmentRealisation {
        let drydock = flotilla_resources::PublicationId { scope: "drydock:lab".into(), name: "drydock/api".into() };
        FulfilmentRealisation::Drydock { drydock, provider: "daytona".into(), image, size: size() }
    }

    // #3981: a drydock vessel's Environment names its frozen provider instance and carries
    // typed inputs only: no Docker spec, nothing in its env, and the kind's size.
    #[test]
    fn cloud_environment_is_typed_provider_input() {
        use super::{cloud_environment_spec, Placement};
        let spec =
            FulfilmentKindSpec::builder().host_ref(String::new()).pool("cleat".into()).realisation(drydock(Some(IMAGE.into()))).build();
        let kind: flotilla_resources::ResourceObject<FulfilmentKind> = serde_json::from_value(serde_json::json!({
            "metadata": { "name": "cloud", "namespace": "flotilla", "resource_version": "1", "annotations": {}, "labels": {},
                "creation_timestamp": "2026-10-23T00:00:00Z" },
            "spec": spec
        }))
        .unwrap();
        let needs: BTreeSet<flotilla_resources::CapabilityNeed> = ["toolchain:rust".parse().unwrap()].into_iter().collect();
        let unfrozen = Placement { kind: kind.clone(), instance: None, capture: None };
        assert!(cloud_environment_spec(&unfrozen, &Some(IMAGE.into()), needs.clone(), &BTreeSet::new())
            .unwrap_err()
            .contains("names no provider instance"));
        let placement = Placement { kind, instance: Some("daytona".into()), capture: None };
        let spec = cloud_environment_spec(&placement, &Some(IMAGE.into()), needs.clone(), &BTreeSet::new()).expect("a typed spec");
        assert!(spec.docker.is_none() && spec.host_direct.is_none());
        assert_eq!(spec.provider_address.unwrap().to_string(), "account:daytona/provider:daytona");
        assert_eq!(
            environment_provider_labels(&placement).get(flotilla_environment::environment::ENVIRONMENT_PROVIDER_INSTANCE_LABEL),
            Some(&"daytona".to_string())
        );
        let cloud = spec.cloud_sandbox.unwrap();
        assert_eq!(cloud.probe_needs, needs);
        assert_eq!(cloud.size, size(), "the kind's size, as given");
        assert!(cloud.env.is_empty());
        assert_eq!((cloud.image.as_str(), cloud.image_build_ref), (IMAGE, None), "a literal resolves now");
    }

    // A composed cloud image names its ImageBuild and leaves the digest to the Environment
    // reconciler; one admission never froze cannot provision.
    #[test]
    fn composed_cloud_environment_names_its_build() {
        use super::{cloud_environment_spec, composed_image, Placement};
        let built = flotilla_resources::PlacementImageSource::Built {
            identity: "identity".into(),
            image_build_ref: "image-identity-amd64-registry".into(),
        };
        let spec =
            FulfilmentKindSpec::builder().host_ref(String::new()).pool("cleat".into()).realisation(drydock(Some(built.clone()))).build();
        let kind: flotilla_resources::ResourceObject<FulfilmentKind> = serde_json::from_value(serde_json::json!({
            "metadata": { "name": "cloud", "namespace": "flotilla", "resource_version": "1", "annotations": {}, "labels": {},
                "creation_timestamp": "2026-10-23T00:00:00Z" },
            "spec": spec
        }))
        .unwrap();
        let placement = Placement { kind, instance: Some("daytona".into()), capture: None };
        let cloud = cloud_environment_spec(&placement, &Some(built), BTreeSet::new(), &BTreeSet::new()).unwrap().cloud_sandbox.unwrap();
        assert_eq!((cloud.image.as_str(), cloud.image_build_ref.as_deref()), ("", Some("image-identity-amd64-registry")));
        assert!(composed_image(&placement));
        assert!(cloud_environment_spec(&placement, &None, BTreeSet::new(), &BTreeSet::new())
            .unwrap_err()
            .contains("not frozen at admission"));
    }

    // A cloud vessel's discovery reads its adapters' enabling variables from the
    // Environment's declared env, as a Docker vessel's does: a crew that needs
    // fleet-canary enables it, and one that does not declares nothing.
    #[test]
    fn cloud_environment_declares_the_crews_adapter_enabling_env() {
        use super::{cloud_environment_spec, Placement};
        let spec =
            FulfilmentKindSpec::builder().host_ref(String::new()).pool("cleat".into()).realisation(drydock(Some(IMAGE.into()))).build();
        let kind: flotilla_resources::ResourceObject<FulfilmentKind> = serde_json::from_value(serde_json::json!({
            "metadata": { "name": "cloud", "namespace": "flotilla", "resource_version": "1", "annotations": {}, "labels": {},
                "creation_timestamp": "2026-10-23T00:00:00Z" },
            "spec": spec
        }))
        .unwrap();
        let placement = Placement { kind, instance: Some("daytona".into()), capture: None };
        let env = |adapters: &[&str]| {
            let adapters = adapters.iter().map(|adapter| adapter.to_string()).collect();
            cloud_environment_spec(&placement, &Some(IMAGE.into()), BTreeSet::new(), &adapters).unwrap().cloud_sandbox.unwrap().env
        };
        assert_eq!(env(&["fleet-canary"]), BTreeMap::from([("FLOTILLA_FLEET_CANARY".to_string(), "1".to_string())]));
        assert!(env(&["claude"]).is_empty());
    }

    // #4165: vessels whose provider declares one workspace root for all of them
    // each clone into a directory of their own below it.
    // #4165: a multi-repository cloud vessel's crew runs where its checkouts were
    // recorded side by side, in either layout, and nowhere they disagree.
    #[test]
    fn a_multi_repository_vessel_runs_where_its_checkouts_sit_together() {
        use super::recorded_workspace_root;
        let paths = |paths: &[&str]| paths.iter().map(|path| path.to_string()).collect::<Vec<_>>();
        for (recorded, root) in [
            (paths(&["/vessels/convoy-a-work/cleat", "/vessels/convoy-a-work/flotilla"]), Some("/vessels/convoy-a-work")),
            (paths(&["/workspace/cleat", "/workspace/flotilla"]), Some("/workspace")),
            (paths(&["/vessels/convoy-a-work/cleat", "/workspace/flotilla"]), None),
            (paths(&["/"]), None),
            (paths(&[]), None),
        ] {
            assert_eq!(recorded_workspace_root(&recorded).as_deref(), root, "{recorded:?}");
        }
    }

    #[test]
    fn each_vessel_clones_below_the_workspace_root_in_its_own_directory() {
        use super::vessel_clone_path;
        for root in ["/workspace", "/workspace/", "/tmp/trial/vessels"] {
            let (first, second) = (vessel_clone_path(root, "convoy-a-work"), vessel_clone_path(root, "convoy-b-work"));
            assert_ne!(first, second);
            for path in [&first, &second] {
                let parent = std::path::Path::new(path).parent().expect("below the root");
                assert_eq!(parent, std::path::Path::new(root));
            }
        }
    }

    #[test]
    fn waiting_message_replaces_the_structured_host_direct_environment_name() {
        let decision = PlacementDecision {
            provider_instance: None,
            provider_workspace_root: None,
            provider_storage_host: None,
            provider_capture: None,
            minimal_alternatives: Vec::new(),
            escalation_reason: None,
            kind: "host-direct-test".to_string(),
            target_host: PlacementTargetHost {
                reference: flotilla_protocol::CanonicalHostId::resolved("01HXYZ"),
                display_name: "kiwi".to_string(),
            },
            refused_candidates: Vec::new(),
            viable_not_selected: Vec::new(),
            allocation: None,
        };

        assert_eq!(
            legible_waiting_for("environment host-direct-01HXYZ to become ready".to_string(), Some(&decision)),
            "environment host-direct-kiwi to become ready"
        );
        assert_eq!(
            legible_waiting_for("checkout checkout-01HXYZ to become ready".to_string(), Some(&decision)),
            "checkout checkout-01HXYZ to become ready",
            "unrelated names containing the host ref must not be rewritten"
        );
    }

    #[test]
    fn placement_strategy_replaces_display_name_alias_with_canonical_host_reference() {
        let kind = FulfilmentKindSpec::builder()
            .host_ref("udder".to_string())
            .pool("cleat".to_string())
            .realisation(FulfilmentRealisation::HostDirect)
            .build();
        let decision = PlacementDecision {
            provider_instance: None,
            provider_workspace_root: None,
            provider_storage_host: None,
            provider_capture: None,
            minimal_alternatives: Vec::new(),
            escalation_reason: None,
            kind: "host-direct-udder".to_string(),
            target_host: PlacementTargetHost {
                reference: flotilla_protocol::CanonicalHostId::resolved("1c8df992"),
                display_name: "udder".to_string(),
            },
            refused_candidates: Vec::new(),
            viable_not_selected: Vec::new(),
            allocation: None,
        };
        let mut strategy = placement_strategy(&kind);

        strategy.canonicalize_host_ref(decision.target_host.reference.as_str());

        assert!(
            matches!(strategy, PlacementStrategy::HostDirect { ref host_ref, .. } if host_ref == "1c8df992"),
            "placement strategy should carry the canonical host reference from the decision"
        );
    }

    #[test]
    fn environment_metadata_round_trips_non_empty_credential_scopes() {
        let repository = flotilla_resources::RepositoryKey("github.com-flotilla-org-flotilla".to_string());
        let credentials = BTreeSet::from(["github-app".to_string()]);
        let scopes = BTreeMap::from([("github-app".to_string(), BTreeSet::from([repository]))]);

        let env = environment_with_credentials(BTreeMap::new(), &credentials, &scopes, &BTreeMap::new());

        assert_eq!(
            serde_json::from_str::<BTreeSet<String>>(&env[flotilla_resources::CREDENTIAL_REFS_ENV]).expect("decode credential refs"),
            credentials
        );
        assert_eq!(
            serde_json::from_str::<BTreeMap<String, BTreeSet<flotilla_resources::RepositoryKey>>>(
                &env[flotilla_resources::CREDENTIAL_SCOPES_ENV]
            )
            .expect("decode credential scopes"),
            scopes
        );
    }

    #[tokio::test]
    async fn missing_host_local_environment_warns_with_store_and_host_context() {
        let engine = EngineReads::open("home");
        let reconciler =
            planning(&engine, "flotilla").with_federated_dependencies(flotilla_protocol::CanonicalHostId::resolved("feta-host"));
        let (logging, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
        let message =
            tracing::dispatcher::with_default(&logging, || reconciler.missing_host_local_environment("host-direct-kiwi", "kiwi-host"));

        let logs = logs.text();
        assert!(logs.contains(" WARN "), "missing warning level: {logs}");
        assert!(logs.contains("environment_ref=host-direct-kiwi"), "missing Environment context: {logs}");
        assert!(logs.contains("placement_host_ref=kiwi-host"), "missing placement-host context: {logs}");
        assert!(logs.contains("reconciler_host_ref=feta-host"), "missing store-host context: {logs}");
        assert!(message.contains("resource store for reconciler host feta-host"));
    }
    // The crew sees Environment engine readiness, waits and endings with no copied status.
    // Enumerate all old phases, success, both Gone endings and empty/Unicode give-up causes.
    #[tokio::test(start_paused = true)]
    async fn vessel_reads_environment_dependencies_without_a_status_copy() {
        use flotilla_provisioning_testkit::{Ending, EnvironmentFixture};
        use flotilla_resources::{EnvironmentSpec, HostDirectEnvironmentSpec};
        let spec = EnvironmentSpec {
            host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host".into(), repo_default_dir: "/work".into() }),
            ..Default::default()
        };
        let fixture = EnvironmentFixture::default();
        let engine = EngineReads::open("home");
        let reconciler = planning(&engine, "flotilla").with_lifecycle_reads(fixture.reads.clone());
        let dependency = || reconciler.environment("env").map(|record| super::environment_dependency(&record.expect("held"), &[]));
        fixture.request("env", &spec, None);
        assert!(!dependency().expect("requested").ready);
        fixture.finish("env", Ending::Ready("/work"));
        assert!(dependency().expect("ready").ready);
        fixture.finish("env", Ending::Lost("/work"));
        let plan = dependency().expect("lost").unavailable.expect("unavailable");
        assert!(
            matches!(
                &plan.patch,
                super::PlannedPatch::Lost { message, .. }
                    if message == "lost: environment env disappeared; its next launch replaces it"
            ),
            "{:?}",
            plan.patch
        );
    }
    // Deleted vessel_reads_its_lease_without_a_status_copy: whether a launch is planned is its
    // Vessel controller's, from its lifecycle state, and the vessel controller tests cover it (#3108).
}
