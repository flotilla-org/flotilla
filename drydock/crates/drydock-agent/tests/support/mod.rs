//! Shared harness: a real agent behind a real connection, a typed client, and
//! a raw HTTP/2 sender for requests the typed client would never make; or the
//! real agent executable as a subprocess, for restarts and re-execs.
#![allow(dead_code)]
pub mod origin;
use bytes::Bytes;
use drydock_agent::{Agent, AgentError, Client, ErrorKind, ExecEvent, ExitStatus};
use drydock_transport::{ByteStream, Listener, MemoryDialer, http as link};
use http_body_util::{BodyExt, Full};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    process::Command,
    task::JoinHandle,
};

/// A directory for an agent's store, removed with the test. A stored tree is
/// read-only, and `TempDir` alone gives up at the first directory it can't
/// empty (flotilla-org/flotilla#4091), so each is made writable first.
pub struct TestDir(tempfile::TempDir);
impl TestDir {
    pub fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    pub fn path(&self) -> &Path {
        self.0.path()
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        fn make_writable(dir: &Path) {
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    make_writable(&entry.path());
                }
            }
        }
        make_writable(self.path());
    }
}

pub struct Harness {
    pub client: Client,
    pub dial: Dial,
    pub raw: link::Client,
    pub agent: JoinHandle<std::io::Result<PathBuf>>,
    pub dir: TestDir,
}
impl Drop for Harness {
    fn drop(&mut self) {
        self.agent.abort();
    }
}
impl Harness {
    /// A directory inside the harness for a test's files.
    pub fn vessel(&self) -> PathBuf {
        let root = self.dir.path().join("vessel");
        std::fs::create_dir_all(&root).unwrap();
        root
    }
}
/// How a test reaches its agent: in memory, or on a real Unix socket.
#[derive(Clone)]
pub enum Dial {
    Memory(MemoryDialer),
    Unix(PathBuf),
}
impl Dial {
    pub async fn connect(&self) -> std::io::Result<ByteStream> {
        match self {
            Self::Memory(dialer) => dialer.connect().await,
            Self::Unix(path) => Ok(Box::new(UnixStream::connect(path).await?)),
        }
    }
    /// The agent's socket, for tools such as curl.
    pub fn socket(&self) -> &Path {
        match self {
            Self::Unix(path) => path,
            Self::Memory(_) => panic!("an in-memory agent has no socket"),
        }
    }
}
/// A way to reach an agent and its listener: in memory, or a Unix socket.
pub fn pair(unix: bool, dir: &Path) -> (Dial, Box<dyn Listener>) {
    if unix {
        let path = dir.join("agent.sock");
        (Dial::Unix(path.clone()), Box::new(UnixListener::bind(path).unwrap()))
    } else {
        let (dialer, listener) = drydock_transport::memory();
        (Dial::Memory(dialer), Box::new(listener))
    }
}
/// A raw HTTP/2 sender on a fresh connection to the agent.
pub async fn raw_client(dial: &Dial) -> link::Client {
    let (raw, driver) = link::connect(dial.connect().await.unwrap()).await.unwrap();
    // The raw connection lives as long as the test; its driver is detached.
    drop(driver);
    raw
}
pub async fn harness(unix: bool, expected: &str) -> Harness {
    harness_with(unix, expected, |guest, dir| Agent::new(guest, "test-build".into(), dir.join("agent"))).await
}
pub async fn harness_with(unix: bool, expected: &str, agent: impl FnOnce(Box<dyn Listener>, &Path) -> Agent) -> Harness {
    let dir = TestDir::new();
    let (dial, listener) = pair(unix, dir.path());
    let agent = tokio::spawn(agent(listener, dir.path()).run());
    let raw = raw_client(&dial).await;
    let client = Client::connect(dial.connect().await.unwrap(), expected).await.unwrap();
    Harness { client, dial, raw, agent, dir }
}
/// A multi-threaded runtime for a hegel test body.
pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
}
/// Run `body`, the work of the Hegel case `case`, printing how it failed.
/// Hegel prints a failure's message only from a replay of the case, so a
/// failure that no replay repeats would otherwise leave none.
pub fn reported<T>(case: &str, body: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).unwrap_or_else(|panic| {
        let message = panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied());
        eprintln!("{case} failed: {}", message.unwrap_or("a panic without a message"));
        std::panic::resume_unwind(panic)
    })
}

