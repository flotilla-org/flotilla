//! Flotilla's vessel handle over drydock's real agent and client.
//!
//! Tests that cross real unix sockets, TCP or sshd run in real time, so their `timeout` bounds are
//! real: paused time would fire them while bytes are still in a socket.
use super::*;
use drydock_agent::{Agent, Client};
use drydock_protocol::Platform;
use drydock_transport::{ByteStream, MemoryDialer};
use flotilla_environment::environment::{
    agent::{
        client::{AgentClient, Configuration, Endpoint, FileOptions, OutwardForward},
        AgentConnector, AgentRunner, UnixAgentConnector,
    },
    runner::CONTAINED_WRITABLE_CONFIG_BASE,
    EnvironmentTool, VesselAgent, VesselError,
};
use flotilla_provider_runtime::{ChannelLabel, CommandRunner};
use flotilla_resources::PinUnpack;
use rigging_pinned_file::PinnedFile;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{mpsc, Mutex},
};

/// A connected client, as flotilla's handle holds one.
fn client(connected: io::Result<Client>) -> Result<Arc<dyn AgentClient>, VesselError> {
    Ok(Arc::new(DrydockClient::new(connected?)))
}

/// Real drydock agent and client, with only their byte transport in memory.
/// The composition-root fake reloads Agent after run returns an upgrade path;
/// drydock's actual files/upgrade/hello handlers decide that path and its bytes.
pub(crate) struct MemoryAgent {
    dialer: Arc<std::sync::Mutex<MemoryDialer>>,
    current: Vec<u8>,
    pub(crate) starts: Arc<AtomicUsize>,
    pub(crate) upgrades: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
    _directory: tempfile::TempDir,
}
impl MemoryAgent {
    pub(crate) fn new(mismatched: bool) -> Arc<Self> {
        Self::with_capture(mismatched, None)
    }
    /// An agent whose egress capture runs `nft` and writes its CA to `ca`, both stand-ins. Without
    /// them it names an `nft` that does not exist, so it never runs the host's own.
    pub(crate) fn with_capture(mismatched: bool, capture: Option<(PathBuf, PathBuf)>) -> Arc<Self> {
        let directory = tempfile::tempdir().unwrap();
        let (nft, ca) = capture.unwrap_or_else(|| (directory.path().join("no-nft"), directory.path().join("ca.pem")));
        let installed = directory.path().join("agent");
        let current = b"current drydock executable".to_vec();
        std::fs::write(&installed, b"previous drydock executable").unwrap();
        let (first, mut listener) = drydock_transport::memory();
        let dialer = Arc::new(std::sync::Mutex::new(first));
        let starts = Arc::new(AtomicUsize::new(0));
        let upgrades = Arc::new(AtomicUsize::new(0));
        let (started, upgraded) = (starts.clone(), upgrades.clone());
        let published = dialer.clone();
        let mut fingerprint = if mismatched { "previous-build".to_string() } else { format!("{:x}", Sha256::digest(&current)) };
        let task = tokio::spawn(async move {
            loop {
                started.fetch_add(1, Ordering::SeqCst);
                let agent = Agent::new(listener, fingerprint.clone(), installed.clone()).with_capture_system(nft.clone(), ca.clone());
                if let Ok(path) = agent.run().await {
                    let bytes = tokio::fs::read(&path).await.unwrap();
                    fingerprint = format!("{:x}", Sha256::digest(&bytes));
                    upgraded.fetch_add(1, Ordering::SeqCst);
                    tokio::fs::rename(path, &installed).await.unwrap();
                }
                // Each incarnation listens on its own memory socket; a dial
                // before the swap finds the old one closed and is retried.
                let (dialer, next) = drydock_transport::memory();
                *published.lock().unwrap() = dialer;
                listener = next;
            }
        });
        Arc::new(Self { dialer, current, starts, upgrades, task, _directory: directory })
    }
    pub(crate) fn stop(&self) {
        self.task.abort();
    }
    async fn open(&self) -> io::Result<ByteStream> {
        let dialer = self.dialer.lock().unwrap().clone();
        dialer.connect().await
    }
}
impl Drop for MemoryAgent {
    fn drop(&mut self) {
        self.task.abort();
    }
}
#[async_trait]
impl AgentConnector for MemoryAgent {
    async fn connect(&self) -> Result<Arc<dyn AgentClient>, VesselError> {
        client(self.drydock().await)
    }
}
#[async_trait]
impl TestAgent for MemoryAgent {
    async fn drydock(&self) -> io::Result<Client> {
        connect_current(|| self.open(), &Platform::current(), &self.current[..], Duration::from_secs(5)).await
    }
    fn starts(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }
    fn upgrades(&self) -> usize {
        self.upgrades.load(Ordering::SeqCst)
    }
}

/// A vessel agent the runner scenarios drive, whatever carries its streams.
#[async_trait]
pub(crate) trait TestAgent: AgentConnector {
    /// A client of the agent itself, beside the runner's.
    async fn drydock(&self) -> io::Result<Client>;
    /// Agent incarnations so far: an upgrade re-execs into a new one.
    fn starts(&self) -> usize;
    fn upgrades(&self) -> usize;
}

