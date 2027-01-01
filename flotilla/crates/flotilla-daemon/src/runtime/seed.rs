//! Startup resource seeding: this host's own resources and fulfilment kinds.

use flotilla_protocol::agent_choice::FEARNOUGHT_NEED;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_core::in_process::InProcessDaemon;

use flotilla_provisioning::stored::{
    host::{HostObservation, HostRecord},
    placement::FulfilmentKindDefinition,
};
use flotilla_resources::{
    canonical_host_id,
    definition_provenance::SEEDING_MANAGER,
    lifecycle_reads::{record_codes, LifecycleReads, RecordSet},
    unreadable::refused_by,
    CloneSpec, EnvironmentSpec, FulfilmentGrant, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, Host,
    HostDirectEnvironmentSpec, HostSpec, InputMeta, PlacementImageSource, Platform, Repository, ResourceError, ResourceObject,
    MANAGED_BY_LABEL,
};
use flotilla_schema::{Kind, KindCode};
use flotilla_store::kind_ports::{KindKeyed, KindListed};
use tracing::warn;

use super::discovery::{LocalProvisioningProfile, DEFAULT_DOCKER_IMAGE};

/// Whether `error` is a refusal for one of this host's own records that does not read. The store
/// says so once, as it finds one; the tasks that publish on a tick do not say it again at each.
pub(super) fn own_unreadable(reads: &dyn LifecycleReads, error: &str) -> bool {
    refused_by(reads, &own_kinds(reads), error).is_some()
}

/// The kinds of this host's own records, which the start seeds.
pub(super) fn own_kinds(reads: &dyn LifecycleReads) -> Vec<KindCode> {
    let mut kinds = record_codes(reads, &[RecordSet::Environments]);
    kinds.extend([HostRecord::CODE, HostObservation::CODE, FulfilmentKindDefinition::CODE]);
    kinds
}

/// Start `step`'s result, past a record of `kinds` that is held here but does not read: it is left
/// as it is and does not stop the start. This host runs without what it says, and each reader that
/// needs it is refused by name. Any other error stops the start.
pub(super) fn past_unreadable(reads: &dyn LifecycleReads, kinds: &[KindCode], step: &str, done: Result<(), String>) -> Result<(), String> {
    match done {
        Err(error) if refused_by(reads, kinds, &error).is_some() => {
            warn!(%error, step, "a record this step needs does not read; it is left as it is");
            Ok(())
        }
        done => done,
    }
}

pub(super) async fn register_startup_resources(
    daemon: &Arc<InProcessDaemon>,
    namespace: &str,
    profile: &LocalProvisioningProfile,
) -> Result<(), String> {
    let reads = daemon.resource_reads();
    let lifecycles = daemon.lifecycle_reads();
    let own = own_kinds(lifecycles.as_ref());
    let held = |step: &str, seeded| past_unreadable(lifecycles.as_ref(), &own, step, seeded).map_err(|error| format!("{step}: {error}"));
    let host = ensure_host_exists(&*reads.keyed::<Host>(), namespace, &profile.host_id, &profile.display_name, &profile.limits).await;
    held("ensure_host_exists", host)?;
    held("ensure_host_direct_environment_exists", ensure_host_direct_environment_exists(daemon.lifecycle_reads(), profile).await)?;
    discover_local_clones(daemon, &*reads.keyed::<Repository>(), namespace, profile)
        .await
        .map_err(|error| format!("discover_local_clones: {error}"))?;
    held("ensure_default_kinds", ensure_default_kinds(&*reads.keyed::<FulfilmentKind>(), namespace, profile, std::env::consts::OS).await)
}

/// What a host's settings allow its vessels to hold at once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct HostLimits {
    /// How many vessels, as [`HostSpec::vessel_cap`] counts them.
    pub(super) max_vessels: Option<u32>,
    /// How many units of each scarce capability.
    pub(super) units: BTreeMap<String, u32>,
}

impl HostLimits {
    fn are_those_of(&self, spec: &HostSpec) -> bool {
        self.max_vessels == spec.max_vessels && self.units == spec.units
    }
}

pub(super) async fn ensure_host_exists(
    hosts: &dyn KindKeyed<Host>,
    namespace: &str,
    host_name: &str,
    display_name: &str,
    limits: &HostLimits,
) -> Result<(), String> {
    let existing = match hosts.get(namespace, host_name).await {
        Ok(existing) => Some(existing),
        Err(ResourceError::NotFound { .. }) => None,
        Err(err) => return Err(format!("check host {host_name}: {err}")),
    };
    ensure_host_matches(hosts, namespace, existing.as_ref(), host_name, display_name, limits).await.map(|_| ())
}

