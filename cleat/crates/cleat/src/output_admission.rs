//! Local output dependency admission. A lease lives exactly as long as its
//! output subscription; OS file locks also release leases on daemon death.
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
};

use serde::{Deserialize, Serialize};

use crate::runtime::{ambient_session_coordinates, RuntimeLayout};

pub(crate) const HEADER: &str = "x-cleat-output-context";

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct SessionIdentity {
    runtime_root: PathBuf,
    daemon: String,
    session: String,
}

impl SessionIdentity {
    fn new(layout: &RuntimeLayout, session: &str) -> Result<Self, String> {
        crate::session_name::validate_session_name(session)?;
        let directory = fs::canonicalize(layout.daemon_dir()).map_err(|e| format!("resolve output daemon: {e}"))?;
        let daemon = directory.file_name().and_then(|name| name.to_str()).ok_or("invalid output daemon directory")?;
        Ok(Self {
            runtime_root: directory.parent().ok_or("missing output runtime root")?.to_owned(),
            daemon: if daemon.contains('@') { daemon.to_owned() } else { format!("{daemon}@legacy") },
            session: session.to_owned(),
        })
    }

    fn canonical(self) -> Result<Self, String> {
        let layout = RuntimeLayout::new(self.runtime_root).with_daemon(self.daemon)?;
        if !layout.session_dir(&self.session).is_dir() {
            return Err("output source session does not exist".into());
        }
        Self::new(&layout, &self.session)
    }
}

/// `external` is an explicit assertion by an upgraded local client, never the
/// default for omitted metadata. Remote relationships are admitted untracked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum OutputContext {
    External,
    Remote,
    Session { source: SessionIdentity },
}

impl OutputContext {
    pub(crate) fn warning(&self) -> Option<&'static str> {
        matches!(self, Self::Remote).then_some("cycle protection does not cover remote relationships")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Declaration {
    version: u32,
    context: OutputContext,
}

/// Socket-only clients explicitly declare a remote sink even without SSH
/// environment variables. The daemon validates the declaration schema and
/// version, but cannot corroborate the ultimate peer through a forwarding
/// process's /proc environment. Remote edges are untracked: no local cycle
/// protection or source identity verification. Socket access remains the trust
/// boundary; local External/Session declarations retain peer corroboration.
pub(crate) fn remote_client_header() -> Result<String, String> {
    serde_json::to_string(&Declaration { version: 1, context: OutputContext::Remote }).map_err(|e| e.to_string())
}

pub(crate) fn client_header() -> Result<String, String> {
    let context = if std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_CLIENT").is_some() {
        OutputContext::Remote
    } else {
        match ambient_session_coordinates()? {
            Some(source) => OutputContext::Session {
                source: SessionIdentity::new(
                    &RuntimeLayout::new(source.runtime_root().to_owned()).with_daemon(
                        std::env::var(crate::runtime::OUTPUT_DAEMON_ENV).map_err(|_| {
                            "physical source daemon coordinate missing; restart the containing session with an upgraded daemon"
                        })?,
                    )?,
                    source.session_id(),
                )?,
            },
            None => {
                if std::env::var_os(crate::runtime::AMBIENT_SESSION_ENV).is_some() {
                    return Err("empty or invalid CLEAT_SESSION output context".into());
                }
                OutputContext::External
            }
        }
    };
    serde_json::to_string(&Declaration { version: 1, context }).map_err(|e| e.to_string())
}

pub(crate) fn verify(
    request: &crate::http_uds::HttpRequest,
    stream: &crate::platform::ipc::SessionStream,
) -> Result<OutputContext, String> {
    let value = request.headers().get(HEADER).ok_or("output context required; upgrade the cleat client (output admission v1)")?;
    let declaration: Declaration = serde_json::from_slice(value.as_bytes()).map_err(|e| format!("invalid output context: {e}"))?;
    if declaration.version != 1 {
        return Err("unsupported output admission version; upgrade the cleat client".into());
    }
    let context = match declaration.context {
        OutputContext::Session { source } => OutputContext::Session { source: source.canonical()? },
        // Remote sinks are outside local peer corroboration and graph tracking.
        OutputContext::Remote => return Ok(OutputContext::Remote),
        external => external,
    };
    verify_peer(&context, stream)?;
    Ok(context)
}

