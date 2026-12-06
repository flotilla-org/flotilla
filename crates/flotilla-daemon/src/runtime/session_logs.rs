//! Ships each running crew's session log to every fleet blob store as it grows: a feeder's, or
//! an agent's in a terminal.
//!
//! The daemon follows a crew's transcript in its vessel through the vessel's agent ([`Follow`]),
//! so nothing reads a vessel's files from this host's disk and the store's write credential never
//! enters the vessel; a host-direct vessel's own agent follows its files on this host. A vessel
//! whose agent cannot follow a file (a dummy one) is not shipped. A crew is shipped once its
//! AgentSession has named its harness and thread: one stream per thread and store, written by
//! this AgentSession's launch, and a thread the session moves to is another stream. The thread it
//! left is closed at the session's next activity: its harness writes that thread's last line just
//! after naming the new one, and acts again only once that is done. A turn's end flushes a
//! stream; the launch stopping closes its generation, and so does its vessel's teardown,
//! which waits for the close before the vessel's agent goes; the daemon stopping leaves it open,
//! and the next daemon carries it on from the store.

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
use flotilla_engine_messages::SessionObserved;
use flotilla_environment::environment::{EntryKind, VesselAgent};
use flotilla_protocol::table::Row;
use flotilla_resources::{
    account_access::requester_home,
    feeder_records::{FeederChange, FeederRecord},
    terminal_records::{TerminalChange, TerminalRecord},
};
use flotilla_schema::{Describe, RowWriter, TableSet};
use flotilla_session_log_shipper::{
    spawn, Follow, Followed, Listed as Entry, ListedKind, Progress, Settings, Shipping, Stream, VesselFiles,
};
use flotilla_state_machines::machines::agent_session::Activity;
use futures::{future::join_all, StreamExt};
use object_store::ObjectStore;
use tokio::{
    sync::{broadcast::error::RecvError, watch},
    task::JoinHandle,
};
use tracing::{debug, info, warn};

use super::state::ControllerRuntimeState;
use crate::blobs::FleetStore;

