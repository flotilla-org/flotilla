//! The drydockds `daemon.toml` names, which this daemon drives as their client over drydock's API:
//! a real drydockd's instances are this host's providers, and one that does not answer is a fact
//! the host reports.

use std::{
    os::fd::AsRawFd,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
    time::Duration,
};

use drydock_host::module::{self, ByteStream, Credentials, Module, Network, Operations, Provider, ProvisionResult, Provisioned};
use drydock_protocol::{
    Capabilities, Environment, PrepareRequest, Prepared, ProtocolError, ProviderConfiguration, ProvisionRequest, Reach, Readiness,
    VendorState, WayIn,
};
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix},
    DUMMY_CREW_BINARY, DUMMY_FLEET_ENV,
};
use flotilla_protocol::{
    commands::CommandValue,
    provider::{PublicationId, Room, RoomAsk, VesselAsk},
    CommandAction,
};
use flotilla_resources::{
    convoy_reads::ConvoyRead, ConditionValue, FulfilmentKind, FulfilmentRealisation, Host, HostStatus, ResourceObject,
    ENVIRONMENT_PROVIDERS_CAPABILITY,
};
use tokio::sync::Semaphore;

/// drydockd and its Rust host, built from this tree: those Buck built for the test, or under
/// Cargo built once per process.
fn binaries() -> &'static (PathBuf, PathBuf) {
    static BUILT: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    BUILT.get_or_init(|| {
        let given = |variable: &str| {
            std::env::var_os(variable).filter(|value| !value.is_empty()).map(|path| std::path::absolute(path).expect("an absolute path"))
        };
        if let (Some(drydockd), Some(host)) = (given("DRYDOCKD_TEST_BIN"), given("DRYDOCK_TEST_HOST_BIN")) {
            return (drydockd, host);
        }
        let cargo = std::env::var_os("CARGO").expect("Cargo runs the tests that build drydockd");
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Cargo.toml");
        let output = Command::new(cargo)
            .args([
                "build",
                "--locked",
                "--message-format=json",
                "-p",
                "drydock",
                "--bin",
                "drydockd",
                "-p",
                "drydock-host",
                "--bin",
                "drydock-host",
            ])
            .arg("--manifest-path")
            .arg(&manifest)
            .output()
            .expect("cargo runs");
        assert!(output.status.success(), "build drydockd: {}", String::from_utf8_lossy(&output.stderr));
        let built = |name: &str| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .find(|message| message.pointer("/target/name").and_then(|n| n.as_str()) == Some(name))
                .and_then(|message| message.get("executable")?.as_str().map(PathBuf::from))
                .unwrap_or_else(|| panic!("cargo built no {name}"))
        };
        (built("drydockd"), built("drydock-host"))
    })
}

/// The configuration of a drydockd serving one reference instance named `sandbox`.
const SANDBOX: &str = "[providers.sandbox]\nmodule = \"reference\"\ncredential = { env = \"PATH\" }\n";

/// A drydockd started on a socket handed to it, as its socket unit hands it one; it ends with the
/// value.
struct Drydockd {
    dir: tempfile::TempDir,
    process: tokio::process::Child,
}

impl Drydockd {
    async fn start() -> Self {
        Self::serving(SANDBOX).await
    }

