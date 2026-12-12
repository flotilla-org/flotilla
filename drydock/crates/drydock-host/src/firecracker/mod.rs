//! Firecracker translator: vessels as microVMs on this Linux host, through
//! `/dev/kvm`. Each VM is one transient systemd user unit, Firecracker its
//! main process, started and stopped over D-Bus; its drives, snapshot and
//! record live in a directory of the instance's cache. The guest has no
//! network device: drydockd reaches the agent over vsock, and the guest's
//! only way out is the agent's capture, carried over that same vsock.
//!
//! References: Firecracker's API (`src/firecracker/swagger/firecracker.yaml`),
//! its vsock (`docs/vsock.md`) and snapshot (`docs/snapshotting/`) guides,
//! and systemd's D-Bus API (`org.freedesktop.systemd1(5)`).
mod image;
mod systemd;

use crate::{
    kit::{
        self, GIB, MIB, Vendor,
        api::{Api, Auth, Body},
        endpoint::Endpoint,
        image::{check_prepare, content_name},
    },
    module::*,
};
use async_trait::async_trait;
use drydock_init::{Bind, Config, kernel};
use drydock_protocol::*;
use reqwest::Method;
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use systemd::{Ended, Systemd, Unit};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const FIRECRACKER: Vendor = Vendor("Firecracker");
/// Bumped when the base's layout changes, so bases are made again; and when
/// the init's kernel parameters change, since each base carries the init it
/// was made with and the host's command line must be one it reads.
const BASE_FORMAT: &str = "1";
const RECORD: &str = "record.json";
const API_SOCKET: &str = "api.sock";
const VSOCK_SOCKET: &str = "vsock.sock";
const CONFIG: &str = "firecracker.json";
const WRITABLE: &str = "writable.ext4";
const DATA: &str = "data.ext4";
const SNAPSHOT: &str = "snapshot";
/// Written once a snapshot is whole: the VM is suspended while it exists.
const SNAPSHOT_COMPLETE: &str = "snapshot/complete";
/// The guest's context id; the host end is the Unix socket.
const GUEST_CID: u32 = 3;
/// The drives (base, writable, data), vsock and entropy devices.
const DEVICES: usize = 5;
/// The longest Unix socket path, with its NUL.
const SOCKET_PATH_LIMIT: usize = 108;
/// Capabilities the agent's bounding set leaves out: rebooting is the init's,
/// and the guest kernel loads no modules.
const CAP_SYS_MODULE: u32 = 16;
const CAP_SYS_BOOT: u32 = 22;
const AGENT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
/// How long a new unit's API socket may take to appear.
const API_READY: Duration = Duration::from_secs(10);

pub struct FirecrackerModule;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KernelSetting {
    /// The guest kernel, uncompressed (`vmlinux`), with its `.config` at the
    /// same path plus `.config`.
    path: PathBuf,
    /// Its SHA-256, hex.
    sha256: String,
}

/// `cache`, `firecracker` and `kernel` have no default: they name this host's
/// files.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    /// Where bases, VM drives, snapshots and records live.
    cache: Option<PathBuf>,
    /// The Firecracker executable.
    firecracker: Option<PathBuf>,
    kernel: Option<KernelSetting>,
    /// mke2fs, 1.47.1 or later; a bare name is looked up on PATH.
    mke2fs: PathBuf,
    /// How often drydockd lists VMs.
    poll_seconds: u64,
    /// The agent's vsock port in the guest.
    vsock_port: u32,
    /// The size of each VM's writable drive, over the read-only base.
    writable_bytes: u64,
    /// Memory the unit may use beyond the guest's own: the VMM's.
    memory_overhead_bytes: u64,
    /// The agent's open-file limit.
    nofile: u64,
    /// How long a snapshot may take to write or load.
    snapshot_seconds: u64,
    /// The most an image's layers, the tools image's included, may unpack to.
    unpacked_bytes: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            cache: None,
            firecracker: None,
            kernel: None,
            mke2fs: "mke2fs".into(),
            poll_seconds: 5,
            vsock_port: 1024,
            writable_bytes: 4 * GIB,
            memory_overhead_bytes: 128 * MIB,
            nofile: 1 << 20,
            snapshot_seconds: 300,
            unpacked_bytes: 64 * GIB,
        }
    }
}

fn settings_error(reason: impl std::fmt::Display) -> ProtocolError {
    refused(format!(
        "invalid Firecracker settings ({reason}); for example settings = {{ cache = \"/srv/scratch/drydock\", firecracker = \"/usr/local/bin/firecracker\", kernel = {{ path = \"/srv/kernels/vmlinux\", sha256 = \"…\" }} }}"
    ))
}

/// The kernel the settings name: its digest checked, its `.config` holding
/// every option drydock requires built in. Its identity is its release and
/// digest.
async fn check_kernel(setting: &KernelSetting) -> Result<String> {
    let config_path = PathBuf::from(format!("{}.config", setting.path.display()));
    let config = tokio::fs::read_to_string(&config_path)
        .await
        .map_err(|e| refused(format!("cannot read the kernel's configuration {}: {e}", config_path.display())))?;
    let missing = kernel::missing(&config);
    if !missing.is_empty() {
        return Err(refused(format!(
            "the kernel configuration {} does not build in {}, which drydock's guest needs (crates/drydock-init/kernel/drydock.config)",
            config_path.display(),
            missing.join(", ")
        )));
    }
    let path = setting.path.clone();
    let digest = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        let mut file = std::fs::File::open(&path)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 1 << 20];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                return Ok(format!("{:x}", hasher.finalize()));
            }
            hasher.update(&buffer[..read]);
        }
    })
    .await
    .map_err(|e| refused(format!("hashing the kernel stopped: {e}")))?
    .map_err(|e| refused(format!("cannot read the kernel {}: {e}", setting.path.display())))?;
    let expected = setting.sha256.trim_start_matches("sha256:").to_ascii_lowercase();
    if digest != expected {
        return Err(refused(format!(
            "the kernel {} has digest sha256:{digest}, not the sha256:{expected} its settings name",
            setting.path.display()
        )));
    }
    let release = kernel::release(&config).unwrap_or("unknown release");
    Ok(format!("{release} sha256:{digest}"))
}

