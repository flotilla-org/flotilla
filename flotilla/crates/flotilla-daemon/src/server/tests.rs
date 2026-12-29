use flotilla_resources::convoy_reads;
use std::{
    collections::HashMap,
    os::unix::fs::MetadataExt,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration as StdDuration,
};

use flotilla_agent::AgentEntry;
use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_discovery_api::provider_config;
use flotilla_discovery_testkit::fake_discovery;
use flotilla_discovery_testkit::git_process_discovery;
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_environment::environment::EnvironmentProvisionError;
use flotilla_protocol::{
    commands::CrewPromiseOperation,
    result_set::{QueryChanges, QueryId, ResultDelta},
    versions::{Interface, VersionRange},
    AgentEventType, AgentHarness, AgentHookEvent, AgentStatus, AttachableId, Command, CommandAction, CommandValue, CrewCommandContext,
    DaemonEvent, EnvironmentId, HostName, Message, NodeId, QueryCursor, RepoIdentity, Request, Response, ResponseResult,
};
use flotilla_resources::{
    crew_sessions::{self, CrewSession},
    terminal_records::{TerminalLaunchRequest, TerminalLaunchSource},
    ConvoySpec, InputMeta, ObservedCheckoutSpec as ResourceObservedCheckoutSpec, TerminalAttentionState, TerminalBrief,
};
use flotilla_test_support::TestSocketDir;
use flotilla_transport::message::{message_session_pair, MessageSession};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, BufWriter},
    sync::{mpsc, oneshot, watch, Notify},
    time::Duration,
};

use super::client_connection::QuerySubscriptions;
use super::handle_client;
use super::handle_client_session;
use super::http::serve_test_connection;
use super::publish_socket_path;
use super::remote_commands::RemoteCommandRouter;
use super::request_dispatch::RequestDispatcher;
use super::AcceptErrorBackoff;
use super::BoundSocketGuard;
use super::DaemonServer;
use super::ACCEPT_ERROR_INITIAL_BACKOFF;
use super::ACCEPT_ERROR_MAX_BACKOFF;
use super::CONNECTION_PREFACE_TIMEOUT;
use super::HELLO_HANDSHAKE_TIMEOUT;
use crate::startup::test_support::GatedCredentialPreflight;
use crate::testkits::engine::engine;
use crate::testkits::engine::request_session;
use crate::testkits::engine::run_session;
use crate::testkits::engine::runtime_terminals;
use flotilla_engine_messages_testkit::agent_session_request;

#[tokio::test]
async fn socket_guard_does_not_unlink_replacement_listener() {
    let dir = TestSocketDir::new();
    let socket_path = dir.socket_path("daemon.sock");
    let first_listener = match tokio::net::UnixListener::bind(&socket_path) {
        Ok(listener) => listener,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("skipping socket_guard_does_not_unlink_replacement_listener: unix socket bind not permitted: {error}");
            return;
        }
        Err(error) => panic!("bind first listener: {error}"),
    };
    let guard = BoundSocketGuard::new(socket_path.clone()).expect("guard first listener");

    std::fs::remove_file(&socket_path).expect("unlink first listener path");
    let replacement_listener = tokio::net::UnixListener::bind(&socket_path).expect("bind replacement listener");
    drop(guard);

    assert!(socket_path.exists(), "old listener cleanup must preserve the replacement socket");
    drop(replacement_listener);
    drop(first_listener);
}

#[test]
fn daemon_publishes_its_actual_socket_path_for_remote_dialers() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let discovery_path = tmp.path().join("config/run/socket-path");
    let socket_path = tmp.path().join("custom/location/flotilla.sock");

    publish_socket_path(&discovery_path, &socket_path).expect("publish socket path");

    assert_eq!(std::fs::read_to_string(discovery_path).expect("read discovery file"), format!("{}\n", socket_path.display()));
    assert_eq!(std::fs::read_dir(tmp.path().join("config/run")).expect("read discovery directory").count(), 1);
}

#[test]
fn daemon_publishes_a_container_portable_socket_path_when_it_shares_the_discovery_directory() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let run_directory = tmp.path().join("config/run");
    let discovery_path = run_directory.join("socket-path");
    let socket_path = run_directory.join("flotilla.sock");

    publish_socket_path(&discovery_path, &socket_path).expect("publish socket path");

    assert_eq!(std::fs::read_to_string(discovery_path).expect("read discovery file"), "flotilla.sock\n");
}

#[tokio::test]
async fn daemon_discovery_path_is_independent_of_its_config_and_socket_paths() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = test_config_store(tmp.path().join("custom-config"));
    let socket_path = tmp.path().join("custom-runtime/daemon.sock");
    let discovery_path = tmp.path().join("remote-home/.config/flotilla/run/socket-path");

    let server = DaemonServer::new_with_socket_discovery_path(
        Vec::new(),
        config,
        fake_discovery(false),
        socket_path.clone(),
        discovery_path.clone(),
        StdDuration::from_secs(30),
    )
    .await
    .expect("server");

    assert_eq!(server.socket_path, socket_path);
    assert_eq!(server.socket_discovery_path, discovery_path);
}

#[tokio::test(start_paused = true)]
async fn resource_http_lists_and_watches_over_a_unix_socket() {
    use flotilla_engine_convoys_testkit::EngineHome;
    use flotilla_resources::{Project, ProjectSpec};
    let create = async |home: &EngineHome, name: &str| {
        let meta = InputMeta::builder().name(name.to_string()).build();
        home.reads()
            .keyed::<Project>()
            .create("flotilla", &meta, ProjectSpec::builder().display_name(name.to_string()).build())
            .await
            .expect("project");
    };
    // One project created here, and one created at another home and received here.
    let home = EngineHome::open_in("source-root", "flotilla");
    let source = home.reads().clone();
    create(&home, "before-watch").await;
    let remote_home = EngineHome::open_in("remote-root", "flotilla");
    create(&remote_home, "replica-row").await;
    remote_home.replicate_to(&home);

    let socket_path = PathBuf::from(format!("/tmp/flotilla-resource-http-{}.sock", uuid::Uuid::new_v4()));
    let listener = tokio::net::UnixListener::bind(&socket_path).expect("bind resource HTTP socket");
    let server_reads = source.clone();
    let server = tokio::spawn(async move {
        // The router keeps connections alive, so serve each one until the test ends.
        loop {
            let (mut stream, _) = listener.accept().await.expect("accept resource HTTP request");
            let first_byte = tokio::io::AsyncReadExt::read_u8(&mut stream).await.expect("read HTTP preface");
            tokio::spawn(serve_test_connection(stream, first_byte, server_reads.clone(), None));
        }
    });

    let client = rigging_tls::client_builder().unix_socket(socket_path.as_path()).build().expect("build Unix-socket resource client");
    let paths = <Project as flotilla_resources::Resource>::API_PATHS;
    let url = format!("http://flotilla.local/apis/{}/{}/namespaces/flotilla/{}", paths.group, paths.version, paths.plural);
    let names = |list: &serde_json::Value| -> Vec<String> {
        list["items"].as_array().expect("items").iter().map(|item| item["metadata"]["name"].as_str().expect("name").to_owned()).collect()
    };
    let overlay: serde_json::Value = client
        .get(&url)
        .query(&[("includeReplicas", "true")])
        .send()
        .await
        .expect("list overlay over Unix-socket HTTP")
        .json()
        .await
        .expect("overlay JSON");
    assert!(names(&overlay).iter().any(|name| name == "replica-row"), "the overlay lists the replica row");
    let listed: serde_json::Value =
        client.get(&url).send().await.expect("list projects over Unix-socket HTTP").json().await.expect("list JSON");
    assert_eq!(names(&listed), ["before-watch"]);
    let mut watch = client
        .get(&url)
        .query(&[("watch", "true"), ("resourceVersion", listed["metadata"]["resourceVersion"].as_str().expect("list version"))])
        .send()
        .await
        .expect("watch projects over Unix-socket HTTP");

    create(&home, "after-watch").await;
    let chunk = tokio::time::timeout(Duration::from_secs(2), watch.chunk())
        .await
        .expect("HTTP watch event timeout")
        .expect("HTTP watch failed")
        .expect("HTTP watch ended");
    let event: serde_json::Value = serde_json::from_slice(&chunk).expect("valid HTTP watch event");
    assert_eq!(event["type"], "ADDED");
    assert_eq!(event["object"]["metadata"]["name"], "after-watch");

    server.abort();
    std::fs::remove_file(&socket_path).expect("remove resource HTTP socket");
}

fn ok_response(msg: Message, expected_id: u64) -> Response {
    match msg {
        Message::Response { id, response } => {
            assert_eq!(id, expected_id);
            match *response {
                ResponseResult::Ok { response } => *response,
                ResponseResult::Err { message, .. } => panic!("expected ok response, got error: {message}"),
            }
        }
        other => panic!("expected response, got {other:?}"),
    }
}

async fn read_session_message(session: &MessageSession) -> Message {
    session.read().await.expect("read session message").expect("session message")
}

fn current_client_hello() -> Message {
    hello_speaking(Interface::ClientSocket)
}

fn hello_speaking(interface: Interface) -> Message {
    Message::Hello {
        protocol_version: interface.range().current,
        oldest_version: Some(interface.range().oldest),
        node_id: NodeId::new("client"),
        display_name: flotilla_protocol::hello_display_name("client", "intentionally-different-client-build"),
        session_id: uuid::Uuid::nil(),
        connection_role: Some(flotilla_protocol::ConnectionRole::Client),
        surface: None,
        crew_claims: Default::default(),
    }
}

async fn complete_client_hello(session: &MessageSession) {
    complete_hello_speaking(session, Interface::ClientSocket).await;
}

/// A Hello in `interface`, the one the socket serves: a vessel's environment socket serves
/// [`Interface::Vessel`].
async fn complete_hello_speaking(session: &MessageSession, interface: Interface) {
    session.write(hello_speaking(interface)).await.expect("write client hello");
    // The daemon advertises the executable identity independently of version agreement.
    let Message::Hello { protocol_version, oldest_version, display_name, .. } = read_session_message(session).await else {
        panic!("expected daemon Hello");
    };
    assert_eq!(VersionRange::from_hello(protocol_version, oldest_version), interface.range());
    assert_eq!(flotilla_protocol::hello_build_id(&display_name), Some(flotilla_daemon_api::build_info::build_id()));
}

pub(super) async fn empty_daemon() -> (tempfile::TempDir, Arc<InProcessDaemon>) {
    empty_daemon_named("local").await
}

async fn spawn_test_client_handler(
) -> (tempfile::TempDir, tokio::net::UnixStream, tokio::task::JoinHandle<()>, Arc<AtomicUsize>, mpsc::UnboundedReceiver<()>) {
    let (tmp, daemon) = empty_daemon().await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, shutdown_request_rx) = mpsc::unbounded_channel();
    let client_count = Arc::new(AtomicUsize::new(0));
    let client_notify = Arc::new(Notify::new());
    let (client_stream, server_stream) = tokio::net::UnixStream::pair().expect("pair");

    let daemon_for_task = Arc::clone(&daemon);
    let count_ref = Arc::clone(&client_count);
    let handle = tokio::spawn(async move {
        let _shutdown_tx = shutdown_tx;
        let remote_command_router = empty_remote_command_router(&daemon_for_task);
        handle_client(
            server_stream,
            daemon_for_task,
            shutdown_request_tx,
            shutdown_rx,
            remote_command_router,
            count_ref,
            client_notify,
            flotilla_agent::shared_in_memory_agent_state_store(),
            None,
        )
        .await;
    });
    (tmp, client_stream, handle, client_count, shutdown_request_rx)
}

// The main socket's front door: one real Unix socket carries an HTTP connection to the
// router and a framed client connection at once, each judged by its first byte.
#[tokio::test]
async fn main_socket_serves_http_and_framed_connections_side_by_side() {
    let (_tmp, daemon) = empty_daemon().await;
    let sockets = TestSocketDir::new();
    let socket_path = sockets.socket_path("main.sock");
    let listener = tokio::net::UnixListener::bind(&socket_path).expect("bind main socket");
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let accept_daemon = Arc::clone(&daemon);
    let server = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.expect("accept");
            let daemon = Arc::clone(&accept_daemon);
            let shutdown_rx = shutdown_rx.clone();
            tokio::spawn(async move {
                let (shutdown_request_tx, _shutdown_request_rx) = mpsc::unbounded_channel();
                let remote_command_router = empty_remote_command_router(&daemon);
                handle_client(
                    stream,
                    daemon,
                    shutdown_request_tx,
                    shutdown_rx,
                    remote_command_router,
                    Arc::new(AtomicUsize::new(0)),
                    Arc::new(Notify::new()),
                    flotilla_agent::shared_in_memory_agent_state_store(),
                    None,
                )
                .await;
            });
        }
    });

    // A framed client completes its Hello and stays connected.
    let framed = flotilla_transport::message::unix_message_session(tokio::net::UnixStream::connect(&socket_path).await.expect("framed"));
    complete_client_hello(&framed).await;

    // Meanwhile an HTTP client on the same socket reaches the router as the socket's caller.
    let mut http = tokio::net::UnixStream::connect(&socket_path).await.expect("http");
    tokio::io::AsyncWriteExt::write_all(&mut http, b"GET /v1/hello HTTP/1.1\r\nHost: flotilla\r\nConnection: close\r\n\r\n")
        .await
        .expect("request");
    let mut response = String::new();
    tokio::io::AsyncReadExt::read_to_string(&mut http, &mut response).await.expect("response");
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let body: serde_json::Value = serde_json::from_str(response.split_once("\r\n\r\n").expect("body").1).expect("hello JSON");
    assert_eq!(body["versions"], serde_json::to_value(flotilla_protocol::versions::all()).expect("ranges"));
    let client = rigging_tls::client_builder().unix_socket(socket_path.as_path()).build().expect("resource client");
    let paths = <flotilla_resources::Project as flotilla_resources::Resource>::API_PATHS;
    let listed = client
        .get(format!("http://flotilla.local/apis/{}/{}/namespaces/flotilla/{}", paths.group, paths.version, paths.plural))
        .send()
        .await
        .expect("the resource API is served on the same socket");
    assert!(listed.status().is_success(), "{}", listed.status());

    // The framed connection is still live after the HTTP traffic.
    framed.write(Message::Request { id: 7, request: Request::ListRepos }).await.expect("write request");
    assert!(matches!(ok_response(read_session_message(&framed).await, 7), Response::ListRepos(_)));

    let _ = shutdown_tx.send(true);
    server.abort();
}

async fn empty_daemon_named(host_name: &str) -> (tempfile::TempDir, Arc<InProcessDaemon>) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = test_config_store(tmp.path().join("config"));
    let daemon = InProcessDaemon::new(vec![], config, fake_discovery(false), HostName::new(host_name)).await;
    // Composed with its engine, as the runtime composes a daemon.
    install_engine(&daemon);
    (tmp, daemon)
}

/// A daemon named `host_name` composed with `store` as its decided store, which the test opened
/// with its own kinds beside the decided ones ([`decided_kinds`]).
pub(super) async fn daemon_with_decided_store(
    host_name: &str,
    store: Arc<flotilla_engine_store::stream::Service>,
) -> (tempfile::TempDir, Arc<InProcessDaemon>) {
    use flotilla_provisioning::engine::decided::{open_ports, DecidedPorts};
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = test_config_store(tmp.path().join("config"));
    // The ports the daemon's own opener installs, over the test's store.
    let engine: flotilla_core::in_process::EngineOpener = Box::new(move |identity: flotilla_core::in_process::EngineIdentity| {
        Box::pin(async move {
            let DecidedPorts {
                records,
                observations,
                observation_failures,
                change_request_branches,
                owners,
                accounts,
                forges,
                repositories,
                artifacts,
                projects,
                repository_observations,
                credentials,
                manifest_roots,
                standing_roles,
                hosts,
            } = open_ports(&store, &identity.host_id.to_string(), identity.clock)?;
            Ok(flotilla_core::in_process::ComposedEngine {
                standing_roles,
                hosts,
                service: store,
                records,
                observations,
                observation_failures,
                change_request_branches,
                owners,
                accounts,
                forges,
                repositories,
                artifacts,
                projects,
                repository_observations,
                credentials,
                manifest_roots,
            })
        }) as futures::future::BoxFuture<'static, _>
    });
    let daemon = InProcessDaemon::new_composed(
        vec![],
        config,
        fake_discovery(false),
        HostName::new(host_name),
        Arc::new(flotilla_store_testkit::PausedClock::start()),
        engine,
    )
    .await
    .expect("compose the daemon with the test's decided store");
    (tmp, daemon)
}

/// The `convoys` table's name, address and phase, for a fake of its rows.
pub(super) fn convoys_table() -> flotilla_schema::Table {
    use flotilla_schema::{ColumnType, Layout};
    let mut layout = Layout::description("convoys");
    layout.key(|layout| layout.column("metadata.name", ColumnType::Text, true));
    layout.column("address", ColumnType::Text, true);
    layout.address();
    layout.column("status.phase", ColumnType::Text, false);
    layout.subject(flotilla_address::Kind::Convoy, "address");
    layout.finish().tables.remove(0)
}

/// The decided store's kinds, to which a test adds its own.
pub(super) fn decided_kinds() -> flotilla_schema::KindRegistry {
    flotilla_core::in_process::decided::registry().expect("decided registry")
}

fn test_config_store(config_dir: PathBuf) -> Arc<ConfigStore> {
    std::fs::create_dir_all(&config_dir).expect("create config dir");
    std::fs::write(config_dir.join("daemon.toml"), "machine_id = \"test-machine\"\n").expect("write daemon config");
    Arc::new(ConfigStore::with_base(config_dir))
}

fn make_remote_command_router(daemon: &Arc<InProcessDaemon>) -> RemoteCommandRouter {
    RemoteCommandRouter::new(Arc::clone(daemon))
}

pub(super) fn empty_remote_command_router(daemon: &Arc<InProcessDaemon>) -> RemoteCommandRouter {
    make_remote_command_router(daemon)
}

async fn dispatch_request_test(daemon: &Arc<InProcessDaemon>, id: u64, request: Request) -> Message {
    dispatch_request_with_state(daemon, &flotilla_agent::shared_in_memory_agent_state_store(), id, request).await
}

