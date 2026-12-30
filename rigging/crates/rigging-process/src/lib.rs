//! Generic command execution and host probes shared by programs and test doubles.
//! This crate owns process supervision, channel labels, environment variables,
//! bounded filesystem probes, scan caching, free-space measurement and what the
//! system says about another running process. Consumer
//! policy is injected through `CommandGuard`; no project-specific scripts run here.

/// Grace allowed for Unix SIGTERM cleanup before timeout escalation to SIGKILL.
#[cfg(unix)]
pub const COMMAND_TERMINATION_GRACE: Duration = Duration::from_secs(5);
/// Maximum time to drain inherited pipes after the command leader has exited.
pub const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(windows)]
mod account;
pub mod atomic_write;
pub mod available_space;
pub mod busy;
#[cfg(any(unix, windows))]
pub mod helper;
pub mod lines;
pub mod probe;
pub mod rewrite;
pub mod running;
pub mod scan_cache;
pub mod sibling;
#[cfg(windows)]
pub use account::{current_user_sid, owner_sid};
pub use lines::CommandLines;
pub use rewrite::{CommandAttempt, CommandRewrite, RefusableCall};
pub use sibling::resolve_sibling_binary;

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    time::Duration,
};

use async_trait::async_trait;
use tracing::Instrument;

use atomic_write::{Durability, write_atomic_async};

/// Identifies the logical channel an interaction belongs to.
/// Within a replay round, interactions on the same channel are FIFO-ordered,
/// while different channels can be consumed in any order.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChannelLabel {
    /// Use the default label rather than an explicit one; the interaction is still recorded for replay.
    Default,
    Command(String),
    /// A channel supplied by a consumer (namespace, label).
    Extra(String, String),
    Http(String),
}

impl ChannelLabel {
    /// Extract host from a URL via simple string parsing.
    /// "https://api.example.com/v1/foo" → "api.example.com"
    pub fn http_from_url(url: &str) -> Self {
        let host = url.split("://").nth(1).unwrap_or(url).split('/').next().unwrap_or(url).split(':').next().unwrap_or(url).to_string();
        ChannelLabel::Http(host)
    }
}

