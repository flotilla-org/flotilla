//! Host-local Flotilla configuration: `config.toml`, `daemon.toml`,
//! `hosts.toml`, observation roots, open views and bounded log files.
//!
//! ADR 0060 (`docs/adr/0060-component-crates-and-composition-root.md`): a
//! C-free base crate. Depend only on base types (protocol, paths, resources)
//! and rigging-process, for replacing files whole; never on provider runtime,
//! discovery, VCS, core, storage or composition roots. The boundary check
//! (ci/boundaries) enforces the same upward-dependency prohibition.
pub mod drydock;
pub mod dummy_fleet;
pub mod forge_override;
pub mod log_file;
pub mod provider_config;

use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    num::NonZeroUsize,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};

use flotilla_resources::RepositoryVcsSpec;
use provider_config::{AiUtilityConfig, ChangeRequestConfig, CloudAgentConfig, IssueTrackerConfig, TerminalPoolConfig};
use rigging_process::atomic_write::{write_atomic, Durability};
use serde::{Deserialize, Serialize};

use flotilla_paths::path_context::{canonical_or_original, DaemonHostPath, ExecutionEnvironmentPath};

/// Default checkout path template for new Git worktrees.
pub fn default_checkout_path() -> String {
    "{{ repo_path }}/../{{ repo }}.{{ branch | sanitize }}".to_string()
}

/// Blocking `config.toml` read handed to a caller-supplied offloader.
pub type ConfigFileRead = Box<dyn FnOnce() -> Result<FlotillaConfig, String> + Send + 'static>;

