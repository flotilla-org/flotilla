//! A program kept running for one OS account by that system's own service
//! manager: a systemd user unit on Linux, a launchd LaunchAgent on macOS, and a
//! Task Scheduler logon task on Windows, where a real per-user service needs an
//! administrator to install.
//!
//! [`Manager`] installs, removes and reports a [`Service`]. What it installs
//! carries a mark, and it replaces or removes nothing without that mark: a
//! definition someone wrote by hand, or another installer's, is reported and
//! left alone.
//!
//! Every call to `systemctl`, `launchctl`, `schtasks` and PowerShell goes
//! through the [`CommandRunner`] it is given, so a test needs no service
//! manager and all three run on any system.

mod launchd;
mod systemd;
mod task_scheduler;
#[cfg(test)]
mod tests;

use std::{
    fmt::{self, Display, Formatter},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rigging_process::{CommandOutput, CommandRunner, EnvVars, command_channel_label};
use serde::Serialize;
use tokio::time::{Instant, sleep};

/// How long a stopped service may take to end.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(200);

/// What a service is called. These never change once installed: they are how
/// it is found again.
#[derive(Clone, Copy, Debug)]
pub struct Service {
    /// The systemd unit, without `.service`: `tender`.
    pub unit: &'static str,
    /// The launchd label: `work.flotilla.tender`.
    pub label: &'static str,
    /// Begins the Windows task's name, which ends in the account's SID, as
    /// task names are shared by the whole machine: `Tender`.
    pub task: &'static str,
    /// What people read in the system's own lists: `Tender daemon`.
    pub description: &'static str,
    /// The command whose `install` and `uninstall` manage it: `tender service`.
    pub command: &'static str,
}

impl Service {
    /// Marks a definition as this crate's to replace and remove.
    fn mark(&self) -> String {
        format!("Written by `{} install`", self.command)
    }
}

/// What the service runs.
#[derive(Clone, Debug)]
pub struct Program {
    /// An absolute path, best one that outlives an upgrade.
    pub path: PathBuf,
    pub args: Vec<String>,
    /// Added to what the service manager gives every service. A Windows task
    /// cannot carry variables: it gets the account's own, and
    /// [`Manager::install`] refuses if those differ from these.
    pub environment: Vec<(String, String)>,
}

impl Program {
    /// Its path as text, once nothing here would break a definition's lines.
    fn checked(&self) -> Result<&str, String> {
        let path = self.path.to_str().ok_or_else(|| format!("{} is not UTF-8", self.path.display()))?;
        if !self.path.is_absolute() {
            return Err(format!("{path} is not an absolute path"));
        }
        let values = self.environment.iter().flat_map(|(name, value)| [name, value]).chain(&self.args).map(String::as_str);
        match values.chain([path]).find(|value| value.contains(char::is_control)) {
            Some(value) => Err(format!("{value:?} holds a control character")),
            None => Ok(path),
        }
    }
}

#[derive(Serialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Installed {
    No,
    Yes,
    /// Something holds the service's name that this crate did not install.
    ByAnother,
}

#[derive(Serialize, Clone, Debug, Eq, PartialEq)]
pub struct Status {
    pub installed: Installed,
    /// Where its definition is: a file, or a task's name.
    pub definition: Option<String>,
    pub running: bool,
    /// The service manager's own word for its state, such as `failed`.
    pub state: Option<String>,
    /// The running process, where the service manager says.
    pub pid: Option<u32>,
    /// The binary its definition runs.
    pub program: Option<PathBuf>,
}

impl Status {
    fn absent() -> Self {
        Self { installed: Installed::No, definition: None, running: false, state: None, pid: None, program: None }
    }
}

impl Display for Status {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let definition = self.definition.as_deref().unwrap_or("the service manager");
        match self.installed {
            Installed::No => return f.write_str("not installed"),
            Installed::Yes => write!(f, "installed: {definition}")?,
            Installed::ByAnother => write!(f, "installed by something else: {definition}")?,
        }
        match (self.running, self.pid, &self.state) {
            (true, Some(pid), _) => write!(f, "\nrunning: pid {pid}")?,
            (true, None, _) => f.write_str("\nrunning")?,
            (false, _, Some(state)) => write!(f, "\nnot running: {state}")?,
            (false, _, None) => f.write_str("\nnot running")?,
        }
        match &self.program {
            Some(program) => write!(f, "\nbinary: {}", program.display()),
            None => f.write_str("\nbinary: unknown"),
        }
    }
}

enum Platform {
    Systemd,
    Launchd { home: PathBuf, uid: u32 },
    TaskScheduler { sid: String },
}

/// This account's service manager.
pub struct Manager {
    platform: Platform,
    runner: Arc<dyn CommandRunner>,
}