/// Request-side data passed to channel labeling strategies.
pub enum ChannelRequest<'a> {
    Command { cmd: &'a str, args: &'a [&'a str] },
    Extra { namespace: &'a str, key: &'a str },
    Http { method: &'a str, url: &'a str },
}

pub trait ChannelLabeler {
    fn label_for(&self, request: &ChannelRequest) -> ChannelLabel;
}

pub struct DefaultLabeler;
impl ChannelLabeler for DefaultLabeler {
    fn label_for(&self, request: &ChannelRequest) -> ChannelLabel {
        match request {
            ChannelRequest::Command { cmd, args } => match args.first() {
                Some(sub) if !sub.is_empty() => ChannelLabel::Command(format!("{} {}", cmd, sub)),
                _ => ChannelLabel::Command(cmd.to_string()),
            },
            ChannelRequest::Extra { namespace, key } => ChannelLabel::Extra(namespace.to_string(), key.to_string()),
            ChannelRequest::Http { url, .. } => ChannelLabel::http_from_url(url),
        }
    }
}

pub struct TaskId(pub &'static str);
impl ChannelLabeler for TaskId {
    fn label_for(&self, request: &ChannelRequest) -> ChannelLabel {
        match request {
            ChannelRequest::Command { .. } => ChannelLabel::Command(self.0.into()),
            ChannelRequest::Extra { namespace, .. } => ChannelLabel::Extra(namespace.to_string(), self.0.into()),
            ChannelRequest::Http { .. } => ChannelLabel::Http(self.0.into()),
        }
    }
}

#[doc(hidden)]
pub const REPLAY_LABELS_ENABLED: bool = true;
#[inline]
pub fn default_channel_label() -> ChannelLabel {
    ChannelLabel::Default
}

#[inline]
pub fn command_channel_label(cmd: &str, args: &[&str]) -> ChannelLabel {
    command_channel_label_with::<REPLAY_LABELS_ENABLED, _>(cmd, args, &DefaultLabeler)
}

#[inline]
pub fn command_channel_label_with<const ENABLED: bool, L: ChannelLabeler + ?Sized>(cmd: &str, args: &[&str], labeler: &L) -> ChannelLabel {
    if ENABLED {
        let request = ChannelRequest::Command { cmd, args };
        labeler.label_for(&request)
    } else {
        default_channel_label()
    }
}

#[inline]
pub fn http_channel_label(method: &str, url: &str) -> ChannelLabel {
    http_channel_label_with::<REPLAY_LABELS_ENABLED, _>(method, url, &DefaultLabeler)
}

#[inline]
pub fn http_channel_label_with<const ENABLED: bool, L: ChannelLabeler + ?Sized>(method: &str, url: &str, labeler: &L) -> ChannelLabel {
    if ENABLED {
        let request = ChannelRequest::Http { method, url };
        labeler.label_for(&request)
    } else {
        default_channel_label()
    }
}

/// Raw output from a command, preserving stdout/stderr regardless of exit status.
pub struct CommandOutput {
    pub stdout: String,
    pub stderr: String,
    /// Numeric exit status, or None when the process terminated without a code.
    pub exit_code: Option<i32>,
}

impl CommandOutput {
    pub fn success(&self) -> bool {
        self.exit_code == Some(0)
    }

    /// Whether the command ran to its own end: neither killed by a signal, nor, by a shell's
    /// convention, reporting a death by one or a lost connection.
    pub fn ran_to_its_end(&self) -> bool {
        self.exit_code.is_some_and(|code| (0..=128).contains(&code))
    }

    /// Its stdout if it succeeded; otherwise an error that names `command`, how it ended and
    /// what it said: its stderr, or its stdout where that is empty.
    pub fn into_result(self, command: &str) -> Result<String, String> {
        if self.success() {
            return Ok(self.stdout);
        }
        let ended = self.exit_code.map_or_else(|| "was killed by a signal".to_owned(), |code| format!("exited with code {code}"));
        let said = [&self.stderr, &self.stdout].into_iter().map(|said| said.trim()).find(|said| !said.is_empty());
        Err(format!("`{command}` {ended}: {}", said.unwrap_or("it wrote nothing")))
    }
}

/// Handle to a supervised long-lived command spawned by a [`CommandRunner`].
#[async_trait]
pub trait CommandProcess: Send + Sync {
    /// Return the exit status when the command has exited, without waiting.
    fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>, String>;

    /// Request termination of the command.
    async fn kill(&mut self) -> Result<(), String>;

    /// Wait for the command to exit.
    async fn wait(&mut self) -> Result<std::process::ExitStatus, String>;
}

#[async_trait]
pub trait CommandRunner: Send + Sync {
    /// Directory below a preferred runtime base; projects may supply their own namespace.
    fn scratch_namespace(&self) -> &str {
        "rigging"
    }

    /// Run a command and return stdout on success, stderr on failure.
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String>;

    /// Run a command with a deadline. Dropping the command future must stop
    /// its local child processes; wrappers must forward the deadline to their
    /// inner runner. Killing an SSH or Docker client cannot guarantee that a
    /// command on the remote host or inside the container has stopped.
    /// The local process runner gives a timed-out writer a termination grace
    /// period and reaps it before returning; callers retaining locks must own
    /// this future until it completes rather than cancelling it themselves.
    async fn run_with_timeout(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        timeout: Duration,
    ) -> Result<String, String> {
        tokio::time::timeout(timeout, self.run(cmd, args, cwd, label)).await.map_err(|_| command_timeout_message(cmd, timeout))?
    }

    /// Run a command and return full output regardless of exit status.
    /// `Err` only if the process could not be spawned at all.
    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String>;

    /// [`Self::run_output`] for a client that cancels its remote work only on
    /// a catchable signal. Dropping the returned future (a caller's deadline
    /// or cancellation) sends SIGTERM to the command's process group, and
    /// SIGKILL once `grace` passes without the command exiting. Docker
    /// Buildx is the motivating client: on SIGTERM it cancels its BuildKit
    /// solve, while SIGKILL only drops its connection.
    ///
    /// Runners that cannot signal a command gracefully fall back to
    /// [`Self::run_output`] and its drop behaviour; transparent wrappers
    /// should forward this method to their inner runner.
    async fn run_output_with_grace(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        grace: Duration,
    ) -> Result<CommandOutput, String> {
        let _ = grace;
        self.run_output(cmd, args, cwd, label).await
    }

    /// [`Self::run_output`] with `env` added to the command's environment, for values that must not
    /// appear in its arguments. An implementation never logs, records or reports a value. Runners
    /// that cannot carry an environment refuse, so a command never runs without what it was given.
    async fn run_output_with_env(
        &self,
        _cmd: &str,
        _args: &[&str],
        _cwd: &Path,
        _label: &ChannelLabel,
        _env: &[(&str, &str)],
    ) -> Result<CommandOutput, String> {
        Err("command runner does not support a command environment".to_string())
    }

    /// Spawn a supervised command that is expected to outlive this call.
    ///
    /// Implementations should ensure dropping the returned handle terminates
    /// the command so cancellation cannot orphan a child process. On Linux,
    /// `ProcessRunner` also ends it when the calling thread dies (see
    /// [`dies_with_parent`]): call from a runtime worker, not a blocking or
    /// short-lived thread.
    async fn spawn_long_lived(
        &self,
        _cmd: &str,
        _args: &[&str],
        _cwd: &Path,
        _label: &ChannelLabel,
    ) -> Result<Box<dyn CommandProcess>, String> {
        Err("command runner does not support long-lived processes".to_string())
    }

    /// Start a command and read its stdout line by line as it arrives, for a
    /// command that may never end on its own, such as `docker events`.
    /// Dropping the returned stream stops the command; transparent wrappers
    /// should forward this method to their inner runner.
    async fn stream_lines(&self, _cmd: &str, _args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<Box<dyn CommandLines>, String> {
        Err("command runner does not support line streams".to_string())
    }

    /// Run a command with bytes supplied on stdin. The input is deliberately
    /// separate from argv so sensitive content cannot leak into process lists
    /// or recorded command transcripts. A caller that owns the bytes gives them
    /// over: a runner that must keep them copies only what is borrowed. A
    /// command may end without reading all of them: how it ended is its answer.
    async fn run_with_input(
        &self,
        _cmd: &str,
        _args: &[&str],
        _cwd: &Path,
        _label: &ChannelLabel,
        _input: Cow<'_, [u8]>,
    ) -> Result<String, String> {
        Err("command runner does not support stdin input".to_string())
    }

    /// Stream a command's binary stdout into a daemon-host file.
    async fn run_to_file(&self, _cmd: &str, _args: &[&str], _cwd: &Path, _destination: &Path) -> Result<(), String> {
        Err("command runner does not support binary file reads".to_string())
    }

    /// Stream a daemon-host file into a command's binary stdin, holding a fixed
    /// amount of it at once. A command that fails gives its own error, whether or
    /// not it read the whole file.
    async fn run_from_file(&self, _cmd: &str, _args: &[&str], _cwd: &Path, _source: &Path) -> Result<(), String> {
        Err("command runner does not support binary file writes".to_string())
    }

    /// Copy a file from this runner's environment to the daemon host.
    async fn read_file_to(&self, _source: &Path, _destination: &Path) -> Result<(), String> {
        Err("command runner does not support binary file reads".to_string())
    }

    /// Copy a daemon-host file into this runner's environment.
    async fn write_file_from(&self, _source: &Path, _destination: &Path) -> Result<(), String> {
        Err("command runner does not support binary file writes".to_string())
    }

    /// Check if a command is available by running it.
    async fn exists(&self, cmd: &str, args: &[&str]) -> bool;

    /// Check whether a path exists in the runner's execution environment.
    ///
    /// Unlike checking from the daemon process, this preserves container and
    /// remote-host path semantics.
    async fn path_exists(&self, path: &Path) -> Result<bool, String> {
        let path = path.to_string_lossy();
        let args = ["-e", &*path];
        self.run_output("test", &args, Path::new("/"), &command_channel_label("test", &args)).await.map(|output| output.success())
    }

    /// Compare the source filesystem with an existing destination directory.
    /// Transparent wrappers must forward this operation. Namespace-crossing
    /// runners must compare in their own environment or explicitly refuse;
    /// they must never fall back to inspecting the daemon's filesystem.
    /// The operation-boundary check enforces an explicit implementation on
    /// every production runner so newly added wrappers cannot inherit failure.
    async fn same_filesystem(&self, _source: &Path, _destination: &Path) -> Result<bool, String> {
        Err("filesystem comparison is unavailable".into())
    }

    /// Choose a caller-owned writable scratch base in this runner's
    /// filesystem world.
    ///
    /// Direct runners use the host's preferred runtime directory when it is
    /// still usable, then fall back to the daemon-owned state directory.
    /// Runners that cross into another filesystem namespace must override
    /// this method and choose a path owned by that environment instead.
    async fn writable_scratch_base(&self, preferred: Option<&Path>, fallback: &Path) -> Result<PathBuf, String> {
        if let Some(preferred) = preferred {
            let preferred_arg = preferred.to_string_lossy();
            let output = self
                .run_output(
                    "sh",
                    &["-c", "test -d \"$1\" && test -w \"$1\"", "rigging-xdg-runtime-dir", &preferred_arg],
                    Path::new("/"),
                    &ChannelLabel::Default,
                )
                .await;
            if output.is_ok_and(|output| output.success()) {
                return Ok(preferred.join(self.scratch_namespace()));
            }
            tracing::debug!(rejected_path = %preferred.display(), "preferred scratch directory is missing or unwritable; using fallback");
        }
        Ok(fallback.to_path_buf())
    }

    /// Choose a caller-owned writable base for files that must persist for
    /// the lifetime of this runner's execution environment.
    ///
    /// This is deliberately distinct from [`Self::writable_scratch_base`]:
    /// callers must not attach scratch-probe cleanup to paths returned here.
    /// The default filesystem policy is shared, while namespace-crossing
    /// runners may resolve the base in their own environment.
    async fn writable_config_base(&self, preferred: Option<&Path>, fallback: &Path) -> Result<PathBuf, String> {
        self.writable_scratch_base(preferred, fallback).await
    }

    /// Ensure `path` exists with `content` if absent, returning the resulting
    /// file contents. Existing files are preserved.
    async fn ensure_file(&self, _path: &Path, content: &str) -> Result<String, String> {
        Ok(content.to_owned())
    }

    /// Atomically replace `path` with `content`. Implementations must transport
    /// the content outside argv and command transcripts.
    async fn write_file(&self, _path: &Path, _content: &str) -> Result<(), String> {
        Err("command runner does not support secure file writes".to_string())
    }

    /// Atomically publish content with its final Unix permissions. The
    /// temporary file must be private while it is written. Wrappers that may
    /// deliver credentials must override this method; the default fails closed.
    /// On Windows, ProcessCommandRunner falls back to an atomic write with
    /// inherited ACLs and warns that the requested mode is not enforced.
    async fn write_file_with_mode(&self, _path: &Path, _content: &str, _mode: u32) -> Result<(), String> {
        Err("command runner does not support protected file writes".to_string())
    }
}

/// Has the kernel kill the child when its owner dies, even by SIGKILL, when
/// no drop or cleanup can run. The signal follows the spawning thread, not the
/// process: spawn from a thread that lives as long as the child should, such
/// as a multi-thread runtime worker, never a `spawn_blocking` or other
/// short-lived thread. Only this child is covered: processes it starts need
/// their own.
#[cfg(target_os = "linux")]
pub fn dies_with_parent(command: &mut tokio::process::Command) {
    let parent = std::process::id();
    // SAFETY: prctl and getppid are async-signal-safe.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // The parent may have died before the signal was armed; no one
            // is left to read this error.
            if libc::getppid() as u32 != parent {
                return Err(std::io::Error::other("parent exited before the child could be tied to it"));
            }
            Ok(())
        });
    }
}