/// Missing config is normal; unreadable or malformed config warns and uses defaults.
fn read_config_file(path: &DaemonHostPath) -> FlotillaConfig {
    match std::fs::read_to_string(path.as_path()) {
        Ok(contents) => toml::from_str(&contents).unwrap_or_else(|error| {
            tracing::warn!(%path, err = %error, "failed to parse config; using defaults");
            FlotillaConfig::default()
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => FlotillaConfig::default(),
        Err(error) => {
            tracing::warn!(%path, err = %error, "failed to read config; using defaults");
            FlotillaConfig::default()
        }
    }
}

/// Global flotilla config from ~/.config/flotilla/config.toml
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct FlotillaConfig {
    /// The fleet commands act on when this machine can use several and none is named to them, as
    /// `flotilla fleet use` sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet: Option<String>,
    #[serde(default)]
    pub vcs: VcsConfig,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub change_request: ChangeRequestConfig,
    #[serde(default)]
    pub issue_tracker: IssueTrackerConfig,
    #[serde(default)]
    pub cloud_agent: CloudAgentConfig,
    #[serde(default)]
    pub ai_utility: AiUtilityConfig,
    #[serde(default)]
    pub terminal_pool: TerminalPoolConfig,
    #[serde(default)]
    pub convoy: ConvoyConfig,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ConvoyConfig {
    /// Whether a convoy start without an explicit `--attach` or `--no-attach`
    /// attaches; unset attaches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_attach: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct VcsConfig {
    #[serde(default)]
    pub git: GitConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GitConfig {
    #[serde(default = "default_checkout_path")]
    pub checkout_path: String,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self { checkout_path: default_checkout_path() }
    }
}

/// Raw key binding overrides from config.toml.
///
/// Keys are key combo strings (parsed by `crokey` in the TUI crate).
/// Values are action names (parsed by `Action::from_config_str`).
/// Empty maps mean "use defaults".
///
/// Text input modes (branch_input, issue_search) are excluded because they
/// capture all keys via `captures_raw_keys()`. Command palette and file picker
/// use `no_shared_fallback` to prevent shared bindings from intercepting typing,
/// so their navigation keys are configurable here.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct KeysConfig {
    #[serde(default)]
    pub shared: HashMap<String, String>,
    #[serde(default)]
    pub normal: HashMap<String, String>,
    #[serde(default)]
    pub tab_page: HashMap<String, String>,
    #[serde(default)]
    pub tab_shell: HashMap<String, String>,
    #[serde(default)]
    pub help: HashMap<String, String>,
    #[serde(default)]
    pub config: HashMap<String, String>,
    #[serde(default)]
    pub convoys: HashMap<String, String>,
    #[serde(default)]
    pub project: HashMap<String, String>,
    #[serde(default)]
    pub action_menu: HashMap<String, String>,
    #[serde(default)]
    pub delete_confirm: HashMap<String, String>,
    #[serde(default)]
    pub close_confirm: HashMap<String, String>,
    #[serde(default)]
    pub dispatch_confirm: HashMap<String, String>,
    #[serde(default)]
    pub command_palette: HashMap<String, String>,
    #[serde(default)]
    pub notifications: HashMap<String, String>,
    #[serde(default)]
    pub file_picker: HashMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct UiConfig {
    #[serde(default)]
    pub preview: PreviewConfig,
    #[serde(default)]
    pub theme: Option<String>,
    #[serde(default)]
    pub keys: KeysConfig,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct PreviewConfig {
    #[serde(default)]
    pub layout: RepoViewLayoutConfig,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RepoViewLayoutConfig {
    #[default]
    Auto,
    Zoom,
    Right,
    Below,
}

/// Global SSH settings for remote host connections.
#[derive(Debug, Clone, Deserialize)]
pub struct SshConfig {
    #[serde(default = "default_true")]
    pub multiplex: bool,
}

impl Default for SshConfig {
    fn default() -> Self {
        Self { multiplex: true }
    }
}

fn default_true() -> bool {
    true
}

/// Remote host configuration for multi-host mode.
/// Loaded from `~/.config/flotilla/hosts.toml`.
#[derive(Debug, Default)]
pub struct HostsConfig {
    pub ssh: SshConfig,
    pub hosts: HashMap<String, RemoteHostConfig>,
}

/// Configuration for a single remote host.
#[derive(Debug, Deserialize)]
pub struct RemoteHostConfig {
    pub hostname: String,
    pub expected_host_name: String,
    pub user: Option<String>,
    pub ssh_multiplex: Option<bool>,
    /// This host has no flotillad. The owning daemon may use SSH to actuate
    /// host-direct placements there, but it has no front door.
    pub ssh_host: bool,
    /// What the host supplies to commands flotilla runs there (#3722).
    pub supplies: Vec<HostSupply>,
    /// How many vessels an SSH host can hold at once (#3793). A capped
    /// host takes unpinned convoys within its cap; without a cap it takes
    /// only convoys that pin its placement.
    pub max_vessels: Option<u32>,
    /// `[hosts.<label>.units]`: how many units of a scarce capability the host's vessels may hold
    /// at once, by the capability's name.
    pub units: BTreeMap<String, u32>,
    /// The SSH host is a dedicated, single-tenant machine: nothing else
    /// lives there and its user exists only for crews, so the whole VM is the
    /// sandbox boundary (#4002). Its host-direct kind then ranks as contained
    /// in least-privilege placement. Absent means `false`.
    pub single_tenant: bool,
    /// How the owning daemon reaches the vessel agents it runs on an SSH
    /// host (#3792). Absent, the host takes no vessels.
    pub vessel_agent: Option<VesselAgentReachConfig>,
}

/// The explicit SSH recipe for an SSH host's vessel agents (#3792).
/// Drydock's SSH transport reads no ambient SSH configuration, so the host
/// key is pinned here and the key file named, never taken from `~/.ssh`.
///
/// ```toml
/// [hosts.b1.vessel_agent]
/// identity_file = "~/.ssh/flotilla-b1"
/// host_key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA..."
/// # Optional: the address when `hostname` is an SSH config alias, and the port.
/// address = "b1.example"
/// port = 22
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VesselAgentReachConfig {
    /// Private key file on the owning daemon's host. A leading `~` is that
    /// host's home.
    pub identity_file: PathBuf,
    /// The host's raw OpenSSH public key (`ssh-ed25519 AAAA...`), not a
    /// fingerprint or a known-hosts line.
    pub host_key: String,
    /// The address to connect to; defaults to the host's `hostname`.
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
}

const fn default_ssh_port() -> u16 {
    22
}

/// One tool a host supplies: directories for `PATH` and environment
/// variables, never a script. A leading `~` means the remote user's home.
///
/// ```toml
/// supplies = [
///   { name = "rust", path = ["~/.cargo/bin"], env = { RUSTUP_HOME = "~/.rustup", CARGO_HOME = "~/.cargo" } },
/// ]
/// ```
///
/// The format is shared with drydock's vessel agent (flotilla-org/drydock#55).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostSupply {
    pub name: String,
    #[serde(default)]
    pub path: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// The same login-address rule is used for daemon peers and direct SSH
/// environments. A configured user is the account that executes commands.
pub fn ssh_destination(hostname: &str, user: Option<&str>) -> String {
    match user {
        Some(user) if !user.is_empty() => format!("{user}@{hostname}"),
        _ => hostname.to_string(),
    }
}

#[derive(Debug, Deserialize)]
struct RawHostsConfig {
    #[serde(default)]
    ssh: SshConfig,
    #[serde(default)]
    hosts: HashMap<String, RawRemoteHostConfig>,
}

#[derive(Debug, Deserialize)]
struct RawRemoteHostConfig {
    hostname: String,
    expected_host_name: Option<String>,
    user: Option<String>,
    ssh_multiplex: Option<bool>,
    #[serde(default)]
    ssh_host: bool,
    #[serde(default)]
    supplies: Vec<HostSupply>,
    #[serde(default)]
    max_vessels: Option<u32>,
    #[serde(default)]
    units: BTreeMap<String, u32>,
    #[serde(default)]
    single_tenant: bool,
    #[serde(default)]
    vessel_agent: Option<VesselAgentReachConfig>,
}

impl<'de> Deserialize<'de> for HostsConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = RawHostsConfig::deserialize(deserializer)?;
        let ssh = raw.ssh;
        let hosts = raw
            .hosts
            .into_iter()
            .map(|(label, host)| {
                let expected_host_name = host.expected_host_name.unwrap_or_else(|| label.clone());
                (
                    label,
                    RemoteHostConfig {
                        hostname: host.hostname,
                        expected_host_name,
                        user: host.user,
                        ssh_multiplex: host.ssh_multiplex,
                        ssh_host: host.ssh_host,
                        supplies: host.supplies,
                        max_vessels: host.max_vessels,
                        units: host.units,
                        single_tenant: host.single_tenant,
                        vessel_agent: host.vessel_agent,
                    },
                )
            })
            .collect();
        Ok(Self { ssh, hosts })
    }
}

impl HostsConfig {
    /// Resolve SSH multiplex setting for a host label.
    /// Per-host `ssh_multiplex` overrides global `ssh.multiplex`.
    pub fn resolved_ssh_multiplex(&self, host_label: &str) -> bool {
        self.hosts.get(host_label).and_then(|h| h.ssh_multiplex).unwrap_or(self.ssh.multiplex)
    }
}

/// Daemon-level configuration.
/// `daemon.toml` is the source of truth for execution environments.
/// Peer-daemon mesh config stays in `hosts.toml`.
/// Loaded from `~/.config/flotilla/daemon.toml`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DaemonConfig {
    /// The fleet this host belongs to (#4980). A start refuses a file without it: the host follows
    /// only its own fleet's front doors, and publishes its own under the fleet's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet: Option<String>,
    /// OTLP tracing export; absent means no network export.
    #[serde(default)]
    pub tracing: Option<DaemonTracingConfig>,
    #[serde(default)]
    pub machine_id: Option<String>,
    pub host_name: Option<String>,
    #[serde(default)]
    pub admission: AdmissionConfig,
    #[serde(default)]
    pub credentials: CredentialHealthConfig,
    /// Host-local provider substitutions keyed by the original forge service URL.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub forge_overrides: BTreeMap<String, forge_override::ForgeOverride>,
    #[serde(default)]
    pub logging: DaemonLoggingConfig,
    #[serde(default)]
    pub environments: BTreeMap<String, StaticEnvironmentConfig>,
    #[serde(default)]
    pub manifests: Option<ResourceManifestsConfig>,
    #[serde(default)]
    pub relay: Option<RelayConfig>,
    /// `[notify]`: where a person hears of each Message addressed to them (#4961).
    #[serde(default)]
    pub notify: NotifyConfig,
    #[serde(default)]
    pub blob_stores: Vec<BlobStoreConfig>,
    /// `[session_logs]`: when crews' session logs are shipped to the blob stores.
    #[serde(default)]
    pub session_logs: SessionLogsConfig,
    /// Retention in days by artifact kind. Unknown kinds use 30 days.
    #[serde(default = "default_artifact_retention_days")]
    pub artifact_retention_days: BTreeMap<String, u64>,
    /// Retention for checkout work saved at removal (`refs/flotilla/abandoned/*`), and for the
    /// archive folders older builds wrote, in days.
    #[serde(default = "default_checkout_archive_retention_days")]
    pub checkout_archive_retention_days: u64,
    /// Daemon-wide checkout removal concurrency, across execution environments.
    #[serde(default = "default_checkout_removal_concurrency", deserialize_with = "deserialize_checkout_removal_concurrency")]
    pub checkout_removal_concurrency: NonZeroUsize,
    /// Opt-in dummy providers for load testing (#3206); absent in real fleets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dummy_fleet: Option<dummy_fleet::DummyFleetConfig>,
    /// The optional loopback HTTP listener (ADR 0065); absent means none.
    #[serde(default)]
    pub http: HttpListenerConfig,
    /// `[web]`: where the root document sends browsers.
    #[serde(default)]
    pub web: WebConfig,
    /// How many Docker per-vessel vessels this daemon's host holds at once,
    /// the field an SSH host declares in `hosts.toml` (#4002). Absent
    /// means unbounded, as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_vessels: Option<u32>,
    /// `[units]`: how many units of a scarce capability this daemon's host's vessels may hold at
    /// once, by the capability's name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub units: BTreeMap<String, u32>,
    /// Whether this daemon's host takes crews of its own. When `false` it seeds neither its
    /// `host-direct-<host>` nor its `docker-on-<host>` kind; the drydock kinds it drives still place.
    #[serde(default = "default_true")]
    pub takes_crews: bool,
    /// `[docker_vessels]`, parsed and validated by the Docker environment adapter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker_vessels: Option<toml::Table>,
    /// `[drydock]`: the drydockds this daemon drives; absent, it drives none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drydock: Option<drydock::DrydockConfig>,
}

/// `[tracing]` enables OTLP/HTTP protobuf span export.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonTracingConfig {
    /// Complete OTLP traces URL, for example `http://collector:4318/v1/traces`.
    pub endpoint: String,
    #[serde(default = "default_trace_service")]
    pub service_name: String,
    /// Root trace sampling probability, from zero to one inclusive.
    #[serde(default = "default_trace_sampling")]
    pub sampling: f64,
}
fn default_trace_service() -> String {
    "flotilla-daemon".into()
}
fn default_trace_sampling() -> f64 {
    1.0
}

/// `[http]` in `daemon.toml`. `flotillad --http-listen` overrides `listen`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HttpListenerConfig {
    /// Export load metrics at GET /metrics on the loopback listener.
    #[serde(default)]
    pub metrics: bool,
    /// `host:port`; the host must be loopback or resolve only to loopback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen: Option<String>,
}

