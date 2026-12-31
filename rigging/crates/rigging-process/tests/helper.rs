//! A helper and its owner, as real processes. Each process of a test connects to it and says what
//! it is, so the test hears it start, tells it what to do, and hears its connection close as it
//! ends: nothing here waits for time to pass.
#![cfg(any(unix, windows))]

use std::{
    env::{current_dir, current_exe, var},
    ffi::OsString,
    future::Future,
    io::{BufRead, BufReader as StdBufReader, Write, stdin},
    net::TcpStream as StdTcpStream,
    path::Path,
    process::{Command, Stdio, exit},
    sync::{Arc, Mutex},
    time::Duration,
};

use rigging_process::{
    busy::busy,
    helper::{Ended, Helper, Log, MAX_DELAY, Restart, Run, Runs, STABLE, Spec, State, Status, Why},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::watch,
    time::{Instant, advance, timeout},
};

const PART: &str = "RIGGING_TEST_HELPER_PART";
const STAGE: &str = "RIGGING_TEST_HELPER_STAGE";
/// This test binary, as one of a test's processes.
const PLAY: [&str; 3] = ["--exact", "play_a_part", "--nocapture"];

/// Where a test's processes report to it.
struct Stage(TcpListener);

/// A process's connection to its test.
struct Player(BufReader<TcpStream>);

impl Stage {
    async fn new() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.expect("listen"))
    }

    fn address(&self) -> String {
        self.0.local_addr().expect("address").to_string()
    }

    fn spec(&self, part: &str) -> Spec {
        let mut spec = Spec::new(current_exe().expect("test binary"));
        spec.args = PLAY.map(OsString::from).into();
        spec.env = vec![(PART.into(), Some(part.into())), (STAGE.into(), Some(self.address().into()))];
        spec
    }

    /// The next process to start, which is `part`.
    async fn enter(&self, part: &str) -> Player {
        let (stream, _) = soon(part, self.0.accept()).await.expect("accept");
        let mut player = Player(BufReader::new(stream));
        assert_eq!(player.line().await, part);
        player
    }
}

impl Player {
    async fn line(&mut self) -> String {
        let mut line = String::new();
        soon("a line", self.0.read_line(&mut line)).await.expect("read");
        line.trim_end().to_owned()
    }

    async fn tell(&mut self, what: &str) {
        self.0.get_mut().write_all(format!("{what}\n").as_bytes()).await.expect("tell");
    }

    /// Returns once the process has ended, which closes its connection.
    async fn gone(mut self) {
        let mut rest = Vec::new();
        // Windows resets the connection of a process it ends.
        let _ = soon("its end", self.0.read_to_end(&mut rest)).await;
        assert_eq!(String::from_utf8_lossy(&rest), "");
    }
}

/// `what`, which comes as soon as the system gets to it: the limit only ends a broken test. A
/// paused clock stands still meanwhile, as the system's work is none of the runtime's.
async fn soon<T>(what: &str, happens: impl Future<Output = T>) -> T {
    let _busy = busy();
    timeout(Duration::from_secs(20), happens).await.unwrap_or_else(|_| panic!("no {what}"))
}

/// The processes of the tests below; run as a test it does nothing.
#[test]
fn play_a_part() {
    let (Ok(part), Ok(stage)) = (var(PART), var(STAGE)) else { return };
    let mut stream = StdTcpStream::connect(&stage).expect("connect");
    writeln!(stream, "{part}").expect("enter");
    if part == "owner" {
        // All it starts holds its connection too, so that closes once the last of them has ended.
        #[cfg(unix)]
        // SAFETY: fcntl takes only integers, and the descriptor is open.
        unsafe {
            libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&stream), libc::F_SETFD, 0);
        }
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let _inside = runtime.enter();
        let mut spec = Spec::new(current_exe().expect("test binary"));
        spec.args = PLAY.map(OsString::from).into();
        spec.env = vec![(PART.into(), Some("helper".into()))];
        let (helper, _runs) = Helper::start(spec, Logged::default());
        let mut told = String::new();
        StdBufReader::new(stream).read_line(&mut told).expect("told");
        assert_eq!(told, "stop\n");
        runtime.block_on(helper.stop());
        exit(0);
    }
    follow(stream)
}

