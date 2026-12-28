//! Drydock vessels whose image is composed (ADR 0062): the image a vessel runs is the one its
//! build made when it was provisioned, and the stored request names only the build.

use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix},
    DUMMY_AGENT_ADAPTER,
};
use flotilla_protocol::{CommandAction, CommandValue};
use flotilla_resources::{
    AtLimit, CredentialGrant, CredentialSpec, FleetDesignation, FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, Host, HostSpec,
    ImageBuildCapacity, ImageBuildReservation, ImageCacheBinding, ImageLayer, ImageLayerSource, ImageLayerSpec, ImageLayerTier,
    FLEET_DESIGNATION_NAME,
};
use serde_json::json;

use crate::{
    dummy_accounts::{fleet_merging, logged_in, rebind, start_on, used, weights},
    message_delivery::operator_message,
    session_logs::shipped_log,
    text,
};

/// The fulfilment kind whose drydock vessels run their composed image.
const COMPOSED: &str = "composed-cloud-crews";
const IMAGE_CACHE: &str = "registry.invalid/fleet/crew-images";
const PULL: &str = "crew-image-registry-pull";
const PUSH: &str = "crew-image-registry-push";

/// Declares the layers a dummy crew's image is composed from, and one that gives each of `gives`.
pub(crate) async fn declare_layers(fleet: &TestDaemon, gives: &[&str]) {
    let layer = |name: String, tier, provides: String| {
        ImageLayerSpec::builder()
            .name(name)
            .version("1.0.0".into())
            .tier(tier)
            .source(ImageLayerSource::Installation)
            .maybe_from((tier == ImageLayerTier::Base).then(|| format!("ubuntu@sha256:{}", "a".repeat(64))))
            .fragment("FROM ${BASE}\nRUN true\n".into())
            .provides([provides].into())
            .probe("true".into())
            .build()
    };
    let crew = [
        layer("base-ubuntu-24.04".into(), ImageLayerTier::Base, "os:ubuntu".into()),
        layer("crew-utilities".into(), ImageLayerTier::AgentRuntime, "crew:utilities".into()),
        layer(format!("harness-{DUMMY_AGENT_ADAPTER}"), ImageLayerTier::AgentRuntime, format!("harness:{DUMMY_AGENT_ADAPTER}")),
    ];
    let given = gives.iter().map(|given| layer(given.replace(':', "-"), ImageLayerTier::Shared, given.to_string()));
    for layer in crew.into_iter().chain(given) {
        fleet.apply::<ImageLayer>(&layer.resource_name(), layer).await;
    }
}

/// A drydock kind that names no image.
fn composed_drydock() -> FulfilmentKindSpec {
    let mut kind = catalog::cloud_fulfilment_kind();
    let FulfilmentRealisation::Drydock { image, .. } = &mut kind.realisation else { panic!("a drydock kind") };
    *image = None;
    kind
}

/// Declares what a composed image needs, as an operator does: its layers, the fleet image cache
/// with this host's credentials for it, this host as a builder, and `kind`, which names no image.
async fn declare_composed_kind(fleet: &TestDaemon, kind: FulfilmentKindSpec) {
    declare_layers(fleet, &[]).await;
    for (name, action) in [(PULL, "image-pull"), (PUSH, "image-push")] {
        let secret = fleet.config_dir().join(format!("{name}.token"));
        std::fs::write(&secret, "placeholder\n").expect("placeholder registry credential");
        let spec = json!({
            "consumer": { "adapter": "docker-registry", "registry": "registry.invalid", "username": "crew-images" },
            "lifecycle": "static",
            "source": { "kind": "file", "path": secret },
        });
        fleet.apply::<CredentialSpec>(name, serde_json::from_value(spec).expect("credential")).await;
        let grant = json!({ "credentials": [name], "selector": { "host_action": { "action": action } } });
        fleet.apply::<CredentialGrant>(name, serde_json::from_value(grant).expect("grant")).await;
    }
    let host = fleet.list::<Host>().await.into_iter().next().expect("this host");
    let capacity = ImageBuildCapacity::Builder {
        architecture: "amd64".into(),
        slots: 1,
        reservation: ImageBuildReservation { cpu: 1, disk_bytes: 1 },
    };
    fleet.apply::<Host>(&host.metadata.name, HostSpec { image_build_capacity: Some(capacity), ..host.spec }).await;
    let mut designation = fleet.get::<FleetDesignation>(FLEET_DESIGNATION_NAME).await.expect("the seeded designation").spec;
    designation.image_cache =
        Some(ImageCacheBinding { repository: IMAGE_CACHE.into(), pull_credential: PULL.into(), push_credential: PUSH.into() });
    fleet.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation).await;
    fleet.apply::<FulfilmentKind>(COMPOSED, kind).await;
}

