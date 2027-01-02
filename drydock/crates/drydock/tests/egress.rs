//! Egress capture through the HTTP API, against the reference module. The
//! vessel is the test host: the stand-in gateway serves a real agent here,
//! whose nft installs nothing, so a vessel's connections reach the agent
//! through its explicit proxy port on 127.0.0.1. Capture binds its ports on
//! this host, so each gateway's agent takes ports that were free here rather
//! than a vessel's fixed ones, and tests capture side by side. The captured
//! path (a redirected connection becoming a CONNECT) is the agent's own test;
//! the kernel's redirect is `tools/test-agent-egress.sh`.
//! Egress capture runs through the SSH stand-in gateway, a TCP-served host and
//! Unix-socket upstreams, which Windows refuses: these tests run on Unix only.
#![cfg(unix)]
use drydock::{
    HostConnection,
    agent::stand_in::Gateway,
    config::Config,
    daemon::{AgentBuilds, Daemon, HostOption, ProviderApi, Seams},
    exposures::{GuestLayout, Timing},
};
use drydock_protocol::*;
use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UnixListener},
};

const BUILD: &[u8] = b"egress test agent";
/// Runs the agent and declares capture.
const PROVIDER: &str = "captures";
/// Runs the agent and does not declare capture.
const PLAIN: &str = "plain";
const CREDENTIAL: &str = "client-id:s3cret";
/// What the upstream must receive for [`CREDENTIAL`].
const AUTHORIZATION: &str = "Proxy-Authorization: Basic Y2xpZW50LWlkOnMzY3JldA==";

struct Digests;
#[async_trait::async_trait]
impl drydock::launch::ImageResolver for Digests {
    async fn resolve(&self, image: &str) -> Result<String, drydock::client::Error> {
        Ok(image.into())
    }
}

struct Harness {
    // Under /tmp, so socket paths stay within SUN_LEN.
    dir: tempfile::TempDir,
    gateway: Arc<Gateway>,
    host: tokio::task::JoinHandle<()>,
    /// Ends the host, its open connections included.
    host_away: Arc<tokio::sync::Notify>,
    api: Arc<Daemon>,
    id: String,
}
impl Drop for Harness {
    fn drop(&mut self) {
        self.host.abort();
        self.gateway.stop();
    }
}
impl Harness {
    async fn start() -> Self {
        Self::start_with(drydock::agent::stand_in::Build::of(BUILD)).await
    }
    async fn start_with(builds: impl AgentBuilds + 'static) -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let vessel = dir.path().join("vessel");
        std::fs::create_dir(&vessel).unwrap();
        let gateway = Gateway::start_as(&vessel, BUILD, Platform::new("linux", "amd64")).unwrap();
        // Bound before drydockd starts, so it is listening when drydockd connects.
        let token = dir.path().join("token");
        let server = rigging_http_serve::TcpServer::bind("127.0.0.1:0".parse().unwrap(), &token).await.unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let host_away = Arc::new(tokio::sync::Notify::new());
        let away = host_away.clone().notified_owned();
        let host = tokio::spawn(async move {
            drydock_host::Host::new(drydock_host::reference::registry()).serve_bound_tcp(server, away).await.unwrap();
        });
        let text = format!(
            "[providers.{PROVIDER}]\nmodule='reference'\ncredential={{env='PATH'}}\nimage='image@sha256:{a}'\n\
             settings={{agent=true, captures=true, poll_interval_ms=10, reach={{kind='ssh', endpoint='gateway.test:22', user='minted', host_key='ssh-ed25519 AAAA'}}}}\n\
             [providers.{PLAIN}]\nmodule='reference'\ncredential={{env='PATH'}}\nimage='image@sha256:{a}'\nsettings={{poll_interval_ms=10}}\n",
            a = "a".repeat(64),
        );
        let run = dir.path().join("run");
        let seams = Seams {
            dialer: gateway.clone(),
            builds: Arc::new(builds),
            guest: GuestLayout {
                hosts: dir.path().join("hosts"),
                sockets: dir.path().join("guest"),
                authorization: vessel.join("proxy-authorization"),
            },
            // No heartbeat within a test: a new agent process is noticed only
            // because its predecessor's connection ended.
            timing: Timing { connect: Duration::from_secs(3), retry: Duration::from_millis(100), heartbeat: Duration::from_secs(3600) },
            ..Seams::new(Arc::new(Digests))
        };
        let option = HostOption { optional: false, name: "rust".into(), connection: HostConnection::External { url, token_file: token } };
        // drydockd's own API, called in process: the routes are thin over it.
        let api = Daemon::start_with_seams(Config::parse(&text).unwrap(), &run, run.join("keys"), vec![option], seams).await.unwrap();
        let id = api.launch(PROVIDER, &Default::default()).await.unwrap().id;
        Self { dir, gateway, host, host_away, api, id }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// An upstream CONNECT proxy on drydock's machine, and capture to it.
    /// A connection of the vessel's own to its agent, beside drydock's.
    async fn vessel_agent(&self) -> drydock_agent::Client {
        let stream = tokio::net::UnixStream::connect(self.path("vessel/agent.sock")).await.unwrap();
        drydock_agent::Client::connect(Box::new(stream), format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(BUILD))).await.unwrap()
    }