#[async_trait]
impl Module for FirecrackerModule {
    fn version(&self) -> &str {
        env!("CARGO_PKG_VERSION")
    }
    fn smallest_size(&self) -> Size {
        Size { cpus: 1.0, memory_bytes: 128 * MIB, disk_bytes: Some(64 * MIB) }
    }
    async fn configure(&self, name: &str, config: &ProviderConfiguration, http: Arc<dyn HttpClient>) -> Result<Arc<dyn Provider>> {
        let settings: Settings = serde_json::from_value(json!(config.settings)).map_err(settings_error)?;
        let (Some(cache), Some(firecracker), Some(kernel_setting)) = (&settings.cache, &settings.firecracker, &settings.kernel) else {
            return Err(settings_error("cache, firecracker and kernel are required"));
        };
        if ![cache, firecracker, &kernel_setting.path].iter().all(|p| p.is_absolute()) {
            return Err(settings_error("cache, firecracker and the kernel's path must be absolute"));
        }
        if [settings.poll_seconds, settings.writable_bytes, settings.nofile, settings.snapshot_seconds, settings.unpacked_bytes]
            .contains(&0)
        {
            return Err(settings_error("poll_seconds, writable_bytes, nofile, snapshot_seconds and unpacked_bytes must be positive"));
        }
        if !settings.writable_bytes.is_multiple_of(MIB) {
            return Err(settings_error("writable_bytes must be whole MiB"));
        }
        // The longest socket path a VM has.
        let longest = cache.join("vms").join("fc-000000000000").join(VSOCK_SOCKET);
        if longest.as_os_str().len() >= SOCKET_PATH_LIMIT {
            return Err(settings_error(format!("the cache path is too long for the VMs' sockets ({})", longest.display())));
        }
        let kernel_identity = check_kernel(kernel_setting).await?;
        for directory in ["bases", "vms", "work", "quarantine"] {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(cache.join(directory))
                .map_err(|e| refused(format!("cannot make {}: {e}", cache.join(directory).display())))?;
        }
        let provider = Firecracker {
            name: name.to_owned(),
            units: format!("drydock-fc-{}", &kit::digest(&cache.to_string_lossy())[..8]),
            cache: cache.clone(),
            firecracker: firecracker.clone(),
            kernel: kernel_setting.path.clone(),
            kernel_identity,
            settings,
            http,
            systemd: tokio::sync::OnceCell::new(),
            holds: Mutex::new(HashMap::new()),
            readiness: Mutex::new(Readiness::Unknown { reason: "the host has not been checked yet".into() }),
        };
        provider.readopt().await;
        Ok(Arc::new(provider))
    }
}

/// What a VM was made with, kept beside its drives.
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    label: String,
    size: Size,
    platform: Platform,
    prepared: String,
    kernel: String,
}

pub struct Firecracker {
    name: String,
    /// The start of every unit name of this cache's VMs.
    units: String,
    cache: PathBuf,
    firecracker: PathBuf,
    kernel: PathBuf,
    kernel_identity: String,
    settings: Settings,
    http: Arc<dyn HttpClient>,
    systemd: tokio::sync::OnceCell<Systemd>,
    /// One lock per VM id and per base: a label is made once, a VM's
    /// suspend, resume, pause and destroy never interleave, and a base is
    /// built once; one VM's slow stop holds up no other. Reads take none.
    holds: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    readiness: Mutex<Readiness>,
}

fn platform() -> Platform {
    Platform::new("linux", "amd64")
}
fn unavailable(reason: impl Into<String>) -> ProtocolError {
    ProtocolError::Unavailable { reason: reason.into(), retry_after: None, provider_error: None }
}
fn io_failure(doing: impl std::fmt::Display) -> impl FnOnce(std::io::Error) -> ProtocolError {
    move |e| ProtocolError::Internal { reason: format!("Firecracker module: {doing}"), provider_error: e.to_string() }
}
/// An id is `fc-` and 12 lowercase hex digits, never a path.
fn valid_id(id: &str) -> bool {
    id.strip_prefix("fc-").is_some_and(|hex| hex.len() == 12 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}
fn environment_id(label: &str) -> String {
    format!("fc-{}", &kit::digest(label)[..12])
}
/// Whether a Unix socket has a listener: false while its file is missing or
/// nothing accepts on it (refused), as before Firecracker binds its API.
/// Any other failure counts as bound, for the call through it to report.
async fn api_bound(socket: &Path) -> bool {
    match tokio::net::UnixStream::connect(socket).await {
        Ok(_) => true,
        Err(e) => !matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused),
    }
}

