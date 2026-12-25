//! Composed-image admission (ADR 0062): each vessel's ordered layer list comes
//! from the project's `image:` (else the installation defaults), its leg and
//! crew image needs, and the harness layers its roles use; admission
//! demands one image build per identity and architecture and freezes
//! `Built { identity, image_build_ref }` into the vessel's placement.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use flotilla_config::ConfigStore;
use flotilla_protocol::{HostName, PlacementDecision};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    image_build_name, image_build_records::ImageBuildRecords, image_identity, CapabilityNeed, CrewDefaults, CrewDefaultsSpec, CrewSource,
    CrewSpec, FleetDesignation, FleetDesignationSpec, FulfilmentGrant, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, Host,
    ImageBuildCapacity, ImageBuildReservation, ImageBuildSpec, ImageCacheBinding, ImageDelivery, ImageLayer, ImageLayerSource,
    ImageLayerSpec, ImageLayerTier, ImageSelection, PlacementImageSource, Project, ProjectSpec, VesselRequirement, WorkflowTemplateSpec,
    FLEET_DESIGNATION_NAME,
};

use super::support::{create_docker_placement, put_host, test_engine, test_meta, TestEngine};
use crate::in_process::InProcessDaemon;
use crate::testkits::discovery::fake_discovery;
use flotilla_admission::convoy_admission::PlacementResolution;

const NS: &str = "flotilla";

fn layer(name: &str, tier: ImageLayerTier, provides: &[&str], requires: &[&str]) -> ImageLayerSpec {
    ImageLayerSpec::builder()
        .name(name.into())
        .version("1.0.0".into())
        .tier(tier)
        .source(if tier == ImageLayerTier::Project { ImageLayerSource::Project } else { ImageLayerSource::Installation })
        .maybe_project((tier == ImageLayerTier::Project).then(|| "flotilla".to_string()))
        .maybe_from((tier == ImageLayerTier::Base).then(|| format!("ubuntu@sha256:{}", "a".repeat(64))))
        .fragment(format!("FROM ${{BASE}}\nRUN echo {name}\n"))
        .provides(provides.iter().map(|capability| capability.to_string()).collect())
        .requires(requires.iter().map(|capability| capability.to_string()).collect())
        .probe("true".into())
        .build()
}

/// Installation layers named like the shipped stdlib layers, so each shadows its always-visible
/// stdlib namesake and the catalogue keeps one base.
fn catalogue() -> Vec<ImageLayerSpec> {
    vec![
        layer("base-ubuntu-24.04", ImageLayerTier::Base, &["os:ubuntu"], &[]),
        layer("rust", ImageLayerTier::Shared, &["toolchain:rust"], &[]),
        layer("zig", ImageLayerTier::Shared, &["toolchain:zig"], &[]),
        layer("display-x11", ImageLayerTier::Shared, &["display:x11"], &[]),
        layer("crew-utilities", ImageLayerTier::AgentRuntime, &["crew:utilities"], &[]),
        layer("harness-codex", ImageLayerTier::AgentRuntime, &["harness:codex", "harness:codex@0.160.0"], &[]),
        layer("harness-claude", ImageLayerTier::AgentRuntime, &["harness:claude"], &[]),
    ]
}

struct Fixture {
    daemon: Arc<InProcessDaemon>,
    resources: ResourceReads,
    engine: TestEngine,
    _temp: tempfile::TempDir,
}

async fn fixture(layers: Vec<ImageLayerSpec>, image: Option<ImageSelection>) -> Fixture {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"image-admission\"\n").expect("daemon config");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local"))
            .await;
    let resources = daemon.resource_reads();
    let engine = test_engine(&daemon);
    create_docker_placement(&daemon, "crew-policy", "host-a", BTreeSet::new()).await;
    let kinds = resources.listed::<FulfilmentKind>();
    let mut kind = kinds.get(NS, "crew-policy").await.expect("kind");
    kind.spec.realisation = FulfilmentRealisation::DockerPerVessel { image: None };
    kinds.update(NS, &test_meta("crew-policy"), &kind.metadata.resource_version, kind.spec).await.expect("composed kind");
    set_architecture(&daemon, "host-a", "x86_64", None).await;
    for spec in layers {
        resources
            .keyed::<ImageLayer>()
            .apply(NS, flotilla_store::kind_ports::ApplyMeta::of(&test_meta(&spec.resource_name())), spec)
            .await
            .expect("layer");
    }
    resources
        .keyed::<Project>()
        .create(NS, &test_meta("flotilla"), ProjectSpec::builder().display_name("flotilla".into()).maybe_image(image).build())
        .await
        .expect("project");
    Fixture { daemon, resources, engine, _temp: temp }
}

