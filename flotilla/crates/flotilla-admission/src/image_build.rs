//! Demand-side composed images (ADR 0062). Admission resolves each vessel's
//! ordered layer list and demands, at its home, the one image build for that
//! identity and the placement architecture. Executing builds belongs to the
//! builder; this module never runs one.
use flotilla_resources::image_architecture::{canonical_image_architecture, host_architecture};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_resources::{
    canonical_host_id, image_build_name, image_build_records::ImageBuildRecords, lifecycle_reads::LifecycleReads, CapabilityNeed,
    CrewSource, FleetDesignation, Host, ImageBuildCapacity, ImageBuildReservation, ImageBuildSpec, ImageCatalogue, ImageDelivery,
    ImageLayer, ImageRequest, ImageSelection, ResolvedImage, ResourceError, ResourceObject, ResourceProvenance, VesselRequirement,
    FLEET_DESIGNATION_NAME,
};
use flotilla_store::{
    kind_ports::{KindKeyed, KindListed},
    StoreQuery,
};

/// Builds on hosts that predate `image_build_capacity` reserve this much.
const DEFAULT_BUILD_RESERVATION: ImageBuildReservation = ImageBuildReservation { cpu: 1, disk_bytes: 1024 * 1024 * 1024 };

/// The inputs of one vessel's composition: the project's declared selection,
/// the installation defaults, the vessel's image needs (its leg needs, its
/// crews' image needs, which already carry convoy `--need`) and the harness
/// adapters its crew roles resolve to.
pub fn vessel_image_request(
    project: &str,
    selection: Option<&ImageSelection>,
    defaults: Option<&ImageSelection>,
    vessel: &VesselRequirement,
) -> Result<ImageRequest, String> {
    let needs = vessel
        .needs
        .iter()
        .chain(vessel.crew.iter().flat_map(|crew| &crew.needs))
        .filter(|need| need.is_image_need())
        .map(CapabilityNeed::capability_string)
        .collect::<BTreeSet<_>>();
    let harness_adapters = flotilla_agent::adapter::required_agent_adapters(
        vessel.crew.iter().filter(|crew| matches!(crew.source, CrewSource::Agent { .. })),
    )?;
    Ok(ImageRequest::builder()
        .project(project.to_string())
        .maybe_selection(selection.cloned())
        .maybe_defaults(defaults.cloned())
        .needs(needs)
        .harness_adapters(harness_adapters)
        .build())
}

/// Every resolvable layer record visible to this namespace, replicas
/// included. Records being deleted and definitions whose replicas disagree
/// are not resolvable; retired records are kept here and dropped by
/// [`ImageCatalogue::from_specs`].
///
/// Admission ([`read_image_catalogue`]) and `flotilla image check` both read
/// the catalogue through this function, so a check of the default branch
/// reproduces admission's identity.
pub async fn declared_image_layers(
    layers: &dyn KindListed<ImageLayer>,
    namespace: &str,
) -> Result<Vec<ResourceObject<ImageLayer>>, String> {
    Ok(layers
        .query(
            namespace,
            &StoreQuery { include_replicas: true, suppress_self_origin: false, merged_definitions: true, ..Default::default() },
        )
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|source| source.object)
        .filter(|layer| {
            layer.metadata.deletion_timestamp.is_none() && layer.metadata.merge.as_ref().is_none_or(|merge| merge.conflicts.is_empty())
        })
        .collect())
}

/// Every current layer definition visible to this namespace, replicas
/// included (see [`declared_image_layers`]).
pub async fn read_image_catalogue(layers: &dyn KindListed<ImageLayer>, namespace: &str) -> Result<ImageCatalogue, String> {
    Ok(ImageCatalogue::from_specs(declared_image_layers(layers, namespace).await?.iter().map(|layer| &layer.spec)))
}

/// One record per host name, preferring the authoritative local copy.
async fn host_records(hosts: &dyn KindListed<Host>, namespace: &str) -> Result<Vec<ResourceObject<Host>>, String> {
    let mut resolved = BTreeMap::<String, (bool, ResourceObject<Host>)>::new();
    for source in hosts.listed(namespace).await.map_err(|error| error.to_string())? {
        let local = matches!(source.provenance, ResourceProvenance::Local);
        let name = source.object.metadata.name.clone();
        if resolved.get(&name).is_none_or(|(existing_local, _)| local && !existing_local) {
            resolved.insert(name, (local, source.object));
        }
    }
    Ok(resolved.into_values().map(|(_, host)| host).collect())
}

