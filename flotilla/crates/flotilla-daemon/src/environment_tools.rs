use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_config::ConfigStore;
use flotilla_environment::environment::EnvironmentTool;
use flotilla_environment::environment::EnvironmentToolAsset;
use flotilla_environment::environment::EnvironmentToolAssetAccess;
use flotilla_environment::environment::EnvironmentToolAssetKind;
use flotilla_environment::environment::EnvironmentVariableUpdate;
use flotilla_environment::environment::CONTAINED_DAEMON_REQUIRED_ENV;
use flotilla_environment::environment::{contained_daemon_socket_path, DAEMON_SOCKET_ENV};
use flotilla_environment::rust_build_limits::RUSTC_WRAPPER;
use flotilla_paths::path_context::DaemonHostPath;
use rigging_process::atomic_write::{write_atomic, Durability};

/// A registered provider key. The private representation keeps factory contracts
/// typed while matching the open provider-name registry used by delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EnvironmentToolProviderKind(&'static str);

pub(crate) const DOCKER_PROVIDER_KIND: EnvironmentToolProviderKind = EnvironmentToolProviderKind("docker");
/// A vessel on an SSH host (#3792): only the generation layer,
/// published under the vessel's own prefix, since nothing there is mounted.
pub(crate) const SSH_HOST_PROVIDER_KIND: EnvironmentToolProviderKind = EnvironmentToolProviderKind("ssh-host");

/// Where a Docker vessel mounts the generation layer; declared members are
/// relative to it.
const ENVIRONMENT_GUEST_PREFIX: &str = "/opt/flotilla";
/// Cleat's state in a vessel the built-in Docker route makes, where it is a mount of this host's
/// `contained-cleat/<environment>`. A vessel layer delivered through its agent (drydock) names
/// its own prefix instead, which the vessel's user owns (#4750).
pub(crate) const ENVIRONMENT_CLEAT_RUNTIME_DIR: &str = "/var/lib/flotilla/cleat";
/// The Rust build limits a container runs, whichever version of the tools it has.
pub(crate) const CONTAINED_RUST_BUILD_LIMITS: &str = "/opt/flotilla/rust-build-limits";

#[async_trait]
pub(crate) trait EnvironmentToolFactory: Send + Sync {
    fn provider_kinds(&self) -> &[EnvironmentToolProviderKind];
    async fn prepare(&self, environment_name: &str, context: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String>;
}

/// Per-provisioning host facts, shared with the runtime's resource limits.
/// Factories query only the facts their tool needs.
#[async_trait]
pub(crate) trait EnvironmentToolContext: Send + Sync {
    async fn rust_build_jobs(&self) -> Result<usize, String>;
    #[cfg(unix)]
    fn guest_platform(&self) -> flotilla_environment::platform::Platform {
        flotilla_environment::guest_tools::linux_amd64()
    }
    /// Where the generation layer is published in the environment, when it is
    /// not a container's fixed `/opt/flotilla`.
    fn tools_prefix(&self) -> Option<&Path> {
        None
    }
}

/// Prepares the provider-neutral set of tools required by a new environment.
///
/// Factories resolve host assets and durable state. The resulting
/// `EnvironmentTool` values are handed to the selected `EnvironmentProvider`,
/// which owns the delivery strategy.
pub(crate) struct EnvironmentToolProvisioner {
    factories: Vec<Arc<dyn EnvironmentToolFactory>>,
}

impl EnvironmentToolProvisioner {
    pub(crate) fn for_local_host(config: &Arc<ConfigStore>, daemon_socket_path: Option<DaemonHostPath>) -> Self {
        Self::new(vec![
            Arc::new(FleetToolsTool::new(None, daemon_socket_path, config.state_dir().as_path())),
            Arc::new(RustBuildLimitsTool),
        ])
    }

    pub(crate) fn new(factories: Vec<Arc<dyn EnvironmentToolFactory>>) -> Self {
        Self { factories }
    }

    /// Delivery order also determines error precedence: stop at the first
    /// applicable factory failure, without preparing any later tools.
    pub(crate) async fn prepare(
        &self,
        provider_kind: EnvironmentToolProviderKind,
        environment_name: &str,
        context: &dyn EnvironmentToolContext,
    ) -> Result<Vec<EnvironmentTool>, String> {
        let mut tools = Vec::with_capacity(self.factories.len());
        for factory in &self.factories {
            if factory.provider_kinds().contains(&provider_kind) {
                tools.push(factory.prepare(environment_name, context).await?);
            } else {
                tracing::debug!(?provider_kind, supported_kinds = ?factory.provider_kinds(), "skip inapplicable environment tool factory");
            }
        }
        Ok(tools)
    }