/// Runs `command` with `input` on its stdin, written while its output is read.
async fn fed(
    mut command: tokio::process::Command,
    cwd: &Path,
    stdout: std::process::Stdio,
    mut input: impl tokio::io::AsyncRead + Unpin,
) -> Result<std::process::Output, String> {
    // The child is work the runtime cannot see.
    let _busy = busy::busy();
    let mut child = command
        .kill_on_drop(true)
        .stdin(std::process::Stdio::piped())
        .stdout(stdout)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| spawn_error(error, cwd))?;
    #[cfg(unix)]
    let mut guard = ProcessGroupGuard::for_child(&child)?;
    // Stdin was requested as piped at spawn and has not been taken.
    let mut stdin = child.stdin.take().expect("piped stdin");
    let write = async move {
        match tokio::io::copy(&mut input, &mut stdin).await {
            // The command ended, or closed its stdin, without reading all of it.
            Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            written => written.map(drop),
        }
    };
    let ((), output) = tokio::try_join!(write, child.wait_with_output()).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        guard.0 = 0;
    }
    Ok(output)
}

pub fn command_timeout_message(cmd: &str, timeout: Duration) -> String {
    format!("{cmd} timed out after {timeout:?}")
}

pub fn rename_command_timeout(error: String, from: &str, to: &str, timeout: Duration) -> String {
    if error == command_timeout_message(from, timeout) { command_timeout_message(to, timeout) } else { error }
}

/// Production implementation that delegates to `tokio::process::Command`.
/// Policy invoked before every local command spawn. Consumers own project-specific
/// checks such as Git configuration validation. Errors prevent spawning.
#[async_trait]
pub trait CommandGuard: Send + Sync {
    fn scratch_namespace(&self) -> &str {
        "rigging"
    }

    async fn check(&self, cmd: &str, args: &[&str], cwd: &Path) -> Result<(), String>;
}

pub struct NoGuard;
#[async_trait]
impl CommandGuard for NoGuard {
    async fn check(&self, _: &str, _: &[&str], _: &Path) -> Result<(), String> {
        Ok(())
    }
}

/// Local process execution with an injected pre-spawn policy.
pub struct ProcessRunner<G> {
    guard: G,
}
impl<G> ProcessRunner<G> {
    pub const fn new(guard: G) -> Self {
        Self { guard }
    }
}

pub type ProcessCommandRunner = ProcessRunner<NoGuard>;
#[allow(non_upper_case_globals)]
pub const ProcessCommandRunner: ProcessCommandRunner = ProcessRunner::new(NoGuard);

#[cfg(unix)]
struct ProcessGroupGuard(i32);

#[cfg(unix)]
impl ProcessGroupGuard {
    fn for_child(child: &tokio::process::Child) -> Result<Self, String> {
        // Called immediately after successful spawn, before any wait/reap.
        let pid = child.id().expect("spawned child has pid");
        let pgid = i32::try_from(pid).map_err(|_| format!("child PID {pid} exceeds pid_t range"))?;
        Ok(Self(pgid))
    }
}

#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        // The child was placed in a new process group at spawn. Never send a
        // negative PID to a shell utility: killpg targets exactly this group.
        if self.0 != 0 {
            unsafe { libc::killpg(self.0, libc::SIGKILL) };
        }
    }
}

/// Refuses, by name, a working directory no process can start in.
pub fn check_working_directory(cwd: &Path) -> Result<(), String> {
    // As `chdir` does, `<cwd>/.` resolves only through a directory this process may search.
    match std::fs::metadata(cwd.join(".")) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(format!("cannot enter working directory {}: it is not a directory", cwd.display())),
        Err(error) => Err(format!("cannot enter working directory {}: {error}", cwd.display())),
    }
}

/// A failed spawn reads the same whether its program or its working directory is missing.
pub(crate) fn spawn_error(error: std::io::Error, cwd: &Path) -> String {
    check_working_directory(cwd).err().unwrap_or_else(|| error.to_string())
}

