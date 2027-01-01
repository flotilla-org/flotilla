//! #5962: what sending a file to a command holds, through each runner that sends one, and what a
//! turnover of several vessels holds. Its own target: the peak is the process's, so its one test
//! owns it. The vessel's agent is drydock's real one, in a process of its own as in a vessel: what it
//! holds to receive a file, up to its connection's flow-control window, is the vessel's.
#![cfg(unix)]

use std::{
    collections::BTreeMap,
    future::Future,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use drydock_agent::Agent;
use flotilla_discovery_api::{EnvironmentAssertion, EnvironmentBag};
use flotilla_drydock::agent::link;
use flotilla_environment::environment::{
    agent::{client::Platform, AgentRunner, UnixAgentConnector},
    runner::DockerEnvironmentRunner,
};
use flotilla_provider_runtime::{ssh_runner::SshCommandRunner, CommandRewrite, CommandRunner, ProcessCommandRunner, RefusableCall};
use flotilla_terminal::{
    cleat::turnover::CleatGenerationTurnover,
    generation::{GenerationTurnover, IncomingBuild, TurnoverEnvironment},
};
use rigging_pinned_file::PinnedFile;
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::UnixListener,
    process::{Child, Command},
};

#[global_allocator]
static ALLOCATOR: rigging_alloc::PeakAllocator = rigging_alloc::PeakAllocator;

const KB: usize = 1 << 10;
const MB: usize = 1 << 20;
const VESSELS: usize = 8;

/// `docker` and `ssh` as this machine runs them: the command they are given runs here.
struct Here;

#[async_trait]
impl CommandRewrite for Here {
    const REFUSED: &'static [RefusableCall] = &[];

    fn inner(&self) -> &dyn CommandRunner {
        &ProcessCommandRunner
    }

    async fn rewrite(&self, cmd: &str, args: &[&str]) -> Result<(String, Vec<String>), String> {
        let words: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        match cmd {
            // `exec -i -w <directory> <container> <command>...`
            "docker" => Ok((words[5].clone(), words[6..].to_vec())),
            // The remote shell parses the last argument.
            "ssh" => Ok(("sh".into(), vec!["-c".into(), words.last().expect("a command").clone()])),
            _ => Err(format!("unexpected program {cmd}")),
        }
    }
}

/// `size` bytes no two chunks of which are alike.
fn bytes(size: usize) -> Vec<u8> {
    (0..size.div_ceil(8) as u64).flat_map(|word| word.wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes()).take(size).collect()
}

/// What `work` answers, and the most the process held during it over what it held before.
async fn peak<T>(work: impl Future<Output = T>) -> (T, i64) {
    rigging_alloc::reset_peak();
    let base = rigging_alloc::peak_bytes();
    let answer = work.await;
    (answer, rigging_alloc::peak_bytes() - base)
}

/// Names the directory [`agent_process`] serves in.
const AGENT_DIRECTORY: &str = "SENDING_FILES_AGENT_DIRECTORY";
const AGENT_EXECUTABLE: &[u8] = b"the agent's executable";

/// Not a test: this program is run again as a vessel's agent, by [`vessel`], with this alone to do.
#[test]
fn agent_process() {
    let Some(directory) = std::env::var_os(AGENT_DIRECTORY).map(PathBuf::from) else { return };
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        let listener = UnixListener::bind(directory.join("agent.sock")).expect("agent socket");
        let agent = Agent::new(listener, format!("{:x}", Sha256::digest(AGENT_EXECUTABLE)), directory.join("agent"))
            .with_capture_system(directory.join("no-nft"), directory.join("ca.pem"));
        println!("listening");
        let _ = agent.run().await;
    });
}

/// A runner over drydock's agent, and the agent's process, which serves a socket in `directory`.
async fn vessel(directory: &Path) -> (Arc<dyn CommandRunner>, Child) {
    let executable = directory.join("agent");
    std::fs::write(&executable, AGENT_EXECUTABLE).expect("executable");
    let mut agent = Command::new(std::env::current_exe().expect("this program"))
        .args(["--exact", "agent_process", "--nocapture"])
        .env(AGENT_DIRECTORY, directory)
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("agent process");
    let mut said = BufReader::new(agent.stdout.take().expect("piped stdout")).lines();
    while !said.next_line().await.expect("agent output").expect("the agent serves").contains("listening") {}
    let connector = UnixAgentConnector::new(
        link(),
        directory.join("agent.sock"),
        PinnedFile::new(executable),
        Platform::current(),
        Duration::from_secs(10),
    );
    (Arc::new(AgentRunner::new(Arc::new(connector), directory.to_owned())), agent)
}

/// Sends `source` to a command that keeps it, and checks what arrived.
async fn send(name: &str, runner: &dyn CommandRunner, source: &Path) -> i64 {
    let kept = source.with_extension("kept");
    let args = ["-c", "cat > \"$1\"", "keep", kept.to_str().expect("a UTF-8 path")];
    let (sent, held) = peak(runner.run_from_file("sh", &args, Path::new("/"), source)).await;
    sent.unwrap_or_else(|error| panic!("{name}: {error}"));
    assert!(std::fs::read(&kept).expect("kept") == std::fs::read(source).expect("source"), "{name}: other bytes arrived");
    held
}