pub(crate) async fn dispatch_request_with_state(
    daemon: &Arc<InProcessDaemon>,
    agent_state_store: &flotilla_agent::SharedAgentStateStore,
    id: u64,
    request: Request,
) -> Message {
    let remote_command_router = make_remote_command_router(daemon);
    let request_dispatcher =
        RequestDispatcher::new(daemon, &remote_command_router, agent_state_store, uuid::Uuid::nil(), QuerySubscriptions::default());
    request_dispatcher.dispatch(id, request).await
}

fn node(name: &str) -> NodeId {
    NodeId::new(name)
}

#[tokio::test]
async fn dispatch_add_list_remove_repo_round_trip() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = test_config_store(tmp.path().join("config"));
    let daemon = InProcessDaemon::new(vec![], config, git_process_discovery(false), HostName::local()).await;
    // The engine's readings, which a running daemon always has: discovery reads its clones.
    engine_environments(&daemon);
    let repo_path = tmp.path().join("repo-a");
    init_git_repo_with_remote(&repo_path, "git@github.com:owner/repo-a.git");

    let add = dispatch_request_test(&daemon, 10, Request::AddRepo { path: repo_path.clone() }).await;
    assert!(matches!(ok_response(add, 10), Response::AddRepo));

    let list = dispatch_request_test(&daemon, 11, Request::ListRepos).await;
    let listed = match ok_response(list, 11) {
        Response::ListRepos(repos) => repos,
        other => panic!("expected list repos response, got {:?}", other),
    };
    assert_eq!(listed.len(), 1);
    let canonical_repo_path = repo_path.canonicalize().expect("canonical requested repo path");
    assert_eq!(listed[0].path.as_deref(), Some(canonical_repo_path.as_path()));

    let remove = dispatch_request_test(
        &daemon,
        12,
        Request::RemoveRepo { path: listed[0].path.clone().expect("tracked repo should have local path") },
    )
    .await;
    assert!(matches!(ok_response(remove, 12), Response::RemoveRepo));
}

/// A dropped daemon releases its decided store, so a daemon restarted in the same process over
/// the same state directory does not find it held.
#[test]
fn dropped_daemon_releases_its_decided_store() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = test_config_store(tmp.path().join("config"));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    let decided = runtime.block_on(async {
        let daemon = InProcessDaemon::new_composed(
            Vec::new(),
            Arc::clone(&config),
            fake_discovery(false),
            HostName::local(),
            Arc::new(flotilla_store_testkit::PausedClock::start()),
            crate::runtime::engine_opener(&config),
        )
        .await
        .expect("daemon should compose");
        let decided = Arc::downgrade(&daemon.decided_store());
        drop(daemon);
        decided
    });
    drop(runtime);

    assert!(decided.upgrade().is_none(), "the dropped daemon's decided store is still held");
}

/// The engine a test installs into its daemon goes with the daemon, and with it the decided store.
#[test]
fn dropped_daemon_releases_the_engine_a_test_installed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = test_config_store(tmp.path().join("config"));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let decided = runtime.block_on(async {
        let daemon = InProcessDaemon::new(vec![], config, fake_discovery(false), HostName::local()).await;
        let engine = Arc::downgrade(&install_engine(&daemon));
        assert!(engine.upgrade().is_some(), "the daemon holds the engine installed in it");
        Arc::downgrade(&daemon.decided_store())
    });
    // The engine's followers run on the test's runtime and end with it.
    drop(runtime);

    assert!(decided.upgrade().is_none(), "the dropped daemon's decided store is still held");
}

/// A fresh host keeps its resources in the engine store across a restart.
#[tokio::test]
async fn daemon_server_keeps_resources_across_restart() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = test_config_store(tmp.path().join("config"));
    let socket_path = tmp.path().join("flotilla.sock");

    let server = DaemonServer::new(Vec::new(), Arc::clone(&config), fake_discovery(false), socket_path.clone(), StdDuration::from_secs(30))
        .await
        .expect("server should start");
    let reads = server.daemon().resource_reads();

    use flotilla_resources::{
        CredentialConsumer, CredentialLifecycle, CredentialPlacementRequirements, CredentialSource, CredentialSpec, CredentialSpecSpec,
    };

    reads
        .keyed::<CredentialSpec>()
        .create(
            "flotilla",
            &InputMeta::builder().name("persisted".to_string()).build(),
            CredentialSpecSpec {
                consumer: CredentialConsumer::Claude,
                source: CredentialSource::Env { name: "PERSISTED_TOKEN".into() },
                lifecycle: CredentialLifecycle::Issued,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("credential declaration should succeed");
    drop((reads, server));

    let restarted = DaemonServer::new(Vec::new(), config, fake_discovery(false), socket_path, StdDuration::from_secs(30))
        .await
        .expect("server should restart");
    let fetched = restarted
        .daemon()
        .resource_reads()
        .keyed::<CredentialSpec>()
        .get("flotilla", "persisted")
        .await
        .expect("credential declaration should survive restart");

    assert_eq!(fetched.spec.source, CredentialSource::Env { name: "PERSISTED_TOKEN".into() });
}

#[tokio::test]
async fn daemon_server_discovered_checkouts_are_ephemeral_per_restart() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config = test_config_store(tmp.path().join("config"));
    let socket_path = tmp.path().join("flotilla.sock");

    let server = DaemonServer::new(Vec::new(), Arc::clone(&config), fake_discovery(false), socket_path.clone(), StdDuration::from_secs(30))
        .await
        .expect("server should start");
    let repository = flotilla_resources::RepositoryKey("project-flotilla".to_string());
    let discovered = server.daemon().discovered_checkouts();
    discovered.replace(
        &repository,
        vec![flotilla_resources::discovered_checkouts::DiscoveredCheckout {
            name: "local-main".to_string(),
            repo_slug: "flotilla".to_string(),
            spec: ResourceObservedCheckoutSpec {
                r#ref: "main".to_string(),
                path: "/Users/alice/dev/flotilla".to_string(),
                repo_ref: repository.clone(),
                host_ref: "host-01".to_string(),
                is_main: true,
            },
        }],
    );
    assert!(discovered.get("local-main").is_some(), "the discovered checkout is held while the daemon runs");
    drop(server);

    let restarted = DaemonServer::new(Vec::new(), config, fake_discovery(false), socket_path, StdDuration::from_secs(30))
        .await
        .expect("server should restart");
    assert!(restarted.daemon().discovered_checkouts().get("local-main").is_none(), "a restarted daemon discovers its checkouts again");
}

#[tokio::test]
async fn dispatch_host_query_methods_round_trip() {
    let (_tmp, daemon) = empty_daemon().await;
    let local_environment_id = daemon.local_host_summary().await.environment_id;

    // Host queries now go through execute() via CommandAction::Query* variants.
    // Test the internal methods directly to validate the data path.
    let hosts = daemon.list_hosts_internal().await.expect("list hosts");
    assert!(hosts.hosts.iter().any(|entry| entry.node.as_ref().is_some_and(|node| node.node_id == *daemon.node_id())));

    let status = daemon.get_host_status_internal(&local_environment_id).await.expect("host status");
    assert!(status.is_local);

    let providers = daemon.get_host_providers_internal(&local_environment_id).await.expect("host providers");
    assert_eq!(providers.summary.node.node_id, *daemon.node_id());
}

#[tokio::test]
async fn dispatch_agent_hook_started_updates_existing_session_entry() {
    let (_tmp, daemon) = empty_daemon().await;
    let agent_state_store = flotilla_agent::shared_in_memory_agent_state_store();
    let existing_id = AttachableId::new("att-existing");
    let incoming_id = AttachableId::new("att-new");
    let session_id = "sess-123".to_string();

    {
        let mut store = agent_state_store.lock().expect("lock agent state store");
        store.upsert(
            existing_id.clone(),
            AgentEntry {
                harness: AgentHarness::ClaudeCode,
                status: AgentStatus::Idle,
                model: Some("old-model".into()),
                transcript_path: None,
                session_title: Some("Existing".into()),
                session_id: Some(session_id.clone()),
                last_event_epoch_secs: 1,
            },
        );
    }

    let response = dispatch_request_with_state(
        &daemon,
        &agent_state_store,
        5,
        Request::AgentHook {
            event: AgentHookEvent::builder()
                .attachable_id(incoming_id.clone())
                .harness(AgentHarness::ClaudeCode)
                .event_type(AgentEventType::Active)
                .session_id(session_id.clone())
                .model("new-model".to_string())
                .build(),
        },
    )
    .await;

    assert!(matches!(ok_response(response, 5), Response::AgentHook));
    let store = agent_state_store.lock().expect("lock agent state store");
    assert_eq!(store.lookup_by_session_id(&session_id), Some(&existing_id));
    let entry = store.get(&existing_id).expect("existing entry should be updated");
    assert_eq!(entry.status, AgentStatus::Active);
    assert_eq!(entry.model.as_deref(), Some("new-model"));
    assert!(store.get(&incoming_id).is_none(), "session remap should update the existing attachable id");
}

#[tokio::test]
async fn managed_claude_permission_prompt_marks_terminal_as_needing_input() {
    let (_tmp, daemon) = empty_daemon().await;
    let spec = TerminalLaunchRequest {
        session: "terminal-demo-coder".into(),
        environment: "host-direct".into(),
        vessel: None,
        role: "coder".into(),
        pool: "cleat".into(),
        cwd: "/repo".into(),
        env: Default::default(),
        source: TerminalLaunchSource::Tool { command: "claude".into() },
    };
    run_session(&daemon, &spec, &Default::default());
    let agent_state_store = flotilla_agent::shared_in_memory_agent_state_store();

    let response = dispatch_request_with_state(
        &daemon,
        &agent_state_store,
        8,
        Request::AgentHook {
            event: AgentHookEvent::builder()
                .attachable_id(AttachableId::new("att-managed"))
                .harness(AgentHarness::ClaudeCode)
                .event_type(AgentEventType::WaitingForPermission)
                .session_id("claude-native-session".to_string())
                .cwd("/repo".to_string())
                .terminal(flotilla_protocol::AgentHookTerminalRef {
                    namespace: "flotilla".into(),
                    session_name: "terminal-demo-coder".into(),
                })
                .build(),
        },
    )
    .await;

    assert!(matches!(ok_response(response, 8), Response::AgentHook));
    let observed = session_read(&daemon, "terminal-demo-coder");
    assert_eq!(
        observed.terminal().expect("a terminal").observation.attention.as_ref().map(|attention| attention.state),
        Some(TerminalAttentionState::NeedsInput)
    );
}

#[tokio::test(start_paused = true)]
async fn managed_hook_turns_update_attention_through_terminal_session() {
    let (_tmp, daemon) = empty_daemon().await;
    // Hooks record the crew's AgentSession on the Message path the runtime always opens, whose
    // delivery, and the stall judging after it, wait for a designated fleet.
    {
        use flotilla_resources::{FleetDesignation, FleetDesignationSpec, Project, ProjectSpec, FLEET_DESIGNATION_NAME};
        let reads = daemon.resource_reads();
        reads
            .keyed::<Project>()
            .create(
                "flotilla",
                &InputMeta::builder().name("fleet".into()).build(),
                ProjectSpec::builder().display_name("Fleet".into()).build(),
            )
            .await
            .expect("fleet project");
        reads
            .keyed::<FleetDesignation>()
            .create(
                "flotilla",
                &InputMeta::builder().name(FLEET_DESIGNATION_NAME.into()).build(),
                FleetDesignationSpec {
                    fleet: Some("fleet".into()),
                    project: "fleet".into(),
                    image_cache: None,
                    homes: vec!["0".repeat(64)],
                    people: Vec::new(),
                },
            )
            .await
            .expect("fleet designation");
    }
    for (harness_name, harness, active_event, active_payload, idle_event, idle_payload) in [
        (
            "claude-code",
            AgentHarness::ClaudeCode,
            "user-prompt-submit",
            r#"{"session_id":"claude-1"}"#,
            "stop",
            r#"{"session_id":"claude-1"}"#,
        ),
        (
            "codex",
            AgentHarness::Codex,
            "user-prompt-submit",
            r#"{"session_id":"codex-1","turn_id":"turn-1","cwd":"/tmp","hook_event_name":"UserPromptSubmit","transcript_path":null,"permission_mode":"default","prompt":"go"}"#,
            "stop",
            r#"{"session_id":"codex-1","turn_id":"turn-1","cwd":"/tmp","hook_event_name":"Stop","transcript_path":null,"permission_mode":"default","stop_hook_active":false,"last_assistant_message":null}"#,
        ),
    ] {
        // #2634: delivered Stop hooks must reach the actor obligation,
        // not just transient terminal attention.
        let convoys = daemon.lifecycle_reads();
        let workflow = flotilla_resources::single_agent_workflow_spec();
        let status = flotilla_resources::WorkflowSnapshot {
            cascade: None,
            vessels: workflow.vessels,
            exit: workflow.exit,
            turn_delivery: Default::default(),
            stall_nudges: Default::default(),
            supervision: None,
        };
        let spec = ConvoySpec::builder().workflow_ref("hook-test".into()).project_ref("flotilla".into()).build();
        let convoy_name =
            admit_convoy(&daemon, flotilla_engine_convoys_testkit::convoy(&format!("hook-{harness_name}"), spec, status)).await;
        let name = format!("terminal-{harness_name}");
        let vessel = install_engine(&daemon).vessels.request(&convoy_name, "work", daemon.local_host_id().expect("local host").as_str());
        // The crew's vessel stands ready, so its convoy is active.
        install_engine(&daemon).vessels.ready(&vessel, "contained-vessel");
        let spec = TerminalLaunchRequest {
            session: name.to_string(),
            environment: "contained-vessel".into(),
            vessel: Some(vessel),
            role: "coder".into(),
            pool: "cleat".into(),
            cwd: "/repo".into(),
            env: Default::default(),
            source: TerminalLaunchSource::Agent {
                capability: "coding".into(),
                adapter: None,
                model: None,
                brief: TerminalBrief {
                    artifact_digest: None,
                    path: ".flotilla/briefs/coder.md".into(),
                    content: "fix".into(),
                    copies: Vec::new(),
                },
            },
        };
        let facts = flotilla_resources::terminal_records::TerminalLaunchFacts {
            agent: Some(flotilla_resources::terminal_records::AgentLaunch {
                adapter: harness_name.into(),
                model: None,
                stance: "trusted-implicit".into(),
                home: None,
                version: None,
            }),
            ..Default::default()
        };
        // Running for twenty minutes without a turn hook.
        let launch = request_session(&daemon, &spec);
        daemon.message_primitives().sessions().ensure(&name, agent_session_request(), flotilla_schema::Timestamp(0)).expect("session");
        let started = flotilla_schema::Timestamp::from_datetime(&(flotilla_resources::clock::now() - chrono::Duration::minutes(20)));
        install_engine(&daemon).terminals.ready_at(&launch, &name, &facts, started);
        let store = flotilla_agent::shared_in_memory_agent_state_store();
        if harness_name == "codex" {
            // Upgrade from a pre-fix notification stored under a random candidate.
            store.lock().expect("agents").upsert(
                AttachableId::new("pre-fix-candidate"),
                AgentEntry {
                    harness: AgentHarness::Codex,
                    status: AgentStatus::Idle,
                    model: None,
                    transcript_path: None,
                    session_title: None,
                    session_id: Some("codex-1".into()),
                    last_event_epoch_secs: 1,
                },
            );
            let response = dispatch_request_with_state(
                &daemon,
                &store,
                8,
                Request::AgentHook {
                    event: AgentHookEvent::builder()
                        .attachable_id(flotilla_agent::allocate_attachable_id())
                        .harness(AgentHarness::Codex)
                        .event_type(AgentEventType::NoChange)
                        .session_id("codex-1".into())
                        .terminal(flotilla_protocol::AgentHookTerminalRef { namespace: "flotilla".into(), session_name: name.clone() })
                        .build(),
                },
            )
            .await;
            assert!(matches!(ok_response(response, 8), Response::AgentHook));
            assert!(
                store.lock().expect("agents").get(&AttachableId::new("pre-fix-candidate")).is_some(),
                "unknown notifications must not mutate the registry"
            );
        }
        let (_, parser) = flotilla_agent::parser_for_harness(harness_name).expect("parser");
        for (event_type, payload, expected) in [
            (active_event, active_payload, TerminalAttentionState::Working),
            (idle_event, idle_payload, TerminalAttentionState::Idle),
            (idle_event, idle_payload, TerminalAttentionState::Idle),
        ] {
            // Each event is heard at a time of its own, as hooks are in life: the newer one wins.
            tokio::time::advance(std::time::Duration::from_secs(1)).await;
            let parsed = parser.parse_event(event_type, payload.as_bytes()).expect("parse hook");
            let response = dispatch_request_with_state(
                &daemon,
                &store,
                8,
                Request::AgentHook {
                    event: AgentHookEvent::builder()
                        .attachable_id(flotilla_agent::allocate_attachable_id())
                        .harness(harness.clone())
                        .event_type(parsed.event_type)
                        .maybe_session_id(parsed.session_id)
                        .maybe_hook_event(flotilla_agent::hooks::hook_event_name(&harness, event_type).map(str::to_owned))
                        .terminal(flotilla_protocol::AgentHookTerminalRef { namespace: "flotilla".into(), session_name: name.clone() })
                        .build(),
                },
            )
            .await;
            assert!(matches!(ok_response(response, 8), Response::AgentHook));

            if harness_name == "codex" && expected == TerminalAttentionState::Idle {
                let agents = store.lock().expect("agents");
                let terminal = flotilla_protocol::AgentHookTerminalRef { namespace: "flotilla".into(), session_name: name.clone() };
                assert_eq!(
                    agents.lookup_by_session_id("codex-1"),
                    Some(&flotilla_agent::attachable::terminal_hook_id(None, Some(&terminal)))
                );
                assert_eq!(agents.list_agents().len(), 1, "repeated hook events must not orphan identities");
            }
            let observed = session_read(&daemon, &name);
            let attention = observed.terminal().expect("a terminal").observation.attention.as_ref().expect("attention");
            assert_eq!(attention.state, expected);
            assert_eq!(attention.source, flotilla_resources::TerminalAttentionSource::Hook);
            daemon.reconcile_crew_stalls_once("flotilla").await.expect("observe actor hook");
            let convoy_status = convoy_reads::held(convoys.as_ref(), &convoy_name).expect("convoy");
            assert!(daemon.crew_progress().get(&launch).hook_at.is_some(), "an attributed hook is seen");
            assert!(convoy_status.attention().is_none(), "attributed idle hooks clear the no-hook advisory");
        }
    }
}