    /// One configured by `config`.
    async fn serving(config_text: &str) -> Self {
        let (drydockd, host) = binaries();
        let dir = tempfile::Builder::new().prefix("dd.").tempdir_in("/tmp").expect("drydockd directory");
        let config = dir.path().join("drydock.toml");
        std::fs::write(&config, config_text).expect("drydock.toml");
        let run = dir.path().join("run");
        std::fs::create_dir(&run).expect("run directory");
        std::fs::set_permissions(&run, std::os::unix::fs::PermissionsExt::from_mode(0o700)).expect("private run directory");
        let listener = std::os::unix::net::UnixListener::bind(run.join("drydock.sock")).expect("drydockd's socket");
        let notify = tokio::net::UnixDatagram::bind(dir.path().join("notify")).expect("notify socket");
        let fd = listener.as_raw_fd();
        let mut command = Command::new("sh");
        command
            .args(["-c", "export LISTEN_PID=$$ LISTEN_FDS=1; exec \"$0\" \"$@\""])
            .arg(drydockd)
            .arg("--config")
            .arg(&config)
            .arg("--socket")
            .arg(run.join("drydock.sock"))
            .env("DRYDOCK_HOST_BIN", host)
            .env("NOTIFY_SOCKET", dir.path().join("notify"));
        // SAFETY: dup2 and fcntl are async-signal-safe and touches only the child's descriptor table.
        unsafe {
            command.pre_exec(move || {
                let passed = if fd == 3 { libc::fcntl(3, libc::F_SETFD, 0) } else { libc::dup2(fd, 3) };
                if passed < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let mut process = tokio::process::Command::from(command).kill_on_drop(true).spawn().expect("drydockd starts");
        drop(listener);
        let mut ready = [0; 64];
        let _busy = rigging_process::busy::busy();
        tokio::select! {
            heard = notify.recv(&mut ready) => assert_eq!(&ready[..heard.expect("drydockd's state")], b"READY=1"),
            ended = process.wait() => panic!("drydockd ended before it was ready: {ended:?}"),
        }
        Self { dir, process }
    }

    fn socket(&self) -> PathBuf {
        self.dir.path().join("run").join("drydock.sock")
    }
}

/// `daemon.toml` naming the drydockd at `socket`.
fn naming(socket: &Path) -> String {
    format!("[[drydock.drydockd]]\nsocket = {:?}\n", socket.display().to_string())
}

fn advertised<'a>(host: &'a ResourceObject<Host>, instance: &str) -> Option<&'a serde_json::Value> {
    let providers = host.status.as_ref()?.capabilities.get(ENVIRONMENT_PROVIDERS_CAPABILITY)?.as_array()?;
    providers.iter().find(|provider| provider.get("instance").and_then(|name| name.as_str()) == Some(instance))
}

// The daemon lists the drydockd's instances over its API, and advertises each as this host's.
#[tokio::test(start_paused = true)]
async fn a_running_drydockds_instances_are_this_hosts_providers() {
    let mut drydockd = Drydockd::start().await;
    let daemon = TestDaemon::builder().settings(&naming(&drydockd.socket())).start().await;
    let host = daemon.wait("the drydockd's instance advertised", |host: &ResourceObject<Host>| advertised(host, "sandbox").is_some()).await;
    let sandbox = advertised(&host, "sandbox").expect("advertised");
    assert_eq!(sandbox.pointer("/kind/class").and_then(|class| class.as_str()), Some("cloud_sandbox"), "{sandbox}");
    assert!(host
        .status
        .as_ref()
        .is_some_and(|status| status.conditions.iter().all(|condition| !condition.condition_type.starts_with("Drydockd/"))));
    drop(daemon);
    drydockd.process.kill().await.expect("drydockd ends");
}

// #5445: a publication `daemon.toml` gives no scope is this host's Tender instance's own, which is
// how drydockd publishes it and so how the fleet's drydock kinds name it.
#[tokio::test(start_paused = true)]
async fn a_publication_without_a_scope_is_advertised_under_this_hosts_own() {
    let drydockd = Drydockd::start().await;
    let settings = format!("{}publication = {{ name = \"drydock/api\" }}\n", naming(&drydockd.socket()));
    let daemon = TestDaemon::builder().settings(&settings).tender(true).start().await;
    let own = format!("tender/{}", daemon.account_tender().identity().await.fingerprint.0);
    let named = |host: &ResourceObject<Host>| advertised(host, "sandbox").is_some_and(|sandbox| sandbox.get("drydock").is_some());
    let host = daemon.wait("the drydockd's instance named", named).await;
    assert_eq!(
        advertised(&host, "sandbox").expect("advertised").get("drydock"),
        Some(&serde_json::json!({ "scope": own, "name": "drydock/api" }))
    );
    assert!(host.status.as_ref().is_some_and(|status| status.conditions.iter().all(|c| !c.condition_type.starts_with("Drydockd/"))));
    drop(daemon);

    // Without a Tender nothing knows the scope: the instance is served and the host says what is missing.
    let daemon = TestDaemon::builder().settings(&settings).start().await;
    let missing = |host: &ResourceObject<Host>| {
        let conditions = &host.status.as_ref()?.conditions;
        conditions.iter().find(|c| c.condition_type == "Drydockd/Publication").map(|c| (c.value, c.blocks_readiness))
    };
    let host = daemon.wait("the missing scope", |host: &ResourceObject<Host>| missing(host).is_some()).await;
    assert_eq!(missing(&host), Some((ConditionValue::False, false)));
    assert_eq!(advertised(&host, "sandbox").expect("still served").get("drydock"), None);
}

// Where no drydockd answers at the socket `daemon.toml` names, the host says so, naming the socket,
// and serves none of its instances: nothing stands in for them.
#[tokio::test(start_paused = true)]
async fn an_absent_drydockd_is_a_condition_of_the_host() {
    let dir = tempfile::Builder::new().prefix("dd.").tempdir_in("/tmp").expect("directory");
    let socket = dir.path().join("drydock.sock");
    let daemon = TestDaemon::builder().settings(&naming(&socket)).start().await;
    let host = daemon
        .wait("the absent drydockd's condition", |host: &ResourceObject<Host>| {
            host.status
                .as_ref()
                .is_some_and(|status| status.conditions.iter().any(|condition| condition.condition_type == "Drydockd/Unreachable"))
        })
        .await;
    let status = host.status.as_ref().expect("host status");
    let condition = status.conditions.iter().find(|condition| condition.condition_type == "Drydockd/Unreachable").expect("the condition");
    assert_eq!(condition.value, ConditionValue::False);
    assert_eq!(condition.reason, "DrydockdUnreachable");
    assert!(condition.message.contains(&socket.display().to_string()), "{}", condition.message);
    assert!(!condition.blocks_readiness);
    assert!(advertised(&host, "sandbox").is_none());
}

/// Reference instances, one of each answer drydockd has for a vessel of 1 GiB: `full` for now,
/// `small` for good, `free`, and `silent`, whose vendor states no limit.
fn rooms() -> String {
    let instance = |name: &str, settings: &str| {
        format!("[providers.{name}]\nmodule = \"reference\"\ncredential = {{ env = \"PATH\" }}\nsettings = {{ {settings} }}\n")
    };
    [
        instance("full", "quota = { concurrency_in_use = 20, concurrency_limit = 20 }"),
        instance("small", "machine_memory = { limit_bytes = 536870912 }"),
        instance("free", "machine_memory = { limit_bytes = 8589934592 }"),
        instance("silent", ""),
    ]
    .concat()
}

/// What `home` is told of the room `instance` has for a vessel of 1 GiB, asked of it by `daemon`.
async fn room(daemon: &TestDaemon, home: &str, instance: &str) -> Room {
    let vessel = VesselAsk { cpus: 1, memory_bytes: 1 << 30, disk_bytes: None, devices: vec![] };
    let action = CommandAction::QueryDrydockRoom { provider: instance.into(), ask: RoomAsk { vessel, beside: vec![] } };
    let answer = daemon.execute_at(home, None, action).await;
    let CommandValue::DrydockRoom { room } = answer else { panic!("{instance}'s room: {answer:?}") };
    room
}

// #6076: a host answers, for itself and for the other homes that admit convoys, whether an instance
// of the drydockd it drives has room, in that drydockd's words.
#[tokio::test(start_paused = true)]
async fn a_host_says_what_room_its_drydockd_has() {
    let drydockd = Drydockd::serving(&rooms()).await;
    let here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    let settings = format!("host_name = \"there\"\n{}", naming(&drydockd.socket()));
    let there = TestDaemon::builder().settings(&settings).tender(true).start().await;
    there.wait("the drydockd's instances advertised", |host: &ResourceObject<Host>| advertised(host, "silent").is_some()).await;
    TestDaemon::trust(&here, &there).await;
    for asking in [&there, &here] {
        let asked = async |instance| room(asking, &there.home(), instance).await;
        assert_eq!(asked("free").await, Room::Yes);
        let full = "full reports 20 of its 20 environments in use".to_owned();
        assert_eq!(asked("full").await, Room::No { reason: full, lasting: false });
        let small = asked("small").await;
        let Room::No { reason, lasting: true } = &small else { panic!("never room: {small:?}") };
        assert!(reason.contains("0.50 GiB") && reason.contains("asks for 1 GiB"), "{reason}");
        let silent = asked("silent").await;
        assert!(matches!(&silent, Room::Unknown { reason } if reason.contains("reports no quota")), "{silent:?}");
    }
}

/// The sandbox vendor behind a drydockd of this test's process, whose environments carry the name
/// drydockd marks its own by. It makes the first at once and never says so, as a container engine
/// whose answer comes too late for the caller that died.
#[derive(Clone)]
struct Unanswering {
    /// Has a permit once the first environment is made.
    made: Arc<Semaphore>,
    /// Has a permit for each time a vessel's agent was asked for.
    reached: Arc<Semaphore>,
    provisioned: Arc<std::sync::Mutex<Vec<String>>>,
}

struct UnansweringVendor {
    reference: Arc<dyn Provider>,
    vendor: Unanswering,
}

/// `environment`, tagged as the instance's own.
fn tagged(environment: Environment) -> Environment {
    let tags = [(drydock_protocol::OWNER_TAG.to_owned(), environment.provider.clone())].into();
    Environment {
        vendor: Some(VendorState { state: "running".into(), reason: None, tags: Some(tags) }),
        image_user: Some("1000".into()),
        ..environment
    }
}

#[async_trait::async_trait]
impl Module for Unanswering {
    fn version(&self) -> &str {
        "test"
    }
    async fn configure(
        &self,
        name: &str,
        settings: &ProviderConfiguration,
        network: Arc<dyn Network>,
    ) -> module::Result<Arc<dyn Provider>> {
        let reference = drydock_host::reference::ReferenceModule.configure(name, settings, network).await?;
        Ok(Arc::new(UnansweringVendor { reference, vendor: self.clone() }))
    }
}

#[async_trait::async_trait]
impl Provider for UnansweringVendor {
    fn operations(&self) -> Operations<'_> {
        self.reference.operations()
    }
    fn capabilities(&self) -> Capabilities {
        self.reference.capabilities()
    }
    fn ways_in(&self) -> Vec<WayIn> {
        self.reference.ways_in()
    }
    fn readiness(&self, credentials: &Credentials) -> Readiness {
        self.reference.readiness(credentials)
    }
    async fn prepare(&self, request: PrepareRequest, credentials: &Credentials) -> module::Result<Prepared> {
        self.reference.prepare(request, credentials).await
    }
    async fn provision(&self, request: ProvisionRequest, credentials: &Credentials) -> ProvisionResult {
        match self.reference.provision(request, credentials).await? {
            Provisioned::Created(environment) => {
                self.vendor.provisioned.lock().expect("provisioned").push(environment.id.clone());
                self.vendor.made.add_permits(1);
                std::future::pending().await
            }
            Provisioned::Existing(environment) => Ok(Provisioned::Existing(tagged(environment))),
        }
    }
    async fn list(&self, credentials: &Credentials) -> module::Result<Vec<Environment>> {
        Ok(self.reference.list(credentials).await?.into_iter().map(tagged).collect())
    }
    async fn inspect(&self, id: &str, credentials: &Credentials) -> module::Result<Environment> {
        self.reference.inspect(id, credentials).await.map(tagged)
    }
    async fn destroy(&self, id: &str, credentials: &Credentials) -> module::Result<()> {
        self.reference.destroy(id, credentials).await
    }
    async fn reach(&self, id: &str, credentials: &Credentials) -> module::Result<Reach> {
        self.reference.reach(id, credentials).await
    }
    async fn relay(&self, _: &str, _: &Credentials) -> module::Result<ByteStream> {
        self.vendor.reached.add_permits(1);
        Err(ProtocolError::unavailable("no agent runs in this vendor's vessels", None))
    }
}

