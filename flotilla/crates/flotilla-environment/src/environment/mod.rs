#[cfg(unix)]
pub mod agent;
mod detection;
#[cfg(unix)]
pub mod drydock;
mod seam;
pub use seam::*;
pub mod docker;
pub mod docker_image;
pub mod docker_vessels;
pub mod dummy;
pub mod host_direct;
#[cfg(unix)]
mod host_files;
pub mod image;
pub mod image_dockerfile;
mod image_failure;
pub mod power;
pub mod registry_auth;
pub mod registry_client;
pub mod runner;
mod vessel_error;
pub mod vessel_ops;
pub use image::{ImageBuildService, LocalImageCache, OwnedBuilderSettings};
pub use registry_auth::RegistryAuth;
pub use vessel_error::VesselError;

#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_protocol::{
    provider::{Room, RoomAsk},
    DaemonHostPath, EnvironmentId, ExecutionEnvironmentPath, ImageId,
};
use serde::{Deserialize, Serialize};

use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner};
use flotilla_resources::PinUnpack;

/// Options for creating a new provisioned environment.
///
/// Runtime-only — not serializable.
#[derive(Debug, Clone, Default)]
pub struct CreateOpts {
    pub tokens: Vec<(String, String)>,
    pub working_directory: Option<ExecutionEnvironmentPath>,
    pub provisioned_mounts: Vec<ProvisionedMount>,
    /// Tools that must be made available inside the environment.
    ///
    /// Providers choose how to deliver these assets. Docker pushes read-only
    /// files after the agent hello; writable shared material and vessel-specific
    /// daemon endpoints remain mounts.
    pub tools: Vec<EnvironmentTool>,
    pub image_pull_policy: ImagePullPolicy,
    pub prepared_auth: PreparedEnvironmentAuth,
    /// CPU quota for this vessel. None leaves the provider's default.
    pub cpu_limit: Option<usize>,
    /// The host's devices this vessel is given, by CDI name. Every other vessel sees none.
    pub devices: Vec<String>,
}

/// Inputs shared by environment provisioning, without image concepts.
#[derive(Debug, Clone, Default)]
pub struct ProvisionOpts {
    pub tokens: Vec<(String, String)>,
    pub working_directory: Option<ExecutionEnvironmentPath>,
    pub provisioned_mounts: Vec<ProvisionedMount>,
    pub tools: Vec<EnvironmentTool>,
    pub cpu_limit: Option<usize>,
    /// The host's devices this vessel is given, by CDI name. Every other vessel sees none.
    pub devices: Vec<String>,
    pub device_use: DeviceUse,
}

/// What a vessel is given its devices for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DeviceUse {
    /// Its crew's work, which has the whole of each.
    #[default]
    Work,
    /// A short look at them, which takes as little as it can. Work that asks for them meanwhile
    /// waits for the look to end rather than being refused.
    Look,
}

/// Admitted operation credentials; callers never select an image through these options.
#[derive(Debug, Clone, Default)]
pub struct PrepareOpts {
    /// Requested OCI guest target; omitted selects the provider's admitted default.
    #[cfg(unix)]
    pub platform: Option<crate::platform::Platform>,
    pub prepared_auth: PreparedEnvironmentAuth,
}

impl From<CreateOpts> for ProvisionOpts {
    fn from(opts: CreateOpts) -> Self {
        Self {
            tokens: opts.tokens,
            working_directory: opts.working_directory,
            provisioned_mounts: opts.provisioned_mounts,
            tools: opts.tools,
            cpu_limit: opts.cpu_limit,
            devices: opts.devices,
            device_use: DeviceUse::Work,
        }
    }
}

/// Runtime-only opaque admitted pull credentials.
pub type PreparedEnvironmentAuth = Option<RegistryAuth>;

/// A host-side tool that an environment provider must make invokable inside a
/// provisioned environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentTool {
    pub name: String,
    pub executable: ExecutionEnvironmentPath,
    pub assets: Vec<EnvironmentToolAsset>,
    pub environment: Vec<EnvironmentVariableUpdate>,
}

impl EnvironmentTool {
    pub fn new(name: impl Into<String>, executable: impl Into<PathBuf>) -> Self {
        Self { name: name.into(), executable: ExecutionEnvironmentPath::new(executable), assets: Vec::new(), environment: Vec::new() }
    }

    pub fn with_asset(mut self, asset: EnvironmentToolAsset) -> Self {
        self.assets.push(asset);
        self
    }

    pub fn with_environment(mut self, update: EnvironmentVariableUpdate) -> Self {
        self.environment.push(update);
        self
    }
}

