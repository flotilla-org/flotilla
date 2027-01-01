//! Shared admission planning and resource helpers.
use std::collections::BTreeMap;
use std::path::Path;

use chrono::DateTime;
use chrono::Utc;
use flotilla_protocol::CanonicalHostId;
use flotilla_protocol::PlacementRefusal;
use flotilla_protocol::PlacementTargetHost;
use flotilla_resources::canonical_placement_host_ref_from_sources;
use flotilla_resources::unreadable;
use flotilla_resources::FulfilmentKind;
use flotilla_resources::FulfilmentKindSpec;
use flotilla_resources::FulfilmentRealisation;
use flotilla_resources::Host as ResourceHost;
use flotilla_resources::HostStatus as ResourceHostStatus;
use flotilla_resources::InputMeta;
use flotilla_resources::ObservedCheckoutSpec as ResourceObservedCheckoutSpec;
use flotilla_resources::ProjectSpec;
use flotilla_resources::ReadResourceObject;
use flotilla_resources::Repository;
use flotilla_resources::RepositoryKey;
use flotilla_resources::RepositorySpec;
use flotilla_resources::Resource;
use flotilla_resources::ResourceError;
use flotilla_resources::ResourceObject;
use flotilla_resources::ResourceProvenance;
use flotilla_resources::WorkflowTemplate;
use flotilla_resources::WorkflowTemplateSpec;
use flotilla_resources::DOCKER_POLICY_NAME_PREFIX;
use flotilla_store::kind_ports::{ApplyMeta, KindKeyed, KindListed, KindQueried};
use flotilla_store::StoreQuery;

pub fn parse_and_validate_workflow_template_yaml(yaml: &str) -> Result<WorkflowTemplateSpec, String> {
    let spec: WorkflowTemplateSpec = serde_yml::from_str(yaml).map_err(|err| format!("invalid workflow template YAML: {err}"))?;
    flotilla_resources::validate(&spec).map_err(|errors| {
        let joined = errors.iter().map(|e| format!("{e}")).collect::<Vec<_>>().join("; ");
        format!("workflow template validation failed: {joined}")
    })?;
    Ok(spec)
}

pub fn parse_project_yaml(yaml: &str) -> Result<ProjectSpec, String> {
    serde_yml::from_str(yaml).map_err(|err| format!("invalid project YAML: {err}"))
}

/// The checkout launch `convoy_name` adopts: named for the launch's slug, since a checkout's own
/// name may not carry a launch number.
pub fn adopted_checkout_name(convoy_name: &str) -> String {
    format!("adopted-checkout-{}", flotilla_resources::convoy::engine::launch_slug(convoy_name))
}

#[derive(bon::Builder)]
pub struct AdoptedCheckoutRequest<'a> {
    namespace: &'a str,
    convoy_name: &'a str,
    checkout_path: &'a Path,
    repository_spec: &'a RepositorySpec,
    git_ref: &'a str,
    host_ref: &'a str,
}

/// The checkout a convoy adopts: its name and the observed spec its vessel requests on the
/// engine once the engine holds the convoy (#3108). Only the repository is written here.
pub async fn adopted_checkout_spec(
    repositories: &dyn KindKeyed<Repository>,
    request: AdoptedCheckoutRequest<'_>,
) -> Result<(String, ResourceObservedCheckoutSpec), String> {
    let AdoptedCheckoutRequest { namespace, convoy_name, checkout_path, repository_spec, git_ref, host_ref } = request;
    let path = flotilla_provider_runtime::probe::canonicalize(checkout_path).await?;
    let repository_key = repository_spec.key();
    flotilla_store::ensure_repository(repositories, namespace, &repository_key, repository_spec)
        .await
        .map_err(|error| error.to_string())?;
    let spec = ResourceObservedCheckoutSpec::builder()
        .r#ref(git_ref.to_string())
        .path(path.to_string_lossy().to_string())
        .repo_ref(repository_key)
        .host_ref(host_ref.to_string())
        .is_main(matches!(git_ref, "main" | "master" | "trunk"))
        .build();
    Ok((adopted_checkout_name(convoy_name), spec))
}

pub fn home_copy_wins_by_name<T: Resource>(sources: impl IntoIterator<Item = ReadResourceObject<T>>) -> Vec<ResourceObject<T>> {
    let mut resolved = BTreeMap::<String, ReadResourceObject<T>>::new();
    for source in sources {
        let name = source.object.metadata.name.clone();
        match resolved.entry(name) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(source);
            }
            std::collections::btree_map::Entry::Occupied(mut entry)
                if matches!(source.provenance, ResourceProvenance::Local)
                    && matches!(entry.get().provenance, ResourceProvenance::Replica { .. }) =>
            {
                entry.insert(source);
            }
            std::collections::btree_map::Entry::Occupied(_) => {}
        }
    }
    resolved.into_values().map(|source| source.object).collect()
}

