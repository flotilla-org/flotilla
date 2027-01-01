//! The vessel agent of a drydock vessel: the agent's own facilities, with its
//! sockets carried as exposures drydock keeps (drydock#132 cases 1 and 2)
//! instead of forwards this process drives.
use super::*;
use std::net::SocketAddr;

pub(super) struct DrydockVesselAgent {
    pub runner: Arc<AgentRunner>,
    pub exposures: exposures::Exposures,
    /// The vessel shares this machine's filesystem and network.
    pub host_filesystem: bool,
}

impl DrydockVesselAgent {
    /// The local socket of the inward exposure `name`, which carries the socket `guest` of the
    /// vessel's Fearnought server.
    async fn fearnought_exposure(&self, name: &str, guest: &Path) -> Result<PathBuf, VesselError> {
        if !guest.is_absolute() {
            return Err("guest socket path must be absolute".into());
        }
        let target = wire::InwardTarget::Unix(exposures::unix(guest));
        self.exposures.inward(name, target).await.map(|(local, _)| local)
    }
}

#[async_trait]
impl VesselAgent for DrydockVesselAgent {
    fn connection(&self) -> u64 {
        self.runner.connection()
    }
    fn ended(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        VesselAgent::ended(&self.runner)
    }
    async fn ready(&self) -> Result<(), VesselError> {
        VesselAgent::ready(&self.runner).await
    }
    /// Cleat's socket at `guest`, reached through an inward exposure's local socket.
    async fn forward_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        if !guest.is_absolute() {
            return Err("guest socket path must be absolute".into());
        }
        let target = wire::InwardTarget::Unix(exposures::unix(guest));
        self.exposures.ready_inward(&exposures::path_name("cleat", guest), target).await
    }
    /// An inward exposure named for the daemon, which drydock keeps standing whether or not
    /// the daemon answers yet. Each connection opens `guest` again, so it follows the link Cleat
    /// keeps there to its current generation.
    async fn cleat_socket(&self, daemon: &str, guest: &Path) -> Result<PathBuf, VesselError> {
        if !guest.is_absolute() {
            return Err("guest socket path must be absolute".into());
        }
        let target = wire::InwardTarget::Unix(exposures::unix(guest));
        self.exposures.inward(&exposures::cleat_name(daemon, guest), target).await.map(|(local, _)| local)
    }
    /// An inward exposure named `fearnought`, which drydock keeps standing whether or not the
    /// server answers yet.
    async fn fearnought_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.fearnought_exposure(exposures::FEARNOUGHT, guest).await
    }
    /// An inward exposure of its own, named `fearnought-control`, standing as the other does.
    async fn fearnought_control_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.fearnought_exposure(exposures::FEARNOUGHT_CONTROL, guest).await
    }
    async fn push_tools(&self, tools: &[EnvironmentTool]) -> Result<(), VesselError> {
        VesselAgent::push_tools(&self.runner, tools).await
    }
    /// The socket `guest` in the vessel, reaching `controller` through an outward
    /// exposure, connectable by the user the vessel's processes run as. Drydock
    /// makes no guest TCP listener beside a guest socket.
    async fn forward_controller_socket(&self, guest: &Path, tcp: Option<SocketAddr>, controller: &Path) -> Result<(), VesselError> {
        if let Some(tcp) = tcp {
            return Err(format!("drydock exposes no guest TCP listener {tcp} beside {}", guest.display()).into());
        }
        let name = exposures::path_name("socket", guest);
        self.exposures.outward(&name, exposures::outward_unix(guest, self.runner.user(), controller)).await.map(drop)
    }
    /// An outward exposure at a name of flotillad's own, which drydock gives a loopback address in
    /// the vessel. In a vessel on this machine's own filesystem that name would be the machine's.
    async fn serve_controller_http(&self, controller: &Path) -> Result<Option<String>, VesselError> {
        if self.host_filesystem {
            return Ok(None);
        }
        let port = CONTAINED_DAEMON_FORWARD_TCP.port();
        let request = wire::OutwardRequest {
            guest: wire::Guest::Name { name: CONTROLLER_HOSTNAME.into(), port },
            destination: wire::OutwardDestination::Unix(exposures::unix(controller)),
        };
        self.exposures.outward("flotillad-http", request).await?;
        Ok(Some(format!("http://{CONTROLLER_HOSTNAME}:{port}")))
    }
    async fn extend_environment(&self, environment: BTreeMap<String, String>) -> Result<(), VesselError> {
        VesselAgent::extend_environment(&self.runner, environment).await
    }
    fn commands(&self) -> Arc<dyn CommandRunner> {
        self.runner.commands()
    }
    async fn run_command(&self, program: &str, args: &[&str]) -> Result<CommandOutput, VesselError> {
        self.runner.run_command(program, args).await
    }
    async fn writable_base(&self) -> Result<PathBuf, VesselError> {
        self.runner.writable_base().await
    }
    async fn home_base(&self) -> Result<PathBuf, VesselError> {
        self.runner.home_base().await
    }
    async fn stat(&self, path: &Path) -> Result<Option<EntryKind>, VesselError> {
        VesselAgent::stat(&self.runner, path).await
    }
    async fn create_dir(&self, path: &Path, mode: u32) -> Result<(), VesselError> {
        VesselAgent::create_dir(&self.runner, path, mode).await
    }
    async fn own_dir(&self, path: &Path) -> Result<(), VesselError> {
        super::own_dir(&self.runner, path, self.host_filesystem).await
    }
    async fn read(&self, path: &Path, limit: u64) -> Result<Option<Vec<u8>>, VesselError> {
        VesselAgent::read(&self.runner, path, limit).await
    }
    fn follows_files(&self) -> Result<bool, String> {
        VesselAgent::follows_files(&self.runner)
    }
    async fn list_dir(&self, path: &Path) -> Result<Option<Vec<DirEntry>>, VesselError> {
        VesselAgent::list_dir(&self.runner, path).await
    }
    async fn entry(&self, path: &Path) -> Result<Option<DirEntry>, VesselError> {
        VesselAgent::entry(&self.runner, path).await
    }
    async fn read_range(&self, path: &Path, start: u64, len: usize) -> Result<Vec<u8>, VesselError> {
        VesselAgent::read_range(&self.runner, path, start, len).await
    }
    async fn follow_file(&self, path: &Path, start: u64) -> Result<FileFollow, VesselError> {
        VesselAgent::follow_file(&self.runner, path, start).await
    }
    async fn write(&self, path: &Path, bytes: Vec<u8>, mode: u32) -> Result<(), VesselError> {
        VesselAgent::write(&self.runner, path, bytes, mode).await
    }
    async fn symlink(&self, path: &Path, target: &Path) -> Result<(), VesselError> {
        VesselAgent::symlink(&self.runner, path, target).await
    }
    async fn rename(&self, from: &Path, to: &Path) -> Result<(), VesselError> {
        VesselAgent::rename(&self.runner, from, to).await
    }
    async fn architecture(&self) -> Result<String, VesselError> {
        VesselAgent::architecture(&self.runner).await
    }
    async fn fetch_artifact(&self, sha256: &str, urls: &[String], unpack: flotilla_resources::PinUnpack) -> Result<(), VesselError> {
        VesselAgent::fetch_artifact(&self.runner, sha256, urls, unpack).await
    }
    async fn push_artifact(&self, sha256: &str, file: &Path, unpack: flotilla_resources::PinUnpack) -> Result<(), VesselError> {
        VesselAgent::push_artifact(&self.runner, sha256, file, unpack).await
    }
    async fn link_artifact(&self, path: &Path, sha256: &str, member: &Path) -> Result<(), VesselError> {
        VesselAgent::link_artifact(&self.runner, path, sha256, member).await
    }
    async fn has_artifact(&self, sha256: &str) -> Result<bool, VesselError> {
        VesselAgent::has_artifact(&self.runner, sha256).await
    }
}
