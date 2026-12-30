#![cfg(unix)]
//! `flotilla attach` ends when it is told to: by a signal, or by its input closing, whatever it is
//! doing then. Each case runs the CLI as a process of its own, on a terminal or a pipe.

use std::{
    fs::File,
    future::Future,
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            fs::PermissionsExt,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    task::Poll,
    time::{Duration, Instant},
};

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::CrewMix;
use flotilla_resources::{FulfilmentKind, FulfilmentRealisation};

/// How long an attach told to end may take, a client that will not end included.
const PROMPT: Duration = Duration::from_secs(6);
/// How long anything else here may take, on a machine at work.
const SOON: Duration = Duration::from_secs(60);

/// How an attach is told to end.
#[derive(Clone, Copy, Debug)]
enum Told {
    Signal(libc::c_int),
    /// What it reads from closes: its terminal's other end, or its pipe's writer.
    InputClosed,
}

/// Every way to be told, on each input.
fn told_each_way() -> impl Iterator<Item = (Input, Told)> {
    let told = [Told::Signal(libc::SIGTERM), Told::Signal(libc::SIGHUP), Told::Signal(libc::SIGINT), Told::InputClosed];
    [Input::Terminal, Input::Pipe].into_iter().flat_map(move |input| told.into_iter().map(move |told| (input, told)))
}

/// Runs `cases` side by side.
async fn join_all(cases: impl Iterator<Item = impl Future<Output = ()>>) {
    let mut cases: Vec<_> = cases.map(Box::pin).collect();
    std::future::poll_fn(|context| {
        cases.retain_mut(|case| case.as_mut().poll(context).is_pending());
        if cases.is_empty() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

/// What an attach reads from.
#[derive(Clone, Copy, Debug)]
enum Input {
    Terminal,
    Pipe,
    /// A pipe, with a terminal to draw on.
    PipeAtTerminal,
}

/// `daemon`'s process as its clients meet it: a socket at `at` of its own, whose connections end as it
/// goes away, when this is dropped.
struct Served(PathBuf, tokio::task::JoinHandle<()>);

impl Served {
    fn at(at: PathBuf, daemon: &TestDaemon) -> Self {
        let listener = tokio::net::UnixListener::bind(&at).expect("the daemon's socket");
        let to = daemon.main_socket();
        let serving = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            while let Ok((mut client, _)) = listener.accept().await {
                let to = to.clone();
                connections.spawn(async move {
                    if let Ok(mut daemon) = tokio::net::UnixStream::connect(&to).await {
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut daemon).await;
                    }
                });
            }
        });
        Self(at, serving)
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.1.abort();
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A terminal: the end a terminal program holds, and the end its programs run on.
struct Terminal {
    master: OwnedFd,
    slave: OwnedFd,
}

impl Terminal {
    fn open() -> Self {
        let (mut master, mut slave) = (-1, -1);
        let none = std::ptr::null_mut();
        // SAFETY: both descriptors are out parameters, and are ours alone once it succeeds.
        unsafe {
            assert_eq!(libc::openpty(&mut master, &mut slave, none, none.cast(), none.cast()), 0, "a terminal");
            // A child holding the master would keep the terminal open.
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC);
            Self { master: OwnedFd::from_raw_fd(master), slave: OwnedFd::from_raw_fd(slave) }
        }
    }

    fn modes(&self) -> libc::termios {
        // SAFETY: termios is plain data the call fills.
        unsafe {
            let mut modes = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(self.slave.as_raw_fd(), &mut modes), 0, "the terminal's modes");
            modes
        }
    }
}

/// A `flotilla attach` running, and what it reads from.
struct Attaching {
    child: Child,
    terminal: Option<Terminal>,
    home: PathBuf,
    case: String,
}

impl Attaching {
    /// Runs `flotilla --socket <socket> attach <args>` with `home`'s cleat, and what it says in
    /// `home/said`.
    fn start(home: &Path, socket: &Path, tender: &Path, input: Input, args: &[&str]) -> Self {
        let socket = socket.to_str().expect("a path");
        Self::run(home, tender, input, &[&["--socket", socket, "attach"], args].concat())
    }

    fn run(home: &Path, tender: &Path, input: Input, args: &[&str]) -> Self {
        Self::run_ignoring(None, home, tender, input, args)
    }