/// The ImageBuild name a composed identity uses on a placement: the
/// registry build when a fleet image cache is declared, otherwise the
/// placement host's own local build.
pub fn expected_build_name(
    identity: &str,
    architecture: &str,
    image_cache: Option<&flotilla_resources::ImageCacheBinding>,
    placement_host: &str,
) -> String {
    match image_cache {
        Some(cache) => image_build_name(identity, architecture, &ImageDelivery::Registry { repository: cache.repository.to_string() }, ""),
        None => image_build_name(identity, architecture, &ImageDelivery::Local, placement_host),
    }
}

/// The fleet image cache, if declared.
pub async fn fleet_image_cache(
    designations: &dyn KindKeyed<FleetDesignation>,
    namespace: &str,
) -> Result<Option<flotilla_resources::ImageCacheBinding>, String> {
    match designations.get(namespace, FLEET_DESIGNATION_NAME).await {
        Ok(fleet) => Ok(fleet.spec.image_cache),
        Err(ResourceError::NotFound { .. }) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn placement_architecture<'a>(
    hosts: &'a [ResourceObject<Host>],
    placement_host: &str,
) -> Result<(&'a ResourceObject<Host>, String), String> {
    let canonical = canonical_host_id(hosts.iter(), placement_host)?.map_or_else(|| placement_host.to_string(), |host| host.to_string());
    let host = hosts
        .iter()
        .find(|host| host.metadata.name == canonical)
        .ok_or_else(|| format!("image placement host `{placement_host}` is unknown"))?;
    let architecture = host_architecture(host).ok_or_else(|| format!("image placement host `{placement_host}` architecture is unknown"))?;
    Ok((host, architecture))
}

fn builder_slot(capacity: Option<&ImageBuildCapacity>, architecture: &str) -> Option<ImageBuildReservation> {
    match capacity {
        Some(ImageBuildCapacity::Builder { architecture: builds, slots, reservation })
            if *slots > 0 && canonical_image_architecture(builds) == architecture =>
        {
            Some(reservation.clone())
        }
        _ => None,
    }
}

/// The deterministic builder and delivery for a new build, so concurrent
/// admissions on different hosts converge on one ImageBuild spec: with a
/// declared image cache, the lowest-named same-architecture host with builder
/// slots pushes to the registry; without one, the placement host builds and
/// keeps the image locally.
pub fn choose_builder(
    hosts: &[ResourceObject<Host>],
    placement: &ResourceObject<Host>,
    architecture: &str,
    image_cache: Option<&flotilla_resources::ImageCacheBinding>,
) -> Result<(String, ImageDelivery, ImageBuildReservation), String> {
    match image_cache {
        Some(cache) => registry_builder(hosts, architecture, cache),
        None => {
            let reservation = match &placement.spec.image_build_capacity {
                // An absent declaration preserves placement-host builds.
                None => DEFAULT_BUILD_RESERVATION,
                declared => builder_slot(declared.as_ref(), architecture).ok_or_else(|| {
                    format!(
                        "placement host `{}` cannot build {architecture} images and no fleet image cache is declared",
                        placement.metadata.name
                    )
                })?,
            };
            Ok((placement.metadata.name.clone(), ImageDelivery::Local, reservation))
        }
    }
}

/// The lowest-named host whose declared builder capacity covers `architecture`, pushing to the
/// image cache. A declaration is the operator's word that the host builds that architecture,
/// natively or emulated, so the host's own architecture does not filter it.
fn registry_builder(
    hosts: &[ResourceObject<Host>],
    architecture: &str,
    cache: &flotilla_resources::ImageCacheBinding,
) -> Result<(String, ImageDelivery, ImageBuildReservation), String> {
    let mut builders = hosts
        .iter()
        .filter_map(|host| {
            builder_slot(host.spec.image_build_capacity.as_ref(), architecture).map(|reservation| (host.metadata.name.clone(), reservation))
        })
        .collect::<Vec<_>>();
    builders.sort_by(|left, right| left.0.cmp(&right.0));
    let (host, reservation) =
        builders.into_iter().next().ok_or_else(|| format!("no host can build images for architecture {architecture}"))?;
    Ok((host, ImageDelivery::Registry { repository: cache.repository.to_string() }, reservation))
}

/// Why a cloud kind that runs the composed image cannot place without a fleet image cache.
pub const CLOUD_IMAGE_CACHE_MISSING: &str =
    "a drydock kind runs its vessel's composed image from the fleet image cache, and FleetDesignation declares no `image_cache`";

/// The image build a vessel's composed image uses on its placement: its name, and what to
/// demand under it unless the build is already demanded or launched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedImageBuild {
    pub name: String,
    pub spec: ImageBuildSpec,
}