/// Whether `error`, from a [`CommandRunner`], says there is no such program to start: a definite
/// answer, where any other failure to start one may pass.
pub fn is_program_missing(error: &str) -> bool {
    #[cfg(unix)]
    return error == std::io::Error::from_raw_os_error(libc::ENOENT).to_string();
    // The standard library looks programs up itself on Windows, and has no OS error to give.
    #[cfg(not(unix))]
    return error == "program not found";
}

impl<G: CommandGuard> ProcessRunner<G> {
    async fn checked_command(&self, cmd: &str, args: &[&str], cwd: &Path) -> Result<tokio::process::Command, String> {
        self.guard.check(cmd, args, cwd).await?;
        let mut command = tokio::process::Command::new(cmd);
        command.args(args).current_dir(cwd);
        #[cfg(unix)]
        command.process_group(0);
        Ok(command)
    }

    async fn command_output(&self, cmd: &str, args: &[&str], cwd: &Path, env: &[(&str, &str)]) -> Result<std::process::Output, String> {
        // The guard's checks and the child are work the runtime cannot see.
        let _busy = busy::busy();
        let child = self
            .checked_command(cmd, args, cwd)
            .await?
            .envs(env.iter().copied())
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| spawn_error(e, cwd))?;
        #[cfg(unix)]
        let mut guard = ProcessGroupGuard::for_child(&child)?;
        let output = child.wait_with_output().await.map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            guard.0 = 0;
        }
        Ok(output)
    }
}

/// Owns a running child until it exits. Dropped while the child still runs
/// (its caller's future was dropped), it sends SIGTERM to the child's process
/// group and leaves a task that escalates to SIGKILL after the grace period.
/// The child is held unreaped until then, so its process group ID cannot be
/// reused by an unrelated group before the escalation.
#[cfg(unix)]
struct GracefulTermination {
    child: Option<tokio::process::Child>,
    grace: Duration,
}

#[cfg(unix)]
impl Drop for GracefulTermination {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else { return };
        let Some(pid) = child.id().and_then(|pid| i32::try_from(pid).ok()) else { return };
        // The child leads its own process group (spawned with process_group(0)),
        // so the signal reaches the command and the processes it started.
        unsafe { libc::killpg(pid, libc::SIGTERM) };
        let grace = self.grace;
        let escalate = async move {
            if tokio::time::timeout(grace, child.wait()).await.is_err() {
                // Still unreaped: the group ID still names this command's group.
                unsafe { libc::killpg(pid, libc::SIGKILL) };
                let _ = child.wait().await;
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(escalate);
            }
            // No runtime to wait out the grace period: stop the group now.
            Err(_) => unsafe {
                libc::killpg(pid, libc::SIGKILL);
            },
        }
    }
}

struct TokioCommandProcess {
    child: tokio::process::Child,
}

#[async_trait]
impl CommandProcess for TokioCommandProcess {
    fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>, String> {
        self.child.try_wait().map_err(|error| error.to_string())
    }

    async fn kill(&mut self) -> Result<(), String> {
        self.child.kill().await.map_err(|error| error.to_string())
    }

    async fn wait(&mut self) -> Result<std::process::ExitStatus, String> {
        self.child.wait().await.map_err(|error| error.to_string())
    }
}

#[async_trait]
impl<G: CommandGuard> CommandRunner for ProcessRunner<G> {
    fn scratch_namespace(&self) -> &str {
        self.guard.scratch_namespace()
    }