#[tokio::test]
async fn dispatch_agent_hook_ended_removes_existing_session_entry() {
    let (_tmp, daemon) = empty_daemon().await;
    let agent_state_store = flotilla_agent::shared_in_memory_agent_state_store();
    let existing_id = AttachableId::new("att-existing");
    let session_id = "sess-456".to_string();

    {
        let mut store = agent_state_store.lock().expect("lock agent state store");
        store.upsert(
            existing_id.clone(),
            AgentEntry {
                harness: AgentHarness::ClaudeCode,
                status: AgentStatus::Active,
                model: Some("opus".into()),
                transcript_path: None,
                session_title: Some("Existing".into()),
                session_id: Some(session_id.clone()),
                last_event_epoch_secs: 1,
            },
        );
    }

    let response = dispatch_request_with_state(
        &daemon,
        &agent_state_store,
        6,
        Request::AgentHook {
            event: AgentHookEvent::builder()
                .attachable_id(AttachableId::new("att-ended"))
                .harness(AgentHarness::ClaudeCode)
                .event_type(AgentEventType::Ended)
                .session_id(session_id.clone())
                .build(),
        },
    )
    .await;

    assert!(matches!(ok_response(response, 6), Response::AgentHook));
    let store = agent_state_store.lock().expect("lock agent state store");
    assert!(store.lookup_by_session_id(&session_id).is_none());
    assert!(store.get(&existing_id).is_none(), "ended event should remove existing session-mapped entry");
}

#[tokio::test]
async fn dispatch_agent_hook_no_change_event_is_ok_without_creating_entry() {
    let (_tmp, daemon) = empty_daemon().await;
    let agent_state_store = flotilla_agent::shared_in_memory_agent_state_store();
    let attachable_id = AttachableId::new("att-no-change");

    let response = dispatch_request_with_state(
        &daemon,
        &agent_state_store,
        7,
        Request::AgentHook {
            event: AgentHookEvent::builder()
                .attachable_id(attachable_id.clone())
                .harness(AgentHarness::ClaudeCode)
                .event_type(AgentEventType::NoChange)
                .session_id("sess-no-change".to_string())
                .build(),
        },
    )
    .await;

    assert!(matches!(ok_response(response, 7), Response::AgentHook));
    let store = agent_state_store.lock().expect("lock agent state store");
    assert!(store.get(&attachable_id).is_none(), "no-change event should not create a new entry");
}

#[tokio::test]
async fn command_target_resolver_keeps_reads_local_and_routes_explicit_hosts() {
    use flotilla_core::command_target::TargetError;
    use flotilla_core::command_target::TargetHost;
    use flotilla_core::command_target::TargetReason;

    let (_tmp, daemon) = empty_daemon().await;
    let read = daemon.resolve_command_target(&CommandAction::QueryHostList {}, None).await.expect("resolve read");
    assert_eq!(read.host, TargetHost::Local);
    assert_eq!(read.reason, TargetReason::LocalRead);

    let remote = node("feta");
    let mutation = daemon
        .resolve_command_target(&CommandAction::TrackRepoPath { path: "/tmp/repo".into() }, Some(&remote))
        .await
        .expect("resolve explicit remote mutation");
    assert_eq!(mutation.host, TargetHost::Node(remote.clone()));
    assert_eq!(mutation.reason, TargetReason::Explicit);

    let legacy_session = daemon
        .resolve_command_target(&CommandAction::ArchiveSession { session_id: "external-session".into() }, Some(&remote))
        .await
        .expect("explicit archive target");
    assert_eq!(legacy_session.host, TargetHost::Node(remote.clone()));
    assert_eq!(legacy_session.reason, TargetReason::Explicit);

    let admission = daemon
        .resolve_command_target(
            &CommandAction::ConvoyCreate {
                name: "new-work".into(),
                workflow_ref: "scratch".into(),
                inputs: vec![],
                r#ref: None,
                project_ref: "flotilla".into(),
                placement_policy: None,
                adopted_checkout: None,
            },
            Some(&remote),
        )
        .await
        .expect("resolve admission with a local primary host");
    assert_eq!(admission.host, TargetHost::Local, "the caller cannot override admission placement");
    assert_eq!(admission.reason, TargetReason::Admission);

    let router = empty_remote_command_router(&daemon);
    let unreachable = router
        .target_node_id(&TargetHost::Placement(flotilla_protocol::qualified_path::HostId::new("missing-host")))
        .await
        .expect_err("disconnected placement host has no delivery route");
    assert!(matches!(unreachable, TargetError::Unreachable(_)));

    let unresolved = daemon
        .resolve_command_target(
            &CommandAction::CrewComplete { context: CrewCommandContext::default(), message: None, disposition: None },
            None,
        )
        .await
        .expect_err("crew settlement needs a convoy home");
    assert!(matches!(unresolved, TargetError::RecordHome(_)));
}

// Hosts reach each other through their front doors: a framed Hello that is no client's is refused.
#[tokio::test]
async fn a_framed_hello_from_no_client_is_refused() {
    let (_tmp, client, handle, client_count, _shutdown_tx) = spawn_test_client_handler().await;
    let (read_half, write_half) = client.into_split();
    let mut reader = BufReader::new(read_half).lines();
    let mut writer = BufWriter::new(write_half);
    let hello = Message::Hello {
        protocol_version: Interface::Hosts.range().current,
        oldest_version: None,
        node_id: NodeId::new("another-host"),
        display_name: "another-host".into(),
        session_id: uuid::Uuid::nil(),
        connection_role: None,
        surface: None,
        crew_claims: Default::default(),
    };
    flotilla_protocol::framing::write_message_line(&mut writer, &hello).await.expect("write hello");
    let reply = serde_json::from_str::<Message>(&reader.next_line().await.expect("read refusal").expect("refusal line")).expect("parse");
    assert!(
        matches!(&reply, Message::Response { response, .. } if matches!(&**response, ResponseResult::Err { message, .. } if message.contains("only clients"))),
        "{reply:?}"
    );
    assert!(reader.next_line().await.expect("read EOF").is_none());
    handle.await.expect("join handler");
    assert_eq!(client_count.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn handle_client_streams_daemon_events_to_request_clients() {
    let (_tmp, daemon) = empty_daemon().await;
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, _shutdown_request_rx) = mpsc::unbounded_channel();
    let client_count = Arc::new(AtomicUsize::new(0));
    let client_notify = Arc::new(Notify::new());

    let (client_stream, server_stream) = tokio::net::UnixStream::pair().expect("pair");
    let daemon_for_task = Arc::clone(&daemon);
    let count_ref = Arc::clone(&client_count);
    let notify_ref = Arc::clone(&client_notify);
    let handle = tokio::spawn(async move {
        let remote_command_router = empty_remote_command_router(&daemon_for_task);
        handle_client(
            server_stream,
            daemon_for_task,
            shutdown_request_tx,
            shutdown_rx,
            remote_command_router,
            count_ref,
            notify_ref,
            flotilla_agent::shared_in_memory_agent_state_store(),
            None,
        )
        .await;
    });

    let (read_half, write_half) = client_stream.into_split();
    let mut reader = BufReader::new(read_half).lines();
    let mut writer = BufWriter::new(write_half);

    flotilla_protocol::framing::write_message_line(&mut writer, &current_client_hello()).await.expect("write client hello");
    let hello_line = reader.next_line().await.expect("read hello response").expect("hello response line");
    assert!(matches!(serde_json::from_str::<Message>(&hello_line).expect("parse hello response"), Message::Hello { .. }));

    let request = Message::Request { id: 1, request: Request::ListRepos };
    flotilla_protocol::framing::write_message_line(&mut writer, &request).await.expect("write request");

    let response_line = reader.next_line().await.expect("read response").expect("response line");
    let response_msg: Message = serde_json::from_str(&response_line).expect("parse response");
    match ok_response(response_msg, 1) {
        Response::ListRepos(_) => {}
        other => panic!("expected ListRepos response, got {other:?}"),
    }
    assert_eq!(client_count.load(Ordering::SeqCst), 1, "request client should be tracked while connected");

    let repo_identity = RepoIdentity { authority: "github.com".into(), path: "owner/repo".into() };
    let repo = PathBuf::from("/tmp/repo");
    daemon.send_event(DaemonEvent::CommandStarted {
        command_id: 77,
        node_id: daemon.node_id().clone(),
        repo_identity: repo_identity.clone(),
        repo: Some(repo.clone()),
        description: "streamed event".to_string(),
    });

    let event_line = tokio::time::timeout(Duration::from_secs(2), reader.next_line())
        .await
        .expect("timeout waiting for event")
        .expect("read event line")
        .expect("event payload");
    let event_msg: Message = serde_json::from_str(&event_line).expect("parse event");
    match event_msg {
        Message::Event { event } => match *event {
            DaemonEvent::CommandStarted { command_id, repo_identity: event_identity, repo: event_repo, description, .. } => {
                assert_eq!(command_id, 77);
                assert_eq!(event_identity, repo_identity);
                assert_eq!(event_repo.as_deref(), Some(repo.as_path()));
                assert_eq!(description, "streamed event");
            }
            other => panic!("expected CommandStarted event, got {other:?}"),
        },
        other => panic!("expected event message, got {other:?}"),
    }

    drop(writer);
    let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    assert_eq!(client_count.load(Ordering::SeqCst), 0, "request client should be removed after disconnect");
}

// A named identity refusal must reach the client's handshake, rather than an
// unmatched response after Hello that the request multiplexer would discard.
#[tokio::test]
async fn unavailable_main_peer_reports_named_error_before_hello() {
    let (_tmp, daemon) = empty_daemon().await;
    let (_shutdown, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, _shutdown_requests) = mpsc::unbounded_channel();
    let (client, server) = message_session_pair();
    let router = empty_remote_command_router(&daemon);
    let task = tokio::spawn(super::handle_client_session_with_identity(
        server,
        daemon,
        shutdown_request_tx,
        shutdown_rx,
        router,
        Arc::new(AtomicUsize::new(0)),
        Arc::new(Notify::new()),
        flotilla_agent::shared_in_memory_agent_state_store(),
        None,
        super::CallerIdentity::UnixPeer { peer: None },
    ));
    client.write(current_client_hello()).await.unwrap();
    let Message::Response { response, .. } = read_session_message(&client).await else { panic!("identity refusal precedes Hello") };
    assert!(matches!(*response, ResponseResult::Err { message, .. } if message.starts_with("CallerIdentityUnavailable:")));
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn handle_client_session_dispatches_request_messages() {
    let (_tmp, daemon) = empty_daemon().await;
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, _shutdown_request_rx) = mpsc::unbounded_channel();
    let client_count = Arc::new(AtomicUsize::new(0));
    let client_notify = Arc::new(Notify::new());
    let (client_session, server_session) = message_session_pair();

    let daemon_for_task = Arc::clone(&daemon);
    let count_ref = Arc::clone(&client_count);
    let notify_ref = Arc::clone(&client_notify);
    let handle = tokio::spawn(async move {
        let remote_command_router = empty_remote_command_router(&daemon_for_task);
        handle_client_session(
            server_session,
            daemon_for_task,
            shutdown_request_tx,
            shutdown_rx,
            remote_command_router,
            count_ref,
            notify_ref,
            flotilla_agent::shared_in_memory_agent_state_store(),
            None,
        )
        .await;
    });

    complete_client_hello(&client_session).await;
    client_session.write(Message::Request { id: 1, request: Request::ListRepos }).await.expect("write request");

    match ok_response(read_session_message(&client_session).await, 1) {
        Response::ListRepos(_) => {}
        other => panic!("expected ListRepos response, got {other:?}"),
    }

    drop(client_session);
    let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
}

#[tokio::test]
async fn hello_and_shutdown_remain_responsive_under_scoped_convoy_load() {
    let (_tmp, daemon) = empty_daemon().await;
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, mut shutdown_request_rx) = mpsc::unbounded_channel();
    let client_count = Arc::new(AtomicUsize::new(0));
    let client_notify = Arc::new(Notify::new());
    let (client_session, server_session) = message_session_pair();

    let daemon_for_task = Arc::clone(&daemon);
    let count_ref = Arc::clone(&client_count);
    let notify_ref = Arc::clone(&client_notify);
    let handle = tokio::spawn(async move {
        let remote_command_router = empty_remote_command_router(&daemon_for_task);
        handle_client_session(
            server_session,
            daemon_for_task,
            shutdown_request_tx,
            shutdown_rx,
            remote_command_router,
            count_ref,
            notify_ref,
            flotilla_agent::shared_in_memory_agent_state_store(),
            None,
        )
        .await;
    });

    // #2775: serve the first Hello and shutdown while the same runtime is
    // projecting 512 convoys for 64 presentation subscriptions across 32 scopes.
    // In-memory MessageSessions exercise the real client handler and dispatcher.
    let state = daemon.aggregator_projection_state().await;
    {
        let mut view = state.write().await;
        for index in 0..512 {
            let resource = flotilla_protocol::ResourceRef::new("flotilla.work/v1", "Convoy", "flotilla", format!("work-{index}"));
            let row = flotilla_protocol::ConvoyRow::builder()
                .home(flotilla_protocol::HostName::new("local"))
                .resource(resource)
                .name(format!("work-{index}"))
                .workflow_ref("scratch")
                .phase(flotilla_protocol::ConvoyPhase::Pending)
                .project_ref(format!("project-{}", index % 32))
                .build();
            view.local_rows.insert(row.resource.clone(), row);
        }
        view.seq = 1;
    }
    for index in 0..32 {
        let query = QueryId::Convoys { scope: Some(flotilla_protocol::QueryScope::new("flotilla", format!("project-{index}"))) };
        for _ in 0..2 {
            state.replace_subscriber(uuid::Uuid::new_v4(), &[QueryCursor { query: query.clone(), since: None }]);
        }
        state.result_set_for(&query).await.expect("initial scoped snapshot");
    }
    state.changed_scoped_convoy_result_sets().await;
    let (started_tx, started_rx) = oneshot::channel();
    let load = tokio::spawn(async move {
        started_tx.send(()).expect("load observer");
        for update in 0..1000 {
            {
                let mut view = state.write().await;
                let row = view.local_rows.values_mut().find(|row| row.name == "work-0").expect("loaded convoy");
                row.workflow_ref = format!("update-{update}");
                view.seq += 1;
            }
            state.changed_scoped_convoy_result_sets().await;
            tokio::task::yield_now().await;
        }
    });
    started_rx.await.expect("projection load starts");
    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_millis(250), async {
        complete_client_hello(&client_session).await;
        client_session.write(Message::Request { id: 1, request: Request::Shutdown }).await.expect("send first shutdown request");
        assert!(matches!(ok_response(read_session_message(&client_session).await, 1), Response::Shutdown));
        assert_eq!(shutdown_request_rx.recv().await, Some(()));
    })
    .await
    .expect("Hello and first shutdown must stay responsive under load");
    let elapsed = started.elapsed();
    eprintln!("Hello + first shutdown under scoped load: {elapsed:?}");
    assert!(elapsed < Duration::from_millis(250), "runtime was starved for {elapsed:?}");
    load.abort();
    handle.await.expect("shutdown client handler");
}

