//! Docker Engine translator: containers on an engine reached through its API
//! alone, at a Unix socket on this machine or over TLS with a client
//! certificate. Each verb is the engine's own calls and each answer is what
//! the engine said. Nothing runs on the engine's machine and nothing is
//! mounted but what a provision asks for: the agent goes in through the
//! archive call and runs through exec, whose connection the engine takes over.
//! API reference: https://docs.docker.com/reference/api/engine/version/v1.44/
use crate::{
    kit::{
        self, GIB, LABEL_TAG, StateTable, Vendor,
        api::{Api, Auth, Body, operation},
        endpoint::{Endpoint, Opened, TlsFiles},
        guest::{Guest, GuestOutput},
        image::{check_prepare, check_prepared},
        journal,
        relay::{multiplexed, read_output},
    },
    module::*,
};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::URL_SAFE};
use drydock_protocol::*;
use futures::StreamExt;
use reqwest::{
    Method,
    header::{CONTENT_TYPE, HeaderName, HeaderValue},
};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[cfg(unix)]
pub mod stand_in;

const ENGINE: Vendor = Vendor("Docker Engine");
/// The API version every request names: Engine 25 and later.
const API_VERSION: &str = "v1.44";
const AGENT: &str = "/opt/drydock/drydock-agent";
/// How long the engine may take to answer an exec start; the process's own
/// time is bounded apart.
const HANDSHAKE: Duration = Duration::from_secs(30);
/// How many containers are inspected at once for their sizes.
const INSPECTS: usize = 8;
/// The CPU shares Linux takes: https://docs.kernel.org/scheduler/sched-design-CFS.html
const CPU_SHARES: std::ops::RangeInclusive<u64> = 2..=262_144;
/// How much of a mount's archive is read for its first entry's owner.
const ARCHIVE_HEAD: u64 = 8 << 10;
/// The events that change a container's state.
const FOLLOWED: [&str; 6] = ["create", "start", "pause", "unpause", "die", "destroy"];
/// Makes the directory `$1` and says where it is, links followed.
const DIRECTORY: &str = r#"mkdir -p -- "$1" && cd -- "$1" && pwd -P"#;
/// Puts the `$3` bytes of its stdin at `$1` with mode `$2`, whole or not at all. It reads them all
/// even when it fails: the engine could reset a connection with input unread, and lose the reason.
const RECEIVE: &str = r#"exec 2>&1
umask 077
part="$1.part.$$"
fail() { status=$1; shift; rm -f "$part"; cat > /dev/null; echo "$*"; exit "$status"; }
head -c "$3" | {
    [ ! -d "$1" ] || fail 1 "$1 is a directory"
    cat > "$part" || fail 28 "$1 was not written"
    [ "$(wc -c < "$part")" -eq "$3" ] || fail 1 "$1 did not arrive whole"
    chmod "$2" "$part" && mv -f "$part" "$1" || fail 1 "$1 was not put in place"
}"#;
/// [`RECEIVE`]'s exit when the file could not be written: ENOSPC.
const NO_SPACE: i32 = 28;
/// How many times an exec's exit is asked for once its stream ends.
const EXIT_POLLS: usize = 10;
/// The exit code of a process a SIGKILL ended.
const KILLED: i64 = 128 + 9;

/// The engine says nothing of who stopped a container, nor whether a paused
/// one will be unpaused; a created one will not start by itself.
const STATES: StateTable = &[
    ("created", Observation::Stopped { cause: None, kept: None }),
    ("running", Observation::Running),
    ("paused", Observation::Stopped { cause: None, kept: None }),
    ("restarting", kit::starting()),
    ("removing", Observation::Transitioning { phase: TransitionPhase::Destroying }),
    ("exited", Observation::Stopped { cause: None, kept: None }),
    ("dead", Observation::Unknown { reason: UnknownReason::ProviderStateUnknown }),
];

// The engine's wire types, only the fields read.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Version {
    os: Option<String>,
    arch: Option<String>,
}
#[derive(Deserialize)]
struct Info {
    #[serde(rename = "MemoryLimit")]
    memory_limit: Option<bool>,
    #[serde(rename = "SwapLimit")]
    swap_limit: Option<bool>,
    #[serde(rename = "CpuCfsQuota")]
    cpu_cfs_quota: Option<bool>,
    #[serde(rename = "ContainersRunning")]
    containers_running: Option<u64>,
    #[serde(rename = "Warnings")]
    warnings: Option<Vec<String>>,
    #[serde(rename = "NCPU")]
    cpus: Option<f64>,
    #[serde(rename = "MemTotal")]
    memory_total: Option<u64>,
    #[serde(rename = "SecurityOptions")]
    security_options: Option<Vec<String>>,
    #[serde(rename = "CgroupDriver")]
    cgroup_driver: Option<String>,
    #[serde(rename = "DiscoveredDevices")]
    devices: Option<Vec<Discovered>>,
}
#[derive(Deserialize)]
struct Discovered {
    #[serde(rename = "Source")]
    source: String,
    #[serde(rename = "ID")]
    id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Image {
    id: kit::api::Text,
    os: Option<String>,
    architecture: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Made {
    id: kit::api::Text,
    warnings: Option<Vec<String>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Container {
    id: kit::api::Text,
    /// The image's id.
    image: Option<String>,
    state: State,
    config: Option<Config>,
    host_config: Option<HostConfig>,
    mounts: Option<Vec<EngineMount>>,
}
/// A mount as the engine reports it.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EngineMount {
    #[serde(rename = "Type")]
    kind: String,
    name: Option<String>,
    source: Option<String>,
    destination: String,
    #[serde(rename = "RW")]
    rw: bool,
}
/// A mount the container was created with.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Asked {
    target: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct State {
    status: kit::api::Text,
    exit_code: Option<i64>,
    #[serde(rename = "OOMKilled")]
    oom_killed: Option<bool>,
    error: Option<String>,
    started_at: Option<String>,
    finished_at: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Config {
    labels: Option<BTreeMap<String, String>>,
    /// The image's, which the container was created without naming another.
    user: Option<String>,
}
impl Config {
    /// The user the image declares, empty when it declares none.
    fn image_user(&self) -> String {
        self.user.clone().unwrap_or_default()
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HostConfig {
    network_mode: Option<String>,
    mounts: Option<Vec<Asked>>,
    /// The container's limits, on an inspect alone; zero for none.
    nano_cpus: Option<i64>,
    memory: Option<i64>,
    /// Memory and swap together; -1 for no limit.
    memory_swap: Option<i64>,
    cpu_shares: Option<i64>,
    cgroup_parent: Option<String>,
}
impl HostConfig {
    /// The size a container is held to; none when either limit is missing.
    fn size(&self) -> Option<Size> {
        let cpus = self.nano_cpus.filter(|n| *n > 0)? as f64 / 1e9;
        let memory_bytes = u64::try_from(self.memory?).ok().filter(|n| *n > 0)?;
        Some(Size { cpus, memory_bytes, disk_bytes: None })
    }
}
/// One reading of a container's use, of which only its memory is read.
#[derive(Deserialize)]
struct Stats {
    memory_stats: Option<MemoryStats>,
}
#[derive(Deserialize)]
struct MemoryStats {
    usage: Option<u64>,
}
/// One line of the engine's event stream.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EngineEvent {
    action: String,
    actor: Actor,
    #[serde(rename = "timeNano")]
    time_nano: Option<i64>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Actor {
    #[serde(rename = "ID")]
    id: kit::api::Text,
    /// The container's labels, among the engine's own words of the event.
    attributes: Option<BTreeMap<String, String>>,
}
/// A list row: the state is its name alone.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Row {
    id: kit::api::Text,
    #[serde(rename = "ImageID")]
    image_id: Option<String>,
    state: kit::api::Text,
    labels: Option<BTreeMap<String, String>>,
    host_config: Option<HostConfig>,
}
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ExecState {
    exit_code: Option<i64>,
    running: bool,
}
/// One entry of a pull's progress stream; a failure is an entry with an error.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    error: Option<String>,
    error_detail: Option<ErrorDetail>,
}
#[derive(Deserialize)]
struct ErrorDetail {
    message: Option<String>,
}

#[derive(Default)]
pub struct DockerEngineModule {
    /// The `journalctl` that reads this machine's journal, instead of the one on the PATH.
    pub journalctl: Option<PathBuf>,
}

/// Every key but `endpoint` has a default.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    /// `unix://` and a path, or `tcp://host:port` with `tls`.
    endpoint: Option<String>,
    tls: Option<TlsFiles>,
    /// The systemd slice every container runs in, by its unit name.
    slice: Option<String>,
    /// Each container's CPU weight, as Docker's CPU shares.
    cpu_shares: Option<u64>,
    /// How often drydockd lists containers, beside the engine's events.
    poll_seconds: u64,
    /// How long a pull may take: the engine answers once it ends.
    pull_seconds: u64,
    /// How long one command's output is read.
    exec_seconds: u64,
    /// How long one file upload may take.
    upload_seconds: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            endpoint: None,
            tls: None,
            slice: None,
            cpu_shares: None,
            poll_seconds: 30,
            pull_seconds: 600,
            exec_seconds: 60,
            upload_seconds: 300,
        }
    }
}

