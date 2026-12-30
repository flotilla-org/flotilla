//! #3792 test doubles for SSH host vessels: a vessel agent that runs its
//! commands through the host runner it is given, as the real agent runs them
//! on the host, and records what the controller configured.

use super::*;

use super::ssh_host_vessels::{HostRefusal, SshHostVessels, VesselAgents, VesselHandle, VesselPaths};
use crate::server::environment_sockets::{EnvironmentSocketRegistry, EnvironmentSocketService};
use flotilla_discovery::DiscoveryRuntime;
use flotilla_environment::environment::{vessel_ops::RunnerVesselAgent, EntryKind, EnvironmentTool, VesselAgent, VesselError};

/// What the controller did to one vessel's agent.
#[derive(Clone, Debug, Default)]
pub(super) struct RecordedVessel {
    pub(super) environment: BTreeMap<String, String>,
    /// `(guest, host)` daemon forwards.
    pub(super) forwards: Vec<(PathBuf, PathBuf)>,
    pub(super) tool_pushes: usize,
    pub(super) attach_forwards: Vec<PathBuf>,
    /// Artifacts made store entries, by digest, with how their bytes arrived.
    pub(super) artifacts: Vec<(String, ArtifactArrival)>,
    pub(super) closed: bool,
}

/// How an artifact's bytes reached the vessel's store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ArtifactArrival {
    /// The vessel fetched them from these upstream URLs.
    Fetched(Vec<String>),
    /// The controller pushed them; a pushed archive's files, by path.
    Pushed(Vec<String>),
}

/// Where the host's shared content store at `store` keeps an entry, as drydock lays it out.
pub(super) fn store_entry(store: &Path, sha256: &str) -> PathBuf {
    store.join("artifacts").join(sha256)
}

/// The content store the host's vessel agents share (#4087), as drydock keeps it: its
/// entries, and each link placed into one with the agent that placed it (its holder).
#[derive(Clone, Debug, Default)]
pub(super) struct SharedStore {
    pub(super) entries: BTreeSet<String>,
    /// Each link, by path, with its entry's digest and its holder's agent directory.
    pub(super) uses: BTreeMap<PathBuf, (String, PathBuf)>,
}

impl SharedStore {
    // Only the Linux-only acceptance tests use this.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    /// The holder of the link at `path` into the entry for `sha256`, while the store holds it.
    pub(super) fn holder(&self, path: &Path, sha256: &str) -> Option<&Path> {
        let (linked, holder) = self.uses.get(path)?;
        (linked == sha256 && self.entries.contains(sha256)).then_some(holder.as_path())
    }
}

/// Opens every vessel onto `runner`, keyed by its agent directory, and gives
/// each the same provider `registry`.
pub(super) struct RunnerVesselAgents {
    runner: Arc<dyn CommandRunner>,
    registry: Arc<ProviderRegistry>,
    pub(super) vessels: Arc<StdMutex<BTreeMap<PathBuf, RecordedVessel>>>,
    pub(super) refusals: StdMutex<Vec<HostRefusal>>,
    pub(super) store: Arc<StdMutex<SharedStore>>,
    /// Refuse every fetch and push into the store, as an unreachable source and controller would.
    pub(super) refuse_artifacts: Arc<std::sync::atomic::AtomicBool>,
}

impl RunnerVesselAgents {
    pub(super) fn new(runner: Arc<dyn CommandRunner>, registry: Arc<ProviderRegistry>) -> Arc<Self> {
        Arc::new(Self {
            runner,
            registry,
            vessels: Arc::default(),
            refusals: StdMutex::default(),
            store: Arc::default(),
            refuse_artifacts: Arc::default(),
        })
    }

    pub(super) fn recorded(&self, paths: &VesselPaths) -> RecordedVessel {
        self.vessels.lock().expect("vessels").get(&paths.agent).cloned().unwrap_or_default()
    }

    // Only the Linux-only acceptance tests use this.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    /// The shared store as it stands.
    pub(super) fn store(&self) -> SharedStore {
        self.store.lock().expect("store").clone()
    }