/// An asset needed by a tool inside an environment.
///
/// The source is deliberately described as a host path rather than as a bind
/// mount. Bind mounting is one provider's delivery strategy, not the contract.
/// Generation tools deliver stable real directories for `tools`, `bin`, `lib`,
/// and `share/terminfo` to the matching `/opt/flotilla` children.
/// Relative links from the latter three follow `tools/current`, which selects
/// `tools/<version>`. Preserve these links and expose atomic replacement to
/// running vessels: Docker mounts the real directories read-only; elsewhere the
/// vessel's agent is sent a version before the `current` link is replaced.
/// ReadOnly describes guest access; the provider owns and rewrites the source.
/// Do not mount resolved generation children (they pin the vessel), or the whole
/// `/opt/flotilla` parent (it would hide image-owned harnesses).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentToolAsset {
    pub host_path: DaemonHostPath,
    pub environment_path: ExecutionEnvironmentPath,
    pub kind: EnvironmentToolAssetKind,
    pub access: EnvironmentToolAssetAccess,
    pub purpose: String,
}

impl EnvironmentToolAsset {
    /// Host endpoints are vessel-specific mounts; an agent forward serves only
    /// what a mount cannot, such as loopback TCP. Writable shared material is not
    /// a pushed file.
    pub fn requires_mount(&self) -> bool {
        self.kind == EnvironmentToolAssetKind::UnixSocket
            || self.access == EnvironmentToolAssetAccess::SharedWritable
            || self.environment_path.as_path() == Path::new(CONTAINED_DAEMON_SOCKET_DIRECTORY)
    }