#[async_trait]
impl Module for DockerEngineModule {
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn smallest_size(&self) -> Size {
        Size { cpus: 1.0, memory_bytes: GIB, disk_bytes: None }
    }
    fn takes_endpoint(&self) -> bool {
        true
    }
    /// `dockerd` run as the parent vessel's user, on its default socket.
    fn recipe(&self) -> Option<Recipe> {
        Some(Recipe {
            service: drydock_protocol::service::Service {
                program: "dockerd".into(),
                args: vec!["--host".into(), "unix:///var/run/docker.sock".into()],
                ..Default::default()
            },
            endpoint: Carried::Unix("/var/run/docker.sock".into()),
            requires: vec!["dockerd".into()],
        })
    }
    /// The engine is reached through its own endpoint, never the host's HTTPS
    /// client.
    async fn configure(&self, name: &str, config: &ProviderConfiguration, _: Arc<dyn Network>) -> Result<Arc<dyn Provider>> {
        let settings: Settings =
            serde_json::from_value(json!(config.settings)).map_err(|e| refused(format!("invalid Docker Engine settings: {e}")))?;
        if [settings.poll_seconds, settings.pull_seconds, settings.exec_seconds, settings.upload_seconds].contains(&0) {
            return Err(refused("Docker Engine's poll, pull, exec and upload settings must be positive"));
        }
        if settings.slice.as_deref().is_some_and(|slice| slice.contains('/') || slice.strip_suffix(".slice").is_none_or(str::is_empty)) {
            return Err(refused("Docker Engine's slice must be a systemd slice's unit name, such as \"crews.slice\""));
        }
        if settings.cpu_shares.is_some_and(|shares| !CPU_SHARES.contains(&shares)) {
            return Err(refused(format!("Docker Engine's cpu_shares must be {} to {}", CPU_SHARES.start(), CPU_SHARES.end())));
        }
        let given = config.endpoint.as_ref().map(|Local::Unix(path)| format!("unix://{path}"));
        let address = match (given, settings.endpoint.clone()) {
            (Some(_), Some(_)) => return Err(refused("Docker Engine takes no endpoint in its settings when it has a parent")),
            (Some(address), None) | (None, Some(address)) => address,
            (None, None) => {
                return Err(refused(
                    "Docker Engine needs an endpoint in its settings: endpoint = \"unix:///var/run/docker.sock\", or \"tcp://host:2376\" with tls = { ca, cert, key }; or a parent",
                ));
            }
        };
        let address = address.as_str();
        let endpoint = Arc::new(Endpoint::new(ENGINE, address, settings.tls.as_ref())?);
        let info = kit::api::join(endpoint.base(), &["info"])?;
        let base = kit::api::join(endpoint.base(), &[API_VERSION, ""])?;
        let api = Api::over(ENGINE, base, Auth::None, endpoint.clone());
        Ok(Arc::new(DockerEngine {
            journalctl: self.journalctl.clone(),
            name: name.to_owned(),
            ownership: config.ownership,
            settings,
            api,
            info,
            endpoint,
            stated: Mutex::new(Stated {
                readiness: Readiness::Unknown { reason: "Docker Engine has not been asked yet".into() },
                platform: None,
                users: None,
                devices: vec![],
            }),
            images: Mutex::default(),
            sizes: Mutex::default(),
        }))
    }
}

pub struct DockerEngine {
    journalctl: Option<PathBuf>,
    name: String,
    ownership: Ownership,
    settings: Settings,
    api: Api,
    /// Its `/info`, of no version: it leaves its devices out of an answer
    /// to [`API_VERSION`].
    info: reqwest::Url,
    endpoint: Arc<Endpoint>,
    stated: Mutex<Stated>,
    /// Each image's platform as the engine stated it, by image id.
    images: Mutex<BTreeMap<String, Platform>>,
    /// Each of drydock's containers' size by id, as an inspect last stated it: a list
    /// states none, and only an update of the container would change it.
    sizes: Mutex<BTreeMap<String, Size>>,
}
/// What the engine last said of itself. An engine that stops answering keeps
/// its facts and loses its readiness; one that answers replaces them all.
struct Stated {
    readiness: Readiness,
    platform: Option<Platform>,
    users: Option<Users>,
    devices: Vec<OfferedDevice>,
}

/// How the engine's guests' users are its machine's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Users {
    /// The same ids.
    Same,
    /// The engine runs as a user, in the guests' own user namespace, so the
    /// ids it states are the guest's.
    Rootless,
    /// The engine runs as the machine's root (`userns-remap`) and states its
    /// machine's ids, without saying which are the guest's.
    Remapped,
}

