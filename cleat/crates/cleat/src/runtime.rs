use std::{
    env, fmt, fs,
    path::{Path, PathBuf},
};

use cleat_protocol::vt::{TerminalColors, VtEngineKind};
use uuid::Uuid;

const SESSION_ROOT_DIR: &str = "cleat";
const SESSIONS_DIR: &str = "sessions";
pub const RUNTIME_DIR_ENV: &str = "CLEAT_RUNTIME_DIR";
pub const AMBIENT_DAEMON_ENV: &str = "CLEAT_DAEMON";
pub const AMBIENT_SESSION_ENV: &str = "CLEAT_SESSION";
pub const OUTPUT_DAEMON_ENV: &str = "CLEAT_OUTPUT_DAEMON";
pub const AMBIENT_COORDINATE_ENV_NAMES: [&str; 4] = [RUNTIME_DIR_ENV, AMBIENT_DAEMON_ENV, AMBIENT_SESSION_ENV, OUTPUT_DAEMON_ENV];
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
    output_daemon: String,
    runtime_root: PathBuf,
    daemon_name: String,
    session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DaemonCoordinates {
    pub generation: Option<u64>,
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

    pub fn output_daemon_name(&self) -> &str {
        &self.output_daemon
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn child_environment(&self) -> [(&'static str, &std::ffi::OsStr); 4] {
        [
            (RUNTIME_DIR_ENV, self.runtime_root.as_os_str()),
            (AMBIENT_DAEMON_ENV, std::ffi::OsStr::new(&self.daemon_name)),
            (AMBIENT_SESSION_ENV, std::ffi::OsStr::new(&self.session_id)),
            (OUTPUT_DAEMON_ENV, std::ffi::OsStr::new(&self.output_daemon)),
        ]
    }
}

pub fn ambient_session_coordinates() -> Result<Option<AmbientSessionCoordinates>, String> {
    let Some(id) = std::env::var(AMBIENT_SESSION_ENV).ok().filter(|id| !id.is_empty()) else { return Ok(None) };
    let daemon = std::env::var(AMBIENT_DAEMON_ENV).unwrap_or_else(|_| DEFAULT_DAEMON_NAME.to_owned());
    let mut coordinates = RuntimeLayout::discover()?.with_daemon(daemon)?.session_coordinates(&id)?;
    if let Ok(physical) = std::env::var(OUTPUT_DAEMON_ENV) {
        validate_daemon_name(&physical)?;
        coordinates.output_daemon = physical;
    }
    Ok(Some(coordinates))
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
        Ok(AmbientSessionCoordinates {
            output_daemon: self.resolved()?.daemon_name,
            runtime_root,
            daemon_name: self.logical_name().to_string(),
            session_id: session_id.to_string(),
        })
    }

    /// The logical name remains stable across daemon generations.
    pub fn logical_name(&self) -> &str {
        self.daemon_name.split('@').next().unwrap_or(&self.daemon_name)
    }

    pub fn generation(&self) -> Option<u64> {
        generation_from_daemon_dir(&self.daemon_dir())
    }

    pub fn daemon_dir(&self) -> PathBuf {
        if self.daemon_name.ends_with("@legacy") {
            return self.root.join(self.logical_name());
        }
        let path = self.alias_path();
        if self.daemon_name.contains('@') {
            return path;
        }
        let target = fs::read_link(&path)
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned))
            .or_else(|| fs::read_to_string(&path).ok().map(|s| s.trim().to_string()));
        if let Some(target) = target {
            if validate_daemon_name(&target).is_ok() && target.starts_with(&format!("{}@", self.daemon_name)) {
                return self.root.join(target);
            }
        }
        path
    }

    /// Freeze a resolved alias before a host begins using its paths.
    pub fn resolved(&self) -> Result<Self, String> {
        let name = self.daemon_dir().file_name().and_then(|n| n.to_str()).ok_or("invalid daemon path")?.to_string();
        self.clone().with_daemon(if name.contains('@') { name } else { format!("{name}@legacy") })
    }

    pub fn generation_names(&self) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        if !self.root.exists() {
            return Ok(names);
        }
        for entry in fs::read_dir(&self.root).map_err(|e| format!("read runtime root: {e}"))? {
            let entry = entry.map_err(|e| format!("read runtime entry: {e}"))?;
            if !entry.file_type().map_err(|e| e.to_string())?.is_dir() || !entry.path().join(SESSIONS_DIR).is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if validate_daemon_name(&name).is_ok()
                && (name == self.daemon_name
                    || (self.daemon_name.ends_with("@legacy") && name == self.logical_name())
                    || (!self.daemon_name.contains('@') && name.starts_with(&format!("{}@", self.daemon_name))))
            {
                names.push(if name.contains('@') { name } else { format!("{name}@legacy") });
            }
        }
        names.sort();
        Ok(names)
    }

    /// Serialize adoption/allocation, while the socket bind still elects the host.
    pub fn prepare_generation(&self) -> Result<Self, String> {
        crate::platform::ipc::validate_session_socket_path(&self.socket_path())?;
        self.ensure_root()?;
        if self.daemon_name.contains('@') {
            let lease = self.try_lock_daemon_lifetime()?;
            crate::generation_recovery::GenerationRecovery::load(self)?.check_start(self)?;
            if lease.is_some() {
                self.ensure_daemon_dirs()?;
            }
            return Ok(self.clone());
        }
        let _lock = self.lock_generations()?;
        let alias = self.root.join(&self.daemon_name);
        let sidecar = self.root.join(format!(".{}.current", self.logical_name()));
        let legacy = alias.is_dir() && !alias.is_symlink() && !sidecar.exists() && !sidecar.is_symlink();
        let mut current = self.resolved()?;
        // Recover an absent alias without starting a successor to a live host.
        if !legacy && current.generation().is_none() {
            if let Some(generation) = self.generation_names()?.iter().filter_map(|n| n.rsplit_once('@')?.1.parse::<u64>().ok()).max() {
                self.set_current_generation(generation)?;
                current = self.resolved()?;
            }
        }
        if legacy {
            let alive =
                current.daemon_pid_path().exists() && crate::platform::daemon::is_session_daemon_alive(self.root(), current.daemon_name());
            if alive || crate::platform::ipc::try_connect_session_stream(&current.socket_path()).is_ok() {
                return Ok(current);
            }
            let adopted = self.root.join(format!("{}@1", self.daemon_name));
            if adopted.exists() {
                return Err(format!("cannot adopt legacy daemon: {} already exists", adopted.display()));
            }
            fs::rename(&alias, &adopted).map_err(|e| format!("adopt legacy daemon: {e}"))?;
            // Its stale registration must not immediately advance the adopted generation.
            let _ = fs::remove_file(adopted.join("daemon.pid"));
            self.set_current_generation(1)?;
            return self.resolved();
        }
        if current.generation().is_some()
            && current.daemon_dir().is_dir()
            && crate::platform::daemon::is_session_daemon_alive(self.root(), current.daemon_name())
        {
            return Ok(current);
        }
        let next_layout = self.allocate_generation()?;
        self.set_current_generation(next_layout.generation().ok_or("missing allocated generation")?)?;
        Ok(next_layout)
    }

    /// Held across allocation, startup, health verification and alias publication.
    pub(crate) fn lock_generations(&self) -> Result<fs::File, String> {
        self.ensure_root()?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(format!(".{}.generation.lock", self.logical_name())))
            .map_err(|e| format!("open generation lock: {e}"))?;
        lock.lock().map_err(|e| format!("lock generation: {e}"))?;
        Ok(lock)
    }

    /// Reserve the next directory without publishing it. Caller holds the layout lock.
    pub(crate) fn allocate_generation(&self) -> Result<Self, String> {
        self.allocate_generation_using(false)
    }

    pub(crate) fn allocate_unpublished_generation(&self) -> Result<Self, String> {
        self.allocate_generation_using(true)
    }

    fn allocate_generation_using(&self, unpublished: bool) -> Result<Self, String> {
        let mut recovery = crate::generation_recovery::GenerationRecovery::load(self)?;
        let next = self
            .generation_names()?
            .iter()
            .filter_map(|n| n.rsplit_once('@')?.1.parse::<u64>().ok())
            .chain(self.generation())
            .chain(Some(recovery.high_water))
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("daemon generation exhausted")?;
        recovery.high_water = next;
        if unpublished {
            recovery.unpublished.insert(next);
        }
        recovery.save(self)?;
        let next_layout = self.clone().with_daemon(format!("{}@{next}", self.logical_name()))?;
        next_layout.ensure_daemon_dirs()?;
        Ok(next_layout)
    }

    // A live legacy host owns <name>/ and may keep reopening files there. Never
    // move it. Use a sidecar alias while that directory exists.
    fn alias_path(&self) -> PathBuf {
        let path = self.root.join(&self.daemon_name);
        if !self.daemon_name.contains('@') && path.is_dir() && !path.is_symlink() {
            let sidecar = self.root.join(format!(".{}.current", self.logical_name()));
            if sidecar.exists() || sidecar.is_symlink() {
                return sidecar;
            }
        }
        path
    }

    /// Publish a current generation atomically. The caller serializes generation changes.
    pub fn set_current_generation(&self, generation: u64) -> Result<(), String> {
        if generation == 0 {
            return Err("generation must be positive".into());
        }
        let target = format!("{}@{generation}", self.logical_name());
        let temporary = self.root.join(format!(".alias-{}", Uuid::new_v4()));
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &temporary).map_err(|e| format!("create daemon alias: {e}"))?;
        #[cfg(not(unix))]
        fs::write(&temporary, format!("{target}\n")).map_err(|e| format!("write daemon alias: {e}"))?;
        let mut alias = self.root.join(self.logical_name());
        if alias.is_dir() && !alias.is_symlink() {
            alias = self.root.join(format!(".{}.current", self.logical_name()));
        }
        let result = fs::rename(&temporary, alias).map_err(|e| format!("publish daemon alias: {e}"));
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result?;
        // Retirement may be acknowledged immediately after this returns. Make
        // publication durable before its recovery intent can be cleared.
        #[cfg(unix)]
        fs::File::open(&self.root).and_then(|dir| dir.sync_all()).map_err(|e| format!("sync daemon alias: {e}"))?;
        Ok(())
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.daemon_dir().join(SESSIONS_DIR)
    }

    pub fn session_dir(&self, id: &str) -> PathBuf {
        self.sessions_dir().join(crate::session_name::directory_for(id))
    }

    pub fn socket_path(&self) -> PathBuf {
        self.daemon_dir().join("socket")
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

pub(crate) fn generation_from_daemon_dir(dir: &Path) -> Option<u64> {
    dir.file_name()?.to_str()?.rsplit_once('@')?.1.parse().ok()
}

/// Validate a logical daemon name or an explicit positive generation.
pub fn validate_daemon_name(name: &str) -> Result<(), String> {
    if let Some((logical, generation)) = name.rsplit_once('@') {
        validate_runtime_name(logical)?;
        if generation == "legacy" {
            return Ok(());
        }
        let value = generation.parse::<u64>().map_err(|_| format!("invalid daemon generation: {name}"))?;
        if value == 0 || value.to_string() != generation {
            return Err(format!("invalid daemon generation: {name}"));
        }
        Ok(())
    } else {
        validate_runtime_name(name)
    }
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

    use super::{
        discover_runtime_root, validate_environment, RuntimeLayout, AMBIENT_DAEMON_ENV, AMBIENT_SESSION_ENV, OUTPUT_DAEMON_ENV,
        RUNTIME_DIR_ENV,
    };

    #[test]
    fn session_environment_rejects_reserved_ambient_coordinates() {
        for name in [RUNTIME_DIR_ENV, AMBIENT_DAEMON_ENV, AMBIENT_SESSION_ENV, OUTPUT_DAEMON_ENV, "cleat_daemon", "cleat_output_daemon"] {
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
                (OUTPUT_DAEMON_ENV, "agent-loop@legacy".to_string()),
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