    pub fn new(
        host_path: impl Into<PathBuf>,
        environment_path: impl Into<PathBuf>,
        kind: EnvironmentToolAssetKind,
        access: EnvironmentToolAssetAccess,
        purpose: impl Into<String>,
    ) -> Self {
        Self {
            host_path: DaemonHostPath::new(host_path),
            environment_path: ExecutionEnvironmentPath::new(environment_path),
            kind,
            access,
            purpose: purpose.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentToolAssetKind {
    File,
    Directory,
    UnixSocket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentToolAssetAccess {
    ReadOnly,
    SharedWritable,
}

/// Stable directory used for the host daemon socket inside contained
/// environments. Provisioning supplies a dedicated directory containing only
/// that environment's socket, so daemon restart can replace the socket inode
/// without exposing the host's administrative run directory.
pub const CONTAINED_DAEMON_SOCKET_DIRECTORY: &str = "/run/flotilla-daemon";
pub const CONTAINED_DAEMON_REQUIRED_ENV: &str = "FLOTILLA_CONTAINED_HOST_DAEMON";

/// Shared name for the host-daemon socket delivered to contained tools.
pub const DAEMON_SOCKET_ENV: &str = "FLOTILLA_DAEMON_SOCKET";

/// The guest socket of a Docker vessel's agent forward to flotillad, beside its
/// loopback listener; the mounted socket stays the CLI's.
pub const CONTAINED_DAEMON_FORWARD_SOCKET: &str = "/run/drydock/flotillad.sock";
/// The loopback address a Docker vessel's agent serves flotillad on, for clients
/// that speak only TCP, such as Claude Code's HTTP hooks.
pub const CONTAINED_DAEMON_FORWARD_TCP: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 15080);

pub fn contained_daemon_socket_path(host_socket_path: &Path) -> PathBuf {
    let file_name = host_socket_path.file_name().expect("daemon socket path must name a socket file");
    Path::new(CONTAINED_DAEMON_SOCKET_DIRECTORY).join(file_name)
}

/// A tool's requested mutation to the environment it runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvironmentVariableUpdate {
    Set { name: String, value: String, purpose: String },
    PrependPath { name: String, value: String },
}

impl EnvironmentVariableUpdate {
    pub fn set(name: impl Into<String>, value: impl Into<String>, purpose: impl Into<String>) -> Self {
        Self::Set { name: name.into(), value: value.into(), purpose: purpose.into() }
    }

    pub fn prepend_path(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self::PrependPath { name: name.into(), value: value.into() }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImagePullPolicy {
    Always,
    #[default]
    IfNotPresent,
    Never,
}

impl ImagePullPolicy {
    #[cfg(any(unix, test))]
    fn docker_value(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::IfNotPresent => "missing",
            Self::Never => "never",
        }
    }
}

impl From<flotilla_resources::DockerImagePullPolicy> for ImagePullPolicy {
    fn from(value: flotilla_resources::DockerImagePullPolicy) -> Self {
        match value {
            flotilla_resources::DockerImagePullPolicy::Always => Self::Always,
            flotilla_resources::DockerImagePullPolicy::IfNotPresent => Self::IfNotPresent,
            flotilla_resources::DockerImagePullPolicy::Never => Self::Never,
        }
    }
}

/// Structured metadata for a flotilla-managed bind mount inside a provisioned environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvisionedMount {
    pub host_path: DaemonHostPath,
    pub environment_path: ExecutionEnvironmentPath,
    #[serde(default)]
    pub mode: ProvisionedMountMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProvisionedMountMode {
    #[default]
    Ro,
    Rw,
}

impl ProvisionedMount {
    pub fn new(host_path: impl Into<PathBuf>, environment_path: impl Into<PathBuf>, mode: ProvisionedMountMode) -> Self {
        Self { host_path: DaemonHostPath::new(host_path), environment_path: ExecutionEnvironmentPath::new(environment_path), mode }
    }
}

impl From<&flotilla_resources::EnvironmentMount> for ProvisionedMount {
    fn from(mount: &flotilla_resources::EnvironmentMount) -> Self {
        let mode = match mount.mode {
            flotilla_resources::EnvironmentMountMode::Ro => ProvisionedMountMode::Ro,
            flotilla_resources::EnvironmentMountMode::Rw => ProvisionedMountMode::Rw,
        };
        Self::new(&mount.source_path, &mount.target_path, mode)
    }
}

/// What is at a path, never following a final symbolic link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

/// One entry of a directory a vessel agent listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    /// Modification time in nanoseconds since the Unix epoch.
    pub modified_ns: i128,
}

/// A file's bytes as a vessel agent follows it: from an offset to its end, then each append as
/// it lands. It ends once its path names another file or nothing, or the file shrinks below what
/// was sent; a broken connection is an error instead.
#[cfg(unix)]
pub type FileFollow = futures::stream::BoxStream<'static, std::io::Result<Vec<u8>>>;

/// Host-facing capabilities of the one resident vessel agent. Vessel delivery
/// (#3956) runs every step through these general facilities; it never uses a
/// fallback runner. File operations are the agent's own, not scripts a caller
/// composes; running a command is one facility among them, for steps that are
/// genuinely commands.
#[async_trait]
pub trait VesselAgent: Send + Sync {
    /// Which connection to the agent this handle is on: another number once it was made anew, so
    /// what was asked between two readings that differ may have lost its answer. Always the same
    /// for an agent reached without one that lasts.
    fn connection(&self) -> u64 {
        0
    }
    /// Counts the connections to the agent that have ended: each may mean the agent stopped. None
    /// for an agent reached without one that lasts.
    fn ended(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        None
    }
    async fn ready(&self) -> Result<(), VesselError>;
    async fn forward_socket(&self, guest: &Path) -> Result<PathBuf, VesselError>;
    /// A standing local socket reaching the Cleat daemon `daemon` (its name, not a generation) at `guest`,
    /// for publishing through Tender (#4401). It may not answer yet; Tender probes it.
    async fn cleat_socket(&self, daemon: &str, guest: &Path) -> Result<PathBuf, VesselError> {
        let _ = daemon;
        self.forward_socket(guest).await
    }
    /// A standing local socket reaching the conversations of the vessel's Fearnought server at
    /// `guest`, for its publication through Tender. It may not answer yet.
    async fn fearnought_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.forward_socket(guest).await
    }
    /// A standing local socket reaching the control socket `guest` of the vessel's Fearnought
    /// server, for this machine's daemon alone: it is never published. It may not answer yet.
    async fn fearnought_control_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.forward_socket(guest).await
    }
    async fn push_tools(&self, tools: &[EnvironmentTool]) -> Result<(), VesselError>;
    /// Serve the socket `guest` in the vessel, and loopback `tcp` there when given,
    /// carrying each connection to the controller's Unix socket `controller`: the
    /// reverse of [`Self::forward_socket`].
    async fn forward_controller_socket(&self, guest: &Path, tcp: Option<SocketAddr>, controller: &Path) -> Result<(), VesselError> {
        let _ = (tcp, controller);
        Err(format!("this vessel agent cannot serve {} from the controller", guest.display()).into())
    }
    /// Serve the controller's Unix socket `controller` inside the vessel to clients that speak only
    /// HTTP over TCP, such as Claude Code's hooks, answering the origin they reach it at; `None`
    /// for a vessel with no network of its own to serve it on. Idempotent.
    async fn serve_controller_http(&self, controller: &Path) -> Result<Option<String>, VesselError> {
        self.forward_controller_socket(Path::new(CONTAINED_DAEMON_FORWARD_SOCKET), Some(CONTAINED_DAEMON_FORWARD_TCP), controller).await?;
        Ok(Some(format!("http://{CONTAINED_DAEMON_FORWARD_TCP}")))
    }
    /// Add `environment` to what every command in the vessel runs with, over
    /// what its provider configured there.
    async fn extend_environment(&self, environment: std::collections::BTreeMap<String, String>) -> Result<(), VesselError> {
        let _ = environment;
        Err("this vessel agent cannot configure its environment".into())
    }
    /// Run commands in the vessel, through the agent.
    fn commands(&self) -> Arc<dyn CommandRunner>;
    /// Run `program` in the vessel to its end. However it ended is its answer.
    async fn run_command(&self, program: &str, args: &[&str]) -> Result<CommandOutput, VesselError> {
        Ok(self.commands().run_output(program, args, Path::new("/"), &ChannelLabel::Default).await?)
    }
    /// The base under which this vessel's writable state lives: the contained
    /// base in a container, the host runner's base on a shared host. On a host it
    /// may be a tmpfs, so it holds only what the next launch delivers again.
    async fn writable_base(&self) -> Result<PathBuf, VesselError>;
    /// The durable base harness homes live under (#4012), never a tmpfs: see
    /// [`runner::home_base`].
    async fn home_base(&self) -> Result<PathBuf, VesselError> {
        Ok(runner::home_base(&*self.commands()).await?)
    }
    /// What is at `path`, or `None` when nothing is.
    async fn stat(&self, path: &Path) -> Result<Option<EntryKind>, VesselError>;
    /// Create the directory `path`, and any missing parents with the agent's default
    /// directory mode, leaving `path` with exactly `mode`. Existing contents are kept;
    /// anything but a directory at `path`, a symbolic link included, is refused.
    async fn create_dir(&self, path: &Path, mode: u32) -> Result<(), VesselError>;
    /// Make `path` a directory the vessel's user owns, wherever it is and whatever the vessel's
    /// image holds: missing parents are made, and an existing directory keeps its contents and
    /// mode. On a filesystem the vessel shares with its host, as here, what exists is the host's
    /// and is left as it is.
    async fn own_dir(&self, path: &Path) -> Result<(), VesselError> {
        vessel_ops::make_missing_dir(self, path).await
    }
    /// The regular file at `path`, following links, refused beyond `limit` bytes,
    /// or `None` when there is none.
    async fn read(&self, path: &Path, limit: u64) -> Result<Option<Vec<u8>>, VesselError>;
    /// Replace the file at `path` with `bytes` and `mode`, atomically.
    async fn write(&self, path: &Path, bytes: Vec<u8>, mode: u32) -> Result<(), VesselError>;
    /// Make `path` a symbolic link to `target`, atomically replacing anything there
    /// but a directory.
    async fn symlink(&self, path: &Path, target: &Path) -> Result<(), VesselError>;
    /// Move the entry at `from` to `to` in one `rename(2)`, refusing when anything is
    /// already at `to`.
    async fn rename(&self, from: &Path, to: &Path) -> Result<(), VesselError> {
        Err(format!("this vessel agent cannot rename {} to {}", from.display(), to.display()).into())
    }
    /// Whether this agent lists directories and follows files ([`Self::list_dir`],
    /// [`Self::follow_file`]). `false` is final: an agent of its kind never will. One that cannot
    /// say, as while the vessel's own agent is not live, answers why instead.
    fn follows_files(&self) -> Result<bool, String> {
        Err("this vessel agent does not say whether it follows files".into())
    }
    /// The entries of the directory at `path`, or `None` when nothing is there.
    async fn list_dir(&self, path: &Path) -> Result<Option<Vec<DirEntry>>, VesselError> {
        Err(format!("this vessel agent cannot list {}", path.display()).into())
    }
    /// What is at `path`, never following a final symbolic link, or `None` when nothing is there: one
    /// entry as [`Self::list_dir`] tells it. A directory's `modified_ns` changes with the names in it.
    async fn entry(&self, path: &Path) -> Result<Option<DirEntry>, VesselError> {
        Err(format!("this vessel agent cannot say what is at {}", path.display()).into())
    }
    /// Up to `len` bytes of the regular file at `path` from `start`, fewer only where the file ends.
    async fn read_range(&self, path: &Path, start: u64, len: usize) -> Result<Vec<u8>, VesselError> {
        let _ = (start, len);
        Err(format!("this vessel agent cannot read part of {}", path.display()).into())
    }
    /// Follow the file at `path` from `start`, as [`FileFollow`] describes.
    #[cfg(unix)]
    async fn follow_file(&self, path: &Path, start: u64) -> Result<FileFollow, VesselError> {
        let _ = start;
        Err(format!("this vessel agent cannot follow {}", path.display()).into())
    }
    /// The guest's architecture (`amd64`, `arm64`), as the vessel's agent reports the
    /// platform it was built for.
    async fn architecture(&self) -> Result<String, VesselError> {
        Err("this vessel agent does not report its platform".into())
    }
    /// Make the artifact with `sha256` an entry of the agent's verified store
    /// (drydock#86), fetched by the vessel itself from `urls` in order; a repeat is
    /// answered from the store's index. Only bytes hashing to `sha256` are kept.
    async fn fetch_artifact(&self, sha256: &str, urls: &[String], unpack: PinUnpack) -> Result<(), VesselError> {
        let _ = (urls, unpack);
        Err(format!("this vessel agent has no artifact store to fetch {sha256} into").into())
    }
    /// As [`VesselAgent::fetch_artifact`], with the bytes pushed from the
    /// controller's verified local copy at `file`.
    async fn push_artifact(&self, sha256: &str, file: &Path, unpack: PinUnpack) -> Result<(), VesselError> {
        let _ = (file, unpack);
        Err(format!("this vessel agent has no artifact store to push {sha256} into").into())
    }
    /// Point a symbolic link at `path` to the store entry for `sha256`, or to `member`
    /// inside it, atomically. The link is recorded as a use, so the entry is kept.
    async fn link_artifact(&self, path: &Path, sha256: &str, member: &Path) -> Result<(), VesselError> {
        let _ = member;
        Err(format!("this vessel agent has no artifact store to link {} to {sha256}", path.display()).into())
    }
    /// Whether the store holds the entry for `sha256`. A store shared by several
    /// vessels collects an entry once no live vessel links it, and a store can be
    /// cleared by hand, so an entry linked once may be gone (#4088).
    async fn has_artifact(&self, sha256: &str) -> Result<bool, VesselError> {
        Err(format!("this vessel agent has no artifact store to find {sha256} in").into())
    }
}

