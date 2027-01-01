use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex as StdMutex,
    },
};

use flotilla_provider_runtime::{CommandOutput, ProcessCommandRunner};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};

use sha2::{Digest, Sha256};

use super::*;
use crate::agent::tests::{SocketAgent, Sshd};
use flotilla_environment::environment::{agent::AgentRunner, VesselAgent, VesselError};

/// A host whose commands run for real in local temporary directories. Its
/// supervisor is the one part played in process: the executable flotilla
/// copies there is a stub that records `--supervise` and its options, and the
/// host then serves the vessel socket with drydock's real Agent, unless one
/// already serves it, as the supervisor's lock would decide. The agent keeps
/// its store where `--store` names, or beside the executable, as drydock
/// does. A `--collect` the stub records runs drydock's real collection once
/// the retirement that asked for it is over.
struct FakeHost {
    local: ProcessCommandRunner,
    agents: StdMutex<BTreeMap<PathBuf, Arc<SocketAgent>>>,
    current: Vec<u8>,
    starts: AtomicUsize,
}

/// The stub copied as the agent executable: it records the request and the
/// environment it was started with, or a collection beside the store it names.
const STUB_AGENT: &[u8] = br#"#!/bin/sh
case "$1" in
--supervise) env > "$(dirname "$0")/started-environment"; printf '%s\n' "$@" > "$(dirname "$0")/supervise-requested" ;;
--collect) [ "$2" = --store ] && shift && printf '%s\n' "$@" >> "$2.collect-requests" ;;
esac
"#;

impl FakeHost {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            local: ProcessCommandRunner,
            agents: StdMutex::default(),
            current: STUB_AGENT.to_vec(),
            starts: AtomicUsize::new(0),
        })
    }

    fn supervise(&self, directory: &Path) {
        let request = directory.join("supervise-requested");
        let Ok(options) = std::fs::read_to_string(&request) else { return };
        std::fs::remove_file(&request).unwrap();
        let options = options.lines().collect::<Vec<_>>();
        let store = match options.iter().position(|option| *option == "--store") {
            Some(at) => PathBuf::from(options[at + 1]),
            None => directory.join(format!("{AGENT_EXECUTABLE}.store")),
        };
        let socket = directory.join(AGENT_SOCKET);
        let mut agents = self.agents.lock().unwrap();
        if agents.contains_key(&socket) {
            return;
        }
        self.starts.fetch_add(1, Ordering::SeqCst);
        agents.insert(socket.clone(), SocketAgent::start_in(socket, &self.current, false, Some(store)));
    }

    /// Run the collections a retirement's stub recorded beside `store`.
    async fn collect(&self, store: &Path) {
        let requests = sidecar(store, "collect-requests");
        let Ok(recorded) = std::fs::read_to_string(&requests) else { return };
        std::fs::remove_file(&requests).unwrap();
        let (mut released, mut idle) = (Vec::new(), Duration::from_secs(600));
        let mut options = recorded.lines();
        while let Some(option) = options.next() {
            match (option, options.next()) {
                ("--store", Some(root)) => assert_eq!(Path::new(root), store),
                ("--release", Some(holder)) => released.push(holder.to_string()),
                ("--idle", Some(seconds)) => idle = Duration::from_secs(seconds.parse().unwrap()),
                other => panic!("unexpected collect option {other:?}"),
            }
        }
        drydock_agent::collect(store.into(), &released, idle).await.unwrap();
    }

    /// The supervisor and its agent die, as on a host reboot.
    fn kill(&self, directory: &Path) {
        if let Some(agent) = self.agents.lock().unwrap().remove(&directory.join(AGENT_SOCKET)) {
            agent.kill();
        }
    }
}

#[async_trait]
impl CommandRunner for FakeHost {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let output = self.local.run(cmd, args, cwd, label).await;
        if let ["-c", script, "flotilla-vessel-agent-retire", _, store, ..] = args {
            if *script == RETIRE && !store.is_empty() {
                self.collect(Path::new(store)).await;
            }
        }
        output
    }
    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        let output = self.local.run_output(cmd, args, cwd, label).await;
        if let ["-c", script, "flotilla-vessel-agent", directory, ..] = args {
            if *script == BOOTSTRAP {
                self.supervise(Path::new(directory));
            }
        }
        output
    }
    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.local.exists(cmd, args).await
    }
    async fn write_file_from(&self, source: &Path, destination: &Path) -> Result<(), String> {
        tokio::fs::copy(source, destination).await.map(|_| ()).map_err(|error| error.to_string())
    }
}

