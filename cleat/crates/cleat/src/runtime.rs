use std::{
    env, fmt, fs,
    path::{Path, PathBuf},
};

use cleat_protocol::vt::{TerminalColors, VtEngineKind};
use uuid::Uuid;

const SESSION_ROOT_DIR: &str = "cleat";
const SESSIONS_DIR: &str = "sessions";
const PROCESS_SOCKET_PREFIX: &str = "s.";
pub const RUNTIME_DIR_ENV: &str = "CLEAT_RUNTIME_DIR";
pub const AMBIENT_DAEMON_ENV: &str = "CLEAT_DAEMON";
pub const AMBIENT_SESSION_ENV: &str = "CLEAT_SESSION";
/// Coordinates a session's program never inherits from outside. The last is the
/// previous release's, which carried a process number.
pub const AMBIENT_COORDINATE_ENV_NAMES: [&str; 4] = [RUNTIME_DIR_ENV, AMBIENT_DAEMON_ENV, AMBIENT_SESSION_ENV, "CLEAT_OUTPUT_DAEMON"];
pub const DEFAULT_DAEMON_NAME: &str = "default";
pub const DEFAULT_TERMINAL_COLS: u16 = 80;
pub const DEFAULT_TERMINAL_ROWS: u16 = 24;

pub fn validate_environment(environment: &[(String, String)]) -> Result<(), String> {
    for (name, value) in environment {
        if name.is_empty() || name.contains('\0') || name.contains('=') {
            return Err("environment name must be non-empty and contain neither '=' nor NUL".to_string());
        }
        if value.contains('\0') {
            return Err("environment value must not contain NUL".to_string());
        }
        if AMBIENT_COORDINATE_ENV_NAMES.iter().any(|reserved| name.eq_ignore_ascii_case(reserved)) {
            return Err(format!("{name} is managed by cleat and cannot be overridden"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self { cols: DEFAULT_TERMINAL_COLS, rows: DEFAULT_TERMINAL_ROWS }
    }
}

impl fmt::Display for TerminalSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{}", self.cols, self.rows)
    }
}

/// Policy for the environment passed to the child before shell startup.
/// Kept separate from entries so future transparent/provider modes share one policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildEnvironmentPolicy {
    #[default]
    Inherit,
    Declared,
}