impl Manager {
    pub fn for_this_account(runner: Arc<dyn CommandRunner>, env: &dyn EnvVars) -> Result<Self, String> {
        let platform = match env.host_os() {
            "linux" => Platform::Systemd,
            "macos" => {
                let home = env.get_os("HOME").map(PathBuf::from).filter(|home| home.is_absolute());
                Platform::Launchd { home: home.ok_or("cannot find ~/Library/LaunchAgents: HOME is unset or relative")?, uid: uid()? }
            }
            "windows" => Platform::TaskScheduler { sid: sid()? },
            other => return Err(format!("no service manager is known for {other}")),
        };
        Ok(Self { platform, runner })
    }

    /// Whether the service is installed and running, and what it runs. It
    /// changes nothing.
    pub async fn status(&self, service: &Service) -> Result<Status, String> {
        match &self.platform {
            Platform::Systemd => self.systemd_status(service).await,
            Platform::Launchd { home, uid } => self.launchd_status(service, home, *uid).await,
            Platform::TaskScheduler { sid } => self.task_status(service, sid).await,
        }
    }

    /// Installs the service, to start now and whenever this account logs in,
    /// and says how it is then. Installing again replaces what this installed,
    /// and restarts the service only if its definition changed.
    ///
    /// Fails, having changed nothing, if something else holds its name.
    pub async fn install(&self, service: &Service, program: &Program) -> Result<Status, String> {
        let path = program.checked()?;
        let before = self.ours(service).await?;
        match &self.platform {
            Platform::Systemd => self.systemd_install(service, program, path, &before).await?,
            Platform::Launchd { home, uid } => self.launchd_install(service, program, path, home, *uid, &before).await?,
            Platform::TaskScheduler { sid } => self.task_install(service, program, path, sid, &before).await?,
        }
        self.status(service).await
    }

    /// Stops the service and removes its definition. False if there was none.
    ///
    /// Fails, having changed nothing, if something else holds its name.
    pub async fn uninstall(&self, service: &Service) -> Result<bool, String> {
        let before = self.ours(service).await?;
        if before.installed == Installed::No {
            return Ok(false);
        }
        match &self.platform {
            Platform::Systemd => self.systemd_uninstall(service).await?,
            Platform::Launchd { home, uid } => self.launchd_uninstall(service, home, *uid).await?,
            Platform::TaskScheduler { sid } => self.task_uninstall(service, sid, &before).await?,
        }
        Ok(true)
    }

    /// Where to read why the service does not run.
    pub fn logs(&self, service: &Service) -> String {
        match &self.platform {
            Platform::Systemd => format!("see `journalctl --user -u {}.service`", service.unit),
            Platform::Launchd { home, .. } => format!("see {}", launchd::log(service, home).display()),
            Platform::TaskScheduler { .. } => "a logon task keeps no output: run its program in a terminal to see why".into(),
        }
    }

    /// The service's status, unless something else holds its name.
    async fn ours(&self, service: &Service) -> Result<Status, String> {
        let status = self.status(service).await?;
        if status.installed == Installed::ByAnother {
            return Err(format!(
                "`{} install` did not set up the service that is already here, so nothing was changed. Remove it first, or keep it as it \
                 is.\n{status}",
                service.command
            ));
        }
        Ok(status)
    }

    async fn call(&self, command: &str, args: &[&str]) -> Result<CommandOutput, String> {
        self.runner
            .run_output(command, args, Path::new("/"), &command_channel_label(command, args))
            .await
            .map_err(|error| format!("{command}: {error}"))
    }

    /// The command's stdout, if it succeeds.
    async fn ask(&self, command: &str, args: &[&str]) -> Result<String, String> {
        self.call(command, args).await?.into_result(&format!("{command} {}", args.join(" ")))
    }

    /// Waits until `status` satisfies `done`, or for [`STOP_TIMEOUT`]. True if it did.
    async fn until(&self, service: &Service, done: impl Fn(&Status) -> bool) -> Result<bool, String> {
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            if done(&self.status(service).await?) {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            sleep(POLL).await;
        }
    }
}

/// A definition's text, or `None` if nothing is there. A dangling link is
/// something: it reads as empty.
fn read(path: &Path) -> Result<Option<String>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(path.is_symlink().then(String::new)),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Whether two paths name one file, however each is spelled.
fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// What lies between the first `open` and the `close` after it.
fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(open)?;
    rest.split_once(close).map(|(inner, _)| inner)
}

#[cfg(unix)]
#[expect(clippy::unnecessary_wraps, reason = "it fails off Unix")]
fn uid() -> Result<u32, String> {
    // SAFETY: getuid takes nothing and cannot fail.
    Ok(unsafe { libc::getuid() })
}

#[cfg(not(unix))]
fn uid() -> Result<u32, String> {
    Err("launchd is macOS's".into())
}

#[cfg(windows)]
fn sid() -> Result<String, String> {
    rigging_process::current_user_sid().map_err(|error| format!("this account's SID: {error}"))
}

#[cfg(not(windows))]
fn sid() -> Result<String, String> {
    Err("Task Scheduler is Windows's".into())
}
