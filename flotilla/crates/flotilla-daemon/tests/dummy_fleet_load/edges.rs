//! The parts of flotillad that `[dummy_fleet]` replaces, each run for real when asked for (#5892).
//!
//! `FLOTILLA_LOAD_EDGES` names any of `session_logs`, `github`, `vessels` and `terminals`, separated
//! by commas. Each puts flotilla's own code back up to where flotillad ends, and stands in only for
//! what is past that. Most of that is one other process ([`outside`]), so that this process holds
//! and allocates what flotillad would and nothing of the vessels', the relay's or GitHub's.
//!
//! | Setting | Real | Stood in for |
//! |---|---|---|
//! | `session_logs` | the shipper and its S3 client, the host's file follower, the connector's log reader, the conversations route and a client watching every crew | the crews' writing, and flotilla.work's relay |
//! | `github` | the change-request and issue providers, their client, observers and issue list, and the `gh` processes they start | what `gh` prints: `flotilla-fake-forge`'s, in GitHub's shapes and sizes. The dummy VCS clones the repository |
//! | `vessels` | the client of each vessel's agent, its health check, configuration, and the forward each crew reaches the daemon by; with `session_logs` its file reads too | the containers. drydock's own agent serves each, in the other process |
//! | `terminals` | the Cleat pool and the terminal check, with Codex's screen reading | cleat's answers, from the dummy sessions, on this process's memory as its output would be |
//!
//! With `github`, [`script`] can stand in for what goes on there, and [`relay`] for how flotillad hears
//! of it; [`relay_costs`](crate::relay_costs) compares runs that do.
//!
//! Provisioning still writes into the dummy vessel's tree, and commands still run in it.

pub(crate) mod github;
mod logs;
pub(crate) mod outside;
pub(crate) mod relay;
pub(crate) mod script;
mod terminals;
mod vessels;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::runtime::RuntimeOptions;
use flotilla_discovery::DiscoveryRuntime;
use flotilla_protocol::CommandAction;
use tokio_util::task::AbortOnDropHandle;

use crate::Operator;

pub(crate) const SETTING: &str = "FLOTILLA_LOAD_EDGES";
pub(crate) const NAMES: [&str; 4] = ["session_logs", "github", "vessels", "terminals"];

/// Which edges run for real.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Edges {
    pub(crate) session_logs: bool,
    pub(crate) github: bool,
    pub(crate) vessels: bool,
    pub(crate) terminals: bool,
}

impl Edges {
    pub(crate) fn chosen() -> Self {
        let mut edges = Self::default();
        let named = std::env::var(SETTING).unwrap_or_default();
        for name in named.split(',').map(str::trim).filter(|name| !name.is_empty()) {
            match name {
                "session_logs" => edges.session_logs = true,
                "github" => edges.github = true,
                "vessels" => edges.vessels = true,
                "terminals" => edges.terminals = true,
                _ => panic!("{SETTING} names `{name}`; it takes any of {}", NAMES.join(", ")),
            }
        }
        edges
    }

    fn outside(self) -> bool {
        self.session_logs || self.github || self.vessels
    }
}

/// What this process has asked of the edges, to tell a run that used them from one that did not.
#[derive(Clone, Default)]
struct Did {
    /// Of the crews' conversations, the bytes the watching client was sent.
    watched_bytes: Arc<AtomicU64>,
    /// How many times `cleat` was run.
    cleat_runs: Arc<AtomicU64>,
    /// How many screens it captured.
    screens: Arc<AtomicU64>,
}

/// One home's edges.
pub(crate) struct Installed {
    edges: Edges,
    directory: PathBuf,
    github: github::Convoys,
    did: Did,
    /// Last, so the process outside ends after what reads from it.
    _outside: Option<outside::Outside>,
}

impl Installed {
    /// Starts what is outside a home, and gives `discovery` the real providers of GitHub, which the
    /// dummy fleet, installed next, leaves beside its own.
    pub(crate) fn begin(home: &Path, discovery: &mut DiscoveryRuntime) -> Self {
        let (edges, directory) = (Edges::chosen(), home.join("e"));
        let outside = edges.outside().then(|| outside::Outside::start(&directory));
        if edges.github {
            github::install(discovery, &directory);
        }
        Self { edges, directory, github: github::Convoys::default(), did: Did::default(), _outside: outside }
    }