#[cfg(target_os = "linux")]
fn verify_peer(context: &OutputContext, stream: &crate::platform::ipc::SessionStream) -> Result<(), String> {
    use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
    let peer = getsockopt(stream, PeerCredentials).map_err(|e| format!("verify output peer: {e}"))?;
    let bytes = fs::read(format!("/proc/{}/environ", peer.pid())).map_err(|e| format!("verify output peer environment: {e}"))?;
    let environment: std::collections::HashMap<_, _> = bytes
        .split(|b| *b == 0)
        .filter_map(|entry| {
            let entry = std::str::from_utf8(entry).ok()?;
            entry.split_once('=')
        })
        .collect();
    if let Some(session) = environment.get(crate::runtime::AMBIENT_SESSION_ENV) {
        let root = environment.get(crate::runtime::RUNTIME_DIR_ENV).ok_or("peer has incomplete session coordinates")?;
        let daemon = environment
            .get(crate::runtime::OUTPUT_DAEMON_ENV)
            .ok_or("peer lacks physical daemon coordinate; restart the containing session")?;
        let source = SessionIdentity::new(&RuntimeLayout::new(PathBuf::from(root)).with_daemon((*daemon).to_owned())?, session)?;
        if *context != (OutputContext::Session { source }) {
            return Err("output context disagrees with local peer session".into());
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn verify_peer(_context: &OutputContext, _stream: &crate::platform::ipc::SessionStream) -> Result<(), String> {
    // Other platforms enforce the explicit upgraded-client declaration contract.
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Edge {
    source: SessionIdentity,
    target: SessionIdentity,
}

pub(crate) struct OutputLease {
    // Keep the lock held until after unlinking, including on failed admission.
    _file: File,
    path: PathBuf,
}

impl Drop for OutputLease {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn coordinator_dir() -> Result<PathBuf, String> {
    #[cfg(unix)]
    let path = PathBuf::from(format!("/tmp/cleat-output-{}", unsafe { libc::geteuid() }));
    #[cfg(windows)]
    let path = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA required for output coordination")?).join("cleat-output");
    #[cfg(windows)]
    fs::create_dir_all(&path).map_err(|e| format!("create output coordinator: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("create output coordinator: {e}")),
        }
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&path)
            .map_err(|e| format!("open output coordinator: {e}"))?;
        let metadata = directory.metadata().map_err(|e| e.to_string())?;
        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err("output coordinator must be a directory owned by the current user".into());
        }
        directory.set_permissions(fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// Each admitted session's lease; `None` where the context has no graph edge.
pub(crate) type Leases = HashMap<String, Option<OutputLease>>;
type Verdict = Result<Leases, String>;

/// One subscriber's admissions. A free coordinator decides at once. While
/// another daemon holds it, a thread waits for its release, so the daemon's
/// event loop never blocks, and the verdict is delivered to [`Self::ready`].
#[derive(Default)]
pub(crate) struct Admission {
    waiting: Option<mpsc::Receiver<Verdict>>,
    granted: Leases,
    refused: Option<String>,
}

impl Admission {
    /// Whether no admission is waiting for the coordinator.
    pub(crate) fn ready(&mut self) -> bool {
        let verdict = match self.waiting.as_ref().map(mpsc::Receiver::try_recv) {
            None => return true,
            Some(Err(mpsc::TryRecvError::Empty)) => return false,
            Some(Err(mpsc::TryRecvError::Disconnected)) => Err("output admission: the coordinator wait ended without a verdict".into()),
            Some(Ok(verdict)) => verdict,
        };
        self.waiting = None;
        match verdict {
            Ok(leases) => self.granted.extend(leases),
            Err(message) => self.refused = Some(message),
        }
        true
    }

    /// Leases for output from `sessions` to `context`. `None` while the
    /// coordinator is held elsewhere: call again once [`Self::ready`].
    pub(crate) fn admit(&mut self, context: &OutputContext, layout: &RuntimeLayout, sessions: &[&str]) -> Option<Verdict> {
        let OutputContext::Session { source } = context else {
            return Some(Ok(sessions.iter().map(|session| (session.to_string(), None)).collect()));
        };
        if !self.ready() {
            return None;
        }
        let edges = || -> Result<Vec<Edge>, String> {
            let missing = sessions.iter().filter(|session| !self.granted.contains_key(**session));
            missing.map(|session| Ok(Edge { source: source.clone(), target: SessionIdentity::new(layout, session)? })).collect()
        };
        let outcome = match self.refused.take() {
            Some(message) => Err(message),
            None => edges().and_then(|edges| if edges.is_empty() { Ok(None) } else { request(&coordinator_dir()?, edges) }),
        };
        match outcome {
            Ok(waiting) => self.waiting = waiting,
            Err(message) => return Some(Err(message)),
        }
        if !self.ready() {
            return None;
        }
        let mut granted = std::mem::take(&mut self.granted);
        Some(match self.refused.take() {
            Some(message) => Err(message),
            None => Ok(sessions.iter().filter_map(|session| granted.remove_entry(*session)).collect()),
        })
    }
}

struct AdmissionLock(File);

impl Drop for AdmissionLock {
    fn drop(&mut self) {
        // A concurrent process spawn can briefly inherit this open file
        // description before exec closes it. Unlock explicitly so that copy
        // cannot prolong admission contention after this operation finishes.
        let _ = self.0.unlock();
    }
}

/// Decide on `edges` now if the coordinator is free, else on a thread that
/// blocks until it is released. Either way the verdict arrives on the receiver.
fn request(directory: &Path, edges: Vec<Edge>) -> Result<Option<mpsc::Receiver<Verdict>>, String> {
    let failed = |error: std::io::Error| format!("output admission: {error}");
    let lock = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(directory.join("admission.lock"));
    let lock = lock.map_err(failed)?;
    let (verdict, delivered) = mpsc::channel();
    match lock.try_lock() {
        Ok(()) => {
            let _ = verdict.send(admit_held(directory, AdmissionLock(lock), edges));
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let directory = directory.to_owned();
            let wait = move || {
                let locked = loop {
                    match lock.lock() {
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        locked => break locked,
                    }
                };
                let decided = locked.map_err(failed).and_then(|()| admit_held(&directory, AdmissionLock(lock), edges));
                // A subscriber that has gone drops its leases with the receiver.
                let _ = verdict.send(decided);
            };
            std::thread::Builder::new().name("cleat-admission".into()).spawn(wait).map_err(failed)?;
        }
        Err(std::fs::TryLockError::Error(error)) => return Err(failed(error)),
    }
    Ok(Some(delivered))
}

/// Admit all of `new` or none, holding the coordinator throughout.
fn admit_held(directory: &Path, _lock: AdmissionLock, new: Vec<Edge>) -> Verdict {
    let operation = || -> Result<Leases, Box<dyn std::error::Error>> {
        let mut edges = Vec::new();
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            if path.extension().is_none_or(|extension| extension != "lease") {
                continue;
            }
            let mut file = match OpenOptions::new().read(true).write(true).open(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            match file.try_lock() {
                Ok(()) => {
                    let _ = fs::remove_file(path);
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    let mut bytes = Vec::new();
                    file.read_to_end(&mut bytes)?;
                    edges.push(serde_json::from_slice::<Edge>(&bytes)?);
                }
                Err(e) => return Err(e.into()),
            }
        }
        let mut leases = Leases::new();
        for edge in new {
            if closes_cycle(&edges, &edge) {
                return Err("attachment cycle rejected before output or resize".into());
            }
            let path = directory.join(format!("{}.lease", uuid::Uuid::new_v4()));
            let mut lease = OutputLease { _file: OpenOptions::new().create_new(true).read(true).write(true).open(&path)?, path };
            serde_json::to_writer(&mut lease._file, &edge)?;
            lease._file.flush()?;
            // Shared locks permit readers on Windows too. The coordinator lock
            // prevents another admission observing the write before this lock.
            lease._file.lock_shared()?;
            leases.insert(edge.target.session.clone(), Some(lease));
            edges.push(edge);
        }
        Ok(leases)
    };
    operation().map_err(|error| format!("output admission: {error}"))
}

fn closes_cycle(edges: &[Edge], new: &Edge) -> bool {
    let mut pending = vec![&new.target];
    let mut visited = HashSet::new();
    while let Some(node) = pending.pop() {
        if node == &new.source {
            return true;
        }
        if visited.insert(node) {
            pending.extend(edges.iter().filter(|edge| &edge.source == node).map(|edge| &edge.target));
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_admission_creates_no_graph_lease_or_local_identity() {
        let root = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(root.path().join("absent"));
        let leases = Admission::default().admit(&OutputContext::Remote, &layout, &["missing"]).unwrap().unwrap();
        assert!(leases["missing"].is_none());
        assert!(!layout.root().exists());
    }

    fn admit_at(directory: &Path, edge: Edge) -> Verdict {
        request(directory, vec![edge]).unwrap().unwrap().recv().unwrap()
    }

    fn identity(daemon: &str, session: &str) -> SessionIdentity {
        SessionIdentity { runtime_root: PathBuf::from("/runtime"), daemon: daemon.into(), session: session.into() }
    }

    fn edge(source: &str, target: &str) -> Edge {
        Edge { source: identity("default", source), target: identity("default", target) }
    }

    #[test]
    fn leases_reject_self_and_transitive_cycles_and_release_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        assert!(admit_at(dir.path(), edge("a", "a")).is_err());
        let ab = admit_at(dir.path(), edge("a", "b")).unwrap();
        let bc = admit_at(dir.path(), edge("b", "c")).unwrap();
        assert!(admit_at(dir.path(), edge("c", "a")).is_err());
        // A duplicate subscription must not disappear when the first drops.
        let second_ab = admit_at(dir.path(), edge("a", "b")).unwrap();
        drop(ab);
        assert!(admit_at(dir.path(), edge("c", "a")).is_err());
        drop(second_ab);
        let ca = admit_at(dir.path(), edge("c", "a")).unwrap();
        drop((bc, ca));
    }

    #[test]
    fn separate_daemons_and_roots_do_not_alias_equal_session_names() {
        let dir = tempfile::tempdir().unwrap();
        let source = identity("one", "same");
        let target = identity("two", "same");
        let _lease = admit_at(dir.path(), Edge { source: source.clone(), target: target.clone() }).unwrap();
        assert!(admit_at(dir.path(), Edge { source: target.clone(), target: source }).is_err());
        let mut elsewhere = target.clone();
        elsewhere.runtime_root = PathBuf::from("/other-runtime");
        assert!(admit_at(dir.path(), Edge { source: target, target: elsewhere }).is_ok());
    }

    #[test]
    fn stale_unlocked_leases_are_reaped_even_if_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("dead.lease"), b"interrupted write").unwrap();
        assert!(admit_at(dir.path(), edge("a", "b")).is_ok());
        assert!(!dir.path().join("dead.lease").exists());
    }

    #[test]
    fn inherited_coordinator_handle_does_not_prolong_a_finished_admission() {
        let dir = tempfile::tempdir().unwrap();
        let file = File::create(dir.path().join("admission.lock")).unwrap();
        file.lock().unwrap();
        let lock = AdmissionLock(file);
        let _inherited = lock.0.try_clone().unwrap();
        drop(lock);
        assert!(File::create(dir.path().join("admission.lock")).unwrap().try_lock().is_ok());
    }

    // A held coordinator neither blocks the caller nor refuses: the verdict
    // comes when it is released, and a subscriber gone by then leaves no edge.
    #[test]
    fn a_held_coordinator_decides_when_released() {
        let dir = tempfile::tempdir().unwrap();
        let hold = || {
            let lock = File::create(dir.path().join("admission.lock")).unwrap();
            lock.lock().unwrap();
            AdmissionLock(lock)
        };
        let lock = hold();
        let ab = request(dir.path(), vec![edge("a", "b")]).unwrap().unwrap();
        assert!(matches!(ab.try_recv(), Err(mpsc::TryRecvError::Empty)));
        drop(lock);
        let ab = ab.recv().unwrap().unwrap();
        let lock = hold();
        let ba = request(dir.path(), vec![edge("b", "a")]).unwrap().unwrap();
        drop((ab, lock));
        assert!(ba.recv().unwrap().is_ok(), "the graph is read at the release, not at the request");
    }

    #[test]
    fn simultaneous_opposing_edges_admit_exactly_one() {
        let dir = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                barrier.wait();
                admit_at(dir.path(), edge("a", "b"))
            });
            let second = scope.spawn(|| {
                barrier.wait();
                admit_at(dir.path(), edge("b", "a"))
            });
            let first = first.join().unwrap();
            let second = second.join().unwrap();
            assert_ne!(first.is_ok(), second.is_ok());
        });
    }

    #[test]
    fn legacy_identity_stays_pinned_when_drain_publishes_a_sidecar_alias() {
        let dir = tempfile::tempdir().unwrap();
        let layout = RuntimeLayout::new(dir.path().to_owned());
        fs::create_dir_all(layout.session_dir("a")).unwrap();
        let legacy = SessionIdentity::new(&layout, "a").unwrap();
        fs::create_dir_all(dir.path().join("default@2/sessions/a")).unwrap();
        layout.set_current_generation(2).unwrap();
        let successor = SessionIdentity::new(&layout, "a").unwrap();
        assert_ne!(legacy, successor);
        assert_eq!(legacy.clone().canonical().unwrap(), legacy);
    }

    #[cfg(unix)]
    #[test]
    fn runtime_and_daemon_symlinks_have_one_identity() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("default@1")).unwrap();
        std::os::unix::fs::symlink("default@1", dir.path().join("default")).unwrap();
        std::os::unix::fs::symlink("default@1", dir.path().join("alias")).unwrap();
        let link = dir.path().join("root-alias");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        let source = SessionIdentity::new(&RuntimeLayout::new(dir.path().to_owned()), "a").unwrap();
        let target = SessionIdentity::new(&RuntimeLayout::new(link).with_daemon("alias".into()).unwrap(), "a").unwrap();
        assert_eq!(source, target);
        fs::create_dir(dir.path().join("default@2")).unwrap();
        let successor =
            SessionIdentity::new(&RuntimeLayout::new(dir.path().to_owned()).with_daemon("default@2".into()).unwrap(), "a").unwrap();
        assert_ne!(source, successor, "physical generations are distinct daemons");
    }
}