/// A live handle to a provisioned sandbox environment.
pub type EnvironmentHandle = Arc<dyn ProvisionedEnvironment>;

/// Minimal backing identity for recovery. No mutable mount or image metadata is
/// needed to reclaim a container left behind by an earlier daemon generation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct EnvironmentBacking {
    pub environment_id: EnvironmentId,
    pub backing_id: String,
}

/// Transitional discriminator for the unchanged stored EnvironmentSpec inputs.
/// This is not the provider's runtime kind: dummy accepts the legacy image input
/// too. Retire this bridge when Environment moves to generated tables (#3108).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentInput {
    HostDirect,
    Docker,
}

impl EnvironmentInput {
    pub fn of(spec: &flotilla_resources::EnvironmentSpec) -> Result<Self, String> {
        match (spec.host_direct.is_some(), spec.docker.is_some()) {
            (true, false) => Ok(Self::HostDirect),
            (false, true) => Ok(Self::Docker),
            _ => Err("environment spec must select exactly one kind".into()),
        }
    }
}

/// A provider's private preparation result. Only the creating instance may
/// consume it; callers never need to know the backing runtime's inputs.
pub struct PreparedEnvironment {
    owner: Arc<()>,
    value: Box<dyn std::any::Any + Send + Sync>,
}