/// Host `name` as its home describes it: running `arch`, and building images when `capacity` is
/// given. The engine reads builder hosts at every home of the daemon's decided store, so this one
/// record is what a build is demanded of; a capacity-less copy at the daemon's own home would
/// shadow it.
async fn set_architecture(daemon: &InProcessDaemon, name: &str, arch: &str, capacity: Option<ImageBuildCapacity>) {
    let held = daemon.resource_reads().keyed::<Host>().get_read(NS, name).await.ok().map(|held| held.object);
    let mut spec = held.as_ref().map(|host| host.spec.clone()).unwrap_or_default();
    if capacity.is_some() {
        spec.image_build_capacity = capacity;
    }
    let mut status = held.and_then(|host| host.status).unwrap_or_default();
    status.description = Some(
        flotilla_protocol::HostSummary::builder()
            .environment_id(flotilla_protocol::EnvironmentId::new(name))
            .node(flotilla_protocol::NodeInfo::new(flotilla_protocol::NodeId::new(name), name.to_string()))
            .system(flotilla_protocol::SystemInfo { arch: Some(arch.into()), ..Default::default() })
            .build(),
    );
    put_host(daemon, name, &spec, &status).await;
}

fn agent(role: &str, adapter: &str) -> CrewSpec {
    CrewSpec::builder()
        .role(role.into())
        .source(CrewSource::Agent {
            selector: flotilla_resources::Selector { capability: "code".into(), adapter: Some(adapter.into()), model: None, shape: None },
            prompt: None,
            brief_template: None,
        })
        .build()
}

fn vessel(name: &str, crew: Vec<CrewSpec>, needs: &[&str]) -> VesselRequirement {
    VesselRequirement::builder().name(name.into()).crew(crew).needs(needs.iter().map(|need| need.parse().expect("need")).collect()).build()
}

fn decision() -> PlacementDecision {
    PlacementDecision::builder()
        .kind("crew-policy".into())
        .target_host(flotilla_protocol::PlacementTargetHost {
            reference: flotilla_protocol::CanonicalHostId::resolved("host-a"),
            display_name: "host-a".into(),
        })
        .build()
}

/// Admit `workflow` through ConvoyCreate's placement freeze, returning the
/// convoy-level policy image and any per-vessel pins.
async fn admit(
    fixture: &Fixture,
    workflow: &WorkflowTemplateSpec,
) -> Result<(Option<PlacementImageSource>, BTreeMap<String, Option<PlacementImageSource>>), String> {
    let kind = fixture.resources.keyed::<FulfilmentKind>().get(NS, "crew-policy").await.expect("kind");
    let mut placement = PlacementResolution::selected(kind);
    let demanded = fixture.engine.image_builds.demands();
    let (pins, builds) =
        fixture.daemon.admission.join_convoy_placement_builds(NS, "flotilla", workflow, &mut placement, Some(&decision())).await?;
    assert_eq!(fixture.engine.image_builds.demands(), demanded, "planning demands nothing");
    // Admission demands its planned builds with the convoy.
    flotilla_admission::image_build::demand_planned_builds(fixture.daemon.lifecycle_reads(), &builds).await?;
    let image = docker_image(&placement.selected.expect("selected").spec);
    Ok((image, pins.into_iter().map(|(vessel, (spec, _))| (vessel, docker_image(&spec))).collect()))
}

fn docker_image(spec: &FulfilmentKindSpec) -> Option<PlacementImageSource> {
    match &spec.realisation {
        FulfilmentRealisation::DockerPerVessel { image } | FulfilmentRealisation::Drydock { image, .. } => image.clone(),
        other => panic!("an image-bearing realisation expected: {other:?}"),
    }
}