/// A VM whose state could not be read.
fn unknown(provider: &str, id: &str, record: Record, error: ProtocolError) -> Environment {
    Environment {
        id: id.to_owned(),
        provider: provider.to_owned(),
        label: Some(record.label),
        state: Observation::Unknown { reason: UnknownReason::ProviderApiError },
        granted_size: Some(record.size),
        egress: Enforcement::Advisory,
        platform: Some(record.platform),
        egress_measured: false,
        egress_policy: None,
        timestamp: None,
        vendor: Some(VendorState {
            state: "unreadable".into(),
            reason: Some(error.to_string()),
            tags: Some(BTreeMap::from([("kernel".to_owned(), record.kernel)])),
        }),
        mounts: None,
    }
}
fn not_found() -> ProtocolError {
    ProtocolError::not_found("unknown Firecracker VM")
}

/// How a VM's unit ended, as drydock's cause: the manager's OOM kill, or
/// Firecracker's exit code 12, is the host out of memory; a clean exit is
/// the guest's own reboot (the init's shutdown); a signal is reported as
/// 128 and the signal.
fn gone_cause(ended: &Ended) -> GoneCause {
    match (ended.result.as_str(), ended.code, ended.status) {
        ("oom-kill", _, _) | (_, 1, 12) => GoneCause::HostOutOfMemory,
        (_, 1, 0) => GoneCause::GuestPoweredOff,
        (_, 1, code) => GoneCause::VmmExited { code },
        (_, 2 | 3, signal) => GoneCause::VmmExited { code: 128 + signal },
        _ => GoneCause::VmmExited { code: ended.status },
    }
}

/// Firecracker's answers, only the fields read.
#[derive(Deserialize)]
struct InstanceInfo {
    state: String,
}
#[derive(Deserialize)]
struct VmConfig {
    #[serde(rename = "network-interfaces", default)]
    network_interfaces: Vec<IgnoredAny>,
}

impl Firecracker {
    /// The lock for one VM or base, held until the guard drops. Entries stay:
    /// one per VM or base this process has changed.
    async fn hold(&self, key: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = self.holds.lock().unwrap_or_else(PoisonError::into_inner).entry(key.to_owned()).or_default().clone();
        lock.lock_owned().await
    }
    fn dir(&self, id: &str) -> PathBuf {
        self.cache.join("vms").join(id)
    }
    fn unit(&self, id: &str) -> String {
        format!("{}-{id}.service", self.units)
    }
    async fn systemd(&self) -> Result<&Systemd> {
        self.systemd.get_or_try_init(Systemd::connect).await.map_err(unavailable)
    }
    /// The VM's own API, at its socket.
    fn api(&self, id: &str) -> Result<Api> {
        let endpoint = Arc::new(Endpoint::new(FIRECRACKER, &format!("unix://{}", self.dir(id).join(API_SOCKET).display()), None)?);
        Ok(Api::over(FIRECRACKER, endpoint.base().clone(), Auth::None, endpoint))
    }
    async fn vm_call(&self, id: &str, method: Method, path: &[&str], body: Body, deadline: Option<Duration>) -> Result<()> {
        let api = self.api(id)?;
        let url = api.url(path)?;
        let c = Credentials::default();
        match deadline {
            Some(deadline) => api.call_within::<IgnoredAny>(method, url, body, &c, deadline).await.map(drop),
            None => api.call::<IgnoredAny>(method, url, body, &c).await.map(drop),
        }
    }
    async fn record(&self, id: &str) -> Result<Record> {
        match tokio::fs::read(self.dir(id).join(RECORD)).await {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| ProtocolError::Internal {
                reason: format!("the record of {id} cannot be read"),
                provider_error: e.to_string(),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(not_found()),
            Err(e) => Err(io_failure(format!("reading the record of {id}"))(e)),
        }
    }
    fn suspended(&self, id: &str) -> bool {
        self.dir(id).join(SNAPSHOT_COMPLETE).exists()
    }
    fn snapshot_seconds(&self) -> Duration {
        Duration::from_secs(self.settings.snapshot_seconds)
    }

    /// After a restart, VMs are found again from the cache, each against the
    /// unit list. A directory whose record cannot be read is moved to
    /// `quarantine`; a unit of this cache with no directory is named in the
    /// log and left alone.
    async fn readopt(&self) {
        let Ok(mut entries) = tokio::fs::read_dir(self.cache.join("vms")).await else { return };
        let mut placed = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if valid_id(&name) && self.record(&name).await.is_ok() {
                placed.push(name);
                continue;
            }
            let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S");
            let to = self.cache.join("quarantine").join(format!("{name}-{stamp}"));
            match tokio::fs::rename(entry.path(), &to).await {
                Ok(()) => {
                    tracing::warn!(from = %entry.path().display(), to = %to.display(), "quarantined a Firecracker VM directory drydock cannot place")
                }
                Err(error) => tracing::warn!(path = %entry.path().display(), %error, "cannot quarantine a Firecracker VM directory"),
            }
        }
        let Ok(systemd) = self.systemd().await else { return };
        if let Ok(units) = systemd.units(&format!("{}-*.service", self.units)).await {
            for unit in units.keys().filter(|unit| !placed.iter().any(|id| self.unit(id) == **unit)) {
                tracing::warn!(%unit, "a Firecracker unit of this cache has no VM directory; it is left running for the operator");
            }
        }
    }

