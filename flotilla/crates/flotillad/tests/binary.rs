use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::{Command, Output},
};

#[test]
fn installed_package_exposes_flotillad_binary() {
    let flotillad = env!("CARGO_BIN_EXE_flotillad");
    let status = Command::new(flotillad).arg("--help").status().expect("flotillad help should run");

    assert!(status.success(), "flotillad --help should succeed");
}

#[test]
fn binaries_report_their_build_and_interface_version_ranges() {
    // Every binary target of this package must report the generated identity, so adding an
    // entry point without initialization cannot silently advertise "unknown". `flotilla`'s is
    // checked in its own package.
    let binaries = [("flotillad", env!("CARGO_BIN_EXE_flotillad"))];
    // The package's binary targets, explicit and automatic, as Cargo discovers them: from the
    // tree's dependency graph, which buck2/regenerate.sh writes from `cargo metadata` and checks
    // is current. Buck names it in FLOTILLA_WORKSPACE_GRAPH; under Cargo it is in buck2/ at the
    // tree's root.
    let graph = std::env::var_os("FLOTILLA_WORKSPACE_GRAPH")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../buck2/workspace-graph.json"));
    let graph: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&graph).expect("read the workspace graph")).expect("graph JSON");
    let package = &graph[format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"))];
    let targets: BTreeSet<_> =
        package["binaries"].as_array().expect("package binaries").iter().map(|name| name.as_str().expect("binary target name")).collect();
    assert_eq!(targets, binaries.iter().map(|(name, _)| *name).collect(), "every binary needs identity coverage");
    for (_, binary) in binaries {
        let output = Command::new(binary).arg("--version").output().expect("binary version should run");

        assert!(output.status.success(), "{} --version should succeed", binary);
        let stdout = String::from_utf8(output.stdout).expect("version output should be UTF-8");
        assert!(
            stdout.contains(&format!("wire={}", env!("FLOTILLA_BUILD_ID"))),
            "{} should report its wire generation, got {stdout:?}",
            binary
        );
        assert!(
            stdout.contains(&flotilla_protocol::versions::ranges()),
            "{} should report its interface version ranges, got {stdout:?}",
            binary
        );
    }
}

// Glue: the final executable injects one diagnostic identity shared by client and daemon.
// This integration binary isolates process-wide identity initialization from library tests.
#[test]
fn executable_identity_is_shared_with_libraries() {
    assert_eq!(flotilla_daemon_api::build_info::build_id(), "unknown");
    assert!(std::panic::catch_unwind(|| flotilla_daemon_api::build_info::initialize_build_id("")).is_err());
    assert_eq!(flotilla_daemon_api::build_info::build_id(), "unknown");
    flotilla_daemon_api::build_info::initialize_build_id(env!("FLOTILLA_BUILD_ID"));
    assert_eq!(flotilla_daemon_api::build_info::build_id(), env!("FLOTILLA_BUILD_ID"));
    assert_eq!(flotilla_client::build_id(), env!("FLOTILLA_BUILD_ID"));
    // Embedders may repeat initialization, but empty or conflicting identities
    // must not replace the process identity.
    flotilla_daemon_api::build_info::initialize_build_id(env!("FLOTILLA_BUILD_ID"));
    assert!(std::panic::catch_unwind(|| flotilla_daemon_api::build_info::initialize_build_id("")).is_err());
    assert!(std::panic::catch_unwind(|| flotilla_daemon_api::build_info::initialize_build_id("conflicting-build")).is_err());
    assert_eq!(flotilla_daemon_api::build_info::build_id(), env!("FLOTILLA_BUILD_ID"));
}

// `flotilla resource validate` hands over its build, and a flotillad of another refuses it before
// it reads anything; the two directories name one daemon, so one alone is refused; a document is
// checked, and its refusal exits 1.
#[test]
fn validate_checks_its_parent_its_directories_and_its_document() {
    let host = Host::new();
    let document = host.root.path().join("project.yaml");
    std::fs::write(&document, "apiVersion: flotilla.work/v1\nkind: Nonsense\nmetadata: {name: a}\nspec: {}\n").expect("document");
    let run = |arguments: &[&str], parent: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_flotillad"))
            .args(arguments)
            .arg("validate")
            .arg(&document)
            .env("HOME", host.root.path().join("home"))
            .env("FLOTILLA_PARENT_BUILD", parent)
            .output()
            .expect("flotillad runs");
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stderr).expect("UTF-8")
    };
    let mismatched = run(&[], "another-build");
    assert!(mismatched.contains("another-build"), "{mismatched}");
    let one_directory = run(&["--config-dir", "/nowhere"], env!("FLOTILLA_BUILD_ID"));
    assert!(one_directory.contains("--state-dir"), "{one_directory}");
    let refused = run(&[], env!("FLOTILLA_BUILD_ID"));
    assert!(refused.contains("Nonsense"), "{refused}");
}

