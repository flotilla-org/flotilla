//! #2827: one launch contract at the fake and actual CLI/process boundary. The real cases are
//! ignored here: `//flotilla:cleat-launch-contracts` runs them against the Cleat of this tree.
use std::os::unix::fs::PermissionsExt;

use super::*;

#[derive(Clone, Copy, Debug)]
enum Scenario {
    HostBaseline,
    Vessel,
    EmptyVessel,
    PollutedDaemon,
    ManagedRefusal,
}

struct Harness {
    runner: Arc<dyn CommandRunner>,
    fake: Option<Arc<CleatProcessFake>>,
    binary: String,
    root: tempfile::TempDir,
    daemon_pids: Mutex<Vec<i32>>,
}

impl Harness {
    async fn new(scenario: Scenario, real: bool) -> Self {
        // SUN_LEN-safe private root, independent of the caller's TMPDIR.
        let root = tempfile::Builder::new().prefix("fc-").tempdir_in("/tmp").expect("private cleat root");
        // Cleat execs SHELL with -lc. Replace that first exec with a probe so
        // login shell startup cannot alter the values we are trying to observe.
        let probe = root.path().join("probe");
        let dump = root.path().join("environment");
        let script = format!(
            "#!/usr/bin/python3\n\
             import os, time\n\
             with open({:?}, 'wb') as f:\n\
             \x20f.write(b'\\0'.join(k+b'='+v for k,v in os.environb.items())+b'\\0')\n\
             time.sleep(30)\n",
            dump.to_str().expect("dump path")
        );
        std::fs::write(&probe, script).expect("write first-exec probe");
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700)).expect("executable probe");
        if real {
            let variable = "FLOTILLA_TEST_CLEAT_NEW";
            let binary = std::env::var(variable).unwrap_or_else(|_| panic!("run //flotilla:cleat-launch-contracts, which sets {variable}"));
            assert!(Path::new(&binary).is_absolute(), "binary must be absolute");
            assert_eq!(
                Path::new(&binary).file_name().and_then(|name| name.to_str()),
                Some("cleat"),
                "cleat respawns its sibling named cleat; keep versions in separate directories"
            );
            let runner: Arc<dyn CommandRunner> = Arc::new(RealProcessRunner);
            runner
                .run("/usr/bin/python3", &["--version"], Path::new("/"), &ChannelLabel::Default)
                .await
                .expect("real launch contract requires /usr/bin/python3 for the first-exec probe");
            let harness = Self { runner, fake: None, binary, root, daemon_pids: Mutex::new(Vec::new()) };
            if matches!(scenario, Scenario::PollutedDaemon) {
                // Inventory does not start an idle daemon in real Cleat. Seed a
                // live daemon with an additive launch before the controlled client.
                harness.raw(&["launch", "--json", "seed", "--cmd", "unused-by-first-exec-probe"]).await.expect("start contaminated daemon");
                harness.child().await;
                harness.raw(&["kill", "seed"]).await.expect("stop seed child");
                std::fs::remove_file(harness.root.path().join("environment")).expect("remove seed dump");
            }
            return harness;
        }
        let fake = Arc::new(CleatProcessFake {
            daemon_from_client: !matches!(scenario, Scenario::PollutedDaemon),
            clients: Mutex::new(Vec::new()),
            child: Mutex::new(None),
        });
        Self { runner: fake.clone(), fake: Some(fake), binary: "cleat".into(), root, daemon_pids: Mutex::new(Vec::new()) }
    }

    async fn raw(&self, args: &[&str]) -> Result<String, String> {
        let runtime = format!("CLEAT_RUNTIME_DIR={}", self.root.path().display());
        let shell = format!("SHELL={}/probe", self.root.path().display());
        let mut controlled = vec![runtime.as_str(), shell.as_str(), "CLEAT_DAEMON=contract", self.binary.as_str()];
        controlled.extend_from_slice(args);
        self.runner.run("/usr/bin/env", &controlled, Path::new("/"), &ChannelLabel::Default).await
    }

    async fn child(&self) -> BTreeMap<String, String> {
        if let Some(fake) = &self.fake {
            return fake.child.lock().expect("child").clone().expect("launched child");
        }
        // Assert the pinned layout after each actual launch; never silently skip cleanup.
        let pids = std::fs::read_dir(self.root.path())
            .expect("private runtime inventory")
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_to_string(entry.path().join("daemon.pid")).ok())
            .map(|pid| pid.trim().parse::<i32>().expect("daemon PID"))
            .collect::<Vec<_>>();
        self.daemon_pids.lock().expect("daemon PIDs").extend(pids.iter().copied().filter(|pid| *pid > 1));
        assert!(!pids.is_empty() && pids.iter().all(|pid| *pid > 1), "real launch must publish private daemon PID files");
        let dump = self.root.path().join("environment");
        // A real cleat daemon writes this file from its own process: wait in real time.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Ok(bytes) = std::fs::read(&dump) {
                if bytes.ends_with(&[0]) {
                    return bytes
                        .split(|byte| *byte == 0)
                        .filter(|entry| !entry.is_empty())
                        .map(|entry| {
                            let entry = std::str::from_utf8(entry).expect("UTF8 environment");
                            let (key, value) = entry.split_once('=').expect("environment pair");
                            (key.to_string(), value.to_string())
                        })
                        .collect();
                }
            }
            assert!(tokio::time::Instant::now() < deadline, "child did not write its environment");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        // Retain the discovered PIDs so removal of metadata cannot turn cleanup into a no-op.
        for &pid in self.daemon_pids.lock().expect("daemon PIDs").iter() {
            // A daemon may already have exited. Avoid signalling a reused PID
            // unless its current command still identifies this pinned daemon.
            let Ok(command) = std::fs::read(format!("/proc/{pid}/cmdline")) else { continue };
            let mut args = command.split(|byte| *byte == 0);
            if args.next() != Some(self.binary.as_bytes()) || !args.any(|arg| arg == b"serve") {
                continue;
            }
            // SAFETY: positive PIDs were read from this fixture's private runtime
            // after a real launch. kill takes scalar arguments, with no pointer access.
            let result = unsafe { libc::kill(pid, libc::SIGTERM) };
            if result != 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    eprintln!("private cleat daemon {pid} cleanup failed: {error}");
                }
            }
        }
    }
}