/// Plan, without writing, the image build for `resolved` on the placement host's architecture.
pub async fn plan_image_build(
    hosts: &dyn KindListed<Host>,
    designations: &dyn KindKeyed<FleetDesignation>,
    namespace: &str,
    resolved: &ResolvedImage,
    placement_host: &str,
) -> Result<PlannedImageBuild, String> {
    plan_image_build_for(hosts, designations, namespace, resolved, placement_host, None).await
}

/// [`plan_image_build`] for an explicit architecture (`flotilla image check
/// --arch`). Another architecture than the placement host's needs the fleet
/// image cache: local delivery builds on, and for, the placement host.
pub async fn plan_image_build_for(
    hosts: &dyn KindListed<Host>,
    designations: &dyn KindKeyed<FleetDesignation>,
    namespace: &str,
    resolved: &ResolvedImage,
    placement_host: &str,
    architecture: Option<&str>,
) -> Result<PlannedImageBuild, String> {
    let hosts = host_records(hosts, namespace).await?;
    let (placement, placement_architecture) = placement_architecture(&hosts, placement_host)?;
    let image_cache = fleet_image_cache(designations, namespace).await?;
    let architecture = match architecture.map(canonical_image_architecture) {
        Some(requested) if requested != placement_architecture && image_cache.is_none() => {
            return Err(format!(
                "no fleet image cache is declared, so images build on `{}` for {placement_architecture} only, not {requested}",
                placement.metadata.name
            ));
        }
        Some(requested) => requested.to_string(),
        None => placement_architecture,
    };
    let name = expected_build_name(&resolved.identity, &architecture, image_cache.as_ref(), &placement.metadata.name);
    planned_build(resolved, name, &architecture, choose_builder(&hosts, placement, &architecture, image_cache.as_ref())?)
}

/// Plan, without writing, a cloud vessel's image build: built for the cloud platform and pushed
/// to the fleet image cache, the only place a cloud provider reads it from.
pub async fn plan_cloud_image_build(
    hosts: &dyn KindListed<Host>,
    designations: &dyn KindKeyed<FleetDesignation>,
    namespace: &str,
    resolved: &ResolvedImage,
) -> Result<PlannedImageBuild, String> {
    let cache = fleet_image_cache(designations, namespace).await?.ok_or(CLOUD_IMAGE_CACHE_MISSING)?;
    let architecture = flotilla_resources::realisation_settings::CLOUD_SANDBOX_ARCHITECTURE;
    let name = expected_build_name(&resolved.identity, architecture, Some(&cache), "");
    let hosts = host_records(hosts, namespace).await?;
    planned_build(resolved, name, architecture, registry_builder(&hosts, architecture, &cache)?)
}

fn planned_build(
    resolved: &ResolvedImage,
    name: String,
    architecture: &str,
    (host_ref, delivery, reservation): (String, ImageDelivery, ImageBuildReservation),
) -> Result<PlannedImageBuild, String> {
    let spec = ImageBuildSpec::builder()
        .identity(resolved.identity.clone())
        .architecture(architecture.to_string())
        .layers(resolved.layers.clone())
        .host_ref(host_ref)
        .delivery(delivery)
        .reservation(reservation)
        .build();
    debug_assert_eq!(spec.resource_name(), name);
    Ok(PlannedImageBuild { name, spec })
}

