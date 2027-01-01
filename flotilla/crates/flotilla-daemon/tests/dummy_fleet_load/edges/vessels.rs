//! Vessels: beside each dummy one, a directory on this host where drydock's own agent serves from
//! the process outside. With `vessels`, the daemon's client of that agent is the real one; with
//! `session_logs`, a crew's transcript is a real file there, read through that client, or as a
//! host's own files are where `vessels` is not chosen.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::SocketAddr,
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_discovery::{DiscoveryRuntime, ProviderFactory};
use flotilla_discovery_api::{provider_config::ProviderConfigView, EnvironmentBag, Factory, ProviderDescriptor, UnmetRequirement};
use flotilla_environment::{
    environment::{
        agent::{AgentRunner, UnixAgentConnector},
        host_direct::HostDirectEnvironmentProvider,
        DirEntry, EntryKind, EnvironmentBacking, EnvironmentChanges, EnvironmentClass, EnvironmentDetection, EnvironmentHandle,
        EnvironmentInput, EnvironmentProvider, EnvironmentProvisionError, EnvironmentTool, FileFollow, PrepareOpts, PreparedEnvironment,
        ProviderCapabilities, ProviderKind, ProviderObservation, ProviderReadiness, ProvisionOpts, ProvisionedEnvironment,
        ProvisionedMount, VesselAgent, VesselError,
    },
    guest_tools::linux_amd64,
};
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::{EnvironmentId, ImageId};
use flotilla_provider_runtime::{execution_context::AccountState, CommandRunner, ProcessCommandRunner};
use flotilla_resources::{
    environment_records::LaunchFacts, EnvironmentProviderDescriptor, EnvironmentSpec, HostDirectEnvironmentSpec, PinUnpack,
};
use futures::StreamExt;
use rigging_pinned_file::PinnedFile;
use tokio::io::AsyncWriteExt;
use tokio_util::task::AbortOnDropHandle;

use super::{outside, Edges};

pub(super) async fn install(edges: Edges, directory: &Path, discovery: &mut DiscoveryRuntime) {
    let vessels = Arc::new(Vessels {
        edges,
        directory: directory.to_path_buf(),
        host: host_agent().await,
        made: AtomicU64::new(0),
        held: Mutex::default(),
    });
    let factories = &mut discovery.factories.environment_providers;
    *factories = std::mem::take(factories)
        .into_iter()
        .map(|inner| Box::new(Vendors { inner, vessels: Arc::clone(&vessels) }) as Box<ProviderFactory<dyn EnvironmentProvider>>)
        .collect();
}

/// The agent a host-direct place has: this host's own files.
async fn host_agent() -> Arc<dyn VesselAgent> {
    let host = HostDirectEnvironmentProvider::new(Arc::new(ProcessCommandRunner), HashMap::new());
    let spec = EnvironmentSpec {
        provider_address: None,
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: String::new(), repo_default_dir: "/".into() }),
        docker: None,
        cloud_sandbox: None,
    };
    let prepared = host.prepare(&spec, &PrepareOpts::default()).await.expect("this host");
    host.provision(EnvironmentId::new("load-host"), &prepared, ProvisionOpts::default()).await.expect("this host").agent()
}

/// Every vessel the dummy vendor has made and not destroyed.
struct Vessels {
    edges: Edges,
    directory: PathBuf,
    host: Arc<dyn VesselAgent>,
    /// Names each vessel's directory: a socket's path is short.
    made: AtomicU64,
    held: Mutex<HashMap<EnvironmentId, Arc<Vessel>>>,
}

impl Vessels {
    /// `handle` with what this host has beside it.
    fn of(&self, inner: EnvironmentHandle) -> EnvironmentHandle {
        let vessel = self.held.lock().expect("vessels").entry(inner.id().clone()).or_insert_with(|| Arc::new(self.make())).clone();
        Arc::new(Handle { inner, vessel })
    }

