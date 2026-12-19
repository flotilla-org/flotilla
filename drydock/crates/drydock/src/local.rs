//! Local daemon startup and private directories shared by CLI and daemon.
use crate::api::ProviderApi;
use crate::client::Client;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

pub fn companion(name: &str, override_var: &str) -> Result<PathBuf, String> {
    companion_beside(name, override_var, std::env::current_exe)
}

/// [`companion`] for a process whose executable `current_exe` names.
pub fn companion_beside(name: &str, override_var: &str, current_exe: impl FnOnce() -> std::io::Result<PathBuf>) -> Result<PathBuf, String> {
    // The file's name carries the platform's suffix: `drydock-host.exe` on Windows.
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    rigging_process::resolve_sibling_binary(&file, override_var, &rigging_process::ProcessEnvVars, current_exe, |p| p.is_file())
}
/// Puts this process in a job that ends every process in it when its last
/// handle closes, which is when this process ends, however it ends. The
/// processes it starts join the job, so drydockd's hosts end with it, as
/// Linux's parent-death signal ends them there; a new drydockd then finds
/// their pipes free. Hyper-V VMs run in HCS's worker processes, not in the
/// job, so they outlive the host and the next one adopts them.
#[cfg(windows)]
pub fn children_end_with_this_process() -> std::io::Result<()> {
    use windows_sys::Win32::System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        },
        Threading::GetCurrentProcess,
    };
    // SAFETY: an unnamed job with default security; its handle is never
    // closed, so the job lasts exactly as long as this process.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a zeroed limit structure is valid; only the flag is set.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
    // SAFETY: `limits` is the structure this information class names, of its own size.
    if unsafe { SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the pseudo-handle of this process, and the job made above.
    if unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
/// Create `path`, and refuse one that is not private to this user. Windows
/// has no mode bits or owner uid to check: there the directory is only
/// created, and the API's pipe, which only this account can open, protects it.
pub fn private_dir(path: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path).map_err(|e| e.to_string())?;
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_dir() || !private(&meta) {
        return Err("directory must be private and owned by this user".into());
    }
    Ok(())
}
/// Whether this user owns the entry and nobody else may use it. Always so on
/// Windows, which has neither to check; see [`private_dir`].
#[cfg(unix)]
pub(crate) fn private(meta: &std::fs::Metadata) -> bool {
    meta.mode() & 0o077 == 0 && meta.uid() == rustix::process::geteuid().as_raw()
}
#[cfg(not(unix))]
pub(crate) fn private(_: &std::fs::Metadata) -> bool {
    true
}
/// The Windows named pipe for `directory`, with `suffix` after its digest:
/// `\\.\pipe\drydock-<first 16 hex digits of the path's SHA-256><suffix>`,
/// so two drydockd instances' pipes never collide.
pub fn pipe_name(directory: &Path, suffix: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(directory.as_os_str().as_encoded_bytes()));
    PathBuf::from(format!(r"\\.\pipe\drydock-{}{suffix}", &digest[..16]))
}
/// The Local Endpoint `name` in `directory`: the socket `<name>.sock` there,
/// or on Windows the pipe [`pipe_name`] gives it.
pub fn endpoint(directory: &Path, name: &str) -> PathBuf {
    if cfg!(unix) { directory.join(format!("{name}.sock")) } else { pipe_name(directory, &format!("-{name}")) }
}
/// Where drydockd serves its API for `socket`: the socket itself, or on
/// Windows the pipe [`pipe_name`] gives its run directory.
pub fn api_endpoint(socket: &Path) -> PathBuf {
    if cfg!(unix) { socket.to_owned() } else { pipe_name(socket.parent().unwrap_or(Path::new("")), "") }
}
/// drydockd's own lock. It doesn't end in `.lock`, so no socket's server lock
/// (`<socket>.lock`, taken by the server at bind) can be the same file.
pub const DAEMON_LOCK: &str = ".daemon-lock";
/// Append lock suffixes: replacing an extension aliases distinct socket overrides.
pub fn socket_lock_path(socket: &Path, suffix: &str) -> PathBuf {
    let mut path = socket.as_os_str().to_os_string();
    path.push(suffix);
    PathBuf::from(path)
}
/// Options for a file of this user's alone, never opened through a link:
/// on Unix, mode 0600 if made, `O_NOFOLLOW`, and `O_NONBLOCK` against a
/// FIFO (a regular file's reads and writes ignore it). On Windows,
/// `FILE_FLAG_OPEN_REPARSE_POINT` opens a symlink or junction itself, which
/// is no regular file, rather than its target; the file is private by its
/// directory (see [`private_dir`]).
pub(crate) fn private_file() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
}
pub fn lock(path: &Path) -> Result<std::fs::File, String> {
    let f = private_file().read(true).write(true).create(true).truncate(false).open(path).map_err(|e| e.to_string())?;
    let meta = f.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || !private(&meta) {
        return Err("unsafe lock file".into());
    }
    Ok(f)
}
/// Keep the previous run's diagnostics, replacing any older backup. Called
/// under the startup lock only after refusing a live endpoint.
fn rotate_log(path: &Path) -> Result<std::fs::File, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() || !private(&meta) {
                return Err("unsafe daemon log".into());
            }
            let mut previous = path.as_os_str().to_os_string();
            previous.push(".1");
            std::fs::rename(path, PathBuf::from(previous)).map_err(|e| e.to_string())?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    private_file().write(true).create_new(true).open(path).map_err(|e| e.to_string())
}
/// Serialize startup, recheck under the lock, and detach only a ready daemon.
/// Reusing an existing daemon never reads the client-side config file.
pub async fn connect(config: &Path, socket: &Path) -> Result<Client, String> {
    let endpoint = api_endpoint(socket);
    let client = Client::local(&endpoint).map_err(|e| e.to_string())?;
    if client.hello().await.is_ok() {
        return Ok(client);
    }
    let parent = socket.parent().ok_or("socket needs a parent")?;
    private_dir(parent)?;
    let startup = lock(&socket_lock_path(socket, ".startup.lock"))?;
    // Nonblocking lock attempts keep other Tokio tasks and concurrent clients live.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        match startup.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {
                if tokio::time::Instant::now() >= deadline {
                    return Err("daemon startup lock timed out".into());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    if client.hello().await.is_ok() {
        return Ok(client);
    }
    // Never replace a live but incompatible/unhealthy endpoint.
    if rigging_stream::local::connect(&endpoint).await.is_ok() {
        return Err("daemon socket is live but does not serve a compatible API".into());
    }
    let log = rotate_log(&parent.join("drydock.log"))?;
    let daemon = companion("drydockd", "DRYDOCK_DAEMON_BIN")?;
    let mut command = tokio::process::Command::new(daemon);
    command.arg("--config").arg(config).arg("--socket").arg(socket).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    #[cfg(unix)]
    command.process_group(0);
    // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP: a hidden console of its own
    // (its hosts share it), and no Ctrl-C from the client's.
    #[cfg(windows)]
    command.creation_flags(0x0800_0000 | 0x0000_0200);
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    loop {
        if client.hello().await.is_ok() {
            // Child drop must leave the daemon alive after the client exits.
            return Ok(client);
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!("daemon exited ({status}); see {}", parent.join("drydock.log").display()));
        }
        if tokio::time::Instant::now() >= deadline {
            let _ = child.kill().await;
            return Err("daemon startup timed out; see drydock.log".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Each run directory has pipes of its own; a suffix names one of them.
    #[test]
    fn pipe_names_follow_the_run_directory() {
        let first = pipe_name(Path::new("/run/a"), "");
        assert!(
            first
                .to_str()
                .unwrap()
                .strip_prefix(r"\\.\pipe\drydock-")
                .is_some_and(|d| d.len() == 16 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        );
        assert_ne!(first, pipe_name(Path::new("/run/b"), ""));
        assert_eq!(pipe_name(Path::new("/run/a"), "-host-rust"), PathBuf::from(format!("{}-host-rust", first.display())));
    }
    // Distinct socket overrides must be independently ownable, even when only
    // their extensions differ. Check real OS lock admission, not a path string.
    #[test]
    fn socket_overrides_do_not_alias_lifecycle_locks() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock(&socket_lock_path(&dir.path().join("daemon.sock"), DAEMON_LOCK)).unwrap();
        first.try_lock().unwrap();
        // The server's lock is `<socket>.lock`, so these sockets' servers must lock other files.
        for name in ["daemon.other", "daemon.lock", "daemon.sock.daemon", "daemon.sock.daemon-"] {
            let other = lock(&socket_lock_path(&dir.path().join(name), ".lock")).unwrap();
            assert!(other.try_lock().is_ok(), "socket {name} aliases another daemon's lock");
        }
    }
    // A competing startup lease must time out without spawning or changing the
    // incumbent's ownership. A paused clock exercises the real 30-second policy.
    #[tokio::test(start_paused = true)]
    async fn startup_lock_timeout_preserves_incumbent() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        private_dir(&run).unwrap();
        let socket = run.join("drydock.sock");
        let incumbent = lock(&socket_lock_path(&socket, ".startup.lock")).unwrap();
        incumbent.try_lock().unwrap();
        let started = tokio::time::Instant::now();
        let error = connect(&dir.path().join("not-read.toml"), &socket).await.err().unwrap();
        assert_eq!(error, "daemon startup lock timed out");
        assert!(started.elapsed() >= Duration::from_secs(30));
        assert!(!run.join("drydock.log").exists());
        let contender = lock(&socket_lock_path(&socket, ".startup.lock")).unwrap();
        assert!(matches!(contender.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        // Not a drop: a process another test is starting holds a copy of the
        // incumbent's file until it execs, and the lock with it.
        incumbent.unlock().unwrap();
        contender.try_lock().unwrap();
    }
    // Restart rotation preserves the previous run, starts a fresh log and
    // replaces the older backup; unsafe symlinks never cause target truncation.
    #[test]
    fn daemon_logs_rotate_on_restart_and_refuse_symlinks() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drydock.log");
        for text in ["first run", "second run"] {
            let mut log = rotate_log(&path).unwrap();
            assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
            log.write_all(text.as_bytes()).unwrap();
        }
        let _log = rotate_log(&path).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("drydock.log.1")).unwrap(), "second run");
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        // A symlinked log is refused. Making one takes a privilege on Windows.
        #[cfg(unix)]
        {
            let target = dir.path().join("target");
            std::fs::write(&target, "preserve").unwrap();
            std::fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&target, &path).unwrap();
            assert!(rotate_log(&path).is_err());
            assert_eq!(std::fs::read_to_string(target).unwrap(), "preserve");
        }
    }
}
