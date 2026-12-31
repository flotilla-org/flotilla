//! Long-lived services, kept under names the client chooses. A service writes
//! its output straight to a file and is found again through a record on
//! disk, so it never depends on the agent process that started it.
use crate::{AgentError, ErrorKind, ExitStatus, Service, ServiceInfo, ServiceOutput, ServiceState, events::Event};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

/// A log is rotated once it passes this size, keeping one previous file.
pub(crate) const LOG_LIMIT: u64 = 64 * 1024 * 1024;
const ROTATE_EVERY: Duration = Duration::from_secs(1);
pub(crate) const DEFAULT_GRACE: Duration = Duration::from_secs(10);
pub(crate) const MAX_GRACE: Duration = Duration::from_secs(60);
/// Longer than this after SIGKILL, the process is stuck in the kernel.
const KILL_WAIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(20);

#[derive(Serialize, Deserialize)]
struct Record {
    service: Service,
    pid: u32,
    /// The process's start time, which a reused PID does not share.
    started: u64,
}
/// What this agent process knows of a service process's exit.
enum Exit {
    /// Its child, whose status is not recorded yet: it may have ended, but it
    /// is reported as running until how it ended is known.
    /// The waiter closes the channel once it has recorded the status.
    Awaited(tokio::sync::watch::Receiver<()>),
    /// Seen, with the status when the process was this one's child.
    Seen(Option<ExitStatus>),
}
/// A running process as the kernel reports it.
struct Live {
    started: u64,
    group: i32,
}