    /// As [`Self::run`], started to ignore the signal `ignored`.
    fn run_ignoring(ignored: Option<libc::c_int>, home: &Path, tender: &Path, input: Input, args: &[&str]) -> Self {
        for left in ["opened", "said"] {
            let _ = std::fs::remove_file(home.join(left));
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_flotilla"));
        command.env_clear().env("HOME", home).env("TENDER_ROOT", tender).current_dir(home);
        command.env("PATH", format!("{}:/usr/bin:/bin", home.join("bin").display()));
        command.envs(std::env::var_os("LLVM_PROFILE_FILE").map(|profile| ("LLVM_PROFILE_FILE", profile)));
        command.args(args);
        command.stderr(File::create(home.join("said")).expect("what it says"));
        let terminal = (!matches!(input, Input::Pipe)).then(Terminal::open);
        match &terminal {
            Some(Terminal { slave, .. }) => {
                command.stdin(slave.try_clone().expect("its input")).stdout(slave.try_clone().expect("its output"));
            }
            None => {
                command.stdin(Stdio::piped()).stdout(Stdio::null());
            }
        }
        if matches!(input, Input::PipeAtTerminal) {
            command.stdin(Stdio::piped());
        }
        if let Some(signal) = ignored {
            // SAFETY: signal is async-signal-safe, as what runs between fork and exec must be.
            unsafe {
                command.pre_exec(move || {
                    libc::signal(signal, libc::SIG_IGN);
                    Ok(())
                })
            };
        }
        let child = command.spawn().expect("flotilla runs");
        Self { child, terminal, home: home.to_owned(), case: format!("{args:?} on a {input:?}") }
    }

    fn said(&self) -> String {
        std::fs::read_to_string(self.home.join("said")).unwrap_or_default()
    }

    /// Once `done`: it runs in real time, and the daemon answers meanwhile.
    async fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !done(self) {
            let ended = self.child.try_wait().expect("its status");
            assert!(ended.is_none() && started.elapsed() < SOON, "{}: {what}: {ended:?}: {}", self.case, self.said());
            pause().await;
        }
    }

    /// Once its client is open: the client's process.
    async fn client(&mut self) -> libc::pid_t {
        self.until("its client opens", |attaching| attaching.home.join("opened").exists()).await;
        std::fs::read_to_string(self.home.join("opened")).expect("the client's process").trim().parse().expect("a process")
    }

    /// Tells it to end as `told` says, and waits for it to: how it ended, and how long it took.
    async fn end(&mut self, told: Told) -> ExitStatus {
        match told {
            // SAFETY: a signal to a child not yet waited for.
            Told::Signal(signal) => unsafe { assert_eq!(libc::kill(self.child.id() as libc::pid_t, signal), 0) },
            Told::InputClosed => {
                drop(self.child.stdin.take());
                drop(self.terminal.take());
            }
        }
        let started = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().expect("its status") {
                return status;
            }
            assert!(started.elapsed() < PROMPT, "{}: {told:?}: still running after {PROMPT:?}: {}", self.case, self.said());
            pause().await;
        }
    }
}

impl Drop for Attaching {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Ok(client) = std::fs::read_to_string(self.home.join("opened")) {
            // SAFETY: a stand-in client of this test's, if it is left.
            client.trim().parse().map(|client| unsafe { libc::kill(client, libc::SIGKILL) }).ok();
        }
    }
}

/// A moment of real time, which stands still for the daemon.
async fn pause() {
    tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(20))).await.expect("a moment");
}

/// A short directory for sockets, with a cleat client running `script` once it has said its process.
fn home(script: &str) -> tempfile::TempDir {
    let home = tempfile::Builder::new().prefix("ae").tempdir_in("/tmp").expect("a home");
    let cleat = home.path().join("bin/cleat");
    std::fs::create_dir(home.path().join("bin")).expect("bin");
    std::fs::write(&cleat, format!("#!/bin/sh\n{script}\n")).expect("cleat");
    std::fs::set_permissions(&cleat, std::fs::Permissions::from_mode(0o755)).expect("executable");
    home
}

const OPENED: &str = "echo $$ > \"$HOME/o\" && mv \"$HOME/o\" \"$HOME/opened\"";

