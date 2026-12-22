use std::collections::BTreeSet;

use hegel::generators as gs;

use super::*;
use crate::image_layer::tests::{base, layer};

fn spec() -> ImageBuildSpec {
    let layers = vec![base(), layer("rust", "1.99.0", ImageLayerTier::Shared, &["toolchain:rust"], &[])];
    ImageBuildSpec::builder()
        .identity(image_identity(&layers))
        .architecture("amd64".into())
        .layers(layers)
        .host_ref("feta".into())
        .delivery(ImageDelivery::Registry { repository: "forgejo.lab.test/flotilla/crew-images".into() })
        .reservation(ImageBuildReservation { cpu: 4, disk_bytes: 1 << 30 })
        .build()
}

// Registry builds are named by identity and architecture; local builds live
// only on their builder, so their names also carry the (sanitised) host, and
// a registry configured later creates a distinct Registry build.
#[test]
fn local_build_names_carry_their_builder() {
    let registry = spec();
    let local = ImageBuildSpec { delivery: ImageDelivery::Local, host_ref: "Feta.lab".into(), ..spec() };
    let hex = &registry.identity["sha256:".len().."sha256:".len() + 40];
    assert_eq!(registry.resource_name(), format!("image-{hex}-amd64"));
    assert_eq!(local.resource_name(), format!("image-{hex}-amd64-feta-lab"));
    assert_eq!(image_build_name(&local.identity, "amd64", &ImageDelivery::Local, "Feta.lab"), local.resource_name());
    local.validate().expect("local build");
}

// The spec recomputes its identity from the layers and refuses malformed compositions.
#[test]
fn spec_validation_recomputes_identity() {
    let valid = spec();
    assert_eq!(valid.resource_name().len(), "image-".len() + 40 + "-amd64".len());
    valid.validate().expect("valid");
    let refused = |case: &str, spec: ImageBuildSpec| assert!(spec.validate().is_err(), "{case}");
    let mut tampered = valid.clone();
    tampered.layers[1].fragment.push_str("\nRUN extra");
    refused("identity mismatch", tampered);
    let mut arch = valid.clone();
    arch.architecture = "x86_64".into();
    refused("non-canonical architecture", arch);
    let mut order = valid.clone();
    order.layers.reverse();
    order.identity = image_identity(&order.layers);
    refused("base not first", order);
    let mut empty = valid.clone();
    empty.layers.clear();
    empty.identity = image_identity(&empty.layers);
    refused("no layers", empty);
    let mut host = valid.clone();
    host.host_ref.clear();
    refused("no host", host);
    let mut local = valid;
    local.delivery = ImageDelivery::Local;
    local.validate().expect("local delivery");
}

// #2972: a digest held by one provider is unavailable to another provider
// on the same host; missing and ambiguous identities fail closed.
#[hegel::test]
fn cache_inventory_isolates_provider_instances(tc: hegel::TestCase) {
    // Covers empty inventories and duplicate digest observations in two caches.
    let duplicate = tc.draw(gs::booleans());
    let digest = format!("sha256:{:064x}", tc.draw(gs::integers::<u64>()));
    let mut inventory = LocalImageInventories::default();
    assert!(inventory.held(None).is_none());
    inventory.0.insert("a".into(), BTreeSet::from([digest.clone()]));
    assert!(inventory.held(Some("a")).expect("cache a").contains(&digest));
    assert!(inventory.held(Some("b")).is_none());
    assert_eq!(inventory.held(None), inventory.held(Some("a")));
    inventory.0.insert("b".into(), if duplicate { BTreeSet::from([digest.clone()]) } else { BTreeSet::new() });
    assert!(inventory.held(None).is_none());
    assert_eq!(inventory.held(Some("b")).expect("cache b").contains(&digest), duplicate);
    let encoded = serde_json::to_value(&inventory).expect("encode inventory");
    assert_eq!(serde_json::from_value::<LocalImageInventories>(encoded).expect("decode inventory"), inventory);
}

// ADR 0047: the previous generation's host-only inventory remains decodable
// without being attributed to a specific provider.
#[test]
fn legacy_host_inventory_decodes_without_claiming_a_cache() {
    let inventory: LocalImageInventories = serde_json::from_str(r#"["sha256:old"]"#).expect("old inventory");
    assert!(inventory.0.is_empty());
}