    /// The tools of the release installed at `release`.
    #[cfg(test)]
    pub(crate) fn from_release(release: PathBuf, daemon_socket_path: DaemonHostPath, state_dir: &Path) -> Self {
        Self::new(vec![Arc::new(FleetToolsTool::new(Some(release), Some(daemon_socket_path), state_dir)), Arc::new(RustBuildLimitsTool)])
    }
}

/// The release's tools and what they need of this host. Vessels are given the stable real
/// directories, so they see a link replaced there, and what their image keeps beside them.
struct FleetToolsTool {
    /// The installed release; none, the one this daemon runs from.
    release: Option<PathBuf>,
    daemon_socket_path: Option<DaemonHostPath>,
    root: PathBuf,
    cleat_state: PathBuf,
}
impl FleetToolsTool {
    fn new(release: Option<PathBuf>, daemon_socket_path: Option<DaemonHostPath>, state_dir: &Path) -> Self {
        let (root, cleat_state) = (state_dir.join("environment-tools/fleet"), state_dir.join("contained-cleat"));
        Self { release, daemon_socket_path, root, cleat_state }
    }
}
#[cfg(not(unix))]
#[async_trait]
impl EnvironmentToolFactory for FleetToolsTool {
    fn provider_kinds(&self) -> &[EnvironmentToolProviderKind] {
        &[DOCKER_PROVIDER_KIND, SSH_HOST_PROVIDER_KIND]
    }
    async fn prepare(&self, _: &str, _: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String> {
        Err("guest platform linux/amd64 tools require a Unix controller".into())
    }
}
#[cfg(unix)]
#[async_trait]
impl EnvironmentToolFactory for FleetToolsTool {
    fn provider_kinds(&self) -> &[EnvironmentToolProviderKind] {
        &[DOCKER_PROVIDER_KIND, SSH_HOST_PROVIDER_KIND]
    }
    async fn prepare(&self, name: &str, context: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String> {
        use flotilla_environment::{composition::role, guest_tools::GuestTools};
        let platform = context.guest_platform();
        let tools = match &self.release {
            Some(release) => GuestTools::resolve(release, &platform)?,
            None => GuestTools::installed(&platform)?,
        };
        flotilla_environment::tools::publish(&self.root, tools.version())
            .map_err(|error| format!("publish guest platform {platform} tools: {error}"))?;
        let composition = tools.composition();
        let prefix = context.tools_prefix().unwrap_or(Path::new(ENVIRONMENT_GUEST_PREFIX));
        let cli = composition.member(role::CLI).and_then(|member| member.install.as_deref()).expect("the composition publishes the CLI");
        let mut tool = EnvironmentTool::new("flotilla", prefix.join(cli));
        for directory in tools.version().directories() {
            tool = tool.with_asset(EnvironmentToolAsset::new(
                self.root.join(directory),
                prefix.join(directory),
                EnvironmentToolAssetKind::Directory,
                EnvironmentToolAssetAccess::ReadOnly,
                "generation tools",
            ));
        }
        // A layer under the vessel's own prefix takes nothing of this host's.
        if context.tools_prefix().is_some() {
            return Ok(tool);
        }
        let socket = self.daemon_socket_path.as_ref().ok_or("flotilla CLI unavailable for environment provisioning: no daemon socket")?;
        let environment_socket = contained_daemon_socket_path(socket.as_path());
        let cleat_state = self.cleat_state.join(name);
        tokio::fs::create_dir_all(&cleat_state)
            .await
            .map_err(|error| format!("create durable cleat state directory {}: {error}", cleat_state.display()))?;
        tool = tool
            .with_asset(EnvironmentToolAsset::new(
                socket.as_path(),
                environment_socket.clone(),
                EnvironmentToolAssetKind::UnixSocket,
                EnvironmentToolAssetAccess::SharedWritable,
                "the daemon socket",
            ))
            .with_environment(EnvironmentVariableUpdate::set(DAEMON_SOCKET_ENV, environment_socket.to_string_lossy(), "the daemon socket"))
            .with_environment(EnvironmentVariableUpdate::set(CONTAINED_DAEMON_REQUIRED_ENV, "1", "the contained host-daemon requirement"))
            .with_asset(EnvironmentToolAsset::new(
                cleat_state,
                ENVIRONMENT_CLEAT_RUNTIME_DIR,
                EnvironmentToolAssetKind::Directory,
                EnvironmentToolAssetAccess::SharedWritable,
                "durable cleat state",
            ))
            .with_environment(EnvironmentVariableUpdate::set("CLEAT_RUNTIME_DIR", ENVIRONMENT_CLEAT_RUNTIME_DIR, "durable cleat state"));
        // Cleat finds its library by $ORIGIN/../lib. A current-link LD_LIBRARY_PATH
        // would mix an already-selected old binary with a newly-flipped library.
        for directory in composition.path_entries(prefix) {
            tool = tool.with_environment(EnvironmentVariableUpdate::prepend_path("PATH", directory.to_string_lossy()));
        }
        for (name, value) in composition.variables(prefix) {
            tool = tool.with_environment(EnvironmentVariableUpdate::set(name, value, "generation tools"));
        }
        Ok(tool)
    }
}

#[cfg(test)]
struct FailingTool {
    name: &'static str,
    error: String,
}

#[cfg(test)]
#[async_trait]
impl EnvironmentToolFactory for FailingTool {
    fn provider_kinds(&self) -> &[EnvironmentToolProviderKind] {
        &[DOCKER_PROVIDER_KIND]
    }
    async fn prepare(&self, _environment_name: &str, _context: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String> {
        Err(format!("{} unavailable for environment provisioning: {}", self.name, self.error))
    }
}

/// The linker cap for crews that run on this host itself, outside any vessel.
fn stage_local_rustc_wrapper(state_dir: &Path) -> Result<PathBuf, String> {
    let directory = state_dir.join("environment-tools");
    std::fs::create_dir_all(&directory).map_err(|error| format!("create build tool directory: {error}"))?;
    let path = directory.join("rustc-linker-cap");
    if std::fs::read_to_string(&path).ok().as_deref() == Some(RUSTC_WRAPPER) {
        return Ok(path);
    }
    write_atomic(&path, RUSTC_WRAPPER.as_bytes(), Some(0o755), Durability::Unsynced)
        .map_err(|error| format!("install the Rust linker cap: {error}"))?;
    Ok(path)
}

pub(crate) async fn stage_local_rustc_wrapper_async(state_dir: PathBuf) -> Result<PathBuf, String> {
    tokio::task::spawn_blocking(move || stage_local_rustc_wrapper(&state_dir))
        .await
        .map_err(|error| format!("stage rustc wrapper task: {error}"))?
}

/// Its scripts are published beside the generation tools; what is this vessel's own is its share.
struct RustBuildLimitsTool;
#[async_trait]
impl EnvironmentToolFactory for RustBuildLimitsTool {
    fn provider_kinds(&self) -> &[EnvironmentToolProviderKind] {
        &[DOCKER_PROVIDER_KIND]
    }
    async fn prepare(&self, _environment_name: &str, context: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String> {
        let jobs = context.rust_build_jobs().await?;
        let wrapper = format!("{CONTAINED_RUST_BUILD_LIMITS}/rustc-wrapper");
        Ok(EnvironmentTool::new("rust-build-limits", &wrapper)
            .with_environment(EnvironmentVariableUpdate::prepend_path("PATH", CONTAINED_RUST_BUILD_LIMITS))
            .with_environment(EnvironmentVariableUpdate::set(
                "CARGO_PROFILE_DEV_DEBUG",
                "line-tables-only",
                "the Rust workspace debug profile",
            ))
            .with_environment(EnvironmentVariableUpdate::set("RUSTC_WORKSPACE_WRAPPER", wrapper, "the Rust linker cap"))
            .with_environment(EnvironmentVariableUpdate::set("CARGO_BUILD_JOBS", jobs.to_string(), "the Rust build share"))
            .with_environment(EnvironmentVariableUpdate::set("FLOTILLA_LINKER_THREADS", jobs.to_string(), "the Rust linker cap")))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        fs,
        process::Command as ProcessCommand,
        sync::{
            atomic::{AtomicUsize, Ordering},
            LazyLock,
        },
    };

    use flotilla_environment::rust_build_limits::CARGO_SHIM;
    use tempfile::TempDir;

    use super::*;
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../ci/fleet-candidates/fixtures/guest_tools.rs"));

    /// The tools of a release fixture below `root`, whose daemon's socket and state are there too.
    pub(crate) fn release_tools(root: &Path, daemon_socket_path: DaemonHostPath) -> EnvironmentToolProvisioner {
        let release = root.join("release");
        write_guest_fixture(&release);
        EnvironmentToolProvisioner::from_release(release, daemon_socket_path, root)
    }

    #[tokio::test]
    async fn fleet_tools_publish_complete_generations_through_stable_directory_assets() {
        let temp = TempDir::new().unwrap();
        let release = temp.path().join("release");
        write_guest_fixture(&release);
        let socket = DaemonHostPath::new(temp.path().join("run/flotilla.sock"));
        let factory = FleetToolsTool::new(Some(release.clone()), Some(socket), temp.path());
        let tool = factory.prepare("vessel", &TestToolContext).await.unwrap();
        assert_eq!(tool.executable.as_path(), Path::new("/opt/flotilla/bin/flotilla"));
        let parent = tool.assets.iter().find(|asset| asset.environment_path.as_path() == Path::new("/opt/flotilla/bin")).unwrap();
        assert_eq!(parent.host_path.as_path(), factory.root.join("bin"));
        assert!(tool.assets.iter().all(|asset| asset.environment_path.as_path() != Path::new("/opt/flotilla")));
        assert!(tool.assets.iter().all(|asset| asset.kind != EnvironmentToolAssetKind::File));
        assert!(tool
            .environment
            .iter()
            .all(|update| !matches!(update, EnvironmentVariableUpdate::PrependPath { name, .. } if name == "LD_LIBRARY_PATH")));
        // #3792: a vessel on an SSH host takes the same generation as
        // real directories under its own prefix: nothing to mount, no file
        // outside the prefix, and no variables of the container's.
        struct PrefixContext(PathBuf);
        #[async_trait]
        impl EnvironmentToolContext for PrefixContext {
            async fn rust_build_jobs(&self) -> Result<usize, String> {
                unreachable!("the generation layer has no build limits")
            }
            fn tools_prefix(&self) -> Option<&Path> {
                Some(&self.0)
            }
        }
        let prefix = PathBuf::from("/home/crew/.local/state/flotilla/vessels/0123456789abcdef");
        let layer = factory.prepare("host-direct-b1", &PrefixContext(prefix.clone())).await.unwrap();
        let mapped = layer
            .assets
            .iter()
            .map(|asset| (asset.host_path.as_path().to_path_buf(), asset.environment_path.as_path().to_path_buf()))
            .collect::<Vec<_>>();
        assert_eq!(
            mapped,
            ["tools", "rust-build-limits", "bin", "lib", "share/terminfo"]
                .map(|directory| (factory.root.join(directory), prefix.join(directory)))
                .to_vec()
        );
        assert!(layer.assets.iter().all(|asset| asset.kind == EnvironmentToolAssetKind::Directory && !asset.requires_mount()));
        assert!(layer.environment.is_empty());
        // The build limits a container is told of are published where it mounts them.
        let limits = RustBuildLimitsTool.prepare("vessel", &TestToolContext).await.unwrap();
        let wrapper = limits.executable.as_path().strip_prefix(ENVIRONMENT_GUEST_PREFIX).unwrap();
        assert_eq!(fs::read_to_string(factory.root.join(wrapper)).unwrap(), RUSTC_WRAPPER);
        // A vessel made later in the same release takes the version already published: the
        // release's own files are not read again.
        fs::remove_dir_all(release.join("share/flotilla/guest-tools/linux-amd64")).unwrap();
        factory.prepare("another", &TestToolContext).await.expect("the version is already published");
    }

    #[cfg(unix)]
    fn install_cargo_shim(directory: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(directory).expect("shim directory");
        fs::write(directory.join("cargo"), CARGO_SHIM).expect("install shim");
        fs::set_permissions(directory.join("cargo"), fs::Permissions::from_mode(0o755)).expect("executable shim");
    }

    // Phase 1a: Cargo decides workspace membership, including non-primary libraries.
    // Real offline Cargo builds cover defaults, explicit full, desk builds and toolchain forwarding.
    #[cfg(unix)]
    #[test]
    fn contained_cargo_profile_preserves_workspace_override_and_desk_defaults() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        for directory in ["src", "member/src", "dependency/src", ".cargo"] {
            fs::create_dir_all(repo.join(directory)).expect("fixture directory");
        }
        fs::write(
            repo.join("Cargo.toml"),
            r#"[package]
name = "profile-check"
version = "0.1.0"
edition = "2024"
[workspace]
members = ["member"]
exclude = ["dependency"]
[dependencies]
member = { path = "member" }
"#,
        )
        .expect("root manifest");
        fs::write(
            repo.join("member/Cargo.toml"),
            r#"[package]
name = "member"
version = "0.1.0"
edition = "2024"
[dependencies]
dependency = { path = "../dependency" }
"#,
        )
        .expect("member manifest");
        fs::write(repo.join("dependency/Cargo.toml"), "[package]\nname = \"dependency\"\nversion = \"0.1.0\"\nedition = \"2024\"\n")
            .expect("dependency manifest");
        fs::write(repo.join("src/main.rs"), "fn main() { member::call(); }\n").expect("root source");
        fs::write(repo.join("member/src/lib.rs"), "pub fn call() { dependency::call(); }\n").expect("member source");
        fs::write(repo.join("dependency/src/lib.rs"), "pub fn call() {}\n").expect("dependency source");
        // Configured compiler caches may skip the recorder on a cache hit.
        // These unavailable wrappers prove the fixture overrides Cargo config.
        fs::write(
            repo.join(".cargo/config.toml"),
            "[build]\nrustflags = [\"--cfg\", \"profile_repo_config\"]\nrustc-wrapper = \"unavailable-profile-wrapper\"\nrustc-workspace-wrapper = \"unavailable-workspace-profile-wrapper\"\n",
        )
        .expect("repo config");
        let shim_dir = temp.path().join("shim with spaces");
        install_cargo_shim(&shim_dir);
        let probe = temp.path().join("rustc-probe");
        // This probe records the real compiler boundary without replacing compilation.
        fs::write(
            &probe,
            "#!/bin/sh\nprintf 'PATH=%s\\n' \"$PATH\" >> \"$PROFILE_LOG\"\nprintf 'BEGIN\\n' >> \"$PROFILE_LOG\"\nprintf '%s\\n' \"$@\" >> \"$PROFILE_LOG\"\nexec rustc \"$@\"\n",
        )
        .expect("probe script");
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).expect("executable probe");
        // Isolate the fixture tool environment from a contained shim running this test suite.
        // Layering two copies would make each resolve the other as the next Cargo.
        let stale_shim = temp.path().join("stale-shim");
        fs::create_dir_all(&stale_shim).expect("stale shim directory");
        fs::write(stale_shim.join("cargo"), format!("{}\n# previous staged revision\n", CARGO_SHIM)).expect("stale shim");
        fs::set_permissions(stale_shim.join("cargo"), fs::Permissions::from_mode(0o755)).expect("executable stale shim");
        let parent_path =
            std::env::join_paths(std::iter::once(stale_shim).chain(std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))))
                .expect("parent fixture PATH");
        let inherited_path = std::env::join_paths(std::env::split_paths(&parent_path).filter(|directory| {
            !fs::read_to_string(directory.join("cargo"))
                .ok()
                .is_some_and(|contents| contents.starts_with("#!/bin/sh\n# flotilla-cargo-profile-shim\n"))
        }))
        .expect("isolated fixture PATH")
        .to_string_lossy()
        .into_owned();
        for (case, contained, debug, selector) in [
            ("desk", false, None, false),
            ("contained", true, Some("line-tables-only"), false),
            ("full", true, Some("full"), false),
            ("off", true, Some("0"), false),
            ("flags", true, Some("line-tables-only"), false),
            ("toolchain", true, Some("line-tables-only"), true),
        ] {
            let log = temp.path().join(format!("{case}.log"));
            let cargo = if contained { shim_dir.join("cargo") } else { toolchain_cargo() };
            let mut command = ProcessCommand::new(cargo);
            if selector {
                let Ok(toolchain) = std::env::var("RUSTUP_TOOLCHAIN") else {
                    eprintln!("Skipping Cargo +toolchain case: RUSTUP_TOOLCHAIN is unset; other profile cases still run");
                    continue;
                };
                command.arg(format!("+{toolchain}"));
            }
            command
                .args(["test", "--no-run", "--offline"])
                .current_dir(&repo)
                .env("PATH", if contained { format!("{}:{inherited_path}", shim_dir.display()) } else { inherited_path.clone() })
                .env("RUSTC", &probe)
                .env("PROFILE_LOG", &log)
                .env("CARGO_TARGET_DIR", temp.path().join(case))
                .env_remove("CARGO_PROFILE_DEV_DEBUG")
                .env_remove("CARGO_PROFILE_TEST_DEBUG")
                .env_remove("RUSTFLAGS")
                .env_remove("CARGO_ENCODED_RUSTFLAGS")
                // Empty values disable wrappers configured outside the process
                // environment too, so every compilation reaches our recorder.
                .env("RUSTC_WRAPPER", "")
                .env("RUSTC_WORKSPACE_WRAPPER", "");
            if let Some(debug) = debug {
                command.env("CARGO_PROFILE_DEV_DEBUG", debug);
            }
            if case == "flags" {
                command.env("RUSTFLAGS", "--cfg profile_env_flag");
            }
            let output = command.output().expect("Cargo profile build");
            assert!(output.status.success(), "{case}: {}", String::from_utf8_lossy(&output.stderr));
            let arguments = fs::read_to_string(log).expect("compiler arguments");
            if contained {
                assert!(
                    arguments.contains(&format!("PATH={}:", shim_dir.display())),
                    "Cargo subprocess PATH lost the contained shim: {arguments}"
                );
            }
            for name in ["profile_check", "member", "dependency"] {
                let unit = arguments
                    .split("BEGIN\n")
                    .find(|unit| unit.contains(&format!("--crate-name\n{name}\n")))
                    .unwrap_or_else(|| panic!("missing compiler invocation for {case}/{name}: {arguments}"));
                let expected = if (name == "dependency" && contained) || debug == Some("0") {
                    None
                } else if debug == Some("line-tables-only") {
                    Some("line-tables-only")
                } else {
                    Some("2")
                };
                if let Some(expected) = expected {
                    assert!(unit.contains(&format!("debuginfo={expected}\n")), "{case}/{name}: {unit}");
                } else {
                    assert!(!unit.contains("debuginfo="), "dependency debuginfo must be off: {unit}");
                }
                let flag = if case == "flags" { "profile_env_flag" } else { "profile_repo_config" };
                assert!(unit.contains(flag), "repository or environment flags lost: {unit}");
            }
        }
    }