#[tokio::test]
async fn shutdown_request_is_acknowledged_before_the_connection_closes() {
    let (_tmp, client_stream, handle, client_count, mut shutdown_requests) = spawn_test_client_handler().await;
    let (read_half, write_half) = client_stream.into_split();
    let mut reader = BufReader::new(read_half).lines();
    let mut writer = BufWriter::new(write_half);

    flotilla_protocol::framing::write_message_line(&mut writer, &current_client_hello()).await.expect("write client hello");
    let hello = reader.next_line().await.expect("read hello").expect("hello payload");
    assert!(matches!(serde_json::from_str::<Message>(&hello).expect("parse hello"), Message::Hello { .. }));

    flotilla_protocol::framing::write_message_line(&mut writer, &Message::Request { id: 7, request: Request::Shutdown })
        .await
        .expect("write shutdown request");
    let response = reader.next_line().await.expect("read response").expect("shutdown response payload");
    match ok_response(serde_json::from_str(&response).expect("parse shutdown response"), 7) {
        Response::Shutdown => {}
        other => panic!("expected shutdown response, got {other:?}"),
    }
    assert_eq!(shutdown_requests.recv().await, Some(()), "server should begin shutdown only after acknowledging the request");

    let eof = reader.next_line().await.expect("read shutdown EOF");
    assert!(eof.is_none(), "shutdown requester should receive a clean EOF");
    handle.await.expect("join shutdown connection");
    assert_eq!(client_count.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn handle_client_session_streams_daemon_events_to_request_clients() {
    let (_tmp, daemon) = empty_daemon().await;
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, _shutdown_request_rx) = mpsc::unbounded_channel();
    let client_count = Arc::new(AtomicUsize::new(0));
    let client_notify = Arc::new(Notify::new());
    let (client_session, server_session) = message_session_pair();

    let daemon_for_task = Arc::clone(&daemon);
    let count_ref = Arc::clone(&client_count);
    let notify_ref = Arc::clone(&client_notify);
    let handle = tokio::spawn(async move {
        let remote_command_router = empty_remote_command_router(&daemon_for_task);
        handle_client_session(
            server_session,
            daemon_for_task,
            shutdown_request_tx,
            shutdown_rx,
            remote_command_router,
            count_ref,
            notify_ref,
            flotilla_agent::shared_in_memory_agent_state_store(),
            None,
        )
        .await;
    });

    complete_client_hello(&client_session).await;
    client_session.write(Message::Request { id: 1, request: Request::ListRepos }).await.expect("write request");

    match ok_response(read_session_message(&client_session).await, 1) {
        Response::ListRepos(_) => {}
        other => panic!("expected ListRepos response, got {other:?}"),
    }
    assert_eq!(client_count.load(Ordering::SeqCst), 1, "request client should be tracked while connected");

    let repo_identity = RepoIdentity { authority: "github.com".into(), path: "owner/repo".into() };
    let repo = PathBuf::from("/tmp/repo");
    daemon.send_event(DaemonEvent::CommandStarted {
        command_id: 77,
        node_id: daemon.node_id().clone(),
        repo_identity: repo_identity.clone(),
        repo: Some(repo.clone()),
        description: "streamed event".to_string(),
    });

    match read_session_message(&client_session).await {
        Message::Event { event } => match *event {
            DaemonEvent::CommandStarted { command_id, repo_identity: event_identity, repo: event_repo, description, .. } => {
                assert_eq!(command_id, 77);
                assert_eq!(event_identity, repo_identity);
                assert_eq!(event_repo.as_deref(), Some(repo.as_path()));
                assert_eq!(description, "streamed event");
            }
            other => panic!("expected CommandStarted event, got {other:?}"),
        },
        other => panic!("expected event message, got {other:?}"),
    }

    drop(client_session);
    let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
    assert_eq!(client_count.load(Ordering::SeqCst), 0, "request client should be removed after disconnect");
}

async fn assert_client_hello_rejected(versions: VersionRange) {
    let (_tmp, daemon) = empty_daemon().await;
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, _shutdown_request_rx) = mpsc::unbounded_channel();
    let client_count = Arc::new(AtomicUsize::new(0));
    let client_notify = Arc::new(Notify::new());

    let (client_stream, server_stream) = tokio::net::UnixStream::pair().expect("pair");
    let daemon_for_task = Arc::clone(&daemon);
    let count_ref = Arc::clone(&client_count);
    let notify_ref = Arc::clone(&client_notify);
    let handle = tokio::spawn(async move {
        let remote_command_router = empty_remote_command_router(&daemon_for_task);
        handle_client(
            server_stream,
            daemon_for_task,
            shutdown_request_tx,
            shutdown_rx,
            remote_command_router,
            count_ref,
            notify_ref,
            flotilla_agent::shared_in_memory_agent_state_store(),
            None,
        )
        .await;
    });

    let (read_half, write_half) = client_stream.into_split();
    let mut reader = BufReader::new(read_half).lines();
    let mut writer = BufWriter::new(write_half);

    let hello = Message::Hello {
        protocol_version: versions.current,
        oldest_version: Some(versions.oldest),
        node_id: NodeId::new("client"),
        display_name: "client".into(),
        session_id: uuid::Uuid::nil(),
        connection_role: Some(flotilla_protocol::ConnectionRole::Client),
        surface: None,
        crew_claims: Default::default(),
    };
    flotilla_protocol::framing::write_message_line(&mut writer, &hello).await.expect("write hello");

    // The server replies with its own Hello (so the client can name both
    // ranges), then closes without entering the session loop.
    let line = reader.next_line().await.expect("read hello response").expect("hello line");
    let hello_back: Message = serde_json::from_str(&line).expect("parse hello");
    match hello_back {
        Message::Hello { protocol_version, oldest_version, .. } => {
            assert_eq!(VersionRange::from_hello(protocol_version, oldest_version), Interface::ClientSocket.range())
        }
        other => panic!("expected hello response, got {other:?}"),
    }

    let eof = tokio::time::timeout(Duration::from_secs(2), reader.next_line())
        .await
        .expect("server should close the mismatched connection promptly")
        .expect("read after hello");
    assert!(eof.is_none(), "expected EOF after a hello sharing no version, got {eof:?}");
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("rejected connection handler should exit")
        .expect("join rejected connection handler");
}

#[tokio::test]
async fn handle_client_rejects_a_client_hello_sharing_no_version() {
    let ours = Interface::ClientSocket.range();
    assert_client_hello_rejected(VersionRange::new(ours.current + 1, ours.current + 1)).await;
}