/// Brings this daemon's Host, `existing` as its caller last read it, in line with its profile;
/// whether it wrote.
pub(super) async fn ensure_host_matches(
    hosts: &dyn KindKeyed<Host>,
    namespace: &str,
    existing: Option<&ResourceObject<Host>>,
    host_name: &str,
    display_name: &str,
    limits: &HostLimits,
) -> Result<bool, String> {
    match existing {
        Some(existing) if existing.spec.display_name == display_name && limits.are_those_of(&existing.spec) => Ok(false),
        Some(existing) => hosts
            .update(
                namespace,
                &InputMeta::from(&existing.metadata),
                &existing.metadata.resource_version,
                HostSpec {
                    display_name: display_name.to_string(),
                    connection: Default::default(),
                    expected_concurrent_rust_crews: existing.spec.expected_concurrent_rust_crews,
                    image_build_capacity: existing.spec.image_build_capacity.clone(),
                    // This path seeds the local daemon Host only, whose cap
                    // bounds its Docker placements and which is never a
                    // single-tenant SSH host box (#4002). SSH hosts,
                    // their cap and tenancy are written by
                    // `register_ssh_host_resources`.
                    max_vessels: limits.max_vessels,
                    units: limits.units.clone(),
                    single_tenant: false,
                },
            )
            .await
            .map(|_| true)
            .map_err(|err| err.to_string()),
        None => hosts
            .create(
                namespace,
                &empty_meta(host_name),
                HostSpec {
                    display_name: display_name.to_string(),
                    connection: Default::default(),
                    max_vessels: limits.max_vessels,
                    units: limits.units.clone(),
                    ..HostSpec::default()
                },
            )
            .await
            .map(|_| true)
            .map_err(|err| err.to_string()),
    }
}

/// Requests the host's direct environment from the engine, once: one already held is left as it is.
pub(super) async fn ensure_host_direct_environment_exists(
    reads: Arc<dyn flotilla_projections::ports::LifecycleReads>,
    profile: &LocalProvisioningProfile,
) -> Result<(), String> {
    let name = profile.host_direct_environment_name();
    let address = flotilla_address::Address::root(flotilla_address::Kind::Host, &profile.host_id)
        .and_then(|place| place.child(flotilla_address::Kind::Provider, &profile.host_direct_provider))
        .map_err(|error| error.to_string())?;

    let spec = EnvironmentSpec {
        cloud_sandbox: None,
        provider_address: Some(address),
        host_direct: Some(HostDirectEnvironmentSpec {
            host_ref: profile.host_id.clone(),
            repo_default_dir: profile.repo_default_dir.clone(),
        }),
        docker: None,
    };
    tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.environments()?.request(&name, &spec, None).map(drop)))
        .await
        .map_err(|error| format!("request environment: {error}"))?
}

pub(super) async fn discover_local_clones(
    daemon: &Arc<InProcessDaemon>,
    repositories: &dyn KindKeyed<Repository>,
    namespace: &str,
    profile: &LocalProvisioningProfile,
) -> Result<(), String> {
    let host_direct_env_ref = profile.host_direct_environment_name();

    for repo_path in daemon.tracked_repo_paths().await {
        let inspection = match daemon.inspect_repository_path(&repo_path, None).await {
            Ok(inspection) => inspection,
            Err(err) => {
                warn!(path = %repo_path.display(), %err, "skipping clone discovery because repository identity resolution failed");
                continue;
            }
        };
        let Some(transport_url) = inspection.transport_url else {
            continue;
        };
        let canonical_url = match inspection.spec.identity() {
            flotilla_resources::RepositoryIdentity::Remote { canonical_remote } => canonical_remote.clone(),
            flotilla_resources::RepositoryIdentity::Forge { .. } => {
                let forge = inspection.spec.forge().expect("forge Repository has a service");
                format!("{}/{}", forge.service_url, forge.repository)
            }
            flotilla_resources::RepositoryIdentity::Local { .. } => continue,
        };
        let repository_spec = inspection.spec;
        let repository_key = repository_spec.key();
        flotilla_store::ensure_repository(repositories, namespace, &repository_key, &repository_spec)
            .await
            .map_err(|error| error.to_string())?;
        let expected_spec = CloneSpec {
            repo_ref: repository_key.clone(),
            url: if matches!(repository_spec.identity(), flotilla_resources::RepositoryIdentity::Forge { .. }) {
                canonical_url.clone()
            } else {
                transport_url.clone()
            },
            env_ref: host_direct_env_ref.clone(),
            path: repo_path.display().to_string(),
        };
        // The engine's request says the clone was found here, not cloned. A clone already held
        // is served as it is; one held for another repository or environment is left alone.
        let reads = daemon.lifecycle_reads();
        let requested = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            reads.clones()?.request(&repository_spec, &expected_spec, true)
        }))
        .await
        .map_err(|error| format!("request discovered clone: {error}"))?;
        if let Err(error) = requested {
            warn!(%error, path = %repo_path.display(), "leaving discovered clone as the engine holds it");
        }
    }

    Ok(())
}

