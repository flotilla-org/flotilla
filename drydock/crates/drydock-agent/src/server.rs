use crate::{
    query::{AttachQuery, DigestQuery},
    rest::{header_value, sf_boolean, sf_integer, structured},
    *,
};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Extension, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, head, post, put},
};
use drydock_transport::{
    Listener as Connections,
    http::{self, Arrival},
};
use std::{collections::BTreeMap, sync::Arc};
use tokio::{
    net::{TcpListener, UnixListener},
    sync::{Mutex, mpsc},
    task::JoinSet,
};

type Refusal<T> = Result<T, AgentError>;

pub(crate) struct Target {
    pub(crate) endpoint: Endpoint,
    pub(crate) streams: JoinSet<()>,
}
impl Target {
    async fn stop(mut self) {
        self.streams.shutdown().await;
    }
}
struct GuestSocket {
    listener: UnixListener,
    path: PathBuf,
}
impl Drop for GuestSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
/// Live connections of one outward forward. They outlive a rebind of the
/// forward's listeners and end when the forward is removed.
type Bridges = Arc<std::sync::Mutex<JoinSet<()>>>;
struct Listener {
    forward: OutwardForward,
    task: tokio::task::JoinHandle<()>,
    unix: Arc<GuestSocket>,
    tcp: Option<(std::net::SocketAddr, Arc<TcpListener>)>,
    bridges: Bridges,
}
impl Listener {
    async fn stop(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}
#[derive(Default)]
pub(crate) struct Settings {
    pub(crate) config: Configuration,
    outward: BTreeMap<String, Listener>,
    pub(crate) inward: BTreeMap<String, Target>,
    capture: Option<crate::egress::Capture>,
    /// Redirects an earlier agent process may have left installed, which
    /// this one took over at startup. They stay until a configuration
    /// replaces them, so egress stays enforced across a re-exec.
    inherited: bool,
}
impl Settings {
    /// Loopback listeners exempt from capture, optionally with one forward's
    /// listener replaced or removed.
    fn exemptions(&self, id: &str, replacement: Option<&OutwardForward>) -> Vec<std::net::SocketAddr> {
        self.outward
            .iter()
            .filter(|(other, _)| other.as_str() != id)
            .map(|(_, l)| &l.forward)
            .chain(replacement)
            .filter_map(|f| f.tcp)
            .collect()
    }
}
pub(crate) struct Shared {
    hello: Hello,
    egress_system: crate::egress::System,
    devices: crate::devices::System,
    pub(crate) events: Arc<crate::events::Events>,
    pub(crate) outward: Arc<crate::streams::Outward>,
    pub(crate) settings: Mutex<Settings>,
    executable: PathBuf,
    upgrade: Mutex<()>,
    restart: mpsc::Sender<PathBuf>,
    /// Connections turned into the current wire by `GET /control`.
    controls: std::sync::Mutex<JoinSet<()>>,
    pub(crate) store: crate::store::Store,
    /// The name this agent records beside the links it places.
    pub(crate) holder: Option<String>,
    processes: crate::process::Processes,
    services: Arc<crate::service::Services>,
    /// The latest process activity sample, and how often one is taken.
    activity: std::sync::Mutex<crate::Activity>,
    activity_period: std::time::Duration,
    disk: Arc<crate::disk::Monitor>,
    disk_period: std::time::Duration,
}
impl Shared {
    /// The way out for a fetch: the configured egress, as for guest traffic.
    pub(crate) async fn network(&self) -> crate::fetch::Network {
        let settings = self.settings.lock().await;
        match &settings.config.egress {
            Some(egress) => crate::fetch::Network::Upstream {
                outward: self.outward.clone(),
                id: egress.upstream.clone(),
                ca: settings.config.ca.clone(),
                authorization: egress.authorization.clone(),
            },
            None => crate::fetch::Network::Direct,
        }
    }
}
/// Serves drydock's connections. Never expose this router on guest TCP.
pub struct Agent {
    listeners: Vec<Box<dyn Connections>>,
    pub(crate) shared: Arc<Shared>,
    restart: mpsc::Receiver<PathBuf>,
}
/// Output bytes held per process before the process blocks on its pipe.
const PROCESS_BUFFER: usize = 1024 * 1024;
/// 128 random bits, drawn once per agent process. Without the kernel's
/// source, time and PID still differ between boots: the ID only has to tell
/// restarts apart, not be unpredictable.
fn boot_id() -> String {
    let mut bytes = [0u8; 16];
    if let Err(error) = getrandom::fill(&mut bytes) {
        tracing::warn!(%error, "no kernel randomness for the boot ID; using time and PID");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        bytes[..8].copy_from_slice(&(now.as_nanos() as u64).to_le_bytes());
        bytes[8..12].copy_from_slice(&std::process::id().to_le_bytes());
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
impl Agent {
    /// `executable` is the installed agent path; the upgrade sidecars and the
    /// digest store (`<executable>.store`) live beside it.
    pub fn new(listener: impl Connections, fingerprint: String, executable: PathBuf) -> Self {
        Self::with_process_buffer(listener, fingerprint, executable, PROCESS_BUFFER)
    }
    /// As [`Agent::new`], holding at most `buffer` output bytes per process.
    pub fn with_process_buffer(listener: impl Connections, fingerprint: String, executable: PathBuf, buffer: usize) -> Self {
        let (tx, restart) = mpsc::channel(1);
        let boot_id = boot_id();
        let events = Arc::new(crate::events::Events::new(boot_id.clone()));
        let shared = Arc::new(Shared {
            hello: Hello {
                fingerprint,
                features: FEATURES.iter().map(|s| (*s).into()).collect(),
                platform: Some(Platform::current()),
                boot_id,
                probation: false,
                versions: Some(crate::VERSIONS),
            },
            egress_system: crate::egress::System::default(),
            devices: crate::devices::System::default(),
            outward: Arc::new(crate::streams::Outward::new(events.clone(), crate::CLAIM_DEADLINE)),
            processes: crate::process::Processes::new(buffer, events.clone()),
            services: Arc::new(crate::service::Services::new(crate::upgrade::sidecar(&executable, "services"), events.clone())),
            disk: Arc::new(crate::disk::Monitor::new(events.clone(), executable.parent().unwrap_or(&executable).to_owned())),
            disk_period: crate::DISK_PERIOD,
            events,
            settings: Mutex::new(Settings::default()),
            controls: std::sync::Mutex::new(JoinSet::new()),
            store: crate::store::Store::new(crate::upgrade::sidecar(&executable, "store")),
            holder: None,
            executable,
            upgrade: Mutex::new(()),
            restart: tx,
            activity: std::sync::Mutex::new(crate::activity::unsampled()),
            activity_period: crate::ACTIVITY_PERIOD,
        });
        Self { listeners: vec![Box::new(listener)], shared, restart }
    }
    /// Close an outward connection nobody claims within `deadline`, instead
    /// of [`crate::CLAIM_DEADLINE`].
    pub fn with_claim_deadline(self, deadline: std::time::Duration) -> Self {
        self.shared.outward.set_deadline(deadline);
        self
    }
    /// Keep the digest store at `root` instead of beside the executable.
    /// Agents on one host may share a store, so that an artifact one vessel
    /// fetched is a lookup for the next.
    pub fn with_store(mut self, root: PathBuf) -> Self {
        Arc::get_mut(&mut self.shared).expect("the store is chosen before the agent runs").store = crate::store::Store::new(root);
        self
    }
    /// Record `holder` beside every link this agent places, so a collection
    /// over a shared store can release this agent's uses once it is retired
    /// ([`crate::collect`]). `drydock-agent` names itself by its socket.
    pub fn with_holder(mut self, holder: String) -> Self {
        Arc::get_mut(&mut self.shared).expect("the holder is chosen before the agent runs").holder = Some(holder);
        self
    }
    /// Report `platform` in the hello instead of this build's own. Only
    /// stand-in vessels use it, to model a guest of the platform their vessel
    /// was prepared for: a real agent reports the platform it runs on.
    pub fn with_platform(mut self, platform: Platform) -> Self {
        Arc::get_mut(&mut self.shared).expect("the platform is chosen before the agent runs").hello.platform = Some(platform);
        self
    }
    /// Install capture redirects with `nft` and write the trust bundle to
    /// `ca`, instead of the vessel's own. Only stand-in vessels use it, whose
    /// guest is the test host.
    pub fn with_capture_system(mut self, nft: PathBuf, ca: PathBuf) -> Self {
        let system = &mut Arc::get_mut(&mut self.shared).expect("the capture system is chosen before the agent runs").egress_system;
        (system.nft, system.ca) = (nft, ca);
        self
    }
    /// Ask `nvidia_smi` and the control group file `limits` about the vessel's
    /// devices instead of its own. Only stand-in vessels use it, whose guest
    /// is the test host.
    pub fn with_device_system(mut self, nvidia_smi: PathBuf, limits: PathBuf) -> Self {
        Arc::get_mut(&mut self.shared).expect("the device system is chosen before the agent runs").devices =
            crate::devices::System { nvidia_smi, limits };
        self
    }
    /// Listen for capture on `ports` instead of the vessel's fixed ones.
    /// Only stand-in vessels use it, whose guest is the test host, where
    /// other agents capture at the same time.
    pub fn with_capture_ports(mut self, ports: crate::CapturePorts) -> Self {
        Arc::get_mut(&mut self.shared).expect("the capture ports are chosen before the agent runs").egress_system.ports = ports;
        self
    }
    /// Start every process from `environment` instead of this process's own.
    /// Only stand-in vessels use it, to model an agent whose own identity is
    /// not its vessel user's, as a container's root agent's `HOME` is not.
    pub fn with_environment(mut self, environment: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>) -> Self {
        let inherited: Arc<[_]> = environment.into_iter().collect();
        let shared = Arc::get_mut(&mut self.shared).expect("the environment is chosen before the agent runs");
        shared.processes.inherited = Some(inherited.clone());
        Arc::get_mut(&mut shared.services).expect("the environment is chosen before the agent runs").inherited = Some(inherited);
        self
    }
    /// Sample process activity every `period` instead of every
    /// [`crate::ACTIVITY_PERIOD`]; at least every millisecond. Like the other
    /// builders, it is called before [`Agent::run`].
    pub fn with_activity_period(mut self, period: std::time::Duration) -> Self {
        Arc::get_mut(&mut self.shared).expect("the activity period is chosen before the agent runs").activity_period =
            period.max(std::time::Duration::from_millis(1));
        self
    }
    /// Read the filesystems every `period` instead of every
    /// [`crate::DISK_PERIOD`]; at least every millisecond.
    pub fn with_disk_period(mut self, period: std::time::Duration) -> Self {
        Arc::get_mut(&mut self.shared).expect("the disk period is chosen before the agent runs").disk_period =
            period.max(std::time::Duration::from_millis(1));
        self
    }
    /// The directory for the system's own writes, or why there is none, as
    /// [`crate::reserve`] finds it. The agent keeps its service records there
    /// too. One that turns out to be on a disk that builds fill is not used.
    pub fn with_reserved(mut self, reserved: Result<PathBuf, String>) -> Self {
        let shared = Arc::get_mut(&mut self.shared).expect("the reserved space is chosen before the agent runs");
        let reserved = reserved.and_then(|path| {
            let own = path.join(crate::RESERVED_AGENT_DIRECTORY);
            crate::socket::private_directory(&own).map(|()| path).map_err(|error| error.to_string())
        });
        shared.disk.set_reserved(reserved);
        if let Some(path) = shared.disk.read().reserved.and_then(|reserved| reserved.path) {
            Arc::get_mut(&mut shared.services).expect("the reserved space is chosen before the agent runs").reserved =
                Some(PathBuf::from(path).join(crate::RESERVED_AGENT_DIRECTORY).join("services"));
        }
        self
    }
    /// Serve another listener (e.g. vsock). All listeners share state.
    pub fn add_listener(&mut self, listener: impl Connections) {
        self.listeners.push(Box::new(listener));
    }
    fn router(&self) -> Router {
        router(self.shared.clone())
    }
    /// Returns the probation candidate on upgrade. The composition root re-execs
    /// with its original fixed flags; dropping this future drops all agent streams.
    pub async fn run(mut self) -> io::Result<PathBuf> {
        struct AbortControls(Arc<Shared>);
        impl Drop for AbortControls {
            fn drop(&mut self) {
                self.0.controls.lock().unwrap_or_else(std::sync::PoisonError::into_inner).abort_all();
            }
        }
        let _controls = AbortControls(self.shared.clone());
        // Redirects an earlier agent left stay in place: this process takes
        // them over, and the next configuration replaces them.
        if self.shared.egress_system.installed().await {
            self.shared.settings.lock().await.inherited = true;
        }
        match self.shared.store.sweep(crate::store::ABANDONED) {
            Ok(0) => {}
            Ok(removed) => tracing::info!(removed, "removed abandoned partial uploads"),
            Err(error) => tracing::warn!(%error, "could not sweep abandoned partial uploads"),
        }
        if let Err(error) = self.shared.store.sweep_staging(crate::store::ABANDONED) {
            tracing::warn!(%error, "could not sweep abandoned artifact staging");
        }
        self.shared.services.adopt();
        let router = self.router();
        let mut tasks = JoinSet::new();
        // Dropped, and so stopped, when the agent stops serving.
        let mut background = JoinSet::new();
        background.spawn(self.shared.services.clone().rotate_logs());
        background.spawn(sample_activity(self.shared.clone()));
        background.spawn(read_disks(self.shared.clone()));
        for mut listener in self.listeners.drain(..) {
            let router = router.clone();
            tasks.spawn(async move {
                let mut connections = JoinSet::new();
                let mut backoff = std::time::Duration::from_millis(100);
                loop {
                    tokio::select! {
                        Some(_) = connections.join_next(), if !connections.is_empty() => {}
                        accepted = listener.accept() => match accepted {
                            Ok(stream) => {
                                backoff = std::time::Duration::from_millis(100);
                                connections.spawn(http::serve(stream, router.clone()));
                            }
                            Err(error) if retryable(&error) => {
                                tracing::warn!(%error, "agent listener accept failed");
                                tokio::time::sleep(backoff).await;
                                backoff = (backoff * 2).min(std::time::Duration::from_secs(1));
                            }
                            Err(error) => {
                                tracing::warn!(%error, "agent listener stopped");
                                break;
                            }
                        },
                    }
                }
                // Connections already accepted are served to their end.
                while connections.join_next().await.is_some() {}
            });
        }
        loop {
            tokio::select! {
                path = self.restart.recv() => {
                    tasks.shutdown().await;
                    // The guard would abort these on return; aborting here ends
                    // control connections before the outward listeners stop.
                    self.shared.controls.lock().unwrap_or_else(std::sync::PoisonError::into_inner).abort_all();
                    // Remove owned guest socket paths before exec discards the
                    // runtime. Aborting tasks alone does not synchronously drop them.
                    let mut settings = self.shared.settings.lock().await;
                    for (_, listener) in std::mem::take(&mut settings.outward) { listener.stop().await; }
                    // The configuration dies with this process, but its
                    // redirects stay: the next agent takes them over, so
                    // guest traffic is never uncaptured while it starts.
                    return path.ok_or_else(|| io::Error::other("upgrade channel closed"));
                },
                finished = tasks.join_next() => if finished.is_none() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "every agent listener closed"));
                },
            }
        }
    }
}