struct Digests;
#[async_trait::async_trait]
impl drydock::launch::ImageResolver for Digests {
    async fn resolve(&self, image: &str) -> Result<String, drydock::client::Error> {
        Ok(image.into())
    }
}

/// What a stand-in vessel agent's executable holds.
pub(crate) const AGENT_BUILD: &[u8] = b"a vessel agent";

/// A drydockd in `dir` configured by `config`, over a host of `registry`'s modules.
async fn drydockd_over(dir: &Path, registry: module::Registry, config: &str) -> Arc<drydock::daemon::Daemon> {
    host_over(dir, registry).await;
    drydockd_of(dir, config).await
}

/// The host `dir`'s drydockds run `registry`'s modules in.
pub(crate) async fn host_over(dir: &Path, registry: module::Registry) {
    let host = dir.join("host.sock");
    let at = host.clone();
    tokio::spawn(async move { drydock_host::Host::new(registry).serve_unix(at, std::future::pending()).await.expect("host") });
    let answering = drydock::client::Client::local(&host).expect("client");
    while drydock::api::ProviderApi::hello(&answering).await.is_err() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A drydockd of `dir`'s host, started as `drydockd` starts.
pub(crate) async fn drydockd_of(dir: &Path, config: &str) -> Arc<drydock::daemon::Daemon> {
    let connection = drydock::HostConnection::ExternalUnix { path: dir.join("host.sock") };
    let option = drydock::daemon::HostOption { optional: false, name: "rust".into(), connection };
    let run = dir.join("run");
    let daemon = drydock::daemon::Daemon::start_with_seams(
        drydock::config::Config::parse(config).expect("config"),
        &run,
        run.join("keys"),
        vec![option],
        drydock::daemon::Seams {
            builds: Arc::new(drydock::agent::stand_in::Build::of(AGENT_BUILD)),
            ..drydock::daemon::Seams::new(Arc::new(Digests))
        },
    );
    daemon.await.expect("drydockd")
}

/// A drydockd's API while it is served.
pub(crate) struct Served {
    socket: PathBuf,
    leave: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<()>,
}

impl Served {
    /// `drydockd`'s API, at `socket`.
    pub(crate) fn at(socket: PathBuf, drydockd: Arc<drydock::daemon::Daemon>) -> Self {
        let (leave, left) = tokio::sync::oneshot::channel();
        let at = socket.clone();
        let serving = tokio::spawn(async move {
            let left = async move { left.await.unwrap_or_default() };
            drydockd.serve(&at, left).await.expect("serves");
        });
        Self { socket, leave, serving }
    }

    pub(crate) async fn end(self) {
        self.leave.send(()).expect("it serves");
        self.serving.await.expect("it served");
        let _ = std::fs::remove_file(self.socket);
    }
}

/// An instance over an [`Unanswering`] vendor, whose drydockd lists its environments at its start and
/// then not for an hour.
const UNANSWERING: &str = "[providers.sandbox]\nmodule = \"unanswering\"\ncredential = { env = \"PATH\" }\n\
                           events = { poll_seconds = 3600 }\nsettings = { owned = true, agent = true }\n";

/// Serves, from `dir`, a drydockd of the instance [`UNANSWERING`] over `vendor`.
async fn serving_over(dir: &Path, vendor: &Unanswering) -> Served {
    let registry = [("unanswering".to_owned(), Arc::new(vendor.clone()) as Arc<dyn Module>)].into();
    Served::at(dir.join("drydock.sock"), drydockd_over(dir, registry, UNANSWERING).await)
}

/// `daemon.toml` naming the drydockd at `socket` as the lab's `drydock/api`.
pub(crate) fn publishing(socket: &Path) -> String {
    format!("{}publication = {{ scope = \"drydock:lab\", name = \"drydock/api\" }}\n", naming(socket))
}

// #6145: flotillad killed while its drydockd makes a vessel finds that vessel again as it restarts, though
// drydockd told nobody of it: it goes on with that one, and its convoy does not fail.
#[tokio::test(start_paused = true)]
async fn a_daemon_killed_while_its_drydockd_makes_a_vessel_goes_on_with_it() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new().prefix("dd.").tempdir_in("/tmp").expect("directory");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("a private directory");
    let none = || Arc::new(Semaphore::new(0));
    let vendor = Unanswering { made: none(), reached: none(), provisioned: Arc::default() };
    let served = serving_over(dir.path(), &vendor).await;
    let daemon = TestDaemon::builder().settings(&publishing(&served.socket)).cleat(true).start().await;
    daemon.wait("the drydockd's instance advertised", |host: &ResourceObject<Host>| advertised(host, "sandbox").is_some()).await;
    daemon.apply::<FulfilmentKind>("sandboxes", lab_kind("sandbox")).await;
    let convoy = daemon.dispatch(CrewMix::Coder, "sandboxes").await;
    vendor.made.acquire().await.expect("made").forget();

    let daemon = daemon.crash().await.start().await;
    let refused = |convoy: &ConvoyRead| convoy.phase.is_terminal();
    tokio::select! {
        reached = vendor.reached.acquire() => reached.expect("reached").forget(),
        failed = daemon.wait_convoy_named(&convoy, "failed", refused) => panic!("it gave up {:?}: {:?}", failed.launch.name, daemon.rows("vessel", "").await),
    }
    assert_eq!(vendor.provisioned.lock().expect("provisioned").len(), 1, "one vessel");
}