/// Seed this host's kinds: host-direct when it has a terminal pool, and Docker when it is available. Seeding owns
/// their topology; grants others refine are kept, and the platform, and whether host-direct
/// vessels have `fearnought`, are the host's. A host that takes no crews is seeded neither, and
/// those it was seeded before are removed.
pub(super) async fn ensure_default_kinds(
    kinds: &dyn KindKeyed<FulfilmentKind>,
    namespace: &str,
    profile: &LocalProvisioningProfile,
    platform: &str,
) -> Result<(), String> {
    if !profile.takes_crews {
        let host_direct = unseed_kind(kinds, namespace, &profile.host_direct_policy_name()).await;
        return host_direct.and(unseed_kind(kinds, namespace, &profile.docker_policy_name()).await);
    }
    // One that does not seed leaves the other seeded.
    let mut seeded = Ok(());
    if let Some(pool) = &profile.host_direct_pool {
        let host_direct = FulfilmentKindSpec {
            host_ref: profile.host_id.clone(),
            pool: pool.clone(),
            cost_class: Default::default(),
            grants: BTreeSet::from([
                FulfilmentGrant::platform(platform.to_owned()),
                FulfilmentGrant::host_account_reach(),
                FulfilmentGrant::network("host".to_owned()),
            ])
            .into_iter()
            .chain(profile.fearnought.then(|| FulfilmentGrant(FEARNOUGHT_NEED.to_owned())))
            .collect(),
            idle_suspend_grace_seconds: None,
            realisation: FulfilmentRealisation::HostDirect,
        };
        seeded = seed_kind(kinds, namespace, &profile.host_direct_policy_name(), host_direct).await;
    }
    if profile.docker_available {
        let docker = FulfilmentKindSpec {
            host_ref: profile.host_id.clone(),
            pool: profile.docker_pool.clone(),
            cost_class: Default::default(),
            grants: BTreeSet::from([FulfilmentGrant::platform(Platform::Linux.to_string()), FulfilmentGrant::network("scoped".to_owned())]),
            idle_suspend_grace_seconds: None,
            realisation: FulfilmentRealisation::DockerPerVessel { image: Some(PlacementImageSource::Literal(DEFAULT_DOCKER_IMAGE.into())) },
        };
        seeded = seeded.and(seed_kind(kinds, namespace, &profile.docker_policy_name(), docker).await);
    }
    seeded
}

/// Whether something other than seeding manages `kind`; seeding leaves such a kind as it is.
fn managed_elsewhere(kind: &ResourceObject<FulfilmentKind>) -> bool {
    kind.metadata.labels.get(MANAGED_BY_LABEL).is_some_and(|manager| manager != SEEDING_MANAGER)
}

async fn unseed_kind(kinds: &dyn KindKeyed<FulfilmentKind>, namespace: &str, name: &str) -> Result<(), String> {
    match kinds.get(namespace, name).await {
        Ok(existing) if existing.metadata.deletion_timestamp.is_some() => Ok(()),
        Ok(existing) if managed_elsewhere(&existing) => {
            warn!(kind = %name, "leaving a managed fulfilment kind on a host that takes no crews");
            Ok(())
        }
        Ok(_) => match kinds.delete(namespace, name).await {
            Ok(_) | Err(ResourceError::NotFound { .. }) => Ok(()),
            Err(error) => Err(format!("remove fulfilment kind {name}: {error}")),
        },
        Err(ResourceError::NotFound { .. }) => Ok(()),
        Err(error) => Err(format!("inspect fulfilment kind {name}: {error}")),
    }
}

