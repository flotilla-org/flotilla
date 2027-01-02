//! `flotillad --load-only`: a daemon over a copy of a host's state that loads it and starts nothing,
//! to see what it holds in memory.
//!
//! It is composed as a running daemon is, and serves the same reads. What it could reach out or
//! write with refuses: its command runner and HTTP client, and its store, which has no writer. Its
//! configuration is an empty directory of its own, so it has no hosts, repositories or credentials,
//! and what composing writes beside the store lands there.

use std::{
    fs::{self, File},
    io,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_config::ConfigStore;
use flotilla_core::in_process::decided::{EARLIER_ENGINE_STORE, ENGINE_STORE};
use flotilla_daemon_api::DAEMON_LIFECYCLE_LOCK_FILE;
use flotilla_discovery::{DiscoveryRuntime, FactoryRegistry};
use flotilla_engine_store::store;
use flotilla_paths::path_context::DaemonHostPath;
use flotilla_protocol::NodeId;
use flotilla_provider_runtime::{
    available_space::system_available_space_probe, ChannelLabel, CommandOutput, CommandRunner, EnvVars, HttpClient,
};
use flotilla_tracing::SdkTracerProvider;

use crate::{runtime::open_engine_reads, server::DaemonServer};

/// Names the directory its machine's ids are kept in, so that none is asked of the machine.
const MACHINE: &str = "load-only";

/// What to load, and where to serve it.
#[derive(Debug, Clone)]
pub struct LoadOnly {
    /// Holds the store, and is only read.
    pub state_dir: PathBuf,
    /// The home to load it as, when the store does not say.
    pub home: Option<String>,
    /// None for one in a directory of its own.
    pub socket: Option<PathBuf>,
    /// How long it waits without clients before it ends.
    pub timeout: Duration,
}

/// Loads and serves until stopped, once `ready` is told the socket and the home.
pub async fn run(load: LoadOnly, ready: impl FnOnce(&Path, &str)) -> Result<(), String> {
    let store = store_in(&load.state_dir)?;
    let _unused = hold_unused(&load.state_dir)?;
    let home = match load.home {
        Some(home) => home,
        None => own_home(&store)?,
    };
    let scratch = tempfile::Builder::new()
        .prefix("flotilla-load-")
        .tempdir()
        .map_err(|error| format!("make a directory for the daemon's own files: {error}"))?;
    let socket = load.socket.unwrap_or_else(|| scratch.path().join("flotilla.sock"));
    if socket.symlink_metadata().is_ok() {
        return Err(format!("{} is already there: it may be another daemon's socket", socket.display()));
    }
    let config = own_config(scratch.path(), &load.state_dir)?;
    // Its log is a person's to read, and in no host's log directory.
    let traces = SdkTracerProvider::builder().build();
    let subscriber = crate::cli::subscriber(crate::cli::log_filter(Some("info"))?, &traces, io::stderr);
    crate::cli::init_daemon_tracing(subscriber)?;

    let published = scratch.path().join("socket-path");
    let server =
        DaemonServer::loading(&load.state_dir, NodeId::new(&home), config, refusing(), socket.clone(), published, load.timeout).await?;
    let followers = open_engine_reads(&server.daemon()).await?;
    let mut started = server.startup_ready();
    let serving = async {
        let served = server.run().await;
        followers.iter().for_each(|follower| follower.abort());
        served
    };
    let telling = async {
        if started.wait_for(|started| *started).await.is_ok() {
            ready(&socket, &home);
        }
    };
    tokio::join!(serving, telling).0
}

/// The store in `state_dir`, of this build's form.
fn store_in(state_dir: &Path) -> Result<PathBuf, String> {
    let store = state_dir.join(ENGINE_STORE);
    if store.exists() {
        return Ok(store);
    }
    let earlier = state_dir.join(EARLIER_ENGINE_STORE);
    Err(match earlier.exists() {
        true => format!(
            "{} is an earlier build's store, which a daemon moves to {ENGINE_STORE} as it starts and one that only loads does not: \
             write that file from it with `flotillad store rehearse-move`",
            earlier.display()
        ),
        false => format!("no engine store at {}", store.display()),
    })
}

/// Refuses a state directory that a running flotillad has open, and keeps one from starting there
/// while the file returned is held. Nothing is held where no flotillad has ever started.
fn hold_unused(state_dir: &Path) -> Result<Option<File>, String> {
    let path = state_dir.join(DAEMON_LIFECYCLE_LOCK_FILE);
    let lock = match File::open(&path) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("open {}: {error}", path.display())),
    };
    // SAFETY: `lock` owns the descriptor and outlives the call.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(lock));
    }
    let error = io::Error::last_os_error();
    Err(match error.kind() {
        io::ErrorKind::WouldBlock => {
            format!("a running flotillad has {} open: give a copy of it instead", state_dir.display())
        }
        _ => format!("lock {}: {error}", path.display()),
    })
}