/// An OCI platform from the engine's words, when they make one.
fn stated_platform(os: Option<String>, architecture: Option<String>) -> Option<Platform> {
    serde_json::from_value(json!({"os": os?, "architecture": architecture?})).ok()
}
/// The error in a pull's progress stream, if one arrived: the engine answers
/// 200 before the pull ends, and a failure is an entry of its own.
fn pull_error(stream: &[u8]) -> Option<String> {
    stream
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Progress>(line).ok())
        .find_map(|entry| entry.error_detail.and_then(|d| d.message).or(entry.error).filter(|e| !e.is_empty()))
}
/// The engine's statement that it cannot enforce a memory limit or a CPU
/// quota: either flag false or absent from `/info`, and its warnings.
fn unenforced(info: &Info) -> Option<String> {
    let flags = [("MemoryLimit", info.memory_limit), ("CpuCfsQuota", info.cpu_cfs_quota)];
    let missing: Vec<String> = flags
        .iter()
        .filter(|(_, stated)| *stated != Some(true))
        .map(|(name, stated)| stated.map_or_else(|| format!("no {name}"), |s| format!("{name} {s}")))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let mut reason = format!("Docker Engine cannot enforce this size: its /info states {}", missing.join(", "));
    if let Some(warnings) = info.warnings.as_ref().filter(|w| !w.is_empty()) {
        reason.push_str(&format!("; {}", warnings.join("; ")));
    }
    Some(reason)
}
/// The devices the engine lists that a request can name through CDI. A kind's
/// `all` is every device of it, and an NVIDIA card also has its UUID for a
/// name: neither is offered beside the names they stand for, since drydockd
/// counts each name as a device of its own.
fn offered(info: &Info) -> Vec<OfferedDevice> {
    let ids = info.devices.iter().flatten().filter(|d| d.source == "cdi").map(|d| d.id.as_str());
    let names: Vec<(&str, &str, &str)> = ids.filter_map(|id| id.split_once('=').map(|(kind, name)| (id, kind, name))).collect();
    let another = |name: &str| name == "all" || name.starts_with("GPU-") || name.starts_with("MIG-");
    let stands_alone = |kind: &str| !names.iter().any(|(_, k, name)| *k == kind && !another(name));
    let kept = names.iter().filter(|(_, kind, name)| !another(name) || (*name != "all" && stands_alone(kind)));
    kept.map(|(id, ..)| OfferedDevice { name: (*id).to_owned(), memory_bytes: None, limits: None }).collect()
}
/// The variable from which NVIDIA's CDI hook sets a container's limit, in
/// MiB, on each of its cards; none where no amount is to be one.
fn limit_variable(devices: &[DeviceRequest]) -> Result<Option<String>> {
    let mut amounts: Vec<u64> = devices.iter().filter(|d| d.hold == Some(Hold::Limit)).filter_map(|d| d.memory_bytes).collect();
    amounts.sort_unstable();
    amounts.dedup();
    match amounts[..] {
        [] => Ok(None),
        [bytes] if bytes < 1 << 20 => Err(refused("Docker Engine limits a device's memory in whole MiB: ask for at least one")),
        [bytes] => Ok(Some(format!("NVIDIA_GPU_MEMORY_LIMIT={}", bytes >> 20))),
        _ => Err(refused("Docker Engine limits every device of a container to one amount: ask for the same of each")),
    }
}
/// The engine's time for a state, unless it is Go's zero time, which says none.
fn time(text: Option<&str>) -> Option<Timestamp> {
    let at = chrono::DateTime::parse_from_rfc3339(text?).ok()?.with_timezone(&chrono::Utc);
    (chrono::Datelike::year(&at) > 1).then(|| at.into())
}
/// No network is the engine's whole egress control; it has no allow-list.
fn network_mode(request: &EgressRequest) -> Result<Option<&'static str>> {
    match request {
        EgressRequest::Open => Ok(None),
        EgressRequest::DenyAll { direct } if direct.is_empty() => Ok(Some("none")),
        EgressRequest::DenyAll { .. } => {
            Err(refused("Docker Engine denies egress only whole (no network): it has no allow-list, so ask for no destinations"))
        }
    }
}
/// A bind mount on the engine's machine, or an engine volume. The engine
/// mounts only when it creates a container.
fn storage() -> Vec<StorageDeclaration> {
    let declared = |kind| StorageDeclaration {
        kind,
        attach: vec![Attach::Provision],
        read_only: true,
        shared: Some(Sharing { read_write: true, read_only: true }),
    };
    vec![declared(StorageKind::HostPath), declared(StorageKind::Volume)]
}
/// The mounts the engine reports of those the container was created with,
/// leaving out the volumes an image's `VOLUME` made, which are its own disk.
fn mounted(reported: Vec<EngineMount>, asked: &[Asked]) -> Vec<Mounted> {
    let storage = |m: &EngineMount| match m.kind.as_str() {
        "bind" => Some(Storage::HostPath { path: m.source.clone()? }),
        "volume" => Some(Storage::Volume { name: m.name.clone()? }),
        _ => None,
    };
    reported
        .iter()
        .filter(|m| asked.iter().any(|a| a.target == m.destination))
        .filter_map(|m| {
            let mount = Mount { storage: storage(m)?, target: m.destination.clone(), read_only: !m.rw };
            Some(Mounted { mount, owner: None, others: None })
        })
        .collect()
}
/// What a container's inspect states of its resources; its use is asked apart.
fn resources(state: &State, host: Option<&HostConfig>) -> Resources {
    let limit = |stated: Option<i64>| stated.and_then(|n| u64::try_from(n).ok()).filter(|n| *n > 0);
    let memory = host.and_then(|h| limit(h.memory));
    let both = host.and_then(|h| limit(h.memory_swap));
    Resources {
        memory_bytes: None,
        memory_limit_bytes: memory,
        swap_limit_bytes: memory.zip(both).and_then(|(memory, both)| both.checked_sub(memory)),
        cpu_shares: host.and_then(|h| limit(h.cpu_shares)),
        slice: host.and_then(|h| h.cgroup_parent.clone()).filter(|parent| parent.ends_with(".slice")),
        out_of_memory: state.oom_killed,
        exit_code: state.exit_code.filter(|_| matches!(&*state.status, "exited" | "dead")),
        killed_unit: None,
        oomd_kill: None,
    }
}
/// The owner of an archive's first entry.
fn archive_owner(head: &[u8]) -> Option<Owner> {
    let mut archive = tar::Archive::new(head);
    let entry = archive.entries().ok()?.next()?.ok()?;
    let id = |stated: std::io::Result<u64>| u32::try_from(stated.ok()?).ok();
    Some(Owner { uid: id(entry.header().uid())?, gid: id(entry.header().gid())? })
}
/// How the engine says it maps the guest's uids to its machine's. Absent when
/// its info does not say.
fn users(info: Info) -> Option<Users> {
    let options = info.security_options?;
    let has = |name: &str| options.iter().flat_map(|o| o.split(',')).any(|part| part == name);
    if has("name=rootless") {
        return Some(Users::Rootless);
    }
    Some(if has("name=userns") { Users::Remapped } else { Users::Same })
}
fn egress_model() -> EgressModel {
    EgressModel {
        shapes: vec![EgressShape::Open, EgressShape::DenyAll],
        enforced: EnforcementSite::OutsideGuest,
        side_effects: vec![],
        mutable_while_running: false,
        sources: vec!["https://docs.docker.com/engine/network/drivers/none/".into()],
    }
}

