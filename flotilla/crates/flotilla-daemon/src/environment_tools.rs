#[cfg(test)]
use std::{env, io::Read};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_environment::environment::EnvironmentTool;
use flotilla_environment::environment::EnvironmentToolAsset;
use flotilla_environment::environment::EnvironmentToolAssetAccess;
use flotilla_environment::environment::EnvironmentToolAssetKind;
use flotilla_environment::environment::EnvironmentVariableUpdate;
use flotilla_environment::environment::CONTAINED_DAEMON_REQUIRED_ENV;
use flotilla_environment::environment::{contained_daemon_socket_path, DAEMON_SOCKET_ENV};
use flotilla_paths::path_context::DaemonHostPath;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provider_runtime::CommandRunner;
use rigging_process::atomic_write::{write_atomic_async, Durability};
use tokio::sync::OnceCell;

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
pub(crate) const ENVIRONMENT_FLOTILLA_DIRECTORY: &str = "/opt/flotilla/bin";
pub(crate) const ENVIRONMENT_FLOTILLA_PATH: &str = "/opt/flotilla/crew-bin/flotilla";
const FLOTILLA_LAUNCHER_NAME: &str = "contained-flotilla-launcher";
const FLOTILLA_LAUNCHER: &str = "#!/bin/sh\nexec /opt/flotilla/bin/flotilla \"$@\"\n";
pub(crate) const ENVIRONMENT_CLEAT_PATH: &str = "/opt/flotilla/crew-bin/cleat";
pub(crate) const ENVIRONMENT_CLEAT_LIBRARY_DIR: &str = "/opt/flotilla/lib";
pub(crate) const ENVIRONMENT_CLEAT_GHOSTTY_LIBRARY_PATH: &str = "/opt/flotilla/lib/libghostty-vt.so.0";
/// Cleat's state in a vessel the built-in Docker route makes, where it is a mount of this host's
/// `contained-cleat/<environment>`. A vessel layer delivered through its agent (drydock) names
/// its own prefix instead, which the vessel's user owns (#4750).
pub(crate) const ENVIRONMENT_CLEAT_RUNTIME_DIR: &str = "/var/lib/flotilla/cleat";
const CLEAT_GHOSTTY_LIBRARY: &str = "libghostty-vt.so.0";
#[cfg(test)]
const FLEET_INSTALL_MARKER: &str = "# managed by fleet-install";
#[cfg(test)]
const FLEET_INSTALL_LAUNCHER_PREFIX: &[u8] = b"#!/usr/bin/env bash\n# managed by fleet-install\n";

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

struct LocalToolContext<'a> {
    daemon: &'a Arc<InProcessDaemon>,
    config: &'a Arc<ConfigStore>,
    daemon_socket_path: Option<DaemonHostPath>,
}