    async fn same_filesystem(&self, source: &Path, destination: &Path) -> Result<bool, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let source = tokio::fs::metadata(source).await.map_err(|error| error.to_string())?;
            let destination = tokio::fs::metadata(destination).await.map_err(|error| error.to_string())?;
            Ok(source.dev() == destination.dev())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetVolumePathNameW(path: *const u16, volume_path: *mut u16, length: u32) -> i32;
                fn GetVolumeNameForVolumeMountPointW(volume_path: *const u16, volume_name: *mut u16, length: u32) -> i32;
            }
            fn volume(path: &Path) -> Result<Vec<u16>, String> {
                let path = std::fs::canonicalize(path).map_err(|error| error.to_string())?;
                let path = path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
                let mut mount = vec![0u16; 32768];
                let mut name = vec![0u16; 32768];
                // Both APIs write at most the supplied buffer length and consume
                // NUL-terminated UTF-16 paths; volume GUIDs handle mount aliases.
                unsafe {
                    if GetVolumePathNameW(path.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) == 0
                        || GetVolumeNameForVolumeMountPointW(mount.as_ptr(), name.as_mut_ptr(), name.len() as u32) == 0
                    {
                        return Err(std::io::Error::last_os_error().to_string());
                    }
                }
                name.truncate(name.iter().position(|character| *character == 0).unwrap_or(name.len()));
                Ok(name)
            }
            Ok(volume(source)? == volume(destination)?)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (source, destination);
            Err("filesystem device comparison is unavailable on this platform".into())
        }
    }

    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
        let output = self.command_output(cmd, args, cwd, &[]).await?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).to_string())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).to_string())
        }
    }

    async fn run_with_timeout(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        _label: &ChannelLabel,
        timeout: Duration,
    ) -> Result<String, String> {
        use tokio::io::AsyncReadExt;

        // The guard's checks and the child are work the runtime cannot see; the deadline still
        // runs on the runtime's clock.
        let _busy = busy::busy();
        let mut child = self
            .checked_command(cmd, args, cwd)
            .await?
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|error| spawn_error(error, cwd))?;
        #[cfg(unix)]
        let mut guard = ProcessGroupGuard::for_child(&child)?;
        async fn drain(mut pipe: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).await.map(|_| bytes)
        }
        // Spawn above explicitly requested both pipes; neither has been taken.
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        // JoinSet owns the pipe readers, so cancellation or an error aborts
        // them rather than detaching a task holding an inherited pipe open.
        let mut drains = tokio::task::JoinSet::new();
        drains.spawn(async move { drain(stdout).await.map(|bytes| (true, bytes)) }.in_current_span());
        drains.spawn(async move { drain(stderr).await.map(|bytes| (false, bytes)) }.in_current_span());
        let waited = tokio::time::timeout(timeout, child.wait()).await;
        let timed_out = waited.is_err();
        let status = match waited {
            Ok(status) => status.map_err(|error| error.to_string())?,
            Err(_) => {
                #[cfg(unix)]
                {
                    // Unlike dropping command_output, give writers a catchable
                    // signal and await cleanup before their caller releases locks.
                    unsafe { libc::killpg(guard.0, libc::SIGTERM) };
                    // Keep the leader unreaped throughout the grace period:
                    // its PID/group cannot be reused even if it exits before a
                    // helper which ignores TERM. Then stop the entire group
                    // before reaping and releasing the writer's exclusion.
                    tokio::time::sleep(COMMAND_TERMINATION_GRACE).await;
                    unsafe { libc::killpg(guard.0, libc::SIGKILL) };
                    child.wait().await.map_err(|error| error.to_string())?
                }
                #[cfg(not(unix))]
                {
                    // These platforms terminate immediately without TERM grace.
                    child.kill().await.map_err(|error| error.to_string())?;
                    child.wait().await.map_err(|error| error.to_string())?
                }
            }
        };
        #[cfg(unix)]
        {
            guard.0 = 0;
        }
        let collect = async {
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            while let Some(result) = drains.join_next().await {
                let (is_stdout, bytes) = result.map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
                if is_stdout {
                    stdout = bytes;
                } else {
                    stderr = bytes;
                }
            }
            Ok::<_, String>((stdout, stderr))
        };
        // A daemonising helper may retain a pipe after the leader exits. Do
        // not signal the old process group after reaping (its ID may have been
        // reused). Bound collection separately and close our readers instead.
        let (stdout, stderr) = match tokio::time::timeout(OUTPUT_DRAIN_TIMEOUT, collect).await {
            Ok(result) => result?,
            Err(_) => {
                drains.shutdown().await;
                return Err(if timed_out {
                    command_timeout_message(cmd, timeout)
                } else {
                    format!("{cmd} output pipes remained open after process exit")
                });
            }
        };
        if timed_out {
            Err(command_timeout_message(cmd, timeout))
        } else if status.success() {
            Ok(String::from_utf8_lossy(&stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&stderr).into_owned())
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        self.run_output_with_env(cmd, args, cwd, label, &[]).await
    }

    async fn run_output_with_env(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        _label: &ChannelLabel,
        env: &[(&str, &str)],
    ) -> Result<CommandOutput, String> {
        let output = self.command_output(cmd, args, cwd, env).await?;
        Ok(CommandOutput {
            stdout: String::from_utf8_lossy(&output.stdout).to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
            exit_code: output.status.code(),
        })
    }

    #[cfg(unix)]
    async fn run_output_with_grace(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        _label: &ChannelLabel,
        grace: Duration,
    ) -> Result<CommandOutput, String> {
        use tokio::io::AsyncReadExt;

        // The guard's checks and the child are work the runtime cannot see.
        let _busy = busy::busy();
        // Not kill_on_drop: the termination guard owns the child's shutdown.
        let mut child = self
            .checked_command(cmd, args, cwd)
            .await?
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| spawn_error(e, cwd))?;
        // The pipes are drained by their own tasks, which outlive a dropped
        // caller: a command cancelling after SIGTERM still writes its
        // diagnostics, and a closed pipe would kill it with SIGPIPE first.
        async fn drain(mut pipe: impl tokio::io::AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes).await.map(|_| bytes)
        }
        // Both pipes were requested at spawn and have not been taken.
        let stdout = tokio::spawn(drain(child.stdout.take().expect("piped stdout")).in_current_span());
        let stderr = tokio::spawn(drain(child.stderr.take().expect("piped stderr")).in_current_span());
        let mut guard = GracefulTermination { child: Some(child), grace };
        let status = guard.child.as_mut().expect("guarded child").wait().await.map_err(|e| e.to_string())?;
        // Exited and reaped: nothing is left to terminate.
        guard.child = None;
        let collect = |joined: Result<std::io::Result<Vec<u8>>, tokio::task::JoinError>| {
            joined.map_err(|e| e.to_string())?.map(|bytes| String::from_utf8_lossy(&bytes).to_string()).map_err(|e| e.to_string())
        };
        Ok(CommandOutput { stdout: collect(stdout.await)?, stderr: collect(stderr.await)?, exit_code: status.code() })
    }

    async fn spawn_long_lived(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        _label: &ChannelLabel,
    ) -> Result<Box<dyn CommandProcess>, String> {
        let mut command = self.checked_command(cmd, args, cwd).await?;
        command
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(target_os = "linux")]
        dies_with_parent(&mut command);
        let child = command.spawn().map_err(|error| spawn_error(error, cwd))?;
        Ok(Box::new(TokioCommandProcess { child }))
    }

    async fn stream_lines(&self, cmd: &str, args: &[&str], cwd: &Path, _label: &ChannelLabel) -> Result<Box<dyn CommandLines>, String> {
        Ok(Box::new(lines::ChildLines::spawn(self.checked_command(cmd, args, cwd).await?, cwd)?))
    }

    async fn run_with_input(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        _label: &ChannelLabel,
        input: Cow<'_, [u8]>,
    ) -> Result<String, String> {
        let command = self.checked_command(cmd, args, cwd).await?;
        let output = fed(command, cwd, std::process::Stdio::piped(), &*input).await?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).to_string())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).to_string())
        }
    }

    async fn run_to_file(&self, cmd: &str, args: &[&str], cwd: &Path, destination: &Path) -> Result<(), String> {
        let mut child = self
            .checked_command(cmd, args, cwd)
            .await?
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|error| spawn_error(error, cwd))?;
        let mut output = tokio::fs::File::create(destination).await.map_err(|error| error.to_string())?;
        tokio::io::copy(&mut child.stdout.take().expect("piped stdout"), &mut output).await.map_err(|error| error.to_string())?;
        let status = child.wait().await.map_err(|error| error.to_string())?;
        if status.success() { Ok(()) } else { Err(format!("{cmd} exited with {status}")) }
    }

    async fn run_from_file(&self, cmd: &str, args: &[&str], cwd: &Path, source: &Path) -> Result<(), String> {
        let command = self.checked_command(cmd, args, cwd).await?;
        let source = tokio::fs::File::open(source).await.map_err(|error| error.to_string())?;
        let output = fed(command, cwd, std::process::Stdio::null(), source).await?;
        if output.status.success() {
            return Ok(());
        }
        match String::from_utf8_lossy(&output.stderr).trim() {
            "" => Err(format!("{cmd} exited with {}", output.status)),
            said => Err(said.to_owned()),
        }
    }

    async fn read_file_to(&self, source: &Path, destination: &Path) -> Result<(), String> {
        tokio::fs::copy(source, destination).await.map(|_| ()).map_err(|error| error.to_string())
    }

    /// Copies `source` rather than reading it whole for `write_atomic`; the copy keeps its mode.
    async fn write_file_from(&self, source: &Path, destination: &Path) -> Result<(), String> {
        let temporary = destination.with_extension(format!("rigging-tmp-{}", uuid::Uuid::new_v4()));
        tokio::fs::copy(source, &temporary).await.map_err(|error| error.to_string())?;
        tokio::fs::rename(&temporary, destination).await.map_err(|error| error.to_string())
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        tokio::time::timeout(crate::probe::PROBE_TIMEOUT, async {
            let mut child = self
                .checked_command(cmd, args, Path::new("/"))
                .await?
                .kill_on_drop(true)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|error| error.to_string())?;
            #[cfg(unix)]
            let mut guard = ProcessGroupGuard::for_child(&child)?;
            let status = child.wait().await.map_err(|error| error.to_string())?;
            #[cfg(unix)]
            {
                guard.0 = 0;
            }
            Ok::<_, String>(status.success())
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false)
    }

    async fn ensure_file(&self, path: &Path, content: &str) -> Result<String, String> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| format!("create_dir_all {}: {e}", parent.display()))?;
        }
        match tokio::fs::OpenOptions::new().write(true).create_new(true).open(path).await {
            Ok(mut file) => {
                use tokio::io::AsyncWriteExt;
                file.write_all(content.as_bytes()).await.map_err(|e| format!("write {}: {e}", path.display()))?;
                file.flush().await.map_err(|e| format!("flush {}: {e}", path.display()))?;
                drop(file);
                Ok(content.to_owned())
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                tokio::fs::read_to_string(path).await.map_err(|e| format!("read {}: {e}", path.display()))
            }
            Err(err) => Err(format!("open {}: {err}", path.display())),
        }
    }

    async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| format!("create_dir_all {}: {e}", parent.display()))?;
        }
        write_atomic_async(path, content, None, Durability::Unsynced).await.map_err(|error| format!("write {}: {error}", path.display()))
    }

    #[cfg(unix)]
    async fn write_file_with_mode(&self, path: &Path, content: &str, mode: u32) -> Result<(), String> {
        if mode > 0o777 {
            return Err("file mode must contain only permission bits".to_string());
        }

        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| format!("create_dir_all {}: {e}", parent.display()))?;
        }
        write_atomic_async(path, content, Some(mode), Durability::File).await.map_err(|error| format!("write {}: {error}", path.display()))
    }

    #[cfg(not(unix))]
    async fn write_file_with_mode(&self, path: &Path, content: &str, mode: u32) -> Result<(), String> {
        if mode > 0o777 {
            return Err("file mode must contain only permission bits".to_string());
        }
        // Windows writes inherit directory ACLs; POSIX mode bits cannot enforce
        // the requested protection. Explicit ACL policy belongs here when
        // Windows hosts start materializing daemon credentials (#2468).
        tracing::warn!(mode, path = %path.display(), "writing with inherited ACLs; requested POSIX file permissions are not enforced");
        self.write_file(path, content).await
    }
}