/// Drydock's real Agent serving a real Unix socket, as the agent binary does,
/// in this process. An upgrade re-binds the socket under the new fingerprint.
pub(crate) struct SocketAgent {
    pub(crate) socket: PathBuf,
    starts: Arc<AtomicUsize>,
    upgrades: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
    _directory: tempfile::TempDir,
}
impl SocketAgent {
    /// Serve `socket`, reporting the digest of `current` unless `mismatched`.
    pub(crate) fn start(socket: PathBuf, current: &[u8], mismatched: bool) -> Arc<Self> {
        Self::start_in(socket, current, mismatched, None)
    }
    /// As [`SocketAgent::start`], keeping its content store in `store` and
    /// naming itself by its socket, as `drydock-agent --store` does.
    pub(crate) fn start_in(socket: PathBuf, current: &[u8], mismatched: bool, store: Option<PathBuf>) -> Arc<Self> {
        let directory = tempfile::Builder::new().prefix("fa-").tempdir_in("/tmp").unwrap();
        let installed = directory.path().join("agent");
        std::fs::write(&installed, b"previous drydock executable").unwrap();
        let starts = Arc::new(AtomicUsize::new(0));
        let upgrades = Arc::new(AtomicUsize::new(0));
        let (started, upgraded, path) = (starts.clone(), upgrades.clone(), socket.clone());
        let directory_path = directory.path().to_owned();
        let mut fingerprint = if mismatched { "previous-build".to_string() } else { format!("{:x}", Sha256::digest(current)) };
        let task = tokio::spawn(async move {
            loop {
                let _ = std::fs::remove_file(&path);
                let listener = UnixListener::bind(&path).unwrap();
                started.fetch_add(1, Ordering::SeqCst);
                // An `nft` that does not exist, so the agent never runs the host's own.
                let nft = directory_path.join("no-nft");
                let mut agent =
                    Agent::new(listener, fingerprint.clone(), installed.clone()).with_capture_system(nft, directory_path.join("ca.pem"));
                if let Some(store) = &store {
                    agent = agent.with_store(store.clone()).with_holder(path.to_string_lossy().into_owned());
                }
                match agent.run().await {
                    Ok(upgrade) => {
                        let bytes = tokio::fs::read(&upgrade).await.unwrap();
                        fingerprint = format!("{:x}", Sha256::digest(&bytes));
                        upgraded.fetch_add(1, Ordering::SeqCst);
                        tokio::fs::rename(upgrade, &installed).await.unwrap();
                    }
                    Err(_) => return,
                }
            }
        });
        Arc::new(Self { socket, starts, upgrades, task, _directory: directory })
    }
    /// The agent dies: its socket stays behind, refusing connections.
    pub(crate) fn kill(&self) {
        self.task.abort();
    }
    pub(crate) fn starts(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }
}
impl Drop for SocketAgent {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A real OpenSSH server on loopback with disposable keys, running as the
/// current user and reading no ambient configuration. `FLOTILLA_TEST_SSHD`
/// names the binary when it is not `/usr/sbin/sshd`. Without one the SSH
/// variants skip, unless `FLOTILLA_TEST_SSHD_REQUIRED` is set, as CI's test
/// job sets it.
pub(crate) struct Sshd {
    pub(crate) reach: crate::host::SshAgentReach,
    child: tokio::process::Child,
    pub(crate) directory: tempfile::TempDir,
}
impl Sshd {
    pub(crate) async fn start() -> Option<Self> {
        let binary = std::env::var_os("FLOTILLA_TEST_SSHD").map(PathBuf::from).unwrap_or_else(|| "/usr/sbin/sshd".into());
        if !binary.exists() {
            assert!(
                std::env::var_os("FLOTILLA_TEST_SSHD_REQUIRED").is_none(),
                "SSH contract tests require sshd at {} (or set FLOTILLA_TEST_SSHD)",
                binary.display()
            );
            eprintln!("skipping SSH variant: no sshd at {} (set FLOTILLA_TEST_SSHD)", binary.display());
            return None;
        }
        use std::os::unix::fs::PermissionsExt;
        let directory =
            tempfile::Builder::new().prefix("fssh-").permissions(std::fs::Permissions::from_mode(0o700)).tempdir_in("/tmp").unwrap();
        let root = directory.path();
        for key in ["host_key", "user_key"] {
            let status = tokio::process::Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(root.join(key))
                .status()
                .await
                .expect("ssh-keygen");
            assert!(status.success());
        }
        let user = String::from_utf8(std::process::Command::new("id").arg("-un").output().unwrap().stdout).unwrap().trim().to_string();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let config = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {root}/host_key\nAuthorizedKeysFile {root}/user_key.pub\nPidFile {root}/sshd.pid\n\
             StrictModes no\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nAllowUsers {user}\n\
             AllowStreamLocalForwarding local\nStreamLocalBindUnlink yes\n",
            root = root.display()
        );
        std::fs::write(root.join("sshd_config"), config).unwrap();
        let log = std::fs::File::create(root.join("sshd.log")).unwrap();
        let mut child = tokio::process::Command::new(binary)
            .args(["-D", "-e", "-f"])
            .arg(root.join("sshd_config"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .expect("start sshd");
        for _ in 0..250 {
            assert!(child.try_wait().unwrap().is_none(), "sshd exited: {}", std::fs::read_to_string(root.join("sshd.log")).unwrap());
            if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                let reach = crate::host::SshAgentReach {
                    address: "127.0.0.1".into(),
                    port,
                    user,
                    host_key: std::fs::read_to_string(root.join("host_key.pub")).unwrap().trim().into(),
                    identity_file: root.join("user_key"),
                };
                return Some(Self { reach, child, directory });
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("sshd did not listen: {}", std::fs::read_to_string(root.join("sshd.log")).unwrap())
    }
    pub(crate) fn transport(&self) -> Arc<dyn crate::host::AgentTransport> {
        Arc::new(crate::host::SshAgentTransport::new(self.reach.clone(), Duration::from_secs(10)))
    }
}
impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

/// The socket agent reached through drydock's SSH transport and the loopback
/// sshd, as an SSH host's vessel agent is.
pub(crate) struct SshAgent {
    agent: Arc<SocketAgent>,
    transport: Arc<dyn crate::host::AgentTransport>,
    current: Vec<u8>,
    _sshd: Sshd,
}
impl SshAgent {
    pub(crate) async fn new(mismatched: bool) -> Option<Arc<Self>> {
        let sshd = Sshd::start().await?;
        let current = b"current drydock executable".to_vec();
        let agent = SocketAgent::start(sshd.directory.path().join("agent.sock"), &current, mismatched);
        Some(Arc::new(Self { transport: sshd.transport(), agent, current, _sshd: sshd }))
    }
}
#[async_trait]
impl AgentConnector for SshAgent {
    async fn connect(&self) -> Result<Arc<dyn AgentClient>, VesselError> {
        client(self.drydock().await)
    }
}
#[async_trait]
impl TestAgent for SshAgent {
    async fn drydock(&self) -> io::Result<Client> {
        let socket = self.agent.socket.clone();
        connect_current(|| self.transport.open(&socket), &Platform::current(), &self.current[..], Duration::from_secs(10)).await
    }
    fn starts(&self) -> usize {
        self.agent.starts()
    }
    fn upgrades(&self) -> usize {
        self.agent.upgrades.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Copy)]
enum Over {
    Memory,
    Ssh,
}
async fn agent_over(over: Over, mismatched: bool) -> Option<Arc<dyn TestAgent>> {
    match over {
        Over::Memory => Some(MemoryAgent::new(mismatched)),
        Over::Ssh => SshAgent::new(mismatched).await.map(|agent| agent as Arc<dyn TestAgent>),
    }
}

/// Run one runner scenario against each agent transport: in memory, and over
/// SSH to an agent on a real socket (#3792). `mismatched` starts the agent
/// from an older build.
macro_rules! over_each_transport {
    ($scenario:ident) => {
        over_each_transport!($scenario, false);
    };
    ($scenario:ident, $mismatched:expr) => {
        mod $scenario {
            #[tokio::test]
            async fn memory() {
                super::$scenario(super::agent_over(super::Over::Memory, $mismatched).await.unwrap()).await;
            }
            #[tokio::test(flavor = "multi_thread")]
            async fn ssh() {
                if let Some(agent) = super::agent_over(super::Over::Ssh, $mismatched).await {
                    super::$scenario(agent).await;
                }
            }
        }
    };
}

fn runner(agent: &Arc<MemoryAgent>, host: &Path) -> Arc<AgentRunner> {
    Arc::new(AgentRunner::new(agent.clone(), host.into()))
}
fn runner_for(agent: &Arc<dyn TestAgent>, host: &Path) -> Arc<AgentRunner> {
    Arc::new(AgentRunner::new(agent.clone(), host.into()))
}

// Issue 3486: readiness requires the compatible hello, and a mismatched tools
// image upgrades by push/re-exec before any command uses the agent's API.
over_each_transport!(hello_upgrades_mismatched_agent_before_exec, true);
async fn hello_upgrades_mismatched_agent_before_exec(agent: Arc<dyn TestAgent>) {
    let directory = tempfile::tempdir().unwrap();
    let runner = runner_for(&agent, directory.path());
    VesselAgent::ready(&runner).await.unwrap();
    assert_eq!(agent.upgrades(), 1);
    assert_eq!(agent.starts(), 2);
    let result =
        runner.run_output("sh", &["-c", "printf hello; printf problem >&2; exit 7"], Path::new("/"), &ChannelLabel::Default).await.unwrap();
    assert_eq!((result.stdout.as_str(), result.stderr.as_str(), result.exit_code), ("hello", "problem", Some(7)));
}

// Runner contract: arguments and working directories retain their values;
// stdout, stderr, nonzero exits, private writes, empty files, binary transfer,
// stdin and ensure-if-absent all cross the real agent rather than docker exec.
over_each_transport!(runner_and_material_contract);
async fn runner_and_material_contract(agent: Arc<dyn TestAgent>) {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let runner = runner_for(&agent, directory.path());
    runner.configure_environment(BTreeMap::from([("FLOTILLA_AGENT_TEST".into(), "pushed environment".into())])).await.unwrap();
    let cwd = directory.path().join("work with spaces");
    std::fs::create_dir(&cwd).unwrap();
    let output = runner
        .run("sh", &["-c", "printf '%s|%s|%s' \"$PWD\" \"$1\" \"$FLOTILLA_AGENT_TEST\"", "test", "a' b\nc"], &cwd, &ChannelLabel::Default)
        .await
        .unwrap();
    // The shell's `$PWD` is the resolved directory (`/private/var` on macOS).
    assert_eq!(output, format!("{}|a' b\nc|pushed environment", std::fs::canonicalize(&cwd).unwrap().display()));
    let path = cwd.join("credentials").join("auth.json");
    runner.write_file_with_mode(&path, "secret", 0o400).await.unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o400);
    assert_eq!(std::fs::read(&path).unwrap(), b"secret");
    runner.write_file_with_mode(&path, "rotated", 0o400).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"rotated");
    let ensure = cwd.join("first");
    assert_eq!(runner.ensure_file(&ensure, "original").await.unwrap(), "original");
    assert_eq!(runner.ensure_file(&ensure, "replacement").await.unwrap(), "original");
    let source = cwd.join("source");
    let destination = cwd.join("destination");
    let copied = cwd.join("copied");
    let bytes: Vec<u8> = (0..=255).collect();
    std::fs::write(&source, &bytes).unwrap();
    runner.write_file_from(&source, &destination).await.unwrap();
    runner.read_file_to(&destination, &copied).await.unwrap();
    assert_eq!(std::fs::read(copied).unwrap(), bytes);
    assert_eq!(
        runner.run_with_input("cat", &[], &cwd, &ChannelLabel::Default, Cow::Borrowed(b"stdin secret")).await.unwrap(),
        "stdin secret"
    );
    // Input and output larger than any pipe buffer stream concurrently, and a
    // program that never reads its input still succeeds, as with a redirect.
    let large = "0123456789abcdef".repeat(256 * 1024);
    assert_eq!(runner.run_with_input("cat", &[], &cwd, &ChannelLabel::Default, Cow::Borrowed(large.as_bytes())).await.unwrap(), large);
    assert_eq!(runner.run_with_input("true", &[], &cwd, &ChannelLabel::Default, Cow::Borrowed(large.as_bytes())).await.unwrap(), "");
    assert!(runner.run_with_input("false", &[], &cwd, &ChannelLabel::Default, Cow::Borrowed(b"")).await.is_err());
    runner.write_file(&destination, "").await.unwrap();
    assert!(std::fs::read(&destination).unwrap().is_empty());
    assert!(runner.write_file_with_mode(&destination, "bad", 0o1000).await.is_err());
    assert!(runner.run("sh", &[], &cwd.join("missing"), &ChannelLabel::Default).await.is_err());
    assert!(runner.same_filesystem(&source, &destination).await.is_err());
    // A program the guest lacks is an answer about the guest, as a shell gives it.
    let missing = runner.run_output("flotilla-no-such-program", &[], &cwd, &ChannelLabel::Default).await.expect("an answer");
    assert_eq!(missing.exit_code, Some(127));
}

// Vessel delivery (#3964 contract 3) runs every step through the agent's own file
// facilities. The real agent creates a home with exactly its mode, keeping what is
// already there, and refuses a symbolic link in its place. It reads a missing
// record as absent and a written one back within its limit, stats without
// following links, replaces a link in place, and resolves the contained base.
over_each_transport!(delivery_operations_cross_the_agent);
async fn delivery_operations_cross_the_agent(agent: Arc<dyn TestAgent>) {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let vessel: Arc<dyn VesselAgent> = Arc::new(runner_for(&agent, directory.path()));
    let home = directory.path().join("agent-homes/requesters/convoy/coder/claude");
    vessel.create_dir(&home, 0o700).await.unwrap();
    assert_eq!(std::fs::metadata(&home).unwrap().permissions().mode() & 0o777, 0o700);
    let record = home.join(".record");
    assert_eq!(vessel.read(&record, 1024).await.unwrap(), None);
    vessel.write(&record, b"skills\tdigest\tagent-push\n".to_vec(), 0o600).await.unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
    vessel.create_dir(&home, 0o700).await.unwrap();
    assert_eq!(std::fs::metadata(&home).unwrap().permissions().mode() & 0o777, 0o700, "an existing home is narrowed again");
    assert_eq!(
        vessel.read(&record, 1024).await.unwrap().as_deref(),
        Some(b"skills\tdigest\tagent-push\n".as_slice()),
        "its contents are kept"
    );
    assert!(vessel.read(&record, 4).await.is_err(), "a read beyond its limit is refused");
    assert_eq!(vessel.stat(&record).await.unwrap(), Some(EntryKind::File));
    assert_eq!(vessel.stat(&home.join("absent")).await.unwrap(), None);
    let login = home.join("auth.json");
    vessel.symlink(&login, &record).await.unwrap();
    vessel.symlink(&login, &home.join("rotated")).await.unwrap();
    assert_eq!(std::fs::read_link(&login).unwrap(), home.join("rotated"), "a link is replaced in place");
    assert_eq!(vessel.stat(&login).await.unwrap(), Some(EntryKind::Symlink), "stat never follows a link");
    assert_eq!(std::fs::metadata(&record).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(vessel.create_dir(Path::new("relative"), 0o700).await.is_err());
    let link = directory.path().join("linked-home");
    std::os::unix::fs::symlink(&home, &link).unwrap();
    assert!(vessel.create_dir(&link, 0o755).await.is_err(), "a linked home is refused, never followed");
    assert_eq!(std::fs::metadata(&home).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(vessel.writable_base().await.unwrap(), Path::new(CONTAINED_WRITABLE_CONFIG_BASE));
}

// #3909: a pushed artifact becomes a verified store entry, and a link into it reads as
// the pushed bytes; bytes that do not hash to the digest, or a kind the store cannot
// unpack, leave nothing behind.
over_each_transport!(artifacts_cross_the_agent_by_digest);
async fn artifacts_cross_the_agent_by_digest(agent: Arc<dyn TestAgent>) {
    let directory = tempfile::tempdir().unwrap();
    let vessel: Arc<dyn VesselAgent> = Arc::new(runner_for(&agent, directory.path()));
    let local = directory.path().join("harness");
    std::fs::write(&local, b"pinned harness").unwrap();
    let sha256 = format!("{:x}", Sha256::digest(b"pinned harness"));
    let link = directory.path().join("home/.flotilla/harness/bin/claude");
    let other = format!("{:x}", Sha256::digest(b"other bytes"));
    let refused = vessel.push_artifact(&other, &local, PinUnpack::File).await.expect_err("a mismatched digest");
    assert!(vessel.link_artifact(&link, &other, Path::new("")).await.is_err(), "nothing was stored: {refused}");
    vessel.push_artifact(&sha256, &local, PinUnpack::File).await.unwrap();
    vessel.link_artifact(&link, &sha256, Path::new("")).await.unwrap();
    assert_eq!(std::fs::read(&link).unwrap(), b"pinned harness");
    assert!(vessel.push_artifact(&sha256, &local, PinUnpack::TarXz).await.unwrap_err().to_string().contains("tar.xz"));
}

// #4088: the store answers for one entry by its exact digest: held once stored, and a
// digest never stored is not. A store cleared since, as collection or a hand clears
// it, holds nothing, and the link placed into it dangles.
over_each_transport!(the_store_answers_for_one_entry_by_digest);
async fn the_store_answers_for_one_entry_by_digest(agent: Arc<dyn TestAgent>) {
    let directory = tempfile::tempdir().unwrap();
    let vessel: Arc<dyn VesselAgent> = Arc::new(runner_for(&agent, directory.path()));
    let local = directory.path().join("harness");
    std::fs::write(&local, b"pinned harness").unwrap();
    let sha256 = format!("{:x}", Sha256::digest(b"pinned harness"));
    let link = directory.path().join("home/.flotilla/harness/bin/claude");
    assert!(!vessel.has_artifact(&sha256).await.unwrap(), "nothing is stored yet");
    vessel.push_artifact(&sha256, &local, PinUnpack::File).await.unwrap();
    vessel.link_artifact(&link, &sha256, Path::new("")).await.unwrap();

    assert!(vessel.has_artifact(&sha256).await.unwrap());
    assert!(!vessel.has_artifact(&format!("{:x}", Sha256::digest(b"other bytes"))).await.unwrap());

    let entry = std::fs::read_link(&link).unwrap();
    let store = entry.ancestors().find(|path| path.extension().is_some_and(|extension| extension == "store")).expect("the store");
    clear(store);
    assert!(std::fs::metadata(&link).is_err(), "the link dangles");
    assert!(!vessel.has_artifact(&sha256).await.unwrap());
}

/// Remove `root` and everything in it, write-protected as a store's entries are.
fn clear(root: &Path) {
    fn open_up(directory: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        for child in std::fs::read_dir(directory).unwrap() {
            let child = child.unwrap().path();
            if std::fs::symlink_metadata(&child).unwrap().is_dir() {
                open_up(&child);
            }
        }
    }
    open_up(root);
    std::fs::remove_dir_all(root).unwrap();
}

// Issue 3486: flotilla's CLI cycle is separate from drydock's. Updating files
// changes what exec sees while the same agent incarnation continues running.
over_each_transport!(pushing_new_cli_layer_does_not_reexec_agent);
async fn pushing_new_cli_layer_does_not_reexec_agent(agent: Arc<dyn TestAgent>) {
    use flotilla_environment::environment::{EnvironmentToolAsset, EnvironmentToolAssetAccess, EnvironmentToolAssetKind};
    let host = tempfile::tempdir().unwrap();
    let guest = tempfile::tempdir().unwrap();
    let runner = runner_for(&agent, host.path());
    let source = host.path().join("flotilla-vessel");
    let target = guest.path().join("bin/flotilla");
    let layer = vec![EnvironmentTool::new("flotilla", &target).with_asset(EnvironmentToolAsset::new(
        &source,
        &target,
        EnvironmentToolAssetKind::File,
        EnvironmentToolAssetAccess::ReadOnly,
        "vessel CLI",
    ))];
    for contents in [b"first CLI".as_slice(), b"new CLI", b"new CLI"] {
        std::fs::write(&source, contents).unwrap();
        runner.push_tools(&layer).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), contents);
        assert_eq!(agent.starts(), 1);
        assert_eq!(agent.upgrades(), 0);
    }
}

// One host endpoint cannot be registered by two vessel clients, including
// through a symlink alias.
#[tokio::test]
async fn one_host_endpoint_cannot_be_claimed_by_two_vessels() {
    let a = MemoryAgent::new(false);
    let b = MemoryAgent::new(false);
    let dir = tempfile::tempdir().unwrap();
    let endpoint = dir.path().join("host-endpoint");
    let _listener = UnixListener::bind(&endpoint).unwrap();
    let ca = connect_current(|| a.open(), &Platform::current(), &a.current[..], Duration::from_secs(5)).await.unwrap();
    let cb = connect_current(|| b.open(), &Platform::current(), &b.current[..], Duration::from_secs(5)).await.unwrap();
    use drydock_agent::Endpoint;
    ca.register_host_endpoint("vessel-a".into(), Endpoint::Unix(endpoint.clone())).unwrap();
    assert!(cb.register_host_endpoint("vessel-b".into(), Endpoint::Unix(endpoint.clone())).is_err());
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&endpoint, &alias).unwrap();
    assert!(cb.register_host_endpoint("alias".into(), Endpoint::Unix(alias)).is_err());
}