/// Send a request the typed client would not, and return status, headers and body.
pub async fn raw(
    h: &Harness,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Bytes>,
) -> (u16, http::HeaderMap, Vec<u8>) {
    let mut request = http::Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = h.raw.clone().send_request(request.body(Full::new(body.into())).unwrap()).await.unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, body)
}
/// A raw request that must be refused with `status` and a structured error.
pub async fn refused(h: &Harness, method: &str, uri: &str, headers: &[(&str, &str)], body: impl Into<Bytes>, status: u16) -> AgentError {
    let (actual, headers, body) = raw(h, method, uri, headers, body).await;
    assert_eq!(actual, status, "{method} {uri}: {}", String::from_utf8_lossy(&body));
    assert_eq!(headers.get("content-type").map(|v| v.to_str().unwrap()), Some("application/json"), "{method} {uri}");
    let error: AgentError =
        serde_json::from_slice(&body).unwrap_or_else(|e| panic!("{method} {uri}: {e}: {}", String::from_utf8_lossy(&body)));
    assert_eq!(error.status, status, "{error}");
    assert!(!error.message.is_empty(), "{error}");
    error
}
/// The structured error behind a typed client failure.
pub fn agent_error(error: &std::io::Error) -> &AgentError {
    AgentError::of(error).unwrap_or_else(|| panic!("not a structured agent error: {error}"))
}
/// The agent's kind for a typed client failure.
pub fn kind(error: &std::io::Error) -> ErrorKind {
    agent_error(error).kind
}
/// The error of a call that must fail, for results whose value has no Debug.
pub fn failed<T>(result: std::io::Result<T>) -> std::io::Error {
    match result {
        Ok(_) => panic!("the call succeeded"),
        Err(error) => error,
    }
}
pub fn assert_error(error: std::io::Error, kind: std::io::ErrorKind, operation: &str, subject: &str) -> AgentError {
    assert_eq!(error.kind(), kind, "{error}");
    let detail = agent_error(&error).clone();
    assert_eq!(detail.operation, operation, "{detail}");
    assert!(detail.subject.contains(subject), "{detail:?}");
    assert!(!detail.message.is_empty());
    detail
}

pub fn shell(script: &str) -> drydock_agent::Exec {
    drydock_agent::Exec::new("/bin/sh", ["-c", script])
}
pub async fn output(mut output: drydock_agent::ExecOutput) -> (Vec<u8>, Vec<u8>, ExitStatus) {
    let (mut stdout, mut stderr) = (vec![], vec![]);
    loop {
        match tokio::time::timeout(Duration::from_secs(20), output.next()).await.expect("process output stalled").unwrap() {
            Some(ExecEvent::Stdout(bytes)) => stdout.extend_from_slice(&bytes),
            Some(ExecEvent::Stderr(bytes)) => stderr.extend_from_slice(&bytes),
            Some(ExecEvent::Exit(status)) => return (stdout, stderr, status),
            None => unreachable!("exit comes before the end"),
        }
    }
}

pub async fn echo(listener: UnixListener) {
    loop {
        let (mut stream, _) = listener.accept().await.unwrap();
        tokio::spawn(async move {
            let (mut r, mut w) = stream.split();
            let _ = tokio::io::copy(&mut r, &mut w).await;
        });
    }
}
pub async fn exchange(stream: &mut ByteStream, bytes: &[u8]) {
    stream.write_all(bytes).await.unwrap();
    stream.flush().await.unwrap();
    let mut read = vec![0; bytes.len()];
    tokio::time::timeout(Duration::from_secs(3), stream.read_exact(&mut read)).await.unwrap().unwrap();
    assert_eq!(read, bytes);
}