include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../ci/fleet-candidates/fixtures/guest_tools.rs"));

/// Whether this process runs from an installed release, whose guest tools a drydock's vessel is given.
/// One that does not runs `test` in one that does, and passes as that one passes.
pub(crate) fn in_a_release(test: &str) -> bool {
    let program = std::env::current_exe().expect("the test executable");
    let beside = program.parent().expect("its directory");
    if beside.parent().is_some_and(|release| release.join("share/flotilla/guest-tools").is_dir()) {
        return true;
    }
    // Beside the program, so that the release's is a link to it.
    let release = tempfile::Builder::new().prefix("release.").tempdir_in(beside).expect("a release");
    write_guest_fixture(release.path());
    let bin = release.path().join("bin");
    std::fs::create_dir_all(&bin).expect("the release's programs");
    let installed = bin.join("integration");
    std::fs::hard_link(&program, &installed).expect("the installed program");
    let output = Command::new(installed).args(["--exact", test, "--nocapture"]).output().expect("the test runs in the release");
    let told = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && told.contains("1 passed"), "{told}{}", String::from_utf8_lossy(&output.stderr));
    false
}

/// Longer than a start waits for a drydockd to answer.
const PAST_THE_LIMIT: Duration = Duration::from_secs(75);

/// A directory of this host that vessels standing on it share: the dummy crew's harness, the dummy
/// forge's one repository, a home and a workspace.
pub(crate) struct Ashore(pub(crate) tempfile::TempDir);