    /// One VM as its unit, its VMM and its directory state it.
    async fn environment(&self, id: &str, record: Record, unit: Option<&Unit>) -> Result<Environment> {
        let mut words = Vec::new();
        let mut egress = (Enforcement::Advisory, None);
        let (vendor_state, state) = match unit {
            _ if self.suspended(id) && unit.is_none_or(|u| u.active != "active" || u.sub != "running") => {
                ("suspended".to_owned(), kit::stopped(StopCause::SuspendedByRequest))
            }
            None => ("no unit".to_owned(), Observation::Gone { cause: None }),
            Some(unit) => {
                let vendor = format!("{}/{}", unit.active, unit.sub);
                let state = match (unit.active.as_str(), unit.sub.as_str()) {
                    // Firecracker binds its API socket a moment after the unit
                    // starts: until then the VM is starting, not failing.
                    ("active", "running") if !api_bound(&self.dir(id).join(API_SOCKET)).await => kit::starting(),
                    ("active", "running") => {
                        let api = self.api(id)?;
                        let c = Credentials::default();
                        let info = match api.url(&[""]) {
                            Ok(url) => api.get::<InstanceInfo>(url, &c).await,
                            Err(error) => Err(error),
                        };
                        match info {
                            Ok(info) => {
                                words.push(format!("Firecracker {}", info.state));
                                // The VMM's own statement of the VM's devices.
                                if let Ok(url) = api.url(&["vm", "config"])
                                    && let Ok(config) = api.get::<VmConfig>(url, &c).await
                                    && config.network_interfaces.is_empty()
                                {
                                    egress = (Enforcement::Enforced, Some("no-network-device".to_owned()));
                                }
                                match info.state.as_str() {
                                    "Running" => Observation::Running,
                                    "Paused" => kit::stopped(StopCause::PausedByRequest),
                                    _ => kit::starting(),
                                }
                            }
                            Err(error) => {
                                words.push(error.to_string());
                                Observation::Unknown { reason: UnknownReason::ProviderApiError }
                            }
                        }
                    }
                    ("activating" | "reloading", _) => kit::starting(),
                    ("deactivating", _) => kit::stopping(),
                    _ => match self.ended(unit).await {
                        Ok(ended) => {
                            words.push(ended.words());
                            Observation::Gone { cause: Some(gone_cause(&ended)) }
                        }
                        // The unit has ended; how is unknown until the manager answers.
                        Err(error) => {
                            words.push(error.to_string());
                            Observation::Unknown { reason: UnknownReason::ProviderApiError }
                        }
                    },
                };
                (vendor, state)
            }
        };
        Ok(Environment {
            id: id.to_owned(),
            provider: self.name.clone(),
            label: Some(record.label),
            state,
            granted_size: Some(record.size),
            egress: egress.0,
            platform: Some(record.platform),
            egress_measured: false,
            egress_policy: egress.1,
            timestamp: None,
            vendor: Some(VendorState {
                state: vendor_state,
                reason: (!words.is_empty()).then(|| words.join("; ")),
                // The kernel the VM booted: the host's fact, per VM.
                tags: Some(BTreeMap::from([("kernel".to_owned(), record.kernel)])),
            }),
            mounts: None,
        })
    }

    async fn ended(&self, unit: &Unit) -> Result<Ended> {
        self.systemd().await?.ended(unit).await
    }
    async fn units(&self) -> Result<BTreeMap<String, Unit>> {
        self.systemd().await?.units(&format!("{}-*.service", self.units)).await
    }
    async fn find(&self, id: &str) -> Result<Environment> {
        if !valid_id(id) {
            return Err(not_found());
        }
        let record = self.record(id).await?;
        let units = self.units().await?;
        self.environment(id, record, units.get(&self.unit(id))).await
    }