pub fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
/// Cheap deterministic pseudo-random bytes (xorshift64), so generated
/// content is reproducible from its seed without storing it.
pub fn pattern(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}
/// Names in `dir` that start with `prefix`: leftover staging entries.
pub fn leftovers(dir: &Path, prefix: &str) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(prefix))
        .collect()
}

/// What, if anything, has a PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pid {
    Live,
    Zombie,
    Gone,
}
pub fn process_state(pid: &str) -> Pid {
    let pid: libc::pid_t = pid.trim().parse().unwrap();
    #[cfg(target_os = "linux")]
    {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => Pid::Gone,
            Ok(stat) if stat.rsplit_once(')').is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')) => Pid::Zombie,
            Ok(_) => Pid::Live,
        }
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: signal 0 only checks that the process exists.
        if unsafe { libc::kill(pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return Pid::Gone;
        }
        // SAFETY: an all-zero proc_bsdinfo is a valid value to be overwritten.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of_val(&info) as libc::c_int;
        // SAFETY: `info` is `size` bytes, valid for the call to fill.
        let filled = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
        // A zombie still exists but has no task information.
        if filled < size || info.pbi_status == libc::SZOMB { Pid::Zombie } else { Pid::Live }
    }
}
/// The process's peak resident set in bytes. An agent run in this process
/// counts towards it.
pub fn peak_rss() -> u64 {
    // On Linux getrusage would also count the peak of the process that
    // forked this one, which Cargo's is; VmHWM can be reset instead.
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmHWM:")).expect("VmHWM in /proc/self/status");
        line.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() * 1024
    }
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: an all-zero rusage is a valid value to be overwritten.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: `usage` is valid for the call to fill.
        assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) }, 0);
        // In bytes on macOS.
        usage.ru_maxrss as u64
    }
}
/// Reset the peak to the current resident set where the kernel allows it,
/// so a baseline excludes whatever setup touched.
pub fn reset_peak() {
    #[cfg(target_os = "linux")]
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}
/// The agent executable this package builds.
pub fn agent_binary() -> Vec<u8> {
    std::fs::read(env!("CARGO_BIN_EXE_drydock-agent")).unwrap()
}
/// The same agent as it is sent: stripped, and packed to become that where it first runs.
#[cfg(target_os = "linux")]
pub fn packed_agent() -> Vec<u8> {
    std::fs::read(std::env::var_os("DRYDOCK_TEST_PACKED_AGENT_BIN").expect("DRYDOCK_TEST_PACKED_AGENT_BIN names it")).unwrap()
}
/// The fingerprint of the agent a packed one becomes.
pub fn becomes(packed: &[u8]) -> String {
    rigging_packed::Packed::of_end(packed).expect("a packed program").sha256().to_owned()
}
/// Write `binary` as an executable at `path`.
pub fn install(path: &Path, binary: &[u8]) -> PathBuf {
    std::fs::write(path, binary).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_path_buf()
}
/// Start an agent from an executable this test just wrote. Another test's
/// concurrent fork can briefly hold the writer's descriptor (until its exec
/// closes it), which makes exec fail with ETXTBSY; retry until it is released.
pub fn start(command: &mut Command) -> tokio::process::Child {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match command.kill_on_drop(true).spawn() {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            result => return result.unwrap(),
        }
    }
}
/// Start the agent at `executable` serving `socket`.
pub fn start_agent(executable: &Path, socket: &Path) -> tokio::process::Child {
    start(Command::new(executable).arg("--socket").arg(socket))
}
/// A client for the agent serving `socket`, retrying until it answers.
pub async fn connect(socket: &Path, expected: &str) -> Client {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(stream) = dial(socket).await
                && let Ok(client) = Client::connect(stream, expected).await
            {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}
/// A client for the agent serving `socket` once it reports `expected`.
pub async fn connect_compatible(socket: &Path, expected: &str) -> Client {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let client = connect(socket, expected).await;
            if client.is_compatible() {
                break client;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}
/// One connection to the agent serving `socket`.
pub async fn dial(socket: &Path) -> std::io::Result<ByteStream> {
    Ok(Box::new(UnixStream::connect(socket).await?))
}
