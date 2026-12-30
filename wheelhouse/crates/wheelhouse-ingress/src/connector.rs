//! Supervised processes: a Dashboard subscription's connector, or the
//! program behind a web View. Each is a helper of Wheelhouse's
//! (`rigging_process::helper`), followed on a thread of its own: it is stopped,
//! with whatever it started, when its owner goes, and never outlives
//! Wheelhouse.
//!
//! A command that exits is restarted after 1s, doubling to 30s; a run that
//! lasted 30s resets the wait. The child's output appends to one log, where
//! each exit is noted too.
//!
//! With [`Spec::ready_line`], the first line the command writes to stdout
//! says it is ready (a web View's producer prints its endpoint), and the rest
//! of stdout goes to the log. A run that exits before it is ready has failed:
//! it is not restarted until asked, and its exit and output are kept to show.
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use rigging_process::helper::{self, Helper, Log, Restart, Run, Runs, Status, Why};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    join,
    runtime::Builder,
    sync::watch,
};

pub struct Spec {
    pub argv: Vec<String>,
    /// Variables set (`Some`) or removed (`None`) in the inherited environment.
    pub env: Vec<(String, Option<String>)>,
    pub log: PathBuf,
    /// The first stdout line means ready; see the module docs.
    pub ready_line: bool,
}

/// Where a supervised command is, as [`Connector::state`] reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Not running: starting, or waiting to restart.
    Waiting,
    /// Running, and not (yet) ready.
    Running,
    /// Running, having written this ready line.
    Ready(String),
    /// Exited before it was ready: why, and the end of what it wrote.
    Failed(String),
}

/// The last ready line, and which run wrote it.
type ReadyLine = Arc<Mutex<(u64, String)>>;

pub struct Connector {
    program: String,
    /// Dropped to stop.
    helper: Option<Helper>,
    status: watch::Receiver<Status>,
    line: ReadyLine,
    thread: Option<thread::JoinHandle<()>>,
}

/// Flotilla's hint for a client and daemon from different builds, from what
/// the connector wrote before it exited.
pub fn mismatch_hint(output: &str) -> Option<String> {
    let rest = &output[output.find("wire generation mismatch:")?..];
    let build = |label: &str| -> Option<&str> {
        let from = &rest[rest.find(label)?..];
        let start = from.find("(build ")? + "(build ".len();
        let end = from[start..].find(')')?;
        Some(&from[start..start + end])
    };
    let client = build("client fingerprint")?;
    let daemon = build("daemon fingerprint")?;
    Some(format!(
        "Flotilla build mismatch: client {client}, daemon {daemon}; set FLOTILLA_BIN to a binary \
         matching the daemon (fleet install: ~/.local/opt/flotilla-fleet/current/bin/flotilla)."
    ))
}

/// The connector's log.
#[derive(Clone)]
struct Logged {
    file: Arc<Mutex<File>>,
    /// What to say of a mismatch the run reported, when it exits.
    hint: Option<String>,
}

impl Log for Logged {
    fn output(&mut self, line: &str) {
        let _ = writeln!(self.file.lock().unwrap(), "{line}");
        self.hint = mismatch_hint(line).or(self.hint.take());
    }

    fn note(&mut self, note: &str) {
        for message in self.hint.take().into_iter().chain([format!("Connector {note}")]) {
            let _ = writeln!(self.file.lock().unwrap(), "{message}");
            eprintln!("{message}");
        }
    }
}

/// Wakes the UI as the connector changes, and reads each run's ready line,
/// until it has stopped.
async fn follow(mut runs: Runs, mut status: watch::Receiver<Status>, line: ReadyLine, log: Logged, wake: super::Wake) {
    let serving = async {
        let mut number = 0;
        while let Some(next) = runs.next().await {
            if let Ok(run) = next {
                number += 1;
                // Its own task: something a run left behind may hold its stdout
                // open after the next has started.
                tokio::spawn(read_ready(run, number, line.clone(), log.clone()));
            }
        }
    };
    let waking = async {
        while status.changed().await.is_ok() {
            wake();
        }
    };
    join!(serving, waking);
}

/// Reads run `number`'s stdout, where it is the owner's: its first line makes
/// it ready; the rest goes to the log.
async fn read_ready(mut run: Run, number: u64, line: ReadyLine, mut log: Logged) {
    let Some(stdout) = run.stdout.take() else { return };
    let mut lines = BufReader::new(stdout).lines();
    if let Ok(Some(first)) = lines.next_line().await {
        let mut line = line.lock().unwrap();
        if number > line.0 {
            *line = (number, first.trim_end().to_owned());
            run.ready();
        }
    }
    while let Ok(Some(text)) = lines.next_line().await {
        log.output(&text);
    }
}

