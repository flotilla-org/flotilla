//! Runs a helper program for its owner, and leaves nothing of it behind.
//!
//! [`Helper::start`] starts the program and supervises it on the current Tokio runtime. When the
//! owner stops it, drops it or is killed outright, the helper and everything it started end: they
//! are asked first (SIGTERM, on Unix) and killed after [`GRACE`]. Each run is handed to the owner
//! ([`Runs::next`]), which says when it is ready or refuses it, since each asks its helper
//! differently. A helper that ends is started again only if its [`Spec::restart`] says so, or the
//! owner asks ([`Helper::restart`]).
//!
//! What a helper started means its process group on Unix, and its job on Windows. A process that
//! leaves the group (`setsid`, as a daemon does) is no longer the helper's.
//!
//! How each platform does it is in `helper/unix.rs` and `helper/windows.rs`.

mod output;
#[cfg(unix)]
#[path = "helper/unix.rs"]
mod process;
#[cfg(windows)]
#[path = "helper/windows.rs"]
mod process;

use std::{
    ffi::OsString,
    fmt,
    path::PathBuf,
    process::{ExitStatus, Stdio},
    time::Duration,
};

use output::Output;
use process::Process;
use tokio::{
    process::{ChildStdin, ChildStdout, Command},
    select,
    sync::{mpsc, watch},
    time::{Instant, sleep, timeout},
};

/// How long a helper and what it started have to end once asked, before they are killed.
pub const GRACE: Duration = Duration::from_secs(2);
/// The longest wait before a helper is started again.
pub const MAX_DELAY: Duration = Duration::from_secs(30);
/// A run this long has the next wait start over from [`Restart::first`].
pub const STABLE: Duration = Duration::from_secs(30);
/// How long an ended run's last output is waited for, where something still holds its pipes.
const LAST_OUTPUT: Duration = Duration::from_secs(1);

/// The program to run. It has no `Debug`: environment values are never written anywhere.
pub struct Spec {
    pub program: OsString,
    pub args: Vec<OsString>,
    /// The owner's folder where none is named.
    pub folder: Option<PathBuf>,
    /// Variables set (`Some`) or removed (`None`) in the owner's environment.
    pub env: Vec<(OsString, Option<OsString>)>,
    /// Hands the owner the helper's stdin; without it the helper reads nothing.
    pub stdin: bool,
    /// Hands the owner the helper's stdout; without it that goes to the log.
    pub stdout: bool,
    /// Removed before each start: what a killed run leaves in the next one's way, as its socket.
    pub stale: Vec<PathBuf>,
    /// Whether to start it again when it ends; without this it waits to be asked.
    pub restart: Option<Restart>,
}

impl Spec {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            folder: None,
            env: Vec::new(),
            stdin: false,
            stdout: false,
            stale: Vec::new(),
            restart: None,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args).stdout(Stdio::piped()).stderr(Stdio::piped());
        command.stdin(if self.stdin { Stdio::piped() } else { Stdio::null() });
        if let Some(folder) = &self.folder {
            command.current_dir(folder);
        }
        for (name, value) in &self.env {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command
    }
}

/// Starting a helper again: after `first`, doubling to [`MAX_DELAY`].
#[derive(Clone, Copy)]
pub struct Restart {
    pub first: Duration,
    /// Whether a run that ended so is started again; otherwise it waits to be asked.
    pub when: fn(&Ended) -> bool,
}

/// Where a helper's lines go.
pub trait Log: Send + 'static {
    /// A line the helper wrote.
    fn output(&mut self, line: &str);
    /// What became of the helper: how it ended, and when it starts again.
    fn note(&mut self, note: &str);
}