    // Only the Linux-only acceptance tests use this.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    /// Collect the store after the vessel agent at `released` retires, as drydock's
    /// `--collect --release` does once its idle time has passed: the agent's uses go,
    /// then every entry no remaining use links.
    pub(super) fn collect(&self, released: &Path) {
        let mut store = self.store.lock().expect("store");
        store.uses.retain(|_, (_, holder)| holder != released);
        let used = store.uses.values().map(|(sha256, _)| sha256.clone()).collect::<BTreeSet<_>>();
        store.entries.retain(|sha256| used.contains(sha256));
    }

    /// Clear the store by hand: every entry and use goes, and the links into it dangle.
    pub(super) fn clear_store(&self) {
        *self.store.lock().expect("store") = SharedStore::default();
    }
}

#[derive(Clone)]
struct RunnerVessel {
    agent: PathBuf,
    runner: Arc<dyn CommandRunner>,
    vessels: Arc<StdMutex<BTreeMap<PathBuf, RecordedVessel>>>,
    /// The shared store's root, where its entries' links point.
    root: PathBuf,
    store: Arc<StdMutex<SharedStore>>,
    refuse_artifacts: Arc<std::sync::atomic::AtomicBool>,
}

impl RunnerVessel {
    /// Store `sha256`, recording how its bytes arrived, unless artifacts are refused.
    fn arrive(&self, sha256: &str, arrival: ArtifactArrival) -> Result<(), String> {
        if self.refuse_artifacts.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(format!("artifact {sha256} is unreachable"));
        }
        self.record(|vessel| vessel.artifacts.push((sha256.into(), arrival)));
        self.store.lock().expect("store").entries.insert(sha256.into());
        Ok(())
    }

    fn record(&self, change: impl FnOnce(&mut RecordedVessel)) {
        change(self.vessels.lock().expect("vessels").entry(self.agent.clone()).or_default());
    }
}

#[async_trait]
impl VesselAgent for RunnerVessel {
    fn commands(&self) -> Arc<dyn CommandRunner> {
        self.runner.clone()
    }
    // The vessel's file facilities run on the host runner, as the real agent runs them there.
    async fn writable_base(&self) -> Result<PathBuf, VesselError> {
        RunnerVesselAgent(self.runner.clone()).writable_base().await
    }
    async fn stat(&self, path: &Path) -> Result<Option<EntryKind>, VesselError> {
        RunnerVesselAgent(self.runner.clone()).stat(path).await
    }
    async fn create_dir(&self, path: &Path, mode: u32) -> Result<(), VesselError> {
        RunnerVesselAgent(self.runner.clone()).create_dir(path, mode).await
    }
    async fn read(&self, path: &Path, limit: u64) -> Result<Option<Vec<u8>>, VesselError> {
        RunnerVesselAgent(self.runner.clone()).read(path, limit).await
    }
    async fn write(&self, path: &Path, bytes: Vec<u8>, mode: u32) -> Result<(), VesselError> {
        RunnerVesselAgent(self.runner.clone()).write(path, bytes, mode).await
    }
    async fn symlink(&self, path: &Path, target: &Path) -> Result<(), VesselError> {
        RunnerVesselAgent(self.runner.clone()).symlink(path, target).await
    }
    // This process-boundary fake models a Linux amd64 host whose agent store records what
    // arrived, never reaching the network.
    async fn architecture(&self) -> Result<String, VesselError> {
        Ok("amd64".into())
    }
    async fn fetch_artifact(&self, sha256: &str, urls: &[String], _: flotilla_resources::PinUnpack) -> Result<(), VesselError> {
        Ok(self.arrive(sha256, ArtifactArrival::Fetched(urls.to_vec()))?)
    }
    async fn push_artifact(&self, sha256: &str, file: &Path, unpack: flotilla_resources::PinUnpack) -> Result<(), VesselError> {
        let files = match unpack {
            flotilla_resources::PinUnpack::TarGz => archive_files(&fs::read(file).map_err(|error| error.to_string())?),
            _ => Vec::new(),
        };
        Ok(self.arrive(sha256, ArtifactArrival::Pushed(files))?)
    }
    async fn link_artifact(&self, path: &Path, sha256: &str, member: &Path) -> Result<(), VesselError> {
        let host = RunnerVesselAgent(self.runner.clone());
        host.create_dir(path.parent().ok_or("a link needs a directory")?, 0o755).await?;
        if !self.store.lock().expect("store").entries.contains(sha256) {
            return Err(format!("no stored artifact {sha256}; fetch it first").into());
        }
        let entry = store_entry(&self.root, sha256);
        host.symlink(path, &if member.as_os_str().is_empty() { entry } else { entry.join(member) }).await?;
        self.store.lock().expect("store").uses.insert(path.into(), (sha256.into(), self.agent.clone()));
        Ok(())
    }
    async fn has_artifact(&self, sha256: &str) -> Result<bool, VesselError> {
        Ok(self.store.lock().expect("store").entries.contains(sha256))
    }
    async fn ready(&self) -> Result<(), VesselError> {
        Ok(())
    }
    async fn push_tools(&self, _tools: &[EnvironmentTool]) -> Result<(), VesselError> {
        self.record(|vessel| vessel.tool_pushes += 1);
        Ok(())
    }
    async fn forward_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.record(|vessel| vessel.attach_forwards.push(guest.into()));
        Ok(self.agent.join("attach.sock"))
    }
}