impl DockerEngine {
    fn platform(&self) -> Option<Platform> {
        self.stated.lock().unwrap_or_else(PoisonError::into_inner).platform.clone()
    }
    fn url(&self, segments: &[&str]) -> Result<reqwest::Url> {
        self.api.url(segments)
    }
    fn container_url(&self, id: &str, rest: &[&str]) -> Result<reqwest::Url> {
        if id.is_empty() || id == "." || id == ".." {
            return Err(ProtocolError::not_found("not a Docker Engine container id"));
        }
        self.url(&[&["containers", id][..], rest].concat())
    }
    /// Starts or stops the container, as `verb` says; one already so is left as it is.
    async fn switch(&self, id: &str, verb: &str, c: &Credentials) -> Result<()> {
        let url = self.container_url(id, &[verb])?;
        let operation = operation(&Method::POST, &url);
        let response = self.api.send(Method::POST, url, Body::None, c, true, &[]).await?;
        match response.status() {
            reqwest::StatusCode::NOT_MODIFIED => Ok(()),
            _ => self.api.answer::<IgnoredAny>(&operation, &response).map(drop),
        }
    }
    /// Starts the container made as `id`, unless it already runs, and answers it as it then is.
    async fn started(&self, id: &str, c: &Credentials) -> std::result::Result<Environment, ProvisionFailure> {
        let left = |e: ProtocolError, doing: &str| ProvisionFailure::made(e.context(doing), &self.name, id);
        self.switch(id, "start", c).await.map_err(|e| left(e, "starting the container"))?;
        let found = match self.container(id, c).await {
            Ok(container) => self.inspected(container, c).await,
            Err(e) => Err(e),
        };
        found.map_err(|e| left(e, "inspecting the started container"))
    }
    async fn container(&self, id: &str, c: &Credentials) -> Result<Container> {
        self.api.get(self.container_url(id, &["json"])?, c).await
    }
    /// The platform the engine states for a container's image, which an id
    /// names for good; none if the engine no longer holds it.
    async fn image_platform(&self, image: Option<&str>, c: &Credentials) -> Result<Option<Platform>> {
        let Some(image) = image.filter(|i| !i.is_empty()) else { return Ok(None) };
        if let Some(known) = self.images.lock().unwrap_or_else(PoisonError::into_inner).get(image) {
            return Ok(Some(known.clone()));
        }
        let Some(found) = self.api.find::<Image>(self.url(&["images", image, "json"])?, c).await? else { return Ok(None) };
        let platform = stated_platform(found.os, found.architecture);
        if let Some(platform) = &platform {
            self.images.lock().unwrap_or_else(PoisonError::into_inner).insert(image.to_owned(), platform.clone());
        }
        Ok(platform)
    }
    /// A row as the engine states it. Egress is enforced when the container
    /// has no network.
    fn environment(
        &self,
        id: String,
        state: String,
        labels: Option<BTreeMap<String, String>>,
        network: Option<String>,
        platform: Option<Platform>,
        size: Option<Size>,
    ) -> Environment {
        let isolated = network.as_deref() == Some("none");
        Environment {
            id,
            provider: self.name.clone(),
            label: labels.as_ref().and_then(|l| l.get(LABEL_TAG)).cloned(),
            caller: Caller::tagged(labels.as_ref()),
            devices: GivenDevice::tagged(labels.as_ref()),
            state: kit::observe(STATES, &state),
            granted_size: size,
            egress: if isolated { Enforcement::Enforced } else { Enforcement::Advisory },
            platform,
            egress_measured: false,
            egress_policy: network.filter(|_| isolated),
            timestamp: None,
            vendor: Some(VendorState { state, reason: None, tags: labels }),
            mounts: None,
            image_user: None,
            resources: None,
            disk: None,
        }
    }
    /// The memory a container uses now; none when the engine does not say.
    async fn memory_in_use(&self, id: &str, c: &Credentials) -> Option<u64> {
        let mut url = self.container_url(id, &["stats"]).ok()?;
        // One reading, without the second the engine otherwise waits to compare CPU use.
        url.query_pairs_mut().append_pair("stream", "false").append_pair("one-shot", "true");
        match self.api.get::<Stats>(url, c).await {
            Ok(stats) => stats.memory_stats?.usage,
            Err(error) => {
                tracing::warn!(provider = %self.name, environment_id = %id, %error, "a container's memory use could not be read");
                None
            }
        }
    }
    async fn info(&self, c: &Credentials) -> Result<Info> {
        self.api.get(self.info.clone(), c).await
    }
    /// What the engine says of itself now: ready once it has answered both its
    /// version and its info.
    async fn state(&self, c: &Credentials) -> Result<Stated> {
        let version: Version = self.api.get(self.url(&["version"])?, c).await?;
        let info = self.info(c).await?;
        let devices = offered(&info);
        Ok(Stated { readiness: Readiness::Ready, platform: stated_platform(version.os, version.arch), users: users(info), devices })
    }
    fn users(&self) -> Option<Users> {
        self.stated.lock().unwrap_or_else(PoisonError::into_inner).users
    }
    /// Who owns what is mounted at `target`, in the engine's own ids: the
    /// owner of its archive's first entry, which is the path itself. None
    /// when it cannot be read.
    async fn owner(&self, id: &str, target: &str) -> Option<Owner> {
        let read = async {
            let mut url = self.container_url(id, &["archive"])?;
            url.query_pairs_mut().append_pair("path", target);
            let mut head = Vec::new();
            // The rest, the whole tree, is never sent: the connection closes here.
            let read = self.stream(url).await?.take(ARCHIVE_HEAD).read_to_end(&mut head).await;
            read.map_err(|error| ProtocolError::unavailable(format!("the archive of {target} ended: {error}"), None))?;
            Ok::<_, ProtocolError>(head)
        };
        match read.await {
            Ok(head) => archive_owner(&head),
            Err(error) => {
                tracing::warn!(provider = %self.name, environment_id = %id, %target, %error, "a mount's owner could not be read");
                None
            }
        }
    }
    /// Inspect's row: the list row's words, with the exit code, the memory
    /// kill and the engine's error as the reason, and the time of the state.
    async fn inspected(&self, v: Container, c: &Credentials) -> Result<Environment> {
        let platform = self.image_platform(v.image.as_deref(), c).await?;
        let s = v.state;
        let mut words = Vec::new();
        if matches!(&*s.status, "exited" | "dead") {
            words.extend(s.exit_code.map(|code| format!("ExitCode {code}")));
            words.extend(s.oom_killed.filter(|k| *k).map(|_| "OOMKilled".to_owned()));
        }
        words.extend(s.error.clone().filter(|e| !e.is_empty()));
        let at = match &*s.status {
            "running" => time(s.started_at.as_deref()),
            "exited" | "dead" => time(s.finished_at.as_deref()),
            _ => None,
        };
        let id = String::from(v.id);
        let size = v.host_config.as_ref().and_then(HostConfig::size);
        {
            let mut sizes = self.sizes.lock().unwrap_or_else(PoisonError::into_inner);
            match &size {
                Some(size) => sizes.insert(id.clone(), size.clone()),
                None => sizes.remove(&id),
            };
        }
        let mut resources = resources(&s, v.host_config.as_ref());
        let (network, asked) = v.host_config.map_or((None, None), |h| (h.network_mode, h.mounts));
        let image_user = v.config.as_ref().map(Config::image_user);
        let labels = v.config.and_then(|c| c.labels);
        let mut environment = self.environment(id, s.status.to_string(), labels, network, platform, size);
        environment.image_user = image_user;
        environment.timestamp = at;
        environment.mounts = v.mounts.map(|reported| mounted(reported, asked.as_deref().unwrap_or_default()));
        if self.users() == Some(Users::Rootless) {
            for mounted in environment.mounts.iter_mut().flatten().filter(|m| matches!(m.mount.storage, Storage::HostPath { .. })) {
                mounted.owner = self.owner(&environment.id, &mounted.mount.target).await;
            }
        }
        if matches!(&*s.status, "running" | "paused") {
            resources.memory_bytes = self.memory_in_use(&environment.id, c).await;
        }
        // The engine counts only the kernel's kills, so any other SIGKILL is one it does not explain.
        if resources.exit_code == Some(KILLED) && resources.out_of_memory != Some(true) {
            resources.killed_unit = self.scope(&environment.id, c).await;
        }
        environment.resources = Some(resources);
        if let Some(vendor) = &mut environment.vendor {
            vendor.reason = (!words.is_empty()).then(|| words.join(", "));
        }
        Ok(environment)
    }
    /// The systemd scope the engine ran a container in; none under another cgroup driver.
    async fn scope(&self, id: &str, c: &Credentials) -> Option<String> {
        let info = self.info(c).await.ok()?;
        (info.cgroup_driver.as_deref() == Some("systemd")).then(|| format!("docker-{id}.scope"))
    }
    /// A process made by exec, as `user`, with stdin attached or stderr. Root
    /// is uid 0 inside the container, which a user-namespaced engine maps to
    /// an unprivileged uid on its machine.
    async fn exec_create(
        &self,
        id: &str,
        argv: &[String],
        env: BTreeMap<&str, String>,
        stdin: bool,
        user: &str,
        c: &Credentials,
    ) -> Result<String> {
        #[derive(Deserialize)]
        struct Made {
            #[serde(rename = "Id")]
            id: kit::api::Text,
        }
        let env: Vec<String> = env.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
        let body = json!({
            "AttachStdin": stdin, "AttachStdout": true, "AttachStderr": !stdin, "Tty": false,
            "Cmd": argv, "Env": env, "User": user,
        });
        let made: Made = self.api.call(Method::POST, self.container_url(id, &["exec"])?, Body::json(&body)?, c).await?;
        Ok(made.id.into())
    }
    /// Starts the process, the engine taking the connection over for its streams.
    async fn exec_start(&self, exec: &str) -> Result<ByteStream> {
        let url = self.url(&["exec", exec, "start"])?;
        let operation = operation(&Method::POST, &url);
        let mut request = Request::new(Method::POST, url);
        *request.timeout_mut() = Some(HANDSHAKE);
        request.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        *request.body_mut() = Some(json!({"Detach": false, "Tty": false}).to_string().into_bytes().into());
        self.opened(&operation, self.endpoint.upgrade(request, "tcp").await)
    }
    /// The engine's answer to a `GET`, read as it arrives.
    async fn stream(&self, url: reqwest::Url) -> Result<ByteStream> {
        let operation = operation(&Method::GET, &url);
        self.opened(&operation, self.endpoint.stream(Request::new(Method::GET, url)).await)
    }
    fn opened(&self, operation: &str, answer: std::result::Result<Opened, String>) -> Result<ByteStream> {
        match answer {
            Ok(Opened::Stream(stream)) => Ok(stream),
            Ok(Opened::Answered(response)) => Err(self.api.failure(operation, &response)),
            Err(error) => Err(ProtocolError::Unavailable {
                reason: format!("Docker Engine {operation} transport failed"),
                retry_after: None,
                provider_error: Some(error),
            }),
        }
    }
}