    fn make(&self) -> Vessel {
        let directory = outside::vessels(&self.directory).join(self.made.fetch_add(1, Ordering::Relaxed).to_string());
        std::fs::create_dir_all(outside::projects(&directory)).expect("the vessel's directory");
        let agent = self.edges.vessels.then(|| {
            let (socket, executable) = (directory.join("agent.sock"), PinnedFile::new(outside::agent(&self.directory)));
            let link = flotilla_drydock::agent::link();
            let connector = UnixAgentConnector::new(link, socket, executable, linux_amd64(), Duration::from_secs(30));
            Arc::new(AgentRunner::new(Arc::new(connector), directory.join("host")))
        });
        let files = match &agent {
            Some(agent) => Arc::new(Arc::clone(agent)) as Arc<dyn VesselAgent>,
            None => Arc::clone(&self.host),
        };
        // As the Docker provider supervises the agent of each of its vessels.
        let supervised = agent.clone().map(|agent| {
            AbortOnDropHandle::new(tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    if agent.healthy().await.is_err() && !agent.is_closed() {
                        drop(VesselAgent::ready(&agent).await);
                    }
                }
            }))
        });
        Vessel { directory, agent, files, session_logs: self.edges.session_logs, bridged: Mutex::default(), _supervised: supervised }
    }

    async fn forget(&self, backing: &str) {
        let gone = {
            let mut held = self.held.lock().expect("vessels");
            let id = held.keys().find(|id| id.as_str() == backing).cloned();
            id.and_then(|id| held.remove(&id))
        };
        if let Some(vessel) = gone {
            vessel.end().await;
        }
    }
}

/// What this host has of one vessel.
struct Vessel {
    directory: PathBuf,
    agent: Option<Arc<AgentRunner>>,
    /// What reads the crew's transcript.
    files: Arc<dyn VesselAgent>,
    session_logs: bool,
    /// The harness homes' project directories whose transcripts are carried here from the dummy's tree.
    bridged: Mutex<HashMap<PathBuf, AbortOnDropHandle<()>>>,
    _supervised: Option<AbortOnDropHandle<()>>,
}

impl Vessel {
    async fn end(&self) {
        self.bridged.lock().expect("bridges").clear();
        if let Some(agent) = &self.agent {
            agent.close().await;
        }
        let _ = std::fs::remove_dir_all(&self.directory);
    }

    async fn ready(&self) -> Result<(), VesselError> {
        let Some(agent) = &self.agent else { return Ok(()) };
        // It waits for the socket, which the process outside binds within a moment.
        VesselAgent::ready(agent).await
    }

    /// Where `guest` is on this host, if it is a crew's transcript or a directory of them.
    fn transcript(&self, guest: &Path, dummy: &Arc<dyn VesselAgent>) -> Option<PathBuf> {
        if !self.session_logs {
            return None;
        }
        let parts = guest.components().collect::<Vec<_>>();
        let at = parts.iter().rposition(|part| *part == Component::Normal("projects".as_ref()))?;
        let root = parts[..=at].iter().collect::<PathBuf>();
        let projects = outside::projects(&self.directory);
        self.bridged
            .lock()
            .expect("bridges")
            .entry(root.clone())
            .or_insert_with(|| AbortOnDropHandle::new(tokio::spawn(carry_transcripts(Arc::clone(dummy), root, projects.clone()))));
        Some(projects.join(parts[at + 1..].iter().collect::<PathBuf>()))
    }
}

