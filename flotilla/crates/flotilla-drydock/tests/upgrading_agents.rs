//! #6202: what upgrading many vessels' agents at once holds, and what each vessel holds once it is
//! connected. Its own target: the figures are the process's, so its one test owns it. The agents are
//! drydock's own program, each in a process of its own as in a vessel, so what they hold is not counted.
#![cfg(unix)]

use std::{
    future::Future,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

use flotilla_drydock::agent::{link, CONNECTION_BYTES};
use flotilla_environment::environment::{
    agent::{client::Platform, AgentRunner, UnixAgentConnector},
    VesselAgent,
};
use flotilla_provider_runtime::{ChannelLabel, CommandRunner};
use rigging_pinned_file::PinnedFile;
use tokio::{
    net::UnixListener,
    process::{Child, Command},
};

#[global_allocator]
static ALLOCATOR: rigging_alloc::PeakAllocator = rigging_alloc::PeakAllocator;

const VESSELS: usize = 20;

/// The most that upgrading them all may hold: room for a few pieces of the file and the buffers of a
/// connection each, and far less than one copy of the program.
const PEAK: i64 = 4 << 20;

fn held() -> i64 {
    rigging_alloc::process().sum().live_bytes()
}

/// The agent program Buck built for this test, named from the tree's root.
fn agent_program() -> PathBuf {
    std::path::absolute(std::env::var_os("DRYDOCK_TEST_AGENT_BIN").expect("DRYDOCK_TEST_AGENT_BIN names drydock's agent")).expect("a path")
}

/// A vessel whose agent runs an older build.
struct Vessel {
    runner: Arc<AgentRunner>,
    controller: PathBuf,
    guest: PathBuf,
    _listener: UnixListener,
    _agent: Child,
}

impl Vessel {
    fn start(directory: PathBuf, older: &Path, current: &PinnedFile) -> Self {
        std::fs::create_dir(&directory).expect("directory");
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).expect("private");
        let (installed, socket) = (directory.join("drydock-agent"), directory.join("agent.sock"));
        std::fs::copy(older, &installed).expect("installed agent");
        let agent = Command::new(&installed).arg("--socket").arg(&socket).stdin(Stdio::null()).kill_on_drop(true).spawn().expect("agent");
        let connector = UnixAgentConnector::new(link(), socket, current.clone(), Platform::current(), Duration::from_secs(120));
        let controller = directory.join("daemon.sock");
        let _listener = UnixListener::bind(&controller).expect("the daemon's socket");
        let guest = directory.join("flotilla.sock");
        Self { runner: Arc::new(AgentRunner::new(Arc::new(connector), directory)), controller, guest, _listener, _agent: agent }
    }

    /// Upgrades and connects, with the daemon's socket forwarded as every vessel has it.
    async fn connect(&self) {
        self.runner.ready().await.expect("connected");
        self.runner.forward_controller_socket(&self.guest, None, &self.controller).await.expect("forwarded");
    }
}

/// Runs commands in a vessel as crews do: several at once, some with much output, and a file sent in.
async fn work(vessel: &Vessel, program: &Path) {
    let at = Path::new("/");
    let prints = |_| vessel.runner.run("head", &["-c", "1000000", "/dev/zero"], at, &ChannelLabel::Default);
    futures::future::join_all((0..8).map(prints))
        .await
        .into_iter()
        .for_each(|printed| assert_eq!(printed.expect("printed").len(), 1_000_000));
    vessel.runner.run_from_file("sh", &["-c", "cat > /dev/null"], at, program).await.expect("sent");
    vessel.runner.healthy().await.expect("healthy");
}

/// Connects `vessels` at once: the most held meanwhile over what was held before, and what is held after.
async fn connect(vessels: &[Vessel]) -> (i64, i64) {
    rigging_alloc::reset_peak();
    let (base, before) = (rigging_alloc::peak_bytes(), held());
    futures::future::join_all(vessels.iter().map(Vessel::connect)).await;
    futures::future::join_all(vessels.iter().map(|vessel| vessel.runner.healthy())).await.into_iter().for_each(|up| up.expect("healthy"));
    (rigging_alloc::peak_bytes() - base, held() - before)
}

fn run(work: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("runtime").block_on(work);
}

// Upgrading every vessel at once holds a few buffers each and never the program, and a connected
// vessel holds what `flotilla memory` is told. `UPGRADING_AGENTS_PROFILE` names a file for the stacks
// of what is held at the end.
#[test]
fn upgrading_twenty_agents_at_once() {
    run(async {
        let root = tempfile::Builder::new().prefix("ua-").tempdir_in("/tmp").expect("directory");
        let current = agent_program();
        let older = root.path().join("older");
        std::fs::copy(&current, &older).expect("older agent");
        std::io::Write::write_all(&mut std::fs::File::options().append(true).open(&older).expect("older"), b"older").expect("older");
        let pinned = PinnedFile::new(&current);
        let profile = std::env::var_os("UPGRADING_AGENTS_PROFILE");
        let now = || UNIX_EPOCH.elapsed().expect("now").as_nanos() as i64;
        if profile.is_some() {
            assert!(flotilla_tracing::pprof::start(512, now()));
        }
        let start = |index: usize| Vessel::start(root.path().join(format!("v{index}")), &older, &pinned);
        let first = [start(0)];
        let (peak, kept) = connect(&first).await;
        println!("program: {} bytes", std::fs::metadata(&current).expect("program").len());
        println!("1 agent: {peak} bytes at the peak, {kept} held after");
        let rest: Vec<_> = (1..=VESSELS).map(start).collect();
        let (peak, kept) = connect(&rest).await;
        let each = kept / VESSELS as i64;
        println!("{VESSELS} agents: {peak} bytes at the peak, {kept} held after, {each} each");
        assert!(peak < PEAK, "{peak} bytes at the peak");
        let claimed = CONNECTION_BYTES as i64;
        assert!((each - claimed).abs() < claimed / 4, "{each} bytes held for each vessel, and {claimed} claimed");
        let before = held();
        futures::future::join_all(rest.iter().map(|vessel| work(vessel, &current))).await;
        println!("after work: {} more each", (held() - before) / VESSELS as i64);
        if let Some(path) = profile {
            let recorded = flotilla_tracing::pprof::stop(now()).expect("the recording");
            std::fs::write(path, recorded.to_file().expect("profile")).expect("profile");
        }
    });
}