#[async_trait]
impl VesselHandle for RunnerVessel {
    fn runner(&self) -> Arc<dyn CommandRunner> {
        Arc::clone(&self.runner)
    }
    fn agent(&self) -> Arc<dyn VesselAgent> {
        Arc::new(self.clone())
    }
    async fn configure_environment(&self, environment: BTreeMap<String, String>) -> Result<(), String> {
        self.record(|vessel| vessel.environment = environment);
        Ok(())
    }
    async fn forward_daemon(&self, guest: &Path, host: &Path) -> Result<(), String> {
        self.record(|vessel| vessel.forwards.push((guest.into(), host.into())));
        Ok(())
    }
    async fn close(&self) {
        self.record(|vessel| vessel.closed = true);
    }
}

#[async_trait]
impl VesselAgents for RunnerVesselAgents {
    // This process-boundary fake models a Linux amd64 host without invoking uname.
    async fn observe_platform(&self, _: &SshHostProfile) -> Result<super::ssh_host_vessels::HostPlatform, String> {
        Ok(super::ssh_host_vessels::HostPlatform::from_uname("Linux", "x86_64"))
    }
    async fn host_refusals(&self, _profile: &SshHostProfile) -> Vec<HostRefusal> {
        self.refusals.lock().expect("refusals").clone()
    }
    async fn open(
        &self,
        _profile: &SshHostProfile,
        _: &super::ssh_host_vessels::VesselKey,
        _: &super::ssh_host_vessels::HostPlatform,
        paths: &VesselPaths,
        _local: &Path,
    ) -> Result<Arc<dyn VesselHandle>, String> {
        Ok(Arc::new(RunnerVessel {
            agent: paths.agent.clone(),
            runner: Arc::clone(&self.runner),
            vessels: Arc::clone(&self.vessels),
            root: paths.store.clone(),
            store: Arc::clone(&self.store),
            refuse_artifacts: Arc::clone(&self.refuse_artifacts),
        }))
    }
    async fn probe(
        &self,
        _discovery: &DiscoveryRuntime,
        _config: &ConfigStore,
        _profile: &SshHostProfile,
        _handle: &dyn VesselHandle,
        _environment: &BTreeMap<String, String>,
    ) -> Result<Arc<ProviderRegistry>, String> {
        Ok(Arc::clone(&self.registry))
    }
}

/// A real environment-socket service whose accept loop holds connections open.
pub(super) fn held_socket_service(state: &Path) -> EnvironmentSocketService {
    EnvironmentSocketService::new(
        Arc::new(tokio::sync::Mutex::new(EnvironmentSocketRegistry::new())),
        DaemonHostPath::new(state.join("env")),
        |listener, _, _| {
            tokio::spawn(async move {
                let _listener = listener;
                std::future::pending::<()>().await
            })
        },
    )
}

/// The vessel manager over `agents`, with sockets and attach directories in `state`.
pub(super) fn vessels_over(agents: Arc<dyn VesselAgents>, state: &Path) -> Arc<SshHostVessels> {
    Arc::new(SshHostVessels::new(agents, held_socket_service(state), state.join("vessels")))
}