#[async_trait]
impl Provider for DockerEngine {
    fn capabilities(&self) -> Capabilities {
        let mut remote = kit::remote_sandbox(egress_model());
        // Every container may capture: its agent holds CAP_NET_ADMIN.
        remote.egress.routes.push(EgressRoute::TransparentProxy);
        Capabilities {
            bootstrap: BootstrapRoute::Upload,
            platforms: self.platform().into_iter().collect(),
            // The engine pulls by digest with the credential sent in the pull.
            image_routes: vec![ImageRoute::RegistryPull {
                auth: RegistryAuthKind::Basic,
                registration: CredentialRegistration::PerRequest,
                digest_references: true,
                tools_layer: ToolsLayer::Upload,
            }],
            quota: true,
            machine_memory: true,
            suspend_resume: true,
            // A stop ends every process, and keeps the container's files.
            suspend_preserves_memory: Some(false),
            semantics: Semantics { token_is_id: true, ..remote.semantics },
            storage: storage(),
            // The engine holds a container's name once, and the name is the label's.
            exclusive_label: true,
            remaps_users: self.users().map(|users| users != Users::Same),
            ..remote
        }
    }
    fn devices(&self) -> Vec<OfferedDevice> {
        self.stated.lock().unwrap_or_else(PoisonError::into_inner).devices.clone()
    }
    fn time_limits(&self) -> Vec<TimeLimit> {
        vec![TimeLimit::new(Operation::Prepare, self.settings.pull_seconds), TimeLimit::new(Operation::Files, self.settings.upload_seconds)]
    }
    fn ways_in(&self) -> Vec<WayIn> {
        // The list repairs what the stream misses: it states no heartbeat, so
        // a silent one cannot be told from a dead one.
        vec![WayIn::Feed { heartbeat_ms: None }, WayIn::Poll { interval_ms: self.settings.poll_seconds.saturating_mul(1000) }]
    }
    fn operations(&self) -> Operations<'_> {
        // Only an engine at a socket this instance names itself is known to be on this machine:
        // drydockd gives a child its parent's, which may be another.
        let here = self.settings.endpoint.as_deref().is_some_and(|endpoint| endpoint.starts_with("unix://"));
        Operations {
            exec: Some(self),
            files: Some(self),
            suspend_resume: Some(self),
            quota: Some(self),
            events: Some(self),
            feed: Some(self),
            journal: here.then_some(self),
            ..Operations::default()
        }
    }
    /// Access is the endpoint's own; no credential is delivered.
    fn readiness(&self, _: &Credentials) -> Readiness {
        self.stated.lock().unwrap_or_else(PoisonError::into_inner).readiness.clone()
    }
    async fn refresh_readiness(&self, c: &Credentials) {
        let answer = self.state(c).await;
        let mut stated = self.stated.lock().unwrap_or_else(PoisonError::into_inner);
        match answer {
            Ok(now) => *stated = now,
            Err(error) => stated.readiness = Readiness::Unknown { reason: error.to_string() },
        }
    }
    /// The pull, read to the end of its progress stream, then the image the
    /// engine holds. The prepared form is the engine's image id.
    async fn prepare(&self, r: PrepareRequest, c: &Credentials) -> Result<Prepared> {
        let stated = self.platform().ok_or_else(|| ProtocolError::unavailable("Docker Engine has not stated its platform", None))?;
        let (_, platform) = check_prepare(ENGINE, &r, &[ImageRouteKind::RegistryPull], &stated)?;
        let mut url = self.url(&["images", "create"])?;
        url.query_pairs_mut().append_pair("fromImage", &r.image_digest).append_pair("platform", &platform.to_string());
        let mut headers = Vec::new();
        if let Some(pull) = &r.image_pull {
            let registry = drydock_oci::ImageRef::parse(&r.image_digest).map_err(|e| refused(e.to_string()))?.registry;
            let auth = json!({"username": pull.username, "password": pull.secret.expose(), "serveraddress": registry});
            let value = kit::api::sensitive(&URL_SAFE.encode(auth.to_string())).map_err(|_| refused("invalid registry credential"))?;
            headers.push((HeaderName::from_static("x-registry-auth"), value));
        }
        let operation = operation(&Method::POST, &url);
        // The engine answers once the pull ends, its progress held whole.
        let deadline = Some(Duration::from_secs(self.settings.pull_seconds));
        let response = self.api.send_within(Method::POST, url, Body::None, c, true, &headers, deadline).await?;
        if !response.status().is_success() {
            return Err(self.api.failure(&operation, &response));
        }
        if let Some(error) = pull_error(response.body()) {
            return Err(refused(format!("Docker Engine pull of {} failed: {error}", r.image_digest)));
        }
        let image: Image = self.api.get(self.url(&["images", &r.image_digest, "json"])?, c).await?;
        if stated_platform(image.os, image.architecture).as_ref() != Some(&platform) {
            return Err(ProtocolError::ImageRefused {
                reason: format!("Docker Engine holds {} for another platform than {platform}", r.image_digest),
                refusal: ImageRefusal::UnsupportedPlatform { platform },
            });
        }
        Ok(Prepared {
            provider: self.name.clone(),
            id: image.id.into(),
            platform,
            image_digest: r.image_digest,
            tools_digest: r.tools_digest,
            image_user: None,
        })
    }
    /// Create and start, the size as limits the engine states it enforces,
    /// the labels as container labels, under the engine's init. The container
    /// waits on `sleep` until drydockd puts the agent in and starts it.
    async fn provision(&self, r: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        check_prepared(ENGINE, &self.name, &r.prepared, &r.prepared.id)?;
        let network = network_mode(&r.egress)?;
        if !(r.size.cpus.is_finite() && r.size.cpus > 0.0) {
            return Err(refused("Docker Engine takes a positive number of CPUs").into());
        }
        if r.size.disk_bytes.is_some() {
            return Err(refused("Docker Engine sets no per-container disk size: ask for no disk").into());
        }
        let info = self.info(c).await?;
        if let Some(reason) = unenforced(&info) {
            return Err(refused(reason).into());
        }
        if let (Some(slice), Some(driver)) = (&self.settings.slice, info.cgroup_driver.as_deref().filter(|driver| *driver != "systemd")) {
            let reason =
                format!("Docker Engine cannot put a container in {slice}: its cgroup driver is {driver}, and a slice needs systemd");
            return Err(refused(reason).into());
        }
        let caller = r.caller.as_ref().map(Caller::to_string);
        let mut labels = BTreeMap::from([(LABEL_TAG, r.label.as_str())]);
        labels.extend(caller.as_deref().map(|caller| (CALLER_TAG, caller)));
        if self.ownership == Ownership::SharedAccount {
            labels.insert(OWNER_TAG, &self.name);
        }
        let devices = (!r.devices.is_empty()).then(|| GivenDevice::tag(&r.devices));
        labels.extend(devices.as_deref().map(|devices| (DEVICES_TAG, devices)));
        let memory = i64::try_from(r.size.memory_bytes).map_err(|_| refused("memory size too large for Docker Engine"))?;
        // NET_ADMIN is for the agent's capture table. Only root holds it:
        // the engine starts a process of another user with no capabilities,
        // and capture uses the image's own nft.
        let mut host = json!({"NanoCpus": (r.size.cpus * 1e9).round() as i64, "Memory": memory, "Init": true, "CapAdd": ["NET_ADMIN"]});
        // The agent in a container may not mount, so the space it reports for
        // the system's own writes is mounted for it.
        host["Tmpfs"] = json!({ReservedSpace::PATH: "size=8m,mode=0755,nosuid,nodev,noexec"});
        if info.swap_limit == Some(true) {
            host["MemorySwap"] = json!(memory);
        }
        if let Some(slice) = &self.settings.slice {
            host["CgroupParent"] = json!(slice);
        }
        if let Some(shares) = self.settings.cpu_shares {
            host["CpuShares"] = json!(shares);
        }
        if let Some(mode) = network {
            host["NetworkMode"] = json!(mode);
        }
        // The engine would make a named volume it does not have, and drydock makes no storage.
        for m in &r.mounts {
            if let Storage::Volume { name } = &m.storage {
                let found = self.api.get::<IgnoredAny>(self.url(&["volumes", name])?, c).await;
                if kit::api::absent_on_not_found(found)?.is_none() {
                    return Err(refused(format!("volume storage: Docker Engine has no volume {name}")).into());
                }
            }
        }
        if !r.mounts.is_empty() {
            let mounts = r.mounts.iter().map(|m| {
                let (kind, source) = match &m.storage {
                    Storage::HostPath { path } => ("bind", path),
                    Storage::Volume { name } => ("volume", name),
                };
                json!({"Type": kind, "Source": source, "Target": m.target, "ReadOnly": m.read_only})
            });
            host["Mounts"] = json!(mounts.collect::<Vec<_>>());
        }
        if !r.devices.is_empty() {
            let names: Vec<&str> = r.devices.iter().map(|d| d.name.as_str()).collect();
            host["DeviceRequests"] = json!([{"Driver": "cdi", "DeviceIDs": names}]);
        }
        let mut body = json!({
            "Image": r.prepared.id, "Entrypoint": ["sleep"], "Cmd": ["infinity"], "Labels": labels, "HostConfig": host,
        });
        if let Some(limit) = limit_variable(&r.devices)? {
            body["Env"] = json!([limit]);
        }
        // The engine holds a name once, so it decides between two creates of
        // the instance's label that drydockd's hold did not order.
        let name = format!("drydock-{}", &kit::digest(&format!("{}\0{}", self.name, r.holder()))[..40]);
        let mut url = self.url(&["containers", "create"])?;
        url.query_pairs_mut().append_pair("name", &name).append_pair("platform", &r.prepared.platform.to_string());
        let response =
            self.api.send(Method::POST, url.clone(), Body::json(&body)?, c, true, &[]).await.map_err(ProvisionFailure::creating)?;
        if response.status() == reqwest::StatusCode::CONFLICT {
            let found = match self.container(&name, c).await {
                Ok(container) => self.inspected(container, c).await,
                Err(e) => Err(e),
            };
            let going = || ProtocolError::unavailable(format!("container {name} is being removed"), None);
            let found = found.map_err(|e| match e {
                // Its removal ended since.
                ProtocolError::NotFound { .. } => going(),
                e => e.context("taking up the container the name holds"),
            })?;
            if !r.names(&found) {
                return Err(refused(format!("container {name} does not carry label {}", r.label)).into());
            }
            if !found.live() {
                return Err(going().into());
            }
            // Its maker may have ended before its start, so nothing else would start it.
            if found.vendor.as_ref().is_some_and(|v| v.state == "created") {
                // A maker refuses, unstarted, a container the engine did not give its limits.
                let held = found.resources.as_ref();
                let swapless = info.swap_limit != Some(true) || held.and_then(|r| r.swap_limit_bytes) == Some(0);
                let given = found.devices.iter().map(|d| (&d.name, d.memory_bytes)).eq(r.devices.iter().map(|d| (&d.name, d.memory_bytes)));
                if found.granted_size.as_ref() != Some(&r.size)
                    || held.and_then(|r| r.cpu_shares) != self.settings.cpu_shares
                    || !swapless
                    || !given
                {
                    let reason = format!("container {name} was made and never started, without the limits and devices asked for");
                    return Err(ProvisionFailure::made(refused(reason), &self.name, &found.id));
                }
                return self.started(&found.id, c).await.map(Provisioned::Existing);
            }
            return Ok(Provisioned::Existing(found));
        }
        let made: Made = self.api.answer(&operation(&Method::POST, &url), &response).map_err(ProvisionFailure::creating)?;
        let left = |e: ProtocolError, doing: &str| ProvisionFailure::made(e.context(doing), &self.name, &made.id);
        // The engine discards a limit it cannot apply and warns.
        if let Some(warnings) = made.warnings.filter(|w| !w.is_empty()) {
            return Err(left(refused(format!("Docker Engine warned: {}", warnings.join("; "))), "creating the container"));
        }
        self.started(&made.id, c).await.map(Provisioned::Created)
    }
    /// Every container, stopped ones included; on a shared account only those
    /// carrying this instance's label, by the engine's own filter. The size
    /// of one of drydock's is read once, from its inspect: until that
    /// succeeds the row states none.
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        let mut url = self.url(&["containers", "json"])?;
        url.query_pairs_mut().append_pair("all", "1");
        if self.ownership == Ownership::SharedAccount {
            let filters = json!({"label": [format!("{OWNER_TAG}={}", self.name)]});
            url.query_pairs_mut().append_pair("filters", &filters.to_string());
        }
        let rows: Vec<Row> = self.api.get(url, c).await?;
        let mut sizes = {
            let mut known = self.sizes.lock().unwrap_or_else(PoisonError::into_inner);
            known.retain(|id, _| rows.iter().any(|v| *v.id == **id));
            known.clone()
        };
        let made = |v: &Row| v.labels.as_ref().is_some_and(|l| l.contains_key(LABEL_TAG));
        let unread: Vec<String> = rows.iter().filter(|v| made(v) && !sizes.contains_key(&*v.id)).map(|v| v.id.to_string()).collect();
        let reads = unread.into_iter().map(|id| async move {
            let read = self.container(&id, c).await;
            (id, read)
        });
        let mut removed = Vec::new();
        for (id, read) in futures::stream::iter(reads).buffered(INSPECTS).collect::<Vec<_>>().await {
            match read {
                Ok(container) => sizes.extend(container.host_config.and_then(|h| h.size()).map(|size| (id, size))),
                // Removed since it was listed.
                Err(ProtocolError::NotFound { .. }) => removed.push(id),
                Err(error) => tracing::warn!(provider = %self.name, environment_id = %id, %error, "a container's size could not be read"),
            }
        }
        self.sizes.lock().unwrap_or_else(PoisonError::into_inner).extend(sizes.clone());
        let mut environments = Vec::with_capacity(rows.len());
        for v in rows.into_iter().filter(|v| !removed.iter().any(|id| **id == *v.id)) {
            let platform = self.image_platform(v.image_id.as_deref(), c).await?;
            let network = v.host_config.and_then(|h| h.network_mode);
            let size = sizes.remove(&*v.id);
            environments.push(self.environment(v.id.into(), v.state.into(), v.labels, network, platform, size));
        }
        Ok(environments)
    }
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        self.inspected(self.container(id, c).await?, c).await
    }
    /// Removes a running container too, with its anonymous volumes: named
    /// volumes and bound paths stay.
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        let mut url = self.container_url(id, &[])?;
        url.query_pairs_mut().append_pair("force", "1").append_pair("v", "1");
        self.api.call::<IgnoredAny>(Method::DELETE, url, Body::None, c).await.map(drop)
    }
    async fn reach(&self, id: &str, _: &Credentials) -> Result<Reach> {
        Ok(Reach::relay(&self.name, id))
    }
    /// A process running the agent's bridge through exec, its stdin and
    /// stdout carried over the connection the engine takes over.
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
        let exec = self.exec_create(id, &[AGENT.into(), "--bridge".into()], BTreeMap::new(), true, "0", c).await?;
        Ok(multiplexed(ENGINE, self.exec_start(&exec).await?))
    }
}