    /// The toolchain's own Cargo, not rustup's proxy, which rewrites PATH: the one running these
    /// tests, or, where nothing names it (Buck runs no Cargo), the one beside the rustc on PATH.
    #[cfg(unix)]
    fn toolchain_cargo() -> std::path::PathBuf {
        if let Some(cargo) = std::env::var_os("CARGO") {
            return cargo.into();
        }
        let sysroot = ProcessCommand::new("rustc").args(["--print", "sysroot"]).output().expect("rustc on PATH");
        assert!(sysroot.status.success(), "rustc --print sysroot: {}", String::from_utf8_lossy(&sysroot.stderr));
        std::path::Path::new(String::from_utf8(sysroot.stdout).expect("UTF-8 sysroot").trim()).join("bin").join("cargo")
    }

    // Missing Cargo and path aliases back to this shim must fail promptly with a useful diagnostic.
    // This is process-boundary glue: no compiler is needed for the missing-executable case.
    #[cfg(unix)]
    #[test]
    fn contained_cargo_profile_reports_missing_cargo() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("tempdir");
        let directory = temp.path().join("shim");
        install_cargo_shim(&directory);
        let directory = directory.as_path();
        let cargo = directory.join("cargo");
        let directory_alias = temp.path().join("directory-alias");
        symlink(directory, &directory_alias).expect("directory symlink");
        let file_alias = temp.path().join("file-alias");
        fs::create_dir_all(&file_alias).expect("file alias directory");
        symlink(&cargo, file_alias.join("cargo")).expect("file symlink");
        for path in [
            directory.display().to_string(),
            format!("{}:/nonexistent-cargo-directory", directory.display()),
            format!("{}/", directory.display()),
            format!("{}//", directory.display()),
            directory_alias.display().to_string(),
            file_alias.display().to_string(),
            String::new(),
            ":".to_string(),
        ] {
            let output = ProcessCommand::new(&cargo).env("PATH", path).current_dir(directory).output().expect("run isolated shim");
            assert_eq!(output.status.code(), Some(127));
            assert!(String::from_utf8_lossy(&output.stderr).contains("no Cargo executable found"));
        }
        let output = ProcessCommand::new("/bin/sh").arg("cargo").current_dir(directory).env("PATH", directory).output().expect("sh cargo");
        assert_eq!(output.status.code(), Some(127));
        assert!(String::from_utf8_lossy(&output.stderr).contains("no Cargo executable found"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linker_cap_wrapper_preserves_repo_cargo_config_and_rustflags() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        fs::create_dir_all(repo.join("src")).expect("source directory");
        fs::create_dir_all(repo.join(".cargo")).expect("cargo config directory");
        fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"linker-cap-check\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
        )
        .expect("manifest");
        fs::write(repo.join(".cargo/config.toml"), "[build]\nrustflags = [\"--cfg\", \"repo_config_flag\"]\n").expect("repo cargo config");
        let wrapper = stage_local_rustc_wrapper(temp.path()).expect("stage wrapper");
        let compiler_probe = temp.path().join("compiler-probe");
        let compiler_log = temp.path().join("compiler-args");
        fs::write(&compiler_probe, "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$FLOTILLA_RUSTC_ARG_LOG\"\nexec rustc \"$@\"\n")
            .expect("compiler probe");
        fs::set_permissions(&compiler_probe, fs::Permissions::from_mode(0o755)).expect("executable compiler probe");
        let build = |rustflags: Option<&str>| {
            let mut command = ProcessCommand::new(toolchain_cargo());
            command
                .args(["build", "--offline", "--manifest-path", repo.join("Cargo.toml").to_str().expect("UTF-8 manifest")])
                .current_dir(&repo)
                // An empty value disables a host's configured wrapper (such as sccache),
                // which cannot identify the probe as rustc.
                .env("RUSTC_WRAPPER", "")
                .env("RUSTC_WORKSPACE_WRAPPER", &wrapper)
                .env("RUSTC", &compiler_probe)
                .env("FLOTILLA_RUSTC_ARG_LOG", &compiler_log)
                .env("FLOTILLA_LINKER_THREADS", "2")
                .env("CARGO_TARGET_DIR", temp.path().join("target"))
                .env_remove("CARGO_ENCODED_RUSTFLAGS")
                .env_remove("CARGO_BUILD_RUSTFLAGS")
                .env_remove("RUSTFLAGS");
            if let Some(flags) = rustflags {
                command.env("RUSTFLAGS", flags);
            }
            let output = command.output().expect("run cargo");
            assert!(output.status.success(), "cargo build failed: {}", String::from_utf8_lossy(&output.stderr));
        };
        fs::write(repo.join("src/main.rs"), "#[cfg(not(repo_config_flag))] compile_error!(\"repo config lost\");\nfn main() {}\n")
            .expect("repo source");
        build(None);
        fs::write(repo.join("src/main.rs"), "#[cfg(not(repo_env_flag))] compile_error!(\"RUSTFLAGS lost\");\nfn main() {}\n")
            .expect("repo source");
        build(Some("--cfg repo_env_flag"));
        let compiler_args = fs::read_to_string(&compiler_log).expect("recorded rustc arguments");
        assert!(compiler_args.contains("link-arg=-Wl,--threads=2"), "linker cap did not reach rustc: {compiler_args}");
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn linker_cap_wrapper_respects_explicit_linker_and_target() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let wrapper = stage_local_rustc_wrapper(temp.path()).expect("stage wrapper");
        let compiler = temp.path().join("fake-rustc");
        fs::write(&compiler, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").expect("fake rustc");
        fs::set_permissions(&compiler, fs::Permissions::from_mode(0o755)).expect("executable fake rustc");
        for (args, cap) in [
            (vec!["--crate-name", "sample"], true),
            (vec!["-C", "link-arg=-fuse-ld=lld"], true),
            (vec!["-C", "link-arg=-fuse-ld=mold"], false),
            (vec!["-C", "link-arg=-fuse-ld=bfd"], false),
            (vec!["-C", "link-arg=-fuse-ld=gold"], false),
            (vec!["-C", "link-arg=-fuse-ld=wild"], false),
            (vec!["-C", "linker=/usr/bin/ld"], false),
            (vec!["-C", "linker-features=-lld"], false),
            (vec!["--target", "aarch64-unknown-linux-gnu"], false),
            (vec!["--target=aarch64-unknown-linux-gnu"], false),
        ] {
            let output =
                ProcessCommand::new(&wrapper).arg(&compiler).args(&args).env("FLOTILLA_LINKER_THREADS", "2").output().expect("run wrapper");
            assert!(output.status.success(), "wrapper failed for {args:?}");
            let output = String::from_utf8(output.stdout).expect("UTF-8 arguments");
            assert_eq!(output.contains("link-arg=-Wl,--threads=2"), cap, "wrong cap for {args:?}: {output}");
        }
        let output =
            ProcessCommand::new(&wrapper).arg(&compiler).env_remove("FLOTILLA_LINKER_THREADS").output().expect("run wrapper without cap");
        assert!(output.status.success(), "missing optional cap must not fail rustc");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("--threads="));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linker_cap_wrapper_passes_hyphenated_variables_to_rustc() {
        let temp = tempfile::tempdir().expect("tempdir");
        let wrapper = stage_local_rustc_wrapper(temp.path()).expect("stage wrapper");
        let output = ProcessCommand::new(&wrapper)
            .arg("/usr/bin/env")
            .env("CARGO_BIN_EXE_fake-tables", "/target/debug/fake-tables")
            .env_remove("FLOTILLA_LINKER_THREADS")
            .output()
            .expect("run wrapper");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let environment = String::from_utf8(output.stdout).expect("UTF-8 environment");
        assert!(environment.lines().any(|line| line == "CARGO_BIN_EXE_fake-tables=/target/debug/fake-tables"), "{environment}");
    }

    struct TestToolContext;
    #[async_trait]
    impl EnvironmentToolContext for TestToolContext {
        async fn rust_build_jobs(&self) -> Result<usize, String> {
            Ok(2)
        }
    }

    #[derive(Default)]
    struct FourthTool {
        preparations: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl EnvironmentToolFactory for FourthTool {
        fn provider_kinds(&self) -> &[EnvironmentToolProviderKind] {
            &[DOCKER_PROVIDER_KIND]
        }
        async fn prepare(&self, _name: &str, _context: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String> {
            self.preparations.fetch_add(1, Ordering::Relaxed);
            Ok(EnvironmentTool::new("fourth", "/opt/fourth/fourth"))
        }
    }
    pub(crate) fn with_fourth_tool(mut provisioner: EnvironmentToolProvisioner) -> EnvironmentToolProvisioner {
        provisioner.factories.push(Arc::new(FourthTool::default()));
        provisioner
    }

    // Behaviour: only applicable factories prepare, including failures. Empty
    // registries and duplicate enrollments preserve ordered delivery. Preparation stops at the first applicable failure.
    #[hegel::test]
    fn filters_registered_tools(tc: hegel::TestCase) {
        use hegel::generators as gs;
        // Cover empty through duplicate registration, supported and unsupported kinds,
        // and failure at every position (before, between, or after successful factories).
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(4));
        let docker = tc.draw(gs::booleans());
        let fail = tc.draw(gs::booleans());
        let fail_at = tc.draw(gs::integers::<usize>().min_value(0).max_value(count));
        let preparations = Arc::new(AtomicUsize::new(0));
        let mut factories: Vec<Arc<dyn EnvironmentToolFactory>> = (0..count)
            .map(|_| Arc::new(FourthTool { preparations: Arc::clone(&preparations) }) as Arc<dyn EnvironmentToolFactory>)
            .collect();
        if fail {
            factories.insert(fail_at, Arc::new(FailingTool { name: "test", error: "unavailable".into() }));
        }
        static RUNTIME: LazyLock<tokio::runtime::Runtime> =
            LazyLock::new(|| tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime"));
        let result = RUNTIME.block_on(EnvironmentToolProvisioner::new(factories).prepare(
            if docker { DOCKER_PROVIDER_KIND } else { EnvironmentToolProviderKind("other") },
            "work",
            &TestToolContext,
        ));
        if docker && fail {
            assert!(result.unwrap_err().contains("unavailable"));
        } else {
            assert_eq!(
                result.unwrap().iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(),
                vec!["fourth"; if docker { count } else { 0 }]
            );
        }
        assert_eq!(
            preparations.load(Ordering::Relaxed),
            if !docker {
                0
            } else if fail {
                fail_at
            } else {
                count
            }
        );
    }
}