/// `path` with `.suffix` appended to its name.
fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(suffix);
    name.into()
}

/// Dials the agent socket directly: the fake host is this machine.
struct LocalTransport;
#[async_trait]
impl AgentTransport for LocalTransport {
    async fn open(&self, socket: &Path) -> io::Result<ByteStream> {
        Ok(Box::new(UnixStream::connect(socket).await?))
    }
}

struct Fixture {
    host: Arc<FakeHost>,
    directory: PathBuf,
    runner: Arc<AgentRunner>,
    _root: tempfile::TempDir,
}

fn fixture(transport: Arc<dyn AgentTransport>) -> Fixture {
    let root = tempfile::Builder::new().prefix("fva-").tempdir_in("/tmp").unwrap();
    let directory = root.path().join("run/flotilla/v/vessel");
    let executable = PinnedFile::new(root.path().join("drydock-agent-build"));
    std::fs::write(executable.path(), STUB_AGENT).unwrap();
    let host = FakeHost::new();
    let base = BaseLayer::declared(
        [("PATH".to_string(), "/opt/supplied/bin:/usr/bin:/bin".to_string()), ("TOOL_HOME".to_string(), "/opt/supplied".to_string())],
        &Default::default(),
    )
    .unwrap();
    let connector = HostAgentConnector::new(
        host.clone(),
        transport,
        directory.clone(),
        Platform::current(),
        executable,
        Duration::from_secs(10),
        &base,
    );
    let runner = Arc::new(AgentRunner::new(Arc::new(connector), root.path().join("controller")));
    std::fs::create_dir(root.path().join("controller")).unwrap();
    Fixture { host, directory, runner, _root: root }
}

// #3792 contract 2: the first connect copies the agent build into a private
// vessel directory and starts it through the host runner. An agent killed
// between commands is bootstrapped again on the next connect, without a second
// copy, and the vessel's pushed environment is restored with it.
#[tokio::test]
async fn first_connect_installs_and_a_killed_agent_is_bootstrapped_again() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = fixture(Arc::new(LocalTransport));
    let runner = &fixture.runner;
    runner.configure_environment(BTreeMap::from([("VESSEL".into(), "a".into())])).await.unwrap();
    let installed = fixture.directory.join(AGENT_EXECUTABLE);
    assert_eq!(std::fs::read(&installed).unwrap(), STUB_AGENT);
    assert_eq!(std::fs::metadata(&installed).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(&fixture.directory).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(fixture.host.starts.load(Ordering::SeqCst), 1);
    // The agent starts with the prepared base layer and the login identity,
    // nothing of the session that started it.
    let started = std::fs::read_to_string(fixture.directory.join("started-environment")).unwrap();
    let started = started.lines().filter_map(|line| line.split_once('=')).collect::<BTreeMap<_, _>>();
    assert_eq!(started.get("PATH"), Some(&"/opt/supplied/bin:/usr/bin:/bin"), "{started:?}");
    assert_eq!(started.get("TOOL_HOME"), Some(&"/opt/supplied"));
    assert!(!started.contains_key("CARGO_MANIFEST_DIR"), "{started:?}");
    let echo = || runner.run("sh", &["-c", "printf %s \"$VESSEL\""], Path::new("/"), &ChannelLabel::Default);
    assert_eq!(echo().await.unwrap(), "a");

    let copied = std::fs::metadata(&installed).unwrap().modified().unwrap();
    fixture.host.kill(&fixture.directory);
    VesselAgent::ready(runner).await.unwrap();
    assert_eq!(fixture.host.starts.load(Ordering::SeqCst), 2, "the next connect bootstraps a new agent");
    assert_eq!(std::fs::metadata(&installed).unwrap().modified().unwrap(), copied, "the executable is copied once");
    assert_eq!(echo().await.unwrap(), "a", "the vessel's environment is pushed again");

    // A supervised agent that answers is used as it is.
    VesselAgent::ready(runner).await.unwrap();
    assert_eq!(fixture.host.starts.load(Ordering::SeqCst), 2);
}