impl Ashore {
    pub(crate) fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::Builder::new().prefix("dd.").tempdir_in("/tmp").expect("directory");
        let root = dir.path();
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).expect("a private directory");
        for made in ["bin", "workspace", "home", "forge"] {
            std::fs::create_dir(root.join(made)).expect("directory");
        }
        // A vessel clones the repository from a directory here.
        let script = format!(
            "git init -q --bare -b main fleet && git -C fleet -c user.name=t -c user.email=t@t commit-tree -m first \\
             $(git -C fleet mktree </dev/null) | xargs git -C fleet update-ref refs/heads/main && \\
             git config --file ../home/.gitconfig url.file://$PWD/.insteadOf {}/dummy/",
            flotilla_config::dummy_fleet::DEFAULT_DUMMY_FORGE_SERVICE_URL
        );
        let made = Command::new("sh").args(["-ec", &script]).current_dir(root.join("forge")).output().expect("git runs");
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let crew = root.join("bin").join(DUMMY_CREW_BINARY);
        std::fs::write(&crew, format!("#!/bin/sh\necho '{DUMMY_CREW_BINARY} 1.0.0'\n")).expect("the crew's harness");
        std::fs::set_permissions(&crew, std::fs::Permissions::from_mode(0o755)).expect("harness mode");
        Self(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        self.0.path()
    }

    /// The agent of the vessel named `vessel`, whose socket is `agent.sock` in the directory of that name.
    pub(crate) fn agent(root: &Path, vessel: &str) -> Arc<drydock::agent::stand_in::Gateway> {
        std::fs::create_dir(root.join(vessel)).expect("the vessel's directory");
        let environment = [
            (DUMMY_FLEET_ENV, "1".to_owned()),
            ("FLOTILLA_ENVIRONMENT_ID", "moored".to_owned()),
            ("PATH", format!("{}:/usr/bin:/bin", root.join("bin").display())),
            ("HOME", root.join("home").display().to_string()),
        ];
        drydock::agent::stand_in::Gateway::start_with_environment(
            &root.join(vessel),
            AGENT_BUILD,
            drydock_protocol::Platform::new("linux", "amd64"),
            environment.map(|(name, value)| (name.into(), value.into())),
        )
        .expect("the vessel's agent")
    }

    /// Removes what `daemon` laid at the writable base of its vessels, which here is this host's `/tmp`.
    pub(crate) async fn sweep(daemon: &TestDaemon) {
        use sha2::Digest;
        for row in daemon.rows("environment", "").await {
            let environment = row.get("resource.name").and_then(|name| name.as_str()).expect("a name").to_owned();
            let laid = format!("{:x}", sha2::Sha256::digest(environment.as_bytes()));
            for kept in ["vessel-layers", "crew-sockets"] {
                let _ = std::fs::remove_dir_all(Path::new("/tmp/flotilla-config").join(kept).join(&laid[..16]));
            }
        }
    }
}

