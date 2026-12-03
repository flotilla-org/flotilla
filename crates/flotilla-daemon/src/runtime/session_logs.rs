//! Ships each running feeder crew's session log to every fleet blob store as it grows.
//!
//! The daemon follows a crew's transcript in its vessel through the vessel's agent ([`Follow`]),
//! so nothing reads a vessel's files from this host's disk and the store's write credential never
//! enters the vessel. A vessel whose agent cannot follow a file (a host-direct one) is not
//! shipped. A crew is shipped once its AgentSession has named its harness and thread: one stream
//! per thread and store, written by this AgentSession's launch. A turn's end flushes it; the
//! feeder stopping closes its generation; the daemon stopping leaves it open, and the next daemon
//! carries it on from the store.

use std::{collections::BTreeMap, io, path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_agent_connector::{StreamKey, ThreadId};
use flotilla_environment::environment::{EntryKind, VesselAgent};
use flotilla_resources::{
    account_access::requester_home,
    feeder_records::{FeederChange, FeederRecord},
};
use flotilla_session_log_shipper::{spawn, Follow, Followed, Listed, ListedKind, Settings, Shipping, Stream, VesselFiles};
use futures::StreamExt;
use object_store::ObjectStore;
use tokio::{
    sync::{broadcast::error::RecvError, mpsc},
    task::JoinHandle,
};
use tracing::{debug, info, warn};

use super::state::ControllerRuntimeState;
use crate::blobs::FleetStore;

/// The task shipping session logs, when this host has a fleet store to ship them to.
pub(super) fn spawn_session_logs(state: Arc<ControllerRuntimeState>, turns: mpsc::UnboundedReceiver<String>) -> Option<JoinHandle<()>> {
    let config = match state.config.load_daemon_config() {
        Ok(config) => config,
        Err(error) => {
            warn!(%error, "daemon config unreadable: no session log is shipped");
            return None;
        }
    };
    if config.blob_stores.is_empty() {
        info!("no [[blob_stores]] configured: session logs stay in their vessels");
        return None;
    }
    let stores = match config.blob_stores.iter().map(|store| FleetStore::connect(store).map(|store| store.objects())).collect() {
        Ok(stores) => stores,
        Err(error) => {
            warn!(%error, "a blob store cannot be reached: no session log is shipped");
            return None;
        }
    };
    let settings = Settings {
        chunk_bytes: config.session_logs.chunk_bytes,
        flush_interval: Duration::from_secs(config.session_logs.flush_interval_secs),
        ..Settings::default()
    };
    Some(tokio::spawn(ship(SessionLogs::new(state, stores, settings), turns)))
}

async fn ship(mut logs: SessionLogs, mut turns: mpsc::UnboundedReceiver<String>) {
    let reads = logs.state.daemon.lifecycle_reads();
    let mut changes = match reads.feeders() {
        Ok(feeders) => feeders.changes(),
        Err(error) => return warn!(%error, "the feeder launches cannot be followed; no session log is shipped"),
    };
    logs.follow_live().await;
    loop {
        tokio::select! {
            change = changes.recv() => match change {
                Ok(FeederChange::Changed { .. } | FeederChange::Rescanned) | Err(RecvError::Lagged(_)) => logs.follow_live().await,
                Err(RecvError::Closed) => return,
            },
            Some(session) = turns.recv() => logs.turn_ended(&session).await,
        }
    }
}

/// One running feeder's log being shipped, to each store.
struct Shipped {
    session: String,
    shipping: Vec<Shipping>,
}

/// The running feeders' logs this daemon ships.
pub(super) struct SessionLogs {
    state: Arc<ControllerRuntimeState>,
    stores: Vec<Arc<dyn ObjectStore>>,
    settings: Settings,
    shipped: BTreeMap<String, Shipped>,
}

impl SessionLogs {
    pub(super) fn new(state: Arc<ControllerRuntimeState>, stores: Vec<Arc<dyn ObjectStore>>, settings: Settings) -> Self {
        Self { state, stores, settings, shipped: BTreeMap::new() }
    }

    /// Follows this home's running feeders as they are now.
    async fn follow_live(&mut self) {
        let reads = self.state.daemon.lifecycle_reads();
        // A store read: off the async workers.
        let live = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.feeders()?.live()))
            .await
            .unwrap_or_else(|error| Err(error.to_string()));
        match live {
            Ok(live) => self.follow(live.into_iter().filter(FeederRecord::is_running).collect()).await,
            Err(error) => warn!(%error, "this home's feeders could not be read; their logs wait for the next change"),
        }
    }

    /// Ships each of `running` not yet shipped, and closes the logs of feeders no longer among
    /// them. A feeder whose start failed is tried again at the next feeder change.
    pub(super) async fn follow(&mut self, running: Vec<FeederRecord>) {
        let stopped: Vec<String> =
            self.shipped.keys().filter(|name| !running.iter().any(|record| &record.name == *name)).cloned().collect();
        for name in stopped {
            let Some(stopped) = self.shipped.remove(&name) else { continue };
            // Closing reads the transcript's last lines and writes the close marker: not on this loop.
            tokio::spawn(async move {
                for shipping in stopped.shipping {
                    if let Err(error) = shipping.close().await {
                        warn!(feeder = %name, %error, "session log: the generation was not closed");
                    }
                }
            });
        }
        for record in running {
            if self.shipped.contains_key(&record.name) {
                continue;
            }
            match self.start(&record).await {
                Ok(Some(started)) => {
                    info!(feeder = %record.name, session = %started.session, "session log: shipping");
                    self.shipped.insert(record.name.clone(), started);
                }
                Ok(None) => {}
                Err(error) => warn!(feeder = %record.name, %error, "session log: not shipped; tried again at the next feeder change"),
            }
        }
    }

    /// Ships every finished line of `session`'s log now.
    pub(super) async fn turn_ended(&self, session: &str) {
        for shipped in self.shipped.values().filter(|shipped| shipped.session == session) {
            for shipping in &shipped.shipping {
                if let Err(error) = shipping.flush().await {
                    warn!(%session, %error, "session log: a turn's end was not shipped");
                }
            }
        }
    }

    /// Starts shipping `record`'s log, or none while there is nothing to ship it from: no thread
    /// named yet, a harness version with no recorded log, or a vessel whose agent cannot follow
    /// a file.
    async fn start(&self, record: &FeederRecord) -> Result<Option<Shipped>, String> {
        let state = &self.state;
        let Some(session) = record.agent_session.clone() else { return Ok(None) };
        let identity = state.daemon.message_primitives().sessions().get(&session).and_then(|found| {
            let (harness, thread) = found.state().identity()?;
            Some((harness.to_owned(), thread.to_owned()))
        });
        // No thread observed, no stream key assumed.
        let Some((harness, thread)) = identity else { return Ok(None) };
        // The pinned harness is the one a crew is given.
        let Some(version) = flotilla_resources::stdlib::stdlib_harness_pins().get(&harness) else {
            debug!(feeder = %record.name, %harness, "session log: no pinned harness version");
            return Ok(None);
        };
        let Some(log) = flotilla_protocol::agent_choice::session_log(&harness, version) else {
            debug!(feeder = %record.name, %harness, %version, "session log: no recorded log for this harness version");
            return Ok(None);
        };
        let Some(home) = state.agent_material.as_ref().and_then(|material| material.harness_home(&harness)) else {
            debug!(feeder = %record.name, %harness, "session log: no harness home for this harness");
            return Ok(None);
        };
        if record.environment == state.host_direct_environment_name {
            debug!(feeder = %record.name, "session log: a host-direct vessel has no agent to follow it");
            return Ok(None);
        }
        let access = match state.ssh_host.get(&record.environment) {
            Some(profile) => Some(state.vessel_access(profile, &record.vessel).await?),
            None => None,
        };
        let agent = state.vessel_agent(&record.environment, access.as_deref()).await?;
        if !agent.follows_files() {
            debug!(feeder = %record.name, "session log: the vessel's agent cannot follow a file");
            return Ok(None);
        }
        let role = record.role().ok_or_else(|| format!("feeder {} names no role aboard its vessel", record.name))?;
        let reads = state.daemon.lifecycle_reads();
        let vessel = record.vessel.clone();
        let vessel = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.vessels()?.get(&vessel, None)))
            .await
            .map_err(|error| error.to_string())??
            .ok_or_else(|| format!("vessel {} is not held", record.vessel))?;
        let home = requester_home(&agent.home_base().await?, &vessel.convoy, role, &home.name);
        let files: Arc<dyn VesselFiles> = Arc::new(AgentFiles(agent));
        let thread = ThreadId::new(thread)?;
        let key = StreamKey::new(&harness, thread.clone())?;
        let mut shipping = Vec::with_capacity(self.stores.len());
        for store in &self.stores {
            let stream = Stream::open(Arc::clone(store), key.clone(), &session, self.settings.chunk_bytes)
                .await
                .map_err(|error| error.to_string())?;
            let source = Follow::new(Arc::clone(&files), home.clone(), log.files(), thread.clone());
            shipping.push(spawn(stream, Arc::new(source), self.settings.clone()));
        }
        Ok(Some(Shipped { session, shipping }))
    }
}

/// A vessel's files as its agent lists and follows them.
struct AgentFiles(Arc<dyn VesselAgent>);

#[async_trait]
impl VesselFiles for AgentFiles {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Listed>>> {
        let entries = self.0.list_dir(path).await.map_err(io::Error::other)?;
        Ok(entries.map(|entries| {
            entries
                .into_iter()
                .map(|entry| Listed {
                    name: entry.name,
                    kind: match entry.kind {
                        EntryKind::File => ListedKind::File,
                        EntryKind::Directory => ListedKind::Directory,
                        EntryKind::Symlink | EntryKind::Other => ListedKind::Other,
                    },
                    size: entry.size,
                    modified_ns: entry.modified_ns,
                })
                .collect()
        }))
    }

    async fn follow(&self, path: &Path, offset: u64) -> io::Result<Followed> {
        Ok(self.0.follow_file(path, offset).await.map_err(io::Error::other)?.boxed())
    }
}
