//! Ships each running feeder crew's session log to every fleet blob store as it grows.
//!
//! The daemon follows a crew's transcript in its vessel through the vessel's agent ([`Follow`]),
//! so nothing reads a vessel's files from this host's disk and the store's write credential never
//! enters the vessel; a host-direct vessel's own agent follows its files on this host. A vessel
//! whose agent cannot follow a file (a dummy one) is not shipped. A crew is shipped once its
//! AgentSession has named its harness and thread: one stream per thread and store, written by
//! this AgentSession's launch. A turn's end flushes it; the feeder stopping closes its
//! generation, and so does its vessel's teardown, which waits for the close before the vessel's
//! agent goes; the daemon stopping leaves it open, and the next daemon carries it on from the
//! store.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_agent_connector::{SessionLog, StreamKey, ThreadId};
use flotilla_core::in_process::memory_tables::MemoryTable;
use flotilla_environment::environment::{EntryKind, VesselAgent};
use flotilla_protocol::table::Row;
use flotilla_resources::{
    account_access::requester_home,
    feeder_records::{FeederChange, FeederRecord},
};
use flotilla_schema::{Describe, RowWriter, TableSet};
use flotilla_session_log_shipper::{
    spawn, Follow, Followed, Listed as Entry, ListedKind, Progress, Settings, Shipping, Stream, VesselFiles,
};
use futures::{future::join_all, StreamExt};
use object_store::ObjectStore;
use tokio::{
    sync::{broadcast::error::RecvError, mpsc, watch},
    task::JoinHandle,
};
use tracing::{debug, info, warn};

use super::state::ControllerRuntimeState;
use crate::blobs::FleetStore;

/// The `session_logs` table, and the task shipping session logs when this host has a fleet store
/// to ship them to.
pub(super) fn spawn_session_logs(state: Arc<ControllerRuntimeState>, turns: mpsc::UnboundedReceiver<String>) -> Option<JoinHandle<()>> {
    let config = match state.config.load_daemon_config() {
        Ok(config) => config,
        Err(error) => {
            warn!(%error, "daemon config unreadable: no session log is shipped");
            return None;
        }
    };
    let stores = config
        .blob_stores
        .iter()
        .map(|store| FleetStore::connect(store).map(|store| (store.location(), store.objects())))
        .collect::<Result<Vec<_>, _>>();
    let stores = match stores {
        Ok(stores) => stores,
        Err(error) => {
            warn!(%error, "a blob store cannot be reached: no session log is shipped");
            Vec::new()
        }
    };
    let settings = Settings {
        chunk_bytes: config.session_logs.chunk_bytes,
        flush_interval: Duration::from_secs(config.session_logs.flush_interval_secs),
        now: || flotilla_resources::clock::now().into(),
        ..Settings::default()
    };
    let logs = Shippers::new(state, stores, settings);
    if logs.stores.is_empty() {
        info!("no [[blob_stores]] to ship to: session logs stay in their vessels");
        return None;
    }
    Some(tokio::spawn(ship(logs, turns)))
}

async fn ship(mut logs: Shippers, mut turns: mpsc::UnboundedReceiver<String>) {
    let reads = logs.state.daemon.lifecycle_reads();
    let mut changes = match reads.feeders() {
        Ok(feeders) => feeders.changes(),
        Err(error) => return warn!(%error, "the feeder launches cannot be followed; no session log is shipped"),
    };
    // An environment adopted after its feeders started gives them an agent to follow them through.
    let mut registered = logs.state.environment_registered.subscribe();
    logs.follow_live().await;
    loop {
        tokio::select! {
            change = changes.recv() => match change {
                Ok(FeederChange::Changed { .. } | FeederChange::Rescanned) | Err(RecvError::Lagged(_)) => logs.follow_live().await,
                Err(RecvError::Closed) => return,
            },
            Ok(()) = registered.changed() => logs.follow_live().await,
            Some(session) = turns.recv() => logs.turn_ended(&session).await,
        }
    }
}

/// How long a vessel's teardown waits for its feeders' logs to close: a vessel whose agent no
/// longer answers holds it no longer than this, and leaves its generations open.
pub(super) const CLOSE_BOUND: Duration = Duration::from_secs(30);

/// One running feeder's log being shipped, to each store by its location.
struct Shipped {
    session: String,
    environment: String,
    shipping: BTreeMap<String, Shipping>,
}

/// The logs being shipped and being closed, shared by the shipping task and the teardowns that
/// wait for them.
#[derive(Default)]
pub(super) struct Shipments {
    streams: tokio::sync::Mutex<Streams>,
    /// Closes under way, each with its feeder's environment: its sender goes when the close ends.
    closing: Mutex<Vec<(String, watch::Receiver<()>)>>,
}