/// Demand the planned builds at this home once admission has passed every refusal. A build this
/// home already demands is left as it is; one already launched elsewhere is demanded as launched,
/// so every home's demand names the same builder. Returns the names this call demanded, so a
/// failed commit can withdraw them again.
pub async fn demand_planned_builds(reads: Arc<dyn LifecycleReads>, planned: &[PlannedImageBuild]) -> Result<Vec<String>, String> {
    // An admission that plans no build reads no image builds.
    if planned.is_empty() {
        return Ok(Vec::new());
    }
    let planned = planned.to_vec();
    tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        let builds = reads.image_builds()?;
        let mut demanded = Vec::new();
        for build in &planned {
            if demanded.contains(&build.name) {
                continue;
            }
            let written = builds.demanded(&build.name).and_then(|held| match held {
                Some(_) => Ok(false),
                None => {
                    let spec = builds.get(&build.name)?.map_or_else(|| build.spec.clone(), |launched| launched.spec);
                    builds.demand(&build.name, &spec)
                }
            });
            match written {
                Ok(true) => demanded.push(build.name.clone()),
                Ok(false) => {}
                Err(error) => {
                    withdraw(builds, &demanded);
                    return Err(format!("demand image build {}: {error}", build.name));
                }
            }
        }
        Ok(demanded)
    }))
    .await
    .map_err(|error| format!("demand image builds: {error}"))?
}

/// Best-effort withdrawal of the demands an abandoned admission wrote.
pub async fn withdraw_demanded_builds(reads: Arc<dyn LifecycleReads>, demanded: &[String]) {
    if demanded.is_empty() {
        return;
    }
    let demanded = demanded.to_vec();
    let withdrawn =
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.image_builds().map(|builds| withdraw(builds, &demanded))))
            .await;
    if let Err(error) = withdrawn.map_err(|error| error.to_string()).and_then(|withdrawn| withdrawn) {
        tracing::warn!(%error, "could not withdraw an abandoned admission's image build demands");
    }
}

fn withdraw(builds: &dyn ImageBuildRecords, demanded: &[String]) {
    for name in demanded {
        if let Err(error) = builds.withdraw(name) {
            tracing::warn!(image_build = %name, %error, "could not withdraw an abandoned admission's image build demand");
        }
    }
}

#[cfg(test)]
mod tests {
    use flotilla_resources::{HostSpec, HostStatus, ImageCacheBinding};

    use super::*;

    fn host(name: &str, arch: Option<&str>, capacity: Option<ImageBuildCapacity>) -> ResourceObject<Host> {
        let mut status = HostStatus::default();
        if let Some(arch) = arch {
            status.description = Some(
                flotilla_protocol::HostSummary::builder()
                    .environment_id(flotilla_protocol::EnvironmentId::new(name))
                    .node(flotilla_protocol::NodeInfo::new(flotilla_protocol::NodeId::new(name), name.to_string()))
                    .system(flotilla_protocol::SystemInfo { arch: Some(arch.into()), ..Default::default() })
                    .build(),
            );
        }
        ResourceObject {
            metadata: flotilla_resources::ObjectMeta {
                name: name.into(),
                namespace: "flotilla".into(),
                resource_version: "1".into(),
                labels: BTreeMap::new(),
                annotations: BTreeMap::new(),
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: flotilla_store_testkit::fixed_now(),
                merge: None,
            },
            spec: HostSpec { image_build_capacity: capacity, ..HostSpec::default() },
            status: Some(status),
        }
    }

    // A definition every home stores a copy of (a project layer each home syncs) reads as one
    // definition, not as a clash of its copies: admission refused the governor's placement with
    // "image layer `wheelhouse` version `1.1.0` is defined twice".
    #[tokio::test(start_paused = true)]
    async fn layer_stored_by_two_homes_reads_once() {
        use flotilla_resources::{ImageLayerResourceSpec, ImageLayerSource, ImageLayerSpec, ImageLayerTier, InputMeta};
        let engine = flotilla_provisioning_testkit::EngineReads::open("kiwi");
        let layer = ImageLayerSpec::builder()
            .name("wheelhouse".into())
            .version("1.1.0".into())
            .tier(ImageLayerTier::Project)
            .source(ImageLayerSource::Project)
            .project("wheelhouse".into())
            .fragment("FROM ${BASE}\nRUN echo wheelhouse\n".into())
            .provides(["project:wheelhouse".to_string()].into())
            .probe("true".into())
            .build();
        let name = layer.resource_name();
        let spec = ImageLayerResourceSpec::from(layer);
        engine
            .keyed::<ImageLayer>()
            .create("flotilla", &InputMeta::builder().name(name.clone()).build(), spec.clone())
            .await
            .expect("kiwi's copy");
        let feta = engine.other_home("feta");
        feta.definition::<ImageLayer>(&name, &spec).await;
        engine.receive(&feta);

        let layers = declared_image_layers(&*engine.listed(), "flotilla").await.expect("layers");
        assert_eq!(layers.iter().filter(|layer| layer.metadata.name == name).count(), 1, "one definition per name");
        let catalogue = read_image_catalogue(&*engine.listed(), "flotilla").await.expect("catalogue");
        assert_eq!(catalogue.layers().iter().filter(|layer| layer.name == "wheelhouse").count(), 1);
        let clashes = catalogue.effective("wheelhouse").check().err().unwrap_or_default();
        assert!(
            !clashes.iter().any(|error| matches!(error, flotilla_resources::ImageResolutionError::Clash { .. })),
            "no clash: {clashes:?}"
        );
    }