impl PreparedEnvironment {
    pub fn new<T: Send + Sync + 'static>(owner: &Arc<()>, value: T) -> Self {
        Self { owner: Arc::clone(owner), value: Box::new(value) }
    }

    pub(crate) fn get<T: 'static>(&self, owner: &Arc<()>) -> Result<&T, String> {
        if !Arc::ptr_eq(&self.owner, owner) {
            return Err("preparation belongs to a different provider instance".into());
        }
        self.value.downcast_ref().ok_or_else(|| "preparation has a different provider kind".into())
    }
}

/// Provisioning classification is independent of its human-readable diagnostic.
/// This runtime-only outcome is never serialized into a resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvironmentProvisionError {
    Failed(String),
    /// A retained backing needs another setup attempt, regardless of spec kind.
    RetryAdoption(String),
    /// The provider gave no answer, or said it could not serve the request now. It may still
    /// have made the environment: asking again under the same id finds that one.
    Unanswered(String),
    /// The provider made the environment and says why it did not come up. Where it runs all the same,
    /// asking again under the same id finds it.
    NotUp(String),
    /// What it asks for is there, and others hold it now.
    Held(String),
    /// The environment was made, and was removed or stopped before it was up, by nothing its set-up
    /// did. It is never up: another may be.
    Went(String),
}
impl EnvironmentProvisionError {
    /// The same outcome, said as `say` says it.
    pub fn said(self, say: impl FnOnce(String) -> String) -> Self {
        match self {
            Self::Failed(message) => Self::Failed(say(message)),
            Self::RetryAdoption(message) => Self::RetryAdoption(say(message)),
            Self::Unanswered(message) => Self::Unanswered(say(message)),
            Self::NotUp(message) => Self::NotUp(say(message)),
            Self::Held(message) => Self::Held(say(message)),
            Self::Went(message) => Self::Went(say(message)),
        }
    }
}
impl std::fmt::Display for EnvironmentProvisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(message)
            | Self::RetryAdoption(message)
            | Self::Unanswered(message)
            | Self::NotUp(message)
            | Self::Held(message)
            | Self::Went(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for EnvironmentProvisionError {}
impl From<String> for EnvironmentProvisionError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}
impl From<VesselError> for EnvironmentProvisionError {
    fn from(error: VesselError) -> Self {
        match error {
            VesselError::Refused(message) => Self::Failed(message),
            VesselError::Unanswered(message) => Self::Unanswered(message),
        }
    }
}
impl From<&str> for EnvironmentProvisionError {
    fn from(message: &str) -> Self {
        Self::Failed(message.into())
    }
}