/// Removes this home's kind `name` where seeding manages it. One that anything else declared, or that
/// says nothing of who did, is left as it is.
pub(super) async fn unseed_own_kind(kinds: &dyn KindListed<FulfilmentKind>, namespace: &str, name: &str) -> Result<(), String> {
    let held = kinds.local(namespace).await.map_err(|error| format!("inspect fulfilment kind {name}: {error}"))?;
    let Some(kind) = held.into_iter().find(|kind| kind.metadata.name == name) else { return Ok(()) };
    if kind.metadata.labels.get(MANAGED_BY_LABEL).is_none_or(|manager| manager != SEEDING_MANAGER) {
        warn!(kind = %name, "leaving a fulfilment kind this daemon did not seed");
        return Ok(());
    }
    match kinds.delete(namespace, name).await {
        Ok(_) | Err(ResourceError::NotFound { .. }) => Ok(()),
        Err(error) => Err(format!("remove fulfilment kind {name}: {error}")),
    }
}

async fn seed_kind(kinds: &dyn KindKeyed<FulfilmentKind>, namespace: &str, name: &str, desired: FulfilmentKindSpec) -> Result<(), String> {
    let seeded = BTreeMap::from([(MANAGED_BY_LABEL.to_owned(), SEEDING_MANAGER.to_owned())]);
    match kinds.get(namespace, name).await {
        Ok(existing) if existing.metadata.deletion_timestamp.is_some() => Ok(()),
        Ok(existing) if managed_elsewhere(&existing) => {
            warn!(kind = %name, "leaving a managed fulfilment kind untouched during seeding");
            Ok(())
        }
        Ok(existing) => {
            let mut spec = desired.clone();
            spec.cost_class = existing.spec.cost_class;
            let host_owned = |grant: &&FulfilmentGrant| grant.0.starts_with("platform:") || grant.0 == FEARNOUGHT_NEED;
            spec.grants = existing.spec.grants.iter().filter(|grant| !host_owned(grant)).cloned().collect();
            spec.grants.extend(desired.grants.iter().filter(host_owned).cloned());
            if spec == existing.spec && existing.metadata.labels.contains_key(MANAGED_BY_LABEL) {
                return Ok(());
            }
            let labels = merged_labels(&existing.metadata.labels, &seeded);
            kinds
                .update(namespace, &meta_from_existing(&existing, labels), &existing.metadata.resource_version, spec)
                .await
                .map(|_| ())
                .map_err(|error| format!("seed fulfilment kind {name}: {error}"))
        }
        Err(ResourceError::NotFound { .. }) => kinds
            .create(namespace, &empty_meta_with_labels(name, seeded), desired)
            .await
            .map(|_| ())
            .map_err(|error| format!("seed fulfilment kind {name}: {error}")),
        Err(error) => Err(format!("inspect fulfilment kind {name}: {error}")),
    }
}

pub(super) fn kind_belongs_to_host(
    hosts: &[ResourceObject<Host>],
    kind: &ResourceObject<FulfilmentKind>,
    host_ref: &str,
    site: &'static str,
) -> bool {
    if kind.spec.host_ref == host_ref {
        return true;
    }
    match canonical_host_id(hosts, &kind.spec.host_ref) {
        Ok(id) => id.is_some_and(|id| id.as_str() == host_ref),
        Err(error) => {
            warn!(kind = %kind.metadata.name, %site, %error, "skipping ambiguous fulfilment kind host");
            false
        }
    }
}

pub(super) fn empty_meta(name: &str) -> InputMeta {
    empty_meta_with_labels(name, BTreeMap::new())
}

pub(super) fn empty_meta_with_labels(name: &str, labels: BTreeMap<String, String>) -> InputMeta {
    InputMeta::builder().name(name.to_string()).labels(labels).build()
}

pub(super) fn meta_from_existing<T: flotilla_resources::Resource>(
    existing: &ResourceObject<T>,
    labels: BTreeMap<String, String>,
) -> InputMeta {
    InputMeta::builder()
        .name(existing.metadata.name.clone())
        .labels(labels)
        .annotations(existing.metadata.annotations.clone())
        .owner_references(existing.metadata.owner_references.clone())
        .finalizers(existing.metadata.finalizers.clone())
        .maybe_deletion_timestamp(existing.metadata.deletion_timestamp)
        .build()
}

pub(super) fn merged_labels(existing: &BTreeMap<String, String>, expected: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut merged = existing.clone();
    for (key, value) in expected {
        merged.insert(key.clone(), value.clone());
    }
    merged
}