/// The engine's container events; on a shared account those of this
/// instance's containers.
#[async_trait]
impl VendorFeed for DockerEngine {
    async fn open(&self, _: &Credentials) -> Result<ByteStream> {
        let mut filters = json!({"type": ["container"], "event": FOLLOWED});
        if self.ownership == Ownership::SharedAccount {
            filters["label"] = json!([format!("{OWNER_TAG}={}", self.name)]);
        }
        let mut url = self.url(&["events"])?;
        url.query_pairs_mut().append_pair("filters", &filters.to_string());
        self.stream(url).await
    }
}
/// The state each event leaves a container in, as the engine's own name.
#[async_trait]
impl VendorEvents for DockerEngine {
    async fn event(&self, delivery: VendorDelivery) -> Result<Vec<VendorObservation>> {
        let event: EngineEvent = serde_json::from_value(delivery.body).map_err(|_| ENGINE.incomplete("event"))?;
        let state = match event.action.as_str() {
            "create" => "created",
            "start" | "unpause" => "running",
            "pause" => "paused",
            "die" => "exited",
            "destroy" => "destroyed",
            _ => return Ok(vec![]),
        };
        let mut tags = event.actor.attributes.unwrap_or_default();
        let code = tags.remove("exitCode");
        // The engine's own words, beside the labels.
        for word in ["image", "name", "execDuration"] {
            tags.remove(word);
        }
        let reason = code.filter(|_| state == "exited").map(|code| format!("ExitCode {code}"));
        Ok(vec![VendorObservation {
            id: event.actor.id.into(),
            // The engine does not say who destroyed it.
            state: Some(if state == "destroyed" { Observation::Gone { cause: None } } else { kit::observe(STATES, state) }),
            vendor: VendorState { state: state.into(), reason, tags: Some(tags) },
            timestamp: event.time_nano.map(|at| chrono::DateTime::from_timestamp_nanos(at).into()),
        }])
    }
}

