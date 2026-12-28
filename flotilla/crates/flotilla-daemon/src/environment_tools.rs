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
use flotilla_paths::path_context::DaemonHostPath;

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

#[async_trait]
pub(crate) trait EnvironmentToolFactory: Send + Sync {
    fn provider_kinds(&self) -> &[EnvironmentToolProviderKind];
    async fn prepare(&self, environment_name: &str, context: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String>;
}

/// Per-provisioning host facts. Factories query only the facts their tool needs.
pub(crate) trait EnvironmentToolContext: Send + Sync {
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
        Self::new(vec![Arc::new(FleetToolsTool::new(None, daemon_socket_path, config.state_dir().as_path()))])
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
        Self::new(vec![Arc::new(FleetToolsTool::new(Some(release), Some(daemon_socket_path), state_dir))])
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

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        fs,
        sync::{
            atomic::{AtomicUsize, Ordering},
            LazyLock,
        },
    };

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
        impl EnvironmentToolContext for PrefixContext {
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
            ["tools", "bin", "lib", "share/terminfo"].map(|directory| (factory.root.join(directory), prefix.join(directory))).to_vec()
        );
        assert!(layer.assets.iter().all(|asset| asset.kind == EnvironmentToolAssetKind::Directory && !asset.requires_mount()));
        assert!(layer.environment.is_empty());
        // A vessel made later in the same release takes the version already published: the
        // release's own files are not read again.
        fs::remove_dir_all(release.join("share/flotilla/guest-tools/linux-amd64")).unwrap();
        factory.prepare("another", &TestToolContext).await.expect("the version is already published");
    }

    struct TestToolContext;
    impl EnvironmentToolContext for TestToolContext {}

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