/// The `session_logs` table, and the task shipping session logs when this host has a fleet store
/// to ship them to: `stores` where given, else its `[[blob_stores]]`.
pub(super) fn spawn_session_logs(
    state: Arc<ControllerRuntimeState>,
    stores: Option<Vec<(String, Arc<dyn ObjectStore>)>>,
) -> Option<JoinHandle<()>> {
    let config = match state.config.load_daemon_config() {
        Ok(config) => config,
        Err(error) => {
            warn!(%error, "daemon config unreadable: no session log is shipped");
            return None;
        }
    };
    let stores = match stores {
        Some(stores) => stores,
        None => config
            .blob_stores
            .iter()
            .map(|store| FleetStore::connect(store).map(|store| (store.location(), store.objects())))
            .collect::<Result<Vec<_>, _>>()
            .unwrap_or_else(|error| {
                warn!(%error, "a blob store cannot be reached: no session log is shipped");
                Vec::new()
            }),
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
    let stores: Vec<&str> = logs.stores.iter().map(|(location, _)| location.as_str()).collect();
    info!(stores = %stores.join(", "), "session log shipper started");
    Some(tokio::spawn(ship(logs)))
}

async fn ship(mut logs: Shippers) {
    let reads = logs.state.daemon.lifecycle_reads();
    let (mut feeders, mut terminals) = match (reads.feeders(), reads.terminals()) {
        (Ok(feeders), Ok(terminals)) => (feeders.changes(), terminals.changes()),
        (Err(error), _) | (_, Err(error)) => return warn!(%error, "the crews' launches cannot be followed; no session log is shipped"),
    };
    let home = logs.state.daemon.message_primitives().home().to_owned();
    // A session identified, or its turn ended, is recorded on its AgentSession.
    let mut observed = logs.state.daemon.message_primitives().sessions().observed();
    // An environment adopted after its crews started gives them an agent to follow them through.
    let mut registered = logs.state.environment_registered.subscribe();
    logs.follow_live().await;
    loop {
        tokio::select! {
            change = feeders.recv() => match change {
                Ok(FeederChange::Changed { .. } | FeederChange::Rescanned) | Err(RecvError::Lagged(_)) => logs.follow_live().await,
                Err(RecvError::Closed) => return,
            },
            change = terminals.recv() => match change {
                Ok(TerminalChange::Changed { home: at, .. }) if at != home => {}
                Ok(TerminalChange::Changed { .. } | TerminalChange::Rescanned) | Err(RecvError::Lagged(_)) => logs.follow_live().await,
                Err(RecvError::Closed) => return,
            },
            Ok(()) = registered.changed() => logs.follow_live().await,
            session = observed.recv() => match session {
                Ok(SessionObserved::Identified) | Err(RecvError::Lagged(_)) => logs.follow_live().await,
                Ok(SessionObserved::Activity(session, activity)) => logs.observed(&session, activity).await,
                Err(RecvError::Closed) => return,
            },
        }
    }
}

/// How long a vessel's teardown waits for its crews' logs to close: a vessel whose agent no
/// longer answers holds it no longer than this, and leaves its generations open.
pub(super) const CLOSE_BOUND: Duration = Duration::from_secs(30);

/// A running crew's launch, whose AgentSession's log is shipped: a feeder, or an agent's
/// terminal.
#[derive(Clone, Debug)]
pub(super) struct CrewLaunch {
    /// The launch's name.
    name: String,
    environment: String,
    vessel: String,
    role: String,
    agent_session: String,
}

/// Why a running launch's log is not shipped yet.
pub(super) type Waiting = &'static str;

const NO_ROLE: Waiting = "its launch names no crew role";
const NO_VESSEL: Waiting = "its launch names no vessel";
const NO_SESSION: Waiting = "its launch names no AgentSession";
const SESSION_ABSENT: Waiting = "its AgentSession is not held here";
const NOT_IDENTIFIED: Waiting = "waiting for the first hook: its AgentSession names no harness or thread yet";
const NO_CONVOY: Waiting = "its AgentSession names no convoy or role";

impl CrewLaunch {
    /// A feeder's launch, when it is a crew's.
    pub(super) fn feeder(record: &FeederRecord) -> Result<Self, Waiting> {
        Ok(Self {
            name: record.name.clone(),
            environment: record.environment.clone(),
            vessel: record.vessel.clone(),
            role: record.role().ok_or(NO_ROLE)?.to_owned(),
            agent_session: record.agent_session.clone().ok_or(NO_SESSION)?,
        })
    }

    /// An agent's terminal launch, when it is a crew's.
    pub(super) fn terminal(record: &TerminalRecord) -> Result<Self, Waiting> {
        Ok(Self {
            name: record.name.clone(),
            environment: record.environment.clone(),
            vessel: record.vessel.clone().ok_or(NO_VESSEL)?,
            role: record.role.clone(),
            agent_session: record.agent_session.clone().ok_or(NO_SESSION)?,
        })
    }
}

/// One running crew's log being shipped, to each store by its location.
struct Shipped {
    session: String,
    environment: String,
    thread: ThreadId,
    shipping: BTreeMap<String, Shipping>,
    /// The streams of threads the session has left, closed at its next activity.
    left: Vec<Shipping>,
}

/// The logs being shipped and being closed, shared by the shipping task and the teardowns that
/// wait for them.
#[derive(Default)]
pub(super) struct Shipments {
    streams: tokio::sync::Mutex<Streams>,
    /// Closes under way, each with its crew's environment: its sender goes when the close ends.
    closing: Mutex<Vec<(String, watch::Receiver<()>)>>,
}

#[derive(Default)]
struct Streams {
    /// By launch name.
    shipped: BTreeMap<String, Shipped>,
    /// Crews still running whose logs their vessel's teardown closed: not opened again.
    closed: BTreeSet<String>,
}

impl Shipments {
    /// Closes the logs of the crews in `environment` and waits for those closes, and any under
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

    /// Ships the rest of launch `name`'s log and closes its generation in each store, with those
    /// of the threads it left.
    fn close(&self, streams: &mut Streams, name: String) {
        let Some(stopped) = streams.shipped.remove(&name) else { return };
        let shipping = stopped.left.into_iter().chain(stopped.shipping.into_values()).collect();
        self.close_streams(stopped.environment, name, shipping);
    }

    /// Closes the streams of the threads launch `name`'s session has left.
    fn close_left(&self, streams: &mut Streams, name: &str) {
        let Some(shipped) = streams.shipped.get_mut(name).filter(|shipped| !shipped.left.is_empty()) else { return };
        let left = std::mem::take(&mut shipped.left);
        self.close_streams(shipped.environment.clone(), name.to_owned(), left);
    }

    /// Closing reads the transcripts' last lines and writes the close markers: not on the
    /// caller's task.
    fn close_streams(&self, environment: String, name: String, shipping: Vec<Shipping>) {
        let (ending, ended) = watch::channel(());
        tokio::spawn(async move {
            let _ending = ending;
            for shipping in shipping {
                if let Err(error) = shipping.close().await {
                    warn!(launch = %name, %error, "session log: the generation was not closed");
                }
            }
        });
        let mut closing = self.closing.lock().unwrap_or_else(PoisonError::into_inner);
        closing.retain(|(_, close)| close.has_changed().is_ok());
        closing.push((environment, ended));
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

/// The running crews' logs this daemon ships, and the table they are read in.
pub(super) struct Shippers {
    state: Arc<ControllerRuntimeState>,
    stores: Vec<(String, Arc<dyn ObjectStore>)>,
    settings: Settings,
    shipments: Arc<Shipments>,
    /// Running crews, by launch name, whose stream is not yet open in every store, with their
    /// AgentSession.
    unopened: BTreeMap<String, (String, CrewLaunch)>,
    /// Running launches not shipped yet, by name, with why, as last logged: each is logged once,
    /// not at every pass.
    waiting: BTreeMap<String, Waiting>,
    table: Arc<SessionLogTable>,
}

impl Shippers {
    /// Ships to `stores`, each named by its location, serves the `session_logs` table, and gives
    /// this host's vessel teardowns its logs to wait for.
    pub(super) fn new(state: Arc<ControllerRuntimeState>, stores: Vec<(String, Arc<dyn ObjectStore>)>, settings: Settings) -> Self {
        let table = Arc::new(SessionLogTable::default());
        state.daemon.install_memory_table(Arc::clone(&table) as Arc<dyn MemoryTable>);
        let shipments = Arc::clone(state.session_logs.get_or_init(Arc::default));
        Self { state, stores, settings, shipments, unopened: BTreeMap::new(), waiting: BTreeMap::new(), table }
    }

    /// Follows this home's running crews as they are now: its feeders and its agents' terminals.
    async fn follow_live(&mut self) {
        let reads = self.state.daemon.lifecycle_reads();
        // Store reads: off the async workers.
        let live = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            let feeders = reads.feeders()?.live()?.into_iter().filter(FeederRecord::is_running);
            let terminals = reads.terminals()?.live()?.into_iter().filter(|record| record.is_running() && record.is_agent());
            let feeders = feeders.map(|record| CrewLaunch::feeder(&record).map_err(|why| (record.name, why)));
            let terminals = terminals.map(|record| CrewLaunch::terminal(&record).map_err(|why| (record.name, why)));
            Ok::<Vec<_>, String>(feeders.chain(terminals).collect())
        }))
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
        match live {
            Ok(live) => {
                let (running, waiting): (Vec<_>, Vec<_>) = live.into_iter().partition(Result::is_ok);
                let waiting: Vec<_> = waiting.into_iter().filter_map(Result::err).collect();
                self.follow_waiting(running.into_iter().filter_map(Result::ok).collect(), waiting).await;
            }
            Err(error) => warn!(%error, "this home's crews could not be read; their logs wait for the next change"),
        }
    }

    /// Ships each of `running` to each store it is not yet shipped to, and closes the logs of
    /// crews no longer among them. A store a crew's stream did not open in is tried again at the
    /// next launch change, session identified, environment registered or end of its turn.
    #[cfg(test)]
    pub(super) async fn follow(&mut self, running: Vec<CrewLaunch>) {
        self.follow_waiting(running, Vec::new()).await;
    }

    /// [`Self::follow`], with the running launches that are not crews' yet, by name and why.
    async fn follow_waiting(&mut self, running: Vec<CrewLaunch>, waiting: Vec<(String, Waiting)>) {
        self.waiting.retain(|name, _| running.iter().any(|launch| &launch.name == name) || waiting.iter().any(|(at, _)| at == name));
        for (name, why) in waiting {
            self.wait(&name, why);
        }
        {
            let mut streams = self.shipments.streams.lock().await;
            let stopped: Vec<String> =
                streams.shipped.keys().filter(|name| !running.iter().any(|launch| &launch.name == *name)).cloned().collect();
            for name in stopped {
                self.shipments.close(&mut streams, name);
            }
            streams.closed.retain(|name| running.iter().any(|launch| &launch.name == name));
        }
        self.unopened.retain(|name, _| running.iter().any(|launch| &launch.name == name));
        for launch in running {
            self.open(launch).await;
        }
    }

    /// Opens `launch`'s stream in each store it is not open in, keeping the one of a thread its
    /// session has since left until the session's next activity. A crew left with a store
    /// unopened is kept, so its turn's end tries again.
    async fn open(&mut self, launch: CrewLaunch) {
        let crew = match self.crew(&launch) {
            Ok(Ok(crew)) => crew,
            Ok(Err(why)) => return self.wait(&launch.name, why),
            Err(error) => return warn!(launch = %launch.name, %error, "session log: not shipped"),
        };
        self.waiting.remove(&launch.name);
        let missing: Vec<_> = {
            let mut streams = self.shipments.streams.lock().await;
            if streams.closed.contains(&launch.name) {
                self.unopened.remove(&launch.name);
                return;
            }
            if let Some(shipped) = streams.shipped.get_mut(&launch.name).filter(|shipped| shipped.thread != crew.thread) {
                let current = std::mem::take(&mut shipped.shipping);
                shipped.left.extend(current.into_values());
                shipped.thread = crew.thread.clone();
            }
            let shipped = streams.shipped.get(&launch.name);
            self.stores.iter().filter(|(store, _)| !shipped.is_some_and(|shipped| shipped.shipping.contains_key(store))).cloned().collect()
        };
        if missing.is_empty() {
            return;
        }
        let source = match self.source(&launch, &crew).await {
            Ok(Some(source)) => source,
            Ok(None) => return,
            Err(error) => {
                warn!(launch = %launch.name, %error, "session log: not shipped yet; tried again at the next change or turn end");
                for (store, _) in &missing {
                    self.table.failed(&crew, store, error.clone());
                }
                self.unopened.insert(launch.name.clone(), (crew.session, launch));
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
                    info!(launch = %launch.name, session = %crew.session, %store, "session log: shipping");
                    opened.insert(store, shipping);
                }
                Err(error) => {
                    warn!(launch = %launch.name, %store, %error, "session log: not shipped yet; tried again at the next change or turn end");
                    self.table.failed(&crew, &store, error.to_string());
                }
            }
        }
        let mut streams = self.shipments.streams.lock().await;
        let shipped = streams.shipped.entry(launch.name.clone()).or_insert_with(|| Shipped {
            session: crew.session.clone(),
            environment: launch.environment.clone(),
            thread: crew.thread.clone(),
            shipping: BTreeMap::new(),
            left: Vec::new(),
        });
        shipped.shipping.extend(opened);
        let shipping = shipped.shipping.len();
        if shipping == 0 && shipped.left.is_empty() {
            streams.shipped.remove(&launch.name);
        } else if streams.closed.contains(&launch.name) {
            // Its vessel's teardown closed its log while these opened.
            self.shipments.close(&mut streams, launch.name.clone());
        }
        if shipping < self.stores.len() && !streams.closed.contains(&launch.name) {
            self.unopened.insert(launch.name.clone(), (crew.session, launch));
        } else {
            self.unopened.remove(&launch.name);
        }
    }

    /// `session` was seen at `activity`: the threads it left are closed, and a turn's end ships
    /// every finished line.
    pub(super) async fn observed(&mut self, session: &str, activity: Activity) {
        {
            let mut streams = self.shipments.streams.lock().await;
            let names: Vec<String> =
                streams.shipped.iter().filter(|(_, shipped)| shipped.session == session).map(|(name, _)| name.clone()).collect();
            for name in names {
                self.shipments.close_left(&mut streams, &name);
            }
        }
        if matches!(activity, Activity::Idle | Activity::Interrupted | Activity::NeedsInput) {
            self.turn_ended(session).await;
        }
    }

    /// Ships every finished line of `session`'s log now, first opening it in each store it did
    /// not open in before.
    pub(super) async fn turn_ended(&mut self, session: &str) {
        let retried: Vec<CrewLaunch> =
            self.unopened.values().filter(|(unopened, _)| unopened == session).map(|(_, launch)| launch.clone()).collect();
        for launch in retried {
            self.open(launch).await;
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

    /// Logs that launch `name` is not shipped yet, and why, unless that is what was last logged
    /// of it.
    fn wait(&mut self, name: &str, why: Waiting) {
        if self.waiting.insert(name.to_owned(), why) != Some(why) {
            info!(launch = %name, "session log: not shipped yet; {why}");
        }
    }

    /// `launch`'s crew, once its AgentSession has named its thread: no thread observed, no
    /// stream key assumed.
    fn crew(&self, launch: &CrewLaunch) -> Result<Result<Crew, Waiting>, String> {
        let session = launch.agent_session.clone();
        let Some(found) = self.state.daemon.message_primitives().sessions().get(&session)? else { return Ok(Err(SESSION_ABSENT)) };
        let Some((harness, thread)) = found.state().identity() else { return Ok(Err(NOT_IDENTIFIED)) };
        let spec = found.spec();
        let (Some(convoy), Some(role)) = (&spec.convoy, &spec.role) else { return Ok(Err(NO_CONVOY)) };
        let address = flotilla_engine_messages::session_address(&convoy.home, &convoy.name, role, &session)
            .ok_or_else(|| format!("session {session} has no address"))?;
        Ok(Ok(Crew { session, address, harness: harness.to_owned(), thread: ThreadId::new(thread)? }))
    }

    /// Where `launch`'s transcript is read, or none where it is not shipped: a harness version
    /// with no recorded log, or a vessel whose agent cannot follow a file.
    async fn source(&self, launch: &CrewLaunch, crew: &Crew) -> Result<Option<Source>, String> {
        let state = &self.state;
        let harness = &crew.harness;
        // The pinned harness is the one a crew is given.
        let Some(version) = flotilla_resources::stdlib::stdlib_harness_pins().get(harness) else {
            debug!(launch = %launch.name, %harness, "session log: no pinned harness version");
            return Ok(None);
        };
        let Some(log) = flotilla_protocol::agent_choice::session_log(harness, version) else {
            debug!(launch = %launch.name, %harness, %version, "session log: no recorded log for this harness version");
            return Ok(None);
        };
        let Some(home) = state.agent_material.as_ref().and_then(|material| material.harness_home(harness)) else {
            debug!(launch = %launch.name, %harness, "session log: no harness home for this harness");
            return Ok(None);
        };
        let access = match state.ssh_host.get(&launch.environment) {
            Some(profile) => Some(state.vessel_access(profile, &launch.vessel).await?),
            None => None,
        };
        let agent = state.vessel_agent(&launch.environment, access.as_deref()).await?;
        if !agent.follows_files() {
            debug!(launch = %launch.name, "session log: the vessel's agent cannot follow a file");
            return Ok(None);
        }
        let reads = state.daemon.lifecycle_reads();
        let vessel = launch.vessel.clone();
        let vessel = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.vessels()?.get(&vessel, None)))
            .await
            .map_err(|error| error.to_string())??
            .ok_or_else(|| format!("vessel {} is not held", launch.vessel))?;
        let base = if launch.environment == state.host_direct_environment_name {
            state.host_home_base().to_path_buf()
        } else {
            agent.home_base().await?
        };
        let home = requester_home(&base, &vessel.convoy, &launch.role, home.name);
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