/// Does what the test says until it goes.
fn follow(stream: StdTcpStream) -> ! {
    let mut answers = stream.try_clone().expect("clone");
    let mut started = Vec::new();
    for told in StdBufReader::new(stream).lines().map_while(Result::ok) {
        let (what, with) = told.split_once(' ').unwrap_or((&told, ""));
        match what {
            "start" => started.push(
                Command::new(current_exe().expect("test binary"))
                    .args(PLAY)
                    .env(PART, with)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("start"),
            ),
            "complain" => eprintln!("{with}"),
            "print" => println!("{with}"),
            "echo" => {
                let mut line = String::new();
                stdin().read_line(&mut line).expect("stdin");
                println!("heard {line}");
            }
            "variable" => writeln!(answers, "{}", var(with).unwrap_or_else(|_| "unset".into())).expect("answer"),
            "folder" => writeln!(answers, "{}", current_dir().expect("folder").display()).expect("answer"),
            "exit" => exit(with.parse().expect("status")),
            _ => panic!("told {told}"),
        }
    }
    exit(0)
}

#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<String>>>);

impl Logged {
    fn has(&self, what: &str) -> bool {
        self.0.lock().expect("log").iter().any(|line| line.contains(what))
    }
}

impl Log for Logged {
    fn output(&mut self, line: &str) {
        self.0.lock().expect("log").push(format!("output: {line}"));
    }
    fn note(&mut self, note: &str) {
        self.0.lock().expect("log").push(format!("note: {note}"));
    }
}

async fn next_run(runs: &mut Runs) -> Run {
    soon("run", runs.next()).await.expect("not stopped").expect("a run")
}

async fn until(status: &mut watch::Receiver<Status>, what: &str, reached: impl Fn(&Status) -> bool) -> Status {
    soon(what, status.wait_for(|status| reached(status))).await.expect("supervised").clone()
}

/// A helper and a child it started, both running.
async fn helper_with_child(stage: &Stage) -> (Player, Player) {
    let mut helper = stage.enter("helper").await;
    helper.tell("start child").await;
    let child = stage.enter("child").await;
    (helper, child)
}

// Behaviour: an owner killed outright, so that nothing of its own runs, takes its helper and what
// the helper started with it.
#[tokio::test]
async fn an_owner_killed_outright_takes_its_helper_and_the_helpers_child() {
    let stage = Stage::new().await;
    let mut owner = Command::new(current_exe().expect("test binary"))
        .args(PLAY)
        .env(PART, "owner")
        .env(STAGE, stage.address())
        .spawn()
        .expect("start the owner");
    let owned = stage.enter("owner").await;
    let (helper, child) = helper_with_child(&stage).await;
    owner.kill().expect("kill");
    owner.wait().expect("reap");
    owned.gone().await;
    helper.gone().await;
    child.gone().await;
}

// Behaviour: a stop ends the helper and what it started; a drop does too, without being waited for.
#[tokio::test]
async fn a_stop_and_a_drop_end_the_helper_and_what_it_started() {
    let stage = Stage::new().await;
    for stopped in [true, false] {
        let (owned, mut runs) = Helper::start(stage.spec("helper"), Logged::default());
        let mut status = owned.status();
        let _run = next_run(&mut runs).await;
        let (helper, child) = helper_with_child(&stage).await;
        if stopped {
            soon("stop", owned.stop()).await;
        } else {
            drop(owned);
        }
        helper.gone().await;
        child.gone().await;
        until(&mut status, "end", |status| matches!(&status.state, State::Ended(Ended { why: Why::Stopped, .. }))).await;
        assert!(soon("the last run", runs.next()).await.is_none());
    }
}