/// A host's flotillad directories, short enough under `/tmp` for its socket, with a private home.
struct Host {
    root: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let host = Self { root: tempfile::Builder::new().prefix("fd-config.").tempdir_in("/tmp").expect("host directory") };
        std::fs::create_dir_all(host.config()).expect("config directory");
        std::fs::create_dir_all(host.root.path().join("home")).expect("home");
        std::fs::write(host.config().join("daemon.toml"), "fleet = \"lab\"\nhost_name = \"config-check\"\nmachine_id = \"config-check\"\n")
            .expect("daemon.toml");
        host
    }

    fn config(&self) -> PathBuf {
        self.root.path().join("config")
    }

    fn state(&self) -> PathBuf {
        self.root.path().join("state")
    }

    /// daemon.toml with `addition` after its keys.
    fn daemon_toml(&self, addition: &str) {
        std::fs::write(
            self.config().join("daemon.toml"),
            format!("fleet = \"lab\"\nhost_name = \"config-check\"\nmachine_id = \"config-check\"\n{addition}"),
        )
        .expect("daemon.toml");
    }

    /// daemon.toml giving a drydock instance a lab reach with no port.
    fn unreachable_lab(&self) {
        self.daemon_toml("[drydock.provider.sandbox.lab_reach]\nhostname = \"lab\"\nport = 0\n");
    }

    /// flotillad over these directories; a start ends on its own after a second without clients.
    fn flotillad(&self, arguments: &[&str]) -> Output {
        self.command(arguments).output().expect("flotillad runs")
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_flotillad"));
        command
            .arg("--config-dir")
            .arg(self.config())
            .arg("--state-dir")
            .arg(self.state())
            .args(arguments)
            .env("HOME", self.root.path().join("home"))
            .env("TENDER_ROOT", self.root.path().join("tender"))
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME");
        command
    }

    /// Every file under `directory`, with its bytes.
    fn files(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        let Ok(entries) = std::fs::read_dir(directory) else { return files };
        for entry in entries {
            let path = entry.expect("directory entry").path();
            if path.is_dir() {
                files.extend(Self::files(&path));
            } else {
                files.insert(path.clone(), std::fs::read(&path).expect("file bytes"));
            }
        }
        files
    }

    /// The store's files: its database and the write-ahead log beside it.
    fn store(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        Self::files(&self.state()).into_iter().filter(|(path, _)| path.to_string_lossy().contains("engine.sqlite")).collect()
    }
}

// The check refuses as a start refuses, with the start's words, and leaves the host as it found it:
// no state written, no socket bound.
#[test]
fn check_config_refuses_as_a_start_refuses() {
    let host = Host::new();
    host.unreachable_lab();
    let before = Host::files(host.root.path());
    let check = host.flotillad(&["--check-config"]);
    assert_eq!(check.status.code(), Some(1), "{check:?}");
    let refusal = String::from_utf8(check.stderr).expect("UTF-8 error");
    assert!(refusal.contains("lab reach requires a hostname and nonzero port"), "{refusal}");
    assert_eq!(Host::files(host.root.path()), before, "the check wrote to the host");
    assert!(!host.config().join("run").exists(), "the check made a socket directory");

    let start = host.flotillad(&["--timeout", "1"]);
    assert_eq!(start.status.code(), Some(1), "{start:?}");
    assert_eq!(String::from_utf8(start.stderr).expect("UTF-8 error"), refusal);

    host.daemon_toml("[drydock.provider.sandbox.lab_reach]\nhostname = \"lab\"\nport = 2222\n");
    let accepted = host.flotillad(&["--check-config"]);
    assert!(accepted.status.success(), "{accepted:?}");
}

// A charter that could not be fetched as `git_credential` says (#5540) is refused by the check and
// by a start in the same words, before the start writes a store.
#[test]
fn a_charter_credential_that_cannot_be_used_is_refused_before_anything_is_written() {
    let host = Host::new();
    host.daemon_toml(
        "[manifests]\ndir = \"/charter\"\nsource = \"s\"\nreconciler_root = \"h\"\ngit_credential = \"flotilla-work\"\n\
         [manifests.binding]\nkind = \"repository\"\nrepo = \"https://github.com/acme/fleet\"\nbranch = \"main\"\n",
    );
    for arguments in [&["--check-config"][..], &["--timeout", "1"]] {
        let refused = host.flotillad(arguments);
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        let refusal = String::from_utf8(refused.stderr).expect("UTF-8 error");
        assert!(refusal.contains("needs [relay], which this host does not have"), "{refusal}");
    }
    assert!(host.store().is_empty(), "the refused start wrote a store");
}