// Attach is an opaque host-to-guest forward. The service fake stands in for
// cleat's seat socket: EOF must arrive when a viewer disconnects, so the seat
// can be acquired by the next viewer without killing the session/server.
over_each_transport!(attach_viewer_disconnect_releases_guest_seat);
async fn attach_viewer_disconnect_releases_guest_seat(agent: Arc<dyn TestAgent>) {
    let directory = tempfile::Builder::new().prefix("fat-").tempdir_in("/tmp").unwrap();
    let runner = runner_for(&agent, directory.path());
    let guest = directory.path().join("cleat.sock");
    let listener = UnixListener::bind(&guest).unwrap();
    let (released, mut releases) = mpsc::channel(2);
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut seat, _) = listener.accept().await.unwrap();
            seat.write_all(b"seat granted").await.unwrap();
            let mut contents = Vec::new();
            seat.read_to_end(&mut contents).await.unwrap();
            released.send(contents).await.unwrap();
        }
    });
    let socket = VesselAgent::forward_socket(&runner, &guest).await.unwrap();
    assert_eq!(socket, VesselAgent::forward_socket(&runner, &guest).await.unwrap());
    for contents in [b"viewer one".as_slice(), b"viewer two"] {
        let mut viewer = UnixStream::connect(&socket).await.unwrap();
        let mut response = [0; 12];
        viewer.read_exact(&mut response).await.unwrap();
        assert_eq!(&response, b"seat granted");
        viewer.write_all(contents).await.unwrap();
        drop(viewer);
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), releases.recv()).await.unwrap().unwrap(), contents);
    }
    server.await.unwrap();
    assert_eq!(agent.starts(), 1);
}