pub(crate) struct Services {
    dir: PathBuf,
    /// Where records are kept first, if there is space the services can't
    /// fill. It may be gone after a reboot, so `dir` has them too.
    pub(crate) reserved: Option<PathBuf>,
    events: Arc<crate::events::Events>,
    /// Starts, stops and rotations of one name never interleave.
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Exits this agent process awaits or saw, by PID.
    exits: Arc<Mutex<HashMap<u32, Exit>>>,
    pub(crate) inherited: crate::caller::Inherited,
}
impl Services {
    pub(crate) fn new(dir: PathBuf, events: Arc<crate::events::Events>) -> Self {
        Self { dir, reserved: None, events, locks: Mutex::default(), exits: Arc::default(), inherited: None }
    }
    fn lock(&self, name: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.locks.lock().unwrap().entry(name.to_owned()).or_default().clone()
    }
    /// Whether a service can start all the same: the disk is full, and its
    /// record has reserved space.
    fn spared(&self, error: &io::Error) -> bool {
        self.reserved.is_some()
            && matches!(error.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::NotFound)
    }
    /// Where a record is kept, the copy to believe first.
    fn records(&self, name: &str) -> Vec<PathBuf> {
        self.reserved.iter().chain([&self.dir]).map(|dir| dir.join(format!("{name}.json"))).collect()
    }
    /// Write every copy that can be written; one is enough. A copy that can't
    /// be written goes, for it is of an earlier service.
    fn write_record(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        if let Some(reserved) = &self.reserved {
            // Without it, the copy there is one that can't be written.
            let _ = crate::socket::private_directory(reserved);
        }
        let (mut written, mut failure) = (false, None);
        for path in self.records(name) {
            match crate::durable::replace(&path, bytes, 0o600) {
                Ok(()) => written = true,
                Err(error) => {
                    tracing::warn!(%error, service = name, path = %path.display(), "a service record was not written");
                    let _ = std::fs::remove_file(&path);
                    failure = Some(error);
                }
            }
        }
        if written { Ok(()) } else { Err(failure.expect("a record has a place")) }
    }
    fn log_path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.log"))
    }
    fn record(&self, name: &str) -> Result<Option<Record>, AgentError> {
        read_record(&self.records(name), name)
    }
    fn running(record: &Record) -> bool {
        live(record.pid).is_some_and(|live| live.started == record.started)
    }
    fn info(&self, name: &str, record: &Record) -> ServiceInfo {
        let state = match self.exits.lock().unwrap().get(&record.pid) {
            Some(Exit::Seen(status)) => ServiceState::Exited { status: *status },
            Some(Exit::Awaited(_)) => ServiceState::Running,
            None if Self::running(record) => ServiceState::Running,
            None => ServiceState::Exited { status: None },
        };
        // There is none when the disk had no room for it.
        let log = (record.service.output == ServiceOutput::File).then(|| self.log_path(name)).filter(|log| log.exists());
        ServiceInfo { name: name.to_owned(), pid: record.pid, service: record.service.clone(), state, log }
    }
    /// Wait until an exit that has happened is recorded, so what follows does
    /// not take the ended service for a running one.
    async fn settled(&self, record: &Record) {
        let mut recorded = match self.exits.lock().unwrap().get(&record.pid) {
            Some(Exit::Awaited(recorded)) if !Self::running(record) => recorded.clone(),
            _ => return,
        };
        // Nothing is ever sent: this ends when the waiter closes the channel.
        let _ = recorded.changed().await;
    }
    pub(crate) fn get(&self, name: &str) -> Result<ServiceInfo, AgentError> {
        check_name(name)?;
        let record =
            self.record(name)?.ok_or_else(|| AgentError::new("service.find", name, ErrorKind::NotFound, "no service with this name"))?;
        Ok(self.info(name, &record))
    }
    pub(crate) fn list(&self) -> Result<Vec<ServiceInfo>, AgentError> {
        let mut names = std::collections::BTreeSet::new();
        let (mut read, mut failure) = (false, None);
        for dir in self.reserved.iter().chain([&self.dir]) {
            let entries = match std::fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    tracing::warn!(%error, directory = %dir.display(), "service records were not listed");
                    failure = Some(AgentError::io("service.list", dir.display(), error));
                    continue;
                }
            };
            read = true;
            names.extend(
                entries
                    .filter_map(|entry| entry.ok()?.file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
                    .filter(|name| check_name(name).is_ok()),
            );
        }
        if let Some(failure) = failure.filter(|_| !read) {
            return Err(failure);
        }
        Ok(names.iter().filter_map(|name| Some(self.info(name, &self.record(name).ok()??))).collect())
    }
    /// Start the service unless it already runs from the same request.
    /// Returns its status and whether it was started.
    pub(crate) async fn put(
        &self,
        name: &str,
        service: Service,
        environment: BTreeMap<String, String>,
    ) -> Result<(ServiceInfo, bool), AgentError> {
        const OP: &str = "service.start";
        check_name(name)?;
        let lock = self.lock(name);
        let _held = lock.lock().await;
        let previous = self.record(name)?;
        if let Some(record) = &previous {
            self.settled(record).await;
        }
        if let Some(record) = &previous
            && self.info(name, record).state == ServiceState::Running
        {
            if record.service != service {
                return Err(AgentError::new(OP, name, ErrorKind::Conflict, "a service with this name runs from a different request"));
            }
            return Ok((self.info(name, record), false));
        }
        if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
            return Err(AgentError::new(OP, name, ErrorKind::Unsupported, "services are not built for this platform yet"));
        }
        if service.program.is_empty() {
            return Err(AgentError::new("service.program", name, ErrorKind::InvalidInput, "a service needs a program"));
        }
        if service.environment.iter().any(|(k, v)| k.is_empty() || k.contains(['=', '\0']) || v.contains('\0')) {
            return Err(AgentError::new("service.environment", name, ErrorKind::InvalidInput, "invalid service environment"));
        }
        if let Some(cwd) = &service.cwd
            && !std::fs::metadata(cwd).map_err(|e| AgentError::io("service.cwd", cwd.display(), e))?.is_dir()
        {
            return Err(AgentError::new("service.cwd", cwd.display(), ErrorKind::NotADirectory, "working directory is not a directory"));
        }
        if let Err(error) = crate::socket::private_directory(&self.dir)
            && !self.spared(&error)
        {
            return Err(AgentError::io(OP, name, error));
        }
        let (stdout, stderr) = match service.output {
            ServiceOutput::File => {
                let log = self.log_path(name);
                // An empty log, as a start that failed to spawn leaves, never
                // replaces the previous one.
                // Full, a stand-in disk takes no new file, as a real one may not.
                let room = crate::disk::Room::at(&log).take(1);
                let kept = match std::fs::symlink_metadata(&log) {
                    Ok(metadata) if metadata.len() > 0 => std::fs::rename(&log, rotated(&log)),
                    Ok(_) => std::fs::remove_file(&log),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                    Err(error) => Err(error),
                };
                kept.map_err(|e| AgentError::io(OP, log.display(), e))?;
                let opened = room.and_then(|()| {
                    std::fs::OpenOptions::new().append(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&log)
                });
                match opened {
                    Ok(file) => {
                        let copy = file.try_clone().map_err(|e| AgentError::io(OP, log.display(), e))?;
                        (Stdio::from(file), Stdio::from(copy))
                    }
                    Err(error) if self.spared(&error) => {
                        tracing::warn!(%error, service = name, "no room for a service's log; its output is discarded");
                        (Stdio::null(), Stdio::null())
                    }
                    Err(error) => return Err(AgentError::io(OP, log.display(), error)),
                }
            }
            ServiceOutput::Discard => (Stdio::null(), Stdio::null()),
        };
        let mut command = tokio::process::Command::new(&service.program);
        command.args(&service.args).envs(environment).envs(&service.environment).stdin(Stdio::null()).stdout(stdout).stderr(stderr);
        if let Some(cwd) = &service.cwd {
            command.current_dir(cwd);
        }
        let login = crate::caller::lookup(service.user).await.map_err(|e| AgentError::io(OP, &service.program, e))?;
        crate::caller::confine(&mut command, service.user, login, &self.inherited).map_err(|e| AgentError::io(OP, &service.program, e))?;
        command.process_group(0).kill_on_drop(false);
        let mut child = command.spawn().map_err(|e| AgentError::io(OP, &service.program, e))?;
        let Some(pid) = child.id() else {
            return Err(AgentError::io(OP, name, io::Error::other("the started service was reaped before its PID was read")));
        };
        // Awaited before the record can be read, so no reader finds the service
        // ended without a status.
        let (recording, recorded) = tokio::sync::watch::channel(());
        self.exits.lock().unwrap().insert(pid, Exit::Awaited(recorded));
        // A service that has already exited has no start time: recorded as 0,
        // no live process matches it.
        let record = Record { service, pid, started: live(pid).map_or(0, |live| live.started) };
        let written = serde_json::to_vec(&record).map_err(io::Error::other).and_then(|bytes| self.write_record(name, &bytes));
        if let Err(error) = written {
            // Unrecorded, it could never be found or stopped again.
            let _ = rustix::process::Pid::from_raw(pid as i32)
                .map(|group| rustix::process::kill_process_group(group, rustix::process::Signal::KILL));
            self.exits.lock().unwrap().remove(&pid);
            tokio::spawn(async move { child.wait().await });
            return Err(AgentError::io(OP, name, error));
        }
        if let Some(previous) = previous.filter(|previous| previous.pid != pid) {
            self.exits.lock().unwrap().remove(&previous.pid);
        }
        let (exits, events, name_owned) = (self.exits.clone(), self.events.clone(), name.to_owned());
        tokio::spawn(async move {
            let status = match child.wait().await {
                Ok(status) => {
                    use std::os::unix::process::ExitStatusExt;
                    Some(ExitStatus { code: status.code(), signal: status.signal(), timed_out: false })
                }
                Err(error) => {
                    tracing::warn!(%error, service = %name_owned, "service wait failed");
                    None
                }
            };
            exits.lock().unwrap().insert(pid, Exit::Seen(status));
            drop(recording);
            events.push(Event::ServiceExited { name: name_owned, pid, status });
        });
        Ok((self.info(name, &record), true))
    }
    /// Stop the service's process group, SIGTERM then SIGKILL after `grace`,
    /// and forget its record. The log stays.
    pub(crate) async fn remove(&self, name: &str, grace: Duration) -> Result<ServiceInfo, AgentError> {
        check_name(name)?;
        let lock = self.lock(name);
        let _held = lock.lock().await;
        let record =
            self.record(name)?.ok_or_else(|| AgentError::new("service.find", name, ErrorKind::NotFound, "no service with this name"))?;
        for (signal, wait) in [(rustix::process::Signal::TERM, grace), (rustix::process::Signal::KILL, KILL_WAIT)] {
            let deadline = tokio::time::Instant::now() + wait;
            if !self.signal(&record, signal) {
                break;
            }
            while self.info(name, &record).state == ServiceState::Running {
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
                tokio::time::sleep(POLL).await;
            }
        }
        self.settled(&record).await;
        let info = self.info(name, &record);
        if info.state == ServiceState::Running {
            return Err(AgentError::new("service.stop", name, ErrorKind::TimedOut, "the service outlived SIGKILL"));
        }
        let mut failure = None;
        for path in self.records(name) {
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => failure = Some(AgentError::io("service.stop", name, error)),
                _ => {}
            }
        }
        // One that can't be read either is no record.
        if let Some(failure) = failure
            && let Ok(Some(_)) = self.record(name)
        {
            return Err(failure);
        }
        self.exits.lock().unwrap().remove(&record.pid);
        Ok(info)
    }
    /// Signal the group the service leads, checked just before, so a reused
    /// PID is never signalled. False when it no longer runs.
    fn signal(&self, record: &Record, signal: rustix::process::Signal) -> bool {
        let Some(live) = live(record.pid).filter(|live| live.started == record.started && live.group == record.pid as i32) else {
            return false;
        };
        let Some(group) = rustix::process::Pid::from_raw(live.group) else { return false };
        rustix::process::kill_process_group(group, signal).is_ok()
    }
    /// Watch the services an earlier agent process started, so their exits
    /// are still announced, without a status.
    pub(crate) fn adopt(&self) {
        // Copies a rotation left behind when an agent died during it.
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with(".tmp") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let Ok(services) = self.list() else { return };
        for info in services.into_iter().filter(|info| info.state == ServiceState::Running) {
            #[cfg(target_os = "linux")]
            {
                let Some(pid) = rustix::process::Pid::from_raw(info.pid as i32) else { continue };
                let Ok(pidfd) = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()) else { continue };
                // The PID might have been reused between the check and the open.
                if !self.record(&info.name).ok().flatten().is_some_and(|record| Self::running(&record)) {
                    continue;
                }
                // Deprecated only for descriptors a caller might close early;
                // the AsyncFd owns this one (as in process.rs).
                #[allow(deprecated)]
                let Ok(pidfd) = tokio::io::unix::AsyncFd::with_interest(pidfd, tokio::io::Interest::READABLE) else { continue };
                let (exits, events, record) = (self.exits.clone(), self.events.clone(), self.records(&info.name));
                tokio::spawn(async move {
                    let _ = pidfd.readable().await;
                    // A service already stopped and forgotten, or started again,
                    // leaves nothing to record.
                    let current = read_record(&record, &info.name).ok().flatten();
                    if current.is_some_and(|current| current.pid == info.pid) {
                        exits.lock().unwrap().insert(info.pid, Exit::Seen(None));
                    }
                    events.push(Event::ServiceExited { name: info.name, pid: info.pid, status: None });
                });
            }
            #[cfg(not(target_os = "linux"))]
            let _ = info;
        }
    }
    /// Rotate every log past [`LOG_LIMIT`], for as long as the agent runs.
    /// The per-name lock keeps a start from replacing the log mid-rotation.
    pub(crate) async fn rotate_logs(self: Arc<Self>) {
        loop {
            tokio::time::sleep(ROTATE_EVERY).await;
            let services = self.clone();
            let due = tokio::task::spawn_blocking(move || {
                let entries = std::fs::read_dir(&services.dir).into_iter().flatten().flatten();
                let logs = entries.filter_map(|entry| Some((entry.file_name().to_str()?.strip_suffix(".log")?.to_owned(), entry.path())));
                logs.filter(|(name, log)| check_name(name).is_ok() && full(log)).collect::<Vec<_>>()
            });
            for (name, log) in due.await.unwrap_or_default() {
                let lock = self.lock(&name);
                let _held = lock.lock().await;
                // A start may have replaced the log while this waited for the lock.
                let rotated = tokio::task::spawn_blocking(move || if full(&log) { rotate(&log) } else { Ok(()) }).await;
                if let Ok(Err(error)) = rotated {
                    tracing::warn!(%error, service = %name, "service log rotation failed");
                }
            }
        }
    }
}
/// The first readable record at `paths`.
fn read_record(paths: &[PathBuf], name: &str) -> Result<Option<Record>, AgentError> {
    let mut failure = None;
    for path in paths {
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(record) => return Ok(Some(record)),
                // Records are replaced atomically, so this is damage from outside.
                // Read as absent, the next start replaces it.
                Err(error) => tracing::warn!(%error, service = name, "ignoring an unreadable service record"),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => failure = Some(AgentError::io("service.record", name, error)),
        }
    }
    failure.map_or(Ok(None), Err)
}
fn full(log: &Path) -> bool {
    std::fs::metadata(log).is_ok_and(|m| m.len() > LOG_LIMIT)
}
fn rotated(log: &Path) -> PathBuf {
    let mut name = log.as_os_str().to_owned();
    name.push(".1");
    name.into()
}
/// The service holds the log open for appending, so it is copied aside and
/// emptied in place; bytes written between the two are lost.
fn rotate(log: &Path) -> io::Result<()> {
    let previous = rotated(log);
    let parent = log.parent().unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let mut source = std::fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOFOLLOW).open(log)?;
    io::copy(&mut source, temporary.as_file_mut())?;
    temporary.persist(&previous).map_err(|e| e.error)?;
    source.set_len(0)
}
fn check_name(name: &str) -> Result<(), AgentError> {
    let valid = (1..=64).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    if !valid {
        return Err(AgentError::new(
            "service.name",
            name,
            ErrorKind::InvalidInput,
            "a service name is 1 to 64 letters, digits, '_', '.' or '-', starting with a letter or digit",
        ));
    }
    Ok(())
}
/// A process that has not exited, with its start time and process group.
#[cfg(target_os = "linux")]
fn live(pid: u32) -> Option<Live> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name may hold spaces and parentheses; it ends at the last ')'.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    if matches!(fields.first(), Some(&"Z" | &"X" | &"x")) {
        return None;
    }
    Some(Live { group: fields.get(2)?.parse().ok()?, started: fields.get(19)?.parse().ok()? })
}
#[cfg(target_os = "macos")]
fn live(pid: u32) -> Option<Live> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer is one proc_bsdinfo of `size` bytes.
    let read = unsafe { libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if read != size || info.pbi_status == libc::SZOMB {
        return None;
    }
    Some(Live { group: info.pbi_pgid as i32, started: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec })
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn live(_: u32) -> Option<Live> {
    None
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    // A service that has ended is reported as exited only once its status is
    // known, and a start or stop that finds it ended waits for that status
    // instead of taking it for running. The test's one thread runs the waiter
    // too, so between awaits an ended service stays unrecorded.
    #[tokio::test]
    async fn an_ended_service_is_never_reported_without_its_status() {
        let dir = tempfile::tempdir().unwrap();
        let services = Services::new(dir.path().join("services"), Arc::new(crate::events::Events::new("test".into())));
        let service = Service { program: "/bin/sh".into(), args: vec!["-c".into(), "exit 3".into()], ..Service::default() };
        let ended = |pid: u32| {
            while live(pid).is_some() {
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let (first, _) = services.put("once", service.clone(), BTreeMap::new()).await.unwrap();
        ended(first.pid);
        assert_eq!(services.get("once").unwrap().state, ServiceState::Running);
        let (second, started) = services.put("once", service, BTreeMap::new()).await.unwrap();
        assert!(started, "an ended service is started again");
        ended(second.pid);
        let stopped = services.remove("once", DEFAULT_GRACE).await.unwrap();
        assert_eq!(stopped.state, ServiceState::Exited { status: Some(ExitStatus { code: Some(3), signal: None, timed_out: false }) });
    }
}