/// `[web]` in `daemon.toml` (#4208). The section is new; daemon configs that predate it load
/// with the default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WebConfig {
    /// Where a browser request for `GET /` is sent, and what a push's link is under. Absent means
    /// `https://flotilla.work/<fleet>` once the fleet is named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_prefix: Option<String>,
}

impl DaemonConfig {
    /// The fleet `daemon.toml` names, or why a start refuses it: the key is missing, or the name is
    /// not one a front door's publication name can carry (letters, digits, `.`, `_` and `-`).
    pub fn fleet(&self) -> Result<&str, String> {
        let fleet = self
            .fleet
            .as_deref()
            .ok_or_else(|| "daemon.toml has no `fleet` key: name the fleet this host belongs to (`fleet = \"<its fleet>\"`)".to_owned())?;
        if fleet.is_empty() || !fleet.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
            return Err(format!("daemon.toml's `fleet` is {fleet:?}: a fleet's name is letters, digits, `.`, `_` and `-`"));
        }
        Ok(fleet)
    }
}

pub const DEFAULT_CHECKOUT_REMOVAL_CONCURRENCY: NonZeroUsize = NonZeroUsize::new(2).expect("default removal limit is positive");

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            fleet: None,
            tracing: None,
            machine_id: None,
            host_name: None,
            admission: AdmissionConfig::default(),
            credentials: CredentialHealthConfig::default(),
            forge_overrides: BTreeMap::new(),
            logging: DaemonLoggingConfig::default(),
            environments: BTreeMap::new(),
            manifests: None,
            relay: None,
            notify: NotifyConfig::default(),
            blob_stores: Vec::new(),
            session_logs: SessionLogsConfig::default(),
            artifact_retention_days: default_artifact_retention_days(),
            checkout_archive_retention_days: default_checkout_archive_retention_days(),
            checkout_removal_concurrency: default_checkout_removal_concurrency(),
            dummy_fleet: None,
            http: HttpListenerConfig::default(),
            web: WebConfig::default(),
            max_vessels: None,
            units: BTreeMap::new(),
            takes_crews: true,
            docker_vessels: None,
            drydock: None,
        }
    }
}

fn default_checkout_archive_retention_days() -> u64 {
    14
}

fn default_checkout_removal_concurrency() -> NonZeroUsize {
    DEFAULT_CHECKOUT_REMOVAL_CONCURRENCY
}