impl Connector {
    pub fn start(spec: Spec, wake: super::Wake) -> Result<Self, String> {
        let (program, args) = spec.argv.split_first().ok_or("connector command must not be empty")?;
        if let Some(parent) = spec.log.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&spec.log).map_err(|e| e.to_string())?;
        let log = Logged { file: Arc::new(Mutex::new(file)), hint: None };
        let mut helper = helper::Spec::new(program);
        helper.args = args.iter().map(Into::into).collect();
        helper.env = spec.env.into_iter().map(|(name, value)| (name.into(), value.map(Into::into))).collect();
        helper.stdout = spec.ready_line;
        helper.restart =
            Some(Restart { first: Duration::from_secs(1), when: if spec.ready_line { |ended| ended.ready } else { |_| true } });
        let runtime = Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        let (helper, runs) = {
            let _inside = runtime.enter();
            Helper::start(helper, log.clone())
        };
        let (status, line) = (helper.status(), ReadyLine::default());
        let following = follow(runs, helper.status(), line.clone(), log, wake);
        let thread = thread::Builder::new()
            .name("wheelhouse-connector".into())
            .spawn(move || runtime.block_on(following))
            .map_err(|e| e.to_string())?;
        Ok(Self { program: program.clone(), helper: Some(helper), status, line, thread: Some(thread) })
    }

    pub fn running(&self) -> bool {
        matches!(self.state(), State::Running | State::Ready(_))
    }

    pub fn starts(&self) -> u64 {
        self.status.borrow().starts
    }

    pub fn state(&self) -> State {
        let Status { state, starts } = self.status.borrow().clone();
        match state {
            helper::State::Starting if starts > 0 => State::Running,
            helper::State::Starting | helper::State::Waiting(..) => State::Waiting,
            helper::State::Ready => State::Ready(self.line.lock().unwrap().1.clone()),
            helper::State::Ended(ended) => {
                let why = match ended.why {
                    Why::Stopped => return State::Waiting,
                    Why::NotStarted(error) => format!("Couldn't start {}: {error}", self.program),
                    Why::Exited(status) => format!("Exited with {status}"),
                    Why::Refused(why) => why,
                };
                State::Failed(if ended.output.is_empty() { why } else { format!("{why}:\n{}", ended.output) })
            }
        }
    }

    /// Ends the current run and starts the next at once, without waiting:
    /// a connector that publishes a snapshot when it starts sends it again.
    pub fn restart(&self) {
        if let Some(helper) = &self.helper {
            helper.restart();
        }
    }

    /// Asks the connector to stop without waiting for it, so several can
    /// stop at once; dropping it waits.
    pub fn stop_begin(&mut self) {
        drop(self.helper.take());
    }
}

impl Drop for Connector {
    fn drop(&mut self) {
        self.stop_begin();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs, io::Read, path::Path};

    use super::*;

    extern "C" fn wake() {}

    /// Waits for `condition` to hold as the connector changes.
    fn wait_for(connector: &Connector, what: &str, condition: impl Fn(State) -> bool) {
        let mut status = connector.status.clone();
        let changing = async {
            while !condition(connector.state()) {
                status.changed().await.expect("supervised");
            }
        };
        let runtime = Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(async { tokio::time::timeout(Duration::from_secs(10), changing).await }).unwrap_or_else(|_| panic!("no {what}"));
    }

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wh-connector-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn spec(dir: &Path, script: &str, ready_line: bool) -> Spec {
        Spec { argv: vec!["/bin/sh".into(), "-c".into(), script.into()], env: vec![], log: dir.join("connector.log"), ready_line }
    }