// Behaviour: a helper that exits takes what it started with it, says how it ended and what it wrote
// last, and with no restart asked for waits to be asked.
#[tokio::test]
async fn a_helper_that_exits_says_why_and_starts_again_only_when_asked() {
    let stage = Stage::new().await;
    let log = Logged::default();
    let (owned, mut runs) = Helper::start(stage.spec("helper"), log.clone());
    let run = next_run(&mut runs).await;
    let (mut helper, child) = helper_with_child(&stage).await;
    helper.tell("complain no page to show").await;
    helper.tell("exit 3").await;
    helper.gone().await;
    child.gone().await;
    soon("the run's end", run.over()).await;
    drop(run);
    let ended = soon("end", runs.next()).await.expect("not stopped").err().expect("its end");
    assert_eq!(ended.why.to_string(), if cfg!(windows) { "exited with exit code: 3" } else { "exited with exit status: 3" });
    assert!(!ended.ready);
    assert!(ended.output.ends_with("no page to show"), "{ended:?}");
    assert_eq!(*owned.status().borrow(), Status { state: State::Ended(ended.clone()), starts: 1 });
    assert!(log.has("output: no page to show") && log.has(&format!("note: {}", ended.why)));

    owned.restart();
    next_run(&mut runs).await.ready();
    stage.enter("helper").await;
    until(&mut owned.status(), "ready again", |status| *status == Status { state: State::Ready, starts: 2 }).await;
}

// Behaviour: asked for another while one runs, the owner gets it at once: that one ends first, and
// what it left in the next one's way is removed.
#[tokio::test]
async fn a_restart_ends_the_run_and_starts_the_next_at_once() {
    let stage = Stage::new().await;
    let mut spec = stage.spec("helper");
    // A wait for this would fail the test.
    spec.restart = Some(Restart { first: Duration::from_secs(3600), when: |_| true });
    let folder = tempfile::tempdir().expect("folder");
    let left = folder.path().join("left");
    spec.stale = vec![left.clone()];
    let (owned, mut runs) = Helper::start(spec, Logged::default());
    drop(next_run(&mut runs).await);
    let (helper, child) = helper_with_child(&stage).await;
    std::fs::write(&left, "").expect("what a run leaves");
    owned.restart();
    helper.gone().await;
    child.gone().await;
    next_run(&mut runs).await;
    stage.enter("helper").await;
    assert!(!left.exists(), "the last run's leavings are in the next one's way");
}

// Behaviour: the program has its arguments, folder and environment, with a variable set and one
// removed; what a variable holds is written nowhere.
#[tokio::test]
async fn a_program_has_its_folder_and_environment_and_no_value_is_logged() {
    let stage = Stage::new().await;
    let folder = tempfile::tempdir().expect("folder");
    let log = Logged::default();
    let mut spec = stage.spec("helper");
    spec.folder = Some(folder.path().into());
    spec.env.extend([("RIGGING_TEST_TOKEN".into(), Some("hunter2".into())), ("PATH".into(), None)]);
    let (_owned, mut runs) = Helper::start(spec, log.clone());
    let run = next_run(&mut runs).await;
    let mut helper = stage.enter("helper").await;
    helper.tell("variable RIGGING_TEST_TOKEN").await;
    assert_eq!(helper.line().await, "hunter2");
    helper.tell("variable PATH").await;
    assert_eq!(helper.line().await, "unset");
    helper.tell("folder").await;
    let ran = helper.line().await;
    assert_eq!(Path::new(&ran).canonicalize().expect("folder"), folder.path().canonicalize().expect("folder"));
    helper.tell("exit 1").await;
    drop(run);
    let ended = soon("end", runs.next()).await.expect("not stopped").err().expect("its end");
    assert!(!format!("{ended:?}").contains("hunter2") && !log.has("hunter2"));
}