fn daemon_alive(pid: i32, inspect: &impl Fn(i32) -> std::io::Result<String>) -> std::io::Result<bool> {
    match inspect(pid) {
        Ok(stat) => Ok(stat.rsplit_once(") ").expect("process stat").1.split_whitespace().next() != Some("Z")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) => Ok(false),
        Err(error) => Err(error),
    }
}

async fn assert_daemons_stopped(pids: &[i32]) {
    // Successful real scenarios prove Drop terminated the private daemon, not just its session.
    let inspect = |pid| std::fs::read_to_string(format!("/proc/{pid}/stat"));
    // Real daemon processes exit on their own schedule: wait in real time.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let alive =
            pids.iter().any(|&pid| daemon_alive(pid, &inspect).unwrap_or_else(|error| panic!("inspect private daemon {pid}: {error}")));
        if !alive {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "private cleat daemon survived fixture cleanup: {pids:?}");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[test]
fn teardown_inspection_exit_races_and_errors() {
    // #2880: disappearance through either Linux errno means exited; other inspection errors must fail closed.
    // The injected reader stands in for the /proc process boundary.
    for errno in [libc::ENOENT, libc::ESRCH, libc::EACCES, libc::EIO] {
        let inspect = |pid| {
            assert_eq!(pid, 42);
            Err(std::io::Error::from_raw_os_error(errno))
        };
        let result = daemon_alive(42, &inspect);
        if [libc::ENOENT, libc::ESRCH].contains(&errno) {
            assert!(!result.expect("exited process"));
        } else {
            assert_eq!(result.expect_err("inspection failure preserved").raw_os_error(), Some(errno));
        }
    }
    // Live processes hold teardown; zombies have already exited.
    for (state, alive) in [("S", true), ("R", true), ("Z", false)] {
        assert_eq!(daemon_alive(42, &|_| Ok(format!("42 (private daemon) {state} 1"))).expect("stat"), alive);
    }
}

// The finite scenario matrix covers clean/on-demand and polluted
// daemons, absent/empty vessel declarations, duplicate overrides, shell-special
// values, all managed names and case variants. No global environment is changed.
async fn contract(real: bool, scenario: Scenario) {
    let harness = Harness::new(scenario, real).await;
    if matches!(scenario, Scenario::ManagedRefusal) {
        // Cleat refuses caller overrides of its minted coordinates, ignoring case.
        for key in ["CLEAT_RUNTIME_DIR", "CLEAT_DAEMON", "CLEAT_SESSION", "CLEAT_OUTPUT_DAEMON", "cleat_session"] {
            let value = format!("{key}=forbidden");
            let error = harness
                .raw(&["launch", "refused", "--cmd", "/bin/sleep 30", "--env", &value])
                .await
                .expect_err("managed coordinate refused");
            assert!(error.contains("managed by cleat"), "{key}: {error}");
        }
        return;
    }
    let runtime = harness.root.path().display().to_string();
    let shell = format!("{runtime}/probe");
    let mut bag = EnvironmentBag::new()
        .with(EnvironmentAssertion::env_var("SHELL", &shell))
        .with(EnvironmentAssertion::env_var("HOME", "/crew/home"))
        .with(EnvironmentAssertion::env_var("CLEAT_RUNTIME_DIR", &runtime))
        .with(EnvironmentAssertion::env_var("CLEAT_DAEMON", "contract"))
        .with(EnvironmentAssertion::env_var("FLOTILLA_DAEMON_SOCKET", "/crew/daemon.sock"))
        .with(EnvironmentAssertion::env_var("FLOTILLA_CONTAINED_HOST_DAEMON", "1"))
        .with(EnvironmentAssertion::env_var("ARBITRARY_AMBIENT", "host"));
    let mut expected = BTreeMap::from([
        ("HOME".to_string(), "/crew/home".to_string()),
        ("PATH".to_string(), "/usr/local/bin:/usr/bin:/bin".to_string()),
        ("FLOTILLA_DAEMON_SOCKET".to_string(), "/crew/daemon.sock".to_string()),
        ("FLOTILLA_CONTAINED_HOST_DAEMON".to_string(), "1".to_string()),
    ]);
    if matches!(scenario, Scenario::Vessel | Scenario::EmptyVessel) {
        let mut vessel = std::collections::HashMap::from([
            ("CLEAT_RUNTIME_DIR".into(), runtime.clone()),
            ("CLEAT_DAEMON".into(), "contract".into()),
            ("SHELL".into(), shell.clone()),
        ]);
        expected.clear();
        expected.insert("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into());
        if matches!(scenario, Scenario::Vessel) {
            for (key, value) in [
                ("HOME", "/vessel/home"),
                ("RUSTUP_HOME", "/vessel/rustup"),
                ("GIT_CONFIG_COUNT", "1"),
                ("GIT_CONFIG_KEY_0", "safe.directory"),
                ("GIT_CONFIG_VALUE_0", "/workspace"),
                ("FLOTILLA_CREW_SKILLS", "vessel skills"),
            ] {
                vessel.insert(key.into(), value.into());
                expected.insert(key.into(), value.into());
            }
            vessel.insert("PATH".into(), "".into());
            expected.insert("PATH".into(), "".into());
        }
        bag = bag.merge(&EnvironmentBag::provisioned(vessel.clone()));
    }
    let pool = CleatTerminalPool::new(harness.runner.clone(), &harness.binary, &bag);
    let declared = vec![
        ("CLAUDE_CODE_ENTRYPOINT".into(), "declared-adapter".into()),
        ("EMPTY".into(), "".into()),
        ("TEXT".into(), "spaces = 'quotes' $() `literal`\nsecond line".into()),
        ("RUSTUP_HOME".into(), "superseded".into()),
        ("RUSTUP_HOME".into(), "session override".into()),
        // #2826: managed values in vessel or session declarations stay client-only.
        ("cleat_session".into(), "outer-session".into()),
    ];
    expected.insert("SHELL".into(), shell);
    expected.extend(declared.iter().filter(|(key, _)| key != "cleat_session").cloned());
    // The first-exec probe observes values before a login shell can
    // rewrite them, including an intentionally empty vessel PATH.
    let command = "unused-by-first-exec-probe";
    pool.ensure_session("crew", command, &ExecutionEnvironmentPath::new("/"), &declared, &[]).await.expect("contract launch");
    let child = harness.child().await;
    for (key, value) in &expected {
        assert_eq!(child.get(key), Some(value), "{scenario:?}: {key}");
    }
    if matches!(scenario, Scenario::EmptyVessel) {
        assert!(!child.contains_key("HOME"), "host HOME imported into empty vessel");
    }
    // Even a daemon started with a contaminated environment passes none of it on.
    for key in ["NO_COLOR", "CLAUDECODE", "CLAUDE_CODE_MESSAGING_SOCKET", "CLAUDE_CODE_MESSAGING_TOKEN", "ARBITRARY_AMBIENT"] {
        assert!(!child.contains_key(key), "{scenario:?}: ambient {key}");
    }
    assert!(!child.contains_key("cleat_session"));
    assert_eq!(child.get("CLEAT_SESSION").map(String::as_str), Some("crew"), "fresh session coordinate");
    assert_eq!(child.get("TERM_PROGRAM").map(String::as_str), Some("ghostty"));
    assert!(matches!(child.get("TERM").map(String::as_str), Some("xterm-ghostty" | "xterm-256color")));
    assert_eq!(child.get("COLORTERM").map(String::as_str), Some("truecolor"));
    pool.kill_session("crew").await.expect("stop child");
    let pids = harness.daemon_pids.lock().expect("daemon PIDs").clone();
    drop(harness);
    assert_daemons_stopped(&pids).await;
}

macro_rules! launch_case {
    (($($attribute:tt)*) $real:expr, $name:ident: $scenario:ident) => {
        #[tokio::test]
        $($attribute)*
        async fn $name() {
            contract($real, Scenario::$scenario).await;
        }
    };
}

macro_rules! launch_cases {
    ($attributes:tt $real:expr) => {
        launch_case!($attributes $real, new_host_baseline: HostBaseline);
        launch_case!($attributes $real, new_vessel: Vessel);
        launch_case!($attributes $real, new_empty_vessel: EmptyVessel);
        launch_case!($attributes $real, new_polluted_daemon: PollutedDaemon);
        launch_case!($attributes $real, new_managed_refusal: ManagedRefusal);
    };
}

mod fake_launch_environment_contract {
    use super::*;
    launch_cases!(() false);
}

mod real_launch_environment_contract {
    use super::*;
    launch_cases!((#[ignore = "//flotilla:cleat-launch-contracts runs it"]) true);

    #[tokio::test]
    #[ignore = "//flotilla:cleat-launch-contracts runs it"]
    async fn new_declared_session_runs_without_a_login_profile() {
        declared_session_contract().await;
    }

    #[tokio::test]
    #[ignore = "//flotilla:cleat-launch-contracts runs it"]
    async fn new_launch_named_session_goes_through_real_cleat() {
        launch_named_session_contract().await;
    }

    #[tokio::test]
    #[ignore = "//flotilla:cleat-launch-contracts runs it"]
    async fn new_cleats_sessions_are_followed_through_its_daemons_end() {
        followed_session_contract().await;
    }
}

// An engine launch's session name carries `#`. Through the real cleat, the pool launches, finds,
// sends to, captures and kills the session under that name, and cleat lists it so, with the
// directory it keeps the session in.
async fn launch_named_session_contract() {
    const NAME: &str = "terminal-convoy-2d327f85c7a64b039d4a2734c7900e86-work#52-coder";
    use crate::TerminalSessionLiveness;

    let harness = Harness::new(Scenario::HostBaseline, true).await;
    let runtime = harness.root.path().display().to_string();
    let bag = EnvironmentBag::new()
        .with(EnvironmentAssertion::env_var("SHELL", format!("{runtime}/probe")))
        .with(EnvironmentAssertion::env_var("CLEAT_RUNTIME_DIR", &runtime))
        .with(EnvironmentAssertion::env_var("CLEAT_DAEMON", "contract"));
    let pool = CleatTerminalPool::new(harness.runner.clone(), &harness.binary, &bag);
    pool.ensure_session(NAME, "unused-by-first-exec-probe", &ExecutionEnvironmentPath::new("/"), &Vec::new(), &[])
        .await
        .expect("launch under its name");
    harness.child().await;
    let raw = harness.raw(&["list", "--json"]).await.expect("cleat list");
    let raw: serde_json::Value = serde_json::from_str(&raw).expect("list JSON");
    assert_eq!(raw[0]["id"].as_str(), Some(NAME), "{raw}");
    let directory = raw[0]["directory"].as_str().map(Path::new).expect("cleat lists the session's directory");
    assert!(directory.is_absolute() && directory.starts_with(harness.root.path()) && directory.is_dir(), "{raw}");
    let listed = pool.list_sessions().await.expect("list");
    assert_eq!(listed.iter().map(|session| session.session_name.as_str()).collect::<Vec<_>>(), [NAME]);
    assert!(matches!(pool.session_liveness(NAME).await.expect("liveness"), TerminalSessionLiveness::Running));
    let endpoint = pool.cleat_endpoint(NAME).await.expect("endpoint").expect("one daemon holds the session");
    assert_eq!(endpoint.session, NAME);
    pool.operator_deliver(NAME, "hello").await.expect("send");
    pool.capture_screen(NAME).await.expect("capture");
    pool.kill_session(NAME).await.expect("kill");
    assert!(matches!(pool.session_liveness(NAME).await.expect("liveness"), TerminalSessionLiveness::Absent));
    let pids = harness.daemon_pids.lock().expect("daemon PIDs").clone();
    drop(harness);
    assert_daemons_stopped(&pids).await;
}

// Behaviour (#6027): what a program in a session of a real daemon does is told as it does it, and its
// end; a daemon that is killed takes what was seen with it, and the next is followed without asking.
async fn followed_session_contract() {
    use crate::feed::{AgentSight, PoolSight, SessionFeed};

    async fn shows(feed: &mut SessionFeed, what: &str, wanted: impl Fn(&PoolSight) -> bool) {
        let told = tokio::time::timeout(std::time::Duration::from_secs(30), feed.wait_for(wanted)).await.is_ok();
        assert!(told, "{what}: {:?}", *feed.borrow());
    }
    fn only<'a>(session: &'a str, agent: AgentSight) -> impl Fn(&PoolSight) -> bool + 'a {
        move |sight| matches!(sight, PoolSight::Seen(seen) if seen.iter().map(|(id, sight)| (id.as_str(), sight.agent)).eq([(session, agent)]))
    }

    let harness = Harness::new(Scenario::HostBaseline, true).await;
    let root = harness.root.path();
    let bag = EnvironmentBag::new()
        .with(EnvironmentAssertion::env_var("CLEAT_RUNTIME_DIR", root.display().to_string()))
        .with(EnvironmentAssertion::env_var("CLEAT_DAEMON", "contract"));
    let pool = CleatTerminalPool::new(harness.runner.clone(), &harness.binary, &bag);
    let declared = [("PATH", "/usr/bin:/bin"), ("SHELL", "/bin/sh")].map(|(name, value)| (name.to_owned(), value.to_owned())).to_vec();
    // It works until told to ask, and asks until told to end.
    let program = |session: &str| {
        let until = |file: &str| format!("while ! test -e {}/{session}-{file}; do sleep 0.05; done", root.display());
        let says = |state: &str| format!("printf '\\033]7501;state={state}:app=contract\\033\\\\'");
        [says("working"), until("ask"), says("blocked"), until("end"), "exit 3".into()].join("; ")
    };
    let launch = async |session: &str| {
        pool.ensure_declared_session(session, &program(session), &ExecutionEnvironmentPath::new("/"), &declared, &[], None)
            .await
            .expect("launch");
    };
    let tell = |session: &str, what: &str| std::fs::write(root.join(format!("{session}-{what}")), "").expect("tell the program");
    let daemon_pid = || {
        let pid =
            std::fs::read_to_string(root.join("contract/daemon.pid")).expect("the daemon's PID").trim().parse::<i32>().expect("a PID");
        harness.daemon_pids.lock().expect("daemon PIDs").push(pid);
        pid
    };

    launch("first").await;
    let first = daemon_pid();
    let socket = root.join("contract/socket");
    let find: crate::feed::FindSocket = Arc::new(move || {
        let socket = socket.clone();
        Box::pin(async move { Ok(socket) })
    });
    let mut feed = pool.follow(Arc::clone(&find)).await;
    shows(&mut feed, "at work", only("first", AgentSight::Working)).await;
    tell("first", "ask");
    shows(&mut feed, "a prompt", only("first", AgentSight::NeedsInput)).await;

    // SAFETY: the PID is of the private daemon started above, which nothing else reaps or replaces.
    assert_eq!(unsafe { libc::kill(first, libc::SIGKILL) }, 0);
    shows(&mut feed, "the daemon killed", |sight| matches!(sight, PoolSight::Unseen(_))).await;
    launch("second").await;
    assert_ne!(daemon_pid(), first);
    shows(&mut feed, "the next daemon", only("second", AgentSight::Working)).await;
    tell("second", "end");
    tell("second", "ask");
    let none = |sight: &PoolSight| matches!(sight, PoolSight::Seen(seen) if seen.is_empty());
    shows(&mut feed, "the program's end", none).await;
    // One that ended before anyone connected.
    pool.ensure_declared_session("third", "exit 3", &ExecutionEnvironmentPath::new("/"), &declared, &[], None).await.expect("launch");
    wait_until_ended(&pool, "third").await;
    let mut late = pool.follow(find).await;
    shows(&mut late, "a session that ended before", none).await;
    assert_eq!(*feed.borrow_and_update(), *late.borrow());

    let pids = harness.daemon_pids.lock().expect("daemon PIDs").clone();
    drop(harness);
    assert_daemons_stopped(&pids).await;
}

async fn wait_until_ended(pool: &CleatTerminalPool, session: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while matches!(pool.session_liveness(session).await, Ok(crate::TerminalSessionLiveness::Running)) {
        assert!(tokio::time::Instant::now() < deadline, "{session} did not end");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

// #4173: a declared session runs its script with exactly the declared
// environment. A login profile that resets PATH, as Debian's /etc/profile does,
// never runs: the program found only on the declared PATH starts and sees it.
async fn declared_session_contract() {
    let harness = Harness::new(Scenario::HostBaseline, true).await;
    let root = harness.root.path();
    let home = root.join("home");
    let bin = root.join("opt-bin");
    std::fs::create_dir_all(&home).expect("home");
    std::fs::create_dir_all(&bin).expect("declared bin");
    std::fs::write(home.join(".profile"), "PATH=/usr/bin:/bin\nexport PATH\n").expect("resetting profile");
    std::fs::copy(root.join("probe"), bin.join("declared-probe")).expect("probe on the declared PATH only");
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let runtime = root.display().to_string();
    let bag = EnvironmentBag::new()
        .with(EnvironmentAssertion::env_var("CLEAT_RUNTIME_DIR", &runtime))
        .with(EnvironmentAssertion::env_var("CLEAT_DAEMON", "contract"));
    let pool = CleatTerminalPool::new(harness.runner.clone(), &harness.binary, &bag);
    let declared = vec![
        ("HOME".to_string(), home.display().to_string()),
        ("PATH".to_string(), path.clone()),
        ("SHELL".to_string(), "/bin/sh".to_string()),
        ("ENV".to_string(), home.join(".profile").display().to_string()),
    ];
    pool.ensure_declared_session("crew", "exec declared-probe", &ExecutionEnvironmentPath::new("/"), &declared, &[], None)
        .await
        .expect("declared launch");
    let child = harness.child().await;
    assert_eq!(child.get("PATH"), Some(&path), "a login profile rebuilt the declared PATH");
    assert_eq!(child.get("LANG").map(String::as_str), Some("C.UTF-8"));
    pool.kill_session("crew").await.expect("stop child");
    let pids = harness.daemon_pids.lock().expect("daemon PIDs").clone();
    drop(harness);
    assert_daemons_stopped(&pids).await;
}

// A retained PID can outlive its daemon. Cleanup must leave another process alone.
#[tokio::test]
async fn cleanup_does_not_signal_an_unrelated_process() {
    let mut child = tokio::process::Command::new("/bin/sleep").arg("30").kill_on_drop(true).spawn().expect("unrelated process");
    let harness = Harness::new(Scenario::HostBaseline, false).await;
    harness.daemon_pids.lock().expect("daemon PIDs").push(child.id().expect("child PID") as i32);
    drop(harness);
    // A real signal would end the real child within the interval.
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), child.wait()).await.is_err(),
        "cleanup signalled an unrelated process"
    );
    child.kill().await.expect("stop unrelated fixture process");
}

// Inventory uses the controlled client envelope even when no discovery facts exist.
#[tokio::test]
async fn bare_list_uses_controlled_client_environment() {
    let harness = Harness::new(Scenario::HostBaseline, false).await;
    let pool = CleatTerminalPool::new(harness.runner.clone(), "cleat", &EnvironmentBag::new());
    pool.list_sessions().await.expect("bare list");
    let fake = harness.fake.as_ref().expect("process fake");
    let clients = fake.clients.lock().expect("clients");
    assert_eq!(clients.len(), 1);
    assert!(clients[0].contains_key("PATH"));
    for key in ["NO_COLOR", "CLAUDECODE", "CLAUDE_CODE_MESSAGING_SOCKET", "CLAUDE_CODE_MESSAGING_TOKEN", "ARBITRARY_AMBIENT"] {
        assert!(!clients[0].contains_key(key), "ambient {key} leaked to inventory client");
    }
}

struct RealProcessRunner;

#[async_trait]
impl CommandRunner for RealProcessRunner {
    async fn same_filesystem(&self, source: &Path, destination: &Path) -> Result<bool, String> {
        flotilla_provider_runtime::ProcessCommandRunner.same_filesystem(source, destination).await
    }

    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let output = self.run_output(cmd, args, cwd, label).await?;
        if output.success() {
            Ok(output.stdout)
        } else {
            // A crashing binary writes nothing to stderr; say how it exited.
            let exit = output.exit_code.map_or_else(|| "a signal".to_string(), |code| format!("status {code}"));
            Err(format!("{cmd} {args:?} exited with {exit}; stderr: {:?}; stdout: {:?}", output.stderr, output.stdout))
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
        // Actual process boundary: pollution is subprocess-local, never test-global.
        let mut command = std::process::Command::new(cmd);
        command.args(args).current_dir(cwd).env_clear().envs(polluted_environment());
        let output = tokio::task::spawn_blocking(move || flotilla_discovery_testkit::native_process::output(&mut command))
            .await
            .map_err(|error| error.to_string())?;
        Ok(CommandOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code(),
        })
    }

    async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
        false
    }
}