fn layer_names(build: &ImageBuildSpec) -> Vec<String> {
    build.layers.iter().map(|layer| layer.name.clone()).collect()
}

/// The build `image` names, as this home demands it.
fn build_for(fixture: &Fixture, image: &Option<PlacementImageSource>) -> ImageBuildSpec {
    let Some(PlacementImageSource::Built { identity, image_build_ref }) = image else {
        panic!("composed image is frozen as Built: {image:?}")
    };
    let spec = fixture.engine.image_builds.builds.demanded(image_build_ref).expect("read").expect("image build demanded");
    assert_eq!(&spec.identity, identity);
    assert_eq!(image_identity(&spec.layers), *identity, "the recorded identity is the layers' identity");
    assert_eq!(*image_build_ref, spec.resource_name());
    assert!(image_build_ref.starts_with(&image_build_name(identity, "amd64", &ImageDelivery::Registry { repository: String::new() }, "")));
    spec
}

// The project's selection, its project layer and the harness its roles use
// make up the image, in tier order; without a registry the placement host
// builds locally. A second admission of the same composition shares the build.
#[tokio::test(start_paused = true)]
async fn project_selection_and_harness_derivation_freeze_one_build_per_identity() {
    let mut layers = catalogue();
    layers.push(layer("flotilla-native", ImageLayerTier::Project, &["project:flotilla"], &["toolchain:rust"]));
    let fixture = fixture(layers, Some(ImageSelection { base: None, layers: vec!["rust".into()] })).await;
    let workflow = WorkflowTemplateSpec::builder().vessels(vec![vessel("work", vec![agent("coder", "codex")], &[])]).build();
    let (image, pins) = admit(&fixture, &workflow).await.expect("admit");
    assert!(pins.is_empty(), "one vessel needs no per-vessel pins");
    let build = build_for(&fixture, &image);
    assert_eq!(layer_names(&build), ["base-ubuntu-24.04", "rust", "flotilla-native", "crew-utilities", "harness-codex"]);
    assert_eq!(build.delivery, ImageDelivery::Local);
    assert_eq!(build.host_ref, "host-a");
    let (again, _) = admit(&fixture, &workflow).await.expect("readmit");
    assert_eq!(again, image);
    assert_eq!(fixture.engine.image_builds.demands().len(), 1);
}

// Installation defaults (fleet-root CrewDefaults) apply only when the project
// declares no `image:`.
#[tokio::test(start_paused = true)]
async fn installation_defaults_apply_when_the_project_declares_nothing() {
    let fixture = fixture(catalogue(), None).await;
    fixture
        .resources
        .keyed::<CrewDefaults>()
        .apply(
            NS,
            flotilla_store::kind_ports::ApplyMeta::of(&test_meta("fleet")),
            CrewDefaultsSpec { image: Some(ImageSelection { base: None, layers: vec!["zig".into()] }), ..Default::default() },
        )
        .await
        .expect("defaults");
    let workflow = WorkflowTemplateSpec::builder().vessels(vec![vessel("work", vec![agent("coder", "claude")], &[])]).build();
    let (image, _) = admit(&fixture, &workflow).await.expect("admit");
    assert_eq!(layer_names(&build_for(&fixture, &image)), ["base-ubuntu-24.04", "zig", "crew-utilities", "harness-claude"]);

    let declared = fixture.resources.keyed::<Project>().get(NS, "flotilla").await.expect("project");
    let mut spec = declared.spec.clone();
    spec.image = Some(ImageSelection { base: None, layers: vec!["rust".into()] });
    fixture
        .resources
        .keyed::<Project>()
        .update(NS, &test_meta("flotilla"), &declared.metadata.resource_version, spec)
        .await
        .expect("declare");
    let (image, _) = admit(&fixture, &workflow).await.expect("admit with project image");
    assert_eq!(layer_names(&build_for(&fixture, &image)), ["base-ubuntu-24.04", "rust", "crew-utilities", "harness-claude"]);
}