/// Environments that changed, by name; none where any may have. A lagged receiver missed some, as
/// though any had.
pub type EnvironmentChanges = tokio::sync::broadcast::Receiver<Option<EnvironmentId>>;

/// Resolves once `has_ended` says that the backing of `environment` has, asked now and at each of
/// `changes` that may be about it. Never, where the changes end first.
async fn until_ended<Asked: std::future::Future<Output = bool>>(
    mut changes: EnvironmentChanges,
    environment: &EnvironmentId,
    has_ended: impl Fn() -> Asked,
) {
    use tokio::sync::broadcast::error::RecvError;
    while !has_ended().await {
        loop {
            match changes.recv().await {
                Ok(Some(changed)) if changed != *environment => {}
                Ok(_) | Err(RecvError::Lagged(_)) => break,
                Err(RecvError::Closed) => return std::future::pending().await,
            }
        }
    }
}

/// Makes an environment spec real, without exposing runtime-specific inputs.
#[async_trait]
pub trait EnvironmentProvider: Send + Sync {
    /// Descriptive identity only; callers must use capability data for behaviour.
    fn kind(&self) -> ProviderKind;
    /// What the instance declares it can do; `None` until it has declared it.
    fn capabilities(&self) -> Option<ProviderCapabilities>;
    /// How this instance's vessels' egress is captured; none for an instance whose vessels run open.
    fn capture(&self) -> Option<InstanceCapture> {
        None
    }
    /// The devices this instance can give a vessel, by the names a provision asks for them; `None`
    /// where it does not say.
    fn offered_devices(&self) -> Option<Vec<String>> {
        None
    }
    /// The drydockd serving the instance, for a drydock provider.
    fn drydock(&self) -> Option<flotilla_protocol::provider::PublicationId> {
        None
    }
    /// Current local readiness. Cloud providers must verify their credential on
    /// this controlling host before returning Ready. Unknown fails closed.
    async fn detect_readiness(&self) -> ProviderReadiness {
        ProviderReadiness::default()
    }
    /// Whether this instance would make the vessel asked about now. Nothing is made or held, so the
    /// provision may still come to another answer.
    async fn room(&self, _ask: &RoomAsk) -> Room {
        Room::Unknown { reason: "this provider does not say what it has room for".into() }
    }

    /// Compatibility with unlabelled preceding-generation stored inputs only.
    /// New providers need no legacy input discriminator.
    fn legacy_input(&self) -> Option<EnvironmentInput> {
        None
    }