/// A drydockd of this test's process that runs dummy crews, whose API can be away: its vessel is this
/// host, reached through a real agent, and goes on while nothing answers at the socket.
struct Moored {
    ground: Ashore,
    config: String,
    _agent: Arc<drydock::agent::stand_in::Gateway>,
    serving: Option<Served>,
}

impl Moored {
    /// One that answers nobody yet.
    async fn away() -> Self {
        let ground = Ashore::new();
        let root = ground.path();
        let agent = Ashore::agent(root, "vessel");
        let settings = format!(
            "owned = true, agent = true, host_filesystem = true, workspace_root = {:?}, relay_socket = {:?}, poll_interval_ms = 3600000",
            root.join("workspace"),
            root.join("vessel/agent.sock")
        );
        let config = format!("[providers.sandbox]\nmodule = \"reference\"\ncredential = {{ env = \"PATH\" }}\nevents = {{ poll_seconds = 3600 }}\nsettings = {{ {settings} }}\n");
        host_over(root, drydock_host::reference::registry()).await;
        Self { ground, config, _agent: agent, serving: None }
    }

    fn socket(&self) -> PathBuf {
        self.ground.path().join("drydock.sock")
    }

    async fn arrive(&mut self) {
        self.serving = Some(Served::at(self.socket(), drydockd_of(self.ground.path(), &self.config).await));
    }