fn deserialize_checkout_removal_concurrency<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<NonZeroUsize, D::Error> {
    let limit = NonZeroUsize::deserialize(deserializer)?;
    if limit.get() > tokio::sync::Semaphore::MAX_PERMITS {
        return Err(serde::de::Error::custom("checkout_removal_concurrency exceeds semaphore capacity"));
    }
    Ok(limit)
}

fn default_artifact_retention_days() -> BTreeMap<String, u64> {
    [
        ("brief", 3650),
        ("decision-ledger", 3650),
        ("review-round", 3650),
        ("review-bundle", 3650),
        ("explainer", 3650),
        ("recording", 14),
        ("test-report", 14),
        ("raw-test-output", 7),
    ]
    .into_iter()
    .map(|(kind, days)| (kind.to_string(), days))
    .collect()
}

/// Host-local event relay settings. The token is read from a daemon-owned file;
/// this path is never included in a vessel's staged credential set.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub struct RelayConfig {
    pub endpoint: String,
    pub install_id: String,
    pub consumer_token_file: PathBuf,
}

impl RelayConfig {
    /// The install's consumer token, read from its file on every call so a rotation takes effect
    /// at once. An unreadable or empty file is refused, naming the file and never its contents.
    pub async fn consumer_token(&self) -> Result<String, String> {
        let path = self.consumer_token_file.display();
        let token = tokio::fs::read_to_string(&self.consumer_token_file)
            .await
            .map_err(|error| format!("read relay consumer token file `{path}`: {error}"))?;
        let token = token.trim();
        if token.is_empty() {
            return Err(format!("relay consumer token file `{path}` is empty"));
        }
        Ok(token.to_string())
    }
}

/// `[notify]` in `daemon.toml` (#4961): the push services this host publishes on when a Message
/// addressed to a person is admitted. Absent means no pushes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NotifyConfig {
    /// `[[notify.ntfy]]`: one ntfy topic per person.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ntfy: Vec<NtfyConfig>,
}

/// One person's ntfy topic. The token file holds one publishing token and is read on each
/// publish, so rotating it needs no restart; it is daemon-owned and never staged to crews.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NtfyConfig {
    /// `person:<name>`: the person whose Messages publish here.
    pub person: String,
    /// The ntfy server, such as `https://ntfy.lab.flotilla.work`.
    pub url: String,
    pub topic: String,
    /// `~/.config/flotilla/...` is under this daemon's config directory, `~/...` under the home
    /// directory, and a relative path under the config directory.
    pub token_file: PathBuf,
}

impl NtfyConfig {
    /// The person's name, from `person:<name>`.
    pub fn person_name(&self) -> Result<&str, String> {
        self.person
            .strip_prefix("person:")
            .filter(|name| !name.is_empty() && !name.contains('/'))
            .ok_or_else(|| format!("[[notify.ntfy]] person `{}` must be `person:<name>`", self.person))
    }
}

/// One `[[blob_stores]]` entry. Fleet blob storage is configured only on the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlobStoreConfig {
    /// An S3 bucket: an entry with no `kind`.
    S3(S3StoreConfig),
    /// `kind = "flotilla-work"`: this install's own bucket on flotilla.work.
    FlotillaWork(FlotillaWorkStoreConfig),
}

/// The endpoint, install and consumer token file are `[relay]`'s, and have no field here.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FlotillaWorkStoreConfig {
    /// The install's path on flotilla.work's hostname for links, once it has a Cloudflare Access
    /// application. Without it artifacts have no view link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_base_url: Option<String>,
}

impl BlobStoreConfig {
    /// Where people open the store's artifacts: a link is this and the artifact's digest.
    pub fn view_base_url(&self) -> Option<&str> {
        match self {
            Self::S3(store) => store.view_base_url.as_deref(),
            Self::FlotillaWork(store) => store.view_base_url.as_deref(),
        }
    }
}

impl<'de> Deserialize<'de> for BlobStoreConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let mut entry = toml::Table::deserialize(deserializer)?;
        match entry.remove("kind") {
            None => entry.try_into().map(Self::S3).map_err(Error::custom),
            Some(toml::Value::String(kind)) if kind == "flotilla-work" => entry.try_into().map(Self::FlotillaWork).map_err(|error| {
                Error::custom(format!("flotilla-work blob store, whose endpoint, install and token file are [relay]'s: {error}"))
            }),
            Some(kind) => {
                Err(Error::custom(format!("unknown blob store kind {kind}: expected \"flotilla-work\", or none for an S3 store")))
            }
        }
    }
}

impl Serialize for BlobStoreConfig {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::S3(store) => store.serialize(serializer),
            Self::FlotillaWork(store) => {
                let mut entry = toml::Table::try_from(store).map_err(serde::ser::Error::custom)?;
                entry.insert("kind".into(), "flotilla-work".into());
                entry.serialize(serializer)
            }
        }
    }
}

/// An S3 bucket holding fleet blobs. The referenced file contains S3 credentials and is never
/// copied into a crew environment.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct S3StoreConfig {
    pub endpoint: String,
    pub bucket: String,
    #[serde(default = "default_blob_store_region")]
    pub region: String,
    #[serde(default)]
    pub prefix: String,
    pub credential_file: PathBuf,
    #[serde(default)]
    pub allow_insecure_http: bool,
    /// Public viewer root, including the bucket and object prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_base_url: Option<String>,
}

/// The external form of an artifact. Keep URL construction here so callers do
/// not depend on the current S3 object layout.
pub fn artifact_view_url(artifact: &flotilla_resources::ArtifactSpec, stores: &[BlobStoreConfig]) -> Option<String> {
    artifact_view_url_for_digest(&artifact.digest, stores)
}

/// Used when a caller has a digest reference before its artifact envelope arrives.
pub fn artifact_view_url_for_digest(digest: &str, stores: &[BlobStoreConfig]) -> Option<String> {
    stores.iter().find_map(|store| {
        let base = store.view_base_url()?;
        let url = url::Url::parse(base).ok()?;
        if !matches!(url.scheme(), "http" | "https") || url.query().is_some() || url.fragment().is_some() {
            return None;
        }
        Some(format!("{}/{}", base.trim_end_matches('/'), digest))
    })
}