    /// Whether this instance's environments receive the host's tools (the
    /// flotilla CLI and cleat) and run crews in the delivered
    /// cleat pool. Per-vessel (Docker-kind) environments do unless their
    /// instance brings its own crew runtime; host adoption never does.
    fn receives_host_tools(&self) -> bool {
        self.capabilities().is_some_and(|capabilities| capabilities.receives_host_tools)
    }
    fn detection(&self) -> Option<&dyn EnvironmentDetection> {
        None
    }
    /// Each environment here whose backing has changed (stopped, gone, resumed), or whose resident
    /// agent this instance's supervision has just restored, so that its host tools and daemon forward
    /// can be delivered; `None` for an instance that tells of none.
    fn changes(&self) -> Option<EnvironmentChanges> {
        None
    }
    /// An item each time what this instance declares, or whether it is ready, may have changed,
    /// from now; `None` for an instance whose answers stand for the daemon's life.
    fn declarations(&self) -> Option<futures::stream::BoxStream<'static, ()>> {
        None
    }
    /// Each message says this provider may have room for an environment it had none for; none for
    /// a provider that reports no room.
    fn room_reports(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        None
    }
    async fn prepare(
        &self,
        spec: &flotilla_resources::EnvironmentSpec,
        _opts: &PrepareOpts,
    ) -> Result<PreparedEnvironment, EnvironmentProvisionError>;
    async fn provision(
        &self,
        id: EnvironmentId,
        prepared: &PreparedEnvironment,
        opts: ProvisionOpts,
    ) -> Result<EnvironmentHandle, EnvironmentProvisionError>;
    /// A working handle to `id`'s backing, which runs and was launched from `spec` with the facts
    /// `launched`: what a daemon that did not provision it reaches it by. It changes nothing fixed
    /// at launch, reads no image and never costs the backing its life.
    async fn adopt(
        &self,
        id: &EnvironmentId,
        _spec: &flotilla_resources::EnvironmentSpec,
        _launched: &flotilla_resources::environment_records::LaunchFacts,
    ) -> Result<EnvironmentHandle, String> {
        Err(format!("this provider does not adopt environment {id}"))
    }
    async fn inspect(&self, id: &EnvironmentId) -> Result<Option<EnvironmentHandle>, String> {
        Ok(self.list().await?.into_iter().find(|handle| handle.id() == id))
    }
    async fn list(&self) -> Result<Vec<EnvironmentHandle>, String>;
    async fn list_backings(&self) -> Result<Vec<EnvironmentBacking>, String> {
        self.list()
            .await?
            .into_iter()
            .map(|handle| {
                let backing_id = handle.backing_id().to_string();
                Ok(EnvironmentBacking { environment_id: handle.id().clone(), backing_id })
            })
            .collect()
    }
    /// Whether [`list_backings`](Self::list_backings) can hold environments this daemon never made:
    /// a drydockd answers a person's own sandboxes beside flotilla's, under labels of their choosing.
    /// Only this home's record of an environment, held or archived, then shows the backing is the
    /// daemon's to reclaim.
    fn inventory_is_shared(&self) -> bool {
        false
    }
    /// Destroy an environment using only its stable provider identity.
    ///
    /// Teardown must not depend on parsing mutable actuated-object metadata:
    /// that metadata can outlive the daemon version which wrote it.
    async fn destroy(&self, backing_id: &str) -> Result<(), String>;
}

/// A handle to a single provisioned sandbox environment instance.
#[async_trait]
pub trait ProvisionedEnvironment: Send + Sync {
    /// Setup rollback is permitted only for a backing created by this call.
    /// Adoption failures preserve the backing for a later retry.
    fn created_for_setup(&self) -> bool {
        true
    }

    /// Opaque identity interpreted only by this provider, independent of transport.
    fn backing_id(&self) -> &str;
    async fn observe(&self) -> ProviderObservation;
    /// Resolves once its provider reports its backing stopped or gone, at once where it already has:
    /// nothing in it answers from then on. It asks nothing of the vessel's agent. Never, for a
    /// provider that tells of no change.
    async fn ended(&self) {
        std::future::pending().await
    }
    /// What it uses of its resources now, as [`observe`](Self::observe) states it, asking nothing
    /// else; none where its provider states none.
    async fn resources(&self) -> Option<flotilla_protocol::EnvironmentRuntimeObservation> {
        None
    }
    fn capabilities(&self) -> ProviderCapabilities;
    /// Current local readiness. Cloud providers must verify their credential on
    /// this controlling host before returning Ready. Unknown fails closed.
    async fn detect_readiness(&self) -> ProviderReadiness {
        ProviderReadiness::default()
    }

    /// Advisory health information that does not prevent new sessions.
    fn health_message(&self) -> Option<String> {
        None
    }

    /// The facts a cloud backing records when it is provisioned. Every cloud
    /// sandbox handle must return one, and keep returning one, or its provision
    /// fails; other kinds record none. Deliberately without a default (#4163).
    fn provider_descriptor(&self) -> Option<flotilla_resources::EnvironmentProviderDescriptor>;
    fn id(&self) -> &EnvironmentId;
    fn image(&self) -> &ImageId;
    /// Immutable content digest of the image actually backing this environment.
    fn local_image_id(&self) -> Option<&str> {
        None
    }

    /// Registry manifest identity, when the image was pulled by digest.
    fn registry_digest(&self) -> Option<&str> {
        None
    }

    /// Provider-specific transport identifier (e.g. Docker container name).
    /// Used by hop chain to construct exec/enter commands.
    fn container_name(&self) -> Option<&str> {
        None
    }
    fn provisioned_mounts(&self) -> Vec<ProvisionedMount> {
        Vec::new()
    }