// Leg needs add shared layers by provides lookup to that vessel only; vessels
// with different images get their own pinned placements.
#[tokio::test(start_paused = true)]
async fn leg_needs_compose_per_vessel_images() {
    let fixture = fixture(catalogue(), Some(ImageSelection::default())).await;
    let workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![
            vessel("demo", vec![agent("coder", "codex")], &["display:x11"]),
            vessel("review", vec![agent("reviewer", "codex")], &[]),
        ])
        .build();
    let (_, pins) = admit(&fixture, &workflow).await.expect("admit");
    assert_eq!(pins.len(), 2, "different images pin each vessel");
    assert_eq!(layer_names(&build_for(&fixture, &pins["demo"])), ["base-ubuntu-24.04", "display-x11", "crew-utilities", "harness-codex"]);
    assert_eq!(layer_names(&build_for(&fixture, &pins["review"])), ["base-ubuntu-24.04", "crew-utilities", "harness-codex"]);
}

// #5563: the image layer a need to draw selects does not stand for the card. A host that composes
// images takes the work only once its kind grants one, and is refused by the need's name until then.
#[tokio::test(start_paused = true)]
async fn a_need_to_draw_waits_on_the_hosts_card_and_not_its_image() {
    let mut layers = catalogue();
    layers.push(layer("gpu-vulkan", ImageLayerTier::Shared, &["gpu:vulkan"], &[]));
    let fixture = fixture(layers, None).await;
    let workflow = WorkflowTemplateSpec::builder().vessels(vec![vessel("work", vec![agent("coder", "codex")], &["gpu:vulkan"])]).build();
    let needs = BTreeSet::from([CapabilityNeed::GpuVulkan]);
    let intent = flotilla_protocol::ConvoyStartIntent::builder().project_ref("flotilla".into()).build();
    let place = || fixture.daemon.admission.resolve_capability_placement(NS, "flotilla", &[], &workflow, &needs, &intent);

    let Err(refused) = place().await else { panic!("no host here can draw") };
    assert!(refused.contains("crew-policy: uncovered `gpu:vulkan`"), "{refused}");

    let kinds = fixture.resources.keyed::<FulfilmentKind>();
    let mut kind = kinds.get(NS, "crew-policy").await.expect("kind");
    kind.spec.grants.insert(FulfilmentGrant::gpu_vulkan());
    kinds.update(NS, &test_meta("crew-policy"), &kind.metadata.resource_version, kind.spec).await.expect("a card is found");
    let (placed, _) = place().await.expect("the host can draw");
    assert_eq!(placed.selected.expect("a kind").metadata.name, "crew-policy");
    let (image, _) = admit(&fixture, &workflow).await.expect("admit");
    assert_eq!(layer_names(&build_for(&fixture, &image)), ["base-ubuntu-24.04", "gpu-vulkan", "crew-utilities", "harness-codex"]);
}

// Two providers of one need, or none, refuse admission naming the need, and
// no image build is demanded.
#[tokio::test(start_paused = true)]
async fn duplicate_and_unresolvable_needs_refuse_without_builds() {
    let mut layers = catalogue();
    layers.push(layer("display-wayland", ImageLayerTier::Shared, &["display:x11"], &[]));
    let fixture = fixture(layers, None).await;
    let workflow =
        |need: &str| WorkflowTemplateSpec::builder().vessels(vec![vessel("work", vec![agent("coder", "codex")], &[need])]).build();
    let error = admit(&fixture, &workflow("display:x11")).await.expect_err("duplicate providers");
    assert!(error.contains("duplicate providers for `display:x11`: display-wayland, display-x11"), "{error}");
    let error = admit(&fixture, &workflow("toolchain:go")).await.expect_err("unresolvable");
    assert!(error.contains("unresolvable image need `toolchain:go`"), "{error}");
    assert!(fixture.engine.image_builds.demands().is_empty());
}

// PR #3178 review: a named project that is not defined refuses rather than
// composing from installation defaults the project never selected.
#[tokio::test(start_paused = true)]
async fn missing_project_refuses_instead_of_using_installation_defaults() {
    let fixture = fixture(catalogue(), None).await;
    fixture.resources.keyed::<Project>().delete(NS, "flotilla").await.expect("delete project");
    let workflow = WorkflowTemplateSpec::builder().vessels(vec![vessel("work", vec![agent("coder", "codex")], &[])]).build();
    let error = admit(&fixture, &workflow).await.expect_err("missing project");
    assert!(error.contains("project `flotilla` is not defined"), "{error}");
    assert!(fixture.engine.image_builds.demands().is_empty());
}