// Behaviour: an owner that asks for them has the helper's stdin and stdout, and only stderr goes
// to the log; what the owner makes of a run's last output still counts after its exit.
#[tokio::test]
async fn an_owner_speaks_with_its_helper_and_reads_what_it_wrote_last() {
    let stage = Stage::new().await;
    let log = Logged::default();
    let mut spec = stage.spec("helper");
    (spec.stdin, spec.stdout) = (true, true);
    let (_owned, mut runs) = Helper::start(spec, log.clone());
    let mut run = next_run(&mut runs).await;
    let (mut to, from) = (run.stdin.take().expect("stdin"), run.stdout.take().expect("stdout"));
    let mut lines = BufReader::new(from).lines();
    let mut helper = stage.enter("helper").await;
    helper.tell("echo").await;
    to.write_all(b"hello\n").await.expect("write");
    while soon("the echo", lines.next_line()).await.expect("read").expect("open") != "heard hello" {}
    helper.tell("print last words").await;
    helper.tell("exit 0").await;
    helper.gone().await;
    soon("the run's end", run.over()).await;
    let mut last = Vec::new();
    while let Some(line) = soon("its last output", lines.next_line()).await.expect("read") {
        last.push(line);
    }
    assert!(last.contains(&"last words".to_owned()), "{last:?}");
    run.refuse("it left without a word of thanks");
    drop(run);
    let ended = soon("end", runs.next()).await.expect("not stopped").err().expect("its end");
    assert_eq!(ended.why, Why::Refused("it left without a word of thanks".into()));
    assert!(!log.has("last words"));
}

// Behaviour: an owner's refusal ends the helper and what it started, for the owner's reason.
#[tokio::test]
async fn a_refused_helper_is_ended() {
    let stage = Stage::new().await;
    let (_owned, mut runs) = Helper::start(stage.spec("helper"), Logged::default());
    let run = next_run(&mut runs).await;
    let (helper, child) = helper_with_child(&stage).await;
    run.refuse("it speaks another version");
    drop(run);
    helper.gone().await;
    child.gone().await;
    let ended = soon("end", runs.next()).await.expect("not stopped").err().expect("its end");
    assert_eq!(ended.why.to_string(), "refused: it speaks another version");
}

// Behaviour: a helper that keeps failing is started again after the first wait, doubling to 30 s,
// and says why it did not start.
#[tokio::test(start_paused = true)]
async fn the_wait_doubles_to_thirty_seconds() {
    let mut spec = Spec::new("rigging-no-such-program");
    spec.restart = Some(Restart { first: Duration::from_millis(100), when: |_| true });
    let (owned, _runs) = Helper::start(spec, Logged::default());
    let mut status = owned.status();
    let mut expected = Duration::from_millis(100);
    for _ in 0..12 {
        let waiting = status.wait_for(|status| matches!(status.state, State::Waiting(..))).await.expect("supervised").clone();
        let State::Waiting(Ended { why: Why::NotStarted(_), .. }, delay) = waiting.state else { panic!("{waiting:?}") };
        assert_eq!((delay, waiting.starts), (expected, 0));
        let from = Instant::now();
        status.changed().await.expect("supervised");
        // Tokio's timers fire within the millisecond after they are due.
        assert!((delay..=delay + Duration::from_millis(1)).contains(&from.elapsed()), "{delay:?}, not {:?}", from.elapsed());
        expected = (expected * 2).min(MAX_DELAY);
    }
    assert_eq!(expected, MAX_DELAY);
}

