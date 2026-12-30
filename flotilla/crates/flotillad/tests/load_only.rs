//! `flotillad --load-only` over a copy of a host's state: it serves reads, and starts, reaches and
//! writes nothing.
#![cfg(target_os = "linux")]

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_resources::ConvoyPhase;

/// A host's directories, short enough under `/tmp` for a socket, and what its programs were run with.
struct Host {
    root: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let host = Self { root: tempfile::Builder::new().prefix("fd-load.").tempdir_in("/tmp").expect("host directory") };
        for directory in [host.state(), host.programs(), host.config()] {
            std::fs::create_dir_all(directory).expect("directory");
        }
        // Every program a daemon looks for or runs.
        for program in ["sh", "git", "gh", "docker", "cleat", "ssh", "curl", "claude", "codex", "tender", "test", "cat", "df"] {
            let path = host.programs().join(program);
            std::fs::write(&path, format!("#!/bin/sh\necho \"$0 $*\" >> {}\n", host.ran().display())).expect("program");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("executable");
        }
        host
    }

    fn state(&self) -> PathBuf {
        self.root.path().join("state")
    }

    fn programs(&self) -> PathBuf {
        self.root.path().join("bin")
    }

    fn ran(&self) -> PathBuf {
        self.root.path().join("ran")
    }

    fn config(&self) -> PathBuf {
        self.root.path().join("home/.config/flotilla")
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_flotillad"));
        command
            .env_clear()
            .env("HOME", self.root.path().join("home"))
            .env("TMPDIR", self.root.path())
            .env("PATH", self.programs())
            .env("GITHUB_TOKEN", "a-token")
            .env("ANTHROPIC_API_KEY", "a-key");
        command
    }

    fn load_only(&self) -> Command {
        let mut command = self.command();
        command.arg("--load-only").arg(self.state());
        command
    }

    /// Every file of the state directory with its bytes, but for SQLite's index of the log, which a
    /// reader makes beside a store, and an empty log beside it.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn add(directory: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in std::fs::read_dir(directory).expect("directory") {
                let path = entry.expect("entry").path();
                let name = path.to_string_lossy();
                if path.is_dir() {
                    add(&path, files);
                } else if !name.ends_with("-shm") {
                    let bytes = std::fs::read(&path).expect("file");
                    if !(name.ends_with("-wal") && bytes.is_empty()) {
                        files.insert(path, bytes);
                    }
                }
            }
        }
        let mut files = BTreeMap::new();
        add(&self.state(), &mut files);
        files
    }
}

/// A daemon that is killed however its test ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    /// `command`'s daemon once it says it serves, with what it says.
    fn started(mut command: Command) -> (Self, String) {
        let mut child = command.stdout(Stdio::piped()).spawn().expect("flotillad runs");
        let mut said = String::new();
        BufReader::new(child.stdout.take().expect("its output")).read_line(&mut said).expect("what it says");
        (Self(child), said)
    }

    /// Its sockets that are of the internet, by the system's tables.
    fn connections(&self) -> Vec<String> {
        let process = PathBuf::from(format!("/proc/{}", self.0.id()));
        let open: BTreeSet<String> = std::fs::read_dir(process.join("fd"))
            .expect("its files")
            .filter_map(|file| std::fs::read_link(file.ok()?.path()).ok())
            .filter_map(|file| Some(file.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.to_owned()))
            .collect();
        assert!(!open.is_empty(), "it serves a socket");
        ["tcp", "tcp6", "udp", "udp6"]
            .into_iter()
            .flat_map(|table| {
                let table = std::fs::read_to_string(process.join("net").join(table)).unwrap_or_default();
                table.lines().map(str::to_owned).collect::<Vec<_>>()
            })
            .filter(|line| line.split_whitespace().nth(9).is_some_and(|inode| open.contains(inode)))
            .collect()
    }

    fn stop(mut self) {
        // SAFETY: the process is this test's child, and has not been waited for.
        assert_eq!(unsafe { libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM) }, 0);
        assert!(self.0.wait().expect("its end").success());
    }
}