/// The host a kind places on; a drydock kind's is the one driving its drydockd, found by its
/// advertisements.
pub fn placement_host_ref(kind: &ResourceObject<FulfilmentKind>) -> Option<&str> {
    (!is_drydock(kind)).then_some(kind.spec.host_ref.as_str())
}

fn is_drydock(kind: &ResourceObject<FulfilmentKind>) -> bool {
    matches!(kind.spec.realisation, FulfilmentRealisation::Drydock { .. } | FulfilmentRealisation::RetiredCloudSandbox)
}

/// The provider instance `kind` places through: a drydock kind's own, else the one admission
/// froze on its placement.
pub fn provider_instance(kind: &ResourceObject<FulfilmentKind>) -> Option<&str> {
    match &kind.spec.realisation {
        FulfilmentRealisation::Drydock { provider, .. } => Some(provider),
        _ => kind.metadata.labels.get(flotilla_environment::environment::ENVIRONMENT_PROVIDER_INSTANCE_LABEL).map(String::as_str),
    }
}

/// The host driving `drydock`, among `hosts`.
pub fn drydock_driver<'a>(
    hosts: impl IntoIterator<Item = &'a ResourceObject<ResourceHost>>,
    drydock: &flotilla_protocol::provider::PublicationId,
) -> Result<String, String> {
    let statuses = hosts.into_iter().filter_map(|host| Some((host.metadata.name.as_str(), host.status.as_ref()?)));
    flotilla_resources::drydock_driver(statuses, drydock)
}

/// The host that would drive `drydock`, were its drydockd to answer it, among `hosts`; and why not.
pub(crate) fn drydockd_awaited<'a>(
    hosts: impl IntoIterator<Item = &'a ResourceObject<ResourceHost>>,
    drydock: &flotilla_protocol::provider::PublicationId,
) -> Option<(&'a ResourceObject<ResourceHost>, &'a str)> {
    let awaited = flotilla_resources::drydockd_unreachable_condition_type(Some(drydock));
    hosts.into_iter().find_map(|host| {
        let condition = host.status.as_ref()?.conditions.iter().find(|condition| condition.condition_type == awaited)?;
        Some((host, condition.message.as_str()))
    })
}

pub async fn placement_target_host(
    hosts: &dyn KindListed<ResourceHost>,
    namespace: &str,
    policy: &ResourceObject<FulfilmentKind>,
) -> Result<PlacementTargetHost, String> {
    match &policy.spec.realisation {
        FulfilmentRealisation::RetiredCloudSandbox => {
            Err(format!("placement `{}` is a retired cloud sandbox kind, never selected", policy.metadata.name))
        }
        FulfilmentRealisation::Drydock { drydock, .. } => {
            let host_records = hosts.listed(namespace).await.map_err(|e| e.to_string())?;
            let driver = drydock_driver(host_records.iter().map(|record| &record.object), drydock)?;
            canonical_placement_host_ref(hosts, namespace, &driver).await?.ok_or("drydockd host is missing".into())
        }
        _ => named_placement_host(hosts, namespace, policy).await,
    }
}

/// The host a placement other than a drydock kind names, resolved as
/// [`canonical_placement_host_ref`] resolves it.
pub async fn named_placement_host(
    hosts: &dyn KindQueried<ResourceHost>,
    namespace: &str,
    policy: &ResourceObject<FulfilmentKind>,
) -> Result<PlacementTargetHost, String> {
    let host_ref = placement_host_ref(policy).ok_or_else(|| format!("placement `{}` has no target host", policy.metadata.name))?;
    canonical_placement_host_ref(hosts, namespace, host_ref)
        .await
        .and_then(|target| target.ok_or_else(|| format!("references unknown host `{host_ref}`")))
        .map_err(|error| format!("placement `{}` {error}", policy.metadata.name))
}