/// Every route, on every connection: the frozen upgrade path (`/hello`,
/// `/blobs`, `/uploads`, `/upgrade`, `/upgrade/confirm`) and the current wire.
fn router(shared: Arc<Shared>) -> Router {
    use crate::files::*;
    Router::new()
        .route("/hello", get(hello))
        .route("/control", get(control))
        .route("/events", get(events))
        .route("/upgrade", post(activate_upgrade))
        .route("/upgrade/confirm", post(confirm_upgrade))
        .route("/configuration", get(configuration).put(configure))
        .route("/configuration/environment", get(environment).put(configure_environment))
        .route("/configuration/egress", put(configure_egress))
        .route("/processes", get(list_processes).post(spawn))
        .route("/processes/{id}", get(process).delete(remove_process))
        .route("/processes/{id}/output", get(attach))
        .route("/processes/{id}/stdin", put(write_stdin))
        .route("/processes/{id}/signals", post(signal))
        .route("/activity", get(activity))
        .route("/disk", get(disk))
        .route("/disk/watch", put(watch_disk))
        .route("/devices", get(devices))
        .route("/services", get(list_services))
        .route("/services/{name}", get(service).put(put_service).delete(remove_service))
        .route("/files/{*path}", get(get_file).head(head_file).put(put_file))
        .route("/entries/", get(get_entry).delete(delete_entry).patch(patch_entry))
        .route("/entries/{*path}", get(get_entry).delete(delete_entry).patch(patch_entry))
        .route("/dirs/", get(get_dir))
        .route("/dirs/{*path}", get(get_dir).put(put_dir))
        .route("/links/{*path}", put(put_link))
        .route("/trees/{*path}", put(put_tree))
        .route("/renames", post(post_rename))
        .route("/uploads/{sha256}", head(upload_offset).patch(append_upload).delete(remove_upload))
        .route("/blobs/{sha256}", head(blob_size).put(create_upload).delete(remove_blob))
        .route("/artifacts", get(crate::artifacts::list_artifacts))
        .route(
            "/artifacts/{sha256}",
            get(crate::artifacts::get_artifact).put(crate::artifacts::put_artifact).delete(crate::artifacts::delete_artifact),
        )
        .route("/artifacts/{sha256}/links/{*path}", put(crate::artifacts::put_artifact_link))
        .route("/destinations/attempts", post(crate::reach::try_destinations))
        .route("/forwards/outward", get(outward_forwards))
        .route("/forwards/outward/{id}", get(outward_forward).put(put_outward).delete(remove_outward))
        .route("/forwards/outward/{id}/connections/{connection}", get(crate::streams::claim).connect(crate::streams::claim))
        .route("/forwards/inward", get(inward_forwards))
        .route("/forwards/inward/{id}", get(inward_forward).put(put_inward).delete(remove_inward))
        .route("/forwards/inward/{id}/stream", get(crate::streams::open_inward).connect(crate::streams::open_inward))
        // A deliberate cap on JSON control bodies only; streamed bodies have none.
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .layer(axum::middleware::from_fn(structured))
        .layer(tower_http::catch_panic::CatchPanicLayer::custom(crate::rest::panicked))
        .with_state(shared)
}