#[cfg(test)]
mod artifact_view_url_tests {
    use super::*;

    #[test]
    fn configured_view_url_and_absent_url() {
        let artifact = flotilla_resources::ArtifactSpec::builder()
            .convoy("convoy".into())
            .producer("coder".into())
            .kind("explainer".into())
            .subject("head".into())
            .digest("abc123".into())
            .size(1)
            .media_type("text/markdown".into())
            .expires_at(chrono::DateTime::<chrono::Utc>::UNIX_EPOCH)
            .build();
        let mut store = S3StoreConfig {
            endpoint: "https://storage.example.test".into(),
            bucket: "artifacts".into(),
            region: "us-east-1".into(),
            prefix: "fleet".into(),
            credential_file: "credentials.json".into(),
            allow_insecure_http: false,
            view_base_url: None,
        };
        assert_eq!(
            artifact_view_url(&artifact, &[BlobStoreConfig::S3(store.clone()), BlobStoreConfig::FlotillaWork(Default::default())]),
            None
        );
        store.view_base_url = Some("https://artifacts.example.test/artifacts/fleet/".into());
        assert_eq!(
            artifact_view_url(&artifact, &[BlobStoreConfig::FlotillaWork(Default::default()), BlobStoreConfig::S3(store)]),
            Some("https://artifacts.example.test/artifacts/fleet/abc123".into())
        );
    }

    // An entry without a kind is the S3 store it always was. One on flotilla.work is its kind
    // and where its links open, so the relay's settings have one place to be written.
    #[test]
    fn a_blob_store_is_an_s3_bucket_or_this_installs() {
        let parse = |text: &str| toml::from_str::<DaemonConfig>(text).map(|config| config.blob_stores).map_err(|error| error.to_string());
        let s3 = "endpoint = \"https://storage.example.test\"\nbucket = \"artifacts\"\ncredential_file = \"c.json\"";
        let plain = parse(&format!("[[blob_stores]]\n{s3}")).expect("an S3 store");
        assert!(matches!(plain.as_slice(), [BlobStoreConfig::S3(store)] if store.bucket == "artifacts" && store.region == "us-east-1"));
        assert_eq!(
            parse("[[blob_stores]]\nkind = \"flotilla-work\"").expect("a relay store"),
            [BlobStoreConfig::FlotillaWork(Default::default())]
        );
        let linked =
            parse("[[blob_stores]]\nkind = \"flotilla-work\"\nview_base_url = \"https://files.example.test/one\"").expect("with links");
        assert_eq!(artifact_view_url_for_digest("abc123", &linked), Some("https://files.example.test/one/abc123".into()));
        let refused =
            parse("[[blob_stores]]\nkind = \"flotilla-work\"\nendpoint = \"https://relay.example.test\"").expect_err("a second endpoint");
        assert!(refused.contains("`endpoint`") && refused.contains("[relay]"), "{refused}");
        assert!(parse("[[blob_stores]]\nkind = \"gcs\"").expect_err("an unknown kind").contains("gcs"));
        assert!(parse("[[blob_stores]]\nbucket = \"b\"").expect_err("a missing endpoint").contains("endpoint"));
        for store in plain.into_iter().chain(linked).chain([BlobStoreConfig::FlotillaWork(Default::default())]) {
            let written = toml::to_string(&store).expect("writes");
            assert_eq!(toml::from_str::<BlobStoreConfig>(&written).expect("reads back"), store);
        }
    }
}

/// `[session_logs]`: a crew's session log is shipped to every `[[blob_stores]]` store in
/// chunks, written once `chunk_bytes` are waiting, once `flush_interval_secs` have passed with
/// any waiting, or at the end of a turn, whichever comes first.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionLogsConfig {
    #[serde(default = "default_session_log_chunk_bytes")]
    pub chunk_bytes: usize,
    #[serde(default = "default_session_log_flush_interval_secs")]
    pub flush_interval_secs: u64,
}

impl Default for SessionLogsConfig {
    fn default() -> Self {
        Self { chunk_bytes: default_session_log_chunk_bytes(), flush_interval_secs: default_session_log_flush_interval_secs() }
    }
}

fn default_session_log_chunk_bytes() -> usize {
    256 * 1024
}

fn default_session_log_flush_interval_secs() -> u64 {
    30
}

fn default_blob_store_region() -> String {
    "us-east-1".into()
}

/// Host-local directory whose resource documents are continuously applied as
/// additive desired state.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ResourceManifestsConfig {
    /// Bound source; absent only for pre-bound-store config (shim `manifests-binding-optional`,
    /// which retires when every host's daemon.toml binds its manifests).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<flotilla_resources::CharterSource>,
    pub dir: PathBuf,
    /// Stable identity of the manifest tree (normally its forge repository URL).
    pub source: String,
    /// Stable Host resource name of the sole daemon allowed to reconcile it.
    pub reconciler_root: String,
    /// What Git signs in to `binding`'s repository with (#5540). Absent, whatever this host's Git
    /// has; it is said here because the charter is what declares credentials and grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_credential: Option<ManifestGitCredential>,
}

/// `[manifests] git_credential`.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ManifestGitCredential {
    /// A GitHub App token minted by flotilla.work for this host's `[relay]` install, which reads
    /// the bound repository alone. This host's own Git credentials are never tried.
    FlotillaWork,
}