    /// The vessel's configured environment, used as the terminal baseline.
    /// This must not include the provisioning host's ambient environment.
    async fn env_vars(&self) -> Result<HashMap<String, String>, VesselError>;
    fn runner(&self) -> Arc<dyn CommandRunner>;
    /// The vessel's one agent. Every kind has one (#3956 Q2): the drydock agent in
    /// Docker and cloud vessels, an in-process agent over the host runner for
    /// host-direct. A handle whose agent is not live returns one that is not
    /// ready, so callers ask its readiness, never its presence.
    fn agent(&self) -> Arc<dyn VesselAgent>;
    /// [`agent`](Self::agent) once it answers, connecting to it first where nothing has yet: a
    /// restarted daemon's providers list their vessels without waiting for any agent.
    async fn reach_agent(&self) -> Result<Arc<dyn VesselAgent>, VesselError> {
        let agent = self.agent();
        agent.ready().await?;
        Ok(agent)
    }
    /// Suspend and resume with the backing's memory kept, where its provider can.
    fn power(&self) -> Option<Arc<dyn power::VesselPower>> {
        None
    }
    fn fallback_runner(&self) -> Option<Arc<dyn CommandRunner>> {
        None
    }
    /// Runs its stopped backing again with the files it held, answering once its provider runs it. Only
    /// what the backing itself starts runs in it, where its provider kept no memory.
    async fn start(&self) -> Result<(), String> {
        Err("its provider does not start a stopped vessel".into())
    }
    /// Stops its running backing, which keeps its files, answering once its provider has stopped it.
    async fn stop(&self) -> Result<(), String> {
        Err("its provider does not stop a running vessel".into())
    }
    /// The command that removes its backing with all it holds, as a person runs it where its provider
    /// does; none for a provider that has none.
    fn removal_command(&self) -> Option<String> {
        None
    }
    /// Send all the vessel's egress to a proxy, carrying its client credential, and trust the
    /// given certificates. Succeeds only once the vessel is captured: a capture that is not yet
    /// working fails, and the vessel's connections fail meanwhile rather than leave uncaptured.
    async fn capture_egress(&self, _capture: &EgressCapture) -> Result<(), VesselError> {
        Err("this vessel's provider cannot capture its egress".into())
    }

    async fn destroy(&self) -> Result<(), String>;
}

/// How an instance captures its vessels' egress.
#[derive(Clone, Debug)]
pub struct InstanceCapture {
    /// The Tender scope of the purser it goes through.
    pub purser: String,
    /// The private `host:port`s the vessels reach beside those of the credentials bound to them.
    pub private: Vec<String>,
}

/// Where a captured vessel's egress goes.
#[derive(Clone)]
pub struct EgressCapture {
    /// The proxy's Unix socket on the provider's machine.
    pub upstream: PathBuf,
    /// The certificates the vessel's tools trust, the proxy's CA among them.
    pub ca_pem: String,
    /// The proxy's client credential as `client:secret`.
    pub proxy_authorization: String,
}

impl std::fmt::Debug for EgressCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EgressCapture").field("upstream", &self.upstream).finish_non_exhaustive()
    }
}

/// Decode the preceding checkout configuration at its admission seam. Building
/// Dockerfiles is demand-driven through ImageBuild, never a provider operation.
pub fn legacy_environment_spec(spec: &flotilla_protocol::EnvironmentSpec) -> Result<flotilla_resources::EnvironmentSpec, String> {
    let flotilla_protocol::ImageSource::Registry(image) = &spec.image else {
        return Err("waiting on build: declare an ImageBuild and pin its resulting digest".into());
    };
    Ok(flotilla_resources::EnvironmentSpec {
        cloud_sandbox: None,
        provider_address: None,
        host_direct: None,
        docker: Some(flotilla_resources::DockerEnvironmentSpec {
            host_ref: String::new(),
            image: image.clone(),
            image_build_ref: None,
            declared_agent_adapters: Default::default(),
            required_agent_adapters: Default::default(),
            pull_policy: Default::default(),
            mounts: Vec::new(),
            env: Default::default(),
            devices: Vec::new(),
        }),
    })
}

/// Frozen provider instance identity carried from placement policy to its
/// environment. Metadata is extensible, so this adds no stored spec shape.
pub const ENVIRONMENT_PROVIDER_INSTANCE_LABEL: &str = "flotilla.work/environment-provider-instance";

#[cfg(test)]
mod registry_client_tests;

#[cfg(test)]
mod image_tests;

#[cfg(test)]
mod image_build_tests;

/// Compose the built-in provider for a known command endpoint. Callers with a
/// discovered registry must select its existing instance instead.
pub fn command_provider(kind: EnvironmentInput, runner: Arc<dyn CommandRunner>) -> Arc<dyn EnvironmentProvider> {
    match kind {
        EnvironmentInput::Docker => Arc::new(docker::DockerEnvironmentProvider::new(runner)),
        EnvironmentInput::HostDirect => Arc::new(host_direct::HostDirectEnvironmentProvider::new(runner, HashMap::new())),
    }
}

/// Compose the Docker image store for a known command endpoint, for callers
/// outside the composition root that read an image store without a host
/// component (candidate validation reads the operator host's).
pub fn command_image_cache(runner: Arc<dyn CommandRunner>) -> Arc<dyn LocalImageCache> {
    Arc::new(docker_image::DockerImageCache::new(runner))
}