    /// Puts the other edges between the daemon and the dummy fleet installed in `discovery`.
    pub(crate) async fn install(&self, discovery: &mut DiscoveryRuntime) {
        if self.edges.github {
            github::install_vcs(discovery);
        }
        if self.edges.vessels || self.edges.session_logs {
            vessels::install(self.edges, &self.directory, discovery).await;
        }
        if self.edges.terminals {
            terminals::install(discovery, &self.did);
        }
    }

    /// What the edges add to flotillad's configuration, after its other sections.
    pub(crate) fn configuration(&self) -> String {
        relay::configuration(&self.directory)
    }

    /// Has the script begin.
    pub(crate) fn begin_script(&self) {
        outside::begin(&self.directory);
    }

    /// What the script's run has to tell.
    pub(crate) fn told(&self) -> outside::Told {
        outside::told(&self.directory)
    }

    /// Says the same, for a task of its own.
    pub(crate) fn teller(&self) -> impl Fn() -> outside::Told {
        let directory = self.directory.clone();
        move || outside::told(&directory)
    }

    pub(crate) fn options(&self, options: RuntimeOptions) -> RuntimeOptions {
        let session_log_stores = self.edges.session_logs.then(|| vec![("relay".to_owned(), logs::store(&self.directory))]);
        RuntimeOptions { session_log_stores: session_log_stores.or(options.session_log_stores), ..options }
    }

    /// Declares what the edges need of an operator, and starts the clients that watch them.
    pub(crate) async fn watch(&self, daemon: &Arc<InProcessDaemon>, operator: &Operator) -> Vec<AbortOnDropHandle<()>> {
        let mut clients = Vec::new();
        if self.edges.github {
            github::declare(daemon, operator).await;
            clients.push(github::watch_issues(Arc::clone(daemon)));
            if relay::Run::chosen().is_some() {
                github::wait_on_issues(daemon).await;
            }
        }
        if self.edges.session_logs {
            clients.push(logs::watch_conversations(Arc::clone(daemon), Arc::clone(&self.did.watched_bytes)));
        }
        clients
    }

    /// Waits until what the `crews`' transcripts began with has been shipped and read: until no more
    /// is of either in a second than a few times what is written in one.
    pub(crate) async fn caught_up(&self, crews: usize) {
        if !self.edges.session_logs {
            return;
        }
        let at_most = 4 * crews as u64 * outside::log_bytes() + 100_000;
        let read = |did: &BTreeMap<String, u64>, what: &str| did.get(what).copied().unwrap_or_default();
        let mut before = self.did();
        loop {
            // The process outside counts once a second.
            tokio::time::sleep(Duration::from_secs(2)).await;
            let now = self.did();
            let quiet = ["bytes shipped", "bytes watched"].iter().all(|what| read(&now, what) - read(&before, what) <= 2 * at_most);
            if quiet && read(&now, "transcripts") >= crews as u64 && read(&now, "bytes shipped") >= read(&now, "bytes written") {
                return;
            }
            before = now;
        }
    }

    /// What the edges have done so far, each chosen one's named.
    pub(crate) fn did(&self) -> BTreeMap<String, u64> {
        let mut did = outside::did(&self.directory);
        if self.edges.session_logs {
            did.insert("bytes watched".into(), self.did.watched_bytes.load(Ordering::Relaxed));
        }
        if self.edges.terminals {
            did.insert("cleat runs".into(), self.did.cleat_runs.load(Ordering::Relaxed));
            did.insert("screens captured".into(), self.did.screens.load(Ordering::Relaxed));
        }
        did
    }

    /// `start` as the edges have it: with GitHub's, on a change request of the project there. For a
    /// long runner, which opens none of its own.
    pub(crate) fn dispatch(&self, start: CommandAction) -> CommandAction {
        match self.edges.github {
            true => self.github.on_a_change_request(start),
            false => start,
        }
    }
}