// Empty/invalid current images and an unreachable initial transport must fail
// readiness, rather than reporting a container provisioned on Docker run alone.
#[tokio::test(start_paused = true)]
async fn missing_hello_is_bounded() {
    let error = connect_current(
        || async { Err(io::Error::new(io::ErrorKind::ConnectionRefused, "not started")) },
        &Platform::current(),
        &b"current"[..],
        Duration::from_millis(20),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

// An upgrade upload an earlier attempt left partial is resumed (drydock#124),
// not refused: the next connect completes the upgrade promptly.
#[tokio::test(start_paused = true)]
async fn a_partial_upgrade_upload_is_resumed() {
    let agent = MemoryAgent::new(true);
    let executable = agent.current.clone();
    let digest = format!("{:x}", Sha256::digest(&executable));
    let first = Client::connect(agent.open().await.unwrap(), String::new()).await.unwrap();
    first.create_upload(&digest, Some(executable.len() as u64), tokio::io::empty(), false).await.unwrap();
    drop(first);

    let started = tokio::time::Instant::now();
    let client = connect_current(|| agent.open(), &Platform::current(), &executable[..], Duration::from_secs(30)).await.expect("resumed");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert!(!client.hello().boot_id.is_empty());
}

// Transient failures are retried with growing pauses, and the deadline reports
// the last real failure rather than the timeout that cut the last attempt.
#[tokio::test(start_paused = true)]
async fn transient_failures_back_off_and_report_the_last_error() {
    let times = Mutex::new(Vec::new());
    let started = tokio::time::Instant::now();
    let error = connect_current(
        || {
            let mut times = times.try_lock().unwrap();
            times.push(started.elapsed());
            async { Err(io::Error::new(io::ErrorKind::ConnectionRefused, "not listening")) }
        },
        &Platform::current(),
        &b"current"[..],
        Duration::from_millis(700),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(error.to_string().contains("not listening"), "{error}");
    let times = times.into_inner();
    let ms = |n| Duration::from_millis(n);
    assert_eq!(times, [ms(0), ms(50), ms(150), ms(350)]);
}

// Generated lifecycle sequences interleave empty/binary material writes, reads,
// duplicate CLI pushes and invalid modes. After every operation, visible files
// match the model and the compatible agent remains the same incarnation.
#[hegel::test]
fn generated_material_and_layer_cycles_keep_agent_alive(tc: hegel::TestCase) {
    use flotilla_environment::environment::{EnvironmentToolAsset, EnvironmentToolAssetAccess, EnvironmentToolAssetKind};
    use hegel::generators as gs;
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
    let operations: Vec<_> = (0..count)
        .map(|_| {
            let op = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
            let length = tc.draw(gs::integers::<usize>().min_value(0).max_value(32));
            let byte = tc.draw(gs::integers::<u8>().min_value(0).max_value(255));
            (op, vec![byte; length])
        })
        .collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let memory = MemoryAgent::new(false);
        let directory = tempfile::tempdir().unwrap();
        let runner = runner(&memory, directory.path());
        VesselAgent::ready(&runner).await.unwrap();
        let source = directory.path().join("source");
        let target = directory.path().join("guest/cli");
        let output = directory.path().join("readback");
        let tools = vec![EnvironmentTool::new("cli", &target).with_asset(EnvironmentToolAsset::new(
            &source,
            &target,
            EnvironmentToolAssetKind::File,
            EnvironmentToolAssetAccess::ReadOnly,
            "test layer",
        ))];
        let mut model: Option<Vec<u8>> = None;
        let material = directory.path().join("guest/material");
        let mut material_model: Option<Vec<u8>> = None;
        for (operation, bytes) in operations {
            match operation {
                0 => {
                    std::fs::write(&source, &bytes).unwrap();
                    runner.write_file_from(&source, &material).await.unwrap();
                    material_model = Some(bytes);
                }
                1 => {
                    std::fs::write(&source, &bytes).unwrap();
                    runner.push_tools(&tools).await.unwrap();
                    model = Some(bytes);
                }
                2 => {
                    assert!(runner.write_file_with_mode(&target, "invalid", 0o1000).await.is_err());
                }
                _ => {
                    assert_eq!(
                        runner.run("printf", &["still alive"], Path::new("/"), &ChannelLabel::Default).await.unwrap(),
                        "still alive"
                    );
                }
            }
            if let Some(model) = &model {
                runner.read_file_to(&target, &output).await.unwrap();
                assert_eq!(&std::fs::read(&output).unwrap(), model);
            }
            if let Some(expected) = &material_model {
                runner.read_file_to(&material, &output).await.unwrap();
                assert_eq!(&std::fs::read(&output).unwrap(), expected);
            }
            assert_eq!(memory.starts.load(Ordering::SeqCst), 1);
            assert_eq!(memory.upgrades.load(Ordering::SeqCst), 0);
        }
    });
}

// A running generation stays usable after current moves: files are installed
// under their content identity before the one published link changes. Only the
// selected source generation is needed; old guest generations remain intact.
over_each_transport!(pushes_complete_generations_and_retains_old_cleat_files);
async fn pushes_complete_generations_and_retains_old_cleat_files(memory: Arc<dyn TestAgent>) {
    use flotilla_environment::environment::{EnvironmentToolAsset, EnvironmentToolAssetAccess, EnvironmentToolAssetKind};
    let host = tempfile::tempdir().unwrap();
    let guest = tempfile::tempdir().unwrap();
    let runner = runner_for(&memory, guest.path());
    let sources = host.path().join("source");
    let composition = flotilla_environment::composition::flotilla_tools();
    let fleet = host.path().join("fleet");
    let destination = guest.path().join("fleet");
    let mut tool = EnvironmentTool::new("fleet", destination.join("bin/flotilla"));
    for name in std::iter::once(PathBuf::from("tools")).chain(composition.exposed_directories()) {
        tool = tool.with_asset(EnvironmentToolAsset::new(
            fleet.join(&name),
            destination.join(&name),
            EnvironmentToolAssetKind::Directory,
            EnvironmentToolAssetAccess::ReadOnly,
            "generation tools",
        ));
    }
    let mut previous = None;
    let installed =
        ["bin/flotilla", "bin/flotilla-table", "bin/flotilla-mcp", "bin/cleat", "lib/libghostty-vt.so.0", "share/terminfo/x/xterm-ghostty"];
    for bytes in ["generation one", "generation two"] {
        let files = installed.map(|path| {
            let source = sources.join(path);
            std::fs::create_dir_all(source.parent().unwrap()).unwrap();
            std::fs::write(&source, bytes).unwrap();
            (path.into(), source, bytes.to_owned())
        });
        let version = flotilla_environment::tools::Version::new(composition, files);
        let generation = flotilla_environment::tools::publish(&fleet, &version).unwrap();
        let bytes = bytes.as_bytes();
        runner.push_tools(std::slice::from_ref(&tool)).await.unwrap();
        assert_eq!(std::fs::read(destination.join("bin/flotilla")).unwrap(), bytes);
        // The vessel's `flotilla` finds its siblings beside it, through the same `tools/current`.
        for sibling in ["bin/flotilla-table", "bin/flotilla-mcp"] {
            assert_eq!(std::fs::read(destination.join(sibling)).unwrap(), bytes);
            assert_eq!(
                std::fs::canonicalize(destination.join(sibling)).unwrap().parent(),
                std::fs::canonicalize(destination.join("bin/flotilla")).unwrap().parent()
            );
        }
        assert!(!destination.join("bin/flotilla-tui").exists(), "no TUI in vessels");
        assert_eq!(std::fs::read(destination.join("bin/cleat")).unwrap(), bytes);
        assert_eq!(std::fs::read_link(destination.join("tools/current")).unwrap(), Path::new(generation.file_name().unwrap()));
        if let Some((old, bytes)) = previous {
            assert_eq!(std::fs::read(destination.join("tools").join(old).join("lib/libghostty-vt.so.0")).unwrap(), bytes);
        }
        previous = Some((generation.file_name().unwrap().to_os_string(), bytes.to_vec()));
    }
    assert_eq!(memory.starts(), 1);
    assert_eq!(memory.upgrades(), 0);
}

// Relative cwd never silently selects the agent's default directory, including
// the file-stream route. A write without a mode takes the agent's private
// default, so a credential written through the runner is never world-readable.
over_each_transport!(cwd_is_absolute_and_default_file_mode_is_private);
async fn cwd_is_absolute_and_default_file_mode_is_private(memory: Arc<dyn TestAgent>) {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let runner = runner_for(&memory, directory.path());
    for cwd in [".", "relative", "../parent", ""] {
        assert!(runner.run("pwd", &[], Path::new(cwd), &ChannelLabel::Default).await.unwrap_err().contains("must be absolute"));
        let output = directory.path().join("output");
        assert!(runner.run_to_file("pwd", &[], Path::new(cwd), &output).await.unwrap_err().contains("must be absolute"));
        assert!(!output.exists());
    }
    let file = directory.path().join("default-mode");
    runner.write_file(&file, "default").await.unwrap();
    assert_eq!(std::fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);
}

struct ReplaceableConnector(Mutex<Arc<MemoryAgent>>);
#[async_trait]
impl AgentConnector for ReplaceableConnector {
    async fn connect(&self) -> Result<Arc<dyn AgentClient>, VesselError> {
        self.0.lock().await.clone().connect().await
    }
}
// An agent that stops answering is unready with why: what its health check met, and what
// reconnecting met.
#[tokio::test(start_paused = true)]
async fn a_stopped_agent_is_unready_with_why() {
    let memory = MemoryAgent::new(false);
    let directory = tempfile::tempdir().unwrap();
    let runner = Arc::new(AgentRunner::new(Arc::new(ReplaceableConnector(Mutex::new(memory.clone()))), directory.path().into()));
    runner.ready().await.unwrap();
    memory.stop();
    let error = VesselAgent::ready(&runner).await.expect_err("a stopped agent is not ready");
    assert!(error.to_string().contains("configuration tag") && error.to_string().contains("reconnecting"), "{error}");
}

// A transport failure during add_host_forward must remove the bound listener;
// after explicit reconnection the same handle can retry successfully.
#[tokio::test]
async fn failed_forward_registration_cleans_path_and_can_retry() {
    let memory = MemoryAgent::new(false);
    let directory = tempfile::tempdir().unwrap();
    let guest = directory.path().join("guest.sock");
    let listener = UnixListener::bind(&guest).unwrap();
    let host = directory.path().join("host");
    std::fs::create_dir(&host).unwrap();
    let connector = Arc::new(ReplaceableConnector(Mutex::new(memory.clone())));
    let runner = Arc::new(AgentRunner::new(connector.clone(), host.clone()));
    runner.ready().await.unwrap();
    memory.stop();
    assert!(tokio::time::timeout(Duration::from_secs(2), runner.forward_socket(&guest)).await.unwrap().is_err());
    assert_eq!(std::fs::read_dir(&host).unwrap().count(), 0);
    assert!(runner.healthy().await.is_err());
    *connector.0.lock().await = MemoryAgent::new(false);
    let forwarded = runner.forward_socket(&guest).await.unwrap();
    let viewer = UnixStream::connect(forwarded).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), listener.accept()).await.unwrap().unwrap();
    drop(viewer);
}