/// Appends to each transcript under `projects` what the dummy crew writes in its vessel's `guest`:
/// its own prompts and answers, among what the process outside writes there.
async fn carry_transcripts(dummy: Arc<dyn VesselAgent>, guest: PathBuf, projects: PathBuf) {
    let mut carried = HashSet::new();
    let mut carrying = tokio::task::JoinSet::new();
    loop {
        for project in dummy.list_dir(&guest).await.ok().flatten().unwrap_or_default() {
            let (guest, host) = (guest.join(&project.name), projects.join(&project.name));
            for file in dummy.list_dir(&guest).await.ok().flatten().unwrap_or_default() {
                let (guest, host_file) = (guest.join(&file.name), host.join(&file.name));
                if file.kind != EntryKind::File || !carried.insert(guest.clone()) {
                    continue;
                }
                let Ok(mut lines) = dummy.follow_file(&guest, 0).await else { continue };
                if tokio::fs::create_dir_all(&host).await.is_err() {
                    return;
                }
                carrying.spawn(async move {
                    let mut options = tokio::fs::OpenOptions::new();
                    let Ok(mut to) = options.create(true).append(true).open(&host_file).await else { return };
                    while let Some(Ok(appended)) = lines.next().await {
                        if to.write_all(&appended).await.is_err() || to.flush().await.is_err() {
                            return;
                        }
                    }
                });
            }
        }
        tokio::time::sleep(if carried.is_empty() { Duration::from_millis(200) } else { Duration::from_secs(5) }).await;
    }
}

/// The dummy's vendors, their vessels given what this host has of them.
struct Vendors {
    inner: Box<ProviderFactory<dyn EnvironmentProvider>>,
    vessels: Arc<Vessels>,
}

#[async_trait]
impl Factory for Vendors {
    type Descriptor = ProviderDescriptor;
    type Output = dyn EnvironmentProvider;

    fn descriptor(&self) -> ProviderDescriptor {
        self.inner.descriptor()
    }

    fn account_state(&self) -> Option<AccountState> {
        self.inner.account_state()
    }

    async fn probe(
        &self,
        env: &EnvironmentBag,
        config: &dyn ProviderConfigView,
        repo_root: &ExecutionEnvironmentPath,
        runner: Arc<dyn CommandRunner>,
    ) -> Result<Arc<dyn EnvironmentProvider>, Vec<UnmetRequirement>> {
        let vendor = self.inner.probe(env, config, repo_root, runner).await?;
        if vendor.kind() != ProviderKind::new(EnvironmentClass::Dummy, "dummy") {
            return Ok(vendor);
        }
        Ok(Arc::new(Vendor { inner: vendor, vessels: Arc::clone(&self.vessels) }))
    }
}

struct Vendor {
    inner: Arc<dyn EnvironmentProvider>,
    vessels: Arc<Vessels>,
}

#[async_trait]
impl EnvironmentProvider for Vendor {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    fn capabilities(&self) -> Option<ProviderCapabilities> {
        self.inner.capabilities()
    }

    async fn detect_readiness(&self) -> ProviderReadiness {
        self.inner.detect_readiness().await
    }

    fn legacy_input(&self) -> Option<EnvironmentInput> {
        self.inner.legacy_input()
    }

    fn offered_devices(&self) -> Option<Vec<String>> {
        self.inner.offered_devices()
    }

    fn detection(&self) -> Option<&dyn EnvironmentDetection> {
        self.inner.detection()
    }

    fn changes(&self) -> Option<EnvironmentChanges> {
        self.inner.changes()
    }

    async fn prepare(&self, spec: &EnvironmentSpec, opts: &PrepareOpts) -> Result<PreparedEnvironment, EnvironmentProvisionError> {
        self.inner.prepare(spec, opts).await
    }

    async fn provision(
        &self,
        id: EnvironmentId,
        prepared: &PreparedEnvironment,
        opts: ProvisionOpts,
    ) -> Result<EnvironmentHandle, EnvironmentProvisionError> {
        let handle = self.vessels.of(self.inner.provision(id, prepared, opts).await?);
        handle.reach_agent().await?;
        Ok(handle)
    }

    async fn adopt(&self, id: &EnvironmentId, spec: &EnvironmentSpec, launched: &LaunchFacts) -> Result<EnvironmentHandle, String> {
        self.inner.adopt(id, spec, launched).await.map(|handle| self.vessels.of(handle))
    }