// A host names its fleet (#4980): without the key, the check and a start each refuse, saying the
// key is missing, and the start writes no store.
#[test]
fn a_daemon_toml_without_a_fleet_is_refused_naming_the_key() {
    let host = Host::new();
    std::fs::write(host.config().join("daemon.toml"), "host_name = \"config-check\"\nmachine_id = \"config-check\"\n")
        .expect("daemon.toml");
    for arguments in [&["--check-config"][..], &["--timeout", "1"]] {
        let refused = host.flotillad(arguments);
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        let refusal = String::from_utf8(refused.stderr).expect("UTF-8 error");
        assert!(refusal.contains("daemon.toml has no `fleet` key"), "{refusal}");
    }
    assert!(host.store().is_empty(), "the refused start wrote a store");
}

// A start refused on config refuses before it writes to the store, so the previous generation can
// start over it again.
#[test]
fn a_start_refused_on_config_leaves_the_store_byte_identical() {
    let host = Host::new();
    let first = host.flotillad(&["--timeout", "1"]);
    assert!(first.status.success(), "{first:?}");
    let store = host.store();
    assert!(!store.is_empty(), "the first start wrote no store under {}", host.state().display());

    host.unreachable_lab();
    let refused = host.flotillad(&["--timeout", "1"]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert_eq!(host.store(), store, "the refused start changed the store");
}

// Behaviour: `flotillad store` prints what a stopped host's store holds, one JSON value a line, and
// leaves the store as it was. Where there is no store, or no such record, it fails saying so.
#[test]
fn store_prints_a_stopped_hosts_records() {
    let host = Host::new();
    let none = host.flotillad(&["store", "show"]);
    assert_eq!(none.status.code(), Some(1), "{none:?}");
    let refusal = String::from_utf8(none.stderr).expect("UTF-8 error");
    assert!(refusal.contains("no engine store at"), "{refusal}");
    assert!(host.store().is_empty(), "the refused read made a store");

    let first = host.flotillad(&["--timeout", "1"]);
    assert!(first.status.success(), "{first:?}");
    let contents = |host: &Host| {
        host.store()
            .into_iter()
            .filter(|(_, bytes)| !bytes.is_empty())
            .filter(|(path, _)| !path.to_string_lossy().ends_with("-shm"))
            .collect::<Vec<_>>()
    };
    let store = contents(&host);
    let shown = host.flotillad(&["store", "show"]);
    assert!(shown.status.success(), "{shown:?}");
    let printed = String::from_utf8(shown.stdout).expect("UTF-8");
    let records: Vec<serde_json::Value> = printed.lines().map(|line| serde_json::from_str(line).expect("a JSON line")).collect();
    let record = records.first().expect("a started daemon stores records");
    let name = format!("{}/{}@{}", record["kind"].as_str().unwrap(), record["name"].as_str().unwrap(), record["home"].as_str().unwrap());
    let history = host.flotillad(&["store", "log", &name]);
    assert!(history.status.success(), "{history:?}");
    assert!(!history.stdout.is_empty());
    let absent = host.flotillad(&["store", "show", "convoy/none"]);
    assert_eq!(absent.status.code(), Some(1), "{absent:?}");
    assert_eq!(contents(&host), store, "reading changed the store");
}

// Behaviour (#5081): a daemon that has stopped holds its lifecycle lock until its process ends, so
// no other opens the store while this one can still write to it. Here a trace collector that never
// answers keeps the process for some seconds after the stop.
/// Porthole's file or any other, while the program it belongs to has it open.
#[test]
fn store_file_looks_at_any_stores_file_and_copies_it() {
    use rigging_sqlite::{
        file::{File, Options},
        params, Database, Error, Store,
    };
    const OTHER: Store =
        Store { name: "other", version: 3, prepare: |write, _| write.script("CREATE TABLE thing (name TEXT)"), unmarked: None };
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("store").join("other.sqlite");
    let copy = directory.path().join("copy.sqlite");
    let store = File::open(&path, &OTHER, Options::default()).expect("open");
    store.write(|write| write.execute("INSERT INTO thing VALUES (?1)", params!["one"])).map_err(|error: Error| error).expect("write");

    let run = |arguments: &[&Path]| {
        let output = Command::new(env!("CARGO_BIN_EXE_flotillad")).args(["store", "file"]).args(arguments).output().expect("flotillad");
        (output.status.success(), String::from_utf8(output.stdout).expect("UTF-8"), String::from_utf8(output.stderr).expect("UTF-8"))
    };
    let (done, printed, error) = run(&[&path, Path::new("--copy-to"), &copy]);
    assert!(done, "{error}");
    let found: serde_json::Value = serde_json::from_str(&printed).expect("one line of JSON");
    assert_eq!(
        (&found["version"], &found["tables"], &found["problems"]),
        (&3.into(), &serde_json::json!({"thing": 1}), &serde_json::json!([]))
    );
    drop(store);
    assert!(run(&[&copy]).1.contains("\"thing\":1"), "the copy has what was in the log");

    let (done, _, error) = run(&[&path, Path::new("--copy-to"), &copy]);
    assert!(!done && error.contains("copy.sqlite"), "{error}");
}

#[test]
fn a_stopping_daemon_keeps_its_lock_until_its_process_ends() {
    let host = Host::new();
    let collector = std::net::TcpListener::bind("127.0.0.1:0").expect("a collector");
    host.daemon_toml(&format!("[tracing]\nendpoint = \"http://{}/v1/traces\"\n", collector.local_addr().expect("its address")));
    let mut daemon = host.command(&["--timeout", "1"]).spawn().expect("flotillad runs");
    let marker = host.state().join("flotillad-active-run.json");
    for present in [true, false] {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while marker.exists() != present {
            assert!(std::time::Instant::now() < deadline, "the run's marker is there while it runs, and gone once it stopped");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    let lock = std::fs::File::open(host.state().join("flotillad-lifecycle.lock")).expect("the lock file");
    assert!(lock.try_lock().is_err(), "the process has not ended");
    assert!(daemon.try_wait().expect("the process").is_none(), "the collector keeps it");
    assert!(daemon.wait().expect("the process").success());
    lock.try_lock().expect("the lock went with the process");
}

/// `method target` on the daemon's socket, as its user: the answer's status line and its body.
fn asked(socket: &Path, method: &str, target: &str) -> Option<(String, Vec<u8>)> {
    use std::io::{Read, Write};
    let mut stream = std::os::unix::net::UnixStream::connect(socket).ok()?;
    stream.write_all(format!("{method} {target} HTTP/1.1\r\nHost: flotilla.local\r\nConnection: close\r\n\r\n").as_bytes()).ok()?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).ok()?;
    let end = answer.windows(4).position(|bytes| bytes == b"\r\n\r\n")?;
    let head = String::from_utf8(answer[..end].to_vec()).ok()?;
    Some((head.lines().next()?.to_owned(), answer[end + 4..].to_vec()))
}

// Behaviour: a daemon told to record from its start is recording before it opens its store, and one
// that is not told to is not recording.
#[test]
fn a_daemon_records_its_allocations_from_its_start_only_when_told_to() {
    let stopped = |arguments: &[&str]| {
        let host = Host::new();
        let mut daemon = host.command(arguments).spawn().expect("flotillad runs");
        let socket = host.config().join("run/flotilla.sock");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let answer = loop {
            if let Some(answer) = asked(&socket, "DELETE", "/v1/allocations/recording") {
                break answer;
            }
            assert!(std::time::Instant::now() < deadline, "the daemon answers on its socket");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        daemon.kill().expect("the daemon is stopped");
        daemon.wait().expect("the process");
        let opened = std::fs::read_dir(host.state()).expect("the state directory").map(|entry| {
            let metadata = entry.expect("an entry").metadata().expect("its metadata");
            metadata.modified().expect("when it was written").duration_since(std::time::UNIX_EPOCH).expect("after 1970").as_nanos()
        });
        (answer, opened.min().expect("the daemon keeps state"))
    };
    let ((status, body), opened) = stopped(&["--record-allocations=4096"]);
    assert_eq!(status, "HTTP/1.1 200 OK");
    let profile = flotilla_tracing::pprof::Profile::from_file(&body).expect("a profile");
    assert!((profile.time_nanos as u128) < opened, "recording since {}, and the first state was written at {opened}", profile.time_nanos);
    assert_eq!(profile.period, 4096);
    assert!(profile.totals().1 > 0, "the daemon holds some of what it allocated");
    let ((status, _), _) = stopped(&[]);
    assert_eq!(status, "HTTP/1.1 409 Conflict");
}