// A build that is not there fails the connect at once: the agent is not waited for.
#[tokio::test(start_paused = true)]
async fn a_missing_build_fails_the_connect_at_once() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("agent");
    let connector = UnixAgentConnector::new(
        link(),
        directory.path().join("agent.sock"),
        PinnedFile::new(&file),
        flotilla_environment::guest_tools::linux_amd64(),
        Duration::from_secs(30),
    );
    let started = tokio::time::Instant::now();
    let error = connector.connect().await.err().unwrap().to_string();
    assert!(error.contains(&file.display().to_string()), "{error}");
    assert_eq!(started.elapsed(), Duration::ZERO);
}

// Reconnects within one daemon generation want the same build, even if its file is later removed
// (e.g. fleet launcher cleanup): only an upload reads it again.
#[tokio::test]
async fn connector_knows_its_build_after_the_first_read() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("agent");
    std::fs::write(&file, b"agent").unwrap();
    let connector = UnixAgentConnector::new(
        link(),
        directory.path().join("absent.sock"),
        PinnedFile::new(&file),
        flotilla_environment::guest_tools::linux_amd64(),
        Duration::from_millis(20),
    );
    assert!(connector.connect().await.is_err());
    std::fs::remove_file(&file).unwrap();
    let error = connector.connect().await.err().unwrap().to_string();
    assert!(!error.contains(&file.display().to_string()), "{error}");
}