    fn builder(arch: &str, slots: u32) -> Option<ImageBuildCapacity> {
        Some(ImageBuildCapacity::Builder {
            architecture: arch.into(),
            slots,
            reservation: ImageBuildReservation { cpu: 2, disk_bytes: 4096 },
        })
    }

    fn cache() -> ImageCacheBinding {
        ImageCacheBinding {
            repository: "registry.test/flotilla/crew-images".into(),
            pull_credential: "pull".into(),
            push_credential: "push".into(),
        }
    }

    // Design §3: with a registry, every admitter picks the lowest-named
    // same-architecture builder with free slots, whatever host it places on;
    // without one, the placement host builds locally (an absent capacity
    // declaration keeps the historical default reservation, an explicit
    // refusal or zero slots refuses).
    #[test]
    fn builder_choice_is_deterministic() {
        let hosts = vec![
            host("udder", Some("x86_64"), builder("amd64", 1)),
            host("feta", Some("x86_64"), builder("amd64", 2)),
            host("arm", Some("aarch64"), builder("arm64", 4)),
            host("busy", Some("x86_64"), builder("amd64", 0)),
            host("kiwi", Some("x86_64"), Some(ImageBuildCapacity::None)),
            host("plain", Some("x86_64"), None),
        ];
        for placement in &hosts[..2] {
            let (builder, delivery, reservation) = choose_builder(&hosts, placement, "amd64", Some(&cache())).expect("builder");
            assert_eq!(builder, "feta");
            assert_eq!(delivery, ImageDelivery::Registry { repository: cache().repository.into() });
            assert_eq!(reservation.cpu, 2);
        }
        assert!(choose_builder(&hosts, &hosts[0], "riscv64", Some(&cache())).expect_err("no builder").contains("riscv64"));
        let local = |name: &str| choose_builder(&hosts, hosts.iter().find(|host| host.metadata.name == name).expect("host"), "amd64", None);
        assert_eq!(local("udder").expect("udder").0, "udder");
        assert_eq!(local("udder").expect("udder").1, ImageDelivery::Local);
        assert_eq!(local("plain").expect("plain").2, DEFAULT_BUILD_RESERVATION);
        assert!(local("kiwi").expect_err("refused").contains("no fleet image cache"));
        assert!(local("busy").is_err());
    }

    // Leg needs, crew image needs and the crews' harness adapters form the
    // request; host needs (hardware) never reach the image.
    #[test]
    fn vessel_request_unites_leg_and_crew_image_needs() {
        let crew = flotilla_resources::CrewSpec::builder()
            .role("coder".into())
            .source(CrewSource::Agent {
                selector: flotilla_resources::Selector {
                    capability: "code".into(),
                    adapter: Some("codex".into()),
                    model: None,
                    shape: None,
                },
                prompt: None,
                brief_template: None,
            })
            .needs(BTreeSet::from([CapabilityNeed::Gpu, "toolchain:zig".parse().expect("need")]))
            .build();
        let vessel = VesselRequirement::builder()
            .name("work".into())
            .crew(vec![crew])
            .needs(BTreeSet::from(["display:x11".parse().expect("need")]))
            .build();
        let selection = ImageSelection { base: None, layers: vec!["rust".into()] };
        let request = vessel_image_request("flotilla", Some(&selection), None, &vessel).expect("request");
        assert_eq!(request.project, "flotilla");
        assert_eq!(request.selection, Some(selection));
        assert_eq!(request.needs, BTreeSet::from(["display:x11".to_string(), "toolchain:zig".to_string()]));
        assert_eq!(request.harness_adapters, BTreeSet::from(["codex".to_string()]));
    }
}