#[derive(Default)]
struct Streams {
    /// By feeder name.
    shipped: BTreeMap<String, Shipped>,
    /// Feeders still running whose logs their vessel's teardown closed: not opened again.
    closed: BTreeSet<String>,
}

impl Shipments {
    /// Closes the logs of the feeders in `environment` and waits for those closes, and any under
    /// way there, to end.
    pub(super) async fn close_environment(&self, environment: &str) {
        {
            let mut streams = self.streams.lock().await;
            let names: Vec<String> =
                streams.shipped.iter().filter(|(_, shipped)| shipped.environment == environment).map(|(name, _)| name.clone()).collect();
            for name in names {
                streams.closed.insert(name.clone());
                self.close(&mut streams, name);
            }
        }
        let closing: Vec<_> = self
            .closing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(at, _)| at == environment)
            .map(|(_, close)| close.clone())
            .collect();
        join_all(closing.into_iter().map(|mut close| async move { while close.changed().await.is_ok() {} })).await;
    }

    /// Ships the rest of feeder `name`'s log and closes its generation in each store. Closing
    /// reads the transcript's last lines and writes the close marker: not on the caller's task.
    fn close(&self, streams: &mut Streams, name: String) {
        let Some(stopped) = streams.shipped.remove(&name) else { return };
        let (ending, ended) = watch::channel(());
        tokio::spawn(async move {
            let _ending = ending;
            for shipping in stopped.shipping.into_values() {
                if let Err(error) = shipping.close().await {
                    warn!(feeder = %name, %error, "session log: the generation was not closed");
                }
            }
        });
        let mut closing = self.closing.lock().unwrap_or_else(PoisonError::into_inner);
        closing.retain(|(_, close)| close.has_changed().is_ok());
        closing.push((stopped.environment, ended));
    }
}

/// A crew whose AgentSession has named its thread: what its streams are keyed by.
struct Crew {
    session: String,
    address: Address,
    harness: String,
    thread: ThreadId,
}

/// Where a crew's transcript is read from.
struct Source {
    files: Arc<dyn VesselFiles>,
    home: PathBuf,
    log: &'static dyn SessionLog,
}

/// The running feeders' logs this daemon ships, and the table they are read in.
pub(super) struct Shippers {
    state: Arc<ControllerRuntimeState>,
    stores: Vec<(String, Arc<dyn ObjectStore>)>,
    settings: Settings,
    shipments: Arc<Shipments>,
    /// Running feeders, by name, whose stream is not yet open in every store, with their
    /// AgentSession.
    unopened: BTreeMap<String, (String, FeederRecord)>,
    table: Arc<SessionLogTable>,
}