// #3792: a guest forward is how a crew reaches its daemon. Guest connections
// reach the host endpoint over this handle's own link; adding it again is a
// no-op, a reconnect claims the endpoint again and keeps the listener, and
// removing it closes the guest socket.
over_each_transport!(outward_forward_reaches_host_endpoint_across_reconnects);
async fn outward_forward_reaches_host_endpoint_across_reconnects(agent: Arc<dyn TestAgent>) {
    let directory = tempfile::Builder::new().prefix("fgf-").tempdir_in("/tmp").unwrap();
    let runner = runner_for(&agent, directory.path());
    let endpoint = directory.path().join("daemon.sock");
    let listener = UnixListener::bind(&endpoint).unwrap();
    let guest = directory.path().join("flotilla.sock");
    runner.add_outward_forward("flotilla-daemon", &guest, &endpoint).await.unwrap();
    runner.add_outward_forward("flotilla-daemon", &guest, &endpoint).await.unwrap();
    let other = directory.path().join("other.sock");
    let _other = UnixListener::bind(&other).unwrap();
    assert!(runner.add_outward_forward("flotilla-daemon", &guest, &other).await.is_err());
    for round in 0..2u8 {
        if round == 1 {
            // A dropped connection: the next use reconnects.
            runner.healthy().await.unwrap();
            runner.disconnect().await;
            VesselAgent::ready(&runner).await.unwrap();
        }
        let mut crew = UnixStream::connect(&guest).await.unwrap();
        crew.write_all(&[round; 3]).await.unwrap();
        let (mut daemon, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
        let mut request = [0; 3];
        daemon.read_exact(&mut request).await.unwrap();
        assert_eq!(request, [round; 3]);
        daemon.write_all(b"reply").await.unwrap();
        let mut reply = [0; 5];
        crew.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"reply");
    }
    runner.remove_outward_forward("flotilla-daemon").await.unwrap();
    assert!(UnixStream::connect(&guest).await.is_err(), "a removed forward leaves no guest listener");
    assert_eq!(agent.starts(), 1);
    // A closed handle never connects again (teardown, #3792).
    runner.close().await;
    assert!(runner.is_closed());
    assert!(VesselAgent::ready(&runner).await.unwrap_err().to_string().contains("closed"));
    assert!(runner.run("true", &[], Path::new("/"), &ChannelLabel::Default).await.is_err());
}

/// A stream whose bytes stop arriving while it is held, and the connection stays open.
struct HeldStream {
    inner: ByteStream,
    held: Arc<std::sync::Mutex<Held>>,
}
#[derive(Default)]
struct Held {
    held: bool,
    waiting: Option<std::task::Waker>,
}
impl tokio::io::AsyncRead for HeldStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        {
            let mut held = self.held.lock().unwrap();
            if held.held {
                held.waiting = Some(cx.waker().clone());
                return std::task::Poll::Pending;
            }
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buffer)
    }
}
impl tokio::io::AsyncWrite for HeldStream {
    fn poll_write(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, bytes: &[u8]) -> std::task::Poll<io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
/// Connects to its agent over streams a test can hold.
struct HoldingConnector {
    agent: Arc<MemoryAgent>,
    streams: std::sync::Mutex<Vec<Arc<std::sync::Mutex<Held>>>>,
}
impl HoldingConnector {
    /// Holds every stream opened so far, or lets it go on.
    fn hold(&self, hold: bool) {
        for stream in self.streams.lock().unwrap().iter() {
            let mut stream = stream.lock().unwrap();
            stream.held = hold;
            stream.waiting.take().into_iter().for_each(std::task::Waker::wake);
        }
    }
}
#[async_trait]
impl AgentConnector for HoldingConnector {
    async fn connect(&self) -> Result<Arc<dyn AgentClient>, VesselError> {
        let open = || async {
            let held = Arc::new(std::sync::Mutex::new(Held::default()));
            self.streams.lock().unwrap().push(held.clone());
            Ok(Box::new(HeldStream { inner: self.agent.open().await?, held }) as ByteStream)
        };
        Ok(client(connect_current(open, &Platform::current(), &self.agent.current[..], Duration::from_secs(5)).await)?)
    }
}

// flotilla-org/flotilla#5522: a health read fails while a command is still running, and its link
// stays open. The handle that connects again takes its own endpoint back at once, and the end of
// the connection it replaced, however late, leaves the endpoint claimed.
#[tokio::test(start_paused = true)]
async fn a_reconnect_takes_back_its_endpoint_from_a_link_still_in_use() {
    let agent = MemoryAgent::new(false);
    let connector = Arc::new(HoldingConnector { agent: agent.clone(), streams: Default::default() });
    let directory = tempfile::Builder::new().prefix("frc-").tempdir_in("/tmp").unwrap();
    let runner = Arc::new(AgentRunner::new(connector.clone(), directory.path().into()));
    let endpoint = directory.path().join("daemon.sock");
    let listener = UnixListener::bind(&endpoint).unwrap();
    let guest = directory.path().join("flotilla.sock");
    runner.add_outward_forward("flotilla-daemon", &guest, &endpoint).await.unwrap();
    // A crew's connection and a command are both under way on the first link.
    let mut before = UnixStream::connect(&guest).await.unwrap();
    before.write_all(b"one").await.unwrap();
    let (mut daemon, _) = listener.accept().await.unwrap();
    daemon.read_exact(&mut [0; 3]).await.unwrap();
    let (started, go) = (directory.path().join("started"), directory.path().join("go"));
    assert!(std::process::Command::new("mkfifo").args([&started, &go]).status().unwrap().success());
    let running = tokio::spawn({
        let (runner, script) = (runner.clone(), format!("echo > {}; read x < {}; echo done", started.display(), go.display()));
        async move { runner.run("sh", &["-c", &script], Path::new("/"), &ChannelLabel::Default).await }
    });
    tokio::fs::read(&started).await.unwrap();

    connector.hold(true);
    VesselAgent::ready(&runner).await.expect("the reconnect takes its endpoint back");
    let mut crew = UnixStream::connect(&guest).await.unwrap();
    crew.write_all(b"two").await.unwrap();
    let (mut daemon, _) = listener.accept().await.unwrap();
    let mut request = [0; 3];
    daemon.read_exact(&mut request).await.unwrap();
    assert_eq!(&request, b"two");

    // The replaced link comes back and its command ends: the endpoint is still this vessel's.
    connector.hold(false);
    tokio::fs::write(&go, b"\n").await.unwrap();
    assert_eq!(running.await.unwrap().unwrap().trim(), "done");
    let other = MemoryAgent::new(false);
    let refused = client(other.drydock().await).unwrap();
    let forward = OutwardForward { id: "flotilla-daemon".into(), unix: directory.path().join("other.sock"), tcp: None, user: None };
    let error = refused.put_outward_forward(forward, Endpoint::Unix(endpoint.clone())).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AddrInUse, "{error}");
    crew.write_all(b"six").await.unwrap();
    daemon.read_exact(&mut request).await.unwrap();
    assert_eq!(&request, b"six");
}