/// What handing [`VESSELS`] vessels at once a build whose `cleat` is `size` bytes holds.
async fn turnover(directory: &Path, vessel: &Arc<dyn CommandRunner>, size: usize) -> i64 {
    let generation = format!("generation-{size}");
    let tools = directory.join(&generation);
    std::fs::create_dir(&tools).expect("tools");
    let (cleat, library) = (tools.join("cleat"), tools.join("library"));
    let program = [b"#!/bin/sh\nexit 0\n#".as_slice(), &bytes(size)].concat();
    std::fs::write(&cleat, &program).expect("cleat");
    std::fs::write(&library, b"a library").expect("library");
    let incoming = IncomingBuild {
        generation: generation.clone(),
        installed: PathBuf::from("/installed/cleat"),
        guest: Ok(BTreeMap::from([("cleat".into(), cleat), ("cleat-library".into(), library)])),
    };
    let home = |index: usize| directory.join(format!("home-{index}"));
    let environments: Vec<_> = (0..VESSELS)
        .map(|index| {
            let bag = EnvironmentBag::new()
                .with(EnvironmentAssertion::binary("cleat", "/tools/cleat"))
                .with(EnvironmentAssertion::env_var("HOME", home(index).to_str().expect("a UTF-8 path")));
            [TurnoverEnvironment::builder().id(format!("vessel-{index}")).bag(bag).runner(Arc::clone(vessel)).contained(true).build()]
        })
        .collect();
    let advances = environments.iter().map(|environment| CleatGenerationTurnover.advance(environment, &incoming));
    let (turned, held) = peak(futures::future::join_all(advances)).await;
    for (index, turned) in turned.iter().enumerate() {
        let delivered = home(index).join(".local/state/cleat/.fleet-bin").join(&generation).join("bin/cleat");
        assert!(std::fs::read(&delivered).is_ok_and(|delivered| delivered == program), "vessel {index}: {turned:?}");
    }
    held
}

// Behaviour: a runner sends a file as it reads it. A file of 50 MB holds under 1 MB more than one of
// 1 KB, all of it arrives, a command that ends before reading it gives its own error, and a source
// that cannot be read is an error. A turnover of eight vessels holds what eight sends do, about 1 MB
// each, and not the 20 MB its `cleat` weighs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_is_sent_to_a_command_as_it_is_read() {
    let directory = tempfile::Builder::new().prefix("fs-").tempdir_in("/tmp").expect("directory");
    let (small, large) = (directory.path().join("small"), directory.path().join("large"));
    std::fs::write(&small, bytes(KB)).expect("small file");
    std::fs::write(&large, bytes(50 * MB)).expect("large file");
    let (vessel, _agent) = vessel(directory.path()).await;
    let runners: [(&str, Arc<dyn CommandRunner>); 4] = [
        ("host", Arc::new(ProcessCommandRunner)),
        ("vessel agent", Arc::clone(&vessel)),
        ("docker", Arc::new(DockerEnvironmentRunner::new("vessel".into(), Arc::new(Here)))),
        ("ssh", Arc::new(SshCommandRunner::new("host", false, Arc::new(Here)))),
    ];
    for (name, runner) in &runners {
        // The first send connects, and starts the threads that read files.
        send(name, &**runner, &small).await;
        let (small, held) = (send(name, &**runner, &small).await, send(name, &**runner, &large).await);
        println!("{name}: {small} bytes held to send 1 KB, {held} to send 50 MB");
        assert!(held - small < MB as i64, "{name}: {small} bytes held to send 1 KB, {held} to send 50 MB");

        let ends = ["-c", "echo no space left >&2; exit 3"];
        let error = runner.run_from_file("sh", &ends, Path::new("/"), &large).await.expect_err("the command failed");
        assert_eq!(error, "no space left", "{name}");
        let error = runner.run_from_file("sh", &["-c", "exit 3"], Path::new("/"), &large).await.expect_err("the command failed");
        assert!(error.contains('3'), "{name}: {error}");
        runner.run_from_file("true", &[], Path::new("/"), &large).await.unwrap_or_else(|error| panic!("{name}: {error}"));
        let unreadable = runner.run_from_file("cat", &[], Path::new("/"), directory.path()).await;
        assert!(unreadable.is_err(), "{name}: a directory was sent");
    }

    turnover(directory.path(), &vessel, 4 * MB).await;
    // Against a fixed limit: how many of the eight hold their buffers at one moment varies, so one
    // turnover's peak says nothing of another's. All eight at once is the most there can be.
    let held = turnover(directory.path(), &vessel, 20 * MB).await;
    println!("turnover of {VESSELS}: {held} bytes held for a cleat of 20 MB");
    assert!(held < ((VESSELS + 1) * MB) as i64, "{held} bytes held for a cleat of 20 MB");
}