    async fn capture(&self) -> (UnixListener, EgressCapture) {
        let upstream = self.path("proxy.sock");
        let listener = UnixListener::bind(&upstream).unwrap();
        let request = EgressCaptureRequest {
            upstream: EgressUpstream::Unix(upstream.to_string_lossy().into_owned()),
            ca_pem: "-----BEGIN CERTIFICATE-----\nproxy\n-----END CERTIFICATE-----\n".into(),
            proxy_authorization: Secret::new(CREDENTIAL),
        };
        (listener, self.api.put_egress(PROVIDER, &self.id, &request).await.unwrap())
    }
}

/// Each time it is asked, the build before this one is gone and this one is in its place.
struct Upgraded(tempfile::TempDir, std::sync::atomic::AtomicUsize);
#[async_trait::async_trait]
impl AgentBuilds for Upgraded {
    async fn build(&self, _: &Platform) -> Result<rigging_pinned_file::PinnedFile, String> {
        let path = self.0.path().join("agent");
        let earlier = self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0;
        std::fs::write(&path, if earlier { b"the earlier build" } else { BUILD }).unwrap();
        Ok(rigging_pinned_file::PinnedFile::new(path))
    }
}
// Making a vessel can take minutes, and drydock can be upgraded in them.
#[tokio::test]
async fn a_launch_takes_the_agent_build_that_is_there_once_the_vessel_is_made() {
    let launch = Harness::start_with(Upgraded(tempfile::tempdir().unwrap(), Default::default()));
    tokio::time::timeout(Duration::from_secs(20), launch).await.expect("launched with the later build");
}

/// A client in the vessel using the agent's explicit proxy, as `HTTPS_PROXY`
/// does, with a credential of its own, reaches `upstream`, which receives the
/// credential drydock was given instead, and then the tunnel's bytes.
async fn proxied_connection_reaches(gateway: &Gateway, upstream: &UnixListener) {
    let mut client = TcpStream::connect(("127.0.0.1", gateway.proxy_port())).await.unwrap();
    client
        .write_all(b"CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\nProxy-Authorization: Basic b3du\r\n\r\n")
        .await
        .unwrap();
    let (mut proxy, _) = tokio::time::timeout(Duration::from_secs(10), upstream.accept()).await.expect("the upstream is reached").unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(proxy.read_u8().await.unwrap());
    }
    assert_eq!(
        String::from_utf8(head).unwrap(),
        format!("CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\n{AUTHORIZATION}\r\n\r\n")
    );
    proxy.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.unwrap();
    let mut reply = [0; 39];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"HTTP/1.1 200 Connection established\r\n\r\n");
    client.write_all(b"ping").await.unwrap();
    let mut ping = [0; 4];
    proxy.read_exact(&mut ping).await.unwrap();
    assert_eq!(&ping, b"ping");
}

// A vessel with capture on reaches the upstream with the credential drydock
// was given, which no reply, read or record of drydock's carries.
#[tokio::test]
async fn a_captured_vessel_reaches_the_upstream_with_the_given_credential() {
    let h = Harness::start().await;
    let (upstream, set) = h.capture().await;
    assert!(set.ready, "{set:?}");
    assert_eq!(h.api.egress(PROVIDER, &h.id).await.unwrap(), set);
    // The proxy's CA, then the vessel's public roots, which it adds to.
    let bundle = std::fs::read_to_string(h.path("vessel/ca.pem")).unwrap();
    assert!(bundle.starts_with("-----BEGIN CERTIFICATE-----\nproxy\n-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\n"), "{bundle}");
    proxied_connection_reaches(&h.gateway, &upstream).await;
    let shown = serde_json::to_string(&set).unwrap();
    assert!(!shown.contains("s3cret"), "{shown}");
    let records: Vec<_> =
        walk(&h.path("run")).into_iter().filter(|file| std::fs::read(file).is_ok_and(|b| contains(&b, b"s3cret"))).collect();
    assert!(records.is_empty(), "drydock stored the credential in {records:?}");

    h.api.remove_egress(PROVIDER, &h.id).await.unwrap();
    assert!(matches!(h.api.egress(PROVIDER, &h.id).await, Err(drydock::client::Error::Protocol(ProtocolError::NotFound { .. }))));
    assert!(!h.path("vessel/proxy-authorization").exists());
}