// After a reboot the runtime directory is gone with its executable: the
// next connect copies the build again.
#[tokio::test]
async fn a_reboot_removes_the_executable_and_the_next_connect_copies_it_again() {
    let fixture = fixture(Arc::new(LocalTransport));
    VesselAgent::ready(&fixture.runner).await.unwrap();
    fixture.host.kill(&fixture.directory);
    std::fs::remove_dir_all(&fixture.directory).unwrap();
    VesselAgent::ready(&fixture.runner).await.unwrap();
    assert_eq!(std::fs::read(fixture.directory.join(AGENT_EXECUTABLE)).unwrap(), STUB_AGENT);
    assert_eq!(fixture.host.starts.load(Ordering::SeqCst), 2);
}

// Teardown stops exactly the processes serving this vessel's socket, the
// supervisor with them, and removes its directories. Another vessel's agent,
// whose socket path only shares a prefix, keeps running.
#[tokio::test]
async fn retire_kills_this_vessels_supervisor_and_agent_and_removes_its_directories() {
    use std::os::unix::process::CommandExt;
    let root = tempfile::Builder::new().prefix("fvr-").tempdir_in("/tmp").unwrap();
    let directory = root.path().join("v/vessel");
    let neighbour = root.path().join("v/vessel-2");
    let state = root.path().join("state/vessel");
    for path in [&directory, &neighbour, &state] {
        std::fs::create_dir_all(path).unwrap();
    }
    // Stand-ins that end their argv as the supervisor and agent do. `; :`
    // keeps the shell from exec-ing `sleep`, which would replace that argv.
    let spawn = |socket: &Path, supervisor: bool| {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "sleep 60; :", "drydock-agent"]);
        if supervisor {
            command.arg("--supervisor");
        }
        command.arg("--socket").arg(socket).process_group(0).spawn().unwrap()
    };
    let mut ours = [spawn(&directory.join(AGENT_SOCKET), true), spawn(&directory.join(AGENT_SOCKET), false)];
    let mut theirs = spawn(&neighbour.join(AGENT_SOCKET), false);
    retire_host_agent(&ProcessCommandRunner, &directory, std::slice::from_ref(&state), None).await.unwrap();
    for child in &mut ours {
        assert!(child.wait().is_ok_and(|status| !status.success()), "killed");
    }
    assert!(theirs.try_wait().unwrap().is_none(), "another vessel's agent keeps running");
    assert!(!directory.exists() && !state.exists());
    assert!(neighbour.exists());
    // Retiring again, with nothing left, succeeds.
    retire_host_agent(&ProcessCommandRunner, &directory, &[state], None).await.unwrap();
    // SAFETY: the stand-in leads its own process group.
    unsafe {
        libc::kill(-(theirs.id() as i32), libc::SIGKILL);
    }
    let _ = theirs.wait();
}

// Drydock stores content-cache entries read-only; retirement still removes them.
#[tokio::test]
async fn retire_removes_read_only_content_cache_entries() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("v/vessel");
    let entry = directory.join("drydock-agent.store/artifacts/abc/testing");
    std::fs::create_dir_all(&entry).unwrap();
    std::fs::write(entry.join("hegel.md"), "skill").unwrap();
    std::fs::set_permissions(entry.join("hegel.md"), std::fs::Permissions::from_mode(0o400)).unwrap();
    for dir in entry.ancestors().take_while(|dir| dir.starts_with(&directory)) {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    }
    retire_host_agent(&ProcessCommandRunner, &directory, &[], None).await.unwrap();
    assert!(!directory.exists());
}

/// Dials the agent socket directly, counting the bytes each vessel sends.
struct CountingTransport(Arc<std::sync::atomic::AtomicU64>);
#[async_trait]
impl AgentTransport for CountingTransport {
    async fn open(&self, socket: &Path) -> io::Result<ByteStream> {
        Ok(Box::new(Counting { inner: UnixStream::connect(socket).await?, sent: self.0.clone() }))
    }
}
struct Counting {
    inner: UnixStream,
    sent: Arc<std::sync::atomic::AtomicU64>,
}
impl tokio::io::AsyncRead for Counting {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(context, buffer)
    }
}
impl tokio::io::AsyncWrite for Counting {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        let written = std::pin::Pin::new(&mut self.inner).poll_write(context, bytes);
        if let std::task::Poll::Ready(Ok(count)) = &written {
            self.sent.fetch_add(*count as u64, Ordering::SeqCst);
        }
        written
    }
    fn poll_flush(mut self: std::pin::Pin<&mut Self>, context: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(context)
    }
    fn poll_shutdown(mut self: std::pin::Pin<&mut Self>, context: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(context)
    }
}