/// A client as cleat is while its daemon has yet to answer it: it has the terminal, and neither a
/// signal nor its input closing ends it.
fn deaf() -> String {
    format!("trap '' TERM HUP INT\n[ -t 0 ] && stty raw -echo\nprintf drawn\n{OPENED}\nwhile :; do sleep 1; done")
}

/// That `attaching` ended with `status` because it was told to, and says so.
fn assert_ended_by(status: ExitStatus, told: Told, attaching: &Attaching, case: &str) {
    match told {
        Told::Signal(signal) => assert_eq!(status.signal(), Some(signal), "{case}: {status:?}"),
        Told::InputClosed => {
            assert!(status.code() == Some(1) && attaching.said().contains("its input closed"), "{case}: {status:?}: {}", attaching.said());
        }
    }
}

// Behaviour: an attach that asks its daemon, or Tender which fleets there are, and has no answer yet
// ends when told to.
#[tokio::test]
async fn an_attach_that_is_starting_ends_when_told_to() {
    let cases = [true, false].into_iter().flat_map(|daemon| told_each_way().map(move |(input, told)| (daemon, input, told)));
    join_all(cases.map(|(daemon, input, told)| async move {
        let home = home("exit 9");
        let socket = home.path().join("d.sock");
        let _daemon = std::os::unix::net::UnixListener::bind(&socket).expect("a daemon that says nothing");
        let control = tender_types::paths::control_socket(&home.path().join("runtime"));
        std::fs::create_dir_all(control.parent().expect("its directory")).expect("Tender's directory");
        let _tender = std::os::unix::net::UnixListener::bind(&control).expect("a Tender that says nothing");
        let named = ["--socket", socket.to_str().expect("a path"), "attach", "anything"];
        let mut attaching = Attaching::run(home.path(), home.path(), input, if daemon { &named } else { &named[2..] });
        // Long enough to be asking, short of when it gives the daemon up.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let status = attaching.end(told).await;
        assert_ended_by(status, told, &attaching, &attaching.case);
    }))
    .await;
}

// Behaviour: an attach that waits, for a session or for a daemon that went away, ends when told to.
#[tokio::test(start_paused = true)]
async fn an_attach_that_waits_ends_when_told_to() {
    let daemon = &TestDaemon::builder().tender(true).start().await;
    let cases = [false, true].into_iter().flat_map(|away| told_each_way().map(move |(input, told)| (away, input, told)));
    join_all(cases.map(|(away, input, told)| async move {
        let home = home("exit 9");
        let socket = home.path().join("d.sock");
        let served = Served::at(socket.clone(), daemon);
        let mut attaching = Attaching::start(home.path(), &socket, home.path(), input, &["--follow", "not-yet"]);
        attaching.until("it waits", |attaching| attaching.said().contains("waiting:")).await;
        let _served = (!away).then_some(served);
        if away {
            attaching.until("its daemon is away", |attaching| attaching.said().contains("reaching it again")).await;
        }
        let status = attaching.end(told).await;
        assert_ended_by(status, told, &attaching, &format!("{}, daemon away: {away}", attaching.case));
    }))
    .await;
}

/// A daemon with one crew's terminal open to attach to, over its host's own Tender.
struct Crewed {
    daemon: TestDaemon,
    convoy: String,
    _sessions: tempfile::TempDir,
}

impl Crewed {
    async fn start() -> Self {
        let sessions = tempfile::Builder::new().prefix("as").tempdir_in("/tmp").expect("sessions directory");
        std::fs::create_dir_all(sessions.path().join("default")).expect("the session daemon's directory");
        let listener = std::os::unix::net::UnixListener::bind(sessions.path().join("default/socket")).expect("the session daemon");
        // An attach opens its client only once the session daemon answers.
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.read(&mut [0; 1024]);
                let _ = std::io::Write::write_all(&mut stream, b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n");
            }
        });
        let root = format!("runtime_root = \"{}\"", sessions.path().display());
        let daemon = TestDaemon::builder().host_direct(true).tender(true).agent("turn_delay_ms = 86400000").terminal(&root).start().await;
        let kinds = daemon.list::<FulfilmentKind>().await;
        let kind = kinds.iter().find(|kind| kind.spec.realisation == FulfilmentRealisation::HostDirect).expect("the host-direct kind");
        let convoy = daemon.dispatch(CrewMix::Coder, &kind.metadata.name).await;
        let openable = |row: &flotilla_protocol::table::Row| row.get("openable").and_then(|value| value.as_str()) == Some("Realised");
        daemon.wait_row("the crew's terminal", "terminal_session", "", openable).await;
        daemon.wait_row("its agent session", "agent_session", "", |_| true).await;
        Self { daemon, convoy, _sessions: sessions }
    }

    fn tender(&self) -> PathBuf {
        self.daemon.tender_runtime().parent().expect("Tender's root").to_owned()
    }
}