// The credential's file in the vessel is the agent's user's alone: a crew
// process of another user cannot read it.
#[tokio::test]
async fn a_crew_process_cannot_read_the_credential() {
    let h = Harness::start().await;
    let (_upstream, set) = h.capture().await;
    assert!(set.ready, "{set:?}");
    let file = h.path("vessel/proxy-authorization");
    let metadata = std::fs::metadata(&file).unwrap();
    assert_eq!(metadata.mode() & 0o777, 0o600);
    assert_eq!(metadata.uid(), rustix::process::geteuid().as_raw());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), CREDENTIAL);
    // Only a root agent can start a process as another user.
    if rustix::process::geteuid().is_root() {
        let agent = h.vessel_agent().await;
        let crew = drydock_agent::Exec {
            user: Some(User { uid: 65534, gid: 65534 }),
            ..drydock_agent::Exec::new("cat", vec![file.to_string_lossy().into_owned()])
        };
        let (stdout, _, status) = agent.run(crew, 4096).await.unwrap();
        assert!(!status.success());
        assert!(stdout.is_empty());
    }
}

// After the agent restarts, it has no capture until drydock puts it again,
// which drydock does on learning of the new agent process, unasked.
#[tokio::test]
async fn capture_is_put_again_after_the_agent_restarts() {
    let h = Harness::start().await;
    let (upstream, set) = h.capture().await;
    assert!(set.ready, "{set:?}");
    // The supervisor's first pass is queued on the vessel's state behind
    // the put, so this read waits for it: only the restart can bring the
    // supervisor round again.
    h.api.egress(PROVIDER, &h.id).await.unwrap();
    let mut events = ProviderApi::observe(&*h.api, None).await.unwrap();
    h.gateway.restart().unwrap();
    assert_eq!(next_egress(&mut events).await, (true, None, false), "capture is put again");
    assert!(h.api.egress(PROVIDER, &h.id).await.unwrap().ready);
    proxied_connection_reaches(&h.gateway, &upstream).await;
}

