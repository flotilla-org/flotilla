//! A host with Fearnought on its PATH: the server and its test feeder, built from the commit the
//! workspace locks, found by the host's discovery as a real host's PATH probe finds them.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use async_trait::async_trait;
use flotilla_discovery_api::{EnvironmentAssertion, HostDetector, NoAnswer};
use flotilla_protocol::agent_choice::FEARNOUGHT_PROGRAMS;
use flotilla_provider_runtime::{CommandRunner, EnvVars};

/// The built `fearnought` and `fearnought-test-feeder`, by program name: those Buck built for the
/// test, named in `FEARNOUGHT_TEST_BIN` and `FEARNOUGHT_TEST_FEEDER_BIN`, or under Cargo built
/// once per process.
pub fn binaries() -> &'static [(String, PathBuf)] {
    static BUILT: OnceLock<Vec<(String, PathBuf)>> = OnceLock::new();
    BUILT.get_or_init(|| {
        let given = [("fearnought", "FEARNOUGHT_TEST_BIN"), ("fearnought-test-feeder", "FEARNOUGHT_TEST_FEEDER_BIN")]
            .into_iter()
            // Buck's paths are relative to the tree's root; the daemon starts them from elsewhere.
            .map(|(name, variable)| {
                let given = std::env::var_os(variable).filter(|value| !value.is_empty())?;
                Some((name.to_owned(), std::path::absolute(given).expect("an absolute path")))
            })
            .collect::<Option<Vec<_>>>();
        if let Some(given) = given {
            return given;
        }
        let cargo = std::env::var_os("CARGO").expect("Cargo runs the tests that build Fearnought");
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let output = Command::new(cargo)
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
    async fn detect(&self, _runner: &dyn CommandRunner, _env: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
        Ok(binaries()
            .iter()
            .filter(|(name, _)| FEARNOUGHT_PROGRAMS.contains(&name.as_str()))
            .map(|(name, path)| EnvironmentAssertion::binary(name, path.clone()))
            .collect())
    }
}

/// Ends the Fearnought servers a test daemon's host left running under `state`, as their host
/// going does, and returns once they have ended: the directory each was started in records its
/// process, and holds the lock beside its socket, which it keeps until it stops serving.
pub fn stop_servers(state: &Path) {
    let Ok(servers) = std::fs::read_dir(state.join("fearnought")) else { return };
    for server in servers.flatten() {
        if let Ok(pid) = std::fs::read_to_string(server.path().join("pid")) {
            let lock = std::fs::File::open(server.path().join("s.lock"));
            let signalled = Command::new("kill").arg(pid.trim()).status().is_ok_and(|status| status.success());
            if let (true, Ok(lock)) = (signalled, lock) {
                let _ = lock.lock();
            }
        }
    }
}

/// Fearnought's feeders directory: the one Buck gives the test in `FEARNOUGHT_TEST_FEEDERS`, or
/// under Cargo the one in the checkout of the commit the workspace locks.
pub fn feeders() -> &'static Path {
    static FEEDERS: OnceLock<PathBuf> = OnceLock::new();
    FEEDERS.get_or_init(|| {
        if let Some(feeders) = std::env::var_os("FEARNOUGHT_TEST_FEEDERS").filter(|value| !value.is_empty()) {
            return std::path::absolute(feeders).expect("an absolute path");
        }
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let output = Command::new(std::env::var_os("CARGO").expect("Cargo runs the tests that read Fearnought's feeders"))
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