#[cfg(test)]
mod process_tests {
    use super::*;

    #[test]
    fn lease_owner_child() {
        let Some(directory) = std::env::var_os("CLEAT_TEST_LEASE_DIRECTORY") else { return };
        let directory = PathBuf::from(directory);
        let identity =
            |session: &str| SessionIdentity { runtime_root: directory.clone(), daemon: "default".into(), session: session.into() };
        let _lease =
            request(&directory, vec![Edge { source: identity("a"), target: identity("b") }]).unwrap().unwrap().recv().unwrap().unwrap();
        fs::write(directory.join("ready"), b"ready").unwrap();
        loop {
            std::thread::park_timeout(std::time::Duration::from_secs(1));
        }
    }

    #[test]
    fn killed_daemon_owner_cannot_leave_a_blocking_edge() {
        let directory = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "output_admission::process_tests::lease_owner_child"])
            .env("CLEAT_TEST_LEASE_DIRECTORY", directory.path())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !directory.path().join("ready").exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let ready = directory.path().join("ready").exists();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(ready, "lease owner did not become ready");
        let identity = |session: &str| SessionIdentity {
            runtime_root: directory.path().to_owned(),
            daemon: "default".into(),
            session: session.into(),
        };
        assert!(request(directory.path(), vec![Edge { source: identity("b"), target: identity("a") }])
            .unwrap()
            .unwrap()
            .recv()
            .unwrap()
            .is_ok());
    }
}