/// Where a helper is, and how many times it has started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub starts: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Started, or about to be, and not yet ready.
    Starting,
    /// The owner has said it is ready.
    Ready,
    /// It ended so, and starts again after this long.
    Waiting(Ended, Duration),
    /// It ended so, and starts again only if asked.
    Ended(Ended),
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub why: Why,
    /// Whether the owner had said it was ready.
    pub ready: bool,
    /// The last whole lines it wrote to the log, some 2 KiB of them.
    pub output: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    NotStarted(String),
    Exited(ExitStatus),
    /// The owner refused it, for this reason.
    Refused(String),
    /// The owner stopped it, or asked for another.
    Stopped,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Why::NotStarted(error) => write!(f, "could not start: {error}"),
            Why::Exited(status) => write!(f, "exited with {status}"),
            Why::Refused(why) => write!(f, "refused: {why}"),
            Why::Stopped => write!(f, "stopped"),
        }
    }
}

/// The owner's hold on a helper. Dropping it ends the helper without waiting for that.
pub struct Helper {
    asks: mpsc::UnboundedSender<Again>,
    status: watch::Receiver<Status>,
}

/// Ends the current run, or the wait, and starts the next at once.
struct Again;

impl Helper {
    /// Starts `spec`'s program, supervised by a task on the current Tokio runtime.
    pub fn start(spec: Spec, log: impl Log) -> (Helper, Runs) {
        let (asks, asked) = mpsc::unbounded_channel();
        let (status, watched) = watch::channel(Status { state: State::Starting, starts: 0 });
        let (runs, next) = mpsc::unbounded_channel();
        tokio::spawn(supervise(spec, log, asked, status, runs));
        (Helper { asks, status: watched }, Runs(next))
    }

    /// Where it is, now and as that changes. It closes once a dropped helper has ended.
    pub fn status(&self) -> watch::Receiver<Status> {
        self.status.clone()
    }

    /// Ends the current run and starts the next at once; starts one that waits.
    pub fn restart(&self) {
        let _ = self.asks.send(Again);
    }

    /// Ends the helper and everything it started, and returns once they have ended.
    pub async fn stop(self) {
        let Helper { asks, mut status } = self;
        drop(asks);
        while status.changed().await.is_ok() {}
    }
}

/// Ends a helper that outlived its owner, and what it started: `pid` is any process of it. That
/// happens on Unix when its guardian is killed before the owner is. The caller knows that the
/// owner is gone; a process of the caller's own group is refused.
#[cfg(unix)]
pub async fn end_left(pid: i32) -> std::io::Result<()> {
    process::end_left(pid).await
}

/// Each run of a helper in turn.
pub struct Runs(mpsc::UnboundedReceiver<Result<Run, Ended>>);

impl Runs {
    /// The next run once it has started, or how the last ended where the next waits to be asked
    /// for. None once the helper is stopped.
    pub async fn next(&mut self) -> Option<Result<Run, Ended>> {
        self.0.recv().await
    }
}

/// One run of a helper, for its owner to speak with it. The owner drops it once it has read what
/// it wants: an ended run waits a moment for that, so what the helper wrote last still counts.
pub struct Run {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    says: mpsc::UnboundedSender<Said>,
    over: watch::Receiver<()>,
}

enum Said {
    Ready,
    Refused(String),
}

impl Run {
    /// Says the helper is ready.
    pub fn ready(&self) {
        let _ = self.says.send(Said::Ready);
    }

    /// Ends the helper, for this reason.
    pub fn refuse(&self, why: impl Into<String>) {
        let _ = self.says.send(Said::Refused(why.into()));
    }

    /// Returns once the helper has exited, or is being ended.
    pub async fn over(&self) {
        let mut over = self.over.clone();
        while over.changed().await.is_ok() {}
    }
}

/// What the owner wants after a run.
enum Next {
    /// What the restart policy says.
    Policy,
    Again,
    Stop,
}