    #[test]
    fn restarts_after_exit_and_stops_what_it_started() {
        let dir = dir("restarts");
        let held = dir.join("held");
        let fifo = std::ffi::CString::new(held.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        // The first run exits; the next, asked for before its second's wait is
        // over, starts a child and stays. Both hold the FIFO open.
        let script = r#"echo "daemon=$FLOTILLA_DAEMON home=${HOME:-unset}"
            if [ ! -e "$DIR/once" ]; then : > "$DIR/once"; exit 7; fi
            exec 3> "$DIR/held"; sleep 60 & echo up >&3; wait"#;
        let mut spec = spec(&dir, script, false);
        spec.env = vec![
            ("FLOTILLA_DAEMON".into(), Some("ssh://alpha".into())),
            ("HOME".into(), None),
            ("DIR".into(), Some(dir.to_str().unwrap().into())),
        ];
        let log = spec.log.clone();
        let connector = Connector::start(spec, wake).unwrap();
        wait_for(&connector, "exit", |_| connector.starts() == 1 && !connector.running());
        let text = fs::read_to_string(&log).unwrap();
        assert!(text.contains("daemon=ssh://alpha home=unset"), "{text}");
        assert!(text.contains("Connector exited with exit status: 7; restarting in 1s"), "{text}");
        connector.restart();
        wait_for(&connector, "restart", |state| connector.starts() == 2 && state == State::Running);
        let mut held = File::open(held).unwrap();
        let mut up = [0; 3];
        held.read_exact(&mut up).unwrap();
        assert_eq!(&up, b"up\n");
        drop(connector);
        // Its end is both processes'.
        assert_eq!(held.read_to_end(&mut Vec::new()).unwrap(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_stdout_line_is_the_ready_line_and_the_rest_is_logged() {
        let dir = dir("ready");
        let script = format!(
            "if [ -e {o} ]; then echo second; exec sleep 60; fi; touch {o}; echo booting >&2; echo /run/endpoint.sock; echo trailing; exit 1",
            o = dir.join("once").display()
        );
        let spec = spec(&dir, &script, true);
        let log = spec.log.clone();
        let connector = Connector::start(spec, wake).unwrap();
        // It had been ready, though it exited at once: so it is restarted, not failed.
        wait_for(&connector, "exit", |state| connector.starts() == 1 && state == State::Waiting);
        let text = fs::read_to_string(&log).unwrap();
        assert!(text.contains("booting") && text.contains("trailing") && !text.contains("endpoint.sock"), "{text}");
        assert!(text.contains("restarting in 1s"), "{text}");
        connector.restart();
        wait_for(&connector, "second ready line", |state| state == State::Ready("second".into()));
        connector.restart();
        wait_for(&connector, "third run to be ready", |state| connector.starts() == 3 && state == State::Ready("second".into()));
        assert!(fs::read_to_string(&log).unwrap().contains("Connector restarted on request"));
        drop(connector);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn exiting_before_ready_fails_and_waits_for_a_restart() {
        let dir = dir("fail");
        let connector = Connector::start(spec(&dir, "echo 'page did not load' >&2; exit 3", true), wake).unwrap();
        for starts in [1, 2] {
            wait_for(&connector, "failure", |state| connector.starts() == starts && matches!(state, State::Failed(_)));
            assert_eq!(connector.state(), State::Failed("Exited with exit status: 3:\npage did not load".into()));
            assert!(!connector.running());
            connector.restart();
        }
        drop(connector);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_program_that_cannot_start_fails() {
        let dir = dir("missing");
        let mut spec = spec(&dir, "", true);
        spec.argv = vec![dir.join("no-such-program").display().to_string()];
        let connector = Connector::start(spec, wake).unwrap();
        wait_for(&connector, "failure", |state| matches!(state, State::Failed(why) if why.contains("no-such-program")));
        assert_eq!(connector.starts(), 0);
        drop(connector);
        let _ = fs::remove_dir_all(&dir);
    }

    // Behaviour: a run that ends over a build mismatch has the log say what to do about it.
    #[test]
    fn a_build_mismatch_is_explained_in_the_log() {
        let dir = dir("mismatch");
        let report = "wire generation mismatch: client fingerprint old speaks proto 21 (build old+dirty); \
                      daemon fingerprint new speaks proto 21 (build new)";
        let spec = spec(&dir, &format!("echo '{report}' >&2; exit 1"), false);
        let log = spec.log.clone();
        let connector = Connector::start(spec, wake).unwrap();
        wait_for(&connector, "exit", |_| connector.starts() == 1 && !connector.running());
        assert!(fs::read_to_string(&log).unwrap().contains("Flotilla build mismatch: client old+dirty, daemon new;"));
        drop(connector);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mismatch_hint_names_both_builds() {
        let output = "wire generation mismatch: client fingerprint old speaks proto 21 (build old+dirty); \
                      daemon fingerprint new speaks proto 21 (build new)";
        let hint = mismatch_hint(output).unwrap();
        assert!(hint.starts_with("Flotilla build mismatch: client old+dirty, daemon new;"));
        assert!(mismatch_hint("connector ready").is_none());
    }
}