/// Two vessels' agents on one host user's login, each with its own runtime
/// directory and both with the user's one durable store.
struct SharedHost {
    host: Arc<FakeHost>,
    root: tempfile::TempDir,
    store: PathBuf,
    vessels: Vec<(PathBuf, Arc<AgentRunner>, Arc<std::sync::atomic::AtomicU64>)>,
}

fn shared_host() -> SharedHost {
    let root = tempfile::Builder::new().prefix("fvc-").tempdir_in("/tmp").unwrap();
    let store = root.path().join("state/flotilla/content-store");
    let executable = PinnedFile::new(root.path().join("drydock-agent-build"));
    std::fs::write(executable.path(), STUB_AGENT).unwrap();
    let host = FakeHost::new();
    let base = BaseLayer::declared([("PATH".to_string(), "/usr/bin:/bin".to_string())], &Default::default()).unwrap();
    let vessels = ["a", "b"]
        .into_iter()
        .map(|vessel| {
            let directory = root.path().join("run/flotilla/v").join(vessel);
            let sent = Arc::new(std::sync::atomic::AtomicU64::new(0));
            let connector = HostAgentConnector::new(
                host.clone(),
                Arc::new(CountingTransport(sent.clone())),
                directory.clone(),
                Platform::current(),
                executable.clone(),
                Duration::from_secs(10),
                &base,
            )
            .with_store(store.clone());
            let controller = root.path().join("controller").join(vessel);
            std::fs::create_dir_all(&controller).unwrap();
            (directory, Arc::new(AgentRunner::new(Arc::new(connector), controller)), sent)
        })
        .collect();
    SharedHost { host, root, store, vessels }
}

impl SharedHost {
    /// Retire one vessel as the controller does, collecting at once.
    async fn retire(&self, vessel: usize) {
        let directory = &self.vessels[vessel].0;
        self.host.kill(directory);
        let store = SharedStore { root: self.store.clone(), idle: Duration::ZERO };
        retire_host_agent(self.host.as_ref(), directory, &[], Some(&store)).await.unwrap();
        assert!(!directory.exists());
    }
}