/// The `owner/name` of the GitHub repository at `url`, if it is an HTTPS github.com URL that
/// carries no credential of its own: what an App token can be fetched with.
pub fn github_https_repository(url: &str) -> Option<String> {
    let path = url.strip_prefix("https://")?.split_once('/').filter(|(host, _)| host.eq_ignore_ascii_case("github.com"))?.1;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let named = |part: &str| {
        !part.is_empty() && !part.starts_with('.') && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    path.split_once('/').filter(|(owner, name)| named(owner) && named(name)).map(|_| path.to_owned())
}

impl DaemonConfig {
    /// The GitHub repository (`owner/name`) the fleet's charter is fetched from with a token minted
    /// by flotilla.work; `None` where `[manifests]` does not ask for one. A setting that could not
    /// be followed is refused rather than fetched with another credential.
    pub fn charter_token_repository(&self) -> Result<Option<String>, String> {
        let Some(manifests) = self.manifests.as_ref().filter(|manifests| manifests.git_credential.is_some()) else {
            return Ok(None);
        };
        let setting = "[manifests] git_credential = \"flotilla-work\"";
        if self.relay.is_none() {
            return Err(format!("{setting} needs [relay], which this host does not have"));
        }
        let Some(flotilla_resources::CharterSource::Repository { repo, .. }) = &manifests.binding else {
            return Err(format!("{setting} needs a [manifests.binding] of kind \"repository\""));
        };
        // The URL is not repeated: one that is refused may hold a credential.
        github_https_repository(repo).map(Some).ok_or_else(|| {
            format!("{setting} needs [manifests.binding] repo to be https://github.com/<owner>/<name>, with no user or password in it")
        })
    }
}

/// Host-local structured daemon logging settings.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct DaemonLoggingConfig {
    /// `RUST_LOG`-style directives, for example
    /// `info,flotilla_daemon::peer=debug`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    #[serde(default = "default_log_max_bytes")]
    pub max_bytes: u64,
    #[serde(default = "default_log_generations")]
    pub generations: usize,
}

impl Default for DaemonLoggingConfig {
    fn default() -> Self {
        Self { filter: None, max_bytes: default_log_max_bytes(), generations: default_log_generations() }
    }
}

const fn default_log_max_bytes() -> u64 {
    crate::log_file::DEFAULT_MAX_LOG_BYTES
}

const fn default_log_generations() -> usize {
    crate::log_file::DEFAULT_MAX_LOG_ARCHIVES
}

/// Deterministic admission limits enforced by this host.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct AdmissionConfig {
    /// Refuse new convoy placement when the volume containing Flotilla's
    /// state directory has less than this many GiB available.
    #[serde(default = "default_free_space_floor_gib")]
    pub free_space_floor_gib: u64,
    /// A Prometheus-compatible instant query endpoint (`…/api/v1/query`) the account draw asks for
    /// every host's usage readings and reported limits (#5046). Absent, the draw reads this host's
    /// own crews' readings alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_query_url: Option<String>,
    /// The file holding the bearer token `usage_query_url` is asked with, for a server that needs
    /// one; absent, the query carries no credential. It is read for each query, so replacing the
    /// token needs no restart, and its path resolves as `[[notify.ntfy]] token_file` does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_query_token_file: Option<PathBuf>,
}

impl Default for AdmissionConfig {
    fn default() -> Self {
        Self { free_space_floor_gib: default_free_space_floor_gib(), usage_query_url: None, usage_query_token_file: None }
    }
}

/// Host-local credential settings: health warning windows and explicit daemon identities.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct CredentialHealthConfig {
    /// Explicit host-daemon identities, keyed by Forge ID. Grant-delivered
    /// credentials are never selected implicitly for repository observation.
    #[serde(default)]
    pub forgejo: BTreeMap<String, String>,
    /// Days before expiry at which held credential material surfaces as
    /// near-expiry in `flotilla host list` and TUI attention.
    #[serde(default = "default_credential_warning_window_days")]
    pub warning_window_days: u32,
}

impl Default for CredentialHealthConfig {
    fn default() -> Self {
        Self { forgejo: BTreeMap::new(), warning_window_days: default_credential_warning_window_days() }
    }
}

const fn default_credential_warning_window_days() -> u32 {
    7
}

const fn default_free_space_floor_gib() -> u64 {
    20
}

/// Static SSH-backed direct execution environment configured in `daemon.toml`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct StaticEnvironmentConfig {
    pub hostname: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub flotilla_command: Option<String>,
    /// What the host supplies to commands run there, as for `hosts.toml` (#3722).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supplies: Vec<HostSupply>,
}

/// Host-local observation seed. Intentionally incapable of carrying per-path
/// configuration: unknown fields fail the entire file.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ObservationRootsFile {
    #[serde(default)]
    paths: Vec<PathBuf>,
}

/// The clone of its bootstrap repository a Project registered on this host follows (#4798): its
/// refresh reads this checkout and no other clone of the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowedBootstrap {
    pub namespace: String,
    pub name: String,
    /// The bootstrap Repository's key.
    pub repository: String,
    /// The followed clone's root, as this host's physical path.
    pub checkout: PathBuf,
}

/// Host-local record of the clone each Project follows, written only by the daemon.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectBootstrapsFile {
    #[serde(default)]
    projects: Vec<FollowedBootstrap>,
}

/// One persisted open View (ADR 0013). The address stays a raw string here:
/// an entry with an unknown or malformed address must degrade to that one
/// view rendering an error state, never invalidate the whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenViewEntry {
    pub address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Root-first addresses left by in-place navigation. Added after the
    /// original two-field record; default keeps previous files decodable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct OpenViewsFile {
    #[serde(default)]
    views: Vec<OpenViewEntry>,
}

/// Owns daemon-side paths and caches the global `FlotillaConfig`.
///
/// NOTE: This struct is accumulating path responsibilities beyond pure config.
/// A future refactor should split config, state, and data storage properly.
pub struct ConfigStore {
    base: DaemonHostPath,
    state_dir: DaemonHostPath,
    global_config: OnceLock<Mutex<FlotillaConfig>>,
    observation_roots: Mutex<()>,
    project_bootstraps: Mutex<()>,
    checkout_configs: Mutex<HashMap<PathBuf, RepositoryVcsSpec>>,
    /// `daemon.toml` as last read, with what it parsed to.
    daemon_config: Arc<Mutex<Option<(String, DaemonConfig)>>>,
}