// A crew on a composed image ships its transcript, whichever provider makes its vessel (#5141): no
// host can look into the image before the vessel runs it, so the launch asks the harness aboard.
#[tokio::test(start_paused = true)]
async fn a_crew_on_a_composed_image_ships_its_transcript() {
    let docker = |host: &str| FulfilmentKindSpec {
        realisation: FulfilmentRealisation::DockerPerVessel { image: None },
        ..catalog::fulfilment_kind(host)
    };
    for on_docker in [true, false] {
        let fleet = TestDaemon::builder().agent("stall_rate = 1.0").session_log_store(true).start().await;
        let host = fleet.list::<Host>().await.into_iter().next().expect("this host").metadata.name;
        declare_composed_kind(&fleet, if on_docker { docker(&host) } else { composed_drydock() }).await;
        let convoy = fleet.dispatch(CrewMix::Coder, COMPOSED).await;
        let identified = |row: &flotilla_protocol::table::Row| text(row, "convoy") == convoy && !text(row, "thread_id").is_empty();
        let session = fleet.wait_row("the crew's hooks name its thread", "agent_session", "", identified).await;
        let log = shipped_log(&fleet, text(&session, "harness"), text(&session, "thread_id"), |_| true).await;
        assert_eq!(log[0].launch, text(&session, "resource.name"), "on Docker: {on_docker}");
    }
}

async fn send(fleet: &TestDaemon, convoy: &str, name: &str) {
    let project = flotilla_address::Address::project(catalog::FLEET_PROJECT).expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, convoy, "coder").expect("the coder's seat");
    let document = operator_message(name, &inbox.to_string());
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");
}

// A daemon that restarts beside a running crew whose drydock vessel runs a composed image takes the
// vessel back: the crew takes a message in the session it had, its hooks report the turn to the new
// daemon, and an account it is moved to is delivered to it, which only its vessel's agent can do.
#[tokio::test(start_paused = true)]
async fn a_restarted_daemon_takes_back_a_crew_on_a_composed_image() {
    let agent = used("claude-a", 20.0) + &used("claude-b", 20.0);
    let fleet = fleet_merging(&agent, weights(AtLimit::Ask), "merge_after_ms = 86400000").await;
    declare_composed_kind(&fleet, composed_drydock()).await;
    let started = flotilla_resources::clock::now();
    let convoy = start_on(&fleet, "composed", Some("claude-a"), COMPOSED).await;
    logged_in(&fleet, "claude-a", 1, started).await;
    fleet.wait_row("its crew idle", "agent_session", "", |row| text(row, "activity_cause") == "Stop").await;
    let turns = fleet.counts().turns_received;

    let fleet = fleet.restart().await;
    send(&fleet, &convoy, "meanwhile").await;
    let received = |row: &flotilla_protocol::table::Row| {
        text(row, "resource.name").ends_with("/message:meanwhile") && !text(row, "receiver_id").is_empty()
    };
    fleet.wait_row("the message received", "message", "", received).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let counts = fleet.counts();
    assert_eq!(
        (counts.turns_received, counts.sessions_launched, counts.environments_provisioned, counts.environments_destroyed),
        (turns + 1, 1, 1, 0),
        "typed once, to the session it had: {counts:?}"
    );
    assert_eq!(counts.hook_failures, 0, "{counts:?} {:?}", fleet.command_error_samples());

    let moved = flotilla_resources::clock::now();
    rebind(&fleet, &convoy, Some("claude-b")).await;
    logged_in(&fleet, "claude-b", 2, moved).await;
    assert_eq!(fleet.counts().environments_provisioned, 1, "in the vessel it had");
}