    async fn list(&self) -> Result<Vec<EnvironmentHandle>, String> {
        Ok(self.inner.list().await?.into_iter().map(|handle| self.vessels.of(handle)).collect())
    }

    async fn list_backings(&self) -> Result<Vec<EnvironmentBacking>, String> {
        self.inner.list_backings().await
    }

    async fn destroy(&self, backing: &str) -> Result<(), String> {
        let ended = self.inner.list_backings().await?.into_iter().find(|held| held.backing_id == backing);
        self.inner.destroy(backing).await?;
        self.vessels.forget(ended.as_ref().map_or(backing, |held| held.environment_id.as_str())).await;
        Ok(())
    }
}

struct Handle {
    inner: EnvironmentHandle,
    vessel: Arc<Vessel>,
}

#[async_trait]
impl ProvisionedEnvironment for Handle {
    fn created_for_setup(&self) -> bool {
        self.inner.created_for_setup()
    }

    fn backing_id(&self) -> &str {
        self.inner.backing_id()
    }

    async fn observe(&self) -> ProviderObservation {
        self.inner.observe().await
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }

    async fn detect_readiness(&self) -> ProviderReadiness {
        self.inner.detect_readiness().await
    }

    fn provider_descriptor(&self) -> Option<EnvironmentProviderDescriptor> {
        self.inner.provider_descriptor()
    }

    fn id(&self) -> &EnvironmentId {
        self.inner.id()
    }

    fn image(&self) -> &ImageId {
        self.inner.image()
    }

    fn local_image_id(&self) -> Option<&str> {
        self.inner.local_image_id()
    }

    fn container_name(&self) -> Option<&str> {
        self.inner.container_name()
    }

    fn provisioned_mounts(&self) -> Vec<ProvisionedMount> {
        self.inner.provisioned_mounts()
    }

    async fn env_vars(&self) -> Result<HashMap<String, String>, VesselError> {
        self.inner.env_vars().await
    }

    fn runner(&self) -> Arc<dyn CommandRunner> {
        self.inner.runner()
    }

    fn agent(&self) -> Arc<dyn VesselAgent> {
        Arc::new(Agent { dummy: self.inner.agent(), vessel: Arc::clone(&self.vessel) })
    }

    async fn reach_agent(&self) -> Result<Arc<dyn VesselAgent>, VesselError> {
        let agent = self.agent();
        agent.ready().await?;
        Ok(agent)
    }

    async fn destroy(&self) -> Result<(), String> {
        self.inner.destroy().await?;
        self.vessel.end().await;
        Ok(())
    }
}

/// The agent of a dummy vessel, the real one's part done by the real one.
struct Agent {
    dummy: Arc<dyn VesselAgent>,
    vessel: Arc<Vessel>,
}

#[async_trait]
impl VesselAgent for Agent {
    async fn ready(&self) -> Result<(), VesselError> {
        self.dummy.ready().await?;
        self.vessel.ready().await
    }