// With a fleet image cache, the lowest-named same-architecture builder pushes
// to the registry, whichever host the vessel is placed on.
#[tokio::test(start_paused = true)]
async fn registry_delivery_uses_the_deterministic_builder() {
    let fixture = fixture(catalogue(), None).await;
    let builder = |slots| {
        Some(ImageBuildCapacity::Builder {
            architecture: "amd64".into(),
            slots,
            reservation: ImageBuildReservation { cpu: 2, disk_bytes: 1 << 30 },
        })
    };
    let workflow = WorkflowTemplateSpec::builder().vessels(vec![vessel("work", vec![agent("coder", "codex")], &[])]).build();
    let (local, _) = admit(&fixture, &workflow).await.expect("local admission before a registry exists");
    let local = build_for(&fixture, &local);
    assert_eq!(local.delivery, ImageDelivery::Local);
    assert!(local.resource_name().ends_with("-host-a"), "local builds carry their builder: {}", local.resource_name());
    set_architecture(&fixture.daemon, "udder", "x86_64", builder(1)).await;
    set_architecture(&fixture.daemon, "feta", "x86_64", builder(2)).await;
    set_architecture(&fixture.daemon, "arm", "aarch64", None).await;
    fixture
        .resources
        .keyed::<FleetDesignation>()
        .apply(
            NS,
            flotilla_store::kind_ports::ApplyMeta::of(&test_meta(FLEET_DESIGNATION_NAME)),
            FleetDesignationSpec {
                fleet: None,
                project: "flotilla".into(),
                image_cache: Some(ImageCacheBinding {
                    repository: "registry.test/flotilla/crew-images".into(),
                    pull_credential: "pull".into(),
                    push_credential: "push".into(),
                }),
                homes: vec!["0".repeat(64)],
                people: Vec::new(),
            },
        )
        .await
        .expect("fleet");
    let (image, _) = admit(&fixture, &workflow).await.expect("admit");
    let build = build_for(&fixture, &image);
    assert_ne!(build.resource_name(), local.resource_name(), "a registry configured later demands a registry build");
    assert_eq!(fixture.engine.image_builds.demands().len(), 2);
    assert_eq!(build.host_ref, "feta");
    assert_eq!(build.delivery, ImageDelivery::Registry { repository: "registry.test/flotilla/crew-images".into() });
}

const CLOUD_SIZE: flotilla_resources::CloudSandboxSize =
    flotilla_resources::CloudSandboxSize { cpus: 4, memory_bytes: 8 << 30, disk_bytes: Some(20 << 30) };

/// Turn the fixture's kind into a drydock kind that leaves its image to composition.
async fn make_drydock(fixture: &Fixture) {
    let kinds = fixture.resources.listed::<FulfilmentKind>();
    let mut kind = kinds.get(NS, "crew-policy").await.expect("kind");
    kind.spec.host_ref = String::new();
    kind.spec.realisation = FulfilmentRealisation::Drydock {
        drydock: flotilla_resources::PublicationId { scope: "drydock:lab".into(), name: "drydock/api".into() },
        provider: "docker".into(),
        image: None,
        size: CLOUD_SIZE,
    };
    kinds.update(NS, &test_meta("crew-policy"), &kind.metadata.resource_version, kind.spec).await.expect("drydock kind");
    // host-a's flotillad drives the drydockd the kind names.
    let held = fixture.daemon.resource_reads().keyed::<Host>().get_read(NS, "host-a").await.expect("host-a").object;
    let mut status = held.status.unwrap_or_default();
    let provider = flotilla_protocol::provider::ProviderAdvertisement {
        instance: "docker".into(),
        kind: Some(flotilla_protocol::provider::ProviderKind::new(
            flotilla_protocol::provider::EnvironmentClass::CloudSandbox,
            "docker_engine",
        )),
        readiness: flotilla_protocol::provider::ProviderReadiness::Ready,
        drydock: Some(flotilla_resources::PublicationId { scope: "drydock:lab".into(), name: "drydock/api".into() }),
        capture: None,
        ..Default::default()
    };
    status.capabilities.insert(flotilla_resources::ENVIRONMENT_PROVIDERS_CAPABILITY.into(), serde_json::json!([provider]));
    put_host(&fixture.daemon, "host-a", &held.spec, &status).await;
}