#[macro_export]
macro_rules! run {
    ($runner:expr, $cmd:expr, $args:expr, $cwd:expr, $labeler:expr $(,)?) => {{
        let __args = $args;
        let __cmd = $cmd;
        let __label = $crate::command_channel_label_with::<{ $crate::REPLAY_LABELS_ENABLED }, _>(__cmd, __args, &$labeler);
        $runner.run(__cmd, __args, $cwd, &__label).await
    }};
    ($runner:expr, $cmd:expr, $args:expr, $cwd:expr $(,)?) => {{
        let __args = $args;
        let __cmd = $cmd;
        let __label = $crate::command_channel_label(__cmd, __args);
        $runner.run(__cmd, __args, $cwd, &__label).await
    }};
}

#[macro_export]
macro_rules! run_output {
    ($runner:expr, $cmd:expr, $args:expr, $cwd:expr, $labeler:expr $(,)?) => {{
        let __args = $args;
        let __cmd = $cmd;
        let __label = $crate::command_channel_label_with::<{ $crate::REPLAY_LABELS_ENABLED }, _>(__cmd, __args, &$labeler);
        $runner.run_output(__cmd, __args, $cwd, &__label).await
    }};
    ($runner:expr, $cmd:expr, $args:expr, $cwd:expr $(,)?) => {{
        let __args = $args;
        let __cmd = $cmd;
        let __label = $crate::command_channel_label(__cmd, __args);
        $runner.run_output(__cmd, __args, $cwd, &__label).await
    }};
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    // Native device/volume identity is compared before cloning; missing metadata
    // is an error, not an implicit full-copy fallback. This test also compiles
    // the Windows volume-GUID implementation in platform builds.
    #[tokio::test]
    async fn process_filesystem_comparison_checks_identity_and_refuses_missing_paths() {
        let root = tempfile::tempdir().expect("root");
        let destination = root.path().join("destination");
        tokio::fs::create_dir(&destination).await.expect("destination");
        assert!(ProcessCommandRunner.same_filesystem(root.path(), &destination).await.expect("same device"));
        assert!(ProcessCommandRunner.same_filesystem(&root.path().join("missing"), &destination).await.is_err());
        assert!(ProcessCommandRunner.same_filesystem(root.path(), &root.path().join("missing")).await.is_err());
    }

    // Behaviour: a value given in a command's environment reaches the command and nothing else: the
    // command's own report of its arguments does not hold it, and the next command does not have it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_environment_reaches_that_command_alone() {
        let print = ["-c", "printf '%s|%s' \"${RIGGING_GIVEN-unset}\" \"$*\"", "sh", "argument"];
        let label = ChannelLabel::Default;
        let given = [("RIGGING_GIVEN", "value")];
        let output = ProcessCommandRunner.run_output_with_env("sh", &print, Path::new("/"), &label, &given).await.expect("command");
        assert_eq!(output.stdout, "value|argument");
        let output = ProcessCommandRunner.run_output("sh", &print, Path::new("/"), &label).await.expect("command");
        assert_eq!(output.stdout, "unset|argument");
    }

    // Behaviour: a command that cannot start because of its working directory names that directory,
    // however it is run; one whose program is missing does not blame the directory.
    #[tokio::test]
    async fn a_command_that_cannot_enter_its_working_directory_names_it() {
        let root = tempfile::tempdir().expect("root");
        let missing = root.path().join("never-made");
        let file = root.path().join("file");
        std::fs::write(&file, "").expect("file");
        for cwd in [&missing, &file] {
            let label = ChannelLabel::Default;
            let runner = ProcessCommandRunner;
            let refusals = [
                runner.run("cargo", &[], cwd, &label).await.err(),
                runner.run_with_timeout("cargo", &[], cwd, &label, Duration::from_secs(5)).await.err(),
                runner.run_output_with_grace("cargo", &[], cwd, &label, Duration::from_secs(5)).await.err(),
                runner.run_with_input("cargo", &[], cwd, &label, Cow::Borrowed(b"")).await.err(),
                runner.run_to_file("cargo", &[], cwd, &root.path().join("out")).await.err(),
                runner.run_from_file("cargo", &[], cwd, &file).await.err(),
                runner.spawn_long_lived("cargo", &[], cwd, &label).await.err(),
                runner.stream_lines("cargo", &[], cwd, &label).await.err(),
            ];
            for refusal in refusals {
                let refusal = refusal.expect("the command cannot start");
                assert!(refusal.contains(&cwd.display().to_string()), "{refusal}");
            }
        }
        let absent = ProcessCommandRunner.run("rigging-no-such-program", &[], root.path(), &ChannelLabel::Default).await;
        let absent = absent.expect_err("the program is missing");
        assert!(!absent.contains(&root.path().display().to_string()), "{absent}");
    }

    struct PanicLabeler;

    impl ChannelLabeler for PanicLabeler {
        fn label_for(&self, _request: &ChannelRequest) -> ChannelLabel {
            panic!("labeler should not be called");
        }
    }

    #[tokio::test]
    async fn process_runner_echo() {
        let runner = ProcessCommandRunner;
        let result = run!(runner, "echo", &["hello"], &PathBuf::from("/"));
        assert_eq!(result.unwrap().trim(), "hello");
    }

    #[tokio::test]
    async fn process_runner_exists_true() {
        let runner = ProcessCommandRunner;
        assert!(runner.exists("echo", &["test"]).await);
    }

    #[tokio::test]
    async fn process_runner_exists_false() {
        let runner = ProcessCommandRunner;
        assert!(!runner.exists("nonexistent-binary-xyz", &[]).await);
    }

    #[tokio::test]
    async fn process_runner_transfers_binary_files_without_text_conversion() {
        let directory = tempfile::tempdir().expect("transfer directory");
        let source = directory.path().join("source");
        let copied = directory.path().join("copied");
        let streamed = directory.path().join("streamed");
        let returned = directory.path().join("returned");
        let bytes = [0_u8, 1, 127, 128, 255];
        tokio::fs::write(&source, bytes).await.expect("source bytes");
        let runner = ProcessCommandRunner;
        runner.read_file_to(&source, &copied).await.expect("read host file");
        runner.write_file_from(&copied, &returned).await.expect("write host file");
        runner.run_to_file("cat", &[source.to_str().expect("utf8 path")], Path::new("/"), &streamed).await.expect("stream stdout");
        assert_eq!(tokio::fs::read(&streamed).await.expect("streamed bytes"), bytes);
        assert_eq!(tokio::fs::read(&returned).await.expect("returned bytes"), bytes);
        let piped = directory.path().join("piped");
        runner
            .run_from_file("sh", &["-c", "cat > \"$1\"", "rigging-test", piped.to_str().expect("utf8 path")], Path::new("/"), &source)
            .await
            .expect("stream stdin");
        assert_eq!(tokio::fs::read(piped).await.expect("piped bytes"), bytes);
    }

    // The local process boundary must finish SIGTERM cleanup and reap a timed
    // out writer before returning; its caller can then release a filesystem lock.
    #[cfg(unix)]
    #[tokio::test]
    async fn command_deadline_waits_for_cleanup_and_reaps_the_writer() {
        let directory = tempfile::tempdir().unwrap();
        let pid_path = directory.path().join("pid");
        let cleaned = directory.path().join("cleaned");
        let args = [
            "-c",
            "trap 'sleep 0.1; : > \"$2\"; exit 0' TERM; echo $$ > \"$1\"; while :; do sleep 0.01; done",
            "test",
            pid_path.to_str().unwrap(),
            cleaned.to_str().unwrap(),
        ];
        let error = ProcessCommandRunner
            .run_with_timeout("sh", &args, directory.path(), &ChannelLabel::Default, Duration::from_millis(500))
            .await
            .unwrap_err();
        assert_eq!(error, command_timeout_message("sh", Duration::from_millis(500)));
        assert!(cleaned.exists(), "deadline must await the command's catchable termination cleanup");
        let pid: i32 = std::fs::read_to_string(pid_path).unwrap().trim().parse().unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "the writer must already be reaped when the deadline returns");
    }

    // A writer or helper ignoring TERM must still die at the hard deadline's
    // escalation, and the returned timeout must mean the writer was reaped.
    // This is a real local process-boundary contract, independent of Git.
    #[cfg(unix)]
    #[tokio::test]
    async fn command_deadline_reaps_a_writer_ignoring_sigterm() {
        let directory = tempfile::tempdir().unwrap();
        let pid_path = directory.path().join("pid");
        let args = ["-c", "trap '' TERM; echo $$ > \"$1\"; while :; do sleep 0.01; done", "test", pid_path.to_str().unwrap()];
        let timeout = Duration::from_millis(500);
        let result = ProcessCommandRunner.run_with_timeout("sh", &args, directory.path(), &ChannelLabel::Default, timeout).await;
        assert_eq!(result.unwrap_err(), command_timeout_message("sh", timeout));
        let pid: i32 = std::fs::read_to_string(pid_path).unwrap().trim().parse().unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "TERM-ignoring writer must already be reaped");
    }

    // Glue: bounded execution preserves the public stdout-on-success and
    // stderr-on-failure contract, regardless of pipe drain completion order.
    #[cfg(unix)]
    #[tokio::test]
    async fn command_deadline_preserves_stdout_and_stderr_selection() {
        for (code, expected) in [(0, Ok("out\n".to_string())), (3, Err("err\n".to_string()))] {
            let script = format!("echo out; echo err >&2; exit {code}");
            let actual = ProcessCommandRunner
                .run_with_timeout("sh", &["-c", &script], Path::new("/"), &ChannelLabel::Default, Duration::from_secs(1))
                .await;
            assert_eq!(actual, expected);
        }
    }

    // A helper holding stdout after the writer exits must not retain the
    // caller's cache exclusion indefinitely. This exercises the local process
    // boundary with a descendant that outlives its normally exiting leader.
    #[cfg(unix)]
    #[tokio::test]
    async fn command_deadline_bounds_pipes_inherited_by_a_surviving_helper() {
        let directory = tempfile::tempdir().unwrap();
        let pid_path = directory.path().join("helper-pid");
        let args = ["-c", "sleep 30 & echo $! > \"$1\"; exit 0", "test", pid_path.to_str().unwrap()];
        let result = tokio::time::timeout(
            Duration::from_secs(8),
            ProcessCommandRunner.run_with_timeout("sh", &args, directory.path(), &ChannelLabel::Default, Duration::from_secs(1)),
        )
        .await;
        // The helper deliberately survives the leader; clean it up even when
        // the regression assertion fails against the old unbounded drain.
        if let Ok(pid) = std::fs::read_to_string(&pid_path).unwrap().trim().parse::<i32>() {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        let error = result.expect("output collection must be bounded after the leader exits").unwrap_err();
        assert!(error.contains("output pipes remained open after process exit"), "{error}");
    }

    // Dropping a graceful command (a deadline or a cancelled caller) must
    // deliver a catchable SIGTERM first: the command's TERM handler runs.
    // `run_output` would SIGKILL it and the marker would never appear. The
    // shell also reports its terminated `sleep` on stderr before the handler
    // runs, so this pins that the pipes are still drained after the drop
    // (a closed pipe would kill the command with SIGPIPE first).
    #[cfg(unix)]
    #[tokio::test]
    async fn graceful_command_receives_sigterm_when_its_future_is_dropped() {
        let directory = tempfile::tempdir().expect("directory");
        let ready = directory.path().join("ready");
        let terminated = directory.path().join("terminated");
        let script = "trap 'echo term > \"$2\"; exit 0' TERM; : > \"$1\"; while :; do sleep 0.05; done";
        let args = ["-c", script, "rigging-test", ready.to_str().expect("utf8"), terminated.to_str().expect("utf8")];
        let run = ProcessCommandRunner.run_output_with_grace("sh", &args, Path::new("/"), &ChannelLabel::Default, Duration::from_secs(30));
        let wait_ready = async {
            while !ready.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            _ = run => panic!("the looping command exited on its own"),
            () = wait_ready => {}
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !terminated.exists() {
            assert!(tokio::time::Instant::now() < deadline, "the dropped command never received SIGTERM");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    // A command that ignores SIGTERM is killed once its grace period passes.
    #[cfg(unix)]
    #[tokio::test]
    async fn graceful_command_ignoring_sigterm_is_killed_after_its_grace() {
        let directory = tempfile::tempdir().expect("directory");
        let pid_file = directory.path().join("pid");
        let script = "trap '' TERM; echo $$ > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; while :; do sleep 0.05; done";
        let args = ["-c", script, "rigging-test", pid_file.to_str().expect("utf8")];
        let grace = Duration::from_millis(300);
        let run = ProcessCommandRunner.run_output_with_grace("sh", &args, Path::new("/"), &ChannelLabel::Default, grace);
        let wait_ready = async {
            while !pid_file.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            _ = run => panic!("the looping command exited on its own"),
            () = wait_ready => {}
        }
        let pid: i32 = std::fs::read_to_string(&pid_file).expect("pid").trim().parse().expect("pid number");
        tokio::time::sleep(grace / 2).await;
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0, "SIGTERM-ignoring command must survive until its grace passes");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        // The escalation task reaps the child, so the PID disappears.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(tokio::time::Instant::now() < deadline, "the command outlived its grace period");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn graceful_command_returns_full_output_and_exit_status() {
        let output = ProcessCommandRunner
            .run_output_with_grace(
                "sh",
                &["-c", "echo out; echo err >&2; exit 3"],
                Path::new("/"),
                &ChannelLabel::Default,
                Duration::from_secs(1),
            )
            .await
            .expect("spawned");
        assert_eq!((output.stdout.as_str(), output.stderr.as_str(), output.exit_code), ("out\n", "err\n", Some(3)));
    }

    #[test]
    fn command_label_enabled_uses_labeler() {
        let label = command_channel_label_with::<true, _>("git", &["status"], &TaskId("task"));
        assert_eq!(label, ChannelLabel::Command("task".to_string()));
    }

    #[test]
    fn command_label_disabled_skips_labeler() {
        let label = command_channel_label_with::<false, _>("git", &["status"], &PanicLabeler);
        assert_eq!(label, ChannelLabel::Default);
    }
}

pub trait EnvVars: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;

    /// Lossless environment value for filesystem paths. Implementations backed
    /// by an OS environment must override this with its native string lookup.
    fn get_os(&self, key: &str) -> Option<std::ffi::OsString> {
        self.get(key).map(Into::into)
    }

    fn host_os(&self) -> &str {
        std::env::consts::OS
    }
}

pub struct ProcessEnvVars;

impl EnvVars for ProcessEnvVars {
    fn get_os(&self, key: &str) -> Option<std::ffi::OsString> {
        std::env::var_os(key)
    }
    fn get(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
}

pub mod discovery;

#[cfg(test)]
mod guard_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    // The guard is a fake at the subprocess boundary. A rejected command must
    // never spawn, regardless of which execution entry point the caller uses.
    struct Reject(Arc<AtomicUsize>);
    #[async_trait]
    impl CommandGuard for Reject {
        fn scratch_namespace(&self) -> &str {
            "consumer"
        }
        async fn check(&self, _: &str, _: &[&str], _: &Path) -> Result<(), String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err("policy refusal".into())
        }
    }

    // Every spawn seam consults the same consumer policy, including deadlines,
    // streaming input/output, long-lived processes and existence probes.
    #[tokio::test]
    async fn every_process_spawn_obeys_the_guard() {
        let calls = Arc::new(AtomicUsize::new(0));
        let runner = ProcessRunner::new(Reject(calls.clone()));
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let label = ChannelLabel::Default;
        let cmd = "a-command-that-must-never-be-spawned";
        let timeout = Duration::from_secs(1);
        assert_eq!(runner.run(cmd, &[], cwd, &label).await.unwrap_err(), "policy refusal");
        assert_eq!(runner.run_with_timeout(cmd, &[], cwd, &label, timeout).await.unwrap_err(), "policy refusal");
        assert_eq!(runner.run_output(cmd, &[], cwd, &label).await.err().unwrap(), "policy refusal");
        assert_eq!(runner.run_output_with_grace(cmd, &[], cwd, &label, timeout).await.err().unwrap(), "policy refusal");
        assert_eq!(runner.spawn_long_lived(cmd, &[], cwd, &label).await.err().unwrap(), "policy refusal");
        assert_eq!(runner.run_with_input(cmd, &[], cwd, &label, Cow::Borrowed(b"secret")).await.unwrap_err(), "policy refusal");
        let path = cwd.join("file");
        assert_eq!(runner.run_to_file(cmd, &[], cwd, &path).await.unwrap_err(), "policy refusal");
        assert_eq!(runner.run_from_file(cmd, &[], cwd, &path).await.unwrap_err(), "policy refusal");
        assert!(!runner.exists(cmd, &[]).await);
        assert_eq!(calls.load(Ordering::SeqCst), 9);
        assert!(!path.exists());
        assert_eq!(runner.writable_scratch_base(Some(cwd), &path).await.unwrap(), path);
        assert_eq!(runner.scratch_namespace(), "consumer");
    }
}