    async fn leave(&mut self) {
        self.serving.take().expect("it answers").end().await;
    }

    /// A daemon that names it, and the kind placed on its instance.
    async fn flotillad(&self) -> TestDaemon {
        let daemon = TestDaemon::builder().settings(&publishing(&self.socket())).agent("stall_rate = 1.0").cleat(true).start().await;
        daemon.apply::<FulfilmentKind>("sandboxes", lab_kind("sandbox")).await;
        daemon
    }
}

/// The kind placed on `instance` of the drydockd published as `drydock/api` in the lab.
pub(crate) fn lab_kind(instance: &str) -> flotilla_resources::FulfilmentKindSpec {
    let mut kind = catalog::cloud_fulfilment_kind();
    if let FulfilmentRealisation::Drydock { drydock, provider, .. } = &mut kind.realisation {
        *drydock = PublicationId { scope: "drydock:lab".into(), name: "drydock/api".into() };
        *provider = instance.into();
    }
    kind
}

// #6195: a drydockd that answers only long after flotillad gave up on it at start is served all the
// same: the crew left running in its vessel gets the message it was sent meanwhile.
#[tokio::test(start_paused = true)]
async fn a_crew_gets_its_messages_once_its_drydockd_answers_late() {
    if !in_a_release("drydockd::a_crew_gets_its_messages_once_its_drydockd_answers_late") {
        return;
    }
    let mut drydockd = Moored::away().await;
    drydockd.arrive().await;
    let daemon = drydockd.flotillad().await;
    let convoy = daemon.dispatch(CrewMix::Coder, "sandboxes").await;
    daemon.wait_convoy_named(&convoy, "a stalled crew", |convoy: &ConvoyRead| convoy.stalled().is_some()).await;

    let stopped = daemon.stop().await;
    drydockd.leave().await;
    let daemon = stopped.start().await;
    let project = flotilla_address::Address::project("fleet").expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, &convoy, "coder").expect("the coder's seat");
    let document = crate::message_delivery::operator_message("a-note", &inbox.to_string());
    let applied = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");
    tokio::time::sleep(PAST_THE_LIMIT).await;
    drydockd.arrive().await;

    let text = |row: &flotilla_protocol::table::Row, field: &str| {
        row.get(field).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned()
    };
    daemon
        .wait_row("the message received by the crew", "message", "", |row| {
            text(row, "resource.name").ends_with("/message:a-note")
                && text(row, "state") == "Settled"
                && !text(row, "receiver_id").is_empty()
        })
        .await;
    Ashore::sweep(&daemon).await;
}