impl DockerEngine {
    /// The engine's exec takes an argv, env and user; its output is read until
    /// the process ends or `exec_seconds` pass, then its exit code is read. A
    /// process given `input` on its stdin is an upload, with `upload_seconds`,
    /// and its stderr is not read.
    async fn run_as(
        &self,
        id: &str,
        argv: &[String],
        env: BTreeMap<&str, String>,
        user: &str,
        input: Option<&Content>,
        c: &Credentials,
    ) -> Result<GuestOutput> {
        let exec = self.exec_create(id, argv, env, input.is_some(), user, c).await?;
        let deadline = Duration::from_secs(if input.is_some() { self.settings.upload_seconds } else { self.settings.exec_seconds });
        let mut output = GuestOutput::default();
        let read = async {
            let (from, mut to) = tokio::io::split(self.exec_start(&exec).await?);
            let write = async {
                let mut pieces = input.cloned().unwrap_or_default().stream();
                while let Some(piece) = pieces.next().await {
                    // A process that ends without reading it all says why by its exit.
                    if to.write_all(&piece?).await.is_err() {
                        break;
                    }
                }
                let _ = to.flush().await;
                std::future::pending().await
            };
            let read = tokio::select! {
                read = read_output(from, &mut output.chunks) => read,
                unread = write => unread,
            };
            read.map_err(|error| ProtocolError::Unavailable {
                reason: "Docker Engine exec stream failed".into(),
                retry_after: None,
                provider_error: Some(error.to_string()),
            })
        };
        if tokio::time::timeout(deadline, read).await.ok().transpose()?.is_none() {
            output.timed_out = true;
            output.note = Some("Docker Engine has no exec timeout: the command may still be running".into());
            return Ok(output);
        }
        // The engine may close the stream a moment before it records the exit.
        for _ in 0..EXIT_POLLS {
            let state: ExecState = self.api.get(self.url(&["exec", &exec, "json"])?, c).await?;
            if !state.running {
                output.exit = state.exit_code.map(|code| i32::try_from(code).unwrap_or(-1));
                return Ok(output);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        output.note = Some("Docker Engine still states the command running after its output ended".into());
        Ok(output)
    }
}

#[async_trait]
impl Guest for DockerEngine {
    fn vendor(&self) -> Vendor {
        ENGINE
    }
    async fn run(&self, id: &str, script: &str, env: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        self.run_argv(id, &["sh".into(), "-c".into(), script.into()], env, c).await
    }
    async fn run_argv(&self, id: &str, argv: &[String], env: BTreeMap<&str, String>, c: &Credentials) -> Result<GuestOutput> {
        self.run_as(id, argv, env, "0", None, c).await
    }
}
#[async_trait]
impl Exec for DockerEngine {
    async fn exec(&self, id: &str, r: ExecRequest, c: &Credentials) -> Result<ByteStream> {
        let user = r.user.map_or_else(|| "0".to_owned(), String::from);
        Ok(self.run_as(id, &r.command, BTreeMap::new(), &user, None, c).await?.success(ENGINE)?.into_stream())
    }
}

/// The archive call makes no directories, so the file's directory is made
/// through exec first; the file goes in a tar holding it alone, owned by root.
/// The archive call writes underneath a tmpfs, which only the container's
/// processes see: a file for the reserved space goes through exec.
#[async_trait]
impl GuestFiles for DockerEngine {
    async fn put(&self, id: &str, file: GuestFile, content: Content, c: &Credentials) -> Result<()> {
        let path = std::path::Path::new(&file.path);
        if !path.is_absolute() {
            return Err(refused(format!("Docker Engine puts files at absolute paths only, not {}", file.path)));
        }
        let (Some(parent), Some(name)) = (path.parent().and_then(|p| p.to_str()), path.file_name()) else {
            return Err(refused(format!("{} names no file", file.path)));
        };
        let made = self.run_argv(id, &["sh", "-c", DIRECTORY, "sh", parent].map(str::to_owned), BTreeMap::new(), c).await?;
        let made = made.success(ENGINE)?.stdout();
        if std::path::Path::new(String::from_utf8_lossy(&made).trim_end_matches('\n')).starts_with(ReservedSpace::PATH) {
            let (mode, size) = (format!("{:o}", file.mode), content.length().to_string());
            let receive = ["sh", "-c", RECEIVE, "sh", &file.path, &mode, &size].map(str::to_owned);
            let received = self.run_as(id, &receive, BTreeMap::new(), "0", Some(&content), c).await?;
            if received.exit == Some(NO_SPACE) {
                let reason = format!("{} does not fit in the space left at {}", file.path, ReservedSpace::PATH);
                return Err(ProtocolError::StorageFull { reason });
            }
            return received.success(ENGINE).map(drop);
        }
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        let archive = kit::tar::of_file(header, name, file.mode, content)?;
        let mut url = self.container_url(id, &["archive"])?;
        url.query_pairs_mut().append_pair("path", parent);
        let deadline = Duration::from_secs(self.settings.upload_seconds);
        let body = Body::Content(archive, "application/x-tar");
        self.api.call_within::<IgnoredAny>(Method::PUT, url, body, c, deadline).await.map(drop)
    }
}

/// The engine's own stop and start. The container runs nothing but the `sleep`
/// it was made with, so a start runs none of what ran in it before: drydockd
/// puts the agent back, and the agent starts no service again.
#[async_trait]
impl SuspendResume for DockerEngine {
    async fn suspend(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        self.switch(id, "stop", c).await?;
        Ok(ResumeToken { token: Secret::new(id) })
    }
    async fn resume(&self, id: &str, _: ResumeToken, c: &Credentials) -> Result<()> {
        self.switch(id, "start", c).await
    }
}

#[async_trait]
impl Journal for DockerEngine {
    async fn oomd_kill(&self, ended: &EndedUnit, _: &Credentials) -> Result<Option<String>> {
        journal::read(self.journalctl.as_deref(), ended).await
    }
}

/// The machine as the engine states it, with the sizes of drydock's
/// containers as in use, and the engine's count of running containers, all of
/// them. The engine admits nothing on it: drydockd does.
#[async_trait]
impl QuotaOperation for DockerEngine {
    async fn quota(&self, c: &Credentials) -> Result<Quota> {
        let info = self.info(c).await?;
        let Some(limit_bytes) = info.memory_total.filter(|n| *n > 0) else {
            return Err(ProtocolError::unavailable("Docker Engine's /info states no MemTotal", None));
        };
        Ok(Quota {
            concurrency_in_use: info.containers_running,
            machine_memory: Some(MachineMemory { limit_bytes, whole: false }),
            ..Quota::granted(&self.list(c).await?, info.cpus, Some(limit_bytes))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An engine with one container, whose processes run here for real. The
    /// container's reserved space is `reserved` in this folder, and what the
    /// archive call puts there lands in `underneath`, as beneath a tmpfs.
    #[cfg(unix)]
    struct StandIn {
        dir: tempfile::TempDir,
        execs: Mutex<Vec<(serde_json::Value, Option<i32>)>>,
        full: Mutex<bool>,
    }
    #[cfg(unix)]
    impl StandIn {
        async fn start() -> (Arc<Self>, Arc<dyn Provider>) {
            let dir = tempfile::tempdir().unwrap();
            for name in ["reserved", "underneath"] {
                std::fs::create_dir(dir.path().join(name)).unwrap();
            }
            let socket = dir.path().join("engine.sock");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let container = Arc::new(Self { dir, execs: Mutex::default(), full: Mutex::default() });
            let answering = container.clone();
            let app = axum::Router::new().fallback(move |request: axum::extract::Request| answering.clone().answer(request));
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let config = ProviderConfiguration {
                module: "docker_engine".into(),
                settings: serde_json::from_value(json!({"endpoint": format!("unix://{}", socket.display())})).unwrap(),
                ..Default::default()
            };
            let http = Arc::new(Endpoint::new(ENGINE, "unix:///nonexistent", None).unwrap());
            let engine = DockerEngineModule::default().configure("engine", &config, http).await.unwrap();
            (container, engine)
        }
        fn path(&self, name: &str) -> PathBuf {
            // Resolved, as `pwd -P` says it.
            self.dir.path().canonicalize().unwrap().join(name)
        }
        async fn answer(self: Arc<Self>, mut request: axum::extract::Request) -> axum::response::Response {
            use axum::{http::StatusCode, response::IntoResponse};
            let route = request.uri().path().trim_start_matches("/v1.44/").to_owned();
            let upgrade = request.headers().contains_key("upgrade").then(|| hyper::upgrade::on(&mut request));
            let query = request.uri().query().unwrap_or_default().to_owned();
            let body = axum::body::to_bytes(request.into_body(), 1 << 20).await.unwrap();
            match route.split('/').collect::<Vec<_>>()[..] {
                ["containers", "c", "exec"] => {
                    let mut execs = self.execs.lock().unwrap();
                    execs.push((serde_json::from_slice(&body).unwrap(), None));
                    axum::Json(json!({"Id": (execs.len() - 1).to_string()})).into_response()
                }
                ["exec", n, "start"] => {
                    let n = n.parse().unwrap();
                    tokio::spawn(async move {
                        self.run(n, hyper_util::rt::TokioIo::new(upgrade.unwrap().await.unwrap())).await;
                    });
                    (StatusCode::SWITCHING_PROTOCOLS, [("connection", "upgrade"), ("upgrade", "tcp")]).into_response()
                }
                ["exec", n, "json"] => {
                    let exit = self.execs.lock().unwrap()[n.parse::<usize>().unwrap()].1;
                    axum::Json(json!({"Running": exit.is_none(), "ExitCode": exit})).into_response()
                }
                ["containers", "c", "archive"] => {
                    let at = url::form_urlencoded::parse(query.as_bytes()).find(|(name, _)| name == "path").unwrap().1.into_owned();
                    let at = if at.starts_with(ReservedSpace::PATH) { self.path("underneath") } else { at.into() };
                    tar::Archive::new(&body[..]).unpack(at).unwrap();
                    StatusCode::OK.into_response()
                }
                _ => panic!("the engine was asked {route}"),
            }
        }
        /// Runs an exec's process, its output framed as the engine frames it.
        async fn run(&self, n: usize, stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static) {
            use std::process::Stdio;
            let asked = self.execs.lock().unwrap()[n].0.clone();
            let reserved = self.path("reserved").to_str().unwrap().to_owned();
            let argv: Vec<String> =
                asked["Cmd"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().replace(ReservedSpace::PATH, &reserved)).collect();
            let full = *self.full.lock().unwrap();
            let argv: Vec<String> =
                argv.into_iter().map(|a| if full { a.replace("cat > \"$part\"", "cat > /dev/full") } else { a }).collect();
            let mut process = tokio::process::Command::new(&argv[0])
                .args(&argv[1..])
                .stdin(if asked["AttachStdin"] == true { Stdio::piped() } else { Stdio::null() })
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let (mut from, mut to) = tokio::io::split(stream);
            let input = process.stdin.take();
            let feeding = tokio::spawn({
                let (mut sent, mut input) = (vec![0; 1 << 16], input);
                async move {
                    while let Some(input) = &mut input {
                        match from.read(&mut sent).await {
                            Ok(read @ 1..) if input.write_all(&sent[..read]).await.is_ok() => {}
                            _ => break,
                        }
                    }
                }
            });
            let ended = process.wait_with_output().await.unwrap();
            feeding.abort();
            let said = String::from_utf8(ended.stdout).unwrap().replace(&reserved, ReservedSpace::PATH);
            self.execs.lock().unwrap()[n].1 = ended.status.code();
            to.write_all(&[&[1, 0, 0, 0][..], &(said.len() as u32).to_be_bytes(), said.as_bytes()].concat()).await.unwrap();
            to.shutdown().await.unwrap();
        }
    }

    // flotilla-org/flotilla#6042: a file for the reserved space, also by a link to it, is where the
    // container's processes see it, whole and with its mode, replacing one
    // there; one that can't be is refused. Any other goes by the archive call.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_for_the_reserved_space_arrives_in_it() {
        use std::os::unix::fs::PermissionsExt;
        let (container, engine) = StandIn::start().await;
        let put = async |path: &str, mode: u32, bytes: &[u8]| {
            let file = GuestFile { path: path.into(), mode };
            engine.operations().files.unwrap().put("c", file, bytes.to_vec().into(), &Credentials::default()).await
        };
        std::os::unix::fs::symlink(container.path("reserved"), container.path("link")).unwrap();
        let link = container.path("link").join("crew/token");
        let token = container.path("reserved/crew/token");
        let long = vec![0xa5; 300_000];
        for (path, mode, bytes) in [
            (format!("{}/crew/token", ReservedSpace::PATH), 0o600, b"secret\n\0".as_slice()),
            (link.to_str().unwrap().into(), 0o640, &long),
            (format!("{}/crew/token", ReservedSpace::PATH), 0o444, b""),
        ] {
            put(&path, mode, bytes).await.unwrap();
            assert!(std::fs::read(&token).unwrap() == bytes, "{path}");
            assert_eq!(token.metadata().unwrap().permissions().mode() & 0o777, mode);
        }
        assert_eq!(container.path("reserved/crew").read_dir().unwrap().count(), 1, "nothing is left beside it");

        let refused = put(&format!("{}/crew", ReservedSpace::PATH), 0o600, &long).await.unwrap_err();
        assert!(
            matches!(&refused, ProtocolError::CommandFailed { output, .. } if output.expose().contains("is a directory")),
            "{refused:?}"
        );

        // /dev/full takes no byte, as a full tmpfs does, and stands in for the file being written.
        *container.full.lock().unwrap() = cfg!(target_os = "linux");
        if cfg!(target_os = "linux") {
            let refused = put(&format!("{}/crew/other", ReservedSpace::PATH), 0o600, &long).await.unwrap_err();
            assert!(matches!(&refused, ProtocolError::StorageFull { .. }), "{refused:?}");
            assert_eq!(container.path("reserved/crew").read_dir().unwrap().count(), 1, "nothing is left of it");
        }

        let tool = container.path("opt/tool");
        put(tool.to_str().unwrap(), 0o755, b"tool").await.unwrap();
        assert_eq!(std::fs::read(&tool).unwrap(), b"tool");
        assert_eq!(container.path("underneath").read_dir().unwrap().count(), 0);
    }

    // The engine's zero time is a time it does not state.
    #[test]
    fn times() {
        assert!(time(Some("0001-01-01T00:00:00Z")).is_none());
        assert!(time(Some("2026-11-11T21:00:00.123456789Z")).is_some());
    }

    fn info(memory: Option<bool>, cpu: Option<bool>, warnings: &[&str]) -> Info {
        let warnings = Some(warnings.iter().map(|w| w.to_string()).collect());
        Info {
            devices: None,
            cgroup_driver: None,
            memory_limit: memory,
            swap_limit: None,
            cpu_cfs_quota: cpu,
            containers_running: None,
            warnings,
            cpus: None,
            memory_total: None,
            security_options: None,
        }
    }

    // userns or rootless among the security options, each comma-separated, is
    // a remapping engine; options without them are not; no options say nothing.
    #[test]
    fn remapping_is_read_from_security_options() {
        let with = |options: Option<&[&str]>| Info {
            security_options: options.map(|o| o.iter().map(|s| s.to_string()).collect()),
            ..info(None, None, &[])
        };
        assert_eq!(users(with(Some(&["name=seccomp,profile=builtin", "name=userns"]))), Some(Users::Remapped));
        assert_eq!(users(with(Some(&["name=seccomp,profile=builtin", "name=rootless,profile=x"]))), Some(Users::Rootless));
        assert_eq!(users(with(Some(&["name=seccomp,profile=builtin"]))), Some(Users::Same));
        assert_eq!(users(with(None)), None);
    }

    // Only the mounts a container was created with are its mounts: an
    // image's anonymous volume is its own disk, and a tmpfs is no storage.
    #[test]
    fn mounts_are_those_asked_for() {
        let reported: Vec<EngineMount> = serde_json::from_value(json!([
            {"Type": "bind", "Source": "/home/w", "Destination": "/home/w", "RW": true},
            {"Type": "volume", "Name": "cache", "Destination": "/cache", "RW": false},
            {"Type": "volume", "Name": "0123abcd", "Destination": "/var/lib/data", "RW": true},
            {"Type": "tmpfs", "Destination": "/tmp", "RW": true},
        ]))
        .unwrap();
        let asked: Vec<Asked> = serde_json::from_value(json!([{"Target": "/home/w"}, {"Target": "/cache"}, {"Target": "/tmp"}])).unwrap();
        let mounts: Vec<Mount> = mounted(reported, &asked).into_iter().map(|m| m.mount).collect();
        assert_eq!(
            mounts,
            [
                Mount { storage: Storage::HostPath { path: "/home/w".into() }, target: "/home/w".into(), read_only: false },
                Mount { storage: Storage::Volume { name: "cache".into() }, target: "/cache".into(), read_only: true },
            ]
        );
    }

    // The progress stream's error entry is the pull's failure, whatever the status.
    // An image that declares no user is told apart from one whose configuration the engine leaves out.
    #[test]
    fn the_images_user_is_the_containers() {
        let declared = |config: serde_json::Value| {
            let v: Container = serde_json::from_value(json!({"Id": "c", "State": {"Status": "running"}, "Config": config})).unwrap();
            v.config.as_ref().map(Config::image_user)
        };
        assert_eq!(declared(json!({"User": "crew:staff"})).as_deref(), Some("crew:staff"));
        assert_eq!(declared(json!({"User": ""})).as_deref(), Some(""));
        assert_eq!(declared(json!({})).as_deref(), Some(""));
        assert_eq!(declared(json!(null)), None);
    }
    #[test]
    fn a_pull_fails_by_its_error_entry() {
        let failed = b"{\"status\":\"Pulling from library/ubuntu\"}\n{\"errorDetail\":{\"message\":\"manifest unknown\"},\"error\":\"manifest unknown\"}\n";
        assert_eq!(pull_error(failed).as_deref(), Some("manifest unknown"));
        assert_eq!(pull_error(b"{\"status\":\"Digest: sha256:00\"}\n{\"status\":\"Status: Downloaded\"}\n"), None);
    }

    // Deny-all is no network; deny-all with a destination is refused.
    #[test]
    fn egress_is_no_network_or_open() {
        assert_eq!(network_mode(&EgressRequest::Open).unwrap(), None);
        assert_eq!(network_mode(&EgressRequest::DenyAll { direct: vec![] }).unwrap(), Some("none"));
        let destination = serde_json::from_value(json!({"kind": "host", "host": "example.com"})).unwrap();
        assert!(matches!(network_mode(&EgressRequest::DenyAll { direct: vec![destination] }), Err(ProtocolError::Refused { .. })));
    }

    // A size is refused unless /info states both limits enforced, in the engine's words.
    #[test]
    fn limits_the_engine_does_not_state_refuse_a_size() {
        let reason = unenforced(&info(Some(false), None, &["WARNING: No memory limit support"])).unwrap();
        assert_eq!(
            reason,
            "Docker Engine cannot enforce this size: its /info states MemoryLimit false, no CpuCfsQuota; WARNING: No memory limit support"
        );
        assert_eq!(unenforced(&info(Some(true), Some(true), &["WARNING: bridge-nf-call-iptables is disabled"])), None);
    }
}
