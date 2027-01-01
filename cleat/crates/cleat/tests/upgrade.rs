//! The first update from a release that gave each process a directory of its
//! own, `<name>@N` (#439). The older side is the real binary of that release,
//! which nothing here builds: name one in `CLEAT_TEST_PREVIOUS_RELEASE` to run
//! these, for example a build of commit 1b19ec09d. They go with
//! `src/numbered_layout.rs`, whose own tests cover roots where nothing runs.
#![cfg(all(unix, feature = "ghostty-vt"))]

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

struct Root {
    temp: tempfile::TempDir,
    previous: OsString,
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn listens(socket: &Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_ok()
}

impl Root {
    /// `default@1` to `default@{generations}`, each still running and hosting
    /// the session of its number, as after that many updates that left a
    /// session behind; and two recordings: `early`, which ended normally, and
    /// `cut`, whose process died under it.
    fn after_updates(generations: usize) -> Option<Self> {
        let Some(previous) = std::env::var_os("CLEAT_TEST_PREVIOUS_RELEASE") else {
            eprintln!("skipped: CLEAT_TEST_PREVIOUS_RELEASE names no binary");
            return None;
        };
        let root = Self { temp: tempfile::Builder::new().prefix("cleat-up-").tempdir_in("/tmp").unwrap(), previous };
        root.launch("default@9", "cut");
        let pid = std::fs::read_to_string(root.path("default@9/daemon.pid")).unwrap().trim().parse().unwrap();
        unsafe { libc::kill(pid, libc::SIGKILL) };
        wait_until("its process to die", || !listens(&root.path("default@9/socket")));
        for generation in 1..=generations {
            let name = format!("default@{generation}");
            root.launch(&name, &format!("s{generation}"));
            let alias = root.path("default");
            let _ = std::fs::remove_file(&alias);
            std::os::unix::fs::symlink(&name, alias).unwrap();
            if generation == 1 {
                root.launch(&name, "early");
                root.send(&root.previous, &name, "early", "exit 0");
                wait_until("the early session's end", || !root.listed(&root.previous).iter().any(|(id, _)| id == "early"));
            }
        }
        Some(root)
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.temp.path().join(relative)
    }

    fn run(&self, binary: &OsString, args: &[&str], environment: &[(&str, &str)]) -> Output {
        let mut command = Command::new(binary);
        command.arg("--runtime-root").arg(self.temp.path()).args(args).stdin(Stdio::null());
        for name in ["CLEAT_DAEMON", "CLEAT_SESSION", "CLEAT_OUTPUT_DAEMON", "CLEAT_RUNTIME_DIR", "CARGO_BIN_EXE_cleat"] {
            command.env_remove(name);
        }
        command.envs(environment.iter().copied()).output().unwrap()
    }