impl ChildEnvironmentPolicy {
    /// Select the baseline once for all native spawn adapters.
    pub(crate) fn base_environment(self) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        match self {
            Self::Inherit => env::vars_os().collect(),
            Self::Declared => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionMetadata {
    pub id: String,
    pub vt_engine: VtEngineKind,
    pub cwd: Option<PathBuf>,
    pub cmd: Option<String>,
    /// Program and arguments executed directly, with no shell or login
    /// profile. Exclusive with `cmd`; see [`SessionMetadata::program`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub environment_policy: ChildEnvironmentPolicy,
    /// Explicit environment entries supplied when the session was launched.
    #[serde(default)]
    pub environment: Vec<(String, String)>,
    pub record: bool,
    pub initial_size: TerminalSize,
    pub colors: TerminalColors,
}

/// What a session runs, as each native spawn adapter sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionProgram<'a> {
    /// The user's interactive shell (POSIX `$SHELL`, Windows PowerShell).
    Shell,
    /// A command line for the platform shell: `$SHELL -lc` or `cmd.exe /D /C`.
    ShellCommand(&'a str),
    /// A program and its arguments, executed without a shell or profile.
    Argv(&'a [String]),
}

impl SessionMetadata {
    pub fn program(&self) -> SessionProgram<'_> {
        match (&self.argv, &self.cmd) {
            (Some(argv), _) => SessionProgram::Argv(argv),
            (None, Some(cmd)) => SessionProgram::ShellCommand(cmd),
            (None, None) => SessionProgram::Shell,
        }
    }
}

/// Reject a session that names both a shell command and an argv, or an argv
/// that cannot be executed.
pub fn validate_program(cmd: Option<&str>, argv: Option<&[String]>) -> Result<(), String> {
    let Some(argv) = argv else {
        return Ok(());
    };
    if cmd.is_some() {
        return Err("a session takes either a shell command or an argv, not both".to_string());
    }
    match argv.first() {
        None => return Err("argv must name a program".to_string()),
        Some(program) if program.is_empty() => return Err("argv program must not be empty".to_string()),
        Some(_) => {}
    }
    if argv.iter().any(|arg| arg.contains('\0')) {
        return Err("argv must not contain NUL".to_string());
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct RuntimeLayout {
    root: PathBuf,
    daemon_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmbientSessionCoordinates {
    runtime_root: PathBuf,
    daemon_name: String,
    session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DaemonCoordinates {
    pub alive: bool,
    pub drain_state: String,
    pub build: Option<cleat_protocol::build_info::BuildInfo>,
    pub name: String,
    pub runtime_root: PathBuf,
}

impl AmbientSessionCoordinates {
    pub fn runtime_root(&self) -> &Path {
        &self.runtime_root
    }

    pub fn daemon_name(&self) -> &str {
        &self.daemon_name
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn child_environment(&self) -> [(&'static str, &std::ffi::OsStr); 3] {
        [
            (RUNTIME_DIR_ENV, self.runtime_root.as_os_str()),
            (AMBIENT_DAEMON_ENV, std::ffi::OsStr::new(&self.daemon_name)),
            (AMBIENT_SESSION_ENV, std::ffi::OsStr::new(&self.session_id)),
        ]
    }
}

/// The daemon the environment names, or the default. A value from before one
/// name per daemon may carry a process number, which says nothing now.
pub(crate) fn ambient_daemon_name(value: Option<String>) -> String {
    let mut name = value.unwrap_or_else(|| DEFAULT_DAEMON_NAME.to_owned());
    name.truncate(name.find('@').unwrap_or(name.len()));
    name
}

pub fn ambient_session_coordinates() -> Result<Option<AmbientSessionCoordinates>, String> {
    let Some(id) = std::env::var(AMBIENT_SESSION_ENV).ok().filter(|id| !id.is_empty()) else { return Ok(None) };
    let daemon = ambient_daemon_name(std::env::var(AMBIENT_DAEMON_ENV).ok());
    RuntimeLayout::discover()?.with_daemon(daemon)?.session_coordinates(&id).map(Some)
}

impl RuntimeLayout {
    pub fn discover() -> Result<Self, String> {
        Ok(Self {
            root: discover_runtime_root(env::var_os(RUNTIME_DIR_ENV), env::var_os("XDG_STATE_HOME"), platform_state_dir())?,
            daemon_name: DEFAULT_DAEMON_NAME.to_string(),
        })
    }

    pub fn new(root: PathBuf) -> Self {
        Self { root, daemon_name: DEFAULT_DAEMON_NAME.to_string() }
    }

    pub fn with_daemon(mut self, daemon_name: String) -> Result<Self, String> {
        validate_daemon_name(&daemon_name)?;
        self.daemon_name = daemon_name;
        Ok(self)
    }

    /// The layout of one directory of the import, whose name no daemon can have.
    pub(crate) fn numbered(&self, name: String) -> Self {
        Self { root: self.root.clone(), daemon_name: name }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn daemon_name(&self) -> &str {
        &self.daemon_name
    }

    pub fn session_coordinates(&self, session_id: &str) -> Result<AmbientSessionCoordinates, String> {
        let runtime_root = if self.root.is_absolute() {
            self.root.clone()
        } else {
            env::current_dir().map_err(|err| format!("resolve relative runtime root {}: {err}", self.root.display()))?.join(&self.root)
        };
        Ok(AmbientSessionCoordinates { runtime_root, daemon_name: self.daemon_name.clone(), session_id: session_id.to_string() })
    }

    /// The daemon's one directory. Every process that serves the daemon works in it.
    pub fn daemon_dir(&self) -> PathBuf {
        let directory = self.root.join(&self.daemon_name);
        // Until the first update, an alias of the previous release is here.
        #[cfg(windows)]
        let directory = crate::numbered_layout::follow_alias(directory);
        directory
    }

    /// Serializes the processes that take over this daemon, and nothing else.
    pub(crate) fn lock_takeover(&self) -> Result<fs::File, String> {
        self.lock(&format!(".{}.lock", self.daemon_name))
    }

    /// Held by an update command from start to report.
    pub(crate) fn lock_update(&self) -> Result<fs::File, String> {
        self.lock(&format!(".{}.update.lock", self.daemon_name))
    }

    fn lock(&self, name: &str) -> Result<fs::File, String> {
        self.ensure_root()?;
        let path = self.root.join(name);
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|err| format!("open {}: {err}", path.display()))?;
        crate::deadline::lock(&lock).map_err(|err| format!("lock {}: {err}", path.display()))?;
        Ok(lock)
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.daemon_dir().join(SESSIONS_DIR)
    }

    pub fn session_dir(&self, id: &str) -> PathBuf {
        crate::numbered_layout::follow(self.sessions_dir().join(crate::session_name::directory_for(id)))
    }

    /// The daemon's one public socket.
    pub fn socket_path(&self) -> PathBuf {
        self.daemon_dir().join("socket")
    }

    /// The socket only the process `pid` listens on.
    pub(crate) fn process_socket_path(&self, pid: u32) -> PathBuf {
        self.daemon_dir().join(format!("{PROCESS_SOCKET_PREFIX}{pid}"))
    }

    /// Every process that left a private socket here, alive or not.
    pub(crate) fn process_ids(&self) -> Vec<u32> {
        let Ok(entries) = fs::read_dir(self.daemon_dir()) else { return Vec::new() };
        let mut pids: Vec<u32> =
            entries.flatten().filter_map(|entry| entry.file_name().to_str()?.strip_prefix(PROCESS_SOCKET_PREFIX)?.parse().ok()).collect();
        pids.sort_unstable();
        pids
    }

    /// Point the public socket at the process `pid`, atomically.
    pub(crate) fn publish_process(&self, pid: u32) -> Result<(), String> {
        let private = self.process_socket_path(pid);
        let temporary = self.daemon_dir().join(format!(".socket-{}", Uuid::new_v4()));
        #[cfg(unix)]
        let prepared = std::os::unix::fs::symlink(private.file_name().expect("process socket name"), &temporary);
        // The marker file already names the pipe; a copy names the same one.
        #[cfg(not(unix))]
        let prepared = fs::copy(&private, &temporary).map(|_| ());
        prepared.and_then(|()| fs::rename(&temporary, self.socket_path())).map_err(|err| {
            let _ = fs::remove_file(&temporary);
            format!("publish {}: {err}", self.socket_path().display())
        })?;
        // Read by clients of the previous release, which take a missing or
        // stale registration for a dead daemon.
        let temporary = self.daemon_dir().join(format!(".daemon.pid-{}", Uuid::new_v4()));
        fs::write(&temporary, pid.to_string()).and_then(|()| fs::rename(&temporary, self.daemon_pid_path())).map_err(|err| {
            let _ = fs::remove_file(&temporary);
            format!("write daemon pid: {err}")
        })
    }

    pub fn daemon_pid_path(&self) -> PathBuf {
        self.daemon_dir().join("daemon.pid")
    }

    pub fn foreground_path(&self, id: &str) -> PathBuf {
        self.session_dir(id).join("foreground")
    }

    pub fn ensure_root(&self) -> Result<(), String> {
        fs::create_dir_all(&self.root).map_err(|err| format!("create runtime root {}: {err}", self.root.display()))
    }

    pub fn ensure_daemon_dirs(&self) -> Result<(), String> {
        fs::create_dir_all(self.sessions_dir()).map_err(|err| format!("create daemon directory {}: {err}", self.daemon_dir().display()))
    }

    pub fn create_session(
        &self,
        id: Option<String>,
        vt_engine: VtEngineKind,
        cwd: Option<PathBuf>,
        cmd: Option<String>,
    ) -> Result<SessionMetadata, String> {
        self.ensure_daemon_dirs()?;

        let id = id.unwrap_or_else(|| format!("session-{}", Uuid::new_v4()));
        crate::session_name::validate_session_name(&id)?;
        let dir = self.session_dir(&id);
        fs::create_dir_all(&dir).map_err(|err| format!("create session dir {}: {err}", dir.display()))?;
        ensure_hosting_epoch(&dir)?;
        Ok(self.session_metadata(id, vt_engine, cwd, cmd))
    }

    pub fn session_metadata(&self, id: String, vt_engine: VtEngineKind, cwd: Option<PathBuf>, cmd: Option<String>) -> SessionMetadata {
        SessionMetadata {
            id,
            vt_engine,
            cwd,
            cmd,
            argv: None,
            tags: Vec::new(),
            environment_policy: crate::runtime::ChildEnvironmentPolicy::Inherit,
            environment: Vec::new(),
            record: false,
            initial_size: TerminalSize::default(),
            colors: TerminalColors::default(),
        }
    }

    pub fn remove_session(&self, id: &str) -> Result<(), String> {
        let dir = self.session_dir(id);
        if !dir.exists() {
            return Ok(());
        }
        fs::remove_dir_all(&dir).map_err(|err| format!("remove session dir {}: {err}", dir.display()))
    }
}

pub fn discoverable_runtime_roots() -> Vec<PathBuf> {
    discoverable_runtime_roots_from(env::var_os(RUNTIME_DIR_ENV), env::var_os("XDG_STATE_HOME"), platform_state_dir())
}

fn discoverable_runtime_roots_from(
    ambient_root: Option<std::ffi::OsString>,
    xdg_state_home: Option<std::ffi::OsString>,
    platform_state_dir: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(root) = ambient_root {
        roots.push(PathBuf::from(root));
    }
    if let Some(xdg_state_home) = xdg_state_home.map(PathBuf::from).filter(|path| path.is_absolute()) {
        roots.push(xdg_state_home.join(SESSION_ROOT_DIR));
    }
    if let Some(platform_state_dir) = platform_state_dir {
        roots.push(platform_state_dir.join(SESSION_ROOT_DIR));
    }
    roots.sort();
    roots.dedup();
    roots
}

pub fn validate_runtime_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("name must not be empty".to_string());
    }
    if name == "." || name == ".." {
        return Err(format!("invalid filesystem-safe name: {name}"));
    }
    if name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')) {
        Ok(())
    } else {
        Err(format!("invalid filesystem-safe name: {name}"))
    }
}

pub fn normalize_tags(tags: &mut Vec<String>) {
    tags.sort();
    tags.dedup();
}

fn discover_runtime_root(
    explicit_root: Option<std::ffi::OsString>,
    xdg_state_home: Option<std::ffi::OsString>,
    platform_state_dir: Option<PathBuf>,
) -> Result<PathBuf, String> {
    if let Some(explicit_root) = explicit_root {
        return Ok(PathBuf::from(explicit_root));
    }
    if let Some(xdg_state_home) = xdg_state_home.map(PathBuf::from).filter(|path| path.is_absolute()) {
        return Ok(xdg_state_home.join(SESSION_ROOT_DIR));
    }
    if let Some(platform_state_dir) = platform_state_dir {
        return Ok(platform_state_dir.join(SESSION_ROOT_DIR));
    }
    Err("unable to discover a persistent cleat state directory; set CLEAT_RUNTIME_DIR or an absolute XDG_STATE_HOME".to_string())
}

#[cfg(windows)]
fn platform_state_dir() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA").map(PathBuf::from).filter(|path| path.is_absolute())
}

#[cfg(not(windows))]
fn platform_state_dir() -> Option<PathBuf> {
    env::var_os("HOME").map(PathBuf::from).filter(|path| path.is_absolute()).map(|home| home.join(".local/state"))
}

pub fn validate_daemon_name(name: &str) -> Result<(), String> {
    if let Some((logical, _)) = name.split_once('@') {
        return Err(format!("invalid daemon name {name}: a daemon has one name, without a number; use {logical}"));
    }
    validate_runtime_name(name)
}

pub fn hosting_epoch(dir: &Path) -> Result<u64, String> {
    match fs::read_to_string(dir.join("epoch")) {
        Ok(value) => value.trim().parse::<u64>().ok().filter(|v| *v > 0).ok_or_else(|| "invalid hosting epoch".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(1),
        Err(e) => Err(format!("read hosting epoch: {e}")),
    }
}

pub(crate) fn ensure_hosting_epoch(dir: &Path) -> Result<(), String> {
    use std::io::Write;
    match fs::OpenOptions::new().write(true).create_new(true).open(dir.join("epoch")) {
        Ok(mut file) => file.write_all(b"1\n").map_err(|e| format!("write hosting epoch: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => hosting_epoch(dir).map(|_| ()),
        Err(e) => Err(format!("create hosting epoch: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use std::{ffi::OsString, path::PathBuf};

    use super::{discover_runtime_root, validate_environment, RuntimeLayout, AMBIENT_DAEMON_ENV, AMBIENT_SESSION_ENV, RUNTIME_DIR_ENV};

    #[test]
    fn session_environment_rejects_reserved_ambient_coordinates() {
        for name in [RUNTIME_DIR_ENV, AMBIENT_DAEMON_ENV, AMBIENT_SESSION_ENV, "CLEAT_OUTPUT_DAEMON", "cleat_daemon", "cleat_output_daemon"]
        {
            let err = validate_environment(&[(name.to_string(), "spoofed".to_string())]).expect_err("reject reserved environment");
            assert!(err.contains("managed by cleat"), "{err}");
        }
    }

    #[test]
    fn relative_layout_defines_absolute_child_coordinates() {
        let coordinates = RuntimeLayout::new(PathBuf::from("relative/private-state"))
            .with_daemon("agent-loop".to_string())
            .expect("named daemon")
            .session_coordinates("worker")
            .expect("session coordinates");

        assert!(coordinates.runtime_root().is_absolute());
        assert!(coordinates.runtime_root().ends_with("relative/private-state"));
        assert_eq!(
            coordinates.child_environment().map(|(name, value)| (name, value.to_string_lossy().into_owned())),
            [
                (RUNTIME_DIR_ENV, coordinates.runtime_root().display().to_string()),
                (AMBIENT_DAEMON_ENV, "agent-loop".to_string()),
                (AMBIENT_SESSION_ENV, "worker".to_string()),
            ]
        );
    }

    #[test]
    fn discover_runtime_root_prefers_explicit_root() {
        let root = discover_runtime_root(
            Some(OsString::from("/custom/root")),
            Some(OsString::from("/xdg/state")),
            Some(PathBuf::from("/home/test/.local/state")),
        )
        .expect("discover explicit root");
        assert_eq!(root, PathBuf::from("/custom/root"));
    }

    #[test]
    fn discover_runtime_root_prefers_xdg_state_home() {
        let state_home = PathBuf::from(if cfg!(windows) { "C:/xdg/state" } else { "/xdg/state" });
        let root = discover_runtime_root(None, Some(state_home.clone().into_os_string()), Some(PathBuf::from("/home/test/.local/state")))
            .expect("discover XDG state home");
        assert_eq!(root, state_home.join("cleat"));
    }

    #[test]
    fn discover_runtime_root_uses_platform_state_directory() {
        let root =
            discover_runtime_root(None, None, Some(PathBuf::from("/home/test/.local/state"))).expect("discover platform state directory");
        assert_eq!(root, PathBuf::from("/home/test/.local/state/cleat"));
    }

    #[test]
    fn discover_runtime_root_ignores_relative_xdg_state_home() {
        let root = discover_runtime_root(None, Some(OsString::from("relative/state")), Some(PathBuf::from("/home/test/.local/state")))
            .expect("fall back from relative XDG state home");
        assert_eq!(root, PathBuf::from("/home/test/.local/state/cleat"));
    }

    #[test]
    fn discover_runtime_root_requires_a_persistent_state_directory() {
        let err = discover_runtime_root(None, None, None).expect_err("discovery must not place daemon state in a temporary directory");
        assert!(err.contains("CLEAT_RUNTIME_DIR"), "{err}");
        assert!(err.contains("XDG_STATE_HOME"), "{err}");
    }
}