/// What `socket` answers `request` with.
fn call(socket: &Path, request: &str, body: &str) -> String {
    let mut stream = UnixStream::connect(socket).expect("the socket");
    stream.set_read_timeout(Some(Duration::from_secs(60))).expect("a bound");
    write!(
        stream,
        "{request} HTTP/1.1\r\nHost: flotilla.local\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .expect("the request");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("the answer");
    answer
}

/// Leaves in `state` what a daemon killed at work leaves: a crew mid-turn, and a convoy just asked
/// for, which its next start would place. The running convoy's name.
fn killed_at_work(state: &Path) -> String {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().expect("runtime");
    runtime.block_on(async {
        let daemon = TestDaemon::builder().start().await;
        let running = daemon.dispatch(CrewMix::LongRunner, DUMMY_FULFILMENT_KIND).await;
        daemon.wait_convoy("Active", |convoy| convoy.launch.name == running && convoy.phase == ConvoyPhase::Active).await;
        daemon.request_convoy(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
        let from = daemon.config_dir();
        let _stopped = daemon.crash().await;
        let copied = Command::new("cp").arg("-r").arg(from.join(".")).arg(state).status().expect("cp");
        assert!(copied.success());
        running
    })
}

#[test]
fn it_loads_a_store_with_work_due_and_starts_reaches_and_writes_nothing() {
    let host = Host::new();
    let running = killed_at_work(&host.state());
    // A daemon that read the account's own configuration would refuse to start.
    std::fs::write(host.config().join("daemon.toml"), "not = [toml").expect("daemon.toml");
    let before = host.files();
    assert!(before.keys().any(|path| path.ends_with("engine.sqlite")));

    let (daemon, said) = Running::started(host.load_only());
    let socket = PathBuf::from(said.split_once("--socket ").and_then(|(_, rest)| rest.split_once(' ')).expect("its socket").0);
    let memory = call(&socket, "GET /v1/memory", "");
    assert!(memory.contains("\"unclaimed\""), "{memory}");
    let convoys = call(&socket, "GET /tables/convoy/rows", "");
    assert!(convoys.contains(&running), "{convoys}");

    let create = flotilla_protocol::Command::builder().action(catalog::dispatch("late", "dummy-coder", DUMMY_FULFILMENT_KIND)).build();
    let taken = call(&socket, "POST /v1/commands", &serde_json::to_string(&create).expect("a command"));
    let url = taken.lines().find_map(|line| line.strip_prefix("location: ")).unwrap_or_else(|| panic!("{taken}"));
    let deadline = Instant::now() + Duration::from_secs(60);
    let refused = loop {
        let answer = call(&socket, &format!("GET {url}"), "");
        if answer.contains("only loads") {
            break answer;
        }
        assert!(Instant::now() < deadline, "{answer}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(refused.contains("this daemon only loads its store: nothing is written to it"), "{refused}");

    // A daemon that ran would by now have placed the convoy asked for and looked for its crew.
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        assert_eq!(daemon.connections(), Vec::<String>::new());
        std::thread::sleep(Duration::from_millis(100));
    }
    daemon.stop();
    assert_eq!(std::fs::read_to_string(host.ran()).unwrap_or_default(), "", "it ran a command");
    assert!(host.files() == before, "it changed the state directory");
    assert!(!host.config().join("run").exists(), "it told others of its socket");
}

#[test]
fn it_refuses_a_state_directory_in_use() {
    let host = Host::new();
    std::fs::write(host.config().join("daemon.toml"), "fleet = \"lab\"\nmachine_id = \"in-use\"\n").expect("daemon.toml");
    let mut daemon = host.command();
    daemon.arg("--state-dir").arg(host.state()).env("TENDER_ROOT", host.root.path().join("tender"));
    let _running = Running(daemon.spawn().expect("flotillad runs"));
    let socket = host.config().join("run/flotilla.sock");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !socket.exists() {
        assert!(Instant::now() < deadline, "the daemon starts");
        std::thread::sleep(Duration::from_millis(20));
    }

    // So that the other test's finding none run means something.
    assert_ne!(std::fs::read_to_string(host.ran()).unwrap_or_default(), "", "a daemon that runs runs these commands");

    let refused = host.load_only().output().expect("flotillad runs");
    assert!(!refused.status.success());
    let error = String::from_utf8(refused.stderr).expect("UTF-8");
    assert!(error.contains("a running flotillad has") && error.contains("give a copy"), "{error}");
    assert!(socket.exists(), "the running daemon keeps its socket");
}