fn runs(process: libc::pid_t) -> bool {
    // SAFETY: signal 0 only asks whether the process is there.
    unsafe { libc::kill(process, 0) == 0 }
}

// Behaviour: an attach whose client is open ends when told to, though its client would not, leaves
// no client behind, and leaves the terminal as it found it.
#[tokio::test(start_paused = true)]
async fn an_attach_that_is_connected_ends_when_told_to_with_its_client() {
    let crewed = &Crewed::start().await;
    let scripts = [("obedient", format!("{OPENED}\nexec sleep 600")), ("deaf", deaf())];
    let cases = scripts.iter().flat_map(|(kind, script)| told_each_way().map(move |(input, told)| (kind, script, input, told)));
    join_all(cases.map(|(kind, script, input, told)| async move {
        let home = home(script);
        let socket = home.path().join("d.sock");
        let _served = Served::at(socket.clone(), &crewed.daemon);
        let mut attaching = Attaching::start(home.path(), &socket, &crewed.tender(), input, &[&crewed.convoy]);
        let found = attaching.terminal.as_ref().map(Terminal::modes);
        let client = attaching.client().await;
        let status = attaching.end(told).await;
        let case = format!("{}, its client {kind}", attaching.case);
        assert_ended_by(status, told, &attaching, &case);
        assert!(!runs(client), "{case}: {told:?}: its client is left");
        if let Some(terminal) = &attaching.terminal {
            assert!(found == Some(terminal.modes()), "{case}: {told:?}: the terminal's modes are not as found");
        }
    }))
    .await;
}

// Behaviour: when its session ends, an attach has its client put the terminal back, and puts it back
// itself where the client does not.
#[tokio::test(start_paused = true)]
async fn an_attach_whose_session_ends_leaves_the_terminal_as_it_found_it() {
    let tidy = format!(
        "saved=$(stty -g)\ntrap 'stty $saved; touch \"$HOME/tidied\"; exit 0' TERM\nstty raw -echo\n{OPENED}\nwhile :; do sleep 0.05; done"
    );
    for (script, tidies) in [(tidy, true), (deaf(), false)] {
        let crewed = Crewed::start().await;
        let home = home(&script);
        let socket = home.path().join("d.sock");
        let _served = Served::at(socket.clone(), &crewed.daemon);
        let mut attaching = Attaching::start(home.path(), &socket, &crewed.tender(), Input::Terminal, &[&crewed.convoy]);
        let terminal = attaching.terminal.as_ref().expect("its terminal");
        let found = terminal.modes();
        let client = attaching.client().await;
        assert!(crewed.daemon.lose_crew(&crewed.convoy, "coder"), "the crew runs");
        // The daemon's time passes until the terminal's end is seen.
        let started = Instant::now();
        let status = loop {
            if let Some(status) = attaching.child.try_wait().expect("its status") {
                break status;
            }
            assert!(started.elapsed() < SOON, "the attach ends with its session: {}", attaching.said());
            tokio::time::sleep(Duration::from_secs(1)).await;
            pause().await;
        };
        assert!(status.code() == Some(1) && attaching.said().contains("ended: "), "{status:?}: {}", attaching.said());
        assert!(!runs(client), "its client is left");
        assert_eq!(home.path().join("tidied").exists(), tidies, "its client was asked to end");
        let terminal = attaching.terminal.as_ref().expect("its terminal");
        assert!(found == terminal.modes(), "the terminal's modes are not as found");
    }
}

