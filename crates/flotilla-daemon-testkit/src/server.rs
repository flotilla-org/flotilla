use std::{collections::HashMap, sync::Arc, time::Duration};

use flotilla_client::SocketDaemon;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::{
    result_set::{ConvoyPhase, ConvoyRow},
    CommandCaller, HostName, ResourceRef, SurfaceDeclaration,
};
use flotilla_resources::{api_version, Convoy, InputMeta, Project, ProjectSpec, Resource, WorkflowTemplate};
use tokio::sync::{mpsc, watch, Notify};

use flotilla_daemon::blobs::TieredBlobStore;
use flotilla_daemon::server::{
    build_remote_command_router,
    change_stream::{Replication, StreamHolds},
};

/// Feeds `daemon`'s aggregator the row of convoy `name` homed at `home`, once `daemon` holds the
/// convoy's record: its own, or the replica its home's change stream brought.
pub async fn apply_convoy_replica_feed(daemon: &InProcessDaemon, namespace: &str, name: &str, home: HostName) {
    let convoys = daemon.resource_reads().keyed::<Convoy>();
    tokio::time::timeout(Duration::from_secs(30), async {
        while convoys.get_read(namespace, name).await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} never held convoy {namespace}/{name} homed at {home}", daemon.host_name()));
    let resource = ResourceRef::new(api_version(Convoy::API_PATHS), Convoy::API_PATHS.kind, namespace, name).on_host(home.clone());
    let row = ConvoyRow::builder()
        .home(home.clone())
        .resource(resource)
        .name(name)
        .workflow_ref("scratch")
        .project_ref(namespace)
        .phase(ConvoyPhase::Pending)
        .build();
    let state = daemon.aggregator_projection_state().await;
    state.write().await.replace_replica_rows(HashMap::from([(home, HashMap::from([(row.resource.clone(), row)]))]));
}

pub async fn seed_trusted_remote_convoy_project(daemon: &InProcessDaemon, namespace: &str) {
    let workflow = flotilla_resources::single_agent_workflow_spec();

    let reads = daemon.resource_reads();
    reads
        .keyed::<WorkflowTemplate>()
        .create(namespace, &InputMeta::builder().name("remote-workflow".to_string()).build(), workflow)
        .await
        .expect("create workflow");
    reads
        .keyed::<Project>()
        .create(
            namespace,
            &InputMeta::builder().name("flotilla".to_string()).build(),
            ProjectSpec::builder().display_name("Flotilla".to_string()).default_workflow_ref("remote-workflow".to_string()).build(),
        )
        .await
        .expect("create project");
}

pub struct InMemoryRequestTopology {
    pub leader: Arc<InProcessDaemon>,
    pub follower: Arc<InProcessDaemon>,
    pub client: Arc<SocketDaemon>,
    pub leader_host: HostName,
    pub follower_host: HostName,
    pub shutdown_tx: watch::Sender<bool>,
    /// The homes whose change streams the leader holds back.
    pub leader_stream_holds: StreamHolds,
    /// The homes whose change streams the follower holds back.
    pub follower_stream_holds: StreamHolds,
    _doors: HttpDoors,
    _tasks: Vec<tokio::task::JoinHandle<()>>,
    /// The daemons' temporary homes, removed after everything above drops.
    _homes: Vec<tempfile::TempDir>,
}

/// A harness daemon and the temporary home it was made in, which goes when this does, or when
/// the topology it joins does. A daemon made elsewhere comes with no home to remove.
pub struct HomedDaemon {
    pub daemon: Arc<InProcessDaemon>,
    pub home: Option<tempfile::TempDir>,
}

impl HomedDaemon {
    pub fn new(daemon: Arc<InProcessDaemon>, home: tempfile::TempDir) -> Self {
        Self { daemon, home: Some(home) }
    }
}

impl std::ops::Deref for HomedDaemon {
    type Target = Arc<InProcessDaemon>;

    fn deref(&self) -> &Arc<InProcessDaemon> {
        &self.daemon
    }
}

impl From<Arc<InProcessDaemon>> for HomedDaemon {
    fn from(daemon: Arc<InProcessDaemon>) -> Self {
        Self { daemon, home: None }
    }
}

impl InMemoryRequestTopology {
    /// Holds the follower's change stream at the leader once the leader has installed everything
    /// the follower has committed so far. The leader keeps what came before and installs nothing
    /// the follower commits after, so a scenario can prove an outcome needs none of it there.
    pub async fn hold_follower_stream_at_leader(&self) {
        let follower = self.follower.decided_store();
        let leader = self.leader.decided_store();
        let home = follower.home().to_owned();
        tokio::time::timeout(Duration::from_secs(5), async {
            while leader.watermark(&home).expect("leader watermark").home_seq < follower.last_sequence(&home).expect("follower log") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("leader should catch up with the follower's change stream");
        self.leader_stream_holds.hold(&home);
    }
}

impl Drop for InMemoryRequestTopology {
    fn drop(&mut self) {
        for task in &self._tasks {
            task.abort();
        }
    }
}

/// Every host calling every other through its front door, with a request client on every host.
/// The clients exercise the same request dispatcher and remote router as a socket client, while
/// tests may inspect each host's authoritative store.
pub struct InMemoryRequestMesh {
    pub hosts: Vec<Arc<InProcessDaemon>>,
    pub clients: Vec<Arc<SocketDaemon>>,
    pub shutdown_txs: Vec<watch::Sender<bool>>,
    _doors: HttpDoors,
    _tasks: Vec<tokio::task::JoinHandle<()>>,
    /// The hosts' temporary homes, removed after everything above drops.
    _homes: Vec<tempfile::TempDir>,
}

impl Drop for InMemoryRequestMesh {
    fn drop(&mut self) {
        for task in &self._tasks {
            task.abort();
        }
    }
}

/// `hosts`' daemons, and their homes for the mesh to hold.
fn homed(hosts: Vec<impl Into<HomedDaemon>>) -> (Vec<Arc<InProcessDaemon>>, Vec<tempfile::TempDir>) {
    let (mut daemons, mut homes) = (Vec::new(), Vec::new());
    for host in hosts {
        let HomedDaemon { daemon, home } = host.into();
        daemons.push(daemon);
        homes.extend(home);
    }
    (daemons, homes)
}

impl InMemoryRequestMesh {
    fn holding(mut self, homes: Vec<tempfile::TempDir>) -> Self {
        self._homes = homes;
        self
    }
}

pub async fn spawn_in_memory_request_mesh(hosts: Vec<impl Into<HomedDaemon>>) -> Result<InMemoryRequestMesh, String> {
    let (hosts, homes) = homed(hosts);
    let replication_metrics = hosts.iter().map(|_| Arc::default()).collect();
    Ok(spawn_request_graph(hosts, Some(replication_metrics)).await?.holding(homes))
}

/// A full mesh whose hosts do not follow each other's logs: a scenario moves what it needs by hand.
pub async fn spawn_in_memory_request_mesh_unreplicated(hosts: Vec<impl Into<HomedDaemon>>) -> Result<InMemoryRequestMesh, String> {
    let (hosts, homes) = homed(hosts);
    Ok(spawn_request_graph(hosts, None).await?.holding(homes))
}

/// A full mesh whose hosts record replication into the given metrics, one per
/// host in order, for load measurement (#3206).
pub async fn spawn_in_memory_request_mesh_with_replication_metrics(
    hosts: Vec<impl Into<HomedDaemon>>,
    replication_metrics: Vec<Arc<flotilla_store::load_metrics::ReplicationLoadMetrics>>,
) -> Result<InMemoryRequestMesh, String> {
    let (hosts, homes) = homed(hosts);
    if replication_metrics.len() != hosts.len() {
        return Err("replication metrics must name one entry per host".into());
    }
    Ok(spawn_request_graph(hosts, Some(replication_metrics)).await?.holding(homes))
}

/// Each host calling every other home through that home's HTTP front door, served on a socket
/// of its own for that host as a Tender Binding serves it, and following the other homes' logs
/// through them when it counts its replication into `metrics`. Dropping it closes the doors and
/// ends the following.
struct HttpDoors {
    _replications: Vec<Replication>,
    _serving: Vec<Serving>,
    _sockets: tempfile::TempDir,
}

/// A door's serving task, ended when dropped.
struct Serving(tokio::task::JoinHandle<()>);

impl Drop for Serving {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl HttpDoors {
    /// Each of `hosts` calling every other, and, with `metrics`, following every other, holding
    /// back the homes its `holds` say and counting into its metrics.
    async fn open(
        hosts: &[Arc<InProcessDaemon>],
        holds: Vec<StreamHolds>,
        metrics: Option<Vec<Arc<flotilla_store::load_metrics::ReplicationLoadMetrics>>>,
    ) -> Result<Self, String> {
        let sockets = tempfile::Builder::new().prefix("fd-").tempdir_in("/tmp").map_err(|error| error.to_string())?;
        let mut serving = Vec::new();
        let mut replications = Vec::new();
        let mut metrics = metrics.map(Vec::into_iter);
        let routers: Vec<_> = hosts
            .iter()
            .enumerate()
            .map(|(index, home)| {
                let socket = sockets.path().join(format!("{index}.sock"));
                flotilla_daemon::server::MainHttp::for_daemon(home, flotilla_daemon::server::HookEndpoint::default(), socket)
            })
            .collect();
        for (index, (caller, holds)) in hosts.iter().zip(holds).enumerate() {
            let replication = metrics.as_mut().and_then(Iterator::next).map(|metrics| Replication::new(Arc::clone(caller), holds, metrics));
            let host = flotilla_protocol::CallerHost { name: caller.host_name().to_string(), instance: caller.node_id().to_string() };
            let mut doors = HashMap::new();
            for (other, home) in hosts.iter().enumerate().filter(|(other, _)| *other != index) {
                let door = sockets.path().join(format!("{index}-{other}.sock"));
                let listener = tokio::net::UnixListener::bind(&door).map_err(|error| format!("{}: {error}", door.display()))?;
                serving.push(Serving(tokio::spawn(super::front_door::serve_http_door(listener, routers[other].clone(), host.clone()))));
                if let Some(replication) = &replication {
                    replication.follow(home.node_id().as_str(), door.clone()).await;
                }
                doors.insert(home.node_id().to_string(), door);
            }
            super::front_door::install_socket_doors(caller, doors);
            replications.extend(replication);
        }
        Ok(Self { _replications: replications, _serving: serving, _sockets: sockets })
    }
}

/// Every pair of hosts linked, each following the others' logs through their front doors when
/// it counts its replication into its `replication_metrics`.
async fn spawn_request_graph(
    hosts: Vec<Arc<InProcessDaemon>>,
    replication_metrics: Option<Vec<Arc<flotilla_store::load_metrics::ReplicationLoadMetrics>>>,
) -> Result<InMemoryRequestMesh, String> {
    if hosts.is_empty() {
        return Err("request mesh needs at least one host".into());
    }
    let doors = HttpDoors::open(&hosts, hosts.iter().map(|_| StreamHolds::default()).collect(), replication_metrics).await?;
    let mut clients = Vec::with_capacity(hosts.len());
    let mut shutdown_txs = Vec::with_capacity(hosts.len());
    let mut tasks = Vec::with_capacity(hosts.len());
    for host in &hosts {
        let (client, shutdown_tx, task) = serve_client(Arc::clone(host), build_remote_command_router(host), None);
        tasks.push(task);
        clients.push(client.connect(None).await?);
        shutdown_txs.push(shutdown_tx);
    }
    Ok(InMemoryRequestMesh { hosts, clients, shutdown_txs, _doors: doors, _tasks: tasks, _homes: Vec::new() })
}

/// A client session of `host`'s main socket, served as `caller` (this machine's user when none),
/// its shutdown and the task serving it.
fn serve_client(
    host: Arc<InProcessDaemon>,
    router: flotilla_daemon::server::remote_commands::RemoteCommandRouter,
    caller: Option<CommandCaller>,
) -> (PendingClient, watch::Sender<bool>, tokio::task::JoinHandle<()>) {
    let (client_session, server_session) = flotilla_transport::message::message_session_pair();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, _shutdown_request_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        flotilla_daemon::server::handle_client_session_with_caller(
            server_session,
            host,
            shutdown_request_tx,
            shutdown_rx,
            router,
            Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            Arc::new(Notify::new()),
            flotilla_agent::shared_in_memory_agent_state_store(),
            None,
            caller,
        )
        .await;
    });
    (PendingClient(client_session), shutdown_tx, task)
}

/// A client session whose server is serving it, before its Hello.
struct PendingClient(flotilla_transport::message::MessageSession);

impl PendingClient {
    async fn connect(self, surface: Option<SurfaceDeclaration>) -> Result<Arc<SocketDaemon>, String> {
        match surface {
            Some(surface) => SocketDaemon::from_session_stateful_with_surface(self.0, surface).await,
            None => SocketDaemon::from_session_stateful(self.0).await,
        }
    }
}

pub async fn spawn_in_memory_request_topology(
    leader: impl Into<HomedDaemon>,
    follower: impl Into<HomedDaemon>,
) -> Result<InMemoryRequestTopology, String> {
    spawn_in_memory_request_topology_stateful(leader, follower).await
}

/// Like [`spawn_in_memory_request_topology`] but performs a Hello handshake so
/// the client gets a server-assigned `session_id` for cursor ownership.
pub async fn spawn_in_memory_request_topology_stateful(
    leader: impl Into<HomedDaemon>,
    follower: impl Into<HomedDaemon>,
) -> Result<InMemoryRequestTopology, String> {
    spawn_in_memory_request_topology_stateful_with_options(leader, follower, None, None, None).await
}

/// Stateful in-memory topology whose client declares an explicit attention
/// character during the Hello handshake.
pub async fn spawn_in_memory_request_topology_stateful_with_surface(
    leader: impl Into<HomedDaemon>,
    follower: impl Into<HomedDaemon>,
    surface: SurfaceDeclaration,
) -> Result<InMemoryRequestTopology, String> {
    spawn_in_memory_request_topology_stateful_with_options(leader, follower, Some(surface), None, None).await
}

pub async fn spawn_in_memory_request_topology_stateful_with_caller(
    leader: impl Into<HomedDaemon>,
    follower: impl Into<HomedDaemon>,
    surface: SurfaceDeclaration,
    caller: CommandCaller,
) -> Result<InMemoryRequestTopology, String> {
    spawn_in_memory_request_topology_stateful_with_options(leader, follower, Some(surface), Some(caller), None).await
}

pub async fn spawn_in_memory_request_topology_stateful_with_caller_and_blob_store(
    leader: impl Into<HomedDaemon>,
    follower: impl Into<HomedDaemon>,
    surface: SurfaceDeclaration,
    caller: CommandCaller,
    blob_store: Arc<TieredBlobStore>,
) -> Result<InMemoryRequestTopology, String> {
    spawn_in_memory_request_topology_stateful_with_options(leader, follower, Some(surface), Some(caller), Some(blob_store)).await
}

async fn spawn_in_memory_request_topology_stateful_with_options(
    leader: impl Into<HomedDaemon>,
    follower: impl Into<HomedDaemon>,
    surface: Option<SurfaceDeclaration>,
    caller: Option<CommandCaller>,
    blob_store: Option<Arc<TieredBlobStore>>,
) -> Result<InMemoryRequestTopology, String> {
    let HomedDaemon { daemon: leader, home: leader_home } = leader.into();
    let HomedDaemon { daemon: follower, home: follower_home } = follower.into();
    let leader_host = leader.host_name().clone();
    let follower_host = follower.host_name().clone();

    let leader_remote_router = build_remote_command_router(&leader);
    if let Some(blob_store) = blob_store {
        leader_remote_router.install_blob_store(blob_store)?;
    }
    let leader_stream_holds = StreamHolds::default();
    let follower_stream_holds = StreamHolds::default();
    let doors = HttpDoors::open(
        &[Arc::clone(&leader), Arc::clone(&follower)],
        vec![leader_stream_holds.clone(), follower_stream_holds.clone()],
        Some(vec![Arc::default(), Arc::default()]),
    )
    .await?;
    let (client, shutdown_tx, client_session_handle) = serve_client(Arc::clone(&leader), leader_remote_router, caller);
    let client = client.connect(surface).await?;
    Ok(InMemoryRequestTopology {
        leader,
        follower,
        client,
        leader_host,
        follower_host,
        shutdown_tx,
        _doors: doors,
        leader_stream_holds,
        follower_stream_holds,
        _tasks: vec![client_session_handle],
        _homes: leader_home.into_iter().chain(follower_home).collect(),
    })
}