/// The home whose store this is.
fn own_home(store: &Path) -> Result<String, String> {
    let homes = store::unheard_homes(store).map_err(|error| format!("read {}: {error}", store.display()))?;
    match <[String; 1]>::try_from(homes) {
        Ok([home]) => Ok(home),
        Err(homes) => Err(format!(
            "{} does not say whose it is: name its home with --home{}",
            store.display(),
            if homes.is_empty() { String::new() } else { format!(", one of {}", homes.join(", ")) }
        )),
    }
}

/// An empty configuration in `scratch`, whose ids of the host are those `state_dir` has, so that the
/// host's own records are its own.
fn own_config(scratch: &Path, state_dir: &Path) -> Result<Arc<ConfigStore>, String> {
    let (base, state) = (scratch.join("config"), scratch.join("state"));
    let ids = state.join(MACHINE);
    for directory in [&base, &ids] {
        fs::create_dir_all(directory).map_err(|error| format!("create {}: {error}", directory.display()))?;
    }
    let settings = base.join("daemon.toml");
    fs::write(&settings, format!("machine_id = \"{MACHINE}\"\n")).map_err(|error| format!("write {}: {error}", settings.display()))?;
    let listed = fs::read_dir(state_dir).map_err(|error| format!("read {}: {error}", state_dir.display()))?;
    // Kept under the machine's name, which a copy does not carry; two machines' leave it unknown.
    let machines: Vec<PathBuf> =
        listed.filter_map(|entry| entry.ok().map(|entry| entry.path())).filter(|path| path.join("host-id").is_file()).collect();
    if let [machine] = machines.as_slice() {
        for id in ["host-id", "environment-id"].into_iter().filter(|id| machine.join(id).is_file()) {
            fs::copy(machine.join(id), ids.join(id)).map_err(|error| format!("copy {}: {error}", machine.join(id).display()))?;
        }
    }
    Ok(Arc::new(ConfigStore::new(DaemonHostPath::new(base), DaemonHostPath::new(state))))
}

/// Discovery that finds nothing and reaches nothing.
fn refusing() -> DiscoveryRuntime {
    let refuses = Arc::new(Refuses);
    let mut factories = FactoryRegistry::with_http_client(Arc::clone(&refuses) as Arc<dyn HttpClient>);
    // These send through the process's own HTTP client.
    factories.cloud_agents.clear();
    factories.ai_utilities.clear();
    DiscoveryRuntime::builder()
        .runner(Arc::clone(&refuses) as Arc<dyn CommandRunner>)
        .env(Arc::clone(&refuses) as Arc<dyn EnvVars>)
        .http(refuses)
        .available_space_probe(system_available_space_probe())
        .host_detectors(Arc::default())
        .repo_detectors(Vec::new())
        .factories(factories)
        .build()
}

/// Runs no command, makes no request and knows no environment variable.
struct Refuses;

impl Refuses {
    fn command(command: &str) -> String {
        format!("this daemon only loads its store: it does not run `{command}`")
    }
}

/// What the trait's own methods do beyond these is to refuse too, or to ask these.
#[async_trait]
impl CommandRunner for Refuses {
    async fn run(&self, cmd: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
        Err(Self::command(cmd))
    }

    async fn run_output(&self, cmd: &str, _: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        Err(Self::command(cmd))
    }

    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        false
    }

    async fn same_filesystem(&self, _: &Path, _: &Path) -> Result<bool, String> {
        Err(Self::command("stat"))
    }
}

#[async_trait]
impl HttpClient for Refuses {
    async fn execute(&self, request: reqwest::Request, _: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        Err(format!("this daemon only loads its store: it does not call {}", request.url().host_str().unwrap_or("another host")))
    }
}

impl EnvVars for Refuses {
    fn get(&self, _: &str) -> Option<String> {
        None
    }
}