#[tokio::test(start_paused = true)]
async fn connection_without_preface_is_closed_at_handshake_deadline() {
    let (_tmp, mut client, handle, client_count, _shutdown_tx) = spawn_test_client_handler().await;
    tokio::task::yield_now().await;

    tokio::time::advance(CONNECTION_PREFACE_TIMEOUT).await;
    tokio::task::yield_now().await;

    let mut byte = [0_u8; 1];
    assert_eq!(client.read(&mut byte).await.expect("read closed connection"), 0);
    handle.await.expect("join timed-out connection handler");
    assert_eq!(client_count.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn partial_hello_is_closed_at_handshake_deadline() {
    let (_tmp, mut client, handle, client_count, _shutdown_tx) = spawn_test_client_handler().await;
    client.write_all(b"{").await.expect("write partial hello");
    tokio::task::yield_now().await;

    tokio::time::advance(HELLO_HANDSHAKE_TIMEOUT).await;
    tokio::task::yield_now().await;

    let mut byte = [0_u8; 1];
    assert_eq!(client.read(&mut byte).await.expect("read closed connection"), 0);
    handle.await.expect("join timed-out connection handler");
    assert_eq!(client_count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn live_daemon_reaps_partial_peer_dial_churn() {
    const DIAL_COUNT: usize = 32;

    let tmp = tempfile::tempdir().expect("tempdir");
    let socket_dir = TestSocketDir::new();
    let socket_path = socket_dir.socket_path("churn.sock");
    let config = test_config_store(tmp.path().join("config"));
    let server = DaemonServer::new(Vec::new(), config, fake_discovery(false), socket_path.clone(), StdDuration::from_secs(60))
        .await
        .expect("create daemon server");
    let shutdown_tx = server.shutdown_tx.clone();
    let server_task = tokio::spawn(server.run());
    while !socket_path.exists() {
        tokio::task::yield_now().await;
    }

    assert_eq!(std::fs::metadata(&socket_path).expect("socket mode").mode() & 0o777, 0o600);
    let mut stalled_dials = Vec::new();
    for _ in 0..DIAL_COUNT {
        let mut stream = tokio::net::UnixStream::connect(&socket_path).await.expect("dial live daemon");
        stream.write_all(b"{").await.expect("write partial hello");
        stalled_dials.push(stream);
    }
    tokio::task::yield_now().await;

    tokio::time::pause();
    tokio::time::advance(HELLO_HANDSHAKE_TIMEOUT).await;
    tokio::task::yield_now().await;
    for stream in &mut stalled_dials {
        let mut byte = [0_u8; 1];
        assert_eq!(stream.read(&mut byte).await.expect("read closed stalled dial"), 0);
    }

    drop(stalled_dials);
    shutdown_tx.send(true).expect("request daemon shutdown");
    server_task.await.expect("join daemon server").expect("daemon server should stop cleanly");
}

#[test]
fn accept_errors_back_off_exponentially_and_reset_after_success() {
    let mut backoff = AcceptErrorBackoff::default();
    assert_eq!(backoff.next_delay(), ACCEPT_ERROR_INITIAL_BACKOFF);
    assert_eq!(backoff.next_delay(), ACCEPT_ERROR_INITIAL_BACKOFF * 2);
    for _ in 0..10 {
        backoff.next_delay();
    }
    assert_eq!(backoff.next_delay(), ACCEPT_ERROR_MAX_BACKOFF);

    backoff.reset();
    assert_eq!(backoff.next_delay(), ACCEPT_ERROR_INITIAL_BACKOFF);
}

#[tokio::test(start_paused = true)]
async fn handle_client_session_filters_query_events_until_subscribed() {
    let (_tmp, daemon) = empty_daemon().await;
    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    let (shutdown_request_tx, _shutdown_request_rx) = mpsc::unbounded_channel();
    let client_count = Arc::new(AtomicUsize::new(0));
    let client_notify = Arc::new(Notify::new());
    let (client_session, server_session) = message_session_pair();

    let daemon_for_task = Arc::clone(&daemon);
    let count_ref = Arc::clone(&client_count);
    let notify_ref = Arc::clone(&client_notify);
    let handle = tokio::spawn(async move {
        let remote_command_router = empty_remote_command_router(&daemon_for_task);
        handle_client_session(
            server_session,
            daemon_for_task,
            shutdown_request_tx,
            shutdown_rx,
            remote_command_router,
            count_ref,
            notify_ref,
            flotilla_agent::shared_in_memory_agent_state_store(),
            None,
        )
        .await;
    });

    complete_client_hello(&client_session).await;
    // Establish the event relay with a first request.
    client_session.write(Message::Request { id: 1, request: Request::ListRepos }).await.expect("write request");
    match ok_response(read_session_message(&client_session).await, 1) {
        Response::ListRepos(_) => {}
        other => panic!("expected ListRepos response, got {other:?}"),
    }

    let result_delta = |seq| {
        DaemonEvent::ResultDelta(Box::new(ResultDelta {
            seq,
            changes: QueryChanges::Convoys { scope: None, changed: vec![], removed: vec![] },
            state: None,
        }))
    };
    let marker = |command_id| DaemonEvent::CommandStarted {
        command_id,
        node_id: daemon.node_id().clone(),
        repo_identity: RepoIdentity { authority: "github.com".into(), path: "owner/repo".into() },
        repo: None,
        description: "marker".to_string(),
    };

    // Before subscribing, query events must be filtered: send a delta then a
    // marker; the marker must be the next event on the socket.
    daemon.send_event(result_delta(1));
    daemon.send_event(marker(1));
    match read_session_message(&client_session).await {
        Message::Event { event } => match *event {
            DaemonEvent::CommandStarted { command_id, .. } => assert_eq!(command_id, 1),
            other => panic!("unsubscribed query delta should be filtered; got {other:?}"),
        },
        other => panic!("expected event message, got {other:?}"),
    }

    // Subscribe: the response replays a full ResultSet for the stale cursor.
    client_session
        .write(Message::Request {
            id: 2,
            request: Request::SubscribeQueries {
                queries: vec![
                    QueryCursor { query: QueryId::Convoys { scope: None }, since: None },
                    QueryCursor { query: QueryId::StandingRoles { scope: None }, since: None },
                ],
            },
        })
        .await
        .expect("write subscribe request");
    match ok_response(read_session_message(&client_session).await, 2) {
        Response::SubscribeQueries(events) => {
            assert_eq!(events.len(), 2, "both subscribed queries get initial snapshots");
        }
        other => panic!("expected SubscribeQueries response, got {other:?}"),
    }

    // #3244: recovery returns only requested stale queries, leaves current
    // cursors alone, replays full sets for ahead cursors, and refuses unowned queries.
    let mut recovered_seq = None;
    for (id, query, since) in [
        (3, QueryId::Convoys { scope: None }, None),
        (4, QueryId::Convoys { scope: None }, Some(0)),
        (5, QueryId::Convoys { scope: None }, Some(u64::MAX)),
        (6, QueryId::Independents { scope: None }, None),
    ] {
        let since = if id == 4 { recovered_seq } else { since };
        client_session
            .write(Message::Request { id, request: Request::RecoverQueries { queries: vec![QueryCursor { query, since }] } })
            .await
            .expect("recover request");
        let reply = read_session_message(&client_session).await;
        if id == 6 {
            assert!(matches!(&reply, Message::Response { response, .. } if matches!(**response, ResponseResult::Err { .. })), "{reply:?}");
        } else {
            let Response::RecoverQueries(events) = ok_response(reply, id) else { panic!("recovery response") };
            if id == 3 || id == 5 {
                assert_eq!(events.len(), 1);
                let DaemonEvent::ResultSet(set) = &events[0] else { panic!("full recovery set") };
                assert_eq!(set.query(), QueryId::Convoys { scope: None });
                if id == 5 {
                    assert_eq!(Some(set.seq), recovered_seq, "ahead cursor must replay the current full set");
                }
                recovered_seq = Some(set.seq);
            } else {
                assert!(events.is_empty(), "current cursor needs no replay");
            }
        }
    }
    // Recovery must not silently remove a sibling subscription.
    daemon.send_event(DaemonEvent::ResultDelta(Box::new(ResultDelta {
        seq: 2,
        changes: QueryChanges::StandingRoles { scope: None, changed: vec![], removed: vec![] },
        state: None,
    })));
    assert!(matches!(read_session_message(&client_session).await, Message::Event { event }
        if matches!(&*event, DaemonEvent::ResultDelta(delta) if delta.query() == QueryId::StandingRoles { scope: None })));

    // After subscribing, query deltas reach the socket.
    daemon.send_event(result_delta(2));
    match read_session_message(&client_session).await {
        Message::Event { event } => match *event {
            DaemonEvent::ResultDelta(delta) => {
                assert_eq!(delta.query(), QueryId::Convoys { scope: None });
                assert_eq!(delta.seq, 2);
            }
            other => panic!("expected ResultDelta after subscribing, got {other:?}"),
        },
        other => panic!("expected event message, got {other:?}"),
    }

    drop(client_session);
    let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
}

#[tokio::test]
async fn daemon_server_new_returns_error_for_invalid_daemon_config() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path().join("config");
    std::fs::create_dir_all(&base).expect("create config directory");
    std::fs::write(base.join("daemon.toml"), "machine_id = \"test-machine\"\nenvironments = 123\n").expect("write invalid daemon config");

    let config = Arc::new(ConfigStore::with_base(&base));
    let result = DaemonServer::new(vec![], config, fake_discovery(false), tmp.path().join("test.sock"), Duration::from_secs(60)).await;

    match result {
        Ok(_) => panic!("invalid daemon config should return startup error"),
        Err(err) => assert!(err.contains("failed to parse")),
    }
}

// The fake stands in for Docker's process boundary: its inventory call stays
// blocked until the test explicitly releases it, independently of wall time.
struct GatedStartupEnvironmentProvider {
    entered: Notify,
    release: tokio::sync::Semaphore,
    completed: AtomicUsize,
}

#[async_trait::async_trait]
impl flotilla_environment::environment::EnvironmentProvider for GatedStartupEnvironmentProvider {
    flotilla_discovery_testkit::injected_environment_provider!();
    async fn prepare(
        &self,
        _spec: &flotilla_resources::EnvironmentSpec,
        _opts: &flotilla_environment::environment::PrepareOpts,
    ) -> Result<flotilla_environment::environment::PreparedEnvironment, flotilla_environment::environment::EnvironmentProvisionError> {
        Err("unused".into())
    }
    async fn provision(
        &self,
        _id: EnvironmentId,
        _image: &flotilla_environment::environment::PreparedEnvironment,
        _opts: flotilla_environment::environment::ProvisionOpts,
    ) -> Result<flotilla_environment::environment::EnvironmentHandle, EnvironmentProvisionError> {
        Err("unused".into())
    }
    async fn list(&self) -> Result<Vec<flotilla_environment::environment::EnvironmentHandle>, String> {
        self.entered.notify_one();
        self.release.acquire().await.expect("release reconciliation").forget();
        self.completed.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
    async fn destroy(&self, _id: &str) -> Result<(), String> {
        Err("unused".into())
    }
}

struct GatedStartupEnvironmentFactory(Arc<GatedStartupEnvironmentProvider>);

#[async_trait::async_trait]
impl flotilla_discovery_api::Factory for GatedStartupEnvironmentFactory {
    type Descriptor = flotilla_discovery_api::ProviderDescriptor;
    type Output = dyn flotilla_environment::environment::EnvironmentProvider;
    fn descriptor(&self) -> Self::Descriptor {
        flotilla_discovery_api::ProviderDescriptor::named(flotilla_discovery_api::ProviderCategory::EnvironmentProvider, "docker")
    }
    async fn probe(
        &self,
        _env: &flotilla_discovery_api::EnvironmentBag,
        _config: &dyn provider_config::ProviderConfigView,
        _root: &flotilla_paths::path_context::ExecutionEnvironmentPath,
        _runner: Arc<dyn flotilla_provider_runtime::CommandRunner>,
    ) -> Result<Arc<Self::Output>, Vec<flotilla_discovery_api::UnmetRequirement>> {
        Ok(self.0.clone())
    }
}

// #2487: stalled restoration must not hold up the listening socket or the
// local fleet heartbeat. Releasing the process call must still finish recovery.
#[tokio::test(start_paused = true)]
async fn slow_startup_reconciliation_does_not_delay_listening_or_fleet_health() {
    use flotilla_resources::{
        CredentialConsumer, CredentialLifecycle, CredentialPlacementRequirements, CredentialSource, CredentialSpec, CredentialSpecSpec,
        VesselRequirement, WorkflowSnapshot,
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let socket_dir = TestSocketDir::new();
    let socket_path = socket_dir.socket_path("startup.sock");
    let config = test_config_store(tmp.path().join("config"));
    let provider = Arc::new(GatedStartupEnvironmentProvider {
        entered: Notify::new(),
        release: tokio::sync::Semaphore::new(0),
        completed: AtomicUsize::new(0),
    });
    let credential_runner = Arc::new(GatedCredentialPreflight::new());
    let mut discovery = fake_discovery(false);
    discovery.runner = credential_runner.clone();
    discovery.env =
        Arc::new(flotilla_discovery_testkit::TestEnvVars::new([("TEST_WORK_TOKEN", "fake-test-token"), ("FLOTILLA_PROBE_MODELS", "")]));
    discovery.factories.environment_providers.push(Box::new(GatedStartupEnvironmentFactory(provider.clone())));
    let server =
        DaemonServer::new(Vec::new(), config.clone(), discovery, socket_path.clone(), StdDuration::from_secs(60)).await.expect("server");
    let daemon = server.daemon();
    // Match feta's stored convoy count without making wall time the slow-work oracle: landed
    // launches on the engine, which the runtime's restoration reads.
    let path = daemon.convoy_engine_path();
    for index in 0..143 {
        let mut convoy = flotilla_engine_convoys_testkit::convoy(
            &format!("stored-{index}"),
            ConvoySpec::builder().workflow_ref("finished-workflow".to_string()).project_ref("flotilla".to_string()).build(),
            flotilla_engine_convoys_testkit::single_agent("coder"),
        );
        convoy.name = flotilla_engine_convoys_testkit::launch(&path, convoy.clone()).await;
        flotilla_engine_convoys_testkit::land(&path, &convoy).await;
    }
    let env_ref = format!("host-direct-{}", daemon.local_host_id().expect("local host"));
    daemon
        .resource_reads()
        .keyed::<CredentialSpec>()
        .create(
            "flotilla",
            &InputMeta::builder().name("work-token".into()).build(),
            CredentialSpecSpec {
                consumer: CredentialConsumer::Claude,
                source: CredentialSource::Env { name: "TEST_WORK_TOKEN".into() },
                lifecycle: CredentialLifecycle::Issued,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("credential declaration");
    let status = WorkflowSnapshot {
        cascade: None,
        stall_nudges: Default::default(),
        supervision: None,
        exit: None,
        turn_delivery: Default::default(),
        vessels: vec![VesselRequirement::builder()
            .name("work".into())
            .credential_refs(std::collections::BTreeSet::from(["work-token".into()]))
            .crew(vec![flotilla_engine_convoys_testkit::agent("coder")])
            .build()],
    };
    let spec = ConvoySpec::builder().workflow_ref("test".into()).project_ref("flotilla".into()).build();
    let convoy = flotilla_engine_convoys_testkit::launch(
        &daemon.convoy_engine_path(),
        flotilla_engine_convoys_testkit::convoy("live-credential-work", spec, status),
    )
    .await;
    // Written on its decided store before the runtime starts, as the runtime's engine finds it.
    let vessels = flotilla_provisioning_testkit::VesselsFixture::over_service(&daemon.decided_store());
    let vessel = vessels.request(&convoy, "work", daemon.local_host_id().expect("local host").as_str());
    vessels.ready(&vessel, &env_ref);
    // The live crew's launch, running before this start as the last run's controller left it.
    let spec = TerminalLaunchRequest {
        session: "live-crew".into(),
        environment: env_ref,
        vessel: Some(vessel),
        role: "coder".into(),
        pool: "fake-terminals".into(),
        cwd: "/workspace".into(),
        env: Default::default(),
        source: TerminalLaunchSource::Agent {
            capability: "code".into(),
            adapter: None,
            model: None,
            brief: TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".into(),
                content: "test".into(),
                copies: Vec::new(),
            },
        },
    };
    let terminals = runtime_terminals(&daemon);
    let launch = terminals.request(&spec);
    terminals.ready(&launch, "live-crew", &Default::default());
    let runtime = tokio::time::timeout(
        StdDuration::from_secs(2),
        crate::runtime::DaemonRuntime::start_with_options(
            daemon.clone(),
            config,
            Some(socket_path.clone()),
            crate::runtime::RuntimeOptions { startup_ready: Some(server.startup_ready()), ..crate::runtime::RuntimeOptions::default() },
        ),
    )
    .await
    .expect("startup must return while reconciliation is blocked")
    .expect("runtime");
    assert_eq!(provider.completed.load(Ordering::SeqCst), 0);
    let shutdown = server.shutdown_tx.clone();
    let task = tokio::spawn(server.run());
    tokio::time::timeout(StdDuration::from_secs(2), provider.entered.notified()).await.expect("background reconciliation starts");
    assert_eq!(provider.completed.load(Ordering::SeqCst), 0);
    let client = tokio::time::timeout(StdDuration::from_secs(2), flotilla_client::SocketDaemon::connect(&socket_path))
        .await
        .expect("accept while reconciliation is blocked")
        .expect("client");
    let health = tokio::time::timeout(
        StdDuration::from_secs(2),
        client.execute_query(Command::builder().action(CommandAction::QueryFleetHealth {}).build(), uuid::Uuid::nil()),
    )
    .await
    .expect("fleet responds while reconciliation is blocked")
    .expect("fleet query");
    let CommandValue::FleetHealth(health) = health else { panic!("unexpected fleet result: {health:?}") };
    let local = health.hosts.iter().find(|host| host.is_local).expect("local fleet row");
    assert!(local.heartbeat_at.is_some(), "heartbeat publishes before reconciliation completes");
    provider.release.add_permits(2);
    tokio::time::timeout(StdDuration::from_secs(2), async {
        while provider.completed.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("startup inventory and adoption complete after release");
    tokio::time::timeout(StdDuration::from_secs(2), credential_runner.entered.notified())
        .await
        .expect("background startup stages live crew credentials");
    let health = tokio::time::timeout(
        StdDuration::from_secs(2),
        client.execute_query(Command::builder().action(CommandAction::QueryFleetHealth {}).build(), uuid::Uuid::nil()),
    )
    .await
    .expect("fleet also responds during blocked credential staging")
    .expect("fleet query");
    assert!(matches!(health, CommandValue::FleetHealth(_)));
    credential_runner.release.add_permits(1);
    tokio::time::timeout(StdDuration::from_secs(2), async {
        while credential_runner.completed.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("background startup completes credential delivery");
    runtime.shutdown().await;
    shutdown.send(true).expect("shutdown");
    task.await.expect("server task").expect("server stops");
}

// Finished connections must be reaped while accepting remains open; an in-flight
// connection must remain owned until shutdown drains it (issue #3103).
#[hegel::test]
fn completed_connection_tasks_are_bounded(tc: hegel::TestCase) {
    // Empty, singleton, and repeated batches with interleaved live connections.
    let batches = tc.draw(hegel::generators::integers::<usize>().min_value(0).max_value(16));
    let batch_size = tc.draw(hegel::generators::integers::<usize>().min_value(1).max_value(32));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let mut tasks = tokio::task::JoinSet::new();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        tasks.spawn(async {
            let _ = release_rx.await;
        });
        for _ in 0..batches {
            for _ in 0..batch_size {
                // In-memory boundary: a short-lived client handler exits on EOF.
                let (client, mut server) = tokio::io::duplex(1);
                tasks.spawn(async move {
                    let mut byte = [0];
                    assert_eq!(server.read(&mut byte).await.unwrap(), 0);
                });
                drop(client);
            }
            for _ in 0..batch_size {
                let event =
                    tokio::time::timeout(Duration::from_secs(1), super::next_connection_event(std::future::pending::<()>(), &mut tasks))
                        .await
                        .expect("completed connections must be reaped without another accept");
                assert!(event.is_none());
            }
            assert_eq!(tasks.len(), 1, "only the live connection may remain retained");
        }
        // An empty collector must still accept, and successful accepts must not
        // cancel the live connection that shutdown will later await.
        assert_eq!(super::next_connection_event(async { 7 }, &mut tasks).await, Some(7));
        assert_eq!(tasks.len(), 1);
        release_tx.send(()).unwrap();
        assert!(tasks.join_next().await.unwrap().is_ok());
        assert!(tasks.is_empty());
        assert_eq!(super::next_connection_event(async { 9 }, &mut tasks).await, Some(9));
    });
}

// Panic and cancellation must both release their retained task entries.
#[tokio::test]
async fn failed_connection_tasks_are_reaped() {
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(async {
        panic!("connection panic");
    });
    tasks.spawn(std::future::pending()).abort();
    for _ in 0..2 {
        assert!(super::next_connection_event(std::future::pending::<()>(), &mut tasks).await.is_none());
    }
    assert!(tasks.is_empty());
}

pub(super) use crate::testkits::engine::engine_environments;
use crate::testkits::engine::{admit_convoy, current_launch, engine as install_engine};

pub(super) async fn placed_crew_daemon(environment: &str) -> (tempfile::TempDir, Arc<InProcessDaemon>) {
    let (_tmp, daemon) = empty_daemon().await;
    place_crew(&daemon, environment, PlacedCrew { convoy: "own", session: "placed-session" }).await;
    (_tmp, daemon)
}

/// One active single-agent convoy whose coder session is placed in an Environment.
pub(super) struct PlacedCrew<'a> {
    pub convoy: &'a str,
    pub session: &'a str,
}

/// The launch that serves convoy `convoy`'s work at `daemon`: its crew's vessel.
pub(super) fn vessel_of(daemon: &InProcessDaemon, convoy: &str) -> String {
    let engine = install_engine(daemon);
    flotilla_resources::vessel_records::VesselRecords::of_convoy(engine.vessels.vessels.as_ref(), &current_launch(daemon, convoy))
        .expect("read launches")
        .pop()
        .expect("a launch")
        .name
}

/// The newest launch of session `session` at `daemon`'s engine: the crew id of its crew.
pub(super) fn launch_of(daemon: &InProcessDaemon, session: &str) -> String {
    let engine = install_engine(daemon);
    flotilla_resources::terminal_records::TerminalRecords::get(engine.terminals.terminals.as_ref(), session, None)
        .expect("read launch")
        .expect("a launch")
        .name
}

/// Session `session` as `daemon` reads it.
pub(super) fn session_read(daemon: &InProcessDaemon, session: &str) -> CrewSession {
    crew_sessions::get(daemon.lifecycle_reads().as_ref(), session).expect("read session").expect("a session")
}

/// Places `placed`'s crew in `environment`, returning its convoy's launch.
pub(super) async fn place_crew(daemon: &InProcessDaemon, environment: &str, placed: PlacedCrew<'_>) -> String {
    place_crew_in(daemon, environment, placed, "flotilla").await
}

/// `place_crew` for a crew whose convoy works in `project`.
pub(super) async fn place_crew_in(daemon: &InProcessDaemon, environment: &str, placed: PlacedCrew<'_>, project: &str) -> String {
    let (convoy, spec) = crew_session_in(daemon, environment, placed.convoy, project).await;
    let spec = TerminalLaunchRequest { session: placed.session.into(), ..spec };
    run_session(daemon, &spec, &codex_crew_facts());
    convoy
}

/// An active single-agent convoy `convoy`'s launch, and its coder session placed in
/// `environment`, not yet requested.
pub(super) async fn crew_session(daemon: &InProcessDaemon, environment: &str, convoy: &str) -> (String, TerminalLaunchRequest) {
    crew_session_in(daemon, environment, convoy, "flotilla").await
}

async fn crew_session_in(daemon: &InProcessDaemon, environment: &str, convoy: &str, project: &str) -> (String, TerminalLaunchRequest) {
    let mut vessels = flotilla_resources::single_agent_workflow_spec().vessels;
    // These identity scenarios have no PR deliverable.
    let coder = &mut vessels[0].crew[0];
    coder.deliverer = false;
    coder.completion_conditions.clear();
    coder.promises.clear();
    let status = flotilla_resources::WorkflowSnapshot {
        cascade: None,
        vessels,
        exit: None,
        turn_delivery: Default::default(),
        stall_nudges: Default::default(),
        supervision: None,
    };
    let spec = ConvoySpec::builder().workflow_ref("single-agent".into()).project_ref(project.into()).build();
    let convoy = admit_convoy(daemon, flotilla_engine_convoys_testkit::convoy(convoy, spec, status)).await;
    let vessel = install_engine(daemon).vessels.request(&convoy, "work", daemon.local_host_id().expect("local host").as_str());
    let spec = TerminalLaunchRequest {
        session: "starting-session".into(),
        environment: environment.into(),
        vessel: Some(vessel),
        role: "coder".into(),
        pool: "cleat".into(),
        cwd: "/workspace".into(),
        env: Default::default(),
        source: TerminalLaunchSource::Agent {
            capability: "coding".into(),
            adapter: None,
            model: None,
            brief: TerminalBrief { path: "brief.md".into(), content: "work".into(), copies: Vec::new(), artifact_digest: None },
        },
    };
    (convoy, spec)
}

// Behaviour (d16 finding 1): a launch starts its crew's process before its realise commits, and
// the crew may call at once. Its identity is its launch's request, committed before the process
// starts: a caller whose session is still starting is placed as that launch's crew, at once, and
// as the same crew once realised. An environment with no crew session places none.
#[tokio::test]
async fn a_crew_calling_while_its_session_starts_is_placed_once_realised() {
    let (_tmp, daemon) = empty_daemon().await;
    let (_, spec) = crew_session(&daemon, "starting-environment", "own").await;
    let launch = request_session(&daemon, &spec);
    let placed = || async {
        let crews = super::environment_connection::environment_crews(&daemon, &EnvironmentId::new("starting-environment"))
            .await
            .expect("placement identity");
        crews.into_iter().map(|crew| crew.crew_id).collect::<Vec<_>>()
    };

    assert_eq!(placed().await, vec![launch.clone()], "placed while its session starts");
    install_engine(&daemon).terminals.ready(&launch, "starting-session", &codex_crew_facts());
    assert_eq!(placed().await, vec![launch.clone()], "the same crew once realised");

    let none = super::environment_connection::environment_crews(&daemon, &EnvironmentId::new("empty-environment")).await.expect("read");
    assert!(none.is_empty());
}

/// The facts of a Codex crew's launch that runs trusted.
fn codex_crew_facts() -> flotilla_resources::terminal_records::TerminalLaunchFacts {
    flotilla_resources::terminal_records::TerminalLaunchFacts {
        agent: Some(flotilla_resources::terminal_records::AgentLaunch {
            adapter: "codex".into(),
            model: None,
            stance: "trusted-implicit".into(),
            home: None,
            version: None,
        }),
        ..Default::default()
    }
}

mod ssh_host_forward;
mod tender_callers;

// #3270: the transport's environment constrains every request, independently of
// command context. Exercise the real store and dispatcher over in-memory framing.
#[tokio::test]
async fn environment_transport_refuses_other_convoy_and_host_commands() {
    let (_tmp, daemon) = placed_crew_daemon("placed-environment").await;
    let convoys = daemon.lifecycle_reads();
    let own = current_launch(&daemon, "own");
    // CallerCrew.vessel is the resource reference used by artifact attribution,
    // not the within-convoy vessel display name.
    let crews = super::environment_connection::environment_crews(&daemon, &EnvironmentId::new("placed-environment"))
        .await
        .expect("placement identity");
    assert_eq!(crews[0].vessel, vessel_of(&daemon, "own"));
    // #3271: real indexed placement maps a kernel-derived container identity;
    // new-style container claims never select a crew outside that environment.
    // The environment is realised under its container's immutable ID.
    engine_environments(&daemon).put_ready(
        "placed-environment",
        &serde_json::from_value::<flotilla_resources::EnvironmentSpec>(
            serde_json::json!({"docker": {"host_ref": "host", "image": "image"}}),
        )
        .unwrap(),
        None,
        "kernel-container",
        Default::default(),
    );
    let mounts = caller_mountinfo(&EnvironmentId::new("placed-environment"), true);
    let evidence = flotilla_protocol::CommandCaller {
        principal_ref: flotilla_protocol::PrincipalRef::implicit_for_namespace("flotilla"),
        process: Some(flotilla_protocol::CallerProcess::builder().pid(42).uid(1000).container("kernel-container".into()).build()),
        crew: None,
        host: None,
        via: None,
        session: None,
    };
    let claims = std::collections::HashMap::from([
        ("FLOTILLA_NAMESPACE".into(), "flotilla".into()),
        ("FLOTILLA_CONVOY".into(), current_launch(&daemon, "own")),
        ("FLOTILLA_VESSEL".into(), vessel_of(&daemon, "own")),
        ("FLOTILLA_CREW_ROLE".into(), "coder".into()),
        ("FLOTILLA_CREW_ID".into(), launch_of(&daemon, "placed-session")),
        ("FLOTILLA_TERMINAL_SESSION".into(), "placed-session".into()),
    ]);
    let resolved = super::caller::resolve_main_caller(&daemon, evidence.clone(), &claims, Some(mounts.as_str())).await.unwrap();
    assert!(resolved.transport_bound);
    assert_eq!(resolved.caller.crew.as_ref().unwrap(), &crews[0]);
    for key in claims.keys() {
        let mut forged = claims.clone();
        forged.insert(key.clone(), "other".into());
        assert!(super::caller::resolve_main_caller(&daemon, evidence.clone(), &forged, Some(mounts.as_str()))
            .await
            .unwrap_err()
            .starts_with("CallerIdentityMismatch:"));
    }
    let mut host = evidence.clone();
    host.process.as_mut().unwrap().container = None;
    let host = super::caller::resolve_main_caller(&daemon, host, &claims, None).await.unwrap();
    assert!(!host.transport_bound);
    assert_eq!(host.caller.crew.as_ref(), Some(&crews[0]));
    for identity in ["unknown", "actuation-container-name"] {
        let mut unknown = evidence.clone();
        unknown.process.as_mut().unwrap().container = Some(identity.into());
        assert!(super::caller::resolve_main_caller(&daemon, unknown, &claims, Some(mounts.as_str()))
            .await
            .unwrap_err()
            .starts_with("CallerIdentityUnavailable:"));
    }

    // Environment binding checks all process claims too, before dispatching.
    let mut forged = claims.clone();
    forged.insert("FLOTILLA_CONVOY".into(), "other".into());
    let (forged_client, forged_server) = message_session_pair();
    let (_forged_shutdown, forged_rx) = watch::channel(false);
    let forged_task = tokio::spawn(super::environment_connection::serve(
        forged_server,
        daemon.clone(),
        empty_remote_command_router(&daemon),
        EnvironmentId::new("placed-environment"),
        Some(forged),
        forged_rx,
    ));
    complete_hello_speaking(&forged_client, Interface::Vessel).await;
    forged_client.write(Message::Request { id: 44, request: Request::GetStatus }).await.unwrap();
    let Message::Response { id, response } = read_session_message(&forged_client).await else { panic!("expected refusal") };
    assert_eq!(id, 44);
    assert!(matches!(*response, ResponseResult::Err { message, .. } if message.starts_with("CallerIdentityMismatch:")));
    drop(forged_client);
    forged_task.await.unwrap();

    let router = empty_remote_command_router(&daemon);
    router.install_blob_store(Arc::new(crate::blobs::TieredBlobStore::new(_tmp.path(), Vec::new()))).unwrap();
    let (_shutdown, shutdown_rx) = watch::channel(false);
    let (client, server) = message_session_pair();
    let task = tokio::spawn(super::environment_connection::serve(
        server,
        daemon,
        router,
        EnvironmentId::new("placed-environment"),
        Some(claims),
        shutdown_rx,
    ));
    complete_hello_speaking(&client, Interface::Vessel).await;
    for (index, request) in [
        Request::Shutdown,
        Request::GetStatus,
        Request::Execute {
            request_key: None,
            command: Command::builder()
                .action(CommandAction::QueryCrewList { context: CrewCommandContext { convoy: Some("other".into()), ..Default::default() } })
                .build(),
            trace_context: Default::default(),
        },
    ]
    .into_iter()
    .enumerate()
    {
        client.write(Message::Request { id: index as u64, request }).await.expect("request");
        match read_session_message(&client).await {
            Message::Response { response, .. } => {
                assert!(matches!(response.as_ref(), ResponseResult::Err { message, .. } if message.starts_with("Environment")))
            }
            other => panic!("unexpected response {other:?}"),
        }
    }
    // A crew's own commands and artifacts are verbs now (#4967): the transport refuses them
    // before any reaches the dispatcher, and the promise is not made.
    for (id, request) in [
        (
            9,
            Request::ArtifactPut {
                kind: "review-round".into(),
                subject: String::new(),
                summary: Default::default(),
                media_type: "text/plain".into(),
                source_path: "/evidence.md".into(),
            },
        ),
        (
            10,
            Request::Execute {
                request_key: None,
                command: Command::builder()
                    .action(CommandAction::CrewPromise {
                        context: CrewCommandContext::default(),
                        operation: CrewPromiseOperation::Promise { id: "relay-proof".into(), kind: "pr".into() },
                    })
                    .build(),
                trace_context: Default::default(),
            },
        ),
    ] {
        client.write(Message::Request { id, request }).await.expect("request");
        let Message::Response { response, .. } = read_session_message(&client).await else { panic!("a response") };
        assert!(
            matches!(response.as_ref(), ResponseResult::Err { message, .. } if message.starts_with("EnvironmentCommandDenied:")),
            "{response:?}"
        );
    }
    let convoy = convoy_reads::held(convoys.as_ref(), &own).expect("convoy");
    assert!(!flotilla_resources::promises::owned(&convoy.launch.promises, "work", "coder")
        .iter()
        .any(|promise| promise.id == "relay-proof"));
    drop(client);
    task.await.expect("transport ended");
}

// The environment lease prevents idle shutdown only while a connection exists;
// releasing or aborting it wakes the idle watcher. Explicit shutdown is independent.
#[tokio::test(start_paused = true)]
async fn environment_client_lease_releases_idle_accounting() {
    let count = Arc::new(AtomicUsize::new(0));
    let notify = Arc::new(Notify::new());
    let lease = super::ClientActivityLease::acquire(count.clone(), notify.clone());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    // Consume acquisition's wakeup so it cannot mask a missing release wakeup.
    tokio::time::timeout(Duration::from_secs(1), notify.notified()).await.expect("acquisition wakes idle watcher");
    let notified = notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();
    drop(lease);
    tokio::time::timeout(Duration::from_secs(1), notified).await.expect("release wakes idle watcher");
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

pub(super) async fn supervisor_daemon() -> (tempfile::TempDir, Arc<InProcessDaemon>) {
    use flotilla_resources::{ConvoyEnsure, ConvoyEnsureSpec, Project, ProjectSpec};
    let (_tmp, daemon) = empty_daemon().await;
    let reads = daemon.resource_reads();
    reads
        .keyed::<Project>()
        .create(
            "flotilla",
            &InputMeta::builder().name("project-a".into()).build(),
            serde_json::from_value::<ProjectSpec>(
                serde_json::json!({"display_name": "A", "role_definitions": {"lead": {"subscriptions": [{"topic": "supervision"}]}}}),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    let host = daemon.local_host_id().expect("local host").to_string();
    // The supervisor is the current generation of the standing role `holder` declares, so the
    // engine names it by that role.
    let supervisor = flotilla_resources::convoy::engine::standing_name("project-a", "lead").expect("standing name");
    for (name, project) in [("supervisor", "project-a"), ("target", "project-a"), ("foreign", "project-b")] {
        let mut spec = ConvoySpec::builder().workflow_ref("single-agent".into()).project_ref(project.into()).build();
        let status = flotilla_engine_convoys_testkit::single_agent("coder");
        if name == "supervisor" {
            spec.role = "lead".into();
        }
        let name = if name == "supervisor" { supervisor.as_str() } else { name };
        let mut convoy = flotilla_engine_convoys_testkit::convoy(name, spec, status);
        if name == supervisor {
            convoy.admission_mut().expect("started").provenance.insert(flotilla_resources::ENSURED_FROM_ANNOTATION.into(), "holder".into());
        }
        let launch = admit_convoy(&daemon, convoy).await;
        install_engine(&daemon).vessels.request(&launch, "work", &host);
    }
    let spec = TerminalLaunchRequest {
        session: "supervisor-session".into(),
        environment: "supervisor-environment".into(),
        vessel: Some(vessel_of(&daemon, &supervisor)),
        role: "coder".into(),
        pool: "cleat".into(),
        cwd: "/workspace".into(),
        env: Default::default(),
        source: TerminalLaunchSource::Agent {
            capability: "coding".into(),
            adapter: None,
            model: None,
            brief: TerminalBrief { path: "brief.md".into(), content: "work".into(), copies: Vec::new(), artifact_digest: None },
        },
    };
    let launch = request_session(&daemon, &spec);
    install_engine(&daemon).terminals.ready(&launch, "supervisor-session", &codex_crew_facts());
    reads
        .keyed::<ConvoyEnsure>()
        .create(
            "flotilla",
            &InputMeta::builder().name("holder".into()).build(),
            ConvoyEnsureSpec::builder().project_ref("project-a".into()).role("lead".into()).repositories(Vec::new()).build(),
        )
        .await
        .unwrap();
    (_tmp, daemon)
}

use flotilla_address::Address;

/// A verb a crew reaches through `grants`, on subjects of `subject`.
fn crew_verb(name: &'static str, subject: flotilla_address::Kind, grants: &[flotilla_verbs::CrewGrant]) -> flotilla_verbs::VerbDeclaration {
    flotilla_verbs::VerbDeclaration {
        name,
        subject: subject.token(),
        effect: flotilla_verbs::VerbEffect::Write,
        invocation: false,
        idempotent: false,
        set: false,
        result: None,
        crew: grants.to_vec(),
        crew_only: false,
        here: false,
        own_session: false,
        outside: None,
        params: Vec::new(),
    }
}

/// Whether `crew` may call `verb` on `subject`, as the verb route asks before running it.
async fn crew_may(
    daemon: &Arc<InProcessDaemon>,
    crew: &flotilla_protocol::CallerCrew,
    verb: &flotilla_verbs::VerbDeclaration,
    subject: &Address,
) -> Result<(), String> {
    use super::verbs::Policy;
    let caller = flotilla_protocol::CommandCaller {
        principal_ref: flotilla_protocol::PrincipalRef::implicit_for_namespace(&crew.namespace),
        process: None,
        crew: Some(crew.clone()),
        host: None,
        via: None,
        session: None,
    };
    super::verbs::crew::CrewPolicy { daemon: Arc::clone(daemon) }.allows(&caller, "flotilla", verb, subject).await
}

fn convoy_subject(name: &str) -> Address {
    Address::root(flotilla_address::Kind::Convoy, name).expect("a convoy address")
}

// Supervision authority is where supervision is routed (here a current role holder's
// subscription), not a caller's role spelling: a verb a crew reaches as its project's
// supervisor reaches that project's convoys and the project, and nothing else, and the binding
// ends when its session is launched again, or the project no longer routes supervision to the role
// (#4967).
#[tokio::test]
async fn supervisor_authority_is_a_project_bound_revocable_subject_check() {
    use flotilla_address::Kind;
    use flotilla_verbs::CrewGrant::{Own, Project as InProject, Started, Supervised};
    let (_tmp, daemon) = supervisor_daemon().await;
    let reads = daemon.resource_reads();
    let crew =
        super::environment_connection::environment_crews(&daemon, &EnvironmentId::new("supervisor-environment")).await.unwrap().remove(0);
    let mut ordinary = crew.clone();
    ordinary.role = "governor".into(); // A name alone is never a binding.
    ordinary.terminal_session = None;
    let convoy_verbs = [
        crew_verb("convoy.supervise", Kind::Convoy, &[Supervised]),
        crew_verb("convoy.abandon", Kind::Convoy, &[Started, Supervised]),
        crew_verb("convoy.resume", Kind::Convoy, &[Started, Supervised]),
        crew_verb("convoy.explain", Kind::Convoy, &[Own, Started, Supervised]),
        crew_verb("convoy.crew", Kind::Convoy, &[Own, Supervised]),
    ];
    for (of, allowed) in [("target", true), ("foreign", false)] {
        let subject = convoy_subject(&current_launch(&daemon, of));
        for verb in &convoy_verbs {
            assert_eq!(crew_may(&daemon, &crew, verb, &subject).await.is_ok(), allowed, "{} on {of}", verb.name);
            assert!(crew_may(&daemon, &ordinary, verb, &subject).await.is_err(), "{} on {of}", verb.name);
        }
    }
    let project_verbs = [
        crew_verb("convoy.start", Kind::Project, &[InProject, Supervised]),
        crew_verb("project.explain", Kind::Project, &[Supervised]),
        crew_verb("project.stalls", Kind::Project, &[Supervised]),
    ];
    for (project, allowed) in [("project-a", true), ("project-b", false)] {
        let subject = Address::project(project).unwrap();
        for verb in &project_verbs {
            assert_eq!(crew_may(&daemon, &crew, verb, &subject).await.is_ok(), allowed, "{} on {project}", verb.name);
        }
        let refused = crew_may(&daemon, &ordinary, &project_verbs[1], &subject).await.unwrap_err();
        assert_eq!(refused, "not the project's current supervisor");
    }
    // A verb declaring no crew grant is the user's alone; a foreign namespace is refused first.
    let user_only = crew_verb("convoy.delete", Kind::Convoy, &[]);
    let target = convoy_subject(&current_launch(&daemon, "target"));
    assert_eq!(crew_may(&daemon, &crew, &user_only, &target).await.unwrap_err(), "`convoy.delete` is not available to a crew");
    let mut elsewhere = crew.clone();
    elsewhere.namespace = "other".into();
    assert_eq!(crew_may(&daemon, &elsewhere, &convoy_verbs[0], &target).await.unwrap_err(), "foreign namespace");
    // Once its session has been launched again, the crew id it had holds no authority, and the new one
    // holds what it did (#5561).
    let lifecycles = daemon.lifecycle_reads();
    let terminals = &install_engine(&daemon).terminals;
    terminals.exited(&crew.crew_id, "agent exited with code 0");
    let ended = flotilla_resources::crew_sessions::launch(lifecycles.as_ref(), &crew.crew_id, None).unwrap().expect("its launch");
    flotilla_resources::crew_sessions::renew(lifecycles.as_ref(), &ended).unwrap();
    let next = flotilla_resources::crew_sessions::launch(lifecycles.as_ref(), ended.session(), None).unwrap().expect("its next launch");
    terminals.ready(next.name(), "supervisor-session-again", &codex_crew_facts());
    let project = Address::project("project-a").unwrap();
    let refused = crew_may(&daemon, &crew, &project_verbs[1], &project).await.unwrap_err();
    assert_eq!(refused, "not the project's current supervisor");
    assert!(crew_may(&daemon, &crew, &convoy_verbs[0], &target).await.is_err());
    let mut crew = crew;
    crew.crew_id = next.name().to_owned();
    assert!(crew_may(&daemon, &crew, &project_verbs[1], &project).await.is_ok());
    assert!(crew_may(&daemon, &crew, &convoy_verbs[0], &target).await.is_ok());
    // Authority follows supervision routing: once the Project no longer routes supervision to
    // the role, its holder is no longer the Project's supervisor.
    let projects = reads.keyed::<flotilla_resources::Project>();
    projects.delete("flotilla", "project-a").await.unwrap();
    projects
        .create(
            "flotilla",
            &InputMeta::builder().name("project-a".into()).build(),
            serde_json::from_value::<flotilla_resources::ProjectSpec>(serde_json::json!({"display_name": "A"})).unwrap(),
        )
        .await
        .unwrap();
    assert!(
        crew_may(&daemon, &crew, &project_verbs[1], &Address::project("project-a").unwrap()).await.is_err(),
        "a role supervision no longer reaches loses authority"
    );
    assert!(crew_may(&daemon, &crew, &convoy_verbs[0], &target).await.is_err());
}

// A crew reaches the convoys its seat started, and those started from them to any depth, and
// no other: not a sibling another seat of its convoy started, not the convoy that started its
// own, not its own; and it starts convoys only in its own project (#4967).
#[tokio::test]
async fn a_crew_reaches_what_its_seat_started_to_any_depth() {
    use flotilla_address::Kind;
    use flotilla_verbs::CrewGrant::{Own, Project as InProject, Started};
    let (_tmp, daemon) = empty_daemon().await;
    let host = daemon.local_host_id().expect("local host").to_string();
    // The seat that started a convoy: a session of `role` in convoy `launch`.
    let seat = |launch: &str, role: &str| flotilla_protocol::StartedBy {
        harness: "claude-code".into(),
        thread: format!("thread-{role}"),
        call: None,
        session: Address::root(Kind::Host, &host)
            .and_then(|host| host.child(Kind::Convoy, launch))
            .and_then(|convoy| convoy.child(Kind::Role, role))
            .and_then(|role| role.child(Kind::Session, "s1"))
            .expect("a session address")
            .to_string(),
    };
    let admit = async |name: &str, project: &str, started_by: Option<flotilla_protocol::StartedBy>| {
        let mut spec = ConvoySpec::builder().workflow_ref("single-agent".into()).project_ref(project.into()).build();
        spec.started_by = started_by;
        let convoy = flotilla_engine_convoys_testkit::convoy(name, spec, flotilla_engine_convoys_testkit::single_agent("coder"));
        admit_convoy(&daemon, convoy).await
    };
    let parent = admit("parent", "project-a", None).await;
    let own = admit("own", "project-a", Some(seat(&parent, "coder"))).await;
    let child = admit("child", "project-a", Some(seat(&own, "coder"))).await;
    let grandchild = admit("grandchild", "project-a", Some(seat(&child, "coder"))).await;
    let sibling = admit("sibling", "project-a", Some(seat(&own, "reviewer"))).await;
    let cousin = admit("cousin", "project-a", Some(seat(&parent, "coder"))).await;
    let foreign = admit("foreign", "project-b", Some(seat(&own, "coder"))).await;
    // Started from a convoy this host holds no copy of: who started it is not known here.
    let orphan = admit("orphan", "project-a", Some(seat("convoy-unheld#1", "coder"))).await;
    let crew = flotilla_protocol::CallerCrew {
        namespace: "flotilla".into(),
        convoy: own.clone(),
        vessel: "work".into(),
        role: "coder".into(),
        crew_id: "crew-own".into(),
        terminal_session: None,
        started_by: None,
    };
    let abandon = crew_verb("convoy.abandon", Kind::Convoy, &[Started]);
    for (launch, allowed) in
        [(&child, true), (&grandchild, true), (&foreign, true), (&sibling, false), (&parent, false), (&cousin, false), (&own, false)]
    {
        let refused = crew_may(&daemon, &crew, &abandon, &convoy_subject(launch)).await;
        match allowed {
            true => assert!(refused.is_ok(), "{launch}: {refused:?}"),
            false => assert_eq!(refused.unwrap_err(), "not started by this crew", "{launch}"),
        }
    }
    // One it started, named by its role, is still reached once it has ended and retired (#5152).
    let mut ended = ConvoySpec::builder().workflow_ref("single-agent".into()).project_ref("project-a".into()).role("ended".into()).build();
    ended.started_by = Some(seat(&own, "coder"));
    let ended = flotilla_engine_convoys_testkit::convoy("ended", ended, flotilla_engine_convoys_testkit::single_agent("coder"));
    let ended = admit_convoy(&daemon, ended).await;
    let launch = convoy_reads::held(daemon.lifecycle_reads().as_ref(), &ended).unwrap().launch;
    daemon.convoy_engine_path().delete(&launch, "operator").await.expect("retired");
    assert!(convoy_reads::held(daemon.lifecycle_reads().as_ref(), &ended).unwrap().launch.retired);
    let by_role = Address::project("project-a").and_then(|project| project.child(Kind::Convoy, "ended")).unwrap();
    crew_may(&daemon, &crew, &abandon, &by_role).await.expect("its own, retired");
    let own_seat = crew_verb("convoy.stall", Kind::Convoy, &[Own]);
    assert!(crew_may(&daemon, &crew, &own_seat, &convoy_subject(&own)).await.is_ok());
    assert_eq!(crew_may(&daemon, &crew, &own_seat, &convoy_subject(&child)).await.unwrap_err(), "not this crew's convoy");
    let start = crew_verb("convoy.start", Kind::Project, &[InProject]);
    assert!(crew_may(&daemon, &crew, &start, &Address::project("project-a").unwrap()).await.is_ok());
    assert_eq!(crew_may(&daemon, &crew, &start, &Address::project("project-b").unwrap()).await.unwrap_err(), "not this crew's project");
    assert_eq!(crew_may(&daemon, &crew, &abandon, &convoy_subject("missing")).await.unwrap_err(), "no such convoy held here");
    // Not known yet is not "not started by this crew" (#5113).
    let refused = crew_may(&daemon, &crew, &abandon, &convoy_subject(&orphan)).await.unwrap_err();
    assert_eq!(refused, "a convoy it was started from is not held here");
    // A crew whose own convoy this host holds no copy of is told so, not that the project is
    // another's (#5078).
    let unheld = flotilla_protocol::CallerCrew { convoy: "unheld".into(), ..crew.clone() };
    let refused = crew_may(&daemon, &unheld, &start, &Address::project("project-a").unwrap()).await.unwrap_err();
    assert_eq!(refused, "this crew's convoy is not held here");
}

pub(super) fn caller_mountinfo(environment: &EnvironmentId, bound: bool) -> String {
    // Kernel mount-table boundary: bind roots distinguish the old run directory
    // from the dedicated per-environment socket directory without Docker.
    let source = if bound {
        format!("/daemon/flotilla.env/{}", super::environment_sockets::directory_name(environment))
    } else {
        "/daemon/run".into()
    };
    format!("1 0 0:1 / / rw - overlay overlay rw\n2 1 8:1 {source} /run/flotilla-daemon rw - ext4 /dev/example rw\n")
}

fn placed_caller_claims(daemon: &InProcessDaemon) -> HashMap<String, String> {
    HashMap::from([
        ("FLOTILLA_NAMESPACE".into(), "flotilla".into()),
        ("FLOTILLA_CONVOY".into(), current_launch(daemon, "own")),
        ("FLOTILLA_VESSEL".into(), vessel_of(daemon, "own")),
        ("FLOTILLA_CREW_ROLE".into(), "coder".into()),
        ("FLOTILLA_CREW_ID".into(), launch_of(daemon, "placed-session")),
        ("FLOTILLA_TERMINAL_SESSION".into(), "placed-session".into()),
    ])
}

async fn caller_can_stall_and_promise(daemon: &InProcessDaemon, caller: flotilla_protocol::CommandCaller) {
    let convoys = daemon.lifecycle_reads();
    let own = current_launch(daemon, "own");
    let context = CrewCommandContext { crew_id: caller.crew.as_ref().map(|crew| crew.crew_id.clone()), ..Default::default() };
    for action in [
        CommandAction::CrewStall {
            context: context.clone(),
            reason: flotilla_protocol::StallReason::Other,
            proposed_disposition: None,
            message: "waiting for dependency".into(),
        },
        CommandAction::CrewPromise {
            context,
            operation: flotilla_protocol::commands::CrewPromiseOperation::Promise { id: "follow-up".into(), kind: "pr".into() },
        },
    ] {
        let stalling = matches!(action, CommandAction::CrewStall { .. });
        let completion = daemon.capture_completion();
        let id = daemon.execute_for_caller(Command::builder().action(action).build(), Some(caller.clone())).await.unwrap();
        let event = completion.finished(id).await.expect("the command finishes");
        assert!(matches!(&event, DaemonEvent::CommandFinished { result: CommandValue::Ok, .. }), "{event:?}");
        let status = convoy_reads::held(convoys.as_ref(), &own).unwrap();
        // The crew's stall is the home's stall judgement, made by the coder; the seat reads
        // Stalled once its supervision opens a stall record about it.
        let maker = status.stalled().as_ref().and_then(|stall| stall.maker.clone());
        assert_eq!(maker, Some(flotilla_resources::LeafMaker::Actor { vessel: "work".into(), role: "coder".into() }));
        if !stalling {
            assert!(flotilla_resources::promises::owned(&status.launch.promises, "work", "coder")
                .iter()
                .any(|promise| promise.id == "follow-up"));
        }
    }
}

// Host-direct is out of scope: keep its existing variable-derived crew identity
// and prove both a stall and a promise still persist through the real lifecycle.
#[tokio::test]
async fn host_direct_caller_keeps_crew_stall_and_promise() {
    let (_tmp, daemon) = placed_crew_daemon("host-direct-fixture").await;
    let environments = engine_environments(&daemon);
    let host_direct = serde_json::from_value::<flotilla_resources::EnvironmentSpec>(
        serde_json::json!({"host_direct": {"host_ref": "local", "repo_default_dir": "/workspace"}}),
    )
    .unwrap();
    let evidence = flotilla_protocol::CommandCaller {
        principal_ref: flotilla_protocol::PrincipalRef::implicit_for_namespace("flotilla"),
        process: Some(flotilla_protocol::CallerProcess::builder().pid(42).uid(1000).build()),
        crew: None,
        host: None,
        via: None,
        session: None,
    };
    // A host-direct environment cannot establish container authority, even when realised under
    // the caller's container ID and its dedicated mount name matches.
    environments.put_ready("host-direct-fixture", &host_direct, None, "stale-container", Default::default());
    let mut contained = evidence.clone();
    contained.process.as_mut().unwrap().container = Some("stale-container".into());
    let mounts = caller_mountinfo(&EnvironmentId::new("host-direct-fixture"), true);
    for claims in [Default::default(), placed_caller_claims(&daemon)] {
        assert_eq!(
            super::caller::resolve_main_caller(&daemon, contained.clone(), &claims, Some(mounts.as_str())).await.unwrap_err(),
            "CallerIdentityUnavailable: container has no placed environment"
        );
    }
    let resolution = super::caller::resolve_main_caller(&daemon, evidence, &placed_caller_claims(&daemon), None).await.unwrap();
    assert!(!resolution.transport_bound);
    assert_eq!(resolution.caller.crew.as_ref().unwrap().crew_id, launch_of(&daemon, "placed-session"));
    caller_can_stall_and_promise(&daemon, resolution.caller).await;
}

// A crew command answers with its id once accepted, before it runs, so however long it runs
// (a handoff delivering across many convoys) the client's request does not wait on it. A retry
// that carries the request's key follows the first execution instead of running again: a
// promise, which refuses a second declaration of its label, is declared once and both answer Ok.
#[tokio::test]
async fn crew_commands_answer_on_acceptance_and_keyed_retries_run_once() {
    use futures::FutureExt;
    let (_tmp, daemon) = placed_crew_daemon("placed-environment").await;
    let evidence = flotilla_protocol::CommandCaller {
        principal_ref: flotilla_protocol::PrincipalRef::implicit_for_namespace("flotilla"),
        process: Some(flotilla_protocol::CallerProcess::builder().pid(42).uid(1000).build()),
        crew: None,
        host: None,
        via: None,
        session: None,
    };
    let caller = super::caller::resolve_main_caller(&daemon, evidence, &placed_caller_claims(&daemon), None).await.unwrap().caller;
    let context = CrewCommandContext { crew_id: caller.crew.as_ref().map(|crew| crew.crew_id.clone()), ..Default::default() };
    let promise = || {
        Command::builder()
            .action(CommandAction::CrewPromise {
                context: context.clone(),
                operation: flotilla_protocol::commands::CrewPromiseOperation::Promise { id: "once".into(), kind: "pr".into() },
            })
            .build()
    };
    let keyed =
        |command| daemon.execute_keyed(Some("retry-key"), Some(&caller), daemon.execute_for_caller_typed(command, Some(caller.clone())));
    let completion = daemon.capture_completion();
    let first = keyed(promise()).await.unwrap();
    let mut first_finished = Box::pin(completion.finished(first));
    assert!((&mut first_finished).now_or_never().is_none(), "the answer does not wait for the command to run");
    let completion = daemon.capture_completion();
    let retry = keyed(promise()).await.unwrap();
    assert_ne!(first, retry, "a retry is answered under its own id");
    for finished in [first_finished.await, completion.finished(retry).await] {
        let finished = finished.expect("outcome");
        assert!(matches!(&finished, DaemonEvent::CommandFinished { result: CommandValue::Ok, .. }), "{finished:?}");
    }
    let completion = daemon.capture_completion();
    let late = keyed(promise()).await.unwrap();
    assert!(matches!(completion.finished(late).await, Some(DaemonEvent::CommandFinished { result: CommandValue::Ok, .. })));

    // Unkeyed, the same command runs again, and the promise refuses its second declaration.
    let completion = daemon.capture_completion();
    let again = daemon.execute_for_caller(promise(), Some(caller.clone())).await.unwrap();
    let refused = completion.finished(again).await.expect("outcome");
    assert!(
        matches!(&refused, DaemonEvent::CommandFinished { result: CommandValue::Error { message }, .. } if message.contains("already exists")),
        "{refused:?}"
    );
    let own = current_launch(&daemon, "own");
    let status = convoy_reads::held(daemon.lifecycle_reads().as_ref(), &own).unwrap();
    assert_eq!(
        flotilla_resources::promises::owned(&status.launch.promises, "work", "coder").iter().filter(|promise| promise.id == "once").count(),
        1
    );
}

// A contained caller takes the strict identity path through its environment socket mount; a
// vessel mounting only the main run directory is refused.
#[tokio::test]
async fn contained_caller_needs_its_environment_socket_mount() {
    let (_tmp, daemon) = placed_crew_daemon("placed-environment").await;
    let environments = engine_environments(&daemon);
    environments.request(
        "placed-environment",
        &serde_json::from_value::<flotilla_resources::EnvironmentSpec>(
            serde_json::json!({"docker": {"host_ref": "host", "image": "image"}}),
        )
        .unwrap(),
        None,
    );
    let evidence = flotilla_protocol::CommandCaller {
        principal_ref: flotilla_protocol::PrincipalRef::implicit_for_namespace("flotilla"),
        process: Some(flotilla_protocol::CallerProcess::builder().pid(42).uid(1000).container("kernel-container".into()).build()),
        crew: None,
        host: None,
        via: None,
        session: None,
    };
    let claims = placed_caller_claims(&daemon);
    let environment = EnvironmentId::new("placed-environment");
    let new_mounts = caller_mountinfo(&environment, true);
    // Until the environment is realised under the container's ID, no authority is established.
    assert!(super::caller::resolve_main_caller(&daemon, evidence.clone(), &claims, Some(new_mounts.as_str()))
        .await
        .unwrap_err()
        .starts_with("CallerIdentityUnavailable:"));
    environments.ready("placed-environment", "kernel-container", Default::default());
    let bound = super::caller::resolve_main_caller(&daemon, evidence.clone(), &claims, Some(new_mounts.as_str())).await.unwrap();
    assert!(bound.transport_bound);
    caller_can_stall_and_promise(&daemon, bound.caller).await;
    let mut forged = claims.clone();
    forged.insert("FLOTILLA_CREW_ID".into(), "other".into());
    assert!(super::caller::resolve_main_caller(&daemon, evidence.clone(), &forged, Some(new_mounts.as_str()))
        .await
        .unwrap_err()
        .starts_with("CallerIdentityMismatch:"));
    // A mixed mount table is new-style: a main run directory mounted beside the
    // environment socket never downgrades its authority.
    let mut mixed = caller_mountinfo(&environment, true);
    mixed.push('\n');
    mixed.push_str(&caller_mountinfo(&environment, false));
    assert!(super::caller::resolve_main_caller(&daemon, evidence.clone(), &claims, Some(mixed.as_str())).await.unwrap().transport_bound);
    assert!(super::caller::resolve_main_caller(&daemon, evidence.clone(), &forged, Some(mixed.as_str()))
        .await
        .unwrap_err()
        .starts_with("CallerIdentityMismatch:"));
    // A vessel that mounts the main run directory and no environment socket is refused.
    let unbound = caller_mountinfo(&environment, false);
    assert!(super::caller::resolve_main_caller(&daemon, evidence.clone(), &claims, Some(unbound.as_str()))
        .await
        .unwrap_err()
        .starts_with("CallerIdentityMismatch:"));
    for mounts in [None, Some(""), Some("malformed")] {
        assert!(super::caller::resolve_main_caller(&daemon, evidence.clone(), &claims, mounts)
            .await
            .unwrap_err()
            .starts_with("CallerIdentityUnavailable:"));
    }
}

// A client Hello cannot replace a transport-bound principal. Host-direct and
// transitional legacy callers retain their previous surface declaration path.
#[test]
fn bound_caller_surface_cannot_replace_principal() {
    let caller = flotilla_protocol::CommandCaller {
        principal_ref: flotilla_protocol::PrincipalRef::implicit_for_namespace("flotilla"),
        process: None,
        crew: None,
        host: None,
        via: None,
        session: None,
    };
    for bound in [false, true] {
        let mut surface = flotilla_protocol::SurfaceDeclaration::focal_for_namespace("forged");
        let declared = surface.principal_ref.clone();
        super::bind_surface_principal(&mut surface, &caller, bound);
        assert_eq!(surface.principal_ref, if bound { caller.principal_ref.clone() } else { declared });
    }
}

// #3625 and owner ruling: native hook sequences on both transports expose a
// keyed current observation; repeated Working hooks preserve cause, time and version.
// Exercise both harnesses and both transports.
#[tokio::test]
async fn agent_activity_hooks_record_only_changes_for_each_harness_and_transport() {
    use super::http::{CallerAuth, HttpRouter, ListenerOrigin, LoginStore};
    use axum::{body::Body, Extension};
    use flotilla_state_machines::machines::agent_session::Activity;
    use tower::ServiceExt;
    let (_tmp, daemon) = empty_daemon().await;
    let service = daemon.decided_store();
    let home = daemon.node_id().as_str().to_owned();
    let primitives = daemon.message_primitives();
    primitives.sessions().ensure("other-session", agent_session_request(), flotilla_schema::Timestamp(0)).unwrap();
    let other = primitives.sessions().get("other-session").expect("the log reads").unwrap();
    for harness_name in ["claude-code", "codex"] {
        for http in [false, true] {
            let name = format!("{harness_name}-{http}");
            let terminal = flotilla_protocol::AgentHookTerminalRef { namespace: "flotilla".into(), session_name: name.clone() };
            let spec = TerminalLaunchRequest {
                session: name.to_string(),
                environment: "host-direct".into(),
                vessel: None,
                role: "coder".into(),
                pool: "test".into(),
                cwd: "/repo".into(),
                env: Default::default(),
                source: hooked_agent(),
            };
            let launch = run_session(&daemon, &spec, &Default::default());
            primitives.sessions().ensure(&launch, agent_session_request(), flotilla_schema::Timestamp(0)).unwrap();
            let router = HttpRouter::for_daemon(
                Arc::clone(&daemon),
                Arc::new(LoginStore::new(Arc::new(flotilla_store_testkit::PausedClock::start()))),
                ListenerOrigin::default(),
            )
            .into_router()
            .layer(Extension(CallerAuth::Hook { terminal: terminal.clone(), generation: launch.clone() }));
            let (harness, parser) = flotilla_agent::parser_for_harness(harness_name).unwrap();
            let interrupt =
                if harness_name == "codex" { ("interrupt", "Interrupt") } else { ("post-tool-use-failure", "PostToolUseFailure") };
            let mut previous = None;
            let mut steps =
                vec![("user-prompt-submit", "UserPromptSubmit", Activity::Working), ("pre-tool-use", "PreToolUse", Activity::Working)];
            // Claude Code reports a permission prompt through its Notification hook.
            if harness_name == "claude-code" {
                steps.push(("notification", "Notification", Activity::NeedsInput));
            }
            steps.extend([("stop", "Stop", Activity::Idle), (interrupt.0, interrupt.1, Activity::Interrupted)]);
            for (argument, native, activity) in steps {
                let payload = serde_json::json!({ "session_id":"native-1", "cwd":"/repo", "hook_event_name":native,
                        "notification_type":"permission_prompt",
                        "is_interrupt":true, "stop_hook_active":false, "prompt":"work", "tool_name":"Bash",
                        "tool_input":{"command":"secret-call-detail"}, "tool_use_id":"call-detail" });
                if http {
                    let response = router
                        .clone()
                        .oneshot(
                            axum::http::Request::builder()
                                .method("POST")
                                .uri(format!("/v1/hooks/{harness_name}/{argument}"))
                                .header("content-type", "application/json")
                                .body(Body::from(serde_json::to_vec(&payload).unwrap()))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(response.status(), axum::http::StatusCode::OK);
                } else {
                    let parsed = parser.parse_event(argument, &serde_json::to_vec(&payload).unwrap()).unwrap();
                    let response = dispatch_request_with_state(
                        &daemon,
                        daemon.agent_state_store(),
                        1,
                        Request::AgentHook {
                            event: AgentHookEvent::builder()
                                .attachable_id(AttachableId::new("candidate"))
                                .harness(harness.clone())
                                .event_type(parsed.event_type)
                                .hook_event(native.to_string())
                                .maybe_session_id(parsed.session_id)
                                .native_codex_hook(parsed.native_codex_hook)
                                .terminal(terminal.clone())
                                .build(),
                        },
                    )
                    .await;
                    assert!(matches!(ok_response(response, 1), Response::AgentHook));
                }
                // A single name lookup returns this launch's session, and another session stays unchanged.
                assert_eq!(primitives.sessions().get("other-session").expect("the log reads").unwrap(), other);
                let current = primitives.sessions().get(&launch).expect("the log reads").unwrap();
                let observation = current.state().observation().unwrap();
                assert_eq!(observation.activity, activity);
                if argument == "pre-tool-use" {
                    assert_eq!(Some(current.clone()), previous, "same activity writes nothing, including cause and time");
                    assert_eq!(observation.activity_cause, "UserPromptSubmit");
                } else {
                    assert_eq!(observation.activity_cause, native);
                }
                previous = Some(current);
            }
        }
    }
    // Reopening from the actual store preserves current activity and its cause.
    let reopened = flotilla_engine_messages::MessagePrimitives::open(
        &home,
        service,
        flotilla_engine_messages_testkit::message_kinds(&daemon.resource_reads()),
        Arc::new(flotilla_store_testkit::PausedClock::start()),
    )
    .unwrap();
    for harness in ["claude-code", "codex"] {
        for http in [false, true] {
            let name = format!("{harness}-{http}");
            assert_eq!(reopened.sessions().get(&name).expect("the log reads"), primitives.sessions().get(&name).expect("the log reads"));
        }
    }
    assert!(primitives.sessions().get("missing").expect("the log reads").is_none());
}

/// A daemon whose session `agent` runs, and the launch its AgentSession is named by.
/// An agent's launch source, for hook tests that create its AgentSession themselves.
fn hooked_agent() -> TerminalLaunchSource {
    TerminalLaunchSource::Agent {
        capability: "coding".into(),
        adapter: None,
        model: None,
        brief: TerminalBrief { artifact_digest: None, path: ".flotilla/briefs/coder.md".into(), content: "fix".into(), copies: Vec::new() },
    }
}

async fn activity_failure_test_daemon(
) -> (tempfile::TempDir, Arc<InProcessDaemon>, Arc<flotilla_engine_messages::MessagePrimitives>, String) {
    let (tmp, daemon) = empty_daemon().await;
    let primitives = daemon.message_primitives();
    let spec = TerminalLaunchRequest {
        session: "agent".into(),
        environment: "host-direct".into(),
        vessel: None,
        role: "coder".into(),
        pool: "test".into(),
        cwd: "/repo".into(),
        env: Default::default(),
        source: hooked_agent(),
    };
    let launch = request_session(&daemon, &spec);
    install_engine(&daemon).terminals.ready(&launch, "agent", &Default::default());
    (tmp, daemon, primitives, launch)
}

// Activity-store errors must leave the pre-existing hook attention path working.
// Delete the SQLite row behind the live home to exercise a real failed edge write.
#[tokio::test]
async fn agent_activity_store_failure_preserves_legacy_attention() {
    use flotilla_schema::{Kind, NewChange, Timestamp};
    use flotilla_state_machines::{
        machines::agent_session::{Activity, AgentSession},
        Resource,
    };
    let (_tmp, daemon, primitives, launch) = activity_failure_test_daemon().await;
    primitives.sessions().ensure(&launch, agent_session_request(), Timestamp(0)).unwrap();
    primitives
        .service()
        .with_store(|store| {
            let mut write = store.write()?;
            let id = write.resolve(Resource::<AgentSession>::CODE, &launch, daemon.node_id().as_str())?.unwrap();
            let loaded = write.load::<Resource<AgentSession>>(id)?.unwrap();
            write.delete::<Resource<AgentSession>>(loaded.stamp(), &NewChange::new("test", Timestamp(1)))?;
            write.commit()
        })
        .unwrap();
    assert!(
        primitives.sessions().observe(&launch, Activity::Working, "UserPromptSubmit".into(), Timestamp(2)).is_err(),
        "the store write really fails"
    );
    for harness in [AgentHarness::ClaudeCode, AgentHarness::Codex] {
        let event = AgentHookEvent::builder()
            .attachable_id(AttachableId::new("candidate"))
            .native_codex_hook(harness == AgentHarness::Codex)
            .harness(harness)
            .event_type(AgentEventType::Active)
            .hook_event("UserPromptSubmit".to_string())
            .terminal(flotilla_protocol::AgentHookTerminalRef { namespace: "flotilla".into(), session_name: "agent".into() })
            .build();
        let response = dispatch_request_with_state(&daemon, daemon.agent_state_store(), 1, Request::AgentHook { event }).await;
        assert!(matches!(ok_response(response, 1), Response::AgentHook));
        let terminal = session_read(&daemon, "agent");
        assert_eq!(terminal.terminal().expect("a terminal").observation.attention.as_ref().unwrap().state, TerminalAttentionState::Working);
        assert!(primitives.sessions().get(&launch).expect("the log reads").is_none(), "failed activity writes write nothing");
    }
}

// Duplicate observations never reach the AgentSession writer; a changed one still finds the
// session's launch here, and a session with none records nothing. The launch is read first now:
// the AgentSession is named by it (#3108).
#[tokio::test]
async fn agent_activity_duplicates_skip_the_writer() {
    use flotilla_schema::Timestamp;
    use flotilla_state_machines::machines::agent_session::Activity;
    let (_tmp, daemon, primitives, launch) = activity_failure_test_daemon().await;
    primitives.sessions().ensure(&launch, agent_session_request(), Timestamp(0)).unwrap();
    primitives.sessions().observe(&launch, Activity::Working, "UserPromptSubmit".into(), Timestamp(1)).unwrap();
    let before = primitives.sessions().get(&launch).expect("the log reads").unwrap();
    let mut event = AgentHookEvent::builder()
        .attachable_id(AttachableId::new("candidate"))
        .harness(AgentHarness::ClaudeCode)
        .event_type(AgentEventType::ToolActive)
        .hook_event("PreToolUse".to_string())
        .terminal(flotilla_protocol::AgentHookTerminalRef { namespace: "flotilla".into(), session_name: "agent".into() })
        .build();
    let reads = daemon.lifecycle_reads();
    let running = crate::agent_attention::current_launch(Arc::clone(&reads), "agent").await.expect("read the launch");
    super::request_dispatch::record_hook_observation(Arc::clone(&reads), &primitives, running.as_ref(), &event).await.unwrap();
    assert_eq!(primitives.sessions().get(&launch).expect("the log reads").unwrap(), before);
    event.event_type = AgentEventType::Idle;
    event.terminal = Some(flotilla_protocol::AgentHookTerminalRef { namespace: "flotilla".into(), session_name: "gone".into() });
    let gone = crate::agent_attention::current_launch(Arc::clone(&reads), "gone").await.expect("read the launch");
    assert!(
        super::request_dispatch::record_hook_observation(reads, &primitives, gone.as_ref(), &event).await.is_err(),
        "changed activity still validates the session's launch"
    );
    assert_eq!(primitives.sessions().get(&launch).expect("the log reads").unwrap(), before);
    drop(daemon);
}

// Issue #3570: recent TCP HTTP requests prevent idle exit, including when each
// request closes its connection. Once requests stop, the daemon must idle-exit.
// This transport regression needs real TCP; router scenario tests bypass serving.
#[tokio::test]
#[cfg_attr(feature = "skip-no-sandbox-tests", ignore = "requires socket bind")]
async fn tcp_http_requests_reset_daemon_idle_timeout() {
    let tmp = TestSocketDir::new();
    let config = test_config_store(tmp.path().join("config"));
    let server = DaemonServer::new(vec![], config, fake_discovery(false), tmp.path().join("daemon.sock"), Duration::from_secs(1))
        .await
        .expect("server")
        .with_http_listener(super::HttpListenAddress::resolve("127.0.0.1:0").await.expect("listen address"));
    let token_path = server.state_dir.join("http/token");
    let origin = server.tcp_origin.clone();
    let mut running = tokio::spawn(server.run());
    let address = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(origin) = origin.get() {
                break origin.to_owned();
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("listener starts");
    let token = std::fs::read_to_string(token_path).expect("listener token");
    for _ in 0..6 {
        // Separate authenticated requests exercise recent activity without a persistent connection.
        let host = address.strip_prefix("http://").expect("HTTP origin");
        let mut stream = tokio::net::TcpStream::connect(host).await.expect("daemon remains reachable");
        stream
            .write_all(
                format!("GET /v1/hello HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n", token.trim())
                    .as_bytes(),
            )
            .await
            .expect("request");
        let mut response = String::new();
        stream.read_to_string(&mut response).await.expect("response");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(!running.is_finished(), "recent HTTP traffic must prevent idle exit");
    }
    // A quiet client must not pin the daemon forever through its session or pool.
    tokio::time::timeout(Duration::from_secs(5), &mut running)
        .await
        .expect("idle exit after traffic stops")
        .expect("server task")
        .expect("server shuts down cleanly");
}

#[derive(flotilla_schema::Stored)]
#[store(kind = "DoorStreamSample", code = "rs")]
struct DoorStreamSample {
    value: String,
    #[store(child)]
    tags: Vec<String>,
}

/// Serves `home`'s HTTP front door at `door` on `runtime` to `caller`'s flotillad, as a Tender
/// Binding of it relays each connection, once the socket is bound.
async fn serve_front_door(runtime: &tokio::runtime::Runtime, home: Arc<InProcessDaemon>, door: PathBuf, caller: &str) {
    let caller = flotilla_protocol::CallerHost { name: caller.into(), instance: format!("{caller}-instance") };
    let (bound, ready) = tokio::sync::oneshot::channel();
    runtime.spawn(async move {
        let listener = tokio::net::UnixListener::bind(&door).unwrap();
        bound.send(()).unwrap();
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(super::serve_local_http(stream, Arc::clone(&home), Some(caller.clone())));
        }
    });
    ready.await.unwrap();
}

// A home's daemon restarts behind a door that never changed, as Tender leaves the Binding of one that
// is back before a call finds it gone. What waits on the home is told as each run first answers,
// and by no later round of the same run.
#[tokio::test(start_paused = true)]
async fn a_home_that_restarts_behind_its_door_is_told_of_once_by_each_run() {
    use flotilla_provisioning::engine::controller::{DoorChanges, DoorListener};
    let (_home_dir, home) = empty_daemon_named("home").await;
    let (_local_dir, local) = empty_daemon_named("local").await;
    let sockets = TestSocketDir::new();
    let door = sockets.socket_path("home.sock");
    let caller = flotilla_protocol::CallerHost { name: "local".into(), instance: "local-instance".into() };
    // One run of the home's daemon: dropping it ends its connections, as its process's end does.
    let run = || {
        let _ = std::fs::remove_file(&door);
        let listener = tokio::net::UnixListener::bind(&door).expect("the home's main socket");
        let logins = Arc::new(super::http::LoginStore::new(home.clock_for_scenarios()));
        let router = super::http::HttpRouter::for_daemon(Arc::clone(&home), logins, Default::default()).into_router();
        let caller = caller.clone();
        tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            while let Ok((mut stream, _)) = listener.accept().await {
                let (router, caller) = (router.clone(), caller.clone());
                connections.spawn(async move {
                    let first = super::connection_preface(&mut stream).await.expect("a request");
                    super::http::serve_sniffed(stream, first, router, |_| super::http::CallerAuth::Host(caller), std::future::pending())
                        .await
                });
            }
        }))
    };
    let doors = DoorChanges::default();
    let (tell, mut told) = mpsc::unbounded_channel();
    let listener: Arc<DoorListener> = Arc::new(move |home: &str| tell.send(home.to_owned()).expect("the test listens"));
    doors.listen(Arc::downgrade(&listener));
    let replication = super::change_stream::Replication::new(local, Default::default(), Arc::default());

    let mut serving = run();
    replication.follow("home", door.clone(), &doors).await;
    for _ in 0..2 {
        let next = tokio::time::timeout(Duration::from_secs(60), told.recv()).await;
        assert_eq!(next.expect("the run's first answer is told").as_deref(), Some("home"));
        // Long enough for several quiet rounds.
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(told.try_recv().is_err(), "a later answer of the same run is not told");
        drop(serving);
        serving = run();
    }
}

// A home is followed through its front door: a snapshot, then a tail, each round staged and
// installed whole. A refused or damaged round installs nothing; a point read reaches the home; a
// resource the home cannot serve is the follower's failure and the home's, until it goes.
#[tokio::test]
async fn a_home_is_followed_through_its_front_door() {
    use flotilla_engine_store::stream::Service;
    use flotilla_schema::{Identity, Kind, NewChange, Timestamp};
    let dir = tempfile::tempdir().unwrap();
    let mut kinds = decided_kinds();
    kinds.register::<DoorStreamSample>().unwrap();
    let source = Arc::new(Service::open(&dir.path().join("source.db"), "home", kinds.clone()).unwrap());
    let target = Arc::new(Service::open(&dir.path().join("target.db"), "local", kinds.clone()).unwrap());
    let fresh = Arc::new(Service::open(&dir.path().join("fresh.db"), "local", kinds).unwrap());
    let (_local_dir, local) = daemon_with_decided_store("local", Arc::clone(&fresh)).await;
    // Its fleet list reads the engine's records.
    engine(&local);
    // The home serves on a runtime of its own, as another process would.
    let home_runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (_home_dir, home) = home_runtime.spawn(daemon_with_decided_store("home", Arc::clone(&source))).await.unwrap();
    let seed = |name: &str| {
        source
            .with_store(|store| {
                let mut write = store.write()?;
                write.insert(
                    name,
                    &DoorStreamSample { value: name.into(), tags: vec!["child".into()] },
                    &NewChange::new("writer", Timestamp(1)),
                )?;
                write.commit()
            })
            .unwrap()
    };
    for index in 0..20 {
        seed(&format!("item-{index}"));
    }
    let sockets = TestSocketDir::new();
    let door = sockets.socket_path("home.sock");
    serve_front_door(&home_runtime, Arc::clone(&home), door.clone(), "local").await;
    let holds = super::change_stream::StreamHolds::default();
    super::change_stream::round(Arc::clone(&target), "home", &door, &holds, None).await.unwrap();
    // Twenty writes, each a change and its entry (#4024).
    assert_eq!(target.watermark("home").unwrap().home_seq, 40);

    // A refusal is the door's message; a damaged body is a truncated round.
    let damaged = sockets.socket_path("damaged.sock");
    let listener = tokio::net::UnixListener::bind(&damaged).unwrap();
    let serving = tokio::spawn(async move {
        for response in [
            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"message\":\"no\"}".as_slice(),
            b"HTTP/1.1 503 Service Unavailable\r\nRetry-After: 7\r\nContent-Length: 18\r\nConnection: close\r\n\r\n{\"message\":\"busy\"}"
                .as_slice(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nnot".as_slice(),
        ] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).await.unwrap();
                request.push(byte[0]);
            }
            let request = String::from_utf8(request).unwrap();
            assert_eq!(request.lines().next(), Some("GET /apis/flotilla.work/v1/change-stream?after=40 HTTP/1.1"));
            socket.write_all(response).await.unwrap();
        }
    });
    let refused = super::change_stream::round(Arc::clone(&target), "home", &damaged, &holds, None).await.unwrap_err();
    assert_eq!(refused.message, "its front door answered 403 Forbidden: no");
    assert_eq!(refused.retry_after, None);
    let busy = super::change_stream::round(Arc::clone(&target), "home", &damaged, &holds, None).await.unwrap_err();
    assert_eq!(busy.message, "its front door answered 503 Service Unavailable: busy");
    assert_eq!(busy.retry_after, Some(Duration::from_secs(7)), "the wait the home asked for");
    let truncated = super::change_stream::round(Arc::clone(&target), "home", &damaged, &holds, None).await.unwrap_err();
    assert_eq!(truncated.message, "truncated home stream");
    serving.await.unwrap();
    assert_eq!(target.watermark("home").unwrap().home_seq, 40);

    seed("tail");
    super::change_stream::round(Arc::clone(&target), "home", &door, &holds, None).await.unwrap();
    assert_eq!(target.watermark("home").unwrap().home_seq, 42);
    for index in 0..=20 {
        let name = if index == 20 { "tail".into() } else { format!("item-{index}") };
        let snapshot = |service: &Service| {
            service
                .with_store(|store| {
                    let mut read = store.read()?;
                    let id = read.resolve(DoorStreamSample::CODE, &name, "home")?.unwrap();
                    read.load_snapshot(id)
                })
                .unwrap()
        };
        assert_eq!(snapshot(&source), snapshot(&target));
    }

    // A record missing here is read at its home, and absent there is absent; a door that does not
    // answer proves nothing absent.
    let identity = |name: &str| Identity { kind: DoorStreamSample::CODE, name: name.into(), home: "home".into() };
    let read = super::change_stream::read_record(Arc::clone(&fresh), identity("item-0"), &door, None, || Timestamp(1)).await.unwrap();
    assert!(read.remote && read.value.is_some_and(|value| value.name == "item-0"));
    let absent = super::change_stream::read_record(Arc::clone(&fresh), identity("unseen"), &door, None, || Timestamp(1)).await.unwrap();
    assert!(absent.remote && absent.value.is_none());
    let missing = sockets.socket_path("missing.sock");
    assert!(super::change_stream::read_record(Arc::clone(&fresh), identity("unseen"), &missing, None, || Timestamp(1)).await.is_err());

    // A growing resource can exceed snapshot assembly while each update and tail
    // remains bounded. A fresh follower exposes the identity and committed zero,
    // while the home latches the same failure even after serving a healthy tail.
    let resource = source
        .with_store(|store| {
            let mut write = store.write()?;
            let stamp = write.insert(
                "large",
                &DoorStreamSample { value: "large".into(), tags: Vec::new() },
                &NewChange::new("writer", Timestamp(2)),
            )?;
            write.commit()?;
            Ok(stamp.id)
        })
        .unwrap();
    let mut current = source.with_store(|store| store.read()?.load::<DoorStreamSample>(resource)).unwrap().unwrap();
    for _ in 0..65 {
        let mut next = DoorStreamSample { value: "large".into(), tags: current.value.tags.clone() };
        next.tags.push("x".repeat(1024 * 1024));
        let stamp = source
            .with_store(|store| {
                let mut write = store.write()?;
                let stamp = write.update(&current, &next, &NewChange::new("writer", Timestamp(2)))?;
                write.commit()?;
                Ok(stamp)
            })
            .unwrap();
        current.version = stamp.version;
        current.value = next;
    }
    let metrics = Arc::new(flotilla_store::load_metrics::ReplicationLoadMetrics::default());
    let replication = super::change_stream::Replication::new(Arc::clone(&local), Default::default(), Arc::clone(&metrics));
    replication.follow("home", door.clone(), &Default::default()).await;
    let failure = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(replica) = local
                .fleet_list_internal()
                .await
                .unwrap()
                .replicas
                .into_iter()
                .find(|replica| replica.change_stream.as_ref().is_some_and(|state| state.last_error.is_some()))
            {
                break replica;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(replication);
    let state = failure.change_stream.unwrap();
    assert!(!failure.reachable);
    assert_eq!(state.watermark, 0);
    assert!(state.last_error.unwrap().contains("home/rs/large"));
    assert!(failure.message.unwrap().contains("home/rs/large"));
    assert!(!fresh.has_watermark("home"));
    // The failed round counts into the replication load metrics; it installed nothing.
    assert!(metrics.stream_failures.get() >= 1);
    assert_eq!(metrics.snapshots.get(), 0);

    super::change_stream::round(Arc::clone(&target), "home", &door, &holds, None).await.unwrap();
    assert_eq!(target.watermark("home").unwrap().home_seq, 174);
    let hosts = home.list_hosts_internal().await.unwrap();
    let environment = &hosts.hosts.iter().find(|host| host.is_local).unwrap().environment_id.clone().unwrap();
    let status = home.get_host_status_internal(environment).await.unwrap();
    let state = status.change_stream.unwrap();
    assert_eq!(state.watermark, 174);
    assert!(state.last_error.unwrap().contains("home/rs/large"), "tail success cannot clear a snapshot refusal");

    // Removing the unservable resource allows a full round to commit and clears
    // both source and follower errors rather than leaving a permanent alarm.
    source
        .with_store(|store| {
            let mut write = store.write()?;
            let current = write.load::<DoorStreamSample>(resource)?.unwrap();
            write.delete::<DoorStreamSample>(current.stamp(), &NewChange::new("writer", Timestamp(3)))?;
            write.commit()
        })
        .unwrap();
    let metrics = Arc::new(flotilla_store::load_metrics::ReplicationLoadMetrics::default());
    let replication = super::change_stream::Replication::new(Arc::clone(&local), Default::default(), Arc::clone(&metrics));
    replication.follow("home", door.clone(), &Default::default()).await;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if fresh.has_watermark("home")
                && local
                    .fleet_list_internal()
                    .await
                    .unwrap()
                    .replicas
                    .iter()
                    .all(|replica| replica.change_stream.as_ref().is_none_or(|state| state.last_error.is_none()))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(replication);
    assert_eq!(fresh.watermark("home").unwrap().home_seq, 176);
    // The recovering follower's snapshot counts into the replication load metrics.
    assert!(metrics.snapshots.get() >= 1);
    let state = home.get_host_status_internal(environment).await.unwrap().change_stream.unwrap();
    assert_eq!(state.watermark, 176);
    assert_eq!(state.consecutive_failures, 0);
    assert!(state.last_error.is_none());
    home_runtime.shutdown_background();
}
