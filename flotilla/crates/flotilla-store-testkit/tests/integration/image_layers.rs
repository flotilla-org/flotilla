use std::collections::{BTreeMap, BTreeSet};

use flotilla_provisioning_testkit::{EngineReads, ENGINE_NAMESPACE as NS};
use flotilla_resources::{
    image_identity, resolve_image, ImageCatalogue, ImageLayer, ImageLayerSource, ImageLayerSpec, ImageLayerTier, ImageRequest,
};
use flotilla_store::kind_ports::ApplyMeta;

/// An installation layer: the shipped stdlib layers are code-backed and always listed, so a test
/// layer named like one shadows it rather than colliding with it.
fn layer(name: &str, tier: ImageLayerTier, provides: &[&str]) -> ImageLayerSpec {
    ImageLayerSpec::builder()
        .name(name.into())
        .version("1.0.0".into())
        .tier(tier)
        .source(ImageLayerSource::Installation)
        .maybe_from((tier == ImageLayerTier::Base).then(|| format!("ubuntu@sha256:{}", "a".repeat(64))))
        .fragment(format!("FROM ${{BASE}}\nRUN echo {name}\n"))
        .provides(provides.iter().map(|capability| capability.to_string()).collect())
        .probe("true".into())
        .build()
}

// Behaviour (ADR 0062): ImageLayer is a validated federated Definition. Invalid definitions are
// refused on apply, and identity survives the stored round trip.
#[tokio::test(start_paused = true)]
async fn layer_definition_contract() {
    let engine = EngineReads::open("home-a");
    let layers = engine.keyed::<ImageLayer>();
    let base = layer("base-ubuntu", ImageLayerTier::Base, &["os:ubuntu"]);
    layers.apply(NS, ApplyMeta::named(base.resource_name()), base.clone()).await.expect("apply definition");
    let stored = layers.get(NS, &base.resource_name()).await.expect("get definition").spec;
    assert_eq!(stored, base);
    assert_eq!(image_identity(std::slice::from_ref(&stored)), image_identity(std::slice::from_ref(&base)));

    let mut invalid = base.clone();
    invalid.fragment = "FROM ubuntu:latest\n".into();
    assert!(
        layers.apply(NS, ApplyMeta::named(base.resource_name()), invalid).await.is_err(),
        "the fragment FROM contract is validated on apply"
    );
    assert_eq!(layers.get(NS, &base.resource_name()).await.expect("unchanged definition").spec, base);

    // The shipped stdlib layers are always listed beside the stored ones; only the stored ones are under test.
    let all: Vec<_> = engine
        .listed::<ImageLayer>()
        .definitions(NS)
        .await
        .expect("list")
        .into_iter()
        .filter(|layer| !flotilla_resources::builtins::is_builtin("ImageLayer", &layer.metadata.name))
        .collect();
    let catalogue = ImageCatalogue::new(all.iter().map(|layer| layer.spec.clone()));
    assert_eq!(catalogue.layers(), std::slice::from_ref(&base), "the stored layer is the catalogue");
}

// Behaviour: admission resolves against every home's catalogue, so a layer authored at another
// home is selectable here with the same identity.
#[tokio::test(start_paused = true)]
async fn replicated_layers_resolve_with_the_authored_identity() {
    let engine = EngineReads::open("home-a");
    let remote = engine.other_home("home-b");
    let authored = [
        layer("base-ubuntu-24.04", ImageLayerTier::Base, &["os:ubuntu"]),
        layer("crew-utilities", ImageLayerTier::AgentRuntime, &["crew:utilities"]),
        layer("display-x11", ImageLayerTier::Shared, &["display:x11"]),
    ];
    for spec in &authored {
        remote.definition::<ImageLayer>(&spec.resource_name(), &spec.clone()).await;
    }
    engine.receive(&remote);
    let merged = engine.listed::<ImageLayer>().definitions(NS).await.expect("merged definitions");
    let catalogue = ImageCatalogue::new(merged.iter().map(|layer| layer.spec.clone()));
    let request = ImageRequest::builder().project("flotilla".into()).needs(BTreeSet::from(["display:x11".to_string()])).build();
    let resolved = resolve_image(&catalogue, &request).expect("resolve from replicas");
    assert_eq!(
        resolved.layers.iter().map(|layer| layer.name.as_str()).collect::<Vec<_>>(),
        ["base-ubuntu-24.04", "display-x11", "crew-utilities"]
    );
    let expected = [authored[0].clone(), authored[2].clone(), authored[1].clone()];
    assert_eq!(resolved.identity, image_identity(&expected));
}

// Behaviour: namespaced host privilege needs retain their host-sensitive typed
// meaning; serializing legacy spellings writes the current namespaced vocabulary.
#[test]
fn namespaced_host_needs_preserve_privilege_checks() {
    use flotilla_resources::CapabilityNeed;
    for (old, current, expected) in [
        ("gui_session", "display:gui-session", CapabilityNeed::GuiSession),
        ("gpu", "hardware:gpu", CapabilityNeed::Gpu),
        ("host_devices", "hardware:host-devices", CapabilityNeed::HostDevices),
        ("host_account_reach", "account:host", CapabilityNeed::HostAccountReach),
        ("container_runtime", "runtime:container", CapabilityNeed::ContainerRuntime),
    ] {
        assert_eq!(old.parse::<CapabilityNeed>().expect("old need"), expected);
        assert_eq!(current.parse::<CapabilityNeed>().expect("current need"), expected);
        assert_eq!(serde_json::to_value(expected).expect("new need"), current);
    }
    let device = "hardware:device".parse::<CapabilityNeed>().expect("open hardware need");
    assert!(!flotilla_resources::capabilities::CapabilityDeclarations::default().image_gives(&device));
}

// Behaviour: exact and unversioned open harness needs use probed versions for
// host-direct placements, consistently with the implicit minimum-version need.
#[test]
fn open_harness_needs_use_host_probes() {
    use flotilla_resources::{CapabilityNeed, FulfilmentFacts, HarnessFacts};
    let facts = FulfilmentFacts {
        harnesses: BTreeMap::from([("codex".into(), HarnessFacts { version: "0.160.0".into(), ..Default::default() })]),
        ..Default::default()
    };
    for need in ["harness:codex", "harness:codex@0.160.0"] {
        let need = need.parse::<CapabilityNeed>().expect("open need");
        assert!(need.covered_by(&Default::default(), &BTreeSet::new(), Some(&facts)));
        assert!(!need.covered_by(&Default::default(), &BTreeSet::new(), None));
    }
    assert!(!"harness:codex@0.159.0".parse::<CapabilityNeed>().expect("exact need").covered_by(
        &Default::default(),
        &BTreeSet::new(),
        Some(&facts)
    ));
}