/// Transient accept failures: the listener stays bound and is served again.
pub(crate) fn retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::OutOfMemory
    ) || matches!(error.raw_os_error(), Some(libc::EMFILE | libc::ENFILE))
}

async fn events(State(s): State<Arc<Shared>>, Query(query): Query<crate::events::Since>) -> Response {
    crate::events::follow(s.events.clone(), query.since.as_deref())
}

async fn devices(State(s): State<Arc<Shared>>) -> Refusal<Json<Vec<crate::Device>>> {
    s.devices.devices().await.map(Json)
}
async fn hello(State(s): State<Arc<Shared>>) -> Json<Hello> {
    // Reading hello never changes anything; confirmation is its own call.
    Json(Hello { probation: crate::upgrade::on_probation(&s.executable), ..s.hello.clone() })
}

fn entity_tag(s: &Shared, value: &impl Serialize) -> String {
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(value).expect("configuration serializes")));
    format!("\"{}-{}\"", s.hello.boot_id, &digest[..16])
}
fn no_content(tag: String) -> Response {
    (StatusCode::NO_CONTENT, [(header::ETAG, header_value(tag))]).into_response()
}
fn precondition(op: &str, resource: &str, headers: &HeaderMap, current: &str) -> Refusal<()> {
    if crate::rest::if_match(op, resource, headers, Some(current))? {
        return Ok(());
    }
    let expected: Vec<_> = headers.get_all(header::IF_MATCH).iter().filter_map(|v| v.to_str().ok()).collect();
    let expected = expected.join(", ");
    Err(AgentError::new(op, resource, ErrorKind::PreconditionFailed, format!("{resource} is now {current}, not {expected}")))
}
fn check_environment(op: &str, environment: &BTreeMap<String, String>) -> Refusal<()> {
    if environment.iter().any(|(k, v)| k.is_empty() || k.contains(['=', '\0']) || v.contains('\0')) {
        return Err(AgentError::new(
            op,
            "environment",
            ErrorKind::InvalidInput,
            "variable names must be nonempty without = or NUL; values without NUL",
        ));
    }
    Ok(())
}
async fn configuration(State(s): State<Arc<Shared>>) -> Response {
    let config = s.settings.lock().await.config.clone();
    ([(header::ETAG, header_value(entity_tag(&s, &config)))], Json(config)).into_response()
}
async fn configure(State(s): State<Arc<Shared>>, headers: HeaderMap, Json(config): Json<Configuration>) -> Refusal<Response> {
    const OP: &str = "configuration.replace";
    check_environment(OP, &config.environment)?;
    let mut settings = s.settings.lock().await;
    precondition(OP, "configuration", &headers, &entity_tag(&s, &settings.config))?;
    let tag = entity_tag(&s, &config);
    apply(OP, &s, &mut settings, config).await?;
    Ok(no_content(tag))
}
async fn environment(State(s): State<Arc<Shared>>) -> Response {
    let environment = s.settings.lock().await.config.environment.clone();
    ([(header::ETAG, header_value(entity_tag(&s, &environment)))], Json(environment)).into_response()
}
/// Replace the environment alone; capture is left exactly as it is.
async fn configure_environment(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    Json(environment): Json<BTreeMap<String, String>>,
) -> Refusal<Response> {
    const OP: &str = "configuration.environment.replace";
    check_environment(OP, &environment)?;
    let mut settings = s.settings.lock().await;
    precondition(OP, "environment", &headers, &entity_tag(&s, &settings.config.environment))?;
    let tag = entity_tag(&s, &environment);
    settings.config.environment = environment;
    Ok(no_content(tag))
}
/// Replace capture and its trust bundle alone; the environment is kept.
/// Without If-Match: drydockd is its only writer. A second writer would need
/// one, as the environment has.
async fn configure_egress(State(s): State<Arc<Shared>>, Json(part): Json<EgressConfiguration>) -> Refusal<Response> {
    const OP: &str = "configuration.egress.replace";
    let mut settings = s.settings.lock().await;
    let config = Configuration { egress: part.egress, ca: part.ca, ..settings.config.clone() };
    apply(OP, &s, &mut settings, config).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
/// Install `config`'s capture and make it the configuration, or leave both
/// as they were.
async fn apply(op: &str, s: &Shared, settings: &mut Settings, config: Configuration) -> Refusal<()> {
    if let Some(egress) = &config.egress {
        check_id(&egress.upstream).map_err(|e| AgentError::io(op, "egress.upstream", e))?;
        if let Some(path) = &egress.authorization {
            if !path.is_absolute() {
                return Err(AgentError::new(
                    op,
                    "egress.authorization",
                    ErrorKind::InvalidInput,
                    "the credential file must be an absolute path",
                ));
            }
            crate::egress::Credential::read(path).await.map_err(|e| AgentError::io(op, "egress.authorization", e))?;
        }
        if let Some(conflict) = settings.outward.values().find(|l| l.forward.tcp.is_some_and(|a| s.egress_system.ports.reserves(a.port())))
        {
            return Err(AgentError::new(
                op,
                "egress",
                ErrorKind::Conflict,
                format!("outward forward {} listens on a port egress capture needs", conflict.forward.id),
            ));
        }
    }
    let mut prepared_capture = match (&settings.capture, &config.egress) {
        (None, Some(egress)) => Some(
            crate::egress::Capture::prepare(s.outward.clone(), egress.clone(), s.egress_system.ports)
                .await
                .map_err(|e| AgentError::io("egress.prepare", "listeners", e))?,
        ),
        _ => None,
    };
    let installed: Refusal<()> = async {
        if config.egress.is_none() && settings.capture.is_none() && !settings.inherited {
            return Ok(());
        }
        let exempt = settings.exemptions("", None);
        s.egress_system.install(config.egress.is_some(), &exempt).await.map_err(|e| AgentError::io("egress.redirect", "nftables", e))?;
        // Configuration.ca is what capture adds to the vessel's own public
        // roots; the file holds both. A
        // bundle that cannot be replaced leaves the old one; reinstall the
        // previous nft transaction before reporting the refusal, and report a
        // failed rollback separately.
        let ca_path = &s.egress_system.ca;
        // One already there is not written again: a full disk would refuse it.
        let bundle = crate::egress::trust_bundle(&config.ca);
        let written = || std::fs::read(ca_path).is_ok_and(|there| there == bundle.as_bytes());
        if config.egress.is_some()
            && !written()
            && let Err(error) = crate::durable::replace(ca_path, bundle.as_bytes(), 0o644)
        {
            s.egress_system
                .install(settings.config.egress.is_some(), &exempt)
                .await
                .map_err(|e| AgentError::io("egress.rollback", "nftables", e))?;
            return Err(AgentError::io("egress.ca", ca_path.display(), error));
        }
        Ok(())
    }
    .await;
    if let Err(error) = installed {
        if let Some(capture) = prepared_capture.take() {
            capture.stop().await;
        }
        return Err(error);
    }
    if let Some(egress) = &config.egress {
        if let Some(capture) = prepared_capture.take() {
            settings.capture = Some(capture);
        }
        settings.capture.as_ref().unwrap().set_upstream(egress.clone());
    } else if let Some(capture) = settings.capture.take() {
        capture.stop().await;
    }
    settings.inherited = false;
    settings.config = config;
    Ok(())
}

async fn listen(forward: &OutwardForward, s: &Arc<Shared>, old: Option<&Listener>) -> io::Result<Listener> {
    if forward.tcp.is_some_and(|addr| !addr.ip().is_loopback()) {
        return Err(invalid("guest TCP listener must be loopback"));
    }
    // Bind before publishing the new listener.
    let tcp = if let Some(address) = forward.tcp {
        if let Some((_, listener)) = old.and_then(|old| old.tcp.as_ref()).filter(|(previous, _)| *previous == address) {
            Some((address, listener.clone()))
        } else {
            let listener = std::net::TcpListener::bind(address)?;
            listener.set_nonblocking(true)?;
            Some((address, Arc::new(TcpListener::from_std(listener)?)))
        }
    } else {
        None
    };
    let unix = if let Some(old) = old.filter(|old| old.unix.path == forward.unix) {
        if old.forward.user != forward.user
            && let Err(error) = crate::socket::admit(&forward.unix, forward.user)
        {
            // The listener stays as it was, so its socket and directory do too.
            if let Err(rollback) = crate::socket::admit(&forward.unix, old.forward.user) {
                tracing::warn!(%rollback, forward = %forward.id, "socket's previous user was not restored");
            }
            return Err(error);
        }
        old.unix.clone()
    } else {
        crate::socket::socket_directory(forward.unix.parent().ok_or_else(|| invalid("socket requires a run directory"))?, forward.user)?;
        let unix = match UnixListener::bind(&forward.unix) {
            Ok(listener) => listener,
            Err(error) => {
                use std::os::unix::fs::FileTypeExt;
                let stale = std::fs::symlink_metadata(&forward.unix).is_ok_and(|m| m.file_type().is_socket())
                    && matches!(tokio::time::timeout(std::time::Duration::from_millis(100), tokio::net::UnixStream::connect(&forward.unix)).await,
                    Ok(Err(ref error)) if error.kind() == io::ErrorKind::ConnectionRefused);
                if !stale {
                    return Err(error);
                }
                std::fs::remove_file(&forward.unix)?;
                UnixListener::bind(&forward.unix)?
            }
        };
        // Held first, so a refusal below removes the socket it bound.
        let socket = GuestSocket { listener: unix, path: forward.unix.clone() };
        crate::socket::protect(&socket.path)?;
        if forward.user.is_some() {
            crate::socket::admit(&socket.path, forward.user)?;
        }
        Arc::new(socket)
    };
    let owned_unix = unix.clone();
    let owned_tcp = tcp.clone();
    let bridges = old.map(|old| old.bridges.clone()).unwrap_or_default();
    let streams = bridges.clone();
    let id = forward.id.clone();
    let (outward, events) = (s.outward.clone(), s.events.clone());
    let task = tokio::spawn(async move {
        loop {
            let accepted: io::Result<ByteStream> = tokio::select! {
                result = unix.listener.accept() => result.map(|(s,_)| Box::new(s) as ByteStream),
                result = async { tcp.as_ref().unwrap().1.accept().await }, if tcp.is_some() => result.map(|(s,_)| Box::new(s) as ByteStream),
            };
            let mut stream = match accepted {
                Ok(stream) => stream,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::ConnectionAborted
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::OutOfMemory
                    ) || matches!(error.raw_os_error(), Some(libc::EMFILE | libc::ENFILE)) =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
                Err(error) => {
                    tracing::warn!(%error, forward = %id, "outward listener stopped");
                    events.push(crate::events::Event::ForwardFailed { forward: id.clone(), reason: format!("listener stopped: {error}") });
                    break;
                }
            };
            let (outward, id) = (outward.clone(), id.clone());
            let mut streams = streams.lock().unwrap();
            // Reap finished bridges without retaining an unbounded history.
            while streams.try_join_next().is_some() {}
            streams.spawn(async move {
                match outward.open(&id).await {
                    Ok(mut remote) => {
                        if let Err(error) = tokio::io::copy_bidirectional(&mut stream, &mut remote).await {
                            tracing::warn!(%error, forward = %id, "outward connection failed");
                        }
                    }
                    Err(error) => tracing::warn!(%error, forward = %id, "outward connection was not claimed"),
                }
            });
        }
    });
    Ok(Listener { forward: forward.clone(), task, unix: owned_unix, tcp: owned_tcp, bridges })
}
fn check_path_id(operation: &str, path_id: &str, body_id: &str) -> Refusal<()> {
    check_id(path_id).map_err(|e| AgentError::io(operation, path_id, e))?;
    if path_id != body_id {
        return Err(AgentError::new(operation, path_id, ErrorKind::InvalidInput, format!("body names forward {body_id:?}")));
    }
    Ok(())
}
async fn outward_forwards(State(s): State<Arc<Shared>>) -> Json<Vec<OutwardForward>> {
    Json(s.settings.lock().await.outward.values().map(|l| l.forward.clone()).collect())
}
async fn outward_forward(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> Refusal<Json<OutwardForward>> {
    let settings = s.settings.lock().await;
    let listener = settings
        .outward
        .get(&id)
        .ok_or_else(|| AgentError::new("forward.outward.read", &id, ErrorKind::NotFound, "no outward forward with this ID"))?;
    Ok(Json(listener.forward.clone()))
}
/// Idempotent upsert. An unchanged forward with a live listener is left
/// alone, streams and all; a changed one is rebound before the old one stops.
async fn put_outward(State(s): State<Arc<Shared>>, Path(id): Path<String>, Json(forward): Json<OutwardForward>) -> Refusal<StatusCode> {
    const OP: &str = "forward.outward.put";
    check_path_id(OP, &id, &forward.id)?;
    let mut settings = s.settings.lock().await;
    let old = settings.outward.get(&id);
    if old.is_some_and(|old| old.forward == forward && !old.task.is_finished()) {
        return Ok(StatusCode::OK);
    }
    // The directory's group and mode admit one user, so every forward in it
    // names the same one. Directories compare by inode, whatever the spelling.
    let directory = |unix: &std::path::Path| {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(unix.parent()?).ok().map(|m| (m.dev(), m.ino()))
    };
    // A directory that does not exist yet holds no forward, so cannot conflict.
    let here = directory(&forward.unix);
    if let Some(other) = settings
        .outward
        .iter()
        .find(|(other, l)| **other != id && here.is_some() && directory(&l.forward.unix) == here && l.forward.user != forward.user)
    {
        let message = format!("forward {:?} in the same directory names another user", other.0);
        return Err(AgentError::new(OP, &id, ErrorKind::Conflict, message));
    }
    let capture = settings.capture.is_some();
    if capture && forward.tcp.is_some_and(|a| s.egress_system.ports.reserves(a.port())) {
        return Err(AgentError::new(OP, &id, ErrorKind::Conflict, "forward conflicts with an egress listener"));
    }
    let existed = old.is_some();
    let tcp_changed = old.map(|old| old.forward.tcp) != Some(forward.tcp);
    let listener = listen(&forward, &s, old).await.map_err(|e| AgentError::io("forward.listen", forward.unix.display(), e))?;
    if capture && tcp_changed {
        let exempt = settings.exemptions(&id, Some(&forward));
        if let Err(error) = s.egress_system.install(true, &exempt).await {
            listener.stop().await;
            return Err(AgentError::io("egress.redirect", "nftables", error));
        }
    }
    if let Some(old) = settings.outward.insert(id, listener) {
        old.stop().await;
    }
    Ok(if existed { StatusCode::OK } else { StatusCode::CREATED })
}
async fn remove_outward(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> Refusal<StatusCode> {
    let mut settings = s.settings.lock().await;
    let Some(listener) = settings.outward.remove(&id) else {
        return Err(AgentError::new("forward.outward.remove", &id, ErrorKind::NotFound, "no outward forward with this ID"));
    };
    if settings.capture.is_some() && listener.forward.tcp.is_some() {
        let exempt = settings.exemptions(&id, None);
        if let Err(error) = s.egress_system.install(true, &exempt).await {
            settings.outward.insert(id, listener);
            return Err(AgentError::io("egress.redirect", "nftables", error));
        }
    }
    listener.stop().await;
    Ok(StatusCode::NO_CONTENT)
}
async fn inward_forwards(State(s): State<Arc<Shared>>) -> Json<Vec<InwardForward>> {
    let settings = s.settings.lock().await;
    Json(settings.inward.iter().map(|(id, t)| InwardForward { id: id.clone(), endpoint: t.endpoint.clone() }).collect())
}
async fn inward_forward(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> Refusal<Json<InwardForward>> {
    let settings = s.settings.lock().await;
    let target = settings
        .inward
        .get(&id)
        .ok_or_else(|| AgentError::new("forward.inward.read", &id, ErrorKind::NotFound, "no inward forward with this ID"))?;
    Ok(Json(InwardForward { id, endpoint: target.endpoint.clone() }))
}
/// A changed endpoint ends the streams to the old one, unlike an outward
/// listener's rebind: they would otherwise keep reaching a target the host
/// no longer names.
async fn put_inward(State(s): State<Arc<Shared>>, Path(id): Path<String>, Json(forward): Json<InwardForward>) -> Refusal<StatusCode> {
    const OP: &str = "forward.inward.put";
    check_path_id(OP, &id, &forward.id)?;
    if matches!(&forward.endpoint, Endpoint::Tcp(address) if address.port() == 0) {
        return Err(AgentError::new(OP, &id, ErrorKind::InvalidInput, "inward target TCP port must be nonzero"));
    }
    let mut settings = s.settings.lock().await;
    if settings.inward.get(&id).is_some_and(|t| t.endpoint == forward.endpoint) {
        return Ok(StatusCode::OK);
    }
    let old = settings.inward.insert(id, Target { endpoint: forward.endpoint, streams: JoinSet::new() });
    let existed = old.is_some();
    if let Some(old) = old {
        old.stop().await;
    }
    Ok(if existed { StatusCode::OK } else { StatusCode::CREATED })
}
async fn remove_inward(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> Refusal<StatusCode> {
    let target = s
        .settings
        .lock()
        .await
        .inward
        .remove(&id)
        .ok_or_else(|| AgentError::new("forward.inward.remove", &id, ErrorKind::NotFound, "no inward forward with this ID"))?;
    target.stop().await;
    Ok(StatusCode::NO_CONTENT)
}

async fn spawn(State(s): State<Arc<Shared>>, Json(request): Json<Exec>) -> Refusal<Response> {
    let environment = s.settings.lock().await.config.environment.clone();
    let login = crate::caller::lookup(request.user).await.map_err(|e| AgentError::io("process.spawn", &request.program, e))?;
    let handle = s.processes.spawn(request, login, environment)?;
    let info = handle.info();
    Ok((StatusCode::CREATED, [(header::LOCATION, header_value(format!("/processes/{}", info.id)))], Json(info)).into_response())
}
async fn list_processes(State(s): State<Arc<Shared>>) -> Json<Vec<ProcessInfo>> {
    Json(s.processes.list())
}
async fn process(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> Refusal<Json<ProcessInfo>> {
    Ok(Json(s.processes.get(&id)?.info()))
}
async fn remove_process(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> Refusal<StatusCode> {
    s.processes.remove(&id)?;
    Ok(StatusCode::NO_CONTENT)
}
async fn attach(State(s): State<Arc<Shared>>, Path(id): Path<String>, Query(query): Query<AttachQuery>) -> Refusal<Response> {
    let stream = s.processes.get(&id)?.attach([query.stdout, query.stderr])?;
    Ok(([(header::CONTENT_TYPE, crate::frames::CONTENT_TYPE)], Body::from_stream(stream)).into_response())
}
async fn write_stdin(State(s): State<Arc<Shared>>, Path(id): Path<String>, headers: HeaderMap, body: Body) -> Refusal<StatusCode> {
    crate::files::require_octet_stream("process.stdin", std::path::Path::new(&id), &headers, &["application/octet-stream"])?;
    s.processes.get(&id)?.write_stdin(body).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn signal(State(s): State<Arc<Shared>>, Path(id): Path<String>, Json(request): Json<crate::Signal>) -> Refusal<StatusCode> {
    s.processes.get(&id)?.signal(request.signal)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Takes a sample at once, then one each period, for as long as the agent serves.
async fn sample_activity(s: Arc<Shared>) {
    let mut sampler = crate::activity::Sampler::new();
    let mut ticks = tokio::time::interval(s.activity_period);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let sample = match tokio::task::spawn_blocking(move || {
            let sample = sampler.sample();
            (sampler, sample)
        })
        .await
        {
            Ok((back, sample)) => {
                sampler = back;
                sample
            }
            // The next sample starts afresh, as the agent's first does.
            Err(error) => {
                tracing::warn!(%error, "process activity sample failed; the next one starts afresh, with no window for any tree");
                sampler = crate::activity::Sampler::new();
                continue;
            }
        };
        *s.activity.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = sample;
    }
}
async fn read_disks(s: Arc<Shared>) {
    let mut ticks = tokio::time::interval(s.disk_period);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let disk = s.disk.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || disk.read()).await {
            tracing::warn!(%error, "the filesystems were not read");
        }
    }
}
async fn disk(State(s): State<Arc<Shared>>) -> Json<crate::DiskReport> {
    Json(s.disk.report())
}
async fn watch_disk(State(s): State<Arc<Shared>>, Json(watch): Json<crate::DiskWatch>) -> Refusal<Json<crate::DiskReport>> {
    const OP: &str = "disk.watch";
    let invalid = |subject, message| Err(AgentError::new(OP, subject, ErrorKind::InvalidInput, message));
    if watch.workspace.as_ref().is_some_and(|path| !std::path::Path::new(path).is_absolute()) {
        return invalid("workspace", "the workspace must be an absolute path");
    }
    if watch.low_percent.is_some_and(|percent| percent > 100) {
        return invalid("low_percent", "a percentage is at most 100");
    }
    s.disk.watch(watch);
    let monitor = s.disk.clone();
    let read = tokio::task::spawn_blocking(move || monitor.read()).await;
    Ok(Json(read.map_err(|error| AgentError::io(OP, "filesystems", io::Error::other(error)))?))
}
/// The latest sample, its roots named by the agent's processes and services.
/// They are looked up now, not at the sample: a root that exited since and
/// whose PID a new agent process took would be named after that process.
async fn activity(State(s): State<Arc<Shared>>) -> Json<crate::Activity> {
    let mut activity = s.activity.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    if activity.trees.is_empty() {
        return Json(activity);
    }
    let processes: BTreeMap<u32, String> =
        s.processes.list().into_iter().filter(|p| p.state == ProcessState::Running).map(|p| (p.pid, p.id)).collect();
    let services: BTreeMap<u32, String> = s
        .services
        .list()
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "activity names no services: their records are unreadable");
            Vec::new()
        })
        .into_iter()
        .filter(|service| service.state == ServiceState::Running)
        .map(|service| (service.pid, service.name))
        .collect();
    for tree in &mut activity.trees {
        tree.process = processes.get(&tree.pid).cloned();
        tree.service = services.get(&tree.pid).cloned();
    }
    Json(activity)
}
async fn list_services(State(s): State<Arc<Shared>>) -> Refusal<Json<Vec<ServiceInfo>>> {
    Ok(Json(s.services.list()?))
}
async fn service(State(s): State<Arc<Shared>>, Path(name): Path<String>) -> Refusal<Json<ServiceInfo>> {
    Ok(Json(s.services.get(&name)?))
}
async fn put_service(State(s): State<Arc<Shared>>, Path(name): Path<String>, Json(request): Json<Service>) -> Refusal<Response> {
    let environment = s.settings.lock().await.config.environment.clone();
    let (info, started) = s.services.put(&name, request, environment).await?;
    Ok((if started { StatusCode::CREATED } else { StatusCode::OK }, Json(info)).into_response())
}
async fn remove_service(
    State(s): State<Arc<Shared>>,
    Path(name): Path<String>,
    Query(query): Query<crate::query::StopQuery>,
) -> Refusal<Json<ServiceInfo>> {
    let grace = query.grace_ms.map_or(crate::service::DEFAULT_GRACE, std::time::Duration::from_millis).min(crate::service::MAX_GRACE);
    // Run to the end even if the client goes away, so a stop is never left
    // half done with its record kept.
    let stop = tokio::spawn(async move { s.services.remove(&name, grace).await });
    Ok(Json(stop.await.map_err(|e| AgentError::new("service.stop", "", ErrorKind::Other, e.to_string()))??))
}

fn sha256_header(digest: &str) -> [(header::HeaderName, header::HeaderValue); 1] {
    [(header::ETAG, header_value(format!("\"{digest}\"")))]
}
/// An upload's state as draft-ietf-httpbis-resumable-upload-12 headers.
fn upload_headers(response: &mut Response, progress: &crate::store::Progress) {
    let headers = response.headers_mut();
    headers.insert("upload-offset", header_value(progress.offset));
    headers.insert("upload-complete", header_value(if progress.complete { "?1" } else { "?0" }));
    if let Some(length) = progress.length {
        headers.insert("upload-length", header_value(length));
    }
    // The agent applies no size limit of its own; an incomplete upload is
    // kept for as long as it is not left untouched.
    let limit = progress.max_age.map_or("min-size=0".to_owned(), |age| format!("max-age={}", age.as_secs()));
    headers.insert("upload-limit", header_value(limit));
}
/// The reply to an upload creation or append. Completing it answers as the
/// blob resource does; otherwise it reports the upload's state. A refusal
/// carries the upload's current state too, with `Upload-Complete: ?1` only
/// when it came from processing the completed upload (a digest mismatch).
async fn upload_reply(s: &Shared, digest: &str, status: StatusCode, result: Refusal<crate::store::Progress>) -> Response {
    let (mut response, progress) = match result {
        Ok(progress) if progress.complete => {
            let written = Written { sha256: digest.to_owned(), size: progress.offset };
            ((StatusCode::CREATED, [(header::LOCATION, header_value(format!("/blobs/{digest}")))], Json(written)).into_response(), progress)
        }
        Ok(progress) => ((status, [(header::LOCATION, header_value(format!("/uploads/{digest}")))]).into_response(), progress),
        Err(error) => {
            let processed = error.kind == ErrorKind::DigestMismatch;
            let state = s.store.state(digest).await.ok().flatten().unwrap_or_default();
            (error.into_response(), crate::store::Progress { complete: processed, ..state })
        }
    };
    upload_headers(&mut response, &progress);
    response
}
/// Offset retrieval (draft section 4.3).
async fn upload_offset(
    State(s): State<Arc<Shared>>,
    Path(digest): Path<String>,
    Extension(arrival): Extension<Arrival>,
) -> Refusal<Response> {
    let missing = || AgentError::new("upload.stat", &digest, ErrorKind::NotFound, "no upload of this digest");
    let progress = s.store.offset(&digest, Some(arrival)).await?.ok_or_else(missing)?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    upload_headers(&mut response, &progress);
    response.headers_mut().insert(header::CACHE_CONTROL, header_value("no-store"));
    Ok(response)
}
/// Upload creation (draft section 4.2), targeting the blob the bytes become.
/// Without `Upload-Complete` it is a conventional upload of the whole blob.
async fn create_upload(
    State(s): State<Arc<Shared>>,
    Path(digest): Path<String>,
    Extension(arrival): Extension<Arrival>,
    headers: HeaderMap,
    body: Body,
) -> Refusal<Response> {
    const OP: &str = "upload.create";
    crate::files::require_octet_stream(OP, std::path::Path::new(&digest), &headers, &["application/octet-stream"])?;
    let complete = sf_boolean(&headers, "upload-complete").unwrap_or(true);
    let length = sf_integer(&headers, "upload-length");
    let append = crate::store::Append { digest: digest.clone(), create: true, offset: 0, complete, length, arrival };
    let result = s.store.append(append, body).await;
    Ok(upload_reply(&s, &digest, StatusCode::CREATED, result).await)
}
/// Upload append (draft section 4.4).
async fn append_upload(
    State(s): State<Arc<Shared>>,
    Path(digest): Path<String>,
    Extension(arrival): Extension<Arrival>,
    headers: HeaderMap,
    body: Body,
) -> Refusal<Response> {
    const OP: &str = "upload.append";
    crate::files::require_octet_stream(OP, std::path::Path::new(&digest), &headers, &["application/partial-upload"])?;
    let required = |name| AgentError::new(OP, &digest, ErrorKind::InvalidInput, format!("{name} is required"));
    let offset = sf_integer(&headers, "upload-offset").ok_or_else(|| required("Upload-Offset"))?;
    let complete = sf_boolean(&headers, "upload-complete").ok_or_else(|| required("Upload-Complete"))?;
    let length = sf_integer(&headers, "upload-length");
    let append = crate::store::Append { digest: digest.clone(), create: false, offset, complete, length, arrival };
    let result = s.store.append(append, body).await;
    Ok(upload_reply(&s, &digest, StatusCode::NO_CONTENT, result).await)
}
/// Upload cancellation (draft section 4.5).
async fn remove_upload(
    State(s): State<Arc<Shared>>,
    Path(digest): Path<String>,
    Extension(arrival): Extension<Arrival>,
) -> Refusal<StatusCode> {
    s.store.cancel(&digest, Some(arrival)).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn blob_size(State(s): State<Arc<Shared>>, Path(digest): Path<String>) -> Refusal<Response> {
    let size =
        s.store.blob_size(&digest).await?.ok_or_else(|| AgentError::new("blob.stat", &digest, ErrorKind::NotFound, "no such blob"))?;
    let mut response = (StatusCode::OK, sha256_header(&digest)).into_response();
    response.headers_mut().insert(header::CONTENT_LENGTH, header_value(size));
    Ok(response)
}
async fn remove_blob(
    State(s): State<Arc<Shared>>,
    Path(digest): Path<String>,
    Extension(arrival): Extension<Arrival>,
) -> Refusal<StatusCode> {
    s.store.remove_blob(&digest, Some(arrival)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /upgrade?sha256=`, with an optional JSON [`Activation`] body: make
/// the completed upload the candidate, drain, then re-exec. Part of the
/// frozen upgrade path, so the body ignores fields it does not know.
async fn activate_upgrade(State(s): State<Arc<Shared>>, Query(query): Query<DigestQuery>, body: bytes::Bytes) -> Refusal<Response> {
    const OP: &str = "upgrade.activate";
    let activation: Activation = if body.is_empty() {
        Activation::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| AgentError::new(OP, "body", ErrorKind::InvalidInput, format!("malformed activation: {e}")))?
    };
    let _guard = s.upgrade.lock().await;
    let path = crate::upgrade::activate(&s.executable, &s.store, &query.sha256).await?;
    // The drain holds the upgrade lock, so it is bounded whatever the request asks.
    let drain = std::time::Duration::from_millis(activation.drain_ms).min(MAX_DRAIN);
    let running = s.processes.drain(drain).await;
    if !running.is_empty() {
        tracing::warn!(count = running.len(), "processes still running at the drain limit lose their handles at re-exec");
    }
    let running = running.into_iter().map(|p| RunningProcess { id: p.id, pid: p.pid, program: p.program }).collect();
    let tx = s.restart.clone();
    tokio::spawn(async move {
        // Activation acknowledgement is advisory: clients reconnect and verify hello.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let _ = tx.send(path).await;
    });
    Ok((StatusCode::ACCEPTED, Json(Activated { sha256: query.sha256, running })).into_response())
}
/// The longest drain an activation may ask for.
const MAX_DRAIN: std::time::Duration = std::time::Duration::from_secs(60);
/// `GET /control` with `Upgrade: drydock-control` on HTTP/1.1: the
/// connection becomes one serving every route, HTTP/1.1 or HTTP/2 as its
/// next bytes say. A host that has read a matching hello over the frozen
/// upgrade path carries on over the current wire on the same connection.
async fn control(State(s): State<Arc<Shared>>, mut request: axum::extract::Request) -> Refusal<Response> {
    let refused = || {
        AgentError::new(
            "control.upgrade",
            "/control",
            ErrorKind::InvalidInput,
            format!("the control connection is a GET with Connection: upgrade and Upgrade: {CONTROL}"),
        )
    };
    let token = |name: header::HeaderName, token: &str| {
        request
            .headers()
            .get_all(name)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .any(|value| value.split(',').any(|item| item.trim().eq_ignore_ascii_case(token)))
    };
    if !token(header::CONNECTION, "upgrade") || !token(header::UPGRADE, CONTROL) {
        return Err(refused());
    }
    let on_upgrade = request.extensions_mut().remove::<hyper::upgrade::OnUpgrade>().ok_or_else(refused)?;
    let router = router(s.clone());
    let mut controls = s.controls.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // Reap finished connections without retaining an unbounded history.
    while controls.try_join_next().is_some() {}
    controls.spawn(async move {
        match http::upgraded(on_upgrade).await {
            Ok(stream) => {
                if let Err(error) = http::serve(stream, router).await {
                    tracing::debug!(%error, "control connection ended");
                }
            }
            Err(error) => tracing::warn!(%error, "control connection did not upgrade"),
        }
    });
    Ok((StatusCode::SWITCHING_PROTOCOLS, [(header::CONNECTION, "upgrade"), (header::UPGRADE, CONTROL)]).into_response())
}
async fn confirm_upgrade(State(s): State<Arc<Shared>>) -> Refusal<StatusCode> {
    let _guard = s.upgrade.lock().await;
    crate::upgrade::confirm(&s.executable).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::PermissionsExt;
    async fn agent(dir: &std::path::Path) -> (drydock_transport::MemoryDialer, Agent) {
        let (dialer, listener) = drydock_transport::memory();
        (dialer, Agent::new(listener, "build".into(), dir.join("agent")))
    }
    fn forward(id: &str, unix: PathBuf) -> OutwardForward {
        OutwardForward { id: id.into(), unix, tcp: None, user: None }
    }
    // A finished listener is rebuilt even when the desired forward is identical.
    // Aborting the task stands in for a fatal listener boundary failure.
    #[tokio::test]
    async fn identical_forward_recovers_finished_listener() {
        let dir = tempfile::tempdir().unwrap();
        let (_host, agent) = agent(dir.path()).await;
        let f = forward("recover", dir.path().join("socket"));
        put_outward(State(agent.shared.clone()), Path(f.id.clone()), Json(f.clone())).await.unwrap();
        {
            let mut settings = agent.shared.settings.lock().await;
            let listener = settings.outward.get_mut("recover").unwrap();
            listener.task.abort();
            while !listener.task.is_finished() {
                tokio::task::yield_now().await;
            }
        }
        put_outward(State(agent.shared.clone()), Path(f.id.clone()), Json(f.clone())).await.unwrap();
        let _stream = tokio::net::UnixStream::connect(f.unix).await.unwrap();
        let announced = || {
            agent
                .shared
                .events
                .after(None)
                .0
                .iter()
                .any(|record| matches!(&record.event, crate::events::Event::OutwardConnection { forward, .. } if forward == "recover"))
        };
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !announced() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
    // Dropping the run future ends the control connections it served, as the
    // agent process dying would: a host's client stops getting answers.
    #[tokio::test]
    async fn dropping_run_closes_control_connections() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let (host, listener) = drydock_transport::memory();
        let agent = Agent::new(listener, format!("{:x}", Sha256::digest(b"agent")), dir.path().join("agent"));
        let run = tokio::spawn(agent.run());
        let timeout = std::time::Duration::from_secs(5);
        let client = crate::Client::connect_current(|| host.connect(), &Platform::current(), &b"agent"[..], timeout).await.unwrap();
        client.processes().await.unwrap();
        run.abort();
        let _ = run.await;
        let after = tokio::time::timeout(std::time::Duration::from_secs(2), client.processes()).await;
        assert!(after.expect("a request to a dropped agent never hangs").is_err());
    }
    // Real filesystem boundary: if backup linking fails, activation must retain
    // both the uploaded image and previous rollback, and activation alone retries.
    #[tokio::test]
    async fn partial_activation_failure_retains_upload_and_previous() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let (_host, agent) = agent(dir.path()).await;
        let executable = dir.path().join("agent");
        let previous = executable.with_extension("prev");
        std::fs::write(&previous, b"previous rollback").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"new image"));
        let blob = agent.shared.store.blob(&digest).unwrap();
        std::fs::write(&blob, b"new image").unwrap();
        let query = || Query(DigestQuery { sha256: digest.clone() });
        let refused = activate_upgrade(State(agent.shared.clone()), query(), bytes::Bytes::new()).await.unwrap_err();
        assert_eq!(refused.operation, "upgrade.activate");
        assert_eq!(refused.kind, ErrorKind::NotFound);
        assert!(refused.subject.ends_with("agent"), "{refused}");
        let upgrade = executable.with_extension("upgrade");
        assert_eq!(std::fs::read(&blob).unwrap(), b"new image", "the upload must survive failed linking");
        assert_eq!(std::fs::read(&previous).unwrap(), b"previous rollback");
        std::fs::write(&executable, b"current image").unwrap();
        activate_upgrade(State(agent.shared.clone()), query(), bytes::Bytes::new()).await.unwrap();
        assert_eq!(std::fs::read(&executable).unwrap(), b"current image");
        assert_eq!(std::fs::read(&upgrade).unwrap(), b"new image");
        assert_eq!(std::fs::read(previous).unwrap(), b"current image");
    }

    // Egress stays enforced across an upgrade: neither the re-exec nor the
    // next agent's startup removes the capture table. The new agent takes it
    // over, and the first configuration replaces it, here with open egress,
    // which removes the redirects once. The nft stand-in records transactions.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn redirects_stay_across_reexec_until_a_configuration_replaces_them() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let nft = dir.path().join("nft");
        // `list` finds the table installed; anything else is a transaction.
        std::fs::write(&nft, "#!/bin/sh\n[ \"$1\" = list ] && exit 0\ncat >> \"$0.log\"\nprintf -- '--\\n' >> \"$0.log\"\n").unwrap();
        std::fs::set_permissions(&nft, std::fs::Permissions::from_mode(0o755)).unwrap();
        let log = nft.with_extension("log");
        let transactions = || std::fs::read_to_string(&log).unwrap_or_default();
        let stand_in = || crate::egress::System { nft: nft.clone(), ca: dir.path().join("ca.pem"), ..Default::default() };
        let started = |agent: &Agent| {
            let shared = agent.shared.clone();
            async move {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !shared.settings.lock().await.inherited {
                    assert!(std::time::Instant::now() < deadline, "the agent never took the redirects over");
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }
        };
        std::fs::write(dir.path().join("agent"), b"current image").unwrap();
        let (_host, mut first) = agent(dir.path()).await;
        Arc::get_mut(&mut first.shared).unwrap().egress_system = stand_in();
        let shared = first.shared.clone();
        let wait = started(&first);
        let running = tokio::spawn(first.run());
        wait.await;
        let digest = format!("{:x}", Sha256::digest(b"new image"));
        std::fs::write(shared.store.blob(&digest).unwrap(), b"new image").unwrap();
        activate_upgrade(State(shared.clone()), Query(DigestQuery { sha256: digest }), bytes::Bytes::new()).await.unwrap();
        let candidate = tokio::time::timeout(std::time::Duration::from_secs(5), running).await.unwrap().unwrap().unwrap();
        assert_eq!(candidate, dir.path().join("agent.upgrade"));
        assert_eq!(transactions(), "", "neither startup nor the re-exec may remove redirects");
        let (_host, mut next) = agent(dir.path()).await;
        Arc::get_mut(&mut next.shared).unwrap().egress_system = stand_in();
        let shared = next.shared.clone();
        let wait = started(&next);
        let running = tokio::spawn(next.run());
        wait.await;
        assert_eq!(transactions(), "", "the next agent takes the redirects over");
        configure(State(shared.clone()), HeaderMap::new(), Json(Configuration::default())).await.unwrap();
        assert_eq!(transactions(), "add table inet drydock_egress\nflush table inet drydock_egress\n--\n");
        configure(State(shared.clone()), HeaderMap::new(), Json(Configuration::default())).await.unwrap();
        assert_eq!(transactions().matches("--").count(), 1, "replaced redirects are no longer inherited");
        running.abort();
    }
    // An agent whose nft finds no capture table inherits nothing: its first
    // configuration without egress touches nft no more than before.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn without_an_installed_table_nothing_is_inherited() {
        let dir = tempfile::tempdir().unwrap();
        let nft = dir.path().join("nft");
        std::fs::write(&nft, "#!/bin/sh\n[ \"$1\" = list ] && exit 1\ncat >> \"$0.log\"\n").unwrap();
        std::fs::set_permissions(&nft, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (_host, mut agent) = agent(dir.path()).await;
        Arc::get_mut(&mut agent.shared).unwrap().egress_system =
            crate::egress::System { nft: nft.clone(), ca: dir.path().join("ca.pem"), ..Default::default() };
        let shared = agent.shared.clone();
        let running = tokio::spawn(agent.run());
        // Startup sweeps the store after probing nft; wait for a served route.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(!shared.settings.lock().await.inherited);
        configure(State(shared.clone()), HeaderMap::new(), Json(Configuration::default())).await.unwrap();
        assert!(!nft.with_extension("log").exists(), "no transaction without an inherited table");
        running.abort();
    }
    // Activation rehashes the upload as it copies it out of the store, so
    // bytes changed on disk since the upload are refused (422) and discarded
    // rather than executed.
    #[tokio::test]
    async fn activation_refuses_an_upload_corrupted_on_disk() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let (_host, agent) = agent(dir.path()).await;
        let executable = dir.path().join("agent");
        std::fs::write(&executable, b"current image").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"new image"));
        std::fs::write(agent.shared.store.blob(&digest).unwrap(), b"bad image").unwrap();
        let refused = activate_upgrade(State(agent.shared.clone()), Query(DigestQuery { sha256: digest.clone() }), bytes::Bytes::new())
            .await
            .unwrap_err();
        assert_eq!((refused.operation.as_str(), refused.kind, refused.status), ("upgrade.activate", ErrorKind::DigestMismatch, 422));
        assert!(refused.message.contains(&digest), "{refused}");
        assert_eq!(agent.shared.store.blob_size(&digest).await.unwrap(), None, "the corrupted upload is discarded");
        assert!(!executable.with_extension("upgrade").exists());
        assert!(!executable.with_extension("probation").exists());
        assert_eq!(std::fs::read(&executable).unwrap(), b"current image");
    }

    // A process-boundary nft stand-in records the last committed transaction.
    // Fail once after real capture preparation and once after nft installation;
    // both refusals must free every port and preserve configuration/nft state.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn egress_configuration_failures_release_ports_and_restore_nft() {
        // In a process of its own: a process that another test here forks has copies
        // of the agent's listeners until its exec, and would hold their ports.
        const ALONE: &str = "DRYDOCK_TEST_EGRESS_PORTS_ALONE";
        if std::env::var_os(ALONE).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "server::tests::egress_configuration_failures_release_ports_and_restore_nft", "--nocapture"])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && said.contains("1 passed"), "{said}{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        for fail_persist in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (_host, mut agent) = agent(dir.path()).await;
            let nft = dir.path().join("nft");
            std::fs::write(
                &nft,
                r#"#!/bin/sh
set -eu
cat > "$0.state"
cat "$0.state" >> "$0.log"
printf '\n--transaction--\n' >> "$0.log"
"#,
            )
            .unwrap();
            std::fs::set_permissions(&nft, std::fs::Permissions::from_mode(0o755)).unwrap();
            let initial_rules = "add table inet drydock_egress\nflush table inet drydock_egress\n";
            let state_path = dir.path().join("nft.state");
            let log_path = dir.path().join("nft.log");
            std::fs::write(&state_path, initial_rules).unwrap();
            std::fs::write(&log_path, "").unwrap();
            let ca = dir.path().join("ca.pem");
            if fail_persist {
                std::fs::create_dir(&ca).unwrap();
            }
            // No other process can take these, so the checks below find what the agent holds.
            let claimed = crate::ClaimedPorts::new().unwrap();
            let ports = claimed.ports;
            Arc::get_mut(&mut agent.shared).unwrap().egress_system = crate::egress::System { nft, ca, ports };
            if !fail_persist {
                // Refused before any listener is prepared: a forward holds a capture port.
                let f = OutwardForward {
                    id: "dns".into(),
                    unix: dir.path().join("forward"),
                    tcp: Some((std::net::Ipv4Addr::LOCALHOST, ports.dns).into()),
                    user: None,
                };
                put_outward(State(agent.shared.clone()), Path(f.id.clone()), Json(f)).await.unwrap();
            }
            let previous = Configuration { environment: [("OLD".into(), "kept".into())].into(), ..Configuration::default() };
            configure(State(agent.shared.clone()), HeaderMap::new(), Json(previous.clone())).await.unwrap();
            let rejected = Configuration {
                egress: Some(crate::Egress { upstream: "proxy".into(), authorization: None }),
                ca: "new bundle".into(),
                ..Configuration::default()
            };
            let error = configure(State(agent.shared.clone()), HeaderMap::new(), Json(rejected)).await.unwrap_err();
            if fail_persist {
                assert_eq!(error.operation, "egress.ca");
            } else {
                assert_eq!((error.kind, error.status), (ErrorKind::Conflict, 409));
                assert!(error.message.contains("dns"), "{error}");
                remove_outward(State(agent.shared.clone()), Path("dns".into())).await.unwrap();
            }
            let settings = agent.shared.settings.lock().await;
            assert_eq!(settings.config, previous);
            assert!(settings.capture.is_none());
            assert!(settings.outward.is_empty());
            assert_eq!(std::fs::read_to_string(&state_path).unwrap(), initial_rules);
            let log = std::fs::read_to_string(&log_path).unwrap();
            if fail_persist {
                assert_eq!(log.matches("--transaction--").count(), 2);
                assert!(log.contains("meta l4proto tcp redirect"));
                assert!(log.ends_with(&format!("{initial_rules}\n--transaction--\n")));
            } else {
                assert!(log.is_empty(), "preparation refusal must not touch nft");
            }
            // The agent has released every port before replying, so a caller
            // can retry at once. SO_REUSEADDR, as the agent binds, still
            // refuses a live listener.
            let listen = |address: std::net::SocketAddr| {
                let socket = socket2::Socket::new(socket2::Domain::for_address(address), socket2::Type::STREAM, None).unwrap();
                socket.set_reuse_address(true).unwrap();
                socket
                    .bind(&address.into())
                    .unwrap_or_else(|error| panic!("{address} is still held (fail_persist {fail_persist}): {error}"));
                socket
            };
            let wildcard = |port| (std::net::Ipv6Addr::UNSPECIFIED, port).into();
            let _dns = listen(wildcard(ports.dns));
            let _capture = listen(wildcard(ports.capture));
            let _proxy = listen((std::net::Ipv4Addr::LOCALHOST, ports.proxy).into());
            let _udp = std::net::UdpSocket::bind(("::", ports.dns)).unwrap();
        }
    }
}