    fn new_cleat(&self, args: &[&str]) -> String {
        let output = self.run(&env!("CARGO_BIN_EXE_cleat").into(), args, &[]);
        let [stdout, stderr] = [&output.stdout, &output.stderr].map(|text| String::from_utf8_lossy(text));
        assert!(output.status.success(), "{args:?}: {stdout}{stderr}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn launch(&self, daemon: &str, id: &str) {
        let output = self.run(&self.previous, &["--server", daemon, "launch", id, "--record", "--cmd", "sh"], &[]);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    fn send(&self, binary: &OsString, daemon: &str, id: &str, text: &str) {
        let output = self.run(binary, &["--server", daemon, "send", id, text], &[]);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    /// Each listed session, and whether it is reported as lost.
    fn listed(&self, binary: &OsString) -> Vec<(String, bool)> {
        let output = self.run(binary, &["list", "--json"], &[]);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let sessions: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
        sessions.iter().map(|session| (session["id"].as_str().unwrap().into(), session["error"].is_string())).collect()
    }

    fn sessions(&self) -> Vec<(String, bool)> {
        self.listed(&env!("CARGO_BIN_EXE_cleat").into())
    }

    fn answers(&self, id: &str) {
        self.new_cleat(&["send", id, "echo works-$((40+2))"]);
        wait_until(&format!("{id} to answer"), || self.new_cleat(&["capture", id]).contains("works-42"));
    }

    fn entries(&self) -> Vec<String> {
        let mut names: Vec<_> =
            std::fs::read_dir(self.temp.path()).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names.retain(|name| !name.starts_with('.'));
        names
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        for entry in std::fs::read_dir(self.temp.path()).unwrap().flatten() {
            if let Ok(pid) = std::fs::read_to_string(entry.path().join("daemon.pid")) {
                if let Ok(pid) = pid.trim().parse::<i32>() {
                    unsafe { libc::kill(pid, libc::SIGTERM) };
                }
            }
        }
    }
}

#[test]
fn an_update_brings_every_generation_under_one_root() {
    let Some(root) = Root::after_updates(5) else { return };
    // Installed, not yet updated: everything is found and nothing is changed.
    assert_eq!(root.sessions().iter().filter(|(_, lost)| !lost).count(), 5);
    root.answers("s2");
    assert!(root.path("default").is_symlink());

    let report: serde_json::Value = serde_json::from_str(&root.new_cleat(&["server", "handover", "--json"])).unwrap();
    assert_eq!(report["moved"].as_array().unwrap().len(), 5, "{report}");
    let daemons = root.new_cleat(&["daemons"]);
    assert!(!daemons.lines().filter(|line| line.contains(root.temp.path().to_str().unwrap())).any(|line| line.contains('@')), "{daemons}");
    for generation in 1..=5 {
        root.answers(&format!("s{generation}"));
    }
    wait_until("the numbered directories to go", || root.entries() == ["default"]);
    let expected: Vec<(String, bool)> = [("cut", true), ("s1", false), ("s2", false), ("s3", false), ("s4", false), ("s5", false)]
        .map(|(id, lost)| (id.into(), lost))
        .into();
    assert_eq!(root.sessions(), expected);
    root.new_cleat(&["send", "s1", "exit 3"]);
    let cast = root.path("default/sessions/s1/session.cast");
    wait_until("the recorded exit", || std::fs::read_to_string(&cast).unwrap().contains(r#""x", "3""#));
}

#[test]
fn a_session_that_refuses_to_move_is_reached_at_the_one_address() {
    let Some(root) = Root::after_updates(3) else { return };
    let refuse = [("CLEAT_TEST_TRANSFER_REFUSE_ADOPTION", "not today"), ("CLEAT_TEST_TRANSFER_REFUSE_ID", "s2")];
    let output = root.run(&env!("CARGO_BIN_EXE_cleat").into(), &["server", "handover"], &refuse);
    assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("s2: stayed"));
    for id in ["s1", "s2", "s3"] {
        root.answers(id);
    }
    assert!(root.path("default@2/sessions/s2").is_dir());
    root.new_cleat(&["send", "s2", "exit 0"]);
    // Its process, of the previous release, still runs or has just gone.
    wait_until("the end of s2", || root.sessions().iter().all(|(id, _)| id != "s2"));
    wait_until("the last numbered directory to go", || root.entries() == ["default"]);
    assert!(root.path("default/sessions/s2/session.cast").is_file());
    assert_eq!(root.sessions(), [("cut", true), ("s1", false), ("s3", false)].map(|(id, lost)| (id.into(), lost)));
}

// The older release serves an updated root as one from before generations, and
// puts new sessions into numbered directories beside it.
#[test]
fn going_back_to_the_previous_release_and_forward_again_keeps_every_session() {
    let Some(root) = Root::after_updates(2) else { return };
    root.new_cleat(&["server", "handover"]);
    wait_until("the numbered directories to go", || root.entries() == ["default"]);

    let previous = root.previous.clone();
    root.send(&previous, "default", "s1", "echo back-$((40+2))");
    wait_until("the older client's input", || root.new_cleat(&["capture", "s1"]).contains("back-42"));
    // Its own update command, run by its installer.
    let drained = root.run(&previous, &["server", "drain"], &[]);
    assert!(drained.status.success(), "{}", String::from_utf8_lossy(&drained.stderr));
    root.launch("default", "meanwhile");
    assert!(root.entries().iter().any(|name| name.contains('@')), "{:?}", root.entries());

    let expected: Vec<(String, bool)> =
        [("cut", true), ("meanwhile", false), ("s1", false), ("s2", false)].map(|(id, lost)| (id.into(), lost)).into();
    assert_eq!(root.sessions(), expected);
    root.answers("meanwhile");
    let report: serde_json::Value = serde_json::from_str(&root.new_cleat(&["server", "handover", "--json"])).unwrap();
    assert_eq!(report["moved"].as_array().unwrap().len(), 1, "{report}");
    wait_until("the numbered directories to go again", || root.entries() == ["default"]);
    assert_eq!(root.sessions(), expected);
    for id in ["meanwhile", "s1", "s2"] {
        root.answers(id);
    }
}

// Killed at different moments, so that some runs cut moves short.
#[test]
fn an_import_whose_process_died_is_finished_by_the_next_command() {
    std::thread::scope(|scope| {
        for delay in [0, 40, 60, 80, 120] {
            scope.spawn(move || finish_an_import_cut_after(delay));
        }
    });
}

fn finish_an_import_cut_after(delay: u64) {
    let Some(root) = Root::after_updates(2) else { return };
    for index in 0..12 {
        root.launch("default@2", &format!("more{index}"));
    }
    let mut update = Command::new(env!("CARGO_BIN_EXE_cleat"))
        .arg("--runtime-root")
        .arg(root.temp.path())
        .args(["--server", "default", "serve", "--replace"])
        .env_remove("CLEAT_DAEMON")
        .env_remove("CLEAT_SESSION")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(delay));
    update.kill().unwrap();
    update.wait().unwrap();

    // Nothing is missing: a session runs, or is listed as lost with its
    // recording. This listing already finishes an import that had begun.
    let sessions = root.sessions();
    assert_eq!(sessions.iter().filter(|(id, _)| id != "cut").count(), 14, "after {delay} ms: {sessions:?}");
    let running: Vec<_> = sessions.into_iter().filter(|(_, lost)| !lost).map(|(id, _)| id).collect();
    for id in running.iter().take(3) {
        root.answers(id);
    }
    root.new_cleat(&["server", "handover"]);
    wait_until("the numbered directories to go", || root.entries() == ["default"]);
    // The older process may only have found out since that it had handed one
    // over just before. That one is lost too, and not forgotten.
    let sessions = root.sessions();
    assert_eq!(sessions.len(), 15, "after {delay} ms: {sessions:?}");
    let mut kept = sessions.iter().filter(|(_, lost)| !lost);
    assert!(kept.all(|(id, _)| running.contains(id)), "after {delay} ms: {sessions:?} of {running:?}");
    assert!(listens(&root.path("default/socket")));
    assert_eq!(std::fs::read_dir(root.path("default/sessions")).unwrap().count(), 16);
}

// flotilla-org/flotilla#6027: a release from before observations is followed over the same
// connection, and what it cannot say is not made up. Any release that hosts its sessions in
// one process does here.
#[test]
fn an_observing_client_follows_the_previous_releases_sessions() {
    let Some(previous) = std::env::var_os("CLEAT_TEST_PREVIOUS_RELEASE") else {
        eprintln!("skipped: CLEAT_TEST_PREVIOUS_RELEASE names no binary");
        return;
    };
    let root = Root { temp: tempfile::Builder::new().prefix("cleat-up-").tempdir_in("/tmp").unwrap(), previous };
    root.launch("default", "s1");
    let (wake, woken) = std::sync::mpsc::channel();
    let opener = Box::new(cleat_client::transport::Socket(root.path("default/socket")));
    let wake = std::sync::Arc::new(move || {
        let _ = wake.send(());
    });
    let connection = cleat_client::connection::Connection::open_observing(opener, Vec::new(), wake);
    let wait = |what: &str, look: &dyn Fn(&cleat_client::client::Client) -> bool| {
        while !connection.read(look) {
            woken.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("waited for {what}"));
        }
    };
    wait("s1", &|client| client.observations().sessions.contains_key("s1"));
    let seen = connection.read(|client| client.observations().sessions["s1"].clone());
    assert!(!seen.whole);
    assert_eq!(seen.session.output_changed_at_unix_ms, None);
    root.send(&root.previous, "default", "s1", "exit 0");
    wait("its end", &|client| !client.observations().sessions.contains_key("s1"));
    connection.shutdown();
}