impl ConfigStore {
    /// Create a ConfigStore with explicit config and state directories.
    /// Production callers should pass paths from `PathPolicy`.
    pub fn new(base: DaemonHostPath, state_dir: DaemonHostPath) -> Self {
        Self {
            base,
            state_dir,
            global_config: OnceLock::new(),
            observation_roots: Mutex::new(()),
            project_bootstraps: Mutex::new(()),
            checkout_configs: Mutex::new(HashMap::new()),
            daemon_config: Arc::default(),
        }
    }

    /// Test constructor — uses provided base path for both config and state.
    pub fn with_base(base: impl Into<PathBuf>) -> Self {
        let p = base.into();
        Self::new(DaemonHostPath::new(p.clone()), DaemonHostPath::new(p))
    }

    /// The runtime state directory (workspace state, cleat sockets, etc.).
    pub fn state_dir(&self) -> &DaemonHostPath {
        &self.state_dir
    }

    /// The base config directory path.
    pub fn base_path(&self) -> &DaemonHostPath {
        &self.base
    }

    fn observation_roots_file(&self) -> DaemonHostPath {
        self.base.join("observation-roots.toml")
    }

    pub fn load_observation_roots(&self) -> Result<Vec<ExecutionEnvironmentPath>, String> {
        let file = self.observation_roots_file();
        let content = match std::fs::read_to_string(file.as_path()) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("failed to read {file}: {error}")),
        };
        let roots: ObservationRootsFile = toml::from_str(&content).map_err(|error| format!("failed to parse {file}: {error}"))?;
        let mut paths = roots.paths;
        paths.sort();
        paths.dedup();
        Ok(paths.into_iter().map(ExecutionEnvironmentPath::new).collect())
    }

    pub fn add_observation_root(&self, path: &ExecutionEnvironmentPath) -> Result<(), String> {
        let _guard = self.observation_roots.lock().expect("observation roots mutex poisoned");
        let mut paths = self.load_observation_roots()?.into_iter().map(ExecutionEnvironmentPath::into_path_buf).collect::<Vec<_>>();
        let physical = canonical_or_original(path.as_path());
        // Keep the first configured spelling while avoiding equivalent roots.
        if paths.iter().any(|root| canonical_or_original(root) == physical) {
            return Ok(());
        }
        paths.push(path.as_path().to_path_buf());
        self.save_observation_roots(paths)
    }

    pub fn remove_observation_root(&self, path: &ExecutionEnvironmentPath) -> Result<(), String> {
        let _guard = self.observation_roots.lock().expect("observation roots mutex poisoned");
        let physical = canonical_or_original(path.as_path());
        let paths = self
            .load_observation_roots()?
            .into_iter()
            .map(ExecutionEnvironmentPath::into_path_buf)
            .filter(|candidate| canonical_or_original(candidate) != physical)
            .collect();
        self.save_observation_roots(paths)
    }

    fn save_observation_roots(&self, mut paths: Vec<PathBuf>) -> Result<(), String> {
        paths.sort();
        paths.dedup();
        self.write_toml_atomically(&self.observation_roots_file(), &ObservationRootsFile { paths })
    }

    /// Writes `contents` to `file` in the config directory as TOML, replacing it whole through a
    /// temporary file so a reader never sees it half-written.
    fn write_toml_atomically(&self, file: &DaemonHostPath, contents: &impl Serialize) -> Result<(), String> {
        std::fs::create_dir_all(self.base.as_path()).map_err(|error| format!("failed to create {}: {error}", self.base))?;
        let content = toml::to_string_pretty(contents).map_err(|error| format!("failed to encode {file}: {error}"))?;
        write_atomic(file.as_path(), content.as_bytes(), None, Durability::Unsynced)
            .map_err(|error| format!("failed to replace {file}: {error}"))
    }

    fn project_bootstraps_file(&self) -> DaemonHostPath {
        self.base.join("project-bootstraps.toml")
    }

    /// Every Project's followed clone on this host (#4798).
    pub fn load_followed_bootstraps(&self) -> Result<Vec<FollowedBootstrap>, String> {
        let file = self.project_bootstraps_file();
        let content = match std::fs::read_to_string(file.as_path()) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("failed to read {file}: {error}")),
        };
        let parsed: ProjectBootstrapsFile = toml::from_str(&content).map_err(|error| format!("failed to parse {file}: {error}"))?;
        Ok(parsed.projects)
    }

    /// Record that a Project follows `followed.checkout`, replacing what it followed before.
    pub fn follow_bootstrap(&self, followed: FollowedBootstrap) -> Result<(), String> {
        let _guard = self.project_bootstraps.lock().expect("project bootstraps mutex poisoned");
        let mut projects = self.load_followed_bootstraps()?;
        if projects.contains(&followed) {
            return Ok(());
        }
        projects.retain(|existing| existing.namespace != followed.namespace || existing.name != followed.name);
        projects.push(followed);
        projects.sort_by(|left, right| (&left.namespace, &left.name).cmp(&(&right.namespace, &right.name)));
        self.write_toml_atomically(&self.project_bootstraps_file(), &ProjectBootstrapsFile { projects })
    }

    fn open_views_file(&self) -> DaemonHostPath {
        self.base.join("open-views.toml")
    }

    /// Load the persisted open-view set. Returns None if the file doesn't
    /// exist or is invalid — the caller seeds a default set (ADR 0013).
    pub fn load_open_views(&self) -> Option<Vec<OpenViewEntry>> {
        let content = std::fs::read_to_string(self.open_views_file().as_path()).ok()?;
        let file: OpenViewsFile = toml::from_str(&content).map_err(|e| tracing::warn!(err = %e, "failed to parse open-views.toml")).ok()?;
        Some(file.views)
    }

    /// Save the open-view set (ordered; index 0 is the pinned overview).
    pub fn save_open_views(&self, views: &[OpenViewEntry]) {
        let _ = std::fs::create_dir_all(self.base.as_path());
        let file = OpenViewsFile { views: views.to_vec() };
        if let Ok(content) = toml::to_string(&file) {
            let _ = std::fs::write(self.open_views_file().as_path(), content);
        }
    }

    /// Discovery must not synchronously read a configurable host path on a
    /// runtime worker. Populate the same cache as the synchronous UI API.
    /// `offload` runs the blocking file read (for example through provider
    /// runtime's bounded probe capacity) and is skipped when the cache is warm.
    pub async fn load_config_offloaded<F, Fut>(&self, offload: F) -> Result<FlotillaConfig, String>
    where
        F: FnOnce(ConfigFileRead) -> Fut,
        Fut: Future<Output = Result<FlotillaConfig, String>>,
    {
        if let Some(config) = self.global_config.get() {
            return Ok(config.lock().expect("config cache mutex poisoned").clone());
        }
        let path = self.base.join("config.toml");
        let loaded = offload(Box::new(move || Ok(read_config_file(&path)))).await?;
        // Concurrent cold-cache callers may each read the file; the first
        // result wins and later reads are discarded, so the race is harmless.
        let cached = self.global_config.get_or_init(|| Mutex::new(loaded));
        Ok(cached.lock().expect("config cache mutex poisoned").clone())
    }

    /// Load global flotilla config (cached for the lifetime of the store).
    pub fn load_config(&self) -> FlotillaConfig {
        self.global_config
            .get_or_init(|| Mutex::new(read_config_file(&self.base.join("config.toml"))))
            .lock()
            .expect("config cache mutex poisoned")
            .clone()
    }

    /// Sets the default fleet, leaving the rest of `config.toml` as it was written.
    pub fn save_fleet(&self, fleet: &str) -> Result<(), String> {
        let path = self.base.join("config.toml");
        let content = match std::fs::read_to_string(path.as_path()) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(format!("failed to read {path}: {error}")),
        };
        let mut document: toml_edit::DocumentMut = content.parse().map_err(|error| format!("failed to parse {path}: {error}"))?;
        document["fleet"] = toml_edit::value(fleet);
        std::fs::create_dir_all(self.base.as_path()).map_err(|error| format!("failed to create {}: {error}", self.base))?;
        write_atomic(path.as_path(), document.to_string().as_bytes(), None, Durability::Unsynced)
            .map_err(|error| format!("failed to write {path}: {error}"))
    }

    pub fn save_layout(&self, layout: RepoViewLayoutConfig) {
        let path = self.base.join("config.toml");
        let mut config = self.load_config();
        config.ui.preview.layout = layout;

        if let Err(err) = std::fs::create_dir_all(self.base.as_path()) {
            tracing::warn!(base = %self.base, err = %err, "failed to create config dir");
            return;
        }

        let content = match toml::to_string_pretty(&config) {
            Ok(content) => content,
            Err(err) => {
                tracing::warn!(%path, err = %err, "failed to serialize config");
                return;
            }
        };

        if let Err(err) = std::fs::write(path.as_path(), content) {
            tracing::warn!(%path, err = %err, "failed to write config");
            return;
        }

        if let Some(cached) = self.global_config.get() {
            *cached.lock().expect("config cache mutex poisoned") = config;
        }
    }

    /// Load remote hosts config from `~/.config/flotilla/hosts.toml`; a missing file names none.
    pub fn load_hosts(&self) -> Result<HostsConfig, String> {
        Ok(self.load_hosts_file()?.unwrap_or_default())
    }

    /// What `hosts.toml` says; none where there is no such file, which says nothing of any host.
    pub fn load_hosts_file(&self) -> Result<Option<HostsConfig>, String> {
        let path = self.base_path().join("hosts.toml");
        match std::fs::read_to_string(path.as_path()) {
            Ok(content) => toml::from_str(&content).map(Some).map_err(|err| format!("failed to parse {path}: {err}")),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("failed to read {path}: {err}")),
        }
    }

    /// Load daemon config from `~/.config/flotilla/daemon.toml`.
    pub fn load_daemon_config(&self) -> Result<DaemonConfig, String> {
        self.daemon_config_read()()
    }

    /// An owned `daemon.toml` read, for callers that run it off the async runtime.
    pub fn daemon_config_read(&self) -> impl FnOnce() -> Result<DaemonConfig, String> + Send + 'static {
        let path = self.base_path().join("daemon.toml");
        let parsed = Arc::clone(&self.daemon_config);
        move || {
            if !path.as_path().exists() {
                return Ok(DaemonConfig::default());
            }
            let content = std::fs::read_to_string(path.as_path()).map_err(|err| format!("failed to read {path}: {err}"))?;
            // The file is read each time, so an edit is seen at once; the same text is parsed once.
            let mut parsed = parsed.lock().expect("daemon config mutex poisoned");
            if let Some((_, config)) = parsed.as_ref().filter(|(text, _)| *text == content) {
                return Ok(config.clone());
            }
            let config: DaemonConfig = toml::from_str(&content).map_err(|err| format!("failed to parse {path}: {err}"))?;
            *parsed = Some((content, config.clone()));
            Ok(config)
        }
    }

    pub fn set_checkout_config(&self, repo_root: &ExecutionEnvironmentPath, vcs: RepositoryVcsSpec) {
        self.checkout_configs.lock().expect("checkout configs mutex poisoned").insert(repo_root.as_path().to_path_buf(), vcs);
    }

    pub fn remove_checkout_config(&self, repo_root: &ExecutionEnvironmentPath) {
        self.checkout_configs.lock().expect("checkout configs mutex poisoned").remove(repo_root.as_path());
    }

    pub fn resolve_checkout_path(&self, repo_root: &ExecutionEnvironmentPath) -> String {
        let global = self.load_config();
        let specs = self.checkout_configs.lock().expect("checkout configs mutex poisoned");
        let git = specs.get(repo_root.as_path()).map(|vcs| &vcs.git);
        git.and_then(|git| git.checkout_path.clone()).unwrap_or_else(|| global.vcs.git.checkout_path.clone())
    }
}

#[cfg(test)]
mod tests;