// Behaviour: what was piped in before the pipe closed still reaches the client.
#[tokio::test(start_paused = true)]
async fn input_piped_in_before_it_closed_reaches_the_client() {
    let crewed = Crewed::start().await;
    let home = home("cat > \"$HOME/read\"; sleep 0.2; mv \"$HOME/read\" \"$HOME/typed\"");
    let socket = home.path().join("d.sock");
    let _served = Served::at(socket.clone(), &crewed.daemon);
    let mut attaching = Attaching::start(home.path(), &socket, &crewed.tender(), Input::Pipe, &[&crewed.convoy]);
    std::io::Write::write_all(attaching.child.stdin.as_mut().expect("its input"), b"make test\n").expect("typed");
    drop(attaching.child.stdin.take());
    let started = Instant::now();
    while attaching.child.try_wait().expect("its status").is_none() {
        assert!(started.elapsed() < SOON, "{}", attaching.said());
        pause().await;
    }
    assert_eq!(std::fs::read_to_string(home.path().join("typed")).expect("the client ran"), "make test\n", "{}", attaching.said());
}

// Behaviour: a hang-up that an attach was started to ignore, as under `nohup`, does not end it.
#[tokio::test(start_paused = true)]
async fn a_signal_an_attach_was_started_to_ignore_does_not_end_it() {
    let crewed = Crewed::start().await;
    let home = home(&format!("{OPENED}\nexec sleep 600"));
    let socket = home.path().join("d.sock");
    let _served = Served::at(socket.clone(), &crewed.daemon);
    let named = ["--socket", socket.to_str().expect("a path"), "attach", &crewed.convoy];
    let mut attaching = Attaching::run_ignoring(Some(libc::SIGHUP), home.path(), &crewed.tender(), Input::Terminal, &named);
    attaching.client().await;
    // SAFETY: a signal to a child not yet waited for.
    unsafe { assert_eq!(libc::kill(attaching.child.id() as libc::pid_t, libc::SIGHUP), 0) };
    tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_secs(1))).await.expect("a moment");
    assert!(attaching.child.try_wait().expect("its status").is_none(), "it still runs");
    let told = Told::Signal(libc::SIGTERM);
    let status = attaching.end(told).await;
    assert_ended_by(status, told, &attaching, "started to ignore a hang-up");
}

// Behaviour: between two clients, an attach reaching its session again ends at once when told to,
// however long it is to wait before the next.
#[tokio::test(start_paused = true)]
async fn an_attach_that_waits_to_reconnect_ends_when_told_to() {
    let crewed = &Crewed::start().await;
    join_all(told_each_way().map(|(input, told)| async move {
        let home = home("exit 75");
        let socket = home.path().join("d.sock");
        let _served = Served::at(socket.clone(), &crewed.daemon);
        let mut attaching = Attaching::start(home.path(), &socket, &crewed.tender(), input, &[&crewed.convoy]);
        // The fifth drop in a row is followed by a wait of four seconds.
        attaching.until("its client drops", |attaching| attaching.said().matches("reconnecting").count() == 5).await;
        let asked = Instant::now();
        let status = attaching.end(told).await;
        assert_ended_by(status, told, &attaching, &attaching.case);
        assert!(asked.elapsed() < Duration::from_secs(3), "{}: {told:?}: it ended after {:?}", attaching.case, asked.elapsed());
    }))
    .await;
}

// Behaviour: a client that reads a pipe draws on the terminal all the same, and killed, leaves it
// to the attach to put back.
#[tokio::test(start_paused = true)]
async fn a_client_killed_with_its_input_a_pipe_leaves_no_drawing_state_on_the_terminal() {
    let crewed = Crewed::start().await;
    let home = home(&deaf());
    let socket = home.path().join("d.sock");
    let _served = Served::at(socket.clone(), &crewed.daemon);
    let mut attaching = Attaching::start(home.path(), &socket, &crewed.tender(), Input::PipeAtTerminal, &[&crewed.convoy]);
    attaching.client().await;
    let told = Told::Signal(libc::SIGTERM);
    let status = attaching.end(told).await;
    assert_ended_by(status, told, &attaching, &attaching.case);
    let mut drawn = [0; 4096];
    let terminal = attaching.terminal.as_ref().expect("its terminal");
    let read = File::from(terminal.master.try_clone().expect("its other end")).read(&mut drawn).expect("what was drawn");
    let drawn = String::from_utf8_lossy(&drawn[..read]);
    assert!(drawn.starts_with("drawn") && drawn.contains("\x1b[?1049l"), "the terminal is put back: {drawn:?}");
}