async fn supervise(
    spec: Spec,
    log: impl Log,
    mut asked: mpsc::UnboundedReceiver<Again>,
    status: watch::Sender<Status>,
    runs: mpsc::UnboundedSender<Result<Run, Ended>>,
) {
    let mut output = Output::new(log);
    let set = |state| status.send_modify(|status| status.state = state);
    let first = spec.restart.map_or(Duration::ZERO, |restart| restart.first);
    let mut delay = first;
    loop {
        set(State::Starting);
        for path in &spec.stale {
            let _ = std::fs::remove_file(path);
        }
        let (ended, next, lasted) = match Process::start(&spec) {
            Ok((process, pipes)) => run(process, pipes, &spec, &mut output, &mut asked, &status, &runs).await,
            Err(error) => {
                let error = match &spec.folder {
                    Some(folder) => crate::spawn_error(error, folder),
                    None => error.to_string(),
                };
                (Ended { why: Why::NotStarted(error), ready: false, output: String::new() }, Next::Policy, Duration::ZERO)
            }
        };
        match next {
            Next::Stop => return set(State::Ended(ended)),
            Next::Again => {
                output.log.note("restarted on request");
                set(State::Waiting(ended, Duration::ZERO));
                delay = first;
                continue;
            }
            Next::Policy => {}
        }
        let asked = if spec.restart.is_some_and(|restart| (restart.when)(&ended)) {
            if lasted >= STABLE {
                delay = first;
            }
            output.log.note(&format!("{}; restarting in {delay:?}", ended.why));
            set(State::Waiting(ended, delay));
            select! {
                asked = asked.recv() => asked,
                () = sleep(delay) => {
                    delay = (delay * 2).min(MAX_DELAY);
                    continue;
                }
            }
        } else {
            output.log.note(&ended.why.to_string());
            set(State::Ended(ended.clone()));
            let _ = runs.send(Err(ended));
            asked.recv().await
        };
        if asked.is_none() {
            return status.send_modify(|status| {
                if let State::Waiting(ended, _) = &status.state {
                    status.state = State::Ended(ended.clone());
                }
            });
        }
        delay = first;
    }
}

/// Follows one run to its end, and ends what is left of it.
async fn run(
    mut process: Process,
    pipes: process::Pipes,
    spec: &Spec,
    output: &mut Output<impl Log>,
    asked: &mut mpsc::UnboundedReceiver<Again>,
    status: &watch::Sender<Status>,
    runs: &mpsc::UnboundedSender<Result<Run, Ended>>,
) -> (Ended, Next, Duration) {
    let started = Instant::now();
    let (stdout, logged) = if spec.stdout { (pipes.stdout, None) } else { (None, pipes.stdout) };
    let (says, mut said) = mpsc::unbounded_channel();
    let (running, over) = watch::channel(());
    status.send_modify(|status| status.starts += 1);
    let _ = runs.send(Ok(Run { stdin: pipes.stdin, stdout, says, over }));

    let mut ready = false;
    let mut released = false;
    let mut reading = output.read(pipes.stderr, logged);
    let (mut why, next) = loop {
        let unread = !reading.done;
        select! {
            biased;
            said = said.recv(), if !released => match said {
                Some(Said::Ready) => {
                    ready = true;
                    status.send_modify(|status| status.state = State::Ready);
                }
                Some(Said::Refused(why)) => break (Why::Refused(why), Next::Policy),
                None => released = true,
            },
            asked = asked.recv() => break (Why::Stopped, if asked.is_some() { Next::Again } else { Next::Stop }),
            () = reading.finish(), if unread => {}
            exited = process.exited() => break match exited {
                Ok(status) => (Why::Exited(status), Next::Policy),
                Err(error) => (Why::Refused(format!("its exit could not be read: {error}")), Next::Policy),
            },
        }
    };
    let lasted = started.elapsed();
    drop(running);
    process.end(&mut reading).await;

    // What the helper wrote last still counts: its output, and what the owner made of it.
    let last = async {
        while !(reading.done && released) {
            let unread = !reading.done;
            select! {
                biased;
                said = said.recv(), if !released => match said {
                    Some(Said::Ready) => ready = true,
                    Some(Said::Refused(refused)) if matches!(why, Why::Exited(_)) => why = Why::Refused(refused),
                    Some(Said::Refused(_)) => {}
                    None => released = true,
                },
                () = reading.finish(), if unread => {}
            }
        }
    };
    let _ = timeout(LAST_OUTPUT, last).await;
    drop(reading);
    (Ended { why, ready, output: output.take_last() }, next, lasted)
}
