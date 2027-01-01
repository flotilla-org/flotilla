//! The drydockds `daemon.toml` names, which this daemon drives as their client over drydock's API:
//! a real drydockd's instances are this host's providers, and one that does not answer is a fact
//! the host reports.

use std::{
    os::fd::AsRawFd,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_protocol::{
    commands::CommandValue,
    provider::{Room, RoomAsk, VesselAsk},
    CommandAction,
};
use flotilla_resources::{ConditionValue, Host, ResourceObject, ENVIRONMENT_PROVIDERS_CAPABILITY};

/// drydockd and its Rust host, built from this tree: those Buck built for the test, or under
/// Cargo built once per process.
fn binaries() -> &'static (PathBuf, PathBuf) {
    static BUILT: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
    BUILT.get_or_init(|| {
        let given = |variable: &str| {
            std::env::var_os(variable).filter(|value| !value.is_empty()).map(|path| std::path::absolute(path).expect("an absolute path"))
        };
        if let (Some(drydockd), Some(host)) = (given("DRYDOCKD_TEST_BIN"), given("DRYDOCK_TEST_HOST_BIN")) {
            return (drydockd, host);
        }
        let cargo = std::env::var_os("CARGO").expect("Cargo runs the tests that build drydockd");
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Cargo.toml");
        let output = Command::new(cargo)
            .args([
                "build",
                "--locked",
                "--message-format=json",
                "-p",
                "drydock",
                "--bin",
                "drydockd",
                "-p",
                "drydock-host",
                "--bin",
                "drydock-host",
            ])
            .arg("--manifest-path")
            .arg(&manifest)
            .output()
            .expect("cargo runs");
        assert!(output.status.success(), "build drydockd: {}", String::from_utf8_lossy(&output.stderr));
        let built = |name: &str| {
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .find(|message| message.pointer("/target/name").and_then(|n| n.as_str()) == Some(name))
                .and_then(|message| message.get("executable")?.as_str().map(PathBuf::from))
                .unwrap_or_else(|| panic!("cargo built no {name}"))
        };
        (built("drydockd"), built("drydock-host"))
    })
}

/// The configuration of a drydockd serving one reference instance named `sandbox`.
const SANDBOX: &str = "[providers.sandbox]\nmodule = \"reference\"\ncredential = { env = \"PATH\" }\n";

/// A drydockd started on a socket handed to it, as its socket unit hands it one; it ends with the
/// value.
struct Drydockd {
    dir: tempfile::TempDir,
    process: tokio::process::Child,
}

impl Drydockd {
    async fn start() -> Self {
        Self::serving(SANDBOX).await
    }