// Behaviour: a run of 30 s has the next wait start over; a shorter one does not. A rule may have
// a run that was never ready wait to be asked.
#[tokio::test(start_paused = true)]
async fn a_long_run_resets_the_wait_and_a_rule_may_end_it() {
    let stage = Stage::new().await;
    let mut spec = stage.spec("helper");
    let first = Duration::from_secs(1);
    spec.restart = Some(Restart { first, when: |ended| ended.ready });
    let (owned, mut runs) = Helper::start(spec, Logged::default());
    let mut status = owned.status();
    for (lasts, waits) in [(0, 1), (29, 2), (30, 1), (0, 2)] {
        let run = next_run(&mut runs).await;
        let mut helper = stage.enter("helper").await;
        run.ready();
        until(&mut status, "ready", |status| status.state == State::Ready).await;
        advance(Duration::from_secs(lasts)).await;
        helper.tell("exit 1").await;
        drop(run);
        let ended = until(&mut status, "wait", |status| matches!(status.state, State::Waiting(..))).await;
        assert!(matches!(ended.state, State::Waiting(_, delay) if delay == first * waits), "{lasts} s: {ended:?}");
        advance(first * waits).await;
    }
    assert_eq!(STABLE, Duration::from_secs(30));
    drop(next_run(&mut runs).await);
    stage.enter("helper").await.tell("exit 1").await;
    let ended = soon("end", runs.next()).await.expect("not stopped").err().expect("its end");
    assert!(!ended.ready);
}

#[cfg(unix)]
mod unix {
    use rigging_process::helper::GRACE;

    use super::*;

    fn script(script: &str) -> Spec {
        let mut spec = Spec::new("/bin/sh");
        spec.args = vec!["-c".into(), script.into()];
        spec.stdout = true;
        spec
    }

    async fn first_line(run: &mut Run) -> String {
        let mut lines = BufReader::new(run.stdout.take().expect("stdout")).lines();
        soon("a line", lines.next_line()).await.expect("read").expect("open")
    }

    // Behaviour: a stopped helper is asked, and has time to finish; one that does not end when
    // asked, or whose child does not, is killed after the grace.
    #[tokio::test]
    async fn a_helper_is_asked_before_it_is_killed() {
        let log = Logged::default();
        let (owned, mut runs) =
            Helper::start(script("trap 'echo tidied >&2; exit' TERM; echo up; while :; do sleep 60 & wait; done"), log.clone());
        assert_eq!(first_line(&mut next_run(&mut runs).await).await, "up");
        soon("stop", owned.stop()).await;
        assert!(log.has("output: tidied"));

        for stubborn in ["trap '' TERM; echo up; while :; do sleep 60; done", "(trap '' TERM; echo up; while :; do sleep 60; done) & wait"]
        {
            let (owned, mut runs) = Helper::start(script(stubborn), Logged::default());
            assert_eq!(first_line(&mut next_run(&mut runs).await).await, "up");
            let asked = std::time::Instant::now();
            soon("stop", owned.stop()).await;
            assert!(asked.elapsed() >= GRACE, "killed after {:?}", asked.elapsed());
        }
    }

    // Behaviour: once the helper has ended, stopped or with an owner killed outright, so has all
    // that was to end it: none of it waits out the grace.
    #[tokio::test]
    async fn nothing_outlives_a_helper_that_ends_when_asked() {
        for killed in [true, false] {
            let stage = Stage::new().await;
            let mut owner = Command::new(current_exe().expect("test binary"))
                .args(PLAY)
                .env(PART, "owner")
                .env(STAGE, stage.address())
                .spawn()
                .expect("start the owner");
            let mut owned = stage.enter("owner").await;
            let (helper, child) = helper_with_child(&stage).await;
            let asked = std::time::Instant::now();
            if killed {
                owner.kill().expect("kill");
            } else {
                owned.tell("stop").await;
            }
            owner.wait().expect("reap");
            helper.gone().await;
            child.gone().await;
            owned.gone().await;
            assert!(asked.elapsed() < GRACE, "killed: {killed}; the last of it ended after {:?}", asked.elapsed());
        }
    }

    // Behaviour: a helper a signal ended says which: its own exit is what the owner sees.
    #[tokio::test]
    async fn a_killed_helper_says_what_killed_it() {
        let (_owned, mut runs) = Helper::start(script("kill -KILL $$"), Logged::default());
        drop(next_run(&mut runs).await);
        let ended = soon("end", runs.next()).await.expect("not stopped").err().expect("its end");
        assert!(ended.why.to_string().contains("signal: 9"), "{ended:?}");
    }
}