    /// The guest's init configuration and Firecracker's for one VM.
    fn vm_config(&self, id: &str, base: &Path, size: &Size) -> Result<serde_json::Value> {
        let dir = self.dir(id);
        let guest = Config {
            hostname: id.to_owned(),
            vsock_port: self.settings.vsock_port,
            upper: "/dev/vdb".into(),
            data: "/dev/vdc".into(),
            binds: vec![
                Bind { source: "home".into(), target: "/home".into() },
                Bind { source: "workspace".into(), target: "/workspace".into() },
            ],
            path: AGENT_PATH.into(),
            nofile: self.settings.nofile,
            capabilities: !((1 << CAP_SYS_MODULE) | (1 << CAP_SYS_BOOT)),
        };
        let boot_args = guest.command_line(DEVICES).map_err(|e| refused(format!("the guest's kernel command line: {e}")))?;
        // Drives after the root take vdb, vdc, … in this order.
        Ok(json!({
            "boot-source": {"kernel_image_path": self.kernel, "boot_args": boot_args},
            "drives": [
                {"drive_id": "base", "path_on_host": base, "is_root_device": true, "is_read_only": true},
                {"drive_id": "writable", "path_on_host": dir.join(WRITABLE), "is_root_device": false, "is_read_only": false},
                {"drive_id": "data", "path_on_host": dir.join(DATA), "is_root_device": false, "is_read_only": false},
            ],
            // Whole, 1 to 32: provision checked, so the cast is exact.
            "machine-config": {"vcpu_count": size.cpus as u64, "mem_size_mib": size.memory_bytes / MIB, "smt": false},
            "vsock": {"guest_cid": GUEST_CID, "uds_path": dir.join(VSOCK_SOCKET)},
            "entropy": {},
            "network-interfaces": [],
        }))
    }
    /// Starts the VM's unit: Firecracker booting `config`, or waiting for a
    /// snapshot load when there is none. Held to the size plus the VMM's overhead.
    async fn start_unit(&self, id: &str, size: &Size, config: Option<&Path>) -> Result<()> {
        // Firecracker reads the kernel at each boot and restore: it must still
        // be the one configure checked, which every row reports.
        let kernel = self.settings.kernel.as_ref().expect("configure requires a kernel");
        if check_kernel(kernel).await? != self.kernel_identity {
            return Err(refused(format!(
                "the kernel configuration beside {} changed since this instance was configured",
                kernel.path.display()
            )));
        }
        let dir = self.dir(id);
        for socket in [API_SOCKET, VSOCK_SOCKET] {
            let _ = tokio::fs::remove_file(dir.join(socket)).await;
        }
        let mut argv = vec![
            self.firecracker.to_string_lossy().into_owned(),
            "--api-sock".into(),
            dir.join(API_SOCKET).to_string_lossy().into_owned(),
            "--id".into(),
            id.to_owned(),
        ];
        if let Some(config) = config {
            argv.extend(["--config-file".into(), config.to_string_lossy().into_owned()]);
        }
        let memory = size.memory_bytes + self.settings.memory_overhead_bytes;
        // Whole CPUs (provision checked), a second of CPU time each per second.
        let quota = size.cpus as u64 * 1_000_000;
        let description = format!("drydock Firecracker VM {id} of {}", self.name);
        self.systemd().await?.start(&self.unit(id), &description, &argv, memory, quota).await
    }
    async fn api_ready(&self, id: &str) -> Result<()> {
        let socket = self.dir(id).join(API_SOCKET);
        let ready = kit::poll(200, API_READY / 200, || {
            let socket = socket.clone();
            async move { Ok(tokio::net::UnixStream::connect(&socket).await.ok().map(drop)) }
        });
        ready.await?.ok_or_else(|| unavailable(format!("Firecracker's API socket for {id} did not answer within {API_READY:?}")))
    }
    fn token(&self, id: &str) -> ResumeToken {
        ResumeToken { token: Secret::new(format!("firecracker:{}:{id}", self.name)) }
    }