/// The Host `host_ref` names: the Host of that name, else the one Host whose display name it is.
pub async fn canonical_placement_host_ref(
    hosts: &dyn KindQueried<ResourceHost>,
    namespace: &str,
    host_ref: &str,
) -> Result<Option<PlacementTargetHost>, String> {
    let named = hosts.get_all(namespace, host_ref).await.map_err(|error| error.to_string())?;
    if !named.is_empty() {
        return canonical_placement_host_ref_from_sources(&named, host_ref);
    }
    let displayed = StoreQuery {
        fields: std::collections::BTreeMap::from([("spec.display_name".to_owned(), host_ref.to_owned())]),
        include_replicas: true,
        ..Default::default()
    };
    let displayed = hosts.query(namespace, &displayed).await.map_err(|error| error.to_string())?;
    if let Some(target) = canonical_placement_host_ref_from_sources(&displayed, host_ref)? {
        return Ok(Some(target));
    }
    // One this build cannot read may be the one named: neither read above selects it.
    let mut unread = hosts.unreadable().await.map_err(|error| error.to_string())?;
    unread.retain(|host| host.name == host_ref || host.may_hold("display_name", host_ref));
    unreadable::none(unread).map(|()| None)
}

pub async fn authoritative_placement_host(
    hosts: &dyn KindKeyed<ResourceHost>,
    namespace: &str,
    target_host: &PlacementTargetHost,
    placement_name: &str,
) -> Result<ResourceObject<ResourceHost>, String> {
    hosts
        .get_read(namespace, target_host.reference.as_str())
        .await
        .map(|source| source.object)
        .map_err(|error| format!("placement `{placement_name}` target host is not ready: {error}"))
}

pub fn host_generation(status: Option<&ResourceHostStatus>) -> &str {
    status.and_then(|status| status.daemon_generation.as_deref()).unwrap_or("unknown")
}

pub fn placement_host_not_ready_reason(placement_name: &str, host_label: &str, generation: &str, status: &ResourceHostStatus) -> String {
    let mut failing_conditions = status
        .conditions
        .iter()
        .filter(|condition| condition.blocks_readiness())
        .map(|condition| format!("{}: {}", condition.reason, condition.message))
        .collect::<Vec<_>>();
    failing_conditions.sort();
    let detail = if failing_conditions.is_empty() { String::new() } else { format!(": {}", failing_conditions.join("; ")) };
    format!("placement `{placement_name}` host `{host_label}` generation `{generation}` is not ready{detail}")
}

/// Why the host of `placement` takes no crew of it, though the host may be ready for others.
pub fn missing_agents_refusal(placement: &ResourceObject<FulfilmentKind>, host_label: &str, status: &ResourceHostStatus) -> Option<String> {
    let missing = status.missing_agents(&placement.spec.realisation)?;
    Some(format!(
        "placement `{}` host `{host_label}` takes no crews directly: {}: {}",
        placement.metadata.name, missing.reason, missing.message
    ))
}

pub fn unready_placement_refusal(
    placement_name: &str,
    host_label: &str,
    status: Option<&ResourceHostStatus>,
    now: DateTime<Utc>,
) -> Option<String> {
    let Some(status) = status else {
        return Some(format!("placement `{placement_name}` host `{host_label}` is not ready: status is unavailable"));
    };
    if status.sleeping_until.is_some_and(|until| until > now) {
        return None;
    }
    let mut observed = status.clone();
    observed.apply_heartbeat_readiness(now);
    if observed.ready {
        return None;
    }
    let mut reason = placement_host_not_ready_reason(placement_name, host_label, host_generation(Some(status)), &observed);
    if !observed.readiness_blocked() && !status.heartbeat_is_fresh(now) {
        match observed.heartbeat_at {
            None => reason.push_str(": heartbeat is unavailable"),
            Some(_) => reason.push_str(": heartbeat is stale"),
        }
    }
    Some(reason)
}

/// SSH hosts run crews in an account the owning daemon does not
/// control, so an uncapped one takes only convoys that name its placement
/// deliberately. A host that declares `max_vessels` takes unpinned convoys
/// within that cap (#3793).
pub const SSH_HOST_PIN_ONLY: &str = "SSH host takes only convoys that pin its placement";

/// The kinds a host seeds for itself, as each host closed to crews refuses them: the host seeds
/// neither, so nothing else says why they are not offered. One held under such a name is something
/// else's, and is judged as any other kind.
pub fn closed_host_refusals(hosts: &[ResourceObject<ResourceHost>], kinds: &[ResourceObject<FulfilmentKind>]) -> Vec<PlacementRefusal> {
    let mut refusals = Vec::new();
    for host in hosts {
        let Some(reason) = host.status.as_ref().and_then(ResourceHostStatus::crews_closed) else { continue };
        let id = &host.metadata.name;
        for kind in [flotilla_resources::host_direct_environment_name(id), format!("{DOCKER_POLICY_NAME_PREFIX}{id}")] {
            if kinds.iter().any(|held| held.metadata.name == kind) {
                continue;
            }
            let target_host = PlacementTargetHost {
                reference: CanonicalHostId::resolved(id.clone()),
                display_name: Some(&host.spec.display_name).filter(|name| !name.is_empty()).unwrap_or(id).clone(),
            };
            refusals.push(PlacementRefusal { kind, target_host, reason: reason.to_owned() });
        }
    }
    refusals
}