// The vessel's environment has another owner, which writes it through its own
// connection to the agent: that write leaves capture's rules and upstream as
// drydock put them.
#[tokio::test]
async fn an_environment_write_leaves_capture_in_place() {
    let h = Harness::start().await;
    let (upstream, set) = h.capture().await;
    assert!(set.ready, "{set:?}");
    let rules = std::fs::read_to_string(h.path("vessel/nft.rules")).unwrap();
    assert!(rules.contains("redirect"), "{rules}");
    let environment = [("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())].into();
    h.vessel_agent().await.configure_environment(&environment).await.unwrap();
    assert_eq!(std::fs::read_to_string(h.path("vessel/nft.rules")).unwrap(), rules);
    proxied_connection_reaches(&h.gateway, &upstream).await;
}

// Capture put after the environment was written leaves the environment.
#[tokio::test]
async fn an_egress_put_leaves_the_environment_in_place() {
    let h = Harness::start().await;
    let agent = h.vessel_agent().await;
    let environment = [("GIT_TERMINAL_PROMPT".to_owned(), "0".to_owned())].into();
    let tag = agent.configure_environment(&environment).await.unwrap();
    let (_upstream, set) = h.capture().await;
    assert!(set.ready, "{set:?}");
    assert_eq!(agent.environment().await.unwrap(), drydock_agent::Tagged { value: environment, etag: tag });
}

// A provider that does not declare the transparent proxy route cannot capture.
#[tokio::test]
async fn a_provider_that_does_not_declare_capture_is_refused() {
    let h = Harness::start().await;
    let request = EgressCaptureRequest {
        upstream: EgressUpstream::Unix(h.path("proxy.sock").to_string_lossy().into_owned()),
        ca_pem: "-----BEGIN CERTIFICATE-----\nproxy\n-----END CERTIFICATE-----\n".into(),
        proxy_authorization: Secret::new(CREDENTIAL),
    };
    let refused = h.api.put_egress(PLAIN, &h.id, &request).await;
    let Err(drydock::client::Error::Protocol(ProtocolError::Refused { reason })) = refused else { panic!("{refused:?}") };
    assert!(reason.contains("transparent_proxy"), "{reason}");
}

// While the provider's host is away nothing it can do is known, so capture and an exposure are
// answered as not ready, never refused as undeclared.
#[tokio::test]
async fn a_host_that_is_away_is_not_a_provider_that_cannot_capture() {
    let h = Harness::start().await;
    h.host_away.notify_one();
    tokio::time::timeout(Duration::from_secs(20), async {
        while h.api.provider(PROVIDER).await.unwrap().readiness == Readiness::Ready {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the host is seen to be away");
    let upstream = h.path("proxy.sock").to_string_lossy().into_owned();
    let request = EgressCaptureRequest {
        upstream: EgressUpstream::Unix(upstream.clone()),
        ca_pem: "-----BEGIN CERTIFICATE-----\nproxy\n-----END CERTIFICATE-----\n".into(),
        proxy_authorization: Secret::new(CREDENTIAL),
    };
    let captured = h.api.put_egress(PROVIDER, &h.id, &request).await;
    assert!(matches!(captured, Err(drydock::client::Error::NotReady(_))), "{captured:?}");
    let target = InwardRequest { target: InwardTarget::Unix(upstream) };
    let exposed = h.api.put_inward(PROVIDER, &h.id, "crew", &target).await;
    assert!(matches!(exposed, Err(drydock::client::Error::NotReady(_))), "{exposed:?}");
}

// In a vessel with space reserved for the system's writes the credential goes
// there, so capture is set, and set anew, while the vessel's disk is full.
// Turned off, it leaves no credential in either place.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_disk_does_not_keep_the_credential_out() {
    let h = Harness::start().await;
    let (vessel, reserved) = (h.path("vessel"), h.path("vessel/reserved"));
    std::fs::create_dir(&reserved).unwrap();
    let disk = drydock_agent::StandInDisk::new(&vessel, 4 << 20);
    let _space = drydock_agent::StandInDisk::new(&reserved, 1 << 20);
    let (listener, _) = h.capture().await;
    let on_disk = vessel.join("proxy-authorization");
    assert!(on_disk.exists(), "without reserved space it is beside the agent's socket");
    drop(listener);
    std::fs::remove_file(h.path("proxy.sock")).unwrap();

    h.gateway.reserve(&reserved).unwrap();
    disk.fill(disk.free()).unwrap();
    let (_listener, captured) = h.capture().await;
    assert!(captured.ready, "{captured:?}");
    let credential = reserved.join(drydock_agent::RESERVED_AGENT_DIRECTORY).join("proxy-authorization");
    assert!(contains(&std::fs::read(&credential).unwrap(), CREDENTIAL.as_bytes()));
    assert!(!on_disk.exists(), "the earlier one is gone");
    h.api.remove_egress(PROVIDER, &h.id).await.unwrap();
    assert!(!credential.exists());
}

// Reserved space that is full itself takes no credential, so it goes beside the
// agent's socket, and the one before it goes from the reserved space.
#[tokio::test(flavor = "multi_thread")]
async fn a_credential_the_reserved_space_does_not_take_goes_on_the_disk() {
    let h = Harness::start().await;
    let reserved = h.path("vessel/reserved");
    std::fs::create_dir(&reserved).unwrap();
    let space = drydock_agent::StandInDisk::new(&reserved, 1 << 20);
    h.gateway.reserve(&reserved).unwrap();
    let (listener, captured) = h.capture().await;
    assert!(captured.ready, "{captured:?}");
    let credential = reserved.join(drydock_agent::RESERVED_AGENT_DIRECTORY).join("proxy-authorization");
    assert!(credential.exists());
    drop(listener);
    std::fs::remove_file(h.path("proxy.sock")).unwrap();

    space.fill(space.free()).unwrap();
    let (_listener, captured) = h.capture().await;
    assert!(captured.ready, "{captured:?}");
    assert!(contains(&std::fs::read(h.path("vessel/proxy-authorization")).unwrap(), CREDENTIAL.as_bytes()));
    assert!(!credential.exists(), "one place holds it");
}

/// The next egress event on the stream.
async fn next_egress(events: &mut drydock::api::ObservationStream) -> (bool, Option<ExposureError>, bool) {
    use futures::StreamExt;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ObserveRecord::Event { event } = events.next().await.unwrap().unwrap()
                && let EventKind::Egress { ready, error, removed } = event.event
            {
                return (ready, error, removed);
            }
        }
    })
    .await
    .expect("an egress event")
}

fn walk(directory: &std::path::Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() { files.extend(walk(&path)) } else { files.push(path) }
    }
    files
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}