impl Shippers {
    /// Ships to `stores`, each named by its location, serves the `session_logs` table, and gives
    /// this host's vessel teardowns its logs to wait for.
    pub(super) fn new(state: Arc<ControllerRuntimeState>, stores: Vec<(String, Arc<dyn ObjectStore>)>, settings: Settings) -> Self {
        let table = Arc::new(SessionLogTable::default());
        state.daemon.install_memory_table(Arc::clone(&table) as Arc<dyn MemoryTable>);
        let shipments = Arc::clone(state.session_logs.get_or_init(Arc::default));
        Self { state, stores, settings, shipments, unopened: BTreeMap::new(), table }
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

    /// Ships each of `running` to each store it is not yet shipped to, and closes the logs of
    /// feeders no longer among them. A store a feeder's stream did not open in is tried again at
    /// the next feeder change, environment registered or end of its turn.
    pub(super) async fn follow(&mut self, running: Vec<FeederRecord>) {
        {
            let mut streams = self.shipments.streams.lock().await;
            let stopped: Vec<String> =
                streams.shipped.keys().filter(|name| !running.iter().any(|record| &record.name == *name)).cloned().collect();
            for name in stopped {
                self.shipments.close(&mut streams, name);
            }
            streams.closed.retain(|name| running.iter().any(|record| &record.name == name));
        }
        self.unopened.retain(|name, _| running.iter().any(|record| &record.name == name));
        for record in running {
            self.open(record).await;
        }
    }

    /// Opens `record`'s stream in each store it is not open in. A feeder left with a store
    /// unopened is kept, so its turn's end tries again.
    async fn open(&mut self, record: FeederRecord) {
        let missing: Vec<_> = {
            let streams = self.shipments.streams.lock().await;
            if streams.closed.contains(&record.name) {
                self.unopened.remove(&record.name);
                return;
            }
            let shipped = streams.shipped.get(&record.name);
            self.stores.iter().filter(|(store, _)| !shipped.is_some_and(|shipped| shipped.shipping.contains_key(store))).cloned().collect()
        };
        if missing.is_empty() {
            return;
        }
        let crew = match self.crew(&record) {
            Ok(Some(crew)) => crew,
            Ok(None) => return,
            Err(error) => return warn!(feeder = %record.name, %error, "session log: not shipped"),
        };
        let source = match self.source(&record, &crew).await {
            Ok(Some(source)) => source,
            Ok(None) => return,
            Err(error) => {
                warn!(feeder = %record.name, %error, "session log: not shipped yet; tried again at the next change or turn end");
                for (store, _) in &missing {
                    self.table.failed(&crew, store, error.clone());
                }
                self.unopened.insert(record.name.clone(), (crew.session, record));
                return;
            }
        };
        let key = StreamKey::new(&crew.harness, crew.thread.clone()).expect("a harness and thread a session declared");
        let mut opened = BTreeMap::new();
        for (store, objects) in missing {
            match Stream::open(objects, key.clone(), &crew.session, self.settings.chunk_bytes).await {
                Ok(stream) => {
                    let follow = Follow::new(Arc::clone(&source.files), source.home.clone(), source.log.files(), crew.thread.clone());
                    let shipping = spawn(stream, Arc::new(follow), self.settings.clone());
                    self.table.shipping(&crew, &store, shipping.progress());
                    info!(feeder = %record.name, session = %crew.session, %store, "session log: shipping");
                    opened.insert(store, shipping);
                }
                Err(error) => {
                    warn!(feeder = %record.name, %store, %error, "session log: not shipped yet; tried again at the next change or turn end");
                    self.table.failed(&crew, &store, error.to_string());
                }
            }
        }
        let mut streams = self.shipments.streams.lock().await;
        let shipped = streams.shipped.entry(record.name.clone()).or_insert_with(|| Shipped {
            session: crew.session.clone(),
            environment: record.environment.clone(),
            shipping: BTreeMap::new(),
        });
        shipped.shipping.extend(opened);
        let shipping = shipped.shipping.len();
        if shipping == 0 {
            streams.shipped.remove(&record.name);
        } else if streams.closed.contains(&record.name) {
            // Its vessel's teardown closed its log while these opened.
            self.shipments.close(&mut streams, record.name.clone());
        }
        if shipping < self.stores.len() && !streams.closed.contains(&record.name) {
            self.unopened.insert(record.name.clone(), (crew.session, record));
        } else {
            self.unopened.remove(&record.name);
        }
    }

    /// Ships every finished line of `session`'s log now, first opening it in each store it did
    /// not open in before.
    pub(super) async fn turn_ended(&mut self, session: &str) {
        let retried: Vec<FeederRecord> =
            self.unopened.values().filter(|(unopened, _)| unopened == session).map(|(_, record)| record.clone()).collect();
        for record in retried {
            self.open(record).await;
        }
        let streams = self.shipments.streams.lock().await;
        for shipped in streams.shipped.values().filter(|shipped| shipped.session == session) {
            for shipping in shipped.shipping.values() {
                if let Err(error) = shipping.flush().await {
                    warn!(%session, %error, "session log: a turn's end was not shipped");
                }
            }
        }
    }

    /// `record`'s crew, once its AgentSession has named its thread: no thread observed, no
    /// stream key assumed.
    fn crew(&self, record: &FeederRecord) -> Result<Option<Crew>, String> {
        let Some(session) = record.agent_session.clone() else { return Ok(None) };
        let Some(found) = self.state.daemon.message_primitives().sessions().get(&session) else { return Ok(None) };
        let Some((harness, thread)) = found.state().identity() else { return Ok(None) };
        let spec = found.spec();
        let (Some(convoy), Some(role)) = (&spec.convoy, &spec.role) else { return Ok(None) };
        let address = flotilla_engine_messages::session_address(&convoy.home, &convoy.name, role, &session)
            .ok_or_else(|| format!("session {session} has no address"))?;
        Ok(Some(Crew { session, address, harness: harness.to_owned(), thread: ThreadId::new(thread)? }))
    }

    /// Where `record`'s transcript is read, or none where it is not shipped: a harness version
    /// with no recorded log, or a vessel whose agent cannot follow a file.
    async fn source(&self, record: &FeederRecord, crew: &Crew) -> Result<Option<Source>, String> {
        let state = &self.state;
        let harness = &crew.harness;
        // The pinned harness is the one a crew is given.
        let Some(version) = flotilla_resources::stdlib::stdlib_harness_pins().get(harness) else {
            debug!(feeder = %record.name, %harness, "session log: no pinned harness version");
            return Ok(None);
        };
        let Some(log) = flotilla_protocol::agent_choice::session_log(harness, version) else {
            debug!(feeder = %record.name, %harness, %version, "session log: no recorded log for this harness version");
            return Ok(None);
        };
        let Some(home) = state.agent_material.as_ref().and_then(|material| material.harness_home(harness)) else {
            debug!(feeder = %record.name, %harness, "session log: no harness home for this harness");
            return Ok(None);
        };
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
        let home = requester_home(&agent.home_base().await?, &vessel.convoy, role, home.name);
        Ok(Some(Source { files: Arc::new(AgentFiles(agent)), home, log }))
    }
}

/// A `session_logs` row: one stream this host ships, an agent session's log in one store.
#[derive(flotilla_schema::Describe)]
struct SessionLogs {
    #[shape(key)]
    address: Address,
    #[shape(key)]
    store: String,
    harness: String,
    thread: String,
    /// The store's newest generation of the thread's stream, and its last chunk's sequence.
    generation: Option<u64>,
    seq: Option<u64>,
    /// Where in the transcript the store's last chunk ends.
    bytes: u64,
    flushed_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Why the stream did not open, or its last flush failed.
    error: Option<String>,
    closed: bool,
}

/// A stream in the table: shipping, or failed to open.
struct Listed {
    address: Address,
    harness: String,
    thread: String,
    progress: Result<watch::Receiver<Progress>, String>,
}

/// The streams this host ships, by session address and store, from its memory: a daemon
/// restart starts it empty.
#[derive(Default)]
pub(super) struct SessionLogTable {
    streams: Mutex<BTreeMap<(String, String), Listed>>,
    changes: watch::Sender<u64>,
}

impl SessionLogTable {
    fn put(&self, crew: &Crew, store: &str, progress: Result<watch::Receiver<Progress>, String>) {
        let listed = Listed { address: crew.address.clone(), harness: crew.harness.clone(), thread: crew.thread.to_string(), progress };
        self.streams.lock().unwrap_or_else(PoisonError::into_inner).insert((crew.address.to_string(), store.to_owned()), listed);
        self.changes.send_modify(|changes| *changes += 1);
    }