    async fn forward_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.dummy.forward_socket(guest).await
    }

    async fn push_tools(&self, tools: &[EnvironmentTool]) -> Result<(), VesselError> {
        self.dummy.push_tools(tools).await
    }

    /// The crew reaches the daemon by the agent's forward: its socket is in the vessel's directory,
    /// and the dummy's crew connects there. A container's loopback address would be this host's own,
    /// one for them all, so none is served.
    async fn forward_controller_socket(&self, guest: &Path, tcp: Option<SocketAddr>, controller: &Path) -> Result<(), VesselError> {
        let Some(agent) = &self.vessel.agent else { return self.dummy.forward_controller_socket(guest, tcp, controller).await };
        let socket = self.vessel.directory.join("daemon.sock");
        VesselAgent::forward_controller_socket(agent, &socket, None, controller).await?;
        self.dummy.forward_controller_socket(guest, tcp, &socket).await
    }

    async fn extend_environment(&self, environment: BTreeMap<String, String>) -> Result<(), VesselError> {
        if let Some(agent) = &self.vessel.agent {
            VesselAgent::extend_environment(agent, environment.clone()).await?;
        }
        self.dummy.extend_environment(environment).await
    }

    fn commands(&self) -> Arc<dyn CommandRunner> {
        self.dummy.commands()
    }

    async fn writable_base(&self) -> Result<PathBuf, VesselError> {
        self.dummy.writable_base().await
    }

    async fn home_base(&self) -> Result<PathBuf, VesselError> {
        self.dummy.home_base().await
    }

    async fn stat(&self, path: &Path) -> Result<Option<EntryKind>, VesselError> {
        match self.vessel.transcript(path, &self.dummy) {
            Some(path) => self.vessel.files.stat(&path).await,
            None => self.dummy.stat(path).await,
        }
    }

    async fn create_dir(&self, path: &Path, mode: u32) -> Result<(), VesselError> {
        self.dummy.create_dir(path, mode).await
    }

    async fn own_dir(&self, path: &Path) -> Result<(), VesselError> {
        self.dummy.own_dir(path).await
    }

    async fn read(&self, path: &Path, limit: u64) -> Result<Option<Vec<u8>>, VesselError> {
        match self.vessel.transcript(path, &self.dummy) {
            Some(path) => self.vessel.files.read(&path, limit).await,
            None => self.dummy.read(path, limit).await,
        }
    }

    async fn write(&self, path: &Path, bytes: Vec<u8>, mode: u32) -> Result<(), VesselError> {
        self.dummy.write(path, bytes, mode).await
    }

    async fn symlink(&self, path: &Path, target: &Path) -> Result<(), VesselError> {
        self.dummy.symlink(path, target).await
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<(), VesselError> {
        self.dummy.rename(from, to).await
    }

    fn follows_files(&self) -> Result<bool, String> {
        match self.vessel.session_logs {
            true => self.vessel.files.follows_files(),
            false => self.dummy.follows_files(),
        }
    }

    async fn list_dir(&self, path: &Path) -> Result<Option<Vec<DirEntry>>, VesselError> {
        match self.vessel.transcript(path, &self.dummy) {
            Some(path) => self.vessel.files.list_dir(&path).await,
            None => self.dummy.list_dir(path).await,
        }
    }

    async fn entry(&self, path: &Path) -> Result<Option<DirEntry>, VesselError> {
        match self.vessel.transcript(path, &self.dummy) {
            Some(path) => self.vessel.files.entry(&path).await,
            None => self.dummy.entry(path).await,
        }
    }

    async fn read_range(&self, path: &Path, start: u64, len: usize) -> Result<Vec<u8>, VesselError> {
        match self.vessel.transcript(path, &self.dummy) {
            Some(path) => self.vessel.files.read_range(&path, start, len).await,
            None => self.dummy.read_range(path, start, len).await,
        }
    }

    async fn follow_file(&self, path: &Path, start: u64) -> Result<FileFollow, VesselError> {
        match self.vessel.transcript(path, &self.dummy) {
            Some(path) => self.vessel.files.follow_file(&path, start).await,
            None => self.dummy.follow_file(path, start).await,
        }
    }

    async fn architecture(&self) -> Result<String, VesselError> {
        self.dummy.architecture().await
    }

    async fn fetch_artifact(&self, sha256: &str, urls: &[String], unpack: PinUnpack) -> Result<(), VesselError> {
        self.dummy.fetch_artifact(sha256, urls, unpack).await
    }

    async fn push_artifact(&self, sha256: &str, file: &Path, unpack: PinUnpack) -> Result<(), VesselError> {
        self.dummy.push_artifact(sha256, file, unpack).await
    }

    async fn link_artifact(&self, path: &Path, sha256: &str, member: &Path) -> Result<(), VesselError> {
        self.dummy.link_artifact(path, sha256, member).await
    }

    async fn has_artifact(&self, sha256: &str) -> Result<bool, VesselError> {
        self.dummy.has_artifact(sha256).await
    }
}
