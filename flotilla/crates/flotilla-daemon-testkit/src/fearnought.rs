//! A host with Fearnought on its PATH: the server and its test feeder, built from the commit the
//! workspace locks, found by the host's discovery as a real host's PATH probe finds them.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use async_trait::async_trait;
use flotilla_discovery_api::{EnvironmentAssertion, HostDetector};
use flotilla_protocol::agent_choice::FEARNOUGHT_PROGRAMS;
use flotilla_provider_runtime::{CommandRunner, EnvVars};

/// The built `fearnought` and `fearnought-test-feeder`, by program name, built once per process.
pub fn binaries() -> &'static [(String, PathBuf)] {
    static BUILT: OnceLock<Vec<(String, PathBuf)>> = OnceLock::new();
    BUILT.get_or_init(|| {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let output = Command::new(env!("CARGO"))
            .args([
                "build",
                "--locked",
                "--message-format=json",
                "-p",
                "fearnought",
                "--bin",
                "fearnought",
                "--bin",
                "fearnought-test-feeder",
            ])
            .arg("--manifest-path")
            .arg(&manifest)
            .output()
            .expect("cargo runs");
        assert!(output.status.success(), "build fearnought: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|message| {
                let executable = message.get("executable")?.as_str()?;
                let name = message.get("target")?.get("name")?.as_str()?;
                Some((name.to_owned(), PathBuf::from(executable)))
            })
            .collect()
    })
}

/// The host's PATH probe for Fearnought's programs, finding the built ones.
pub struct OnPath;

#[async_trait]
impl HostDetector for OnPath {
    async fn detect(&self, _runner: &dyn CommandRunner, _env: &dyn EnvVars) -> Vec<EnvironmentAssertion> {
        binaries()
            .iter()
            .filter(|(name, _)| FEARNOUGHT_PROGRAMS.contains(&name.as_str()))
            .map(|(name, path)| EnvironmentAssertion::binary(name, path.clone()))
            .collect()
    }
}

/// Ends the Fearnought servers a test daemon's host left running under `state`, as their host
/// going does: the directory each was started in records its process.
pub fn stop_servers(state: &Path) {
    let Ok(servers) = std::fs::read_dir(state.join("fearnought")) else { return };
    for server in servers.flatten() {
        if let Ok(pid) = std::fs::read_to_string(server.path().join("pid")) {
            let _ = Command::new("kill").arg(pid.trim()).status();
        }
    }
}

/// Fearnought's feeders directory, in the checkout of the commit the workspace locks.
pub fn feeders() -> &'static Path {
    static FEEDERS: OnceLock<PathBuf> = OnceLock::new();
    FEEDERS.get_or_init(|| {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let output = Command::new(env!("CARGO"))
            .args(["metadata", "--locked", "--format-version", "1", "--manifest-path"])
            .arg(&manifest)
            .output()
            .expect("cargo runs");
        assert!(output.status.success(), "cargo metadata: {}", String::from_utf8_lossy(&output.stderr));
        let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).expect("metadata");
        let packages = metadata["packages"].as_array().expect("packages");
        let server = packages.iter().find(|package| package["name"] == "fearnought").expect("fearnought is locked");
        let manifest = PathBuf::from(server["manifest_path"].as_str().expect("a manifest"));
        // crates/fearnought/Cargo.toml in the repository's checkout.
        manifest.ancestors().nth(3).expect("the checkout").join("feeders")
    })
}