// #6195: a start that needs a drydockd which has not answered waits for it, and runs once it does.
#[tokio::test(start_paused = true)]
async fn a_start_waits_for_its_drydockd_to_answer() {
    if !in_a_release("drydockd::a_start_waits_for_its_drydockd_to_answer") {
        return;
    }
    let mut drydockd = Moored::away().await;
    let daemon = drydockd.flotillad().await;
    let mut asked = std::pin::pin!(daemon.request_convoy(CrewMix::Coder, "sandboxes"));
    assert!(tokio::time::timeout(PAST_THE_LIMIT, &mut asked).await.is_err(), "it waits");

    drydockd.arrive().await;
    let role = asked.await;
    let convoy = daemon.convoy_of(&role).launch.name;
    daemon.wait_convoy_named(&convoy, "its crew at work", |convoy: &ConvoyRead| convoy.stalled().is_some()).await;
    Ashore::sweep(&daemon).await;
}

// #6195: a drydockd absent as flotillad starts, and absent again later, is a condition of the host while
// it is and no longer; one that returns with another instance configured has that one served too.
#[tokio::test(start_paused = true)]
async fn a_drydockd_that_returns_has_what_it_now_lists_served() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new().prefix("dd.").tempdir_in("/tmp").expect("directory");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("a private directory");
    let socket = dir.path().join("drydock.sock");
    let daemon = TestDaemon::builder().settings(&publishing(&socket)).start().await;
    let away = |host: &ResourceObject<Host>| {
        let of = |status: &HostStatus| {
            status.conditions.iter().any(|held| held.condition_type == "Drydockd/Unreachable/drydock:lab:drydock/api")
        };
        host.status.as_ref().is_some_and(of)
    };
    let served = |host: &ResourceObject<Host>, instances: &[&str]| instances.iter().all(|name| advertised(host, name).is_some());
    tokio::time::sleep(PAST_THE_LIMIT).await;
    daemon.wait("the drydockd away at start", away).await;

    for instances in [&["first"][..], &["first", "second"]] {
        let ran = tempfile::tempdir_in(dir.path()).expect("directory");
        std::fs::set_permissions(ran.path(), std::fs::Permissions::from_mode(0o700)).expect("a private directory");
        let instance = |name: &&str| {
            format!("[providers.{name}]\nmodule = \"reference\"\ncredential = {{ env = \"PATH\" }}\nsettings = {{ owned = true, agent = true }}\n")
        };
        let config = instances.iter().map(instance).collect::<String>();
        let drydockd = drydockd_over(ran.path(), drydock_host::reference::registry(), &config).await;
        let serving = Served::at(socket.clone(), drydockd);
        daemon.wait("what it lists served", |host: &ResourceObject<Host>| !away(host) && served(host, instances)).await;

        serving.end().await;
        daemon.wait("the drydockd away again", |host: &ResourceObject<Host>| away(host) && served(host, instances)).await;
    }
}

// #6195: a start admitted before its drydockd went away waits for it too, and its vessel is asked for again
// once that answers.
#[tokio::test(start_paused = true)]
async fn a_start_under_way_waits_for_its_drydockd_to_return() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new().prefix("dd.").tempdir_in("/tmp").expect("directory");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("a private directory");
    let none = || Arc::new(Semaphore::new(0));
    let vendor = Unanswering { made: none(), reached: none(), provisioned: Arc::default() };
    let served = serving_over(dir.path(), &vendor).await;
    let socket = served.socket.clone();
    let daemon = TestDaemon::builder().settings(&publishing(&socket)).cleat(true).start().await;
    daemon.wait("the drydockd's instance advertised", |host: &ResourceObject<Host>| advertised(host, "sandbox").is_some()).await;
    daemon.apply::<FulfilmentKind>("sandboxes", lab_kind("sandbox")).await;
    let convoy = daemon.dispatch(CrewMix::Coder, "sandboxes").await;
    vendor.made.acquire().await.expect("made").forget();

    let daemon = daemon.crash().await;
    served.end().await;
    let daemon = daemon.start().await;
    tokio::time::sleep(PAST_THE_LIMIT).await;
    let waiting = daemon.convoy(&convoy).expect("the convoy");
    assert!(!waiting.phase.is_terminal(), "it waits: {:?}", daemon.rows("environment", "").await);

    let _served = Served::at(socket, drydockd_of(dir.path(), UNANSWERING).await);
    vendor.reached.acquire().await.expect("reached").forget();
}