    /// What `refresh_readiness` checks: KVM, the executables, and a systemd
    /// user manager with the memory and CPU controllers delegated to it.
    async fn check_host(&self) -> std::result::Result<(), String> {
        if !cfg!(target_arch = "x86_64") {
            return Err("the Firecracker module runs x86_64 guests on x86_64 hosts only".into());
        }
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .map_err(|e| format!("/dev/kvm cannot be opened read-write: {e}"))?;
        let executable =
            std::fs::metadata(&self.firecracker).map(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0);
        if !matches!(executable, Ok(true)) {
            return Err(format!("{} is not an executable", self.firecracker.display()));
        }
        let banner = tokio::process::Command::new(&self.settings.mke2fs)
            .arg("-V")
            .output()
            .await
            .map_err(|e| format!("cannot run {}: {e}", self.settings.mke2fs.display()))?;
        let banner = String::from_utf8_lossy(&banner.stderr).into_owned() + &String::from_utf8_lossy(&banner.stdout);
        let work = self.cache.join("work");
        image::mke2fs_ready(&banner, || image::mke2fs_probe(&self.settings.mke2fs, &work)).await?;
        let systemd = self.systemd().await.map_err(|e| e.to_string())?;
        let (_, cgroup) = systemd.identity().await.map_err(|e| e.to_string())?;
        let mounts = std::fs::read_to_string("/proc/self/mountinfo").map_err(|e| format!("cannot read mountinfo: {e}"))?;
        let root = mounts
            .lines()
            .find_map(|line| {
                let (left, right) = line.split_once(" - ")?;
                (right.split_whitespace().next() == Some("cgroup2")).then(|| left.split_whitespace().nth(4).map(str::to_owned))?
            })
            .ok_or("no cgroup2 hierarchy is mounted")?;
        let controllers = std::fs::read_to_string(format!("{root}{cgroup}/cgroup.controllers"))
            .map_err(|e| format!("cannot read the user manager's controllers in {root}{cgroup}: {e}"))?;
        let missing: Vec<&str> = ["memory", "cpu"].into_iter().filter(|c| !controllers.split_whitespace().any(|have| have == *c)).collect();
        if !missing.is_empty() {
            return Err(format!(
                "the systemd user manager's cgroup {cgroup} has no {} controller delegated, so a VM's size cannot be held to",
                missing.join(" or ")
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl Provider for Firecracker {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            workspace_root: "/workspace".into(),
            suspend_resume: true,
            // Suspend snapshots memory: processes carry on after resume.
            suspend_preserves_memory: Some(true),
            pause: true,
            // No network device: nothing leaves the guest but through the
            // agent's capture, guest root included.
            egress: EgressCapability {
                routes: vec![EgressRoute::None, EgressRoute::TransparentProxy],
                model: EgressModel {
                    shapes: vec![EgressShape::DenyAll],
                    enforced: EnforcementSite::OutsideGuest,
                    side_effects: vec![],
                    mutable_while_running: false,
                    sources: vec!["https://github.com/firecracker-microvm/firecracker/blob/main/docs/vsock.md".into()],
                },
            },
            // The tools go into the base at prepare; the init starts the agent.
            bootstrap: BootstrapRoute::Bake,
            agent: true,
            platforms: vec![platform()],
            image_routes: vec![ImageRoute::RegistryPull {
                auth: RegistryAuthKind::Basic,
                registration: CredentialRegistration::PerRequest,
                digest_references: true,
                tools_layer: ToolsLayer::Provider,
            }],
            exclusive_label: true,
            reach_ways: vec![ReachWay::OutwardExposure],
            // Each instance lists only its own cache's VMs.
            semantics: Semantics { settles: false, idempotent: false, owner_scoped: true, token_is_id: false },
            ..Capabilities::default()
        }
    }
    fn ways_in(&self) -> Vec<WayIn> {
        vec![WayIn::Poll { interval_ms: self.settings.poll_seconds.saturating_mul(1000) }]
    }
    fn operations(&self) -> Operations<'_> {
        Operations { suspend_resume: Some(self), pause: Some(self), ..Operations::default() }
    }
    /// The host is the access: no credential.
    fn readiness(&self, _: &Credentials) -> Readiness {
        self.readiness.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
    async fn refresh_readiness(&self, _: &Credentials) {
        let readiness = match self.check_host().await {
            Ok(()) => Readiness::Ready,
            Err(reason) => Readiness::MissingTool { reason },
        };
        *self.readiness.lock().unwrap_or_else(PoisonError::into_inner) = readiness;
    }
    /// The image and the tools image pulled by digest, their layers applied
    /// into one tar, and that made into a read-only ext4 base, once per image
    /// digest and platform.
    async fn prepare(&self, r: PrepareRequest, _: &Credentials) -> Result<Prepared> {
        let (_, platform) = check_prepare(FIRECRACKER, &r, &[ImageRouteKind::RegistryPull], &platform())?;
        let id = content_name("fc-base-", 24, &[&r.image_digest, &platform.to_string(), BASE_FORMAT]);
        let base = self.cache.join("bases").join(format!("{id}.ext4"));
        let prepared = Prepared {
            provider: self.name.clone(),
            id,
            platform: platform.clone(),
            image_digest: r.image_digest.clone(),
            tools_digest: r.tools_digest.clone(),
        };
        let _building = self.hold(&prepared.id).await;
        if base.exists() {
            return Ok(prepared);
        }
        let work = tempfile::Builder::new()
            .prefix("prepare-")
            .tempdir_in(self.cache.join("work"))
            .map_err(io_failure("making a work directory"))?;
        let mut budget = self.settings.unpacked_bytes;
        let mut layers =
            image::pull(self.http.clone(), &r.image_digest, r.image_pull.clone(), &platform, work.path(), "base", &mut budget).await?;
        layers.extend(image::pull(self.http.clone(), &r.tools_digest, None, &platform, work.path(), "tools", &mut budget).await?);
        let tar = work.path().join("flat.tar");
        let flat = tar.clone();
        let flattened = tokio::task::spawn_blocking(move || -> std::result::Result<image::Flattened, String> {
            let out = std::fs::File::create(&flat).map_err(|e| e.to_string())?;
            image::flatten(&layers, &image::base_directories(), out)
        })
        .await
        .map_err(|e| ProtocolError::Internal { reason: "flattening stopped".into(), provider_error: e.to_string() })?
        .map_err(|reason| refused(format!("{} cannot be made a Firecracker base: {reason}", r.image_digest)))?;
        for tool in [drydock_init::INIT_PATH, drydock_init::AGENT_PATH] {
            if !flattened.files.contains(tool) {
                return Err(refused(format!(
                    "the tools image {} carries no {tool}; use a tools image built from this drydock revision",
                    r.tools_digest
                )));
            }
        }
        let (bytes, inodes) = image::base_size(&flattened);
        let built = work.path().join("base.ext4");
        image::mke2fs(&self.settings.mke2fs, &built, bytes, Some((&tar, inodes))).await?;
        tokio::fs::rename(&built, &base).await.map_err(io_failure("storing the base"))?;
        Ok(prepared)
    }
    /// A directory for the VM with its record, a sparse writable drive and a
    /// sparse data drive (both ext4), and Firecracker's configuration; then
    /// its unit, booting it. Answers once the unit has started.
    async fn provision(&self, r: ProvisionRequest, _: &Credentials) -> ProvisionResult {
        let prepared = &r.prepared;
        let base = self.cache.join("bases").join(format!("{}.ext4", prepared.id));
        if prepared.provider != self.name || prepared.platform != platform() || !base.is_file() {
            return Err(refused("unknown prepared form: prepare it on this Firecracker instance first").into());
        }
        match &r.egress {
            EgressRequest::DenyAll { direct } if direct.is_empty() => {}
            EgressRequest::DenyAll { .. } => {
                return Err(refused("a Firecracker vessel has no network device, so it reaches no destination directly; ask for none and capture egress through the agent").into());
            }
            EgressRequest::Open => {
                return Err(refused("a Firecracker vessel has no network device, so its egress cannot be open; ask for deny-all and capture egress through the agent").into());
            }
        }
        if !r.mounts.is_empty() {
            return Err(refused("the Firecracker module mounts no storage").into());
        }
        let size = &r.size;
        let whole_cpus = size.cpus.is_finite() && size.cpus.fract() == 0.0 && (1.0..=32.0).contains(&size.cpus);
        let disk = size.disk_bytes.filter(|d| *d >= 64 * MIB && d.is_multiple_of(MIB));
        let (true, true, Some(disk)) = (whole_cpus, size.memory_bytes >= 128 * MIB && size.memory_bytes.is_multiple_of(MIB), disk) else {
            return Err(refused("Firecracker vessel size: 1 to 32 whole vCPUs, at least 128 MiB of memory and 64 MiB of disk (the data drive), each in whole MiB").into());
        };
        let id = environment_id(&r.label);
        let _changing = self.hold(&id).await;
        match self.record(&id).await {
            Ok(record) if record.label == r.label => return Ok(Provisioned::Existing(self.find(&id).await?)),
            Ok(_) => return Err(refused(format!("label {:?} collides with the id of another VM; use a different label", r.label)).into()),
            Err(ProtocolError::NotFound { .. }) => {}
            Err(error) => return Err(error.into()),
        }
        let dir = self.dir(&id);
        let record = Record {
            label: r.label.clone(),
            size: size.clone(),
            platform: platform(),
            prepared: prepared.id.clone(),
            kernel: self.kernel_identity.clone(),
        };
        let made = async {
            std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(io_failure(format!("making {}", dir.display())))?;
            let config = self.vm_config(&id, &base, size)?;
            image::mke2fs(&self.settings.mke2fs, &dir.join(WRITABLE), self.settings.writable_bytes, None).await?;
            image::mke2fs(&self.settings.mke2fs, &dir.join(DATA), disk, None).await?;
            tokio::fs::write(dir.join(CONFIG), serde_json::to_vec_pretty(&config).expect("config serializes"))
                .await
                .map_err(io_failure("writing Firecracker's configuration"))?;
            // Written last and whole: a directory with a record is a VM.
            let staged = dir.join("record.json.new");
            tokio::fs::write(&staged, serde_json::to_vec(&record).expect("record serializes"))
                .await
                .map_err(io_failure("writing the record"))?;
            tokio::fs::rename(&staged, dir.join(RECORD)).await.map_err(io_failure("writing the record"))
        };
        if let Err(error) = made.await {
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return Err(error.into());
        }
        let left = |error: ProtocolError| ProvisionFailure::made(error, &self.name, &id);
        self.start_unit(&id, size, Some(&dir.join(CONFIG))).await.map_err(left)?;
        self.find(&id).await.map(Provisioned::Created).map_err(left)
    }
    async fn list(&self, _: &Credentials) -> Result<Vec<Environment>> {
        let units = self.units().await?;
        let mut entries = tokio::fs::read_dir(self.cache.join("vms")).await.map_err(io_failure("listing VMs"))?;
        let mut found = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(io_failure("listing VMs"))? {
            let id = entry.file_name().to_string_lossy().into_owned();
            if !valid_id(&id) {
                continue;
            }
            match self.record(&id).await {
                // One VM the module cannot read is that VM's row, not the listing's failure.
                Ok(record) => match self.environment(&id, record.clone(), units.get(&self.unit(&id))).await {
                    Ok(environment) => found.push(environment),
                    Err(error) => found.push(unknown(&self.name, &id, record, error)),
                },
                // Being made or removed; or unreadable, until the next restart quarantines it.
                Err(_) => continue,
            }
        }
        found.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(found)
    }
    async fn inspect(&self, id: &str, _: &Credentials) -> Result<Environment> {
        self.find(id).await
    }
    /// The unit stopped and forgotten, then the VM's directory removed: its
    /// drives, data drive included, and any snapshot.
    async fn destroy(&self, id: &str, _: &Credentials) -> Result<()> {
        if !valid_id(id) {
            return Ok(());
        }
        let _changing = self.hold(id).await;
        self.systemd().await?.remove(&self.unit(id)).await?;
        match tokio::fs::remove_dir_all(self.dir(id)).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io_failure(format!("removing {id}"))(e)),
            _ => Ok(()),
        }
    }
    async fn reach(&self, id: &str, _: &Credentials) -> Result<Reach> {
        if !valid_id(id) || !self.dir(id).join(RECORD).exists() {
            return Err(not_found());
        }
        Ok(Reach::relay(&self.name, id))
    }
    /// A connection to the agent's vsock port through Firecracker's vsock
    /// socket: `CONNECT <port>`, answered `OK <host port>`.
    async fn relay(&self, id: &str, _: &Credentials) -> Result<ByteStream> {
        if !valid_id(id) {
            return Err(not_found());
        }
        let path = self.dir(id).join(VSOCK_SOCKET);
        let mut stream = tokio::net::UnixStream::connect(&path).await.map_err(|e| unavailable(format!("{}: {e}", path.display())))?;
        let handshake = async {
            stream.write_all(format!("CONNECT {}\n", self.settings.vsock_port).as_bytes()).await?;
            // A byte at a time: the agent's stream follows the answer at once,
            // and a buffered read would take its first bytes.
            let mut line = Vec::new();
            while line.len() < 64 {
                let byte = stream.read_u8().await?;
                if byte == b'\n' {
                    break;
                }
                line.push(byte);
            }
            Ok::<_, std::io::Error>(line)
        };
        let line = tokio::time::timeout(Duration::from_secs(10), handshake)
            .await
            .map_err(|_| unavailable("Firecracker's vsock did not answer CONNECT"))?
            .map_err(|e| unavailable(format!("Firecracker's vsock: {e}")))?;
        if !line.starts_with(b"OK ") {
            return Err(unavailable(format!("the agent's vsock port did not accept: {}", String::from_utf8_lossy(&line))));
        }
        Ok(Box::new(stream))
    }
}

/// Pause stops the vCPUs; the VMM keeps the guest's memory resident.
#[async_trait]
impl Pause for Firecracker {
    async fn pause(&self, id: &str, _: &Credentials) -> Result<ResumeToken> {
        let _changing = self.hold(id).await;
        self.find(id).await?;
        self.vm_call(id, Method::PATCH, &["vm"], Body::json(&json!({"state": "Paused"}))?, None).await?;
        Ok(self.token(id))
    }
}

#[async_trait]
impl SuspendResume for Firecracker {
    /// Paused, a full snapshot of memory and state written to the VM's
    /// directory, then the unit stopped: nothing of the VM runs.
    async fn suspend(&self, id: &str, _: &Credentials) -> Result<ResumeToken> {
        let _changing = self.hold(id).await;
        let environment = self.find(id).await?;
        if self.suspended(id) {
            // A snapshot is whole; an earlier suspend may have failed to stop
            // the unit after it. Stopping an absent unit is a no-op.
            self.systemd().await?.remove(&self.unit(id)).await?;
            return Ok(self.token(id));
        }
        let was_running = matches!(environment.state, Observation::Running);
        if !was_running && !matches!(environment.state, Observation::Stopped { cause: Some(StopCause::PausedByRequest), .. }) {
            return Err(refused(format!("{id} is not running, so there is nothing to snapshot")));
        }
        let dir = self.dir(id);
        tokio::fs::create_dir_all(dir.join(SNAPSHOT)).await.map_err(io_failure("making the snapshot directory"))?;
        self.vm_call(id, Method::PATCH, &["vm"], Body::json(&json!({"state": "Paused"}))?, None).await?;
        let body = json!({
            "snapshot_type": "Full",
            "snapshot_path": dir.join(SNAPSHOT).join("vmstate"),
            "mem_file_path": dir.join(SNAPSHOT).join("memory"),
        });
        if let Err(error) = self.vm_call(id, Method::PUT, &["snapshot", "create"], Body::json(&body)?, Some(self.snapshot_seconds())).await
        {
            // Give back the VM as it was: running if it ran, paused if paused.
            if was_running {
                let resumed = self.vm_call(id, Method::PATCH, &["vm"], Body::json(&json!({"state": "Resumed"}))?, None).await;
                if let Err(resume_error) = resumed {
                    tracing::warn!(%id, error = %resume_error, "a VM whose snapshot failed could not be resumed; it stays paused");
                }
            }
            let _ = tokio::fs::remove_dir_all(dir.join(SNAPSHOT)).await;
            return Err(error);
        }
        tokio::fs::write(dir.join(SNAPSHOT_COMPLETE), b"").await.map_err(io_failure("marking the snapshot whole"))?;
        self.systemd().await?.remove(&self.unit(id)).await?;
        Ok(self.token(id))
    }
    /// A paused VM continues; a suspended one is loaded from its snapshot in
    /// a new unit, its wall clock moved to the host's (`clock_realtime`), and
    /// the snapshot is let go.
    async fn resume(&self, id: &str, token: ResumeToken, _: &Credentials) -> Result<()> {
        if token != self.token(id) {
            return Err(refused("invalid resume token for this provider/environment"));
        }
        let _changing = self.hold(id).await;
        let environment = self.find(id).await?;
        match environment.state {
            Observation::Stopped { cause: Some(StopCause::PausedByRequest), .. } => {
                // A snapshot left by a suspend that could not stop the unit
                // goes stale as soon as the VM runs again.
                tokio::fs::remove_dir_all(self.dir(id).join(SNAPSHOT))
                    .await
                    .or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
                    .map_err(io_failure("removing a stale snapshot"))?;
                self.vm_call(id, Method::PATCH, &["vm"], Body::json(&json!({"state": "Resumed"}))?, None).await
            }
            Observation::Stopped { cause: Some(StopCause::SuspendedByRequest), .. } => {
                let record = self.record(id).await?;
                let dir = self.dir(id);
                // A unit left from a failed resume holds the name.
                self.systemd().await?.remove(&self.unit(id)).await?;
                self.start_unit(id, &record.size, None).await?;
                let loaded = async {
                    self.api_ready(id).await?;
                    let body = json!({
                        "snapshot_path": dir.join(SNAPSHOT).join("vmstate"),
                        "mem_backend": {"backend_type": "File", "backend_path": dir.join(SNAPSHOT).join("memory")},
                        "resume_vm": true,
                        "clock_realtime": true,
                    });
                    self.vm_call(id, Method::PUT, &["snapshot", "load"], Body::json(&body)?, Some(self.snapshot_seconds())).await
                };
                if let Err(error) = loaded.await {
                    let _ = self.systemd().await?.remove(&self.unit(id)).await;
                    return Err(error);
                }
                // The VMM has the memory file mapped; its directory entry can go.
                tokio::fs::remove_dir_all(dir.join(SNAPSHOT)).await.map_err(io_failure("removing the loaded snapshot"))
            }
            _ => Err(refused(format!("{id} is neither paused nor suspended"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A VM is starting, not failing, until Firecracker's API socket accepts:
    // no socket file yet, or a file nothing listens on, is unbound; a
    // listening socket is bound.
    #[tokio::test]
    async fn an_api_socket_is_bound_only_once_it_listens() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join(API_SOCKET);
        assert!(!api_bound(&socket).await, "no socket file");
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        assert!(socket.exists());
        assert!(!api_bound(&socket).await, "a socket file nothing listens on");
        let _listener = tokio::net::UnixListener::bind(dir.path().join("live.sock")).unwrap();
        assert!(api_bound(&dir.path().join("live.sock")).await, "a listening socket");
    }
}