// Enrollment order is delivery order. Add new local-host tools here; runtime
// and provider delivery plumbing do not need to know their identities.
type ToolRegistration = fn(&LocalToolContext<'_>) -> Arc<dyn EnvironmentToolFactory>;
#[cfg(unix)]
const REGISTERED_TOOLS: &[ToolRegistration] = &[FleetToolsTool::for_local_host];

#[cfg(not(unix))]
const REGISTERED_TOOLS: &[ToolRegistration] = &[FlotillaCliTool::for_local_host, CleatTool::for_local_host];

/// Prepares the provider-neutral set of tools required by a new environment.
///
/// Factories resolve host assets and durable state. The resulting
/// `EnvironmentTool` values are handed to the selected `EnvironmentProvider`,
/// which owns the delivery strategy.
pub(crate) struct EnvironmentToolProvisioner {
    factories: Vec<Arc<dyn EnvironmentToolFactory>>,
}

impl EnvironmentToolProvisioner {
    pub(crate) fn for_local_host(
        daemon: &Arc<InProcessDaemon>,
        config: &Arc<ConfigStore>,
        daemon_socket_path: Option<DaemonHostPath>,
    ) -> Self {
        let context = LocalToolContext { daemon, config, daemon_socket_path };
        Self::new(REGISTERED_TOOLS.iter().map(|register| register(&context)).collect())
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

    #[cfg(test)]
    pub(crate) fn fixed(
        flotilla_binary_path: DaemonHostPath,
        daemon_socket_path: DaemonHostPath,
        cleat_binary_path: DaemonHostPath,
        cleat_ghostty_library_path: DaemonHostPath,
        state_dir: PathBuf,
    ) -> Self {
        Self::new(vec![
            Arc::new(FlotillaCliTool { binary_path: Ok(flotilla_binary_path), daemon_socket_path: Ok(daemon_socket_path) }),
            Arc::new(CleatTool {
                binary_path: Ok(cleat_binary_path),
                ghostty_library_path: OnceCell::new_with(Some(cleat_ghostty_library_path)),
                state_root: state_dir.join("contained-cleat"),
                runner: None,
            }),
        ])
    }

    #[cfg(test)]
    pub(crate) fn with_unavailable_cleat(
        flotilla_binary_path: DaemonHostPath,
        daemon_socket_path: DaemonHostPath,
        error: impl Into<String>,
    ) -> Self {
        Self::new(vec![
            Arc::new(FlotillaCliTool { binary_path: Ok(flotilla_binary_path), daemon_socket_path: Ok(daemon_socket_path) }),
            Arc::new(FailingTool { name: "cleat", error: error.into() }),
        ])
    }
}

/// Stable real directory assets let bind mounts see link replacement without
/// masking image-owned harnesses. Other providers can populate volumes/upload.
#[cfg(unix)]
struct FleetToolsTool {
    generation: Option<PathBuf>,
    cli: Arc<dyn EnvironmentToolFactory>,
    cleat: Arc<dyn EnvironmentToolFactory>,
    root: PathBuf,
    publisher: flotilla_environment::tools::Publisher,
}
#[cfg(unix)]
impl FleetToolsTool {
    fn for_local_host(context: &LocalToolContext<'_>) -> Arc<dyn EnvironmentToolFactory> {
        Arc::new(Self {
            generation: None,
            cli: FlotillaCliTool::for_local_host(context),
            cleat: CleatTool::for_local_host(context),
            root: context.config.state_dir().join("environment-tools/fleet").as_path().to_path_buf(),
            publisher: Default::default(),
        })
    }
}
#[cfg(unix)]
#[async_trait]
impl EnvironmentToolFactory for FleetToolsTool {
    fn provider_kinds(&self) -> &[EnvironmentToolProviderKind] {
        &[DOCKER_PROVIDER_KIND, SSH_HOST_PROVIDER_KIND]
    }
    async fn prepare(&self, name: &str, context: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String> {
        let mut cli = self.cli.prepare(name, context).await?;
        let cleat = self.cleat.prepare(name, context).await?;
        let tools = match &self.generation {
            Some(root) => flotilla_environment::guest_tools::GuestTools::resolve(root, &context.guest_platform())?,
            None => flotilla_environment::guest_tools::GuestTools::installed(&context.guest_platform())?,
        };
        self.publisher
            .publish(&self.root, (&tools).into())
            .map_err(|error| format!("publish guest platform {} tools: {error}", context.guest_platform()))?;
        let composition = tools.composition();
        if let Some(prefix) = context.tools_prefix() {
            return Ok(generation_layer(&self.root, prefix, composition));
        }
        let mount = Path::new(ENVIRONMENT_GUEST_PREFIX);
        cli.assets.remove(0);
        for directory in published_directories(composition) {
            cli.assets.push(EnvironmentToolAsset::new(
                self.root.join(&directory),
                mount.join(&directory),
                EnvironmentToolAssetKind::Directory,
                EnvironmentToolAssetAccess::ReadOnly,
                "generation tools",
            ));
        }
        cli.assets.extend(cleat.assets.into_iter().skip(2));
        cli.environment.extend(cleat.environment.into_iter().filter(|update| {
            !matches!(update,
            EnvironmentVariableUpdate::PrependPath { name, .. } if name == "LD_LIBRARY_PATH")
        }));
        // Candidate cleat uses $ORIGIN/../lib. A current-link LD_LIBRARY_PATH
        // would mix an already-selected old binary with a newly-flipped library.
        for directory in composition.path_entries(mount) {
            cli.environment.push(EnvironmentVariableUpdate::prepend_path("PATH", directory.to_string_lossy()));
        }
        for (name, value) in composition.variables(mount) {
            cli.environment.push(EnvironmentVariableUpdate::set(name, value, "generation tools"));
        }
        Ok(cli)
    }
}

/// The real directories a published layer occupies: its generations under
/// `tools` and each directory of stable entry points the declaration exposes.
#[cfg(unix)]
fn published_directories(composition: &flotilla_environment::composition::Composition) -> Vec<PathBuf> {
    std::iter::once(PathBuf::from("tools")).chain(composition.exposed_directories()).collect()
}

/// The published generation under `prefix`, as real directories of relative
/// links: nothing that needs a mount or root. Which directories, and the
/// environment around them, come from the composition (#3792, #3874).
#[cfg(unix)]
fn generation_layer(root: &Path, prefix: &Path, composition: &flotilla_environment::composition::Composition) -> EnvironmentTool {
    let cli = composition.member(flotilla_environment::composition::role::CLI).and_then(|member| member.install.as_deref());
    let mut layer = EnvironmentTool::new("flotilla", prefix.join(cli.unwrap_or("bin/flotilla")));
    for directory in published_directories(composition) {
        layer = layer.with_asset(EnvironmentToolAsset::new(
            root.join(&directory),
            prefix.join(&directory),
            EnvironmentToolAssetKind::Directory,
            EnvironmentToolAssetAccess::ReadOnly,
            "generation tools",
        ));
    }
    layer
}

struct FlotillaCliTool {
    binary_path: Result<DaemonHostPath, String>,
    daemon_socket_path: Result<DaemonHostPath, String>,
}

#[async_trait]
impl EnvironmentToolFactory for FlotillaCliTool {
    fn provider_kinds(&self) -> &[EnvironmentToolProviderKind] {
        &[DOCKER_PROVIDER_KIND]
    }
    async fn prepare(&self, _environment_name: &str, _context: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String> {
        let binary_path =
            self.binary_path.as_ref().map_err(|error| format!("flotilla CLI unavailable for environment provisioning: {error}"))?;
        let daemon_socket_path =
            self.daemon_socket_path.as_ref().map_err(|error| format!("flotilla CLI unavailable for environment provisioning: {error}"))?;
        let binary_directory =
            binary_path.as_path().parent().ok_or_else(|| format!("flotilla CLI binary has no parent directory: {binary_path}"))?;
        let launcher_path = daemon_socket_path
            .as_path()
            .parent()
            .ok_or_else(|| format!("daemon socket has no parent directory: {daemon_socket_path}"))?
            .join(FLOTILLA_LAUNCHER_NAME);
        ensure_flotilla_launcher(&launcher_path).await?;
        let environment_socket_path = contained_daemon_socket_path(daemon_socket_path.as_path());
        Ok(EnvironmentTool::new("flotilla", ENVIRONMENT_FLOTILLA_PATH)
            .with_environment(EnvironmentVariableUpdate::prepend_path("PATH", "/opt/flotilla/crew-bin"))
            .with_asset(EnvironmentToolAsset::new(
                binary_directory.to_path_buf(),
                ENVIRONMENT_FLOTILLA_DIRECTORY,
                EnvironmentToolAssetKind::Directory,
                EnvironmentToolAssetAccess::ReadOnly,
                "the flotilla CLI",
            ))
            .with_asset(EnvironmentToolAsset::new(
                launcher_path,
                ENVIRONMENT_FLOTILLA_PATH,
                EnvironmentToolAssetKind::File,
                EnvironmentToolAssetAccess::ReadOnly,
                "the flotilla CLI",
            ))
            .with_asset(EnvironmentToolAsset::new(
                daemon_socket_path.as_path().to_path_buf(),
                environment_socket_path.clone(),
                EnvironmentToolAssetKind::UnixSocket,
                EnvironmentToolAssetAccess::SharedWritable,
                "the daemon socket",
            ))
            .with_environment(EnvironmentVariableUpdate::set(
                DAEMON_SOCKET_ENV,
                environment_socket_path.to_string_lossy(),
                "the daemon socket",
            ))
            .with_environment(EnvironmentVariableUpdate::set(CONTAINED_DAEMON_REQUIRED_ENV, "1", "the contained host-daemon requirement")))
    }
}

async fn ensure_flotilla_launcher(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let current = tokio::fs::read(path).await.ok();
    if current.as_deref() != Some(FLOTILLA_LAUNCHER.as_bytes()) {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| format!("create flotilla CLI launcher directory {}: {error}", parent.display()))?;
        }
        write_atomic_async(path, FLOTILLA_LAUNCHER, Some(0o755), Durability::Unsynced)
            .await
            .map_err(|error| format!("publish flotilla CLI launcher at {}: {error}", path.display()))?;
    }
    #[cfg(unix)]
    if tokio::fs::metadata(path).await.map_err(|error| error.to_string())?.permissions().mode() & 0o7777 != 0o755 {
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .await
            .map_err(|error| format!("make flotilla CLI launcher executable at {}: {error}", path.display()))?;
    }
    Ok(())
}

/// Copies the binary rather than reading it whole for `write_atomic`; the copy keeps its mode.
fn stage_flotilla_binary(binary_path: &DaemonHostPath, staging_directory: &Path) -> Result<DaemonHostPath, String> {
    std::fs::create_dir_all(staging_directory)
        .map_err(|error| format!("create flotilla CLI staging directory {}: {error}", staging_directory.display()))?;
    let staged_path = staging_directory.join("flotilla");
    let temporary_path = staging_directory.join(format!(".flotilla-{}.tmp", uuid::Uuid::new_v4()));
    std::fs::copy(binary_path.as_path(), &temporary_path)
        .map_err(|error| format!("stage flotilla CLI from {} to {}: {error}", binary_path.as_path().display(), temporary_path.display()))?;
    if let Err(error) = std::fs::rename(&temporary_path, &staged_path) {
        let _ = std::fs::remove_file(&temporary_path);
        return Err(format!("publish staged flotilla CLI at {}: {error}", staged_path.display()));
    }
    Ok(DaemonHostPath::new(staged_path))
}

struct CleatTool {
    binary_path: Result<DaemonHostPath, String>,
    ghostty_library_path: OnceCell<DaemonHostPath>,
    state_root: PathBuf,
    runner: Option<Arc<dyn CommandRunner>>,
}

#[async_trait]
impl EnvironmentToolFactory for CleatTool {
    fn provider_kinds(&self) -> &[EnvironmentToolProviderKind] {
        &[DOCKER_PROVIDER_KIND]
    }
    async fn prepare(&self, environment_name: &str, _context: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String> {
        let binary_path = self.binary_path.as_ref().map_err(|error| format!("cleat unavailable for environment provisioning: {error}"))?;
        let ghostty_library_path = self
            .ghostty_library_path
            .get_or_try_init(|| resolve_cleat_ghostty_library(self.runner.as_deref(), binary_path))
            .await
            .map_err(|error| format!("cleat unavailable for environment provisioning: {error}"))?;
        let state_path = self.state_root.join(environment_name);
        tokio::fs::create_dir_all(&state_path)
            .await
            .map_err(|error| format!("create durable cleat state directory {}: {error}", state_path.display()))?;

        Ok(EnvironmentTool::new("cleat", ENVIRONMENT_CLEAT_PATH)
            .with_environment(EnvironmentVariableUpdate::prepend_path("PATH", "/opt/flotilla/crew-bin"))
            .with_asset(EnvironmentToolAsset::new(
                binary_path.as_path().to_path_buf(),
                ENVIRONMENT_CLEAT_PATH,
                EnvironmentToolAssetKind::File,
                EnvironmentToolAssetAccess::ReadOnly,
                "the cleat CLI",
            ))
            .with_asset(EnvironmentToolAsset::new(
                ghostty_library_path.as_path().to_path_buf(),
                ENVIRONMENT_CLEAT_GHOSTTY_LIBRARY_PATH,
                EnvironmentToolAssetKind::File,
                EnvironmentToolAssetAccess::ReadOnly,
                "the cleat VT library",
            ))
            .with_asset(EnvironmentToolAsset::new(
                state_path,
                ENVIRONMENT_CLEAT_RUNTIME_DIR,
                EnvironmentToolAssetKind::Directory,
                EnvironmentToolAssetAccess::SharedWritable,
                "durable cleat state",
            ))
            .with_environment(EnvironmentVariableUpdate::set("CLEAT_RUNTIME_DIR", ENVIRONMENT_CLEAT_RUNTIME_DIR, "durable cleat state"))
            .with_environment(EnvironmentVariableUpdate::prepend_path("LD_LIBRARY_PATH", ENVIRONMENT_CLEAT_LIBRARY_DIR)))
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
fn resolve_cleat_binary_from(path: &Path, current_dir: &Path, search_path: Option<&std::ffi::OsStr>) -> Result<DaemonHostPath, String> {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else if path.components().count() > 1 {
        current_dir.join(path)
    } else {
        let search_path = search_path.ok_or_else(|| format!("resolve {}: PATH is unavailable", path.display()))?;
        env::split_paths(search_path)
            .map(|directory| directory.join(path))
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| format!("resolve {}: binary is no longer present on PATH", path.display()))?
    };
    let canonical = std::fs::canonicalize(&candidate).map_err(|error| format!("resolve host binary {}: {error}", candidate.display()))?;
    if !canonical.is_file() {
        return Err(format!("resolved host binary is not a file: {}", canonical.display()));
    }
    let canonical = resolve_fleet_cleat_launcher(&canonical)?.unwrap_or(canonical);
    Ok(DaemonHostPath::new(canonical))
}

#[cfg(test)]
fn resolve_fleet_cleat_launcher(path: &Path) -> Result<Option<PathBuf>, String> {
    let Ok(mut file) = std::fs::File::open(path) else {
        return Ok(None);
    };
    let mut prefix = [0; FLEET_INSTALL_LAUNCHER_PREFIX.len()];
    if file.read_exact(&mut prefix).is_err() || prefix != FLEET_INSTALL_LAUNCHER_PREFIX {
        return Ok(None);
    }
    let mut command_text = String::new();
    file.read_to_string(&mut command_text).map_err(|error| format!("read fleet cleat launcher {}: {error}", path.display()))?;
    let mut lines = command_text.lines();
    let command = lines.next().ok_or_else(|| format!("fleet cleat launcher has no exec command: {}", path.display()))?;
    if lines.any(|line| !line.trim().is_empty()) {
        return Err(format!("fleet cleat launcher has unexpected trailing content: {}", path.display()));
    }
    let encoded_target = command
        .strip_prefix("exec ")
        .and_then(|command| command.strip_suffix(" \"$@\""))
        .ok_or_else(|| format!("fleet cleat launcher has an unexpected exec command: {}", path.display()))?;
    let target = decode_bash_printf_q_word(encoded_target)
        .ok_or_else(|| format!("fleet cleat launcher target is not a supported shell word: {}", path.display()))?;
    let target = PathBuf::from(target);
    if !target.is_absolute() {
        return Err(format!("fleet cleat launcher target is not absolute: {}", target.display()));
    }
    let canonical = std::fs::canonicalize(&target)
        .map_err(|error| format!("resolve fleet cleat binary {} from launcher {}: {error}", target.display(), path.display()))?;
    if !canonical.is_file() {
        return Err(format!("resolved fleet cleat binary is not a file: {}", canonical.display()));
    }
    Ok(Some(canonical))
}

/// Decodes the ordinary one-word form emitted by Bash's `printf %q`.
///
/// Fleet install roots must be filesystem paths, so control-character paths
/// (which Bash renders using `$'...'`) are deliberately unsupported.
#[cfg(test)]
fn decode_bash_printf_q_word(encoded: &str) -> Option<String> {
    if encoded.is_empty() {
        return None;
    }
    let mut decoded = String::with_capacity(encoded.len());
    let mut characters = encoded.chars();
    while let Some(character) = characters.next() {
        match character {
            '\\' => decoded.push(characters.next()?),
            character if character.is_whitespace() || "'\"$`;|&()<>".contains(character) => return None,
            character => decoded.push(character),
        }
    }
    Some(decoded)
}

fn running_daemon_flotilla_binary() -> Result<DaemonHostPath, String> {
    #[cfg(unix)]
    {
        flotilla_environment::guest_tools::GuestTools::installed(&flotilla_environment::guest_tools::linux_amd64())
            .map(|tools| DaemonHostPath::new(tools.file(flotilla_environment::composition::role::CLI)))
    }
    #[cfg(not(unix))]
    {
        Err("guest platform linux/amd64 tools require a Unix controller".into())
    }
}

async fn resolve_cleat_ghostty_library(
    runner: Option<&dyn CommandRunner>,
    cleat_binary_path: &DaemonHostPath,
) -> Result<DaemonHostPath, String> {
    if let Some(generation_root) = cleat_binary_path.as_path().parent().and_then(Path::parent) {
        let bundled_library = generation_root.join("lib").join(CLEAT_GHOSTTY_LIBRARY);
        if bundled_library.is_file() {
            let canonical = std::fs::canonicalize(&bundled_library)
                .map_err(|error| format!("resolve bundled cleat runtime library {}: {error}", bundled_library.display()))?;
            return Ok(DaemonHostPath::new(canonical));
        }
    }
    let runner = runner.ok_or_else(|| "local command runner unavailable for cleat asset discovery".to_string())?;
    let binary = cleat_binary_path.as_path().to_string_lossy().into_owned();
    let output = runner.run_output("ldd", &[&binary], Path::new("/"), &ChannelLabel::Default).await?;
    if !output.success() {
        return Err(format!("inspect cleat runtime libraries: {}", output.stderr.trim()));
    }
    let path = output.stdout.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        (fields.next() == Some(CLEAT_GHOSTTY_LIBRARY) && fields.next() == Some("=>"))
            .then(|| fields.next())
            .flatten()
            .filter(|path| *path != "not")
    });
    let path = path.ok_or_else(|| format!("cleat runtime library {CLEAT_GHOSTTY_LIBRARY} was not resolved by ldd"))?;
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(format!("cleat runtime library resolved to a non-absolute path: {}", path.display()));
    }
    Ok(DaemonHostPath::new(path))
}

impl FlotillaCliTool {
    fn for_local_host(context: &LocalToolContext<'_>) -> Arc<dyn EnvironmentToolFactory> {
        Arc::new(Self {
            binary_path: running_daemon_flotilla_binary()
                .and_then(|path| stage_flotilla_binary(&path, context.config.state_dir().join("environment-tools/flotilla-bin").as_path())),
            daemon_socket_path: context.daemon_socket_path.clone().ok_or_else(|| "daemon socket path unavailable".to_string()),
        })
    }
}
impl CleatTool {
    fn for_local_host(context: &LocalToolContext<'_>) -> Arc<dyn EnvironmentToolFactory> {
        Arc::new(Self {
            binary_path: {
                #[cfg(unix)]
                {
                    flotilla_environment::guest_tools::GuestTools::installed(&flotilla_environment::guest_tools::linux_amd64())
                        .map(|tools| DaemonHostPath::new(tools.file(flotilla_environment::composition::role::CLEAT)))
                }
                #[cfg(not(unix))]
                {
                    Err("guest platform linux/amd64 tools require a Unix controller".into())
                }
            },
            ghostty_library_path: OnceCell::new(),
            state_root: context.config.state_dir().join("contained-cleat").as_path().to_path_buf(),
            runner: context.daemon.local_command_runner(),
        })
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

    use flotilla_discovery_testkit::DiscoveryMockRunner;
    use tempfile::TempDir;

    use super::*;
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../ci/fleet-candidates/fixtures/guest_tools.rs"));

    // Generation tools expose stable real directories and complete assets,
    // preserving image siblings while later link replacement remains visible.
    // Unchanged reconciliation must preserve file identity so the agent's
    // layer cache can reuse its digest; a permission repair still works.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn unchanged_launcher_preparation_preserves_file_identity() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = TempDir::new().unwrap();
        let launcher = root.path().join("launcher");
        ensure_flotilla_launcher(&launcher).await.unwrap();
        let before = fs::metadata(&launcher).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        ensure_flotilla_launcher(&launcher).await.unwrap();
        let after = fs::metadata(&launcher).unwrap();
        assert_eq!((before.ino(), before.ctime(), before.ctime_nsec()), (after.ino(), after.ctime(), after.ctime_nsec()));
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o644)).unwrap();
        ensure_flotilla_launcher(&launcher).await.unwrap();
        assert_eq!(fs::metadata(&launcher).unwrap().permissions().mode() & 0o777, 0o755);
    }

    #[tokio::test]
    async fn fleet_tools_publish_complete_generations_through_stable_directory_assets() {
        let temp = TempDir::new().unwrap();
        let release = temp.path().join("release");
        write_guest_fixture(&release);
        let guest = release.join("share/flotilla/guest-tools/linux-amd64");
        let factory = FleetToolsTool {
            generation: Some(release.clone()),
            cli: Arc::new(FlotillaCliTool {
                binary_path: Ok(DaemonHostPath::new(guest.join("bin/flotilla-vessel"))),
                daemon_socket_path: Ok(DaemonHostPath::new(temp.path().join("run/flotilla.sock"))),
            }),
            cleat: Arc::new(CleatTool {
                binary_path: Ok(DaemonHostPath::new(guest.join("bin/cleat"))),
                ghostty_library_path: OnceCell::new_with(Some(DaemonHostPath::new(guest.join("lib/libghostty-vt.so.0")))),
                state_root: temp.path().join("state/cleat"),
                runner: None,
            }),
            root: temp.path().join("provider"),
            publisher: Default::default(),
        };
        let tool = factory.prepare("vessel", &TestToolContext).await.unwrap();
        let parent = tool.assets.iter().find(|asset| asset.environment_path.as_path() == Path::new("/opt/flotilla/bin")).unwrap();
        assert_eq!(parent.host_path.as_path(), factory.root.join("bin"));
        assert!(tool.assets.iter().all(|asset| asset.environment_path.as_path() != Path::new("/opt/flotilla")));
        assert_eq!(parent.kind, EnvironmentToolAssetKind::Directory);
        assert!(tool
            .environment
            .iter()
            .all(|update| !matches!(update, EnvironmentVariableUpdate::PrependPath { name, .. } if name == "LD_LIBRARY_PATH")));
        assert!(tool.assets.iter().all(|asset| asset.kind != EnvironmentToolAssetKind::File
            || asset.environment_path.as_path() == Path::new(ENVIRONMENT_FLOTILLA_PATH)));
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
        let before = fs::read(factory.root.join("bin/cleat")).expect("published cleat");
        // Tampering a verified cohort refuses and preserves the last publication.
        for missing in ["share/terminfo/x/xterm-ghostty", "lib/libghostty-vt.so.0"] {
            let path = guest.join(missing);
            let bytes = fs::read(&path).expect("asset");
            fs::remove_file(&path).expect("remove asset");
            let error = factory.prepare("missing-assets", &TestToolContext).await.unwrap_err();
            assert!(error.contains("guest platform linux/amd64"), "{error}");
            assert_eq!(fs::read(factory.root.join("bin/cleat")).expect("published cleat"), before);
            fs::write(path, bytes).expect("restore asset");
        }
    }

    #[test]
    fn resolves_detected_host_binary_names_through_path() {
        let temp = TempDir::new().expect("tempdir");
        let binary = temp.path().join("cleat");
        fs::write(&binary, b"test binary").expect("write binary");
        let search_path = env::join_paths([temp.path()]).expect("search path");

        let resolved =
            resolve_cleat_binary_from(Path::new("cleat"), Path::new("/not-used"), Some(&search_path)).expect("resolve detected binary");

        assert_eq!(resolved.as_path(), binary.canonicalize().expect("canonical binary"));
    }

    #[tokio::test]
    async fn prepares_cleat_from_a_fleet_launcher() {
        let temp = TempDir::new().expect("tempdir");
        let fleet_root = temp.path().join("fleet root");
        let generation = fleet_root.join("releases/generation-1");
        let binary = generation.join("bin/cleat");
        let library = generation.join("lib/libghostty-vt.so.0");
        fs::create_dir_all(binary.parent().expect("binary parent")).expect("generation binary directory");
        fs::create_dir_all(library.parent().expect("library parent")).expect("generation library directory");
        fs::write(&binary, b"cleat binary").expect("generation binary");
        fs::write(&library, b"ghostty library").expect("generation library");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&generation, fleet_root.join("current")).expect("current generation link");

        let launcher_directory = temp.path().join("bin");
        fs::create_dir_all(&launcher_directory).expect("launcher directory");
        let launcher = launcher_directory.join("cleat");
        let encoded_root = fleet_root.to_string_lossy().replace(' ', "\\ ");
        fs::write(&launcher, format!("#!/usr/bin/env bash\n{FLEET_INSTALL_MARKER}\nexec {encoded_root}/current/bin/cleat \"$@\"\n"))
            .expect("fleet launcher");
        let search_path = env::join_paths([launcher_directory]).expect("search path");

        let resolved = resolve_cleat_binary_from(Path::new("cleat"), Path::new("/not-used"), Some(&search_path))
            .expect("resolve generation binary from launcher");
        let tool = CleatTool {
            binary_path: Ok(resolved),
            ghostty_library_path: OnceCell::new(),
            state_root: temp.path().join("state"),
            runner: None,
        }
        .prepare("contained-work", &TestToolContext)
        .await
        .expect("prepare cleat from fleet launcher");

        assert_eq!(tool.assets[0].host_path.as_path(), binary.canonicalize().expect("canonical generation binary"));
        assert_eq!(tool.assets[1].host_path.as_path(), library.canonicalize().expect("canonical generation library"));
    }

    #[test]
    fn rejects_a_fleet_cleat_launcher_with_a_relative_target() {
        let temp = TempDir::new().expect("tempdir");
        let launcher = temp.path().join("cleat");
        fs::write(&launcher, format!("#!/usr/bin/env bash\n{FLEET_INSTALL_MARKER}\nexec relative/bin/cleat \"$@\"\n"))
            .expect("fleet launcher");

        let error = resolve_fleet_cleat_launcher(&launcher).expect_err("relative launcher target should fail");

        assert_eq!(error, "fleet cleat launcher target is not absolute: relative/bin/cleat");
    }

    #[test]
    fn rejects_unexpected_commands_in_a_fleet_cleat_launcher() {
        let temp = TempDir::new().expect("tempdir");
        let launcher = temp.path().join("cleat");
        fs::write(
            &launcher,
            format!("#!/usr/bin/env bash\n{FLEET_INSTALL_MARKER}\nexec /fleet/current/bin/cleat \"$@\"\necho unexpected\n"),
        )
        .expect("fleet launcher");

        let error = resolve_fleet_cleat_launcher(&launcher).expect_err("extra launcher command should fail");

        assert_eq!(error, format!("fleet cleat launcher has unexpected trailing content: {}", launcher.display()));
    }

    #[test]
    fn stages_only_the_flotilla_cli_for_contained_directory_mounts() {
        let temp = TempDir::new().expect("tempdir");
        let source_directory = temp.path().join("target/debug");
        let staging_directory = temp.path().join("state/environment-tools/flotilla-bin");
        fs::create_dir_all(&source_directory).expect("source directory");
        let source = source_directory.join("flotilla");
        fs::write(&source, b"old cli").expect("source CLI");
        fs::write(source_directory.join("unrelated-test-binary"), b"must not be exposed").expect("unrelated binary");

        let staged = stage_flotilla_binary(&DaemonHostPath::new(&source), &staging_directory).expect("stage CLI");

        assert_eq!(staged.as_path(), staging_directory.join("flotilla"));
        assert_eq!(fs::read(staged.as_path()).expect("staged CLI"), b"old cli");
        assert_eq!(fs::read_dir(&staging_directory).expect("staging directory").count(), 1);

        fs::write(&source, b"new cli").expect("replace source CLI");
        stage_flotilla_binary(&DaemonHostPath::new(source), &staging_directory).expect("restage CLI");
        assert_eq!(fs::read(staged.as_path()).expect("updated staged CLI"), b"new cli");
    }

    #[tokio::test]
    async fn flotilla_cli_uses_a_directory_mount_for_upgrade_visibility() {
        let temp = TempDir::new().expect("tempdir");
        let socket_path = temp.path().join("flotilla.sock");
        let tool = FlotillaCliTool {
            binary_path: Ok(DaemonHostPath::new("/opt/flotilla/bin/flotilla")),
            daemon_socket_path: Ok(DaemonHostPath::new(socket_path)),
        }
        .prepare("contained-work", &TestToolContext)
        .await
        .expect("prepare flotilla CLI");

        assert_eq!(tool.executable.as_path(), Path::new("/opt/flotilla/crew-bin/flotilla"));
        assert_eq!(tool.assets[0].host_path.as_path(), Path::new("/opt/flotilla/bin"));
        assert_eq!(tool.assets[0].environment_path.as_path(), Path::new("/opt/flotilla/bin"));
        assert_eq!(tool.assets[0].kind, EnvironmentToolAssetKind::Directory);
        assert_eq!(tool.assets[1].environment_path.as_path(), Path::new("/opt/flotilla/crew-bin/flotilla"));
        assert_eq!(fs::read_to_string(tool.assets[1].host_path.as_path()).expect("read launcher"), FLOTILLA_LAUNCHER);
    }

    #[tokio::test]
    async fn resolves_the_cleat_vt_library_from_the_host_asset_set() {
        let temp = TempDir::new().expect("tempdir");
        let binary = temp.path().join("direct/bin/cleat");
        let library = temp.path().join("runtime/libghostty-vt.so.0");
        let binary_arg = binary.to_string_lossy().into_owned();
        let library_arg = library.to_string_lossy().into_owned();
        let runner = DiscoveryMockRunner::builder()
            .on_run("ldd", &[&binary_arg], Ok(format!("\tlibghostty-vt.so.0 => {library_arg} (0x00007f)\n")))
            .build();

        let resolved = resolve_cleat_ghostty_library(Some(&runner), &DaemonHostPath::new(binary)).await.expect("resolve ghostty library");

        assert_eq!(resolved, DaemonHostPath::new(library));
    }

    #[tokio::test]
    async fn resolves_the_cleat_vt_library_from_the_generation_bundle() {
        let temp = TempDir::new().expect("tempdir");
        let binary = temp.path().join("generation/bin/cleat");
        let library = temp.path().join("generation/lib/libghostty-vt.so.0");
        fs::create_dir_all(binary.parent().expect("binary parent")).expect("binary directory");
        fs::create_dir_all(library.parent().expect("library parent")).expect("library directory");
        fs::write(&binary, b"cleat binary").expect("cleat binary");
        fs::write(&library, b"ghostty library").expect("ghostty library");
        let resolved = resolve_cleat_ghostty_library(None, &DaemonHostPath::new(binary)).await.expect("resolve bundled ghostty library");

        assert_eq!(resolved.as_path(), library.canonicalize().expect("canonical bundled library"));
    }

    struct TestToolContext;
    impl EnvironmentToolContext for TestToolContext {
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
            Ok(EnvironmentTool::new("fourth", "/opt/flotilla/crew-bin/fourth"))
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