async fn declare_image_cache(resources: &ResourceReads) {
    resources
        .keyed::<FleetDesignation>()
        .apply(
            NS,
            flotilla_store::kind_ports::ApplyMeta::of(&test_meta(FLEET_DESIGNATION_NAME)),
            FleetDesignationSpec {
                fleet: None,
                project: "flotilla".into(),
                image_cache: Some(ImageCacheBinding {
                    repository: "registry.test/flotilla/crew-images".into(),
                    pull_credential: "pull".into(),
                    push_credential: "push".into(),
                }),
                homes: vec!["0".repeat(64)],
                people: Vec::new(),
            },
        )
        .await
        .expect("fleet");
}

// A drydock kind without an image runs each vessel's composed image: built for the drydock
// platform (amd64), whatever the placement host runs, by a builder that declares amd64
// (here an arm64 host building emulated), pushed to the image cache, and frozen with the
// kind's size.
#[tokio::test(start_paused = true)]
async fn drydock_composed_image_builds_for_amd64_through_the_image_cache() {
    let fixture = fixture(catalogue(), None).await;
    make_drydock(&fixture).await;
    set_architecture(&fixture.daemon, "host-a", "aarch64", None).await;
    let amd64_builder = ImageBuildCapacity::Builder {
        architecture: "amd64".into(),
        slots: 1,
        reservation: ImageBuildReservation { cpu: 2, disk_bytes: 1 << 30 },
    };
    set_architecture(&fixture.daemon, "kiwi", "aarch64", Some(amd64_builder)).await;
    declare_image_cache(&fixture.resources).await;
    let workflow = WorkflowTemplateSpec::builder().vessels(vec![vessel("work", vec![agent("coder", "codex")], &[])]).build();
    let (image, pins) = admit(&fixture, &workflow).await.expect("admit");
    assert!(pins.is_empty());
    let spec = build_for(&fixture, &image);
    assert_eq!(spec.architecture, "amd64");
    assert_eq!(spec.host_ref, "kiwi");
    assert_eq!(spec.delivery, ImageDelivery::Registry { repository: "registry.test/flotilla/crew-images".into() });
    let kind = fixture.resources.keyed::<FulfilmentKind>().get(NS, "crew-policy").await.expect("kind");
    let mut placement = PlacementResolution::selected(kind);
    fixture.daemon.admission.join_convoy_placement_builds(NS, "flotilla", &workflow, &mut placement, None).await.expect("join");
    assert!(
        matches!(
            placement.selected.expect("selected").spec.realisation,
            FulfilmentRealisation::Drydock { image: Some(PlacementImageSource::Built { .. }), size, .. } if size == CLOUD_SIZE
        ),
        "the frozen kind keeps its drydock realisation and size"
    );
}

// Without a fleet image cache a drydock provider cannot read a composed image, so admission
// refuses the kind, naming the missing `image_cache`, and plans no build.
#[tokio::test(start_paused = true)]
async fn drydock_composed_image_without_an_image_cache_is_refused() {
    let fixture = fixture(catalogue(), None).await;
    make_drydock(&fixture).await;
    let workflow = WorkflowTemplateSpec::builder().vessels(vec![vessel("work", Vec::new(), &[])]).build();
    let refused = match fixture.daemon.admission.resolve_created_convoy_placement(NS, "flotilla", &[], &workflow, Some("crew-policy")).await
    {
        Ok(placement) => {
            assert!(placement.selected.is_none(), "a drydock kind without an image cache must not be selected");
            placement.refused_candidates.into_iter().map(|candidate| candidate.reason).collect::<Vec<_>>().join("\n")
        }
        Err(error) => error,
    };
    assert!(refused.contains("declares no `image_cache`"), "{refused}");
    let error = admit(&fixture, &workflow).await.expect_err("no build is planned without an image cache");
    assert!(error.contains("declares no `image_cache`"), "{error}");
    assert!(fixture.engine.image_builds.demands().is_empty());
}