    fn failed(&self, crew: &Crew, store: &str, error: String) {
        self.put(crew, store, Err(error));
    }

    /// Lists a stream being shipped, and changes with its progress until its shipping ends.
    fn shipping(self: &Arc<Self>, crew: &Crew, store: &str, mut progress: watch::Receiver<Progress>) {
        self.put(crew, store, Ok(progress.clone()));
        let table = Arc::downgrade(self);
        tokio::spawn(async move {
            while progress.changed().await.is_ok() {
                let Some(table) = table.upgrade() else { return };
                table.changes.send_modify(|changes| *changes += 1);
            }
        });
    }
}

impl MemoryTable for SessionLogTable {
    fn description(&self) -> TableSet {
        let mut set = <SessionLogs as Describe>::table_set();
        set.tables[0].declare_subject(Some(AddressKind::Session), "address");
        set
    }

    fn rows(&self) -> (Vec<Row>, u64) {
        let streams = self.streams.lock().unwrap_or_else(PoisonError::into_inner);
        let sequence = *self.changes.borrow();
        let rows: Vec<SessionLogs> = streams
            .iter()
            .map(|((_, store), listed)| {
                let progress = listed.progress.as_ref().map(|progress| progress.borrow().clone());
                let shipped = progress.as_ref().ok();
                SessionLogs {
                    address: listed.address.clone(),
                    store: store.clone(),
                    harness: listed.harness.clone(),
                    thread: listed.thread.clone(),
                    generation: shipped.and_then(|progress| progress.generation),
                    seq: shipped.and_then(|progress| progress.seq),
                    bytes: shipped.map_or(0, |progress| progress.bytes),
                    flushed_at: shipped.and_then(|progress| progress.flushed_at).map(Into::into),
                    error: match &progress {
                        Ok(progress) => progress.error.clone(),
                        Err(error) => Some((*error).clone()),
                    },
                    closed: shipped.is_some_and(|progress| progress.closed),
                }
            })
            .collect();
        (RowWriter::rows(SESSION_LOGS, &rows).remove(SESSION_LOGS).unwrap_or_default(), sequence)
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

const SESSION_LOGS: &str = "session_logs";

/// A vessel's files as its agent lists and follows them.
struct AgentFiles(Arc<dyn VesselAgent>);

#[async_trait]
impl VesselFiles for AgentFiles {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Entry>>> {
        let entries = self.0.list_dir(path).await.map_err(io::Error::other)?;
        Ok(entries.map(|entries| {
            entries
                .into_iter()
                .map(|entry| Entry {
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
