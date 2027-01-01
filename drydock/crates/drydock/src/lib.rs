//! Managed host lifecycle, injected runtime detection, and credential refresh.
//! Dropping a HostHandle cancels supervision and ends its managed host, with what that started.
pub mod agent;
pub mod api;
pub mod config;
pub mod conformance;
pub mod credentials;
pub mod daemon;
pub mod exposures;
pub mod launch;
pub mod local;
mod program;
pub mod runtime;
pub mod shell;
pub mod staging;
pub mod validate;
use api::{ConfigUpdate, ProviderApi};
use client::Client;
use credentials::*;
pub use drydock_client as client;
use drydock_protocol::*;
use program::Masker;
use rigging_process::helper::{Helper, Restart, Run, Runs, State};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::sync::watch;

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostConnection {
    /// The host inherits this process's environment.
    Managed {
        command: Vec<String>,
        runtime: Option<String>,
    },
    ExternalUnix {
        path: PathBuf,
    },
    External {
        url: String,
        token_file: PathBuf,
    },
}
#[derive(Clone, Serialize, Deserialize)]
pub struct HostSpec {
    pub name: String,
    pub connection: HostConnection,
    /// The providers this host serves. Their credentials are resolved by the
    /// server, never sent to the host as configuration.
    pub configuration: Configuration,
    /// Where each provider's credential comes from, keyed by provider name.
    #[serde(default)]
    pub credentials: BTreeMap<String, CredentialReference>,
}
#[async_trait::async_trait]
pub trait ToolDetector: Send + Sync {
    async fn available(&self, tool: &str) -> bool;
}
/// Finds tools on `PATH`. On Windows a tool is any file, named as given or
/// with `.exe`, since there is no executable bit.
pub struct PathDetector;
#[async_trait::async_trait]
impl ToolDetector for PathDetector {
    async fn available(&self, tool: &str) -> bool {
        #[cfg(unix)]
        let executable = |p: &Path| p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        #[cfg(not(unix))]
        let executable = |p: &Path| {
            let mut exe = p.as_os_str().to_owned();
            exe.push(std::env::consts::EXE_SUFFIX);
            p.is_file() || Path::new(&exe).is_file()
        };
        if tool.contains(std::path::is_separator) {
            return executable(Path::new(tool));
        }
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .any(|path| executable(&path.join(tool)))
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct HostStatus {
    pub loadable_modules: Vec<LoadableModule>,
    pub readiness: Readiness,
    pub providers: Vec<ProviderDeclaration>,
    /// Providers whose configuration the host or drydockd refused, each with
    /// the refusal as its readiness. The host's other providers are configured.
    pub refused: BTreeMap<String, Readiness>,
    /// Incremented only after successful handshake/configuration of a new process.
    pub generation: u64,
}
impl HostStatus {
    fn new(readiness: Readiness, generation: u64) -> Self {
        Self { readiness, loadable_modules: Vec::new(), providers: Vec::new(), refused: BTreeMap::new(), generation }
    }
}
/// The readiness of a provider whose configuration was refused, for `reason`.
pub fn configuration_refused(reason: &str) -> Readiness {
    Readiness::Unknown { reason: format!("configuration refused: {reason}") }
}
/// A refusal of the configuration itself, as against a host that cannot
/// answer or any other failure, which is the host's.
fn refusal(error: &client::Error) -> Option<String> {
    match error {
        client::Error::Protocol(error @ ProtocolError::Refused { .. }) => Some(error.to_string()),
        _ => None,
    }
}
/// Whose document a host's configuration is, when providers are configured on it.
#[derive(Clone, Copy)]
pub(crate) enum Document<'a> {
    /// drydockd's own: each configure replaces it. `kept` are the providers
    /// the host accepted last time.
    Owned { kept: &'a std::collections::BTreeSet<String> },
    /// Shared with providers drydockd does not own, such as an external
    /// host's live ones: each provider is added by merge patch, and nothing
    /// else on the host changes.
    Shared,
}
/// Configure each provider of `configuration` on the host and then in
/// `runtime`, one at a time, so a provider either refuses leaves the others
/// configured. Returns each refused provider with its reason; any other
/// failure is the host's.
///
/// On an owned document the whole document goes first, in one call, or, when
/// some were refused last time, the `kept` ones do, so a host still holding
/// them keeps them, and their state. Only after a refusal is each remaining
/// provider tried on its own, each trial replacing the document with those
/// accepted so far and it: O(n) calls, each re-validating the accepted ones,
/// which a document of a few providers affords.
pub(crate) async fn configure_each(
    host: &Client,
    runtime: &runtime::Runtime,
    configuration: &Configuration,
    document: Document<'_>,
) -> Result<BTreeMap<String, String>, client::Error> {
    let for_host = |providers: &BTreeMap<String, ProviderConfiguration>| Configuration {
        providers: providers.iter().map(|(name, p)| (name.clone(), p.for_host())).collect(),
    };
    let mut refused = BTreeMap::new();
    let mut accepted = BTreeMap::new();
    if let Document::Owned { kept } = document {
        // The whole document at once, or, when some were refused last time, those that were not.
        let first: BTreeMap<_, _> = if kept.is_empty() {
            configuration.providers.clone()
        } else {
            configuration.providers.iter().filter(|(name, _)| kept.contains(*name)).map(|(n, p)| (n.clone(), p.clone())).collect()
        };
        match host.configure(ConfigUpdate::Replace(for_host(&first))).await {
            Ok(()) => accepted = first,
            Err(error) if refusal(&error).is_some() => {}
            Err(error) => return Err(error),
        }
    }
    for (name, p) in &configuration.providers {
        if accepted.contains_key(name) {
            continue;
        }
        let update = match document {
            Document::Owned { .. } => {
                let mut trial = accepted.clone();
                trial.insert(name.clone(), p.clone());
                ConfigUpdate::Replace(for_host(&trial))
            }
            Document::Shared => ConfigUpdate::MergePatch(serde_json::json!({ "providers": { name: p.for_host() } })),
        };
        match host.configure(update).await {
            Ok(()) => {
                accepted.insert(name.clone(), p.clone());
            }
            Err(error) => match refusal(&error) {
                Some(reason) => {
                    refused.insert(name.clone(), reason);
                }
                None => return Err(error),
            },
        }
    }
    // The runtime's own checks refuse per provider too. The host keeps a
    // provider the runtime refuses, but nothing routes to it.
    let mut configured = BTreeMap::new();
    for (name, p) in accepted {
        let mut trial = configured.clone();
        trial.insert(name.clone(), p.clone());
        match runtime.configure(ConfigUpdate::Replace(Configuration { providers: trial })).await {
            Ok(()) => {
                configured.insert(name, p);
            }
            Err(error @ ProtocolError::Refused { .. }) => {
                refused.insert(name, error.to_string());
            }
            Err(error) => return Err(client::Error::Protocol(error)),
        }
    }
    Ok(refused)
}
pub struct HostHandle {
    pub client: runtime::Runtime,
    /// The host's own API, without the runtime's admission and budgets.
    pub host: Client,
    pub status: watch::Receiver<HostStatus>,
    instances: Vec<String>,
    /// Instances carried while the host runs, configured again after it restarts.
    carried: Carried,
    /// Ends supervision, which holds the host's status until its program has ended.
    stop: watch::Sender<bool>,
}
type Carried = Arc<std::sync::Mutex<BTreeMap<String, ProviderConfiguration>>>;
impl Drop for HostHandle {
    fn drop(&mut self) {
        self.stop.send_replace(true);
        self.client.stop();
    }
}
impl HostHandle {
    /// End supervision, and return once a managed host and what it started have ended.
    pub async fn stop(&self) {
        self.stop.send_replace(true);
        let mut status = self.status.clone();
        while status.changed().await.is_ok() {}
    }
    /// Configure `name` on the host, now and after each restart.
    pub async fn carry(&self, name: &str, configuration: ProviderConfiguration) -> Result<(), client::Error> {
        let patch = serde_json::json!({ "providers": { name: &configuration } });
        self.client.configure(ConfigUpdate::MergePatch(patch)).await.map_err(client::Error::Protocol)?;
        // Held once configured, so supervision never takes the host for restarted meanwhile.
        self.carried.lock().unwrap().insert(name.to_owned(), configuration);
        Ok(())
    }
    /// Forget a carried instance, returning its environments, each recorded gone for `cause`.
    pub async fn uncarry(&self, name: &str, cause: Option<GoneCause>) -> Vec<Environment> {
        self.carried.lock().unwrap().remove(name);
        let known = self.client.remove(name, cause).await;
        let _ = self.host.configure(ConfigUpdate::MergePatch(serde_json::json!({ "providers": { name: null } }))).await;
        known
    }
    /// Configured instances remain visible even when no host can answer hello.
    pub fn instances(&self) -> BTreeMap<String, Readiness> {
        let status = self.status.borrow();
        self.instances
            .iter()
            .map(|name| {
                let readiness = if matches!(status.readiness, Readiness::Ready) {
                    status
                        .providers
                        .iter()
                        .find(|p| &p.provider == name)
                        .map(|p| p.readiness.clone())
                        .or_else(|| status.refused.get(name).cloned())
                        .unwrap_or(Readiness::Unknown { reason: "instance absent from hello".into() })
                } else {
                    status.readiness.clone()
                };
                (name.clone(), readiness)
            })
            .collect()
    }

    pub async fn ready(&mut self, timeout: Duration) -> Result<HostStatus, client::Error> {
        tokio::time::timeout(timeout, async {
            loop {
                let status = self.status.borrow().clone();
                match status.readiness {
                    Readiness::Ready => return Ok(status),
                    Readiness::VersionMismatch { .. } => return Err(client::Error::VersionMismatch),
                    Readiness::MissingCredential { .. } => return Err(client::Error::NotReady(status.readiness)),
                    _ => {}
                }
                self.status.changed().await.map_err(|_| client::Error::Transport("host supervision stopped".into()))?;
            }
        })
        .await
        .map_err(|_| client::Error::ReadinessTimeout(self.status.borrow().readiness.clone()))?
    }
}
/// Ends the host still serving `socket`, with what it started. The caller holds the host's lease,
/// which its supervisor held for as long as that lived: both it and the host's guardian were killed.
#[cfg(unix)]
async fn end_left_host(name: &str, socket: &Path) {
    let Ok(connection) = tokio::net::UnixStream::connect(socket).await else { return };
    let pid = connection.peer_cred().ok().and_then(|peer| peer.pid());
    // Open, it could keep the host from ending when asked.
    drop(connection);
    let Some(pid) = pid else { return };
    tracing::warn!(host = %name, pid, "ending a host whose drydockd was killed");
    if let Err(error) = rigging_process::helper::end_left(pid).await {
        tracing::warn!(host = %name, pid, %error, "the host left was not ended");
    }
}
#[derive(Clone)]
pub struct Supervisor {
    pub runtime_directory: PathBuf,
    pub detector: Arc<dyn ToolDetector>,
    pub credentials: Arc<dyn CredentialSource>,
    pub refresh_interval: Duration,
    /// The wait before a managed host that ended is started again; it doubles to 30 s.
    pub restart_delay: Duration,
    pub request_timeout: Duration,
    /// Where each host's runtime keeps what outlives a restart, such as relay cursors.
    pub state_directory: Option<PathBuf>,
}
impl Supervisor {
    pub fn new(runtime_directory: PathBuf, credentials: Arc<dyn CredentialSource>) -> Self {
        Self {
            runtime_directory,
            detector: Arc::new(PathDetector),
            credentials,
            refresh_interval: Duration::from_secs(1),
            restart_delay: Duration::from_millis(100),
            request_timeout: Duration::from_secs(30),
            state_directory: None,
        }
    }
    pub async fn start(&self, spec: HostSpec) -> Result<HostHandle, client::Error> {
        if spec.name.is_empty() || !spec.name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') {
            return Err(client::Error::InvalidRequest(format!("host name {:?} must be ASCII letters, digits, - or _", spec.name)));
        }
        let runtime_directory = std::path::absolute(&self.runtime_directory)
            .map_err(|e| client::Error::InvalidRequest(format!("host runtime directory: {e}")))?;
        // Own a private directory; never chmod an existing directory or follow a symlink.
        let socket = local::endpoint(&runtime_directory, &spec.name);
        let mut lease = None;
        let client = match &spec.connection {
            HostConnection::Managed { command, .. } => {
                if command.is_empty() {
                    return Err(client::Error::InvalidRequest("managed host command is empty".into()));
                }
                match tokio::fs::create_dir(&self.runtime_directory).await {
                    #[cfg(unix)]
                    Ok(()) => tokio::fs::set_permissions(&self.runtime_directory, std::fs::Permissions::from_mode(0o700))
                        .await
                        .map_err(|e| client::Error::Transport(format!("host runtime directory: {e}")))?,
                    // No mode bits to set: the host's pipe is this account's alone.
                    #[cfg(not(unix))]
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(client::Error::Transport(format!("host runtime directory: {e}"))),
                }
                let metadata = tokio::fs::symlink_metadata(&self.runtime_directory)
                    .await
                    .map_err(|e| client::Error::Transport(format!("host runtime directory: {e}")))?;
                if !metadata.is_dir() || !local::private(&metadata) {
                    return Err(client::Error::InvalidRequest(
                        "host runtime directory must be a private directory owned by this user".into(),
                    ));
                }
                let lock = local::private_file()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(self.runtime_directory.join(format!("{}.lock", spec.name)))
                    .map_err(|e| client::Error::InvalidRequest(format!("host lease: {e}")))?;
                lock.try_lock().map_err(|_| client::Error::InvalidRequest(format!("host {} is supervised elsewhere", spec.name)))?;
                lease = Some(lock);
                // No other supervisor is alive, so what still answers is a host left by one.
                #[cfg(unix)]
                end_left_host(&spec.name, &socket).await;
                // Never steal the pathname of an endpoint that is served all the same.
                if rigging_stream::local::connect(&socket).await.is_ok() {
                    return Err(client::Error::InvalidRequest(format!("host socket {} is already served", socket.display())));
                }
                Client::local(&socket)?
            }
            HostConnection::ExternalUnix { path } => Client::local(path)?,
            HostConnection::External { url, token_file } => Client::external(url, read_bearer_token(token_file).await?)?,
        };
        let client = client.with_request_timeout(self.request_timeout);
        let (status, receiver) = watch::channel(HostStatus::new(Readiness::Unknown { reason: "connecting".into() }, 0));
        let mut supervisor = self.clone();
        supervisor.runtime_directory = runtime_directory;
        let host_client = client.clone();
        let mut public_client = runtime::Runtime::new(Default::default()).with_request_timeout(self.request_timeout);
        if let Some(directory) = &self.state_directory {
            public_client = public_client.with_state_directory(directory.clone());
        }
        let policy = public_client.clone();
        let instances = spec.configuration.providers.keys().cloned().collect();
        let carried = Carried::default();
        let held = carried.clone();
        let (stop, mut stopped) = watch::channel(false);
        tokio::spawn(async move {
            let _lease = lease;
            let mut program = None;
            tokio::select! {
                _ = stopped.wait_for(|stopped| *stopped) => {}
                () = supervisor.run(spec, held, socket, host_client, policy, &status, &mut program) => {}
            }
            // The name and the socket stay this host's until its program has ended.
            if let Some((helper, _)) = program {
                helper.stop().await;
            }
        });
        Ok(HostHandle { client: public_client, host: client, status: receiver, instances, carried, stop })
    }
    async fn refresh(
        &self,
        spec: &HostSpec,
        client: &runtime::Runtime,
        previous: &mut BTreeMap<String, Secret>,
        masker: &Masker,
        refused: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, Readiness>, client::Error> {
        let mut unavailable = BTreeMap::new();
        for (name, configured) in spec.configuration.providers.iter().filter(|(name, _)| !refused.contains_key(*name)) {
            // A provider configured without a credential holds none to deliver. Its
            // host decides whether it needs one: a module that does reports it missing.
            if configured.credential.is_none() && !spec.credentials.contains_key(name) {
                continue;
            }
            let result = async {
                let reference = spec.credentials.get(name).ok_or_else(missing_credential)?;
                let credential = self.credentials.resolve(reference).await.map_err(|_| missing_credential())?;
                if credential.value.expose().is_empty() || credential.expires_at.is_some_and(|at| at <= SystemTime::now()) {
                    return Err(missing_credential());
                }
                masker.remember(credential.value.expose());
                if previous.get(name) != Some(&credential.value) {
                    client.credential(name, credential.value.clone()).await.map_err(client::Error::Protocol)?;
                    previous.insert(name.clone(), credential.value);
                }
                Ok(())
            }
            .await;
            match result {
                Err(client::Error::Protocol(ProtocolError::CredentialRejected { .. })) => {
                    previous.remove(name);
                    unavailable.insert(name.clone(), Readiness::MissingCredential { reason: "missing credential".into() });
                }
                Err(error) => return Err(error),
                Ok(()) => {}
            }
        }
        Ok(unavailable)
    }
    /// Start a managed host's program once its runtime is installed.
    async fn program(
        &self,
        spec: &HostSpec,
        socket: &Path,
        masker: &Masker,
        status: &watch::Sender<HostStatus>,
    ) -> Result<Option<(Helper, Runs)>, String> {
        let HostConnection::Managed { command, .. } = &spec.connection else { return Ok(None) };
        while let Some(missing) = self.missing_runtime(spec).await {
            tell(status, HostStatus::new(missing, 0));
            tokio::time::sleep(self.restart_delay).await;
        }
        masker.remember_credentials(&*self.credentials, spec.credentials.values()).await;
        let restart = Restart { first: self.restart_delay, when: |_| true };
        program::start(&spec.name, command, socket, Some(&self.runtime_directory), Some(restart), masker).map(Some)
    }
    async fn missing_runtime(&self, spec: &HostSpec) -> Option<Readiness> {
        let HostConnection::Managed { runtime: Some(runtime), .. } = &spec.connection else { return None };
        (!self.detector.available(runtime).await).then(|| Readiness::MissingTool { reason: format!("missing tool: {runtime}") })
    }
    /// The next run of a managed host's program. Until there is one, `failed` and the status say
    /// how the last ended.
    async fn next_run(
        &self,
        spec: &HostSpec,
        (helper, runs): &mut (Helper, Runs),
        masker: &Masker,
        mut failed: impl FnMut(Readiness),
    ) -> Run {
        let mut program = helper.status();
        // Each end is told once: an end the last run's reader saw may be this one's already.
        program.mark_changed();
        loop {
            tokio::select! {
                biased;
                Some(Ok(run)) = runs.next() => {
                    masker.remember_credentials(&*self.credentials, spec.credentials.values()).await;
                    return run;
                }
                Ok(()) = program.changed() => {
                    let ended = match &program.borrow_and_update().state {
                        State::Waiting(ended, _) => ended.clone(),
                        _ => continue,
                    };
                    masker.remember_credentials(&*self.credentials, spec.credentials.values()).await;
                    failed(match self.missing_runtime(spec).await {
                        Some(missing) => missing,
                        None => Readiness::Unknown { reason: program::reason(&ended, "; restarting", masker) },
                    });
                }
                // It is stopped, and so is this.
                else => std::future::pending().await,
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    async fn run(
        &self,
        spec: HostSpec,
        carried: Carried,
        socket: PathBuf,
        raw_client: Client,
        client: runtime::Runtime,
        status: &watch::Sender<HostStatus>,
        program: &mut Option<(Helper, Runs)>,
    ) {
        let masker = Masker::default();
        spec.configuration.providers.values().for_each(|provider| masker.remember_settings(provider));
        let mut generation = 0;
        match self.program(&spec, &socket, &masker, status).await {
            Ok(started) => *program = started,
            Err(reason) => {
                tell(status, HostStatus::new(Readiness::Unknown { reason }, generation));
                return std::future::pending().await;
            }
        }
        // How the last run ended: a host that has not answered since still says that.
        let mut failure = None;
        loop {
            let run = match program {
                Some(program) => {
                    let failed = |readiness: Readiness| {
                        failure = Some(readiness.clone());
                        tell(status, HostStatus::new(readiness, generation));
                    };
                    Some(self.next_run(&spec, program, &masker, failed).await)
                }
                None => None,
            };
            let over = async {
                match &run {
                    Some(run) => run.over().await,
                    None => std::future::pending().await,
                }
            };
            tokio::pin!(over);
            let mut initialized = false;
            let mut previous = BTreeMap::new();
            // Refused providers, with their reasons, and those the host took.
            let mut refused = BTreeMap::new();
            let mut kept = std::collections::BTreeSet::new();
            let mut changes = self.credentials.changes();
            loop {
                let mut configuration = spec.configuration.clone();
                configuration.providers.extend(carried.lock().unwrap().clone());
                let result = async {
                    let raw_hello = raw_client.hello().await?;
                    // A host that lost its providers, for example by restarting,
                    // invalidates the server's remote providers.
                    let listed = raw_client.providers().await?;
                    if initialized
                        && configuration.providers.keys().any(|name| !refused.contains_key(name) && !listed.iter().any(|d| &d.provider == name))
                    {
                        initialized = false;
                    }
                    if !initialized {
                        client.reconnect(runtime::remote::registry(raw_client.clone(), &raw_hello)).await;
                        // One provider's refusal leaves the others configured. Runtime calls carry their own deadlines.
                        refused = configure_each(&raw_client, &client, &configuration, Document::Owned { kept: &kept })
                            .await
                            .map_err(HostFailure::Configure)?;
                        for (name, reason) in &refused {
                            tracing::warn!(host = %spec.name, provider = %name, reason = %masker.text(reason), "provider configuration refused");
                        }
                        kept = configuration.providers.keys().filter(|name| !refused.contains_key(*name)).cloned().collect();
                        generation += 1;
                        initialized = true;
                        previous.clear();
                    }
                    for provider in client.providers().await? {
                        if matches!(provider.readiness, Readiness::MissingCredential { .. }) {
                            previous.remove(&provider.provider);
                        }
                    }
                    let mut unavailable = self.refresh(&spec, &client, &mut previous, &masker, &refused).await?;
                    let mut providers = client.providers().await?;
                    for provider in &mut providers {
                        match &mut provider.readiness {
                            Readiness::Ready => {}
                            Readiness::MissingTool { reason }
                            | Readiness::MissingCredential { reason }
                            | Readiness::VersionMismatch { reason }
                            | Readiness::Unknown { reason }
                            | Readiness::ParentNotReady { reason, .. } => *reason = masker.text(reason),
                        }
                        if let Some(readiness) = unavailable.remove(&provider.provider) {
                            provider.readiness = readiness;
                        }
                    }
                    let refused = refused.iter().map(|(name, reason)| (name.clone(), configuration_refused(&masker.text(reason)))).collect();
                    Ok::<_, HostFailure>((raw_hello.loadable_modules, providers, refused))
                }
                .await;
                let readiness = match result {
                    Ok((loadable_modules, providers, refused)) => {
                        failure = None;
                        tell(status, HostStatus { readiness: Readiness::Ready, loadable_modules, providers, refused, generation });
                        None
                    }
                    // A provider's refusal is that provider's readiness
                    // (`refused` above). Any other answer the host gives to
                    // being configured fails the whole host: its reason is
                    // the host's readiness, not an unavailable host.
                    Err(HostFailure::Configure(client::Error::Protocol(error)))
                        if !matches!(error, ProtocolError::CredentialRejected { .. }) =>
                    {
                        let reason = masker.text(&format!("host configuration failed: {}", error));
                        tracing::warn!(host = %spec.name, %reason, "host configuration failed");
                        Some(Readiness::Unknown { reason })
                    }
                    Err(HostFailure::Configure(error) | HostFailure::Other(error)) => match error {
                        client::Error::VersionMismatch => {
                            Some(Readiness::VersionMismatch { reason: "incompatible hello protocol version".into() })
                        }
                        client::Error::Protocol(ProtocolError::CredentialRejected { .. }) => {
                            Some(Readiness::MissingCredential { reason: "missing credential".into() })
                        }
                        _ => Some(failure.clone().unwrap_or(Readiness::Unknown { reason: "host unavailable".into() })),
                    },
                };
                if let Some(readiness) = readiness {
                    tell(status, HostStatus::new(readiness.clone(), generation));
                    // A transient credential failure must not reconfigure a live
                    // host: doing so could discard a module's in-memory state.
                    if matches!(readiness, Readiness::Unknown { .. } | Readiness::MissingTool { .. }) {
                        initialized = false;
                        previous.clear();
                    }
                }
                tokio::select! {
                    biased;
                    () = &mut over => break,
                    _ = tokio::time::sleep(if initialized { self.refresh_interval } else { self.restart_delay }) => {},
                    changed = changes.changed() => { if changed.is_err() { tokio::time::sleep(self.refresh_interval).await; } },
                }
            }
            let readiness = failure.clone().unwrap_or(Readiness::Unknown { reason: "host exited; restarting".into() });
            tell(status, HostStatus::new(readiness, generation));
        }
    }
}
/// Replaces a host's status, telling its readers only of one that differs: a pass over the host is
/// made every second.
fn tell(status: &watch::Sender<HostStatus>, now: HostStatus) {
    status.send_if_modified(|held| {
        let differs = *held != now;
        if differs {
            *held = now;
        }
        differs
    });
}
/// Why a pass over a host failed: its configuration refused, or anything else.
enum HostFailure {
    Configure(client::Error),
    Other(client::Error),
}
impl From<client::Error> for HostFailure {
    fn from(error: client::Error) -> Self {
        Self::Other(error)
    }
}
impl From<ProtocolError> for HostFailure {
    fn from(error: ProtocolError) -> Self {
        Self::Other(error.into())
    }
}
fn missing_credential() -> client::Error {
    client::Error::Protocol(ProtocolError::CredentialRejected { reason: "missing credential".into() })
}

/// The bearer token in `path`, a 0400 or 0600 file of this user's. Windows
/// has no mode bits or owner uid to check, so there it need only be a file.
async fn read_bearer_token(path: &Path) -> Result<Secret, client::Error> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::OpenOptions::from(local::private_file().read(true).clone())
        .open(path)
        .await
        .map_err(|e| client::Error::InvalidRequest(format!("bearer token file: {e}")))?;
    let metadata = file.metadata().await.map_err(|e| client::Error::InvalidRequest(format!("bearer token file: {e}")))?;
    #[cfg(unix)]
    let private = matches!(metadata.permissions().mode() & 0o7777, 0o400 | 0o600) && metadata.uid() == rustix::process::geteuid().as_raw();
    #[cfg(not(unix))]
    let private = true;
    // Validate the descriptor we will read, rather than a pathname that could
    // be replaced between metadata and open.
    if !metadata.is_file() || !private {
        return Err(client::Error::InvalidRequest("bearer token file must be a 0400 or 0600 file owned by this user".into()));
    }
    let mut token = String::new();
    file.take(65537).read_to_string(&mut token).await.map_err(|e| client::Error::InvalidRequest(format!("bearer token file: {e}")))?;
    if token.len() > 65536 {
        return Err(client::Error::InvalidRequest("bearer token exceeds 64 KiB".into()));
    }
    let token = token.trim_end_matches(['\r', '\n']);
    if token.is_empty() || token.bytes().any(|c| c.is_ascii_whitespace() || c.is_ascii_control()) {
        return Err(client::Error::InvalidRequest("bearer token is empty or contains whitespace".into()));
    }
    Ok(Secret::new(token))
}

#[cfg(test)]
mod tests {
    use super::*;
    // Glue: readiness errors retain the observed cause, and timeout is distinct
    // from a failed transport. No network or process is needed for this mapping.
    #[tokio::test(start_paused = true)]
    async fn ready_preserves_failure_reason() {
        for readiness in [
            Readiness::MissingCredential { reason: "missing credential".into() },
            Readiness::Unknown { reason: "connecting".into() },
            Readiness::MissingTool { reason: "missing tool: node".into() },
        ] {
            let (_sender, status) = watch::channel(HostStatus::new(readiness.clone(), 0));
            let mut handle = HostHandle {
                client: runtime::Runtime::new(Default::default()),
                host: Client::local(Path::new("/nonexistent")).unwrap(),
                status,
                instances: vec![],
                carried: Default::default(),
                stop: watch::channel(false).0,
            };
            let error = handle.ready(Duration::from_secs(1)).await.unwrap_err();
            match (readiness, error) {
                (Readiness::MissingCredential { reason: a }, client::Error::NotReady(Readiness::MissingCredential { reason: b })) => {
                    assert_eq!(a, b)
                }
                (Readiness::Unknown { reason: a }, client::Error::ReadinessTimeout(Readiness::Unknown { reason: b })) => assert_eq!(a, b),
                (Readiness::MissingTool { reason: a }, client::Error::ReadinessTimeout(Readiness::MissingTool { reason: b })) => {
                    assert_eq!(a, b)
                }
                other => panic!("unexpected readiness mapping: {other:?}"),
            }
        }
    }
}

#[cfg(test)]
#[path = "../tools_image_pin.rs"]
mod tools_image_pin;