over_each_transport!(controller_forward_carries_guest_tcp_bytes_unchanged);
async fn controller_forward_carries_guest_tcp_bytes_unchanged(agent: Arc<dyn TestAgent>) {
    let directory = tempfile::Builder::new().prefix("fcf-").tempdir_in("/tmp").unwrap();
    let runner = runner_for(&agent, directory.path());
    let endpoint = directory.path().join("daemon.sock");
    let listener = UnixListener::bind(&endpoint).unwrap();
    let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let guest = directory.path().join("flotillad.sock");
    VesselAgent::forward_controller_socket(&runner, &guest, Some(tcp), &endpoint).await.unwrap();
    VesselAgent::forward_controller_socket(&runner, &guest, Some(tcp), &endpoint).await.unwrap();
    let request = b"POST /v1/hooks/claude-code/stop HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer v2.token\r\nX-Custom: kept\r\nContent-Length: 2\r\n\r\n{}";
    let mut crew = tokio::net::TcpStream::connect(tcp).await.unwrap();
    crew.write_all(request).await.unwrap();
    let (mut daemon, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
    let mut received = vec![0; request.len()];
    daemon.read_exact(&mut received).await.unwrap();
    assert_eq!(received, request);
    daemon.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
    let mut reply = [0; 19];
    crew.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"HTTP/1.1 200 OK\r\n\r\n");
    let mut socket = UnixStream::connect(&guest).await.unwrap();
    socket.write_all(b"unix").await.unwrap();
    let (mut daemon, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
    let mut received = [0; 4];
    daemon.read_exact(&mut received).await.unwrap();
    assert_eq!(&received, b"unix");
}

// A hello only verifies the prepared platform. A mismatch must stop before the
// upgrade route is used, even when the fingerprint also needs an update.
#[tokio::test]
async fn recorded_platform_mismatch_refuses_before_upload() {
    let current = Platform::current();
    let recorded = Platform::new("linux", if current == Platform::new("linux", "amd64") { "arm64" } else { "amd64" });
    let mut opens = 0;
    let error = connect_current(
        || {
            opens += 1;
            async {
                let (dialer, listener) = drydock_transport::memory();
                tokio::spawn(drydock_agent::Agent::new(listener, "older".into(), "/unused".into()).run());
                dialer.connect().await
            }
        },
        &recorded,
        &b"matching recorded build"[..],
        Duration::from_millis(300),
    )
    .await
    .err()
    .expect("platform mismatch");
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(error.to_string().contains(&format!("prepared for {recorded} but its agent reports {current}")));
    assert_eq!(opens, 1);
}

// Files, links and directories go through the agent's file operations, never
// a guest process. A replacement applies its new mode, readers see only whole
// files, and no staging entry is left beside the destination.
over_each_transport!(file_operations_publish_atomically_without_guest_processes);
async fn file_operations_publish_atomically_without_guest_processes(agent: Arc<dyn TestAgent>) {
    use flotilla_environment::environment::{EnvironmentToolAsset, EnvironmentToolAssetAccess, EnvironmentToolAssetKind};
    use std::os::unix::fs::PermissionsExt;
    let host = tempfile::tempdir().unwrap();
    let guest = tempfile::tempdir().unwrap();
    let runner = runner_for(&agent, host.path());
    let target = guest.path().join("material/nested/auth.json");
    runner.write_file_with_mode(&target, "first", 0o600).await.unwrap();
    assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
    runner.write_file_with_mode(&target, "second", 0o640).await.unwrap();
    assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o640);
    assert_eq!(std::fs::read(&target).unwrap(), b"second");
    let source = host.path().join("source");
    std::fs::write(&source, vec![7; 300 * 1024]).unwrap();
    let copy = guest.path().join("material/copy");
    runner.write_file_from(&source, &copy).await.unwrap();
    let readback = host.path().join("readback");
    runner.read_file_to(&copy, &readback).await.unwrap();
    assert_eq!(std::fs::read(&readback).unwrap(), vec![7; 300 * 1024]);
    let config = guest.path().join("config/settings");
    assert_eq!(runner.ensure_file(&config, "kept").await.unwrap(), "kept");
    assert_eq!(runner.ensure_file(&config, "ignored").await.unwrap(), "kept");
    let tools = host.path().join("kit");
    std::fs::create_dir_all(tools.join("v1")).unwrap();
    std::fs::write(tools.join("v1/tool"), b"tool").unwrap();
    std::fs::set_permissions(tools.join("v1/tool"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("v1/tool", tools.join("entry")).unwrap();
    let installed = guest.path().join("opt");
    let layer = [EnvironmentTool::new("tool", installed.join("entry")).with_asset(EnvironmentToolAsset::new(
        &tools,
        &installed,
        EnvironmentToolAssetKind::Directory,
        EnvironmentToolAssetAccess::ReadOnly,
        "tool",
    ))];
    runner.push_tools(&layer).await.unwrap();
    assert_eq!(std::fs::read(installed.join("entry")).unwrap(), b"tool");
    assert_eq!(std::fs::metadata(installed.join("v1/tool")).unwrap().permissions().mode() & 0o777, 0o755);
    for directory in [guest.path().join("material"), guest.path().join("material/nested"), guest.path().join("config"), installed] {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let name = entry.unwrap().file_name();
            assert!(!name.to_string_lossy().starts_with('.'), "staging entry {name:?} left in {}", directory.display());
        }
    }
    let observer = agent.drydock().await.unwrap();
    assert!(observer.processes().await.unwrap().is_empty(), "file operations must not run guest processes");
}

// The runner lists a directory, reads part of a file and follows it through the agent: the file from an
// offset, then each append, until the path names another file; a directory that is not there lists as
// none. An entry asked after alone is as the listing has it, and a directory's time tells of a new name.
over_each_transport!(a_file_is_listed_and_followed_through_the_agent);
async fn a_file_is_listed_and_followed_through_the_agent(agent: Arc<dyn TestAgent>) {
    use flotilla_environment::environment::EntryKind;
    use futures::StreamExt;
    use std::io::Write;
    let host = tempfile::tempdir().unwrap();
    let guest = tempfile::tempdir().unwrap();
    let runner = runner_for(&agent, host.path());
    let log = guest.path().join("log");
    let append = |bytes: &[u8]| std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap().write_all(bytes).unwrap();
    append(b"first\nsecond\n");
    std::fs::create_dir(guest.path().join("nested")).unwrap();

    let mut listed = VesselAgent::list_dir(&runner, guest.path()).await.unwrap().expect("listed");
    listed.sort_by(|a, b| a.name.cmp(&b.name));
    let named: Vec<_> = listed.iter().map(|entry| (entry.name.as_str(), entry.kind)).collect();
    assert_eq!(named, [("log", EntryKind::File), ("nested", EntryKind::Directory)]);
    assert_eq!(listed[0].size, 13);
    assert!(listed[0].modified_ns > 0);
    assert_eq!(VesselAgent::list_dir(&runner, &guest.path().join("absent")).await.unwrap(), None);

    for entry in &listed {
        assert_eq!(VesselAgent::entry(&runner, &guest.path().join(&entry.name)).await.unwrap().as_ref(), Some(entry));
    }
    assert_eq!(VesselAgent::entry(&runner, &guest.path().join("absent")).await.unwrap(), None);
    let nested = guest.path().join("nested");
    let before = VesselAgent::entry(&runner, &nested).await.unwrap().unwrap().modified_ns;
    tokio::time::sleep(Duration::from_millis(20)).await;
    std::fs::write(nested.join("new"), b"").unwrap();
    assert!(VesselAgent::entry(&runner, &nested).await.unwrap().unwrap().modified_ns > before);

    for (start, len, part) in [(0, 5, &b"first"[..]), (6, 6, b"second"), (6, 100, b"second\n"), (3, 0, b"")] {
        assert_eq!(VesselAgent::read_range(&runner, &log, start, len).await.unwrap(), part, "{len} from {start}");
    }
    assert!(VesselAgent::read_range(&runner, &guest.path().join("absent"), 0, 1).await.is_err());

    assert_eq!(VesselAgent::follows_files(&runner), Ok(true));
    let mut follow = VesselAgent::follow_file(&runner, &log, 6).await.unwrap();
    let mut received = Vec::new();
    receive(&mut follow, &mut received, 7).await;
    assert_eq!(received, b"second\n");
    append(b"third\n");
    receive(&mut follow, &mut received, 13).await;
    assert_eq!(received, b"second\nthird\n");
    std::fs::write(guest.path().join("replacement"), b"other\n").unwrap();
    std::fs::rename(guest.path().join("replacement"), &log).unwrap();
    let end = tokio::time::timeout(Duration::from_secs(5), follow.next()).await.expect("an end in time");
    assert!(end.is_none(), "a clean end once the path names another file");
}

/// Takes from `follow` until `received` holds `want` bytes, each within a few seconds.
async fn receive(follow: &mut flotilla_environment::environment::FileFollow, received: &mut Vec<u8>, want: usize) {
    use futures::StreamExt;
    while received.len() < want {
        let chunk = tokio::time::timeout(Duration::from_secs(5), follow.next()).await.expect("bytes in time");
        received.extend(chunk.expect("still following").unwrap());
    }
}

// An agent that restarts behind a surviving link comes back with no
// configuration and no forwards. Its configuration tag changes, so the next
// health check pushes the environment and every forward again.
over_each_transport!(health_check_restores_state_an_agent_lost);
async fn health_check_restores_state_an_agent_lost(agent: Arc<dyn TestAgent>) {
    let directory = tempfile::Builder::new().prefix("frs-").tempdir_in("/tmp").unwrap();
    let runner = runner_for(&agent, directory.path());
    runner.configure_environment(BTreeMap::from([("VESSEL".into(), "restored".into())])).await.unwrap();
    let endpoint = directory.path().join("daemon.sock");
    let listener = UnixListener::bind(&endpoint).unwrap();
    let guest = directory.path().join("flotilla.sock");
    runner.add_outward_forward("flotilla-daemon", &guest, &endpoint).await.unwrap();
    // Forwards are resources of their own: adding one leaves the configuration
    // tag alone, so a health check after it sees no restart.
    let live = agent.connect().await.unwrap();
    let pushed = live.configuration().await.unwrap();
    runner.healthy().await.unwrap();
    assert_eq!(live.configuration().await.unwrap(), pushed, "an unchanged tag pushes nothing");
    // What a restart leaves behind the same link: empty configuration and no forwards.
    let client = live;
    client.remove_outward_forward("flotilla-daemon").await.unwrap();
    client.configure(Configuration::default()).await.unwrap();
    assert!(UnixStream::connect(&guest).await.is_err());
    runner.healthy().await.unwrap();
    let echo = runner.run("sh", &["-c", "printf %s \"$VESSEL\""], Path::new("/"), &ChannelLabel::Default).await.unwrap();
    assert_eq!(echo, "restored");
    let mut crew = UnixStream::connect(&guest).await.unwrap();
    crew.write_all(b"ping").await.unwrap();
    let (mut daemon, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
    let mut request = [0; 4];
    daemon.read_exact(&mut request).await.unwrap();
    assert_eq!(&request, b"ping");
    assert_eq!(agent.starts(), 1);
}

// A refused guest forward releases the host endpoint it claimed, on the same
// client: correcting the request and retrying succeeds, and nothing is cached.
over_each_transport!(refused_outward_forward_releases_its_endpoint);
async fn refused_outward_forward_releases_its_endpoint(agent: Arc<dyn TestAgent>) {
    let directory = tempfile::Builder::new().prefix("frg-").tempdir_in("/tmp").unwrap();
    let runner = runner_for(&agent, directory.path());
    let endpoint = directory.path().join("daemon.sock");
    let _listener = UnixListener::bind(&endpoint).unwrap();
    let occupied = directory.path().join("occupied");
    std::fs::write(&occupied, b"not a socket").unwrap();
    assert!(runner.add_outward_forward("flotilla-daemon", &occupied, &endpoint).await.is_err());
    let guest = directory.path().join("flotilla.sock");
    runner.add_outward_forward("flotilla-daemon", &guest, &endpoint).await.unwrap();
    UnixStream::connect(&guest).await.unwrap();
    assert_eq!(agent.starts(), 1, "the refusal did not need a new client");
}

// #5672: what the agent refuses is an answer, whatever its kind; a link that is lost gives none.
#[tokio::test]
async fn a_lost_link_is_no_answer_and_a_refusal_is_one() {
    let agent = MemoryAgent::new(false);
    let directory = tempfile::Builder::new().prefix("fra-").tempdir_in("/tmp").unwrap();
    let file = directory.path().join("file");
    std::fs::write(&file, b"held").unwrap();
    let client = agent.connect().await.unwrap();
    let options = FileOptions::default();
    let make = || client.create_dir(&file, &options);
    let refused = VesselError::from(make().await.unwrap_err());
    assert!(matches!(refused, VesselError::Refused(_)), "{refused:?}");
    agent.stop();
    let lost = VesselError::from(make().await.unwrap_err());
    assert!(matches!(lost, VesselError::Unanswered(_)), "{lost:?}");
}

// A socket that is not there yet, or refusing, is a vessel still starting;
// an agent's refusal of the request itself is final.
#[test]
fn connect_errors_of_a_starting_vessel_are_transient() {
    for kind in [io::ErrorKind::NotFound, io::ErrorKind::ConnectionRefused] {
        assert!(is_transient(&io::Error::from(kind)), "{kind:?}");
    }
    assert!(!is_transient(&io::Error::from(io::ErrorKind::InvalidInput)));
}

// The agent's refusals of the request itself are final; the exhaustive match in `is_transient`
// makes a kind drydock adds fail to compile until it is classified.
#[test]
fn an_agent_refusal_of_the_request_is_final_and_a_starting_vessel_is_not() {
    use drydock_agent::{AgentError, ErrorKind};
    let refused = |kind| AgentError::new("file.write", "/x", kind, "refused").into_io();
    // Every final kind, so a kind moving between arms is caught.
    for kind in [
        ErrorKind::Conflict,
        ErrorKind::AlreadyExists,
        ErrorKind::FileTooLarge,
        ErrorKind::PayloadTooLarge,
        ErrorKind::StorageFull,
        ErrorKind::QuotaExceeded,
        ErrorKind::PermissionDenied,
        ErrorKind::InvalidData,
        ErrorKind::InvalidInput,
        ErrorKind::Unsupported,
    ] {
        assert!(!is_transient(&refused(kind)), "{kind:?}");
    }
    for kind in [ErrorKind::NotFound, ErrorKind::ConnectionRefused, ErrorKind::TimedOut, ErrorKind::Other] {
        assert!(is_transient(&refused(kind)), "{kind:?}");
    }
}

// drydockd owns the agent's egress capture and its CA; flotilla configuring the vessel's
// environment after capture leaves both in place.
#[tokio::test]
async fn configuring_the_environment_keeps_drydocks_egress_capture() {
    let directory = tempfile::Builder::new().prefix("egr-").tempdir_in("/tmp").unwrap();
    // The agent's nft is a stand-in that accepts every ruleset; only the configuration is read.
    let nft = directory.path().join("nft");
    std::fs::write(&nft, "#!/bin/sh\ncat > /dev/null\n").unwrap();
    std::fs::set_permissions(&nft, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let agent: Arc<dyn TestAgent> = MemoryAgent::with_capture(false, Some((nft, directory.path().join("ca.pem"))));
    let drydock = agent.drydock().await.unwrap();
    drydock.register_shared_host_endpoint("egress".into(), drydock_agent::Endpoint::Unix(directory.path().join("upstream.sock"))).unwrap();
    let egress = drydock_agent::Egress { upstream: "egress".into(), authorization: None };
    let ca = "-----BEGIN CERTIFICATE-----\nproxy\n-----END CERTIFICATE-----\n".to_owned();
    drydock.configure(drydock_agent::Configuration { egress: Some(egress.clone()), ca: ca.clone(), ..Default::default() }).await.unwrap();

    let runner = runner_for(&agent, directory.path());
    runner.configure_environment(BTreeMap::from([("VESSEL".into(), "captured".into())])).await.unwrap();

    let after = drydock.configuration().await.unwrap().value;
    assert_eq!(after.egress, Some(egress));
    assert_eq!(after.ca, ca);
    assert_eq!(after.environment, BTreeMap::from([("VESSEL".into(), "captured".into())]));
}