/// Every regular file under `root` with exactly `content`.
fn copies(root: &Path, content: &[u8]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).into_iter().flatten().flatten() {
            let metadata = entry.metadata().unwrap();
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() && metadata.len() == content.len() as u64 && std::fs::read(entry.path()).unwrap() == content {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    found
}

// #4087: the vessels of one host user share one durable store. The second
// vessel needing a harness the first stored sends none of its bytes, the
// runtime directory holds no copy, and retiring one vessel keeps what the other
// still links; retiring both lets the collection remove it, read-only as it is.
#[tokio::test]
async fn vessels_of_one_host_share_one_durable_store_and_the_last_retirement_collects_it() {
    let shared = shared_host();
    let harness = (0..1024 * 1024).map(|byte: u32| (byte * 7 % 251) as u8).collect::<Vec<_>>();
    let digest = format!("{:x}", Sha256::digest(&harness));
    let pinned = shared.root.path().join("pinned-harness");
    std::fs::write(&pinned, &harness).unwrap();
    for (index, (_, runner, sent)) in shared.vessels.iter().enumerate() {
        VesselAgent::ready(runner).await.unwrap();
        let before = sent.load(Ordering::SeqCst);
        VesselAgent::push_artifact(runner, &digest, &pinned, flotilla_resources::PinUnpack::File).await.unwrap();
        let home = shared.root.path().join(format!("state/flotilla/agent-homes/{index}/.flotilla/harness/bin/claude"));
        VesselAgent::link_artifact(runner, &home, &digest, Path::new("")).await.unwrap();
        assert_eq!(std::fs::read(&home).unwrap(), harness);
        let pushed = sent.load(Ordering::SeqCst) - before;
        if index == 0 {
            assert!(pushed >= harness.len() as u64, "the first vessel pushes the harness: {pushed} bytes");
        } else {
            assert!(pushed < harness.len() as u64 / 16, "the second vessel finds it stored: {pushed} bytes");
        }
    }
    let mut expected = vec![pinned.clone(), shared.store.join("artifacts").join(&digest)];
    expected.sort();
    assert_eq!(copies(shared.root.path(), &harness), expected, "one copy, in the store");
    assert!(copies(&shared.root.path().join("run"), &harness).is_empty());

    shared.retire(0).await;
    let entry = shared.store.join("artifacts").join(&digest);
    assert!(entry.exists(), "the other vessel still links it");
    shared.retire(1).await;
    assert!(!entry.exists(), "no live vessel links it");
    assert_eq!(copies(shared.root.path(), &harness), [pinned]);
}

// #4087 contract 5: an artifact the store's filesystem cannot hold fails with
// a named reason that gives the store's path and its free bytes.
#[tokio::test]
async fn an_artifact_the_store_cannot_hold_fails_naming_the_store_and_its_free_space() {
    let shared = shared_host();
    let (_, runner, _) = &shared.vessels[0];
    VesselAgent::ready(runner).await.unwrap();
    // A sparse file larger than the filesystem's free space: the agent refuses
    // its declared length before any byte is sent.
    let free = {
        // SAFETY: statvfs fills the struct it is given.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        let path = std::ffi::CString::new(shared.root.path().as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::statvfs(path.as_ptr(), &mut stat) }, 0);
        stat.f_bavail as u64 * stat.f_frsize as u64
    };
    let oversized = shared.root.path().join("oversized");
    std::fs::File::create(&oversized).unwrap().set_len(free + (1 << 30)).unwrap();
    let error = VesselAgent::push_artifact(runner, &"0".repeat(64), &oversized, flotilla_resources::PinUnpack::File).await.unwrap_err();
    assert!(error.to_string().contains(crate::agent::CONTENT_STORE_FULL), "{error}");
    assert!(error.to_string().contains(&shared.store.display().to_string()), "{error}");
    assert!(error.to_string().contains(" free on the filesystem of the store"), "{error}");
}

// #3653 under the agent: once the controller's handle is gone (the daemon
// stopped), nothing it started keeps forwarding. The guest socket reaches no
// daemon endpoint and no SSH client of the handle remains.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_controller_leaves_nothing_forwarding() {
    let Some(sshd) = Sshd::start().await else { return };
    let root = tempfile::Builder::new().prefix("fvs-").tempdir_in("/tmp").unwrap();
    let agent = SocketAgent::start(root.path().join(AGENT_SOCKET), b"current", false);
    let platform = Platform::current();
    let transport = sshd.transport();
    let socket = agent.socket.clone();
    let connector = {
        struct Direct(Arc<dyn AgentTransport>, PathBuf, Platform);
        #[async_trait]
        impl AgentConnector for Direct {
            async fn connect(&self) -> Result<Arc<dyn AgentClient>, VesselError> {
                let connected =
                    connect_current(|| self.0.open(&self.1), &platform_of(&self.2), &b"current"[..], Duration::from_secs(10)).await;
                Ok(connected.map(|client| Arc::new(DrydockClient::new(client)) as Arc<dyn AgentClient>).map_err(|e| e.to_string())?)
            }
        }
        Arc::new(Direct(transport, socket, platform))
    };
    let runner = Arc::new(AgentRunner::new(connector, root.path().into()));
    let daemon = root.path().join("daemon.sock");
    let listener = UnixListener::bind(&daemon).unwrap();
    let guest = root.path().join("flotilla.sock");
    runner.add_outward_forward("flotilla-daemon", &guest, &daemon).await.unwrap();
    let mut crew = UnixStream::connect(&guest).await.unwrap();
    crew.write_all(b"ping").await.unwrap();
    let (mut accepted, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
    let mut ping = [0; 4];
    accepted.read_exact(&mut ping).await.unwrap();
    drop((crew, accepted));

    let port = format!("{}", sshd.reach.port);
    let clients = || {
        let output = std::process::Command::new("ps").args(["-axww", "-o", "command="]).output().unwrap();
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.starts_with("ssh ") && line.contains(&format!(" -p {port} ")))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    assert!(!clients().is_empty(), "the handle owns an SSH client while it runs");
    drop(runner);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !clients().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("no SSH client of the stopped controller remains");
    if let Ok(mut crew) = UnixStream::connect(&guest).await {
        let _ = crew.write_all(b"ping").await;
        let mut buffer = [0; 1];
        let read = tokio::time::timeout(Duration::from_secs(2), crew.read(&mut buffer)).await;
        // The agent outlives the controller and holds the unclaimed connection
        // until its claim deadline, so silence is as good as a close.
        assert!(matches!(read, Ok(Ok(0)) | Ok(Err(_)) | Err(_)), "the guest socket carries nothing: {read:?}");
    }
    assert!(tokio::time::timeout(Duration::from_millis(500), listener.accept()).await.is_err(), "nothing reaches the daemon endpoint");
}

/// Dials the agent socket directly, holding the first connection's bytes
/// once `limit` have passed, as a slow link holds an upgrade's upload.
struct HeldTransport {
    limit: usize,
    held: Arc<tokio::sync::Notify>,
    opened: AtomicUsize,
}
#[async_trait]
impl AgentTransport for HeldTransport {
    async fn open(&self, socket: &Path) -> io::Result<ByteStream> {
        let stream = UnixStream::connect(socket).await?;
        if self.opened.fetch_add(1, Ordering::SeqCst) > 0 {
            return Ok(Box::new(stream));
        }
        let held = Held { stream, room: self.limit, held: Arc::clone(&self.held) };
        Ok(Box::new(held))
    }
}
struct Held {
    stream: UnixStream,
    room: usize,
    held: Arc<tokio::sync::Notify>,
}
impl tokio::io::AsyncRead for Held {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}
impl tokio::io::AsyncWrite for Held {
    fn poll_write(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &[u8]) -> std::task::Poll<io::Result<usize>> {
        if self.room == 0 {
            self.held.notify_one();
            return std::task::Poll::Pending;
        }
        let room = self.room.min(buf.len());
        let written = std::pin::Pin::new(&mut self.stream).poll_write(cx, &buf[..room]);
        if let std::task::Poll::Ready(Ok(written)) = &written {
            self.room -= written;
        }
        written
    }
    fn poll_flush(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

// #4054: a connect dropped partway through its agent upgrade's upload logs
// the abandoned upgrade: the vessel, the build's digest, how many bytes the
// agent holds and why. Mutation check: without the connect's upgrade watch
// the drop leaves no log line and this scenario fails.
#[tokio::test]
async fn a_connect_dropped_partway_through_an_upgrade_logs_it_abandoned() {
    let (logging, logged) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logging = tracing::dispatcher::set_default(&logging);

    let root = tempfile::Builder::new().prefix("fvu-").tempdir_in("/tmp").unwrap();
    let directory = root.path().join("vessel");
    std::fs::create_dir(&directory).unwrap();
    let build = (0..2 * 1024 * 1024).map(|byte: u32| byte as u8).collect::<Vec<_>>();
    let executable = PinnedFile::new(root.path().join("drydock-agent-build"));
    std::fs::write(executable.path(), &build).unwrap();
    let _agent = SocketAgent::start(directory.join(AGENT_SOCKET), &build, true);
    let held = Arc::new(tokio::sync::Notify::new());
    let transport = Arc::new(HeldTransport { limit: 512 * 1024, held: Arc::clone(&held), opened: AtomicUsize::new(0) });
    let connector = Arc::new(
        HostAgentConnector::new(
            FakeHost::new(),
            transport,
            directory.clone(),
            Platform::current(),
            executable,
            Duration::from_secs(30),
            &BaseLayer::default(),
        )
        .with_vessel("host-direct-b1/convoy-1-work"),
    );

    let connecting = tokio::spawn({
        let connector = Arc::clone(&connector);
        async move { connector.connect().await.map(drop) }
    });
    tokio::time::timeout(Duration::from_secs(10), held.notified()).await.expect("the upload reaches the hold");
    connecting.abort();
    assert!(connecting.await.is_err_and(|error| error.is_cancelled()));

    let digest = format!("{:x}", Sha256::digest(&build));
    let line = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(line) = logged.text().lines().find(|line| line.contains("vessel agent upgrade abandoned partway")) {
                return line.to_string();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the abandoned upgrade is logged");
    assert!(line.contains("vessel=host-direct-b1/convoy-1-work"), "{line}");
    assert!(line.contains(&format!("digest={digest}")), "{line}");
    assert!(line.contains(&format!("bytes_total={}", build.len())), "{line}");
    assert!(line.contains("reason=the connect was dropped before it finished"), "{line}");
    let sent = line.split("bytes_sent=").nth(1).and_then(|rest| rest.split_whitespace().next()).and_then(|sent| sent.parse::<usize>().ok());
    assert!(sent.is_some_and(|sent| sent > 0 && sent < build.len()), "{line}");
}

/// A host whose agent link never opens, as when SSH is unreachable.
#[derive(Default)]
struct Unreachable {
    opened: AtomicUsize,
}
#[async_trait]
impl AgentTransport for Unreachable {
    async fn open(&self, _socket: &Path) -> io::Result<ByteStream> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        Err(io::Error::new(io::ErrorKind::ConnectionRefused, "unreachable"))
    }
}

// #4054 review: a connect that never reached the agent uploaded nothing, so
// its failure opens no second link to ask how far an upgrade got.
#[tokio::test]
async fn a_connect_that_never_reached_the_agent_asks_nothing_after_failing() {
    let root = tempfile::Builder::new().prefix("fvn-").tempdir_in("/tmp").unwrap();
    let executable = PinnedFile::new(root.path().join("drydock-agent-build"));
    std::fs::write(executable.path(), STUB_AGENT).unwrap();
    let transport = Arc::new(Unreachable::default());
    let connector = HostAgentConnector::new(
        FakeHost::new(),
        transport.clone(),
        root.path().join("vessel"),
        Platform::current(),
        executable,
        Duration::from_millis(200),
        &BaseLayer::default(),
    );
    connector.connect().await.map(drop).expect_err("the host is unreachable");
    let attempts = transport.opened.load(Ordering::SeqCst);
    // Every task the connect spawned has finished, so a probe it started has
    // already opened its link.
    let runtime = tokio::runtime::Handle::current();
    tokio::time::timeout(Duration::from_secs(10), async {
        while runtime.metrics().num_alive_tasks() > 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the connect's tasks finish");
    assert_eq!(transport.opened.load(Ordering::SeqCst), attempts, "no probe follows a connect that never reached the agent");
}

#[test]
fn uname_names_map_to_drydock_platforms() {
    assert_eq!(platform_from_uname("Linux\n", "x86_64\n"), Platform::new("linux", "amd64"));
    assert_eq!(platform_from_uname("Darwin", "arm64"), Platform::new("darwin", "arm64"));
    assert_eq!(platform_from_uname("Linux", "aarch64"), Platform::new("linux", "arm64"));
}

// #6202: a build whose file was replaced since it was first read fails the connect and says so. The
// agent there keeps running: one started afresh would be sent the same file.
#[tokio::test]
async fn a_replaced_build_fails_the_connect_without_a_bootstrap() {
    let root = tempfile::Builder::new().prefix("fvp-").tempdir_in("/tmp").unwrap();
    let directory = root.path().join("vessel");
    std::fs::create_dir(&directory).unwrap();
    let executable = PinnedFile::new(root.path().join("drydock-agent-build"));
    std::fs::write(executable.path(), STUB_AGENT).unwrap();
    let digest = executable.contents().await.unwrap().sha256().to_owned();
    std::fs::write(executable.path(), b"another build").unwrap();
    let agent = SocketAgent::start(directory.join(AGENT_SOCKET), STUB_AGENT, true);
    while agent.starts() == 0 {
        tokio::task::yield_now().await;
    }
    let host = FakeHost::new();
    let connector = HostAgentConnector::new(
        host.clone(),
        Arc::new(LocalTransport),
        directory.clone(),
        Platform::current(),
        executable.clone(),
        Duration::from_secs(30),
        &BaseLayer::default(),
    );
    let error = connector.connect().await.err().unwrap().to_string();
    assert!(error.contains(&digest) && error.contains(&executable.path().display().to_string()), "{error}");
    assert_eq!(host.starts.load(Ordering::SeqCst), 0);
    assert!(!directory.join(AGENT_EXECUTABLE).exists(), "nothing is installed");
}