    /// One configured by `config`.
    async fn serving(config_text: &str) -> Self {
        let (drydockd, host) = binaries();
        let dir = tempfile::Builder::new().prefix("dd.").tempdir_in("/tmp").expect("drydockd directory");
        let config = dir.path().join("drydock.toml");
        std::fs::write(&config, config_text).expect("drydock.toml");
        let run = dir.path().join("run");
        std::fs::create_dir(&run).expect("run directory");
        std::fs::set_permissions(&run, std::os::unix::fs::PermissionsExt::from_mode(0o700)).expect("private run directory");
        let listener = std::os::unix::net::UnixListener::bind(run.join("drydock.sock")).expect("drydockd's socket");
        let notify = tokio::net::UnixDatagram::bind(dir.path().join("notify")).expect("notify socket");
        let fd = listener.as_raw_fd();
        let mut command = Command::new("sh");
        command
            .args(["-c", "export LISTEN_PID=$$ LISTEN_FDS=1; exec \"$0\" \"$@\""])
            .arg(drydockd)
            .arg("--config")
            .arg(&config)
            .arg("--socket")
            .arg(run.join("drydock.sock"))
            .env("DRYDOCK_HOST_BIN", host)
            .env("NOTIFY_SOCKET", dir.path().join("notify"));
        // SAFETY: dup2 and fcntl are async-signal-safe and touches only the child's descriptor table.
        unsafe {
            command.pre_exec(move || {
                let passed = if fd == 3 { libc::fcntl(3, libc::F_SETFD, 0) } else { libc::dup2(fd, 3) };
                if passed < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let mut process = tokio::process::Command::from(command).kill_on_drop(true).spawn().expect("drydockd starts");
        drop(listener);
        let mut ready = [0; 64];
        let _busy = rigging_process::busy::busy();
        tokio::select! {
            heard = notify.recv(&mut ready) => assert_eq!(&ready[..heard.expect("drydockd's state")], b"READY=1"),
            ended = process.wait() => panic!("drydockd ended before it was ready: {ended:?}"),
        }
        Self { dir, process }
    }

    fn socket(&self) -> PathBuf {
        self.dir.path().join("run").join("drydock.sock")
    }
}

/// `daemon.toml` naming the drydockd at `socket`.
fn naming(socket: &Path) -> String {
    format!("[[drydock.drydockd]]\nsocket = {:?}\n", socket.display().to_string())
}

fn advertised<'a>(host: &'a ResourceObject<Host>, instance: &str) -> Option<&'a serde_json::Value> {
    let providers = host.status.as_ref()?.capabilities.get(ENVIRONMENT_PROVIDERS_CAPABILITY)?.as_array()?;
    providers.iter().find(|provider| provider.get("instance").and_then(|name| name.as_str()) == Some(instance))
}

// The daemon lists the drydockd's instances over its API, and advertises each as this host's.
#[tokio::test(start_paused = true)]
async fn a_running_drydockds_instances_are_this_hosts_providers() {
    let mut drydockd = Drydockd::start().await;
    let daemon = TestDaemon::builder().settings(&naming(&drydockd.socket())).start().await;
    let host = daemon.wait("the drydockd's instance advertised", |host: &ResourceObject<Host>| advertised(host, "sandbox").is_some()).await;
    let sandbox = advertised(&host, "sandbox").expect("advertised");
    assert_eq!(sandbox.pointer("/kind/class").and_then(|class| class.as_str()), Some("cloud_sandbox"), "{sandbox}");
    assert!(host
        .status
        .as_ref()
        .is_some_and(|status| status.conditions.iter().all(|condition| !condition.condition_type.starts_with("Drydockd/"))));
    drop(daemon);
    drydockd.process.kill().await.expect("drydockd ends");
}

// #5445: a publication `daemon.toml` gives no scope is this host's Tender instance's own, which is
// how drydockd publishes it and so how the fleet's drydock kinds name it.
#[tokio::test(start_paused = true)]
async fn a_publication_without_a_scope_is_advertised_under_this_hosts_own() {
    let drydockd = Drydockd::start().await;
    let settings = format!("{}publication = {{ name = \"drydock/api\" }}\n", naming(&drydockd.socket()));
    let daemon = TestDaemon::builder().settings(&settings).tender(true).start().await;
    let own = format!("tender/{}", daemon.account_tender().identity().await.fingerprint.0);
    let named = |host: &ResourceObject<Host>| advertised(host, "sandbox").is_some_and(|sandbox| sandbox.get("drydock").is_some());
    let host = daemon.wait("the drydockd's instance named", named).await;
    assert_eq!(
        advertised(&host, "sandbox").expect("advertised").get("drydock"),
        Some(&serde_json::json!({ "scope": own, "name": "drydock/api" }))
    );
    assert!(host.status.as_ref().is_some_and(|status| status.conditions.iter().all(|c| !c.condition_type.starts_with("Drydockd/"))));
    drop(daemon);

    // Without a Tender nothing knows the scope: the instance is served and the host says what is missing.
    let daemon = TestDaemon::builder().settings(&settings).start().await;
    let missing = |host: &ResourceObject<Host>| {
        let conditions = &host.status.as_ref()?.conditions;
        conditions.iter().find(|c| c.condition_type == "Drydockd/Publication").map(|c| (c.value, c.blocks_readiness))
    };
    let host = daemon.wait("the missing scope", |host: &ResourceObject<Host>| missing(host).is_some()).await;
    assert_eq!(missing(&host), Some((ConditionValue::False, false)));
    assert_eq!(advertised(&host, "sandbox").expect("still served").get("drydock"), None);
}

// Where no drydockd answers at the socket `daemon.toml` names, the host says so, naming the socket,
// and serves none of its instances: nothing stands in for them.
#[tokio::test(start_paused = true)]
async fn an_absent_drydockd_is_a_condition_of_the_host() {
    let dir = tempfile::Builder::new().prefix("dd.").tempdir_in("/tmp").expect("directory");
    let socket = dir.path().join("drydock.sock");
    let daemon = TestDaemon::builder().settings(&naming(&socket)).start().await;
    let host = daemon
        .wait("the absent drydockd's condition", |host: &ResourceObject<Host>| {
            host.status
                .as_ref()
                .is_some_and(|status| status.conditions.iter().any(|condition| condition.condition_type == "Drydockd/Unreachable"))
        })
        .await;
    let status = host.status.as_ref().expect("host status");
    let condition = status.conditions.iter().find(|condition| condition.condition_type == "Drydockd/Unreachable").expect("the condition");
    assert_eq!(condition.value, ConditionValue::False);
    assert_eq!(condition.reason, "DrydockdUnreachable");
    assert!(condition.message.contains(&socket.display().to_string()), "{}", condition.message);
    assert!(!condition.blocks_readiness);
    assert!(advertised(&host, "sandbox").is_none());
}

/// Reference instances, one of each answer drydockd has for a vessel of 1 GiB: `full` for now,
/// `small` for good, `free`, and `silent`, whose vendor states no limit.
fn rooms() -> String {
    let instance = |name: &str, settings: &str| {
        format!("[providers.{name}]\nmodule = \"reference\"\ncredential = {{ env = \"PATH\" }}\nsettings = {{ {settings} }}\n")
    };
    [
        instance("full", "quota = { concurrency_in_use = 20, concurrency_limit = 20 }"),
        instance("small", "machine_memory = { limit_bytes = 536870912 }"),
        instance("free", "machine_memory = { limit_bytes = 8589934592 }"),
        instance("silent", ""),
    ]
    .concat()
}

/// What `home` is told of the room `instance` has for a vessel of 1 GiB, asked of it by `daemon`.
async fn room(daemon: &TestDaemon, home: &str, instance: &str) -> Room {
    let vessel = VesselAsk { cpus: 1, memory_bytes: 1 << 30, disk_bytes: None, devices: vec![] };
    let action = CommandAction::QueryDrydockRoom { provider: instance.into(), ask: RoomAsk { vessel, beside: vec![] } };
    let answer = daemon.execute_at(home, None, action).await;
    let CommandValue::DrydockRoom { room } = answer else { panic!("{instance}'s room: {answer:?}") };
    room
}

// #6076: a host answers, for itself and for the other homes that admit convoys, whether an instance
// of the drydockd it drives has room, in that drydockd's words.
#[tokio::test(start_paused = true)]
async fn a_host_says_what_room_its_drydockd_has() {
    let drydockd = Drydockd::serving(&rooms()).await;
    let here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    let settings = format!("host_name = \"there\"\n{}", naming(&drydockd.socket()));
    let there = TestDaemon::builder().settings(&settings).tender(true).start().await;
    there.wait("the drydockd's instances advertised", |host: &ResourceObject<Host>| advertised(host, "silent").is_some()).await;
    TestDaemon::trust(&here, &there).await;
    for asking in [&there, &here] {
        let asked = async |instance| room(asking, &there.home(), instance).await;
        assert_eq!(asked("free").await, Room::Yes);
        let full = "full reports 20 of its 20 environments in use".to_owned();
        assert_eq!(asked("full").await, Room::No { reason: full, lasting: false });
        let small = asked("small").await;
        let Room::No { reason, lasting: true } = &small else { panic!("never room: {small:?}") };
        assert!(reason.contains("0.50 GiB") && reason.contains("asks for 1 GiB"), "{reason}");
        let silent = asked("silent").await;
        assert!(matches!(&silent, Room::Unknown { reason } if reason.contains("reports no quota")), "{silent:?}");
    }
}