pub fn is_ssh_host(host: &ResourceObject<ResourceHost>) -> bool {
    matches!(host.spec.connection, flotilla_resources::HostConnection::SshHost { .. })
}

/// Why it is not known whether the provider that would realise `kind` on `host` is ready, where that
/// is all that keeps it from being chosen: the host has yet to say which providers it has, or a
/// container engine or a drydockd gave no answer when asked.
pub(crate) fn provider_readiness_unknown(host: &ResourceObject<ResourceHost>, kind: &ResourceObject<FulfilmentKind>) -> Option<String> {
    use flotilla_protocol::provider::{ProviderAdvertisement, ProviderReadiness};
    let container = matches!(kind.spec.realisation, FulfilmentRealisation::DockerPerVessel { .. });
    let local = container || kind.spec.realisation == FulfilmentRealisation::HostDirect;
    if let FulfilmentRealisation::Drydock { drydock, .. } = &kind.spec.realisation {
        if let Some((_, reason)) = drydockd_awaited([host], drydock) {
            return Some(reason.to_owned());
        }
    }
    let drydock = matches!(kind.spec.realisation, FulfilmentRealisation::Drydock { .. });
    let advertised = host.status.as_ref()?.capabilities.get(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY)?;
    let mut providers: Vec<ProviderAdvertisement> = serde_json::from_value(advertised.clone()).ok()?;
    // Every host has one that runs crews on the host itself, once it has looked.
    if local && providers.is_empty() && !is_ssh_host(host) {
        return Some("it has not yet said which it has".to_owned());
    }
    if !container && !drydock {
        return None;
    }
    let instance = kind.metadata.labels.get(flotilla_environment::environment::ENVIRONMENT_PROVIDER_INSTANCE_LABEL).map(String::as_str);
    let matched = |providers: &[ProviderAdvertisement]| {
        crate::provider_placement::match_provider(&host.spec.display_name, &kind.spec.realisation, instance, providers)
            .map(|provider| provider.instance.clone())
    };
    let refused = matched(&providers).err()?;
    for provider in providers.iter_mut().filter(|provider| matches!(provider.readiness, ProviderReadiness::Unknown { .. })) {
        provider.readiness = ProviderReadiness::Ready;
    }
    matched(&providers).ok().map(|_| refused)
}

/// Validate and freeze one provider for this vessel's placement: a drydock kind's guest root and
/// its provider's storage host.
pub async fn resolve_placement_provider(
    hosts: &dyn KindListed<ResourceHost>,
    namespace: &str,
    policy: &mut ResourceObject<FulfilmentKind>,
) -> Result<FrozenProvider, String> {
    use flotilla_environment::environment::ENVIRONMENT_PROVIDER_INSTANCE_LABEL;
    use flotilla_protocol::provider::ProviderAdvertisement;
    let target = placement_target_host(hosts, namespace, policy).await?;
    let host = authoritative_placement_host(hosts, namespace, &target, &policy.metadata.name).await?;
    let value = host
        .status
        .as_ref()
        .and_then(|status| status.capabilities.get(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY))
        .ok_or_else(|| format!("{}: provider advertisements not observed", target.display_name))?;
    let providers: Vec<ProviderAdvertisement> = serde_json::from_value(value.clone())
        .map_err(|error| format!("{}: invalid provider advertisements: {error}", target.display_name))?;
    let selected = crate::provider_placement::match_provider(
        &target.display_name,
        &policy.spec.realisation,
        policy.metadata.labels.get(ENVIRONMENT_PROVIDER_INSTANCE_LABEL).map(String::as_str),
        &providers,
    )?;
    if !is_drydock(policy) {
        // Held in memory only: the decision carries the instance, never the kind.
        policy.metadata.labels.insert(ENVIRONMENT_PROVIDER_INSTANCE_LABEL.into(), selected.instance.clone());
        return Ok(FrozenProvider::default());
    }
    // Drydock roots name the POSIX guest, independent of the admitting host OS.
    if !selected.capabilities.workspace_root.to_string_lossy().starts_with('/') {
        return Err("drydock provider workspace root must be absolute".into());
    }
    Ok(FrozenProvider {
        workspace_root: Some(selected.capabilities.workspace_root.to_string_lossy().into_owned()),
        storage_host: selected.capabilities.storage_host.clone(),
        capture: selected.capture.as_ref().map(|capture| capture.purser.clone()),
    })
}

