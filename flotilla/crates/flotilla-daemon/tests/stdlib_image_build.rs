//! Builds the shipped stdlib layers into a real image on this host's Docker and runs
//! their probes, through the same build service the daemon uses. A layer recipe that only
//! fails against real tools (a missing toolchain home, a bad flag) fails here, not on a host.
//!
//! Ignored by default because it needs Docker and network and compiles Rust:
//!
//! ```sh
//! cargo test -p flotilla-daemon --locked --test stdlib_image_build -- --ignored --nocapture
//! ```
use std::sync::Arc;

use flotilla_environment::environment::{
    docker_image::OwnedBuildKitService,
    image::{ImageBuildRequest, ImageBuildService, ImageDeliveryTarget},
    OwnedBuilderSettings,
};
use flotilla_resources::{image_identity, stdlib::stdlib_image_layers, ImageProbeOutcome};

const FEARNOUGHT_COMPOSITION: [&str; 6] = ["base-ubuntu-24.04", "node", "rust", "crew-utilities", "fearnought", "harness-claude-code"];

#[tokio::test]
#[ignore = "requires Docker, network access and a Rust compile"]
async fn the_fearnought_composition_builds_and_probes() {
    let stdlib = stdlib_image_layers().expect("stdlib parses");
    let layers: Vec<_> = FEARNOUGHT_COMPOSITION
        .iter()
        .map(|name| stdlib.iter().find(|layer| layer.name == *name).unwrap_or_else(|| panic!("stdlib layer `{name}`")).clone())
        .collect();
    let architecture = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "amd64",
    };
    let state = tempfile::tempdir().expect("state directory");
    let service = OwnedBuildKitService::new(
        Arc::new(flotilla_provider_runtime::ProcessCommandRunner),
        OwnedBuilderSettings {
            builder: "flotilla-stdlib-image-test".into(),
            state_directory: state.path().join("buildx"),
            scratch: state.path().join("scratch"),
        },
    );
    let identity = image_identity(&layers);
    let wrapper = flotilla_agent::process::with_preludes("exec \"$@\"");
    let request = ImageBuildRequest::builder()
        .identity(&identity)
        .architecture(architecture)
        .layers(&layers)
        .delivery(ImageDeliveryTarget::Load)
        .probe_wrapper(&wrapper)
        .probe_cpus(2)
        .build();
    let mut log = String::new();
    let result = service.build(request, &mut log).await;
    println!("{log}");
    let built = result
        .unwrap_or_else(|failed| panic!("build failed: {:?} (step {:?}); probes {:?}", failed.failure, failed.failed_step, failed.probes));
    assert_eq!(built.probes.len(), layers.len());
    assert!(built.probes.iter().all(|probe| probe.outcome == ImageProbeOutcome::Passed), "{:?}", built.probes);
}

/// Runs `script` in container `name` the way a crew launches: under the image's preludes, as an
/// unprivileged user.
fn in_vessel(name: &str, wrapper: &str, script: &str) -> String {
    let output = std::process::Command::new("docker")
        .args(["exec", "--user", "1000:1000", name, "sh", "-c", wrapper, "sh", "sh", "-c", script])
        .output()
        .expect("docker exec");
    assert!(output.status.success(), "{script}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).expect("utf8")
}

// Two vessels of a project selecting `node` and `postgres` each reach their own Postgres through
// `DATABASE_URL`, and neither sees the other's databases.
#[tokio::test]
#[ignore = "requires Docker and network access"]
async fn two_vessels_with_postgres_do_not_share_databases() {
    let stdlib = stdlib_image_layers().expect("stdlib parses");
    let layers: Vec<_> = ["base-ubuntu-24.04", "node", "postgres"]
        .iter()
        .map(|name| stdlib.iter().find(|layer| layer.name == *name).unwrap_or_else(|| panic!("stdlib layer `{name}`")).clone())
        .collect();
    let architecture = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "amd64",
    };
    let state = tempfile::tempdir().expect("state directory");
    let service = OwnedBuildKitService::new(
        Arc::new(flotilla_provider_runtime::ProcessCommandRunner),
        OwnedBuilderSettings {
            builder: "flotilla-stdlib-image-test".into(),
            state_directory: state.path().join("buildx"),
            scratch: state.path().join("scratch"),
        },
    );
    let identity = image_identity(&layers);
    let wrapper = flotilla_agent::process::with_preludes("exec \"$@\"");
    let request = ImageBuildRequest::builder()
        .identity(&identity)
        .architecture(architecture)
        .layers(&layers)
        .delivery(ImageDeliveryTarget::Load)
        .probe_wrapper(&wrapper)
        .probe_cpus(1)
        .build();
    let mut log = String::new();
    let result = service.build(request, &mut log).await;
    println!("{log}");
    let built = result.unwrap_or_else(|failed| panic!("build failed: {:?}; probes {:?}", failed.failure, failed.probes));
    assert!(built.probes.iter().all(|probe| probe.outcome == ImageProbeOutcome::Passed), "{:?}", built.probes);

    let names = ["flotilla-pg-test-a", "flotilla-pg-test-b"];
    for name in names {
        let started = std::process::Command::new("docker")
            .args(["run", "-d", "--rm", "--name", name, "--user", "1000:1000", &built.digest, "sleep", "600"])
            .status()
            .expect("docker run");
        assert!(started.success());
    }
    let outcome = std::panic::catch_unwind(|| {
        in_vessel(names[0], &wrapper, "psql \"$DATABASE_URL\" -c 'create database only_in_a'");
        in_vessel(names[1], &wrapper, "psql \"$DATABASE_URL\" -c 'create database only_in_b'");
        let list = "psql \"$DATABASE_URL\" -Atc 'select datname from pg_database'";
        let (a, b) = (in_vessel(names[0], &wrapper, list), in_vessel(names[1], &wrapper, list));
        assert!(a.contains("only_in_a") && !a.contains("only_in_b"), "{a}");
        assert!(b.contains("only_in_b") && !b.contains("only_in_a"), "{b}");
    });
    for name in names {
        let _ = std::process::Command::new("docker").args(["rm", "-f", name]).status();
    }
    outcome.expect("each vessel sees only its own databases");
}