/// What a placement decision freezes of a drydock kind's provider; nothing for any other kind.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FrozenProvider {
    pub workspace_root: Option<String>,
    pub storage_host: Option<String>,
    /// The purser scope a captured instance's vessels use.
    pub capture: Option<String>,
}

pub async fn frozen_provider(
    hosts: &dyn KindListed<ResourceHost>,
    namespace: &str,
    policy: &ResourceObject<FulfilmentKind>,
) -> Result<FrozenProvider, String> {
    if !is_drydock(policy) {
        return Ok(FrozenProvider::default());
    }
    resolve_placement_provider(hosts, namespace, &mut policy.clone()).await
}

pub async fn placement_actuator_host_ref(
    hosts: &dyn KindKeyed<ResourceHost>,
    namespace: &str,
    target: &PlacementTargetHost,
) -> Result<CanonicalHostId, String> {
    let host = authoritative_placement_host(hosts, namespace, target, "actuator routing").await?;
    Ok(flotilla_resources::acting_daemon_ref(&host))
}

/// Resolve one remote independently; callers choose which remote's forge to carry.
pub fn repository_matches_target(repository: &ResourceObject<Repository>, target: &str) -> bool {
    repository.metadata.name == target || repository.spec.matches_catalog_target(target)
}

pub fn prepared_snapshot_name(kind: &str, spec: &serde_json::Value) -> Result<String, String> {
    let suffix = flotilla_resources::content_hash(spec).map_err(|error| error.to_string())?;
    Ok(format!("{kind}-snapshot-{suffix}"))
}

/// Write `convoy`'s workflow snapshot: a WorkflowTemplate admission writes for that Convoy, which
/// that Convoy's release deletes.
pub async fn ensure_prepared_workflow_snapshot(
    templates: &dyn KindKeyed<WorkflowTemplate>,
    namespace: &str,
    name: &str,
    convoy: &str,
    spec: &WorkflowTemplateSpec,
) -> Result<(), String> {
    match templates.get(namespace, name).await {
        Ok(existing) if existing.spec == *spec => Ok(()),
        Ok(_) => Err(format!("prepared workflow snapshot {name} already exists with different contents")),
        Err(ResourceError::NotFound { .. }) => templates
            .apply(
                namespace,
                ApplyMeta::of(
                    &InputMeta::builder()
                        .name(name.to_string())
                        .labels(BTreeMap::from([
                            (
                                flotilla_resources::PREPARED_SNAPSHOT_LABEL.to_string(),
                                flotilla_resources::WORKFLOW_SNAPSHOT_KIND.to_string(),
                            ),
                            (flotilla_resources::CONVOY_LABEL.to_string(), convoy.to_string()),
                        ]))
                        .build(),
                ),
                spec.clone(),
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// Write `convoy`'s placement snapshot: a FulfilmentKind admission writes for that Convoy.
pub async fn ensure_prepared_placement_snapshot(
    kinds: &dyn KindKeyed<FulfilmentKind>,
    namespace: &str,
    name: &str,
    convoy: &str,
    spec: &FulfilmentKindSpec,
) -> Result<(), String> {
    match kinds.get_read(namespace, name).await {
        Ok(existing) if existing.object.spec == *spec => Ok(()),
        Ok(_) => Err(format!("prepared placement snapshot {name} already exists with different contents")),
        Err(ResourceError::NotFound { .. }) => kinds
            .create(
                namespace,
                &InputMeta::builder()
                    .name(name.to_string())
                    .labels(BTreeMap::from([
                        (flotilla_resources::PREPARED_SNAPSHOT_LABEL.to_string(), flotilla_resources::PLACEMENT_SNAPSHOT_KIND.to_string()),
                        (flotilla_resources::CONVOY_LABEL.to_string(), convoy.to_string()),
                    ]))
                    .build(),
                spec.clone(),
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

pub async fn ensure_repository_and_default_project_workflow(
    repositories: &dyn KindKeyed<Repository>,
    namespace: &str,
    repository_key: &RepositoryKey,
    repository_spec: &RepositorySpec,
) -> Result<(), String> {
    flotilla_store::ensure_repository(repositories, namespace, repository_key, repository_spec)
        .await
        .map(drop)
        .map_err(|error| error.to_string())
}
