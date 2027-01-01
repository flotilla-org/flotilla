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
//!
//! A vessel that does not answer is waited for only by what ships its own crews' logs, in tasks of
//! their own: the shipping task, which every crew's news comes through, waits for none. What one of
//! its streams was asked meanwhile is settled together, and once the vessel is known to be gone
//! nothing of it is waited for.
//!
//! The crew's memory files ship beside its log, on the same events: once its thread is named, at
//! each turn's end, and when its launch stops or its vessel is torn down. They are its
//! conversation's, the convoy's role, whichever thread it runs.
//!
//! A running crew whose session names its thread has a conversation. Where this host does not save
//! it, a person is told (#5632): one attention about the host, from the fleet's `vessels` role,
//! whose reason has a line a cause naming the crews it hits. It is raised as the shipper refuses
//! or fails a log and withdrawn once every such crew is saved; no timer looks. It names a store only
//! where that store failed. A transcript that cannot be read is looked into first ([`Unread`]): a
//! vessel that does not answer is told of by the watch on its link, and one that is gone took its
//! crew with it. A crew whose vessel was lost before its log was shipped to its end is told of
//! once, by itself.

use rigging_alloc::held::{Figure, HeapBytes, Tree};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, PoisonError,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_agent_connector::{MemoryKey, SessionLog, StreamKey, ThreadId};
use flotilla_core::in_process::memory_tables::MemoryTable;
use flotilla_core::in_process::{RecentTurn, RecentTurns, SessionLogReads};
use flotilla_engine_messages::SessionObserved;
use flotilla_environment::environment::{DirEntry, EntryKind, VesselAgent};
use flotilla_protocol::table::Row;
use flotilla_protocol::{SessionLogListing, SessionLogPage, SessionLogPart, SessionLogUnsaved};
use flotilla_resources::{
    attentions::{Attention, Fact, Sender, Subject},
    crew_sessions,
    lifecycle_reads::RecordChange,
    terminal_records::AgentLaunch,
};
use flotilla_schema::{
    reads::{attributed, caller},
    Describe, Described, RowWriter, TableSet,
};
use flotilla_session_log_shipper::{
    read_page, spawn, ByteSource, Cursor, FailedAt, Failure, Followed, Listed as Entry, ListedKind, Memory, Progress, ReadError, Settings,
    Shipping, Stream, StreamSummary, VesselFiles, VesselTranscript,
};
use flotilla_state_machines::machines::agent_session::{Activity, AgentSessionState};
use futures::{future::join_all, StreamExt};
use object_store::ObjectStore;
use tokio::{
    sync::{broadcast::error::RecvError, mpsc, watch},
    task::JoinHandle,
};
use tracing::{debug, info, warn};

use self::unsaved::{By, Cause, NotSaved, Saved, Unsaved};
use super::{conversations::Reader, crew_launch::vessel_harness_version, state::ControllerRuntimeState};
use crate::blobs::FleetStore;

mod unsaved;

/// The fleet's blob stores, by location.
pub(super) type Stores = Vec<(String, Arc<dyn ObjectStore>)>;

/// `fleet`'s stores, each at its root, which session logs ship to.
pub(super) fn stores(fleet: &[Arc<FleetStore>]) -> Stores {
    fleet.iter().map(|store| (store.location(), store.objects())).collect()
}

/// The `session_logs` table, and the task shipping session logs when this host has a fleet store
/// to ship them to: `stores`.
pub(super) fn spawn_session_logs(state: Arc<ControllerRuntimeState>, stores: Stores) -> Option<JoinHandle<()>> {
    let config = match state.config.load_daemon_config() {
        Ok(config) => config,
        Err(error) => {
            warn!(%error, "daemon config unreadable: no session log is shipped");
            return None;
        }
    };
    // Before any launch rebuilds a home from them.
    let _ = state.session_log_stores.set(stores.clone());
    let settings = Settings {
        chunk_bytes: config.session_logs.chunk_bytes,
        flush_interval: Duration::from_secs(config.session_logs.flush_interval_secs),
        now: || flotilla_resources::clock::now().into(),
        ..Settings::default()
    };
    state.daemon.install_session_logs(Arc::new(SessionLogReader::new(&state, stores.clone())));
    state.daemon.install_conversations(Arc::new(Reader::new(&state, stores.clone())));
    let logs = Shippers::new(state, stores, settings);
    if logs.stores.is_empty() {
        info!("no [[blob_stores]] to ship to: session logs stay in their vessels");
        return None;
    }
    let stores: Vec<&str> = logs.stores.iter().map(|(location, _)| location.as_str()).collect();
    info!(stores = %stores.join(", "), "session log shipper started");
    Some(tokio::spawn(attributed(caller("session log shipper"), ship(logs))))
}

async fn ship(mut logs: Shippers) {
    let reads = logs.state.daemon.lifecycle_reads();
    let mut launches = match crew_sessions::changes(reads.as_ref()) {
        Ok(changes) => changes,
        Err(error) => return warn!(%error, "the crews' launches cannot be followed; no session log is shipped"),
    };
    let home = logs.state.daemon.message_primitives().home().to_owned();
    // A session identified, or its turn ended, is recorded on its AgentSession.
    let mut observed = logs.state.daemon.message_primitives().sessions().observed();
    // An environment adopted after its crews started gives them an agent to follow them through.
    let mut registered = logs.state.environment_registered.subscribe();
    // A transcript that could not be read is looked at again once its vessel's agent answers.
    let mut answering = logs.state.agents_answering.subscribe();
    logs.follow_live().await;
    loop {
        tokio::select! {
            change = launches.next() => match change {
                Some(RecordChange::Changed { home: at, .. }) if at != home => {}
                Some(_) => logs.follow_live().await,
                None => return,
            },
            Ok(()) = registered.changed() => logs.follow_live().await,
            Some(answer) = logs.answers.1.recv() => logs.answered(answer).await,
            Some((launch, source)) = logs.sources.1.recv() => logs.sourced(launch, source).await,
            Some(flushed) = logs.flushes.1.recv() => logs.flushed(flushed).await,
            Some(looked) = logs.looks.1.recv() => logs.looked(looked).await,
            Some(cut) = logs.cut.1.recv() => logs.cut_short(cut),
            Some(cut) = logs.untold.1.recv() => logs.waiting_cuts.push(cut),
            answered = answering.recv() => match answered {
                Ok(environment) => logs.look_again(Some(environment.as_str())),
                Err(RecvError::Lagged(_)) => logs.look_again(None),
                Err(RecvError::Closed) => return,
            },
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

/// A running crew's launch, whose AgentSession's log is shipped.
#[derive(Clone)]
pub(super) struct CrewLaunch {
    /// The launch's name.
    name: String,
    environment: String,
    vessel: String,
    agent_session: String,
    /// The home its harness ran with, as the launch recorded it.
    home: PathBuf,
    /// The session log of the harness version it ran, as the launch recorded it.
    log: &'static dyn SessionLog,
}

/// Why a running launch's log is not shipped yet.
pub(super) type Waiting = &'static str;

const NO_VESSEL: Waiting = "its launch names no vessel";
const NO_SESSION: Waiting = "its launch names no AgentSession";
const SESSION_ABSENT: Waiting = "its AgentSession is not held here";
const NOT_IDENTIFIED: Waiting = "waiting for the first hook: its AgentSession names no harness or thread yet";
const NO_CONVOY: Waiting = "its AgentSession names no convoy or role";
const NO_HOME: Waiting = "its launch recorded no harness home";
const NO_VERSION: Waiting = "its launch recorded no harness version";
pub(super) const NO_LOG: Waiting = "its launch's harness version has no recorded session log";

impl CrewLaunch {
    /// Launch `launch`, when it is a crew's.
    pub(super) fn of(launch: &crew_sessions::CrewLaunch) -> Result<Self, Waiting> {
        Self::logged(launch, ran(launch.agent()))
    }

    /// [`Self::of`], its harness running `version`.
    fn running(launch: &crew_sessions::CrewLaunch, version: &str) -> Result<Self, Waiting> {
        let agent = launch.agent().map(|agent| AgentLaunch { version: Some(version.to_owned()), ..agent.clone() });
        Self::logged(launch, ran(agent.as_ref()))
    }

    /// [`Self::of`], its log read as the newest recorded version writes it where its own version's
    /// is not recorded: for a reader that knows what it looks for, never to ship.
    pub(super) fn as_latest(launch: &crew_sessions::CrewLaunch) -> Result<Self, Waiting> {
        let agent = launch.agent();
        let ran = ran(agent).or_else(|why| {
            let home = agent.and_then(|agent| agent.home.as_ref()).ok_or(NO_HOME)?.into();
            let logs = agent.and_then(|agent| flotilla_protocol::agent_choice::session_logs(&agent.adapter));
            logs.map(|logs| (home, logs.latest())).ok_or(why)
        });
        Self::logged(launch, ran)
    }

    /// `launch`, which `ran` in a harness home with a session log.
    fn logged(launch: &crew_sessions::CrewLaunch, ran: Result<(PathBuf, &'static dyn SessionLog), Waiting>) -> Result<Self, Waiting> {
        let vessel = launch.vessel().ok_or(NO_VESSEL)?.to_owned();
        let agent_session = launch.crew_id().ok_or(NO_SESSION)?.to_owned();
        let (home, log) = ran?;
        Ok(Self { name: launch.name().to_owned(), environment: launch.environment().to_owned(), vessel, agent_session, home, log })
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn log(&self) -> &'static dyn SessionLog {
        self.log
    }
}

/// How a running launch whose log is not shipped stands with a person.
#[derive(Debug, PartialEq, Eq)]
enum Standing {
    /// It has no crew yet, so no conversation.
    Silent,
    /// It may ship yet with no one's help: its vessel is being asked, or is not taken up yet.
    Undecided,
    /// It does not ship until something changes: the cause a person is told.
    NotSaved(String),
}

/// Why a running launch's log is not shipped, as the log says it and as it stands with a person.
struct Refusal {
    why: Waiting,
    standing: Standing,
}

impl Refusal {
    /// `why`, of a launch that ran `agent`, at `version` where its vessel said it.
    fn of(why: Waiting, agent: Option<&AgentLaunch>, version: Option<&str>) -> Self {
        let standing = match why {
            NO_HOME => Standing::NotSaved("no harness home recorded".to_owned()),
            NO_VERSION => Standing::NotSaved(NO_VERSION_TOLD.to_owned()),
            NO_LOG => {
                let harness = agent.map_or("its harness", |agent| agent.adapter.as_str());
                let version = version.or_else(|| agent.and_then(|agent| agent.version.as_deref())).unwrap_or("at its version");
                Standing::NotSaved(format!("flotilla does not know how {harness} {version} writes its log"))
            }
            _ => Standing::Silent,
        };
        Self { why, standing }
    }
}

/// [`NO_VERSION`], as a person is told it.
const NO_VERSION_TOLD: &str = "no harness version recorded";
/// A vessel whose agent can never follow a file, as a person is told it.
const CANNOT_FOLLOW: &str = "its vessel's agent cannot follow files";

/// The home and the session log of the harness `agent` recorded a launch ran.
fn ran(agent: Option<&AgentLaunch>) -> Result<(PathBuf, &'static dyn SessionLog), Waiting> {
    let home = agent.and_then(|agent| agent.home.as_ref()).ok_or(NO_HOME)?;
    let (adapter, version) = agent.and_then(|agent| Some((&agent.adapter, agent.version.as_ref()?))).ok_or(NO_VERSION)?;
    let log = flotilla_protocol::agent_choice::session_log(adapter, version).ok_or(NO_LOG)?;
    Ok((home.into(), log))
}

/// One running crew's log being shipped, to each store by its location.
struct Shipped {
    session: String,
    environment: String,
    thread: ThreadId,
    shipping: BTreeMap<String, Shipping>,
    /// The streams of threads the session has left, closed at its next activity.
    left: Vec<Shipping>,
    memory: Vec<Arc<MemoryShipping>>,
    ending: Ending,
}

/// Whose log a launch's streams are, and where it is said that they were cut short.
#[derive(Clone)]
struct Ending {
    session: String,
    convoy: String,
    role: String,
    cut: mpsc::UnboundedSender<Cut>,
}

/// A stopped crew's log whose last lines could not be read from its vessel.
struct Cut {
    launch: String,
    ending: Ending,
    environment: String,
    /// The transcript was seen to hold lines that no store has.
    behind: bool,
    saved: Saved,
}

/// One crew's memory files being shipped to one store.
struct MemoryShipping {
    /// The launch's name, and the store's location.
    launch: String,
    store: String,
    objects: Arc<dyn ObjectStore>,
    key: MemoryKey,
    session: String,
    source: Source,
    /// How often it was asked to ship.
    asked: AtomicU64,
    writer: tokio::sync::Mutex<MemoryWriter>,
}

#[derive(Default)]
struct MemoryWriter {
    /// Opened at the first ship that reaches the store.
    memory: Option<Memory>,
    /// How many of the asks were made before the last ship began, and so are settled by it.
    settled: u64,
}

impl MemoryShipping {
    /// Ships the files that changed. What fails is logged, and tried again at the next event. The
    /// asks that come while one ship is under way are settled by one more.
    async fn ship(&self) {
        let ask = self.asked.fetch_add(1, Ordering::SeqCst) + 1;
        let mut writer = self.writer.lock().await;
        if writer.settled >= ask {
            return;
        }
        writer.settled = self.asked.load(Ordering::SeqCst);
        if let Err(error) = self.try_ship(&mut writer.memory).await {
            warn!(launch = %self.launch, store = %self.store, %error, "memory files: not all shipped; tried again at the next turn end");
        }
    }

    async fn try_ship(&self, writer: &mut Option<Memory>) -> Result<(), String> {
        let memory = match writer.take() {
            Some(memory) => memory,
            None => {
                let (files, home, trees) = (Arc::clone(&self.source.files), self.source.home.clone(), self.source.log.memory());
                Memory::open(Arc::clone(&self.objects), self.key.clone(), &self.session, files, home, trees)
                    .await
                    .map_err(|error| error.to_string())?
            }
        };
        let shipped = writer.insert(memory).ship().await.map_err(|error| error.to_string())?;
        if shipped > 0 {
            info!(launch = %self.launch, store = %self.store, files = shipped, "memory files: shipped");
        }
        Ok(())
    }
}

/// What a crew's memory files are keyed by, whichever home its launches run at.
pub(super) fn memory_key(harness: &str, convoy: &str, convoy_home: &str, role: &str) -> Result<MemoryKey, String> {
    // A convoy's name is unique only at its own home.
    MemoryKey::new(harness, &format!("{convoy}@{convoy_home}"), role)
}

/// The logs being shipped and being closed, shared by the shipping task and the teardowns that
/// wait for them.
#[derive(Default)]
pub(super) struct Shipments {
    streams: tokio::sync::Mutex<Streams>,
    /// Closes under way: a close's sender goes when it ends.
    closing: Mutex<Vec<(Closing, watch::Receiver<()>)>>,
    ends: Mutex<Ends>,
    /// Changes each time a launch's log may have come to its end.
    ended: watch::Sender<()>,
    /// The running crews whose conversations are not being saved.
    unsaved: Unsaved,
    /// The environments logs are read from. What reads one holds a receiver, whose sender goes once
    /// the environment is known to be gone.
    read_from: Mutex<BTreeMap<String, watch::Sender<()>>>,
}

/// How far each launch's log is from its end.
#[derive(Default)]
struct Ends {
    /// The launches last found running, whose logs are not closed yet.
    running: BTreeSet<String>,
    /// The launches that stopped with lines the stores may not hold.
    unclosed: BTreeSet<String>,
    /// Each vessel's environment a crew's log ended in, with the launches there whose conversations
    /// no store is known to have whole. Kept until its backing is destroyed.
    unsaved: BTreeMap<String, BTreeSet<String>>,
}

/// What the stores hold of a stopped launch's log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LogEnd {
    /// It is still shipped, or being closed.
    Pending,
    /// All of it, or nothing where this host ships no log of it.
    Closed,
    /// Its close failed: the last lines may be missing.
    Unclosed,
}

/// Whose close is under way.
struct Closing {
    launch: String,
    environment: String,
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
    pub(super) async fn close_environment(self: &Arc<Self>, environment: &str) {
        {
            let mut streams = self.streams.lock().await;
            let names: Vec<String> =
                streams.shipped.iter().filter(|(_, shipped)| shipped.environment == environment).map(|(name, _)| name.clone()).collect();
            for name in names {
                streams.closed.insert(name.clone());
                self.close(&mut streams, name);
            }
        }
        self.closed(|closing| closing.environment == environment).await;
    }

    /// Closes what is still shipped of ended launch `launch`, and waits for its closes to end: the
    /// store then holds all it will of it.
    pub(super) async fn settle(self: &Arc<Self>, launch: &str) {
        {
            let mut streams = self.streams.lock().await;
            if streams.shipped.contains_key(launch) {
                streams.closed.insert(launch.to_owned());
                self.close(&mut streams, launch.to_owned());
            }
        }
        self.closed(|closing| closing.launch == launch).await;
    }

    /// Where stopped launch `launch`'s log stands, without waiting for it.
    pub(super) fn end_of(&self, launch: &str) -> LogEnd {
        // The ends first: a launch leaves them only once its close is listed.
        {
            let ends = self.ends();
            if ends.running.contains(launch) {
                return LogEnd::Pending;
            }
        }
        let closing = self.closing.lock().unwrap_or_else(PoisonError::into_inner);
        if closing.iter().any(|(closing, close)| closing.launch == launch && close.has_changed().is_ok()) {
            return LogEnd::Pending;
        }
        drop(closing);
        if self.ends().unclosed.contains(launch) {
            LogEnd::Unclosed
        } else {
            LogEnd::Closed
        }
    }

    /// Launch `launch`'s session has ended: how its log ended is not asked again.
    pub(super) fn forget(&self, launch: &str) {
        self.ends().unclosed.remove(launch);
    }

    /// The environments whose every crew's conversation is known to be in a store. Not one with a
    /// log still shipped or being closed, nor one no log is known of.
    pub(super) async fn saved(&self) -> BTreeSet<String> {
        let mut held: BTreeSet<String> = self.streams.lock().await.shipped.values().map(|shipped| shipped.environment.clone()).collect();
        let closing = self.closing.lock().unwrap_or_else(PoisonError::into_inner);
        held.extend(closing.iter().filter(|(_, close)| close.has_changed().is_ok()).map(|(closing, _)| closing.environment.clone()));
        drop(closing);
        let ends = self.ends();
        let whole = ends.unsaved.iter().filter(|(environment, unsaved)| unsaved.is_empty() && !held.contains(*environment));
        whole.map(|(environment, _)| environment.clone()).collect()
    }

    /// `environment`'s backing is known to run no more, and never will: what still reads its crews'
    /// files fails now, rather than once its agent has not answered in time.
    pub(super) fn gone(&self, environment: &str) {
        self.read_from.lock().unwrap_or_else(PoisonError::into_inner).remove(environment);
    }

    /// `files`, of a vessel in `environment`, until that is [`Self::gone`].
    fn until_gone(&self, environment: &str, files: Arc<dyn VesselFiles>) -> Arc<dyn VesselFiles> {
        let mut read_from = self.read_from.lock().unwrap_or_else(PoisonError::into_inner);
        let gone = read_from.entry(environment.to_owned()).or_default().subscribe();
        Arc::new(UntilGone { files, gone })
    }

    /// `environment`'s backing is destroyed: whether its logs were saved is not asked again.
    pub(super) fn destroyed(&self, environment: &str) {
        self.gone(environment);
        self.ends().unsaved.remove(environment);
    }

    /// Whether launch `launch`'s conversation in `environment` is known to be `whole` in a store. A
    /// host's own environment is never reclaimed, so it is not noted.
    fn note(&self, environment: &str, launch: &str, whole: bool) {
        if environment.starts_with(flotilla_resources::HOST_DIRECT_NAME_PREFIX) {
            return;
        }
        let mut ends = self.ends();
        let unsaved = ends.unsaved.entry(environment.to_owned()).or_default();
        if whole {
            unsaved.remove(launch);
        } else {
            unsaved.insert(launch.to_owned());
        }
    }

    #[cfg(test)]
    pub(super) fn never_closes(&self, launch: &str) {
        self.ends().unclosed.insert(launch.to_owned());
    }

    /// Changes each time a launch's log may have come to its end.
    pub(super) fn ended(&self) -> watch::Receiver<()> {
        self.ended.subscribe()
    }

    fn ends(&self) -> std::sync::MutexGuard<'_, Ends> {
        self.ends.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the closes under way that `which` selects.
    async fn closed(&self, which: impl Fn(&Closing) -> bool) {
        let closing: Vec<_> = self
            .closing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(closing, _)| which(closing))
            .map(|(_, close)| close.clone())
            .collect();
        join_all(closing.into_iter().map(|mut close| async move { while close.changed().await.is_ok() {} })).await;
    }

    /// Ships the rest of launch `name`'s log and memory files, and closes its generation in each
    /// store, with those of the threads it left.
    fn close(self: &Arc<Self>, streams: &mut Streams, name: String) {
        let Some(stopped) = streams.shipped.remove(&name) else { return };
        let shipping = stopped.shipping.into_values().collect();
        let closing = Closing { launch: name, environment: stopped.environment };
        self.close_streams(closing, stopped.left, shipping, stopped.memory, Some(stopped.ending));
    }

    /// Closes the streams of the threads launch `name`'s session has left.
    fn close_left(self: &Arc<Self>, streams: &mut Streams, name: &str) {
        let Some(shipped) = streams.shipped.get_mut(name).filter(|shipped| !shipped.left.is_empty()) else { return };
        let left = std::mem::take(&mut shipped.left);
        let closing = Closing { launch: name.to_owned(), environment: shipped.environment.clone() };
        self.close_streams(closing, left, Vec::new(), Vec::new(), None);
    }

    /// Closes the streams of threads the launch `left`, and those of its `last` one, which hold its
    /// log's end. Closing reads the transcripts' last lines and writes the close markers: not on
    /// the caller's task. `ending` hears of a log cut short.
    fn close_streams(
        self: &Arc<Self>,
        closed: Closing,
        left: Vec<Shipping>,
        last: Vec<Shipping>,
        memory: Vec<Arc<MemoryShipping>>,
        ending_of: Option<Ending>,
    ) {
        let (ending, ended) = watch::channel(());
        let (name, environment) = (closed.launch.clone(), closed.environment.clone());
        let shipments = Arc::clone(self);
        tokio::spawn(flotilla_schema::reads::inherit(async move {
            let logs = async {
                let threads = left.len();
                if close_each(&name, left).await < threads {
                    shipments.note(&environment, &format!("{name}, a thread it left"), false);
                }
                let ends = !last.is_empty();
                let standing: Vec<_> = last.iter().map(Shipping::progress).collect();
                let closed = close_each(&name, last).await > 0;
                let standing: Vec<Progress> = standing.iter().map(|progress| progress.borrow().clone()).collect();
                let behind = standing.iter().all(|progress| progress.unshipped > 0);
                if ends {
                    // A log whose transcript was never found closes too, with nothing of it in the store.
                    shipments.note(&environment, &name, closed && standing.iter().any(|progress| progress.bytes > 0));
                }
                if closed || !ends {
                    return;
                }
                shipments.ends().unclosed.insert(name.clone());
                // No store closed it: cut short where none could read the transcript.
                let unread = |progress: &Progress| progress.failure.as_ref().is_some_and(|failure| failure.at == FailedAt::Transcript);
                if let Some(ending) = ending_of.filter(|_| standing.iter().all(unread)) {
                    let cut = ending.cut.clone();
                    // The shipping task has stopped, with the daemon.
                    let _ = cut.send(Cut {
                        launch: name.clone(),
                        ending,
                        environment,
                        behind,
                        saved: match standing.iter().any(|progress| progress.bytes > 0) {
                            true => Saved::Start(standing.iter().filter_map(|progress| progress.flushed_at).max().map(Into::into)),
                            false => Saved::Nothing,
                        },
                    });
                }
            };
            tokio::join!(logs, ship_memory(memory));
            drop(ending);
            shipments.ended.send_replace(());
        }));
        let mut closing = self.closing.lock().unwrap_or_else(PoisonError::into_inner);
        closing.retain(|(_, close)| close.has_changed().is_ok());
        closing.push((closed, ended));
    }
}

/// Closes each of launch `name`'s streams, one after another: how many closed.
async fn close_each(name: &str, shipping: Vec<Shipping>) -> usize {
    let mut closed = 0;
    for shipping in shipping {
        match shipping.close().await {
            Ok(()) => closed += 1,
            Err(error) => warn!(launch = %name, %error, "session log: the generation was not closed"),
        }
    }
    closed
}

async fn ship_memory(memory: Vec<Arc<MemoryShipping>>) {
    for memory in memory {
        memory.ship().await;
    }
}

/// A crew whose AgentSession has named its thread: what its streams are keyed by.
struct Crew {
    session: String,
    address: Address,
    convoy: String,
    role: String,
    harness: String,
    thread: ThreadId,
    memory: MemoryKey,
}

impl Crew {
    fn not_saved(&self) -> NotSaved {
        NotSaved::crew(&self.convoy, &self.role, &self.harness, self.thread.as_str())
    }
}

/// Where a crew's transcript and memory files are read from.
#[derive(Clone)]
pub(super) struct Source {
    pub(super) files: Arc<dyn VesselFiles>,
    pub(super) home: PathBuf,
    pub(super) log: &'static dyn SessionLog,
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
    /// What the vessels of running launches that recorded no harness version said of it, by launch
    /// name: such a launch is an older build's, or its harness did not answer as it started.
    versions: BTreeMap<String, Version>,
    answers: (mpsc::UnboundedSender<Answer>, mpsc::UnboundedReceiver<Answer>),
    /// The running launches on SSH hosts whose vessels are being reached, by name: reaching one waits
    /// for its agent. True where it was asked for again meanwhile, and so is to be tried again if it fails.
    reaching: BTreeMap<String, bool>,
    sources: (mpsc::UnboundedSender<Sourced>, mpsc::UnboundedReceiver<Sourced>),
    /// Each open stream's flushes as they begin and stop failing.
    flushes: (mpsc::UnboundedSender<Flushed>, mpsc::UnboundedReceiver<Flushed>),
    /// The streams whose transcripts were last unreadable, by launch name and what does not save it:
    /// a person is told of one once its vessel answers and still cannot give it.
    unread: BTreeMap<(String, By), Unread>,
    looks: (mpsc::UnboundedSender<Looked>, mpsc::UnboundedReceiver<Looked>),
    /// The stopped crews' logs whose last lines were not read, as each stops.
    cut: (mpsc::UnboundedSender<Cut>, mpsc::UnboundedReceiver<Cut>),
    /// Those whose vessels are not known to be gone, or whom a person could not be told of, as each
    /// is found so.
    untold: (mpsc::UnboundedSender<Cut>, mpsc::UnboundedReceiver<Cut>),
    /// Those looked at, and to be looked at again as crews' launches change.
    waiting_cuts: Vec<Cut>,
    /// Running crews, by launch name, whose logs neither ship nor are refused yet: while one
    /// waits, a person told before is not told it is over.
    undecided: BTreeSet<String>,
    told: Told,
    table: Arc<SessionLogTable>,
}

/// A stream of launch `launch`'s crew in `store`, whose flushes fail with `failure` or work again.
struct Flushed {
    launch: CrewLaunch,
    crew: NotSaved,
    store: String,
    failure: Option<Failure>,
}

/// A running crew whose transcript could not be read. Why is asked of its vessel: only one that
/// answers, and still cannot give the transcript, is not saved for a reason of its own.
struct Unread {
    launch: CrewLaunch,
    crew: NotSaved,
}

/// A look into an unread transcript found its vessel answering, and the read failing with `error`.
struct Looked {
    stream: (String, By),
    error: String,
}

/// What a person is told of this host's unsaved conversations, as this daemon knows it.
#[derive(Debug, PartialEq, Eq)]
enum Told {
    /// Nothing since this daemon started: one before it may have told them.
    Unknown,
    Nothing,
    /// These causes, in these words, of trouble that began at `began_at`.
    Causes {
        names: BTreeSet<String>,
        reason: String,
        began_at: chrono::DateTime<chrono::Utc>,
    },
}

/// What a running launch's vessel said of the harness version it runs.
#[derive(Debug, PartialEq, Eq)]
enum Version {
    /// Being asked, after it `refused` before or for the first time.
    Asked {
        refused: bool,
    },
    Is(String),
    /// It did not say, as a loaded host's may not in time: asked again at the next pass, or its
    /// conversation would be lost to one failure.
    Refused,
}

/// A launch's name, and its harness version or why its vessel did not say.
type Answer = (String, Result<String, String>);

/// A launch, and what [`transcript_source`] found of it.
type Sourced = (CrewLaunch, Result<Option<Source>, String>);

impl Shippers {
    /// Ships to `stores`, each named by its location, serves the `session_logs` table, and gives
    /// this host's vessel teardowns its logs to wait for.
    pub(super) fn new(state: Arc<ControllerRuntimeState>, stores: Vec<(String, Arc<dyn ObjectStore>)>, settings: Settings) -> Self {
        let table = Arc::new(SessionLogTable::default());
        state.daemon.install_memory_table(Arc::clone(&table) as Arc<dyn MemoryTable>);
        let shipments = Arc::clone(state.session_logs.get_or_init(Arc::default));
        Self {
            state,
            stores,
            settings,
            shipments,
            unopened: BTreeMap::new(),
            waiting: BTreeMap::new(),
            versions: BTreeMap::new(),
            answers: mpsc::unbounded_channel(),
            reaching: BTreeMap::new(),
            sources: mpsc::unbounded_channel(),
            flushes: mpsc::unbounded_channel(),
            unread: BTreeMap::new(),
            looks: mpsc::unbounded_channel(),
            cut: mpsc::unbounded_channel(),
            untold: mpsc::unbounded_channel(),
            waiting_cuts: Vec::new(),
            undecided: BTreeSet::new(),
            told: Told::Unknown,
            table,
        }
    }

    /// Follows this home's running crews as they are now, and looks again at the logs cut short.
    async fn follow_live(&mut self) {
        for cut in std::mem::take(&mut self.waiting_cuts) {
            self.cut_short(cut);
        }
        self.look(true).await;
    }

    /// Follows this home's running crews as they are now, with `ask` asking the vessels of those
    /// that recorded no harness version.
    async fn look(&mut self, ask: bool) {
        let reads = self.state.daemon.lifecycle_reads();
        // Store reads: off the async workers.
        let live = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            let live = crew_sessions::live_launches(reads.as_ref())?.into_iter();
            Ok::<Vec<_>, String>(live.filter(|launch| launch.is_running() && launch.is_agent()).collect())
        }))
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
        match live {
            Ok(live) => {
                self.versions.retain(|name, _| live.iter().any(|launch| launch.name() == name));
                let (mut running, mut waiting) = (Vec::new(), Vec::new());
                for launch in &live {
                    match self.running(launch, ask) {
                        Ok(launch) => running.push(launch),
                        Err(refusal) => {
                            self.refused(launch, refusal.standing);
                            waiting.push((launch.name().to_owned(), refusal.why));
                        }
                    }
                }
                self.follow(running, waiting).await;
            }
            Err(error) => warn!(%error, "this home's crews could not be read; their logs wait for the next change"),
        }
    }

    /// Running `launch`, by the version it recorded, else by what its vessel says: with `ask` it
    /// is asked where it has not said, and answers in [`Self::answered`].
    fn running(&mut self, launch: &crew_sessions::CrewLaunch, ask: bool) -> Result<CrewLaunch, Refusal> {
        let why = match CrewLaunch::of(launch) {
            Ok(read) => return Ok(read),
            Err(why) => why,
        };
        if why != NO_VERSION {
            return Err(Refusal::of(why, launch.agent(), None));
        }
        // A vessel that has not said yet may: one that refused is not saved until it does.
        let standing = |refused| if refused { Standing::NotSaved(NO_VERSION_TOLD.to_owned()) } else { Standing::Undecided };
        let environment = launch.environment();
        let refused = match self.versions.get(launch.name()) {
            Some(Version::Is(version)) => {
                return CrewLaunch::running(launch, version).map_err(|why| Refusal::of(why, launch.agent(), Some(version)))
            }
            Some(Version::Asked { refused }) => return Err(Refusal { why, standing: standing(*refused) }),
            Some(Version::Refused) => true,
            None => false,
        };
        // A harness on a host may have been updated since the crew started, and a vessel not taken up
        // yet is asked once it registers.
        let on_host = environment == self.state.host_direct_environment_name || self.state.ssh_host.contains_key(environment);
        if on_host {
            return Err(Refusal::of(why, launch.agent(), None));
        }
        let Some(agent) = launch.agent().filter(|_| ask && self.state.daemon.resolve_environment_ref(environment).is_some()) else {
            return Err(Refusal { why, standing: standing(refused) });
        };
        self.versions.insert(launch.name().to_owned(), Version::Asked { refused });
        let (state, answers, name) = (Arc::clone(&self.state), self.answers.0.clone(), launch.name().to_owned());
        let (environment, harness, home) = (environment.to_owned(), agent.adapter.clone(), agent.home.clone());
        // Not on the shipping task: a vessel slow to answer holds up no other crew's log.
        tokio::spawn(flotilla_schema::reads::inherit(async move {
            let said = vessel_harness_version(&state, &environment, &harness, home.as_deref().map(Path::new)).await;
            // The shipping task has stopped.
            let _ = answers.send((name, said));
        }));
        Err(Refusal { why, standing: standing(refused) })
    }

    /// Running `launch`'s log is refused, standing with a person as `standing` says: one whose
    /// session names no thread yet has no conversation, whatever refuses it.
    fn refused(&mut self, launch: &crew_sessions::CrewLaunch, standing: Standing) {
        let name = launch.name();
        let crew = launch.crew_id().and_then(|session| self.crew(session).ok()?.ok());
        if crew.is_some() {
            self.shipments.note(launch.environment(), name, false);
        }
        match (crew, standing) {
            (Some(crew), Standing::NotSaved(cause)) => {
                self.undecided.remove(name);
                self.shipments.unsaved.not_saved(name, crew.not_saved(), By::Launch, Cause::of(cause));
            }
            (Some(_), Standing::Undecided) => {
                self.undecided.insert(name.to_owned());
            }
            _ => {
                self.undecided.remove(name);
                self.shipments.unsaved.forget(name);
            }
        }
    }

    /// Launch `name`'s vessel answered which harness version it runs.
    async fn answered(&mut self, (name, said): Answer) {
        let Some(version) = self.versions.get_mut(&name) else { return };
        match said {
            Ok(said) => {
                *version = Version::Is(said);
                self.follow_live().await;
            }
            Err(error) => {
                if *version == (Version::Asked { refused: false }) {
                    warn!(launch = %name, %error, "session log: the harness did not say its version; asked again at the next change");
                }
                *version = Version::Refused;
                // Its crew is not saved until its vessel says: looked at now, not asked again.
                self.look(false).await;
            }
        }
    }

    /// Ships each of `running` to each store it is not yet shipped to, and closes the logs of
    /// crews no longer among them. A store a crew's stream did not open in is tried again at the
    /// next launch change, session identified, environment registered or end of its turn.
    /// `waiting` are the running launches that are not crews' yet, by name and why: each is
    /// logged once.
    pub(super) async fn follow(&mut self, running: Vec<CrewLaunch>, waiting: Vec<(String, Waiting)>) {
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
            // Closed by its vessel's teardown, or still open in no store.
            let unopened = self.unopened.keys().filter(|name| !streams.closed.contains(*name) && !streams.shipped.contains_key(*name));
            let unopened: Vec<String> = unopened.filter(|name| !running.iter().any(|launch| &launch.name == *name)).cloned().collect();
            streams.closed.retain(|name| running.iter().any(|launch| &launch.name == name));
            let mut ends = self.shipments.ends();
            ends.unclosed.extend(unopened);
            ends.running = running.iter().map(|launch| launch.name.clone()).collect();
        }
        self.shipments.ended.send_replace(());
        self.unopened.retain(|name, _| running.iter().any(|launch| &launch.name == name));
        self.table.keep_failed(|session| running.iter().any(|launch| launch.agent_session == session));
        let live = |name: &str| running.iter().any(|launch| launch.name == name) || self.waiting.contains_key(name);
        self.shipments.unsaved.retain(live);
        self.undecided.retain(|name| live(name));
        self.unread.retain(|(name, _), _| live(name));
        for launch in running {
            self.open(launch).await;
        }
        self.tell().await;
    }

    /// Tells a person of the crews here whose conversations are not being saved, in one message
    /// that says each cause and its crews as they are now, and withdraws it once none is left and
    /// none is undecided.
    async fn tell(&mut self) {
        let causes = self.shipments.unsaved.causes();
        let names: BTreeSet<String> = causes.keys().cloned().collect();
        let home = self.state.daemon.message_primitives().home().to_owned();
        let attentions = self.state.daemon.attentions();
        if names.is_empty() {
            if !self.undecided.is_empty() || self.told == Told::Nothing {
                return;
            }
            match attentions.clear(&self.state.namespace, Sender::Vessels, &Subject::Host { host: home }).await {
                Ok(()) => {
                    if matches!(self.told, Told::Causes { .. }) {
                        info!("session logs: every running crew's conversation is saved again");
                    }
                    self.told = Told::Nothing;
                }
                Err(error) => debug!(%error, "session logs: the person's message could not be withdrawn; tried again at the next change"),
            }
            return;
        }
        let reason = unsaved::reason(&self.state.daemon.home_named(&home).await, &causes);
        // The same trouble while no new cause appears: its message is reworded as crews join and
        // causes end, and one a person acknowledged stays quiet. A new cause is told afresh.
        let began_at = match &self.told {
            Told::Causes { names: told, reason: said, began_at } if names.is_subset(told) => {
                if *said == reason {
                    return;
                }
                *began_at
            }
            _ => flotilla_resources::clock::now(),
        };
        let attention = Attention::new(Fact::ConversationsUnsaved { host: home }, reason.clone(), began_at);
        match attentions.raise(&self.state.namespace, &attention).await {
            Ok(()) => {
                warn!(causes = %names.iter().cloned().collect::<Vec<_>>().join("; "), "session logs: conversations are not being saved; a person is told");
                self.told = Told::Causes { names, reason, began_at };
            }
            Err(error) => {
                warn!(%error, "session logs: conversations are not being saved, and a person could not be told; tried again at the next change")
            }
        }
    }

    /// A stream's flushes began failing, or work again.
    async fn flushed(&mut self, flushed: Flushed) {
        let Flushed { launch, crew, store, failure } = flushed;
        let by = By::Stream { store: store.clone(), thread: crew.thread.clone() };
        let name = launch.name.clone();
        let stream = (name.clone(), by.clone());
        self.unread.remove(&stream);
        // A launch that stopped has its log closed: how that went is its end's to say.
        let running = self.shipments.ends().running.contains(&name);
        let failure = failure.filter(|_| running);
        match failure {
            Some(Failure { at: FailedAt::Store, said }) => {
                self.shipments.unsaved.not_saved(&name, crew, by, Cause::store(&store, said));
            }
            Some(Failure { at: FailedAt::Transcript, .. }) => {
                // Told of before for its store, it still is: this says nothing of the store.
                let environment = launch.environment.clone();
                self.unread.insert(stream, Unread { launch, crew });
                self.look_again(Some(&environment));
            }
            None => {
                self.shipments.unsaved.saved(&name, &by);
                // One that stopped only fails no longer: that says nothing of the store.
                if running {
                    self.state.store_waits.store_answers();
                }
            }
        }
        self.tell().await;
    }

    /// Asks the vessels of the unread transcripts, those in `environment` alone when given, why:
    /// one that answers and still cannot be read is answered in [`Self::looked`].
    fn look_again(&self, environment: Option<&str>) {
        for (stream, unread) in &self.unread {
            if environment.is_some_and(|environment| unread.launch.environment != environment) {
                continue;
            }
            let (state, looks, stream, launch) = (Arc::clone(&self.state), self.looks.0.clone(), stream.clone(), unread.launch.clone());
            let Ok(thread) = ThreadId::new(&unread.crew.thread) else { continue };
            // Not on the shipping task: a vessel slow to answer holds up no other crew's log.
            tokio::spawn(flotilla_schema::reads::inherit(async move {
                if let Some(error) = unreadable(&state, &launch, thread).await {
                    // The shipping task has stopped.
                    let _ = looks.send(Looked { stream, error });
                }
            }));
        }
    }

    /// A vessel that answers cannot give a crew's transcript: its crew is not saved.
    async fn looked(&mut self, Looked { stream, error }: Looked) {
        // Read again meanwhile, or its crew is gone.
        let Some(unread) = self.unread.get(&stream) else { return };
        let (name, by) = stream;
        self.shipments.unsaved.not_saved(&name, unread.crew.clone(), by, Cause::unread(error));
        self.tell().await;
    }

    /// Looks into a log cut short, and keeps it to look at again where a person may still have to
    /// be told of it. Not on the shipping task: a provider slow to answer holds up no other crew's log.
    fn cut_short(&self, cut: Cut) {
        let (state, untold) = (Arc::clone(&self.state), self.untold.0.clone());
        tokio::spawn(flotilla_schema::reads::inherit(async move {
            if !settle_cut(&state, &cut).await {
                // The shipping task has stopped.
                let _ = untold.send(cut);
            }
        }));
    }

    /// Opens `launch`'s stream in each store it is not open in, keeping the one of a thread its
    /// session has since left until the session's next activity. A crew left with a store
    /// unopened is kept, so its turn's end tries again. The vessel of one on an SSH host is reached
    /// first, and its stream opens in [`Self::sourced`].
    async fn open(&mut self, launch: CrewLaunch) {
        self.open_from(launch, None).await;
    }

    /// [`Self::open`], with where `launch`'s transcript is read given as `source` once that was looked for.
    async fn open_from(&mut self, launch: CrewLaunch, source: Option<Result<Option<Source>, String>>) {
        let crew = match self.crew(&launch.agent_session) {
            Ok(Ok(crew)) => crew,
            Ok(Err(why)) => {
                // No thread named: no conversation yet.
                self.undecided.remove(&launch.name);
                self.shipments.unsaved.forget(&launch.name);
                return self.wait(&launch.name, why);
            }
            Err(error) => return warn!(launch = %launch.name, %error, "session log: not shipped"),
        };
        self.waiting.remove(&launch.name);
        self.shipments.unsaved.saved(&launch.name, &By::Launch);
        self.shipments.unsaved.runs(&launch.name, crew.thread.as_str());
        let missing: Vec<_> = {
            let mut streams = self.shipments.streams.lock().await;
            if streams.closed.contains(&launch.name) {
                self.unopened.remove(&launch.name);
                self.undecided.remove(&launch.name);
                self.shipments.unsaved.forget(&launch.name);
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
            self.undecided.remove(&launch.name);
            return;
        }
        let source = match source {
            Some(source) => source,
            None if self.state.ssh_host.contains_key(&launch.environment) => return self.reach(crew.session, launch),
            None => transcript_source(&self.state, &launch).await,
        };
        let source = match source {
            Ok(Some(source)) => Source { files: self.shipments.until_gone(&launch.environment, source.files), ..source },
            Ok(None) => {
                self.undecided.remove(&launch.name);
                self.shipments.note(&launch.environment, &launch.name, false);
                self.shipments.unsaved.not_saved(&launch.name, crew.not_saved(), By::Launch, Cause::of(CANNOT_FOLLOW));
                return;
            }
            Err(error) => {
                warn!(launch = %launch.name, %error, "session log: not shipped yet; tried again at the next change or turn end");
                for (store, _) in &missing {
                    self.table.failed(&crew, store, error.clone());
                }
                // A vessel taken up after its crews started has no agent yet, or one that does not
                // say yet what it can do. One whose agent stays away is told of by the watch on its link.
                self.undecided.insert(launch.name.clone());
                self.shipments.note(&launch.environment, &launch.name, false);
                self.unopened.insert(launch.name.clone(), (crew.session, launch));
                return;
            }
        };
        self.undecided.remove(&launch.name);
        let key = StreamKey::new(&crew.harness, crew.thread.clone()).expect("a harness and thread a session declared");
        let mut opened = BTreeMap::new();
        for (store, objects) in missing {
            match Stream::open(objects, key.clone(), &crew.session, self.settings.chunk_bytes).await {
                Ok(stream) => {
                    let follow =
                        VesselTranscript::new(Arc::clone(&source.files), source.home.clone(), source.log.files(), crew.thread.clone());
                    let shipping = spawn(stream, Arc::new(follow), self.settings.clone());
                    self.table.shipping(&crew, &store, shipping.progress());
                    info!(launch = %launch.name, session = %crew.session, %store, "session log: shipping");
                    self.shipments.unsaved.saved(&launch.name, &by(&store, &crew));
                    self.state.store_waits.store_answers();
                    self.watch_flushes(&launch, &crew, &store, shipping.progress());
                    opened.insert(store, shipping);
                }
                Err(error) => {
                    warn!(launch = %launch.name, %store, %error, "session log: not shipped yet; tried again at the next change or turn end");
                    self.table.failed(&crew, &store, error.to_string());
                    self.shipments.unsaved.not_saved(
                        &launch.name,
                        crew.not_saved(),
                        by(&store, &crew),
                        Cause::store(&store, error.to_string()),
                    );
                }
            }
        }
        let memory = || {
            let trees = source.log.memory();
            self.stores
                .iter()
                .filter(|_| !trees.is_empty())
                .map(|(store, objects)| {
                    Arc::new(MemoryShipping {
                        launch: launch.name.clone(),
                        store: store.clone(),
                        objects: Arc::clone(objects),
                        key: crew.memory.clone(),
                        session: crew.session.clone(),
                        source: source.clone(),
                        asked: AtomicU64::default(),
                        writer: Default::default(),
                    })
                })
                .collect()
        };
        let mut streams = self.shipments.streams.lock().await;
        let mut first = Vec::new();
        let shipped = streams.shipped.entry(launch.name.clone()).or_insert_with(|| {
            let shipped = Shipped {
                session: crew.session.clone(),
                environment: launch.environment.clone(),
                thread: crew.thread.clone(),
                shipping: BTreeMap::new(),
                left: Vec::new(),
                memory: memory(),
                ending: Ending {
                    session: crew.session.clone(),
                    convoy: crew.convoy.clone(),
                    role: crew.role.clone(),
                    cut: self.cut.0.clone(),
                },
            };
            first.clone_from(&shipped.memory);
            shipped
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
            self.shipments.note(&launch.environment, &launch.name, false);
            self.unopened.insert(launch.name.clone(), (crew.session, launch));
        } else {
            self.unopened.remove(&launch.name);
        }
        drop(streams);
        // As its launch found them, so a file its harness deletes later is known to have been there.
        // Not on the shipping task: a vessel slow to answer holds up no other crew's log.
        tokio::spawn(flotilla_schema::reads::inherit(ship_memory(first)));
    }

    /// Looks for where `launch`'s transcript is read, on an SSH host, unless that is under way: found in
    /// [`Self::sourced`].
    fn reach(&mut self, session: String, launch: CrewLaunch) {
        self.undecided.insert(launch.name.clone());
        self.shipments.note(&launch.environment, &launch.name, false);
        self.unopened.insert(launch.name.clone(), (session, launch.clone()));
        if let Some(again) = self.reaching.get_mut(&launch.name) {
            *again = true;
            return;
        }
        self.reaching.insert(launch.name.clone(), false);
        let (state, sources) = (Arc::clone(&self.state), self.sources.0.clone());
        // Not on the shipping task: a vessel slow to answer holds up no other crew's log.
        tokio::spawn(flotilla_schema::reads::inherit(async move {
            let source = transcript_source(&state, &launch).await;
            // The shipping task has stopped.
            let _ = sources.send((launch, source));
        }));
    }

    /// `launch`'s vessel on an SSH host was reached, or was not: its streams open, and ship what a turn
    /// that ended meanwhile wrote.
    async fn sourced(&mut self, launch: CrewLaunch, source: Result<Option<Source>, String>) {
        let again = self.reaching.remove(&launch.name) == Some(true);
        // It stopped meanwhile.
        if !self.unopened.contains_key(&launch.name) {
            return;
        }
        if again && source.is_err() {
            return self.open(launch).await;
        }
        let (name, session) = (launch.name.clone(), launch.agent_session.clone());
        self.open_from(launch, Some(source)).await;
        self.ship_turn(&session, |shipped| *shipped == name).await;
        self.tell().await;
    }

    /// Reports to the shipping task each time the flushes of launch `launch`'s stream in `store`
    /// begin failing, fail at something else or work again, until its shipping ends.
    fn watch_flushes(&self, launch: &CrewLaunch, crew: &Crew, store: &str, mut progress: watch::Receiver<Progress>) {
        let (flushes, launch, crew, store) = (self.flushes.0.clone(), launch.clone(), crew.not_saved(), store.to_owned());
        tokio::spawn(async move {
            let mut failing = None;
            loop {
                let failure = progress.borrow_and_update().failure.clone();
                let at = failure.as_ref().map(|failure| failure.at);
                if at != failing {
                    failing = at;
                    let flushed = Flushed { launch: launch.clone(), crew: crew.clone(), store: store.clone(), failure };
                    if flushes.send(flushed).is_err() {
                        return;
                    }
                }
                if progress.changed().await.is_err() {
                    break;
                }
            }
            // Its shipping ended: this stream fails no longer.
            if failing.is_some() {
                let _ = flushes.send(Flushed { launch, crew, store, failure: None });
            }
        });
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
                // A turn begun after a revert is written to another transcript.
                streams.shipped.get(&name).into_iter().flat_map(|shipped| shipped.shipping.values()).for_each(Shipping::acted);
            }
        }
        if matches!(activity, Activity::Idle | Activity::Interrupted | Activity::NeedsInput) {
            self.turn_ended(session).await;
        }
    }

    /// Ships every finished line of `session`'s log and its changed memory files now, first opening
    /// it in each store it did not open in before. What this returns ends once they have shipped, or
    /// failed to: their vessel may not answer, so the shipping task does not wait for it.
    pub(super) async fn turn_ended(&mut self, session: &str) -> JoinHandle<()> {
        let retried: Vec<CrewLaunch> =
            self.unopened.values().filter(|(unopened, _)| unopened == session).map(|(_, launch)| launch.clone()).collect();
        for launch in retried {
            self.open(launch).await;
        }
        let shipped = self.ship_turn(session, |_| true).await;
        self.tell().await;
        shipped
    }

    /// Ships what a turn of `session` wrote, of its launches `which` selects, in a task of its own.
    async fn ship_turn(&self, session: &str, which: impl Fn(&String) -> bool) -> JoinHandle<()> {
        let (mut flushes, mut memory) = (Vec::new(), Vec::new());
        {
            let streams = self.shipments.streams.lock().await;
            for (_, shipped) in streams.shipped.iter().filter(|(name, shipped)| shipped.session == session && which(name)) {
                flushes.extend(shipped.shipping.values().map(Shipping::flush));
                memory.extend(shipped.memory.iter().cloned());
            }
        }
        let session = session.to_owned();
        tokio::spawn(flotilla_schema::reads::inherit(async move {
            let flushed = async {
                for Failure { said, .. } in join_all(flushes).await.into_iter().filter_map(Result::err) {
                    warn!(%session, error = %said, "session log: a turn's end was not shipped");
                }
            };
            tokio::join!(flushed, ship_memory(memory));
        }))
    }

    /// Logs that launch `name` is not shipped yet, and why, unless that is what was last logged
    /// of it.
    fn wait(&mut self, name: &str, why: Waiting) {
        if self.waiting.insert(name.to_owned(), why) != Some(why) {
            info!(launch = %name, "session log: not shipped yet; {why}");
        }
    }

    /// The crew of AgentSession `session`, once it has named its thread: no thread observed, no
    /// stream key assumed.
    fn crew(&self, session: &str) -> Result<Result<Crew, Waiting>, String> {
        let session = session.to_owned();
        let Some(found) = self.state.daemon.message_primitives().sessions().get(&session)? else { return Ok(Err(SESSION_ABSENT)) };
        let Some((harness, thread)) = found.state().identity() else { return Ok(Err(NOT_IDENTIFIED)) };
        let spec = found.spec();
        let (Some(convoy), Some(role)) = (&spec.convoy, &spec.role) else { return Ok(Err(NO_CONVOY)) };
        let address = flotilla_engine_messages::session_address(&convoy.home, &convoy.name, role, &session)
            .ok_or_else(|| format!("session {session} has no address"))?;
        let memory = memory_key(harness, &convoy.name, &convoy.home, role)?;
        let (convoy, role) = (convoy.name.to_string(), role.to_string());
        Ok(Ok(Crew { session, address, convoy, role, harness: harness.to_owned(), thread: ThreadId::new(thread)?, memory }))
    }
}

/// A crew's thread's stream in `store`.
fn by(store: &str, crew: &Crew) -> By {
    By::Stream { store: store.to_owned(), thread: crew.thread.to_string() }
}

/// Where `launch`'s transcript is shipped from, or none while its vessel's agent does not follow
/// files: shipping looks again as environments register.
async fn crew_source(state: &Arc<ControllerRuntimeState>, launch: &CrewLaunch) -> Result<Option<Source>, String> {
    let agent = crew_agent(state, launch).await?;
    if agent.follows_files() != Ok(true) {
        debug!(launch = %launch.name, "session log: the vessel's agent cannot follow a file");
        return Ok(None);
    }
    Ok(Some(Source::of(launch, agent)))
}

/// Where `launch`'s transcript is read, or none where its vessel's agent can never follow a file. An
/// agent not available yet is an error: what it can do is not known.
pub(super) async fn transcript_source(state: &Arc<ControllerRuntimeState>, launch: &CrewLaunch) -> Result<Option<Source>, String> {
    let agent = crew_agent(state, launch).await?;
    Ok(agent.follows_files()?.then(|| Source::of(launch, agent)))
}

/// Tells a person, once, of a stopped crew whose vessel was lost with the end of its conversation:
/// lines no store has, or a turn it was in the middle of. False while its vessel is not known to be
/// gone, or a person could not be told.
async fn settle_cut(state: &Arc<ControllerRuntimeState>, Cut { launch, ending, environment, behind, saved }: &Cut) -> bool {
    if *environment == state.host_direct_environment_name || state.ssh_host.contains_key(environment) {
        // A host is no vessel to lose: the transcript is still there.
        return true;
    }
    let Some(gone) = super::environments::backing_gone_now(state, environment).await else { return false };
    let Ending { session, convoy, role, .. } = ending;
    let working = match state.daemon.message_primitives().sessions().get(session) {
        Ok(found) => found.is_some_and(|found| {
            let (AgentSessionState::Live { activity, .. }
            | AgentSessionState::Ended { activity, .. }
            | AgentSessionState::Retired { activity, .. }) = found.state();
            *activity == Some(Activity::Working)
        }),
        Err(error) => {
            warn!(%session, %error, "session log: whether a lost crew was at work could not be read; tried again at the next change");
            return false;
        }
    };
    if !behind && !working {
        if let (Saved::Start(_), Some(logs)) = (saved, state.session_logs.get()) {
            logs.note(environment, launch, true);
            logs.ended.send_replace(());
        }
        return true;
    }
    let fact = Fact::ConversationEndLost { convoy: convoy.clone(), role: role.clone() };
    let attention = Attention::new(fact, unsaved::end_lost(*saved, &gone), flotilla_resources::clock::now());
    match state.daemon.attentions().raise(&state.namespace, &attention).await {
        Ok(()) => {
            info!(%convoy, %role, "session log: the end of a conversation was lost with its vessel; a person is told");
            true
        }
        Err(error) => {
            warn!(%convoy, %role, %error, "session log: the end of a conversation was lost, and a person could not be told; tried again at the next change");
            false
        }
    }
}

/// Why `launch`'s transcript of `thread` cannot be read, as a vessel whose agent answers now says
/// it; none where it can be again, or the vessel does not answer or is gone, which is no fault of
/// the transcript's. A vessel found gone is judged lost here, and its crew with it.
async fn unreadable(state: &Arc<ControllerRuntimeState>, launch: &CrewLaunch, thread: ThreadId) -> Option<String> {
    let agent = match crew_agent(state, launch).await {
        Ok(agent) => agent.ready().await.map(|()| agent).map_err(String::from),
        Err(error) => Err(error),
    };
    let agent = match agent {
        Ok(agent) => agent,
        Err(silent) => {
            let gone = super::environments::backing_gone_now(state, &launch.environment).await;
            debug!(launch = %launch.name, %silent, ?gone, "session log: the transcript waits for its vessel");
            return None;
        }
    };
    let source = Source::of(launch, agent);
    let follow = VesselTranscript::new(source.files, source.home, source.log.files(), thread);
    let file = match follow.transcript().await {
        Ok(file) => file?,
        Err(error) => return Some(error.to_string()),
    };
    // Its first bytes: a listing alone does not say the file opens.
    follow.read(&file, 0, 1).await.err().map(|error| error.to_string())
}

async fn crew_agent(state: &Arc<ControllerRuntimeState>, launch: &CrewLaunch) -> Result<Arc<dyn VesselAgent>, String> {
    let access = match state.ssh_host.get(&launch.environment) {
        Some(profile) => Some(state.vessel_access(&profile, &launch.vessel).await?),
        None => None,
    };
    state.vessel_agent(&launch.environment, access.as_deref()).await
}

impl Source {
    fn of(launch: &CrewLaunch, agent: Arc<dyn VesselAgent>) -> Self {
        Self { files: Arc::new(AgentFiles(agent)), home: launch.home.clone(), log: launch.log }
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
#[derive(HeapBytes)]
struct Listed {
    session: String,
    address: Address,
    harness: String,
    thread: String,
    #[heap(with = progress_bytes)]
    progress: Result<watch::Receiver<Progress>, String>,
}

/// The channel holds the progress. An error the shipper puts there comes and goes unseen here, so
/// it is not counted.
fn progress_bytes(progress: &Result<watch::Receiver<Progress>, String>) -> usize {
    match progress {
        Ok(_) => size_of::<Progress>(),
        Err(error) => error.heap_bytes(),
    }
}

/// The streams this host ships, by session address and store, from its memory: a daemon
/// restart starts it empty. A stream leaves once its shipping ends, and one that did not open once
/// its session no longer runs.
pub(super) struct SessionLogTable {
    streams: Mutex<Tree<(String, String), Listed>>,
    changes: watch::Sender<u64>,
    held: Arc<Figure>,
}

impl Default for SessionLogTable {
    fn default() -> Self {
        Self { streams: Mutex::default(), changes: watch::Sender::default(), held: Figure::new("session logs") }
    }
}

impl SessionLogTable {
    fn put(&self, crew: &Crew, store: &str, progress: Result<watch::Receiver<Progress>, String>) {
        let listed = Listed {
            session: crew.session.clone(),
            address: crew.address.clone(),
            harness: crew.harness.clone(),
            thread: crew.thread.to_string(),
            progress,
        };
        self.change(|streams| drop(streams.insert((crew.address.to_string(), store.to_owned()), listed)));
    }

    fn change(&self, change: impl FnOnce(&mut Tree<(String, String), Listed>)) {
        {
            let mut streams = self.streams.lock().unwrap_or_else(PoisonError::into_inner);
            change(&mut streams);
            self.held.set(streams.heap_bytes(), streams.len());
        }
        self.changes.send_modify(|changes| *changes += 1);
    }

    /// Lets go of the streams that did not open whose session `runs` no more.
    fn keep_failed(&self, runs: impl Fn(&str) -> bool) {
        let over: Vec<_> = {
            let streams = self.streams.lock().unwrap_or_else(PoisonError::into_inner);
            let over = streams.iter().filter(|(_, listed)| listed.progress.is_err() && !runs(&listed.session));
            over.map(|(key, _)| key.clone()).collect()
        };
        if !over.is_empty() {
            self.change(|streams| over.iter().for_each(|key| drop(streams.remove(key))));
        }
    }

    fn failed(&self, crew: &Crew, store: &str, error: String) {
        self.put(crew, store, Err(error));
    }

    /// Lists a stream being shipped, and changes with its progress until its shipping ends. The
    /// session may have another thread's stream listed in its place by then.
    fn shipping(self: &Arc<Self>, crew: &Crew, store: &str, mut progress: watch::Receiver<Progress>) {
        self.put(crew, store, Ok(progress.clone()));
        let (table, key) = (Arc::downgrade(self), (crew.address.to_string(), store.to_owned()));
        tokio::spawn(async move {
            while progress.changed().await.is_ok() {
                let Some(table) = table.upgrade() else { return };
                table.changes.send_modify(|changes| *changes += 1);
            }
            let Some(table) = table.upgrade() else { return };
            table.change(|streams| {
                let shown = streams.get(&key).and_then(|listed| listed.progress.as_ref().ok());
                if shown.is_some_and(|shown| shown.same_channel(&progress)) {
                    streams.remove(&key);
                }
            });
        });
    }
}

impl MemoryTable for SessionLogTable {
    fn description(&self) -> TableSet {
        let mut set = <SessionLogs as Describe>::table_set();
        set.tables[0].declare_subject(Some(AddressKind::Session.token()), "address");
        set.tables[0].described.extend([
            Described::Titled {
                title: "Transcript copies",
                holds: "The copies kept of each agent session's transcript, and how far each has got.",
            },
            Described::Link { table: "agent_session", fields: &[("address", "address")] },
        ]);
        set
    }

    fn rows(&self) -> Result<(Vec<Row>, u64), String> {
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
                        Ok(progress) => progress.failure.as_ref().map(|failure| failure.said.clone()),
                        Err(error) => Some((*error).clone()),
                    },
                    closed: shipped.is_some_and(|progress| progress.closed),
                }
            })
            .collect();
        Ok((RowWriter::rows(SESSION_LOGS, &rows).remove(SESSION_LOGS).unwrap_or_default(), sequence))
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

const SESSION_LOGS: &str = "session_logs";

fn listed(entry: DirEntry) -> Entry {
    let kind = match entry.kind {
        EntryKind::File => ListedKind::File,
        EntryKind::Directory => ListedKind::Directory,
        EntryKind::Symlink | EntryKind::Other => ListedKind::Other,
    };
    Entry { name: entry.name, kind, size: entry.size, modified_ns: entry.modified_ns }
}

/// A vessel's files as its agent lists, reads and follows them.
pub(super) struct AgentFiles(pub(super) Arc<dyn VesselAgent>);

#[async_trait]
impl VesselFiles for AgentFiles {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Entry>>> {
        let entries = self.0.list_dir(path).await.map_err(io::Error::other)?;
        Ok(entries.map(|entries| entries.into_iter().map(listed).collect()))
    }

    async fn entry(&self, path: &Path) -> io::Result<Option<Entry>> {
        Ok(self.0.entry(path).await.map_err(io::Error::other)?.map(listed))
    }

    async fn read_range(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        self.0.read_range(path, offset, len).await.map_err(io::Error::other)
    }

    async fn follow(&self, path: &Path, offset: u64) -> io::Result<Followed> {
        Ok(self.0.follow_file(path, offset).await.map_err(io::Error::other)?)
    }

    async fn read(&self, path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
        self.0.read(path, limit).await.map_err(io::Error::other)
    }
}

/// A vessel's files while its environment is not known to be gone: see [`Shipments::gone`].
struct UntilGone {
    files: Arc<dyn VesselFiles>,
    gone: watch::Receiver<()>,
}

impl UntilGone {
    async fn unless_gone<T>(&self, answer: impl Future<Output = io::Result<T>>) -> io::Result<T> {
        let mut gone = self.gone.clone();
        tokio::select! {
            biased;
            _ = async { while gone.changed().await.is_ok() {} } => Err(io::Error::other("the vessel is gone")),
            answer = answer => answer,
        }
    }
}

#[async_trait]
impl VesselFiles for UntilGone {
    async fn list(&self, path: &Path) -> io::Result<Option<Vec<Entry>>> {
        self.unless_gone(self.files.list(path)).await
    }

    async fn entry(&self, path: &Path) -> io::Result<Option<Entry>> {
        self.unless_gone(self.files.entry(path)).await
    }

    async fn read_range(&self, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        self.unless_gone(self.files.read_range(path, offset, len)).await
    }

    async fn follow(&self, path: &Path, offset: u64) -> io::Result<Followed> {
        self.unless_gone(self.files.follow(path, offset)).await
    }

    async fn read(&self, path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
        self.unless_gone(self.files.read(path, limit)).await
    }
}

/// How much of a thread's shipped log one read returns.
const PAGE_BYTES: usize = 1 << 20;
/// How much of a live transcript's end the last turns are read from.
const LIVE_TAIL_BYTES: u64 = 1 << 20;

/// An identified AgentSession, by its seat: what a thread's log is found by.
struct SeatThread {
    session: String,
    convoy: String,
    role: String,
    harness: String,
    thread: String,
    /// When the views first held the session: a seat's newest is its last.
    arrival: i64,
}

/// Reads the session logs shipped to this host's fleet stores, and a seat's last turns from its
/// live thread or its shipped log (#4960, #4971). The answer page and the `session-log` queries
/// read through it.
pub(super) struct SessionLogReader {
    /// Weak: the daemon holds its reader, and the runtime's state holds the daemon.
    state: std::sync::Weak<ControllerRuntimeState>,
    stores: Vec<(String, Arc<dyn ObjectStore>)>,
}

/// The seat of `session` and the thread it ran, where it is a crew's and names both.
fn seat_thread(
    session: &flotilla_schema::read::Record<
        flotilla_state_machines::machines::agent_session::AgentSessionSpec,
        impl flotilla_schema::read::HeldRecord,
    >,
) -> Result<Option<SeatThread>, flotilla_schema::ReadError> {
    use flotilla_state_machines::machines::agent_session::{AgentSessionSpec, AgentSessionState};
    let (Some(convoy), Some(role)) = (session.get(AgentSessionSpec::CONVOY)?, session.get(AgentSessionSpec::ROLE)?) else {
        return Ok(None);
    };
    let harness = session.datum(AgentSessionSpec::STATE, AgentSessionState::HARNESS)?;
    let thread = session.datum(AgentSessionSpec::STATE, AgentSessionState::THREAD_ID)?;
    Ok(harness.zip(thread).map(|(harness, thread)| SeatThread {
        session: session.name().to_owned(),
        convoy: convoy.name.to_owned(),
        role: role.to_owned(),
        harness: harness.to_owned(),
        thread: thread.to_owned(),
        arrival: 0,
    }))
}

impl SessionLogReader {
    pub(super) fn new(state: &Arc<ControllerRuntimeState>, stores: Vec<(String, Arc<dyn ObjectStore>)>) -> Self {
        Self { state: Arc::downgrade(state), stores }
    }

    fn state(&self) -> Result<Arc<ControllerRuntimeState>, String> {
        self.state.upgrade().ok_or_else(|| "the daemon's runtime has stopped".to_owned())
    }

    /// Every identified AgentSession at every home this host holds, its seat named.
    async fn seat_threads(&self) -> Result<Vec<SeatThread>, String> {
        use flotilla_schema::{read::EngineRead, Kind, ReadError};
        use flotilla_state_machines::{
            machines::agent_session::{AgentSession, AgentSessionSpec},
            Resource,
        };
        let daemon = Arc::clone(&self.state()?.daemon);
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            let read = daemon.views().read().map_err(|error| error.to_string())?;
            let mut seats = Vec::new();
            let in_place = read.in_place();
            for home in read.homes() {
                for session in in_place.every_at::<AgentSessionSpec>(home).map_err(|error| error.to_string())? {
                    let session = session.map_err(|error| error.to_string())?;
                    match seat_thread(&session) {
                        Ok(seat) => {
                            let arrival = read.arrival(<Resource<AgentSession> as Kind>::CODE, session.name(), home).unwrap_or_default();
                            seats.extend(seat.map(|seat| SeatThread { arrival, ..seat }));
                        }
                        // One that does not read names no seat.
                        Err(ReadError::Unreadable { .. }) => {}
                        Err(error) => return Err(error.to_string()),
                    }
                }
            }
            Ok::<_, String>(seats)
        }))
        .await
        .map_err(|error| error.to_string())?
    }

    fn no_store(&self) -> Result<(), String> {
        match self.stores.is_empty() {
            true => Err("this host ships no session logs: it has no [[blob_stores]]".to_owned()),
            false => Ok(()),
        }
    }
}

pub(super) fn stream_key(harness: &str, thread: &str) -> Result<StreamKey, String> {
    StreamKey::new(harness, ThreadId::new(thread)?)
}

fn listing(summary: StreamSummary, seat: Option<&SeatThread>) -> SessionLogListing {
    SessionLogListing {
        harness: summary.key.harness().to_owned(),
        thread: summary.key.thread().to_string(),
        convoy: seat.map(|seat| seat.convoy.clone()),
        role: seat.map(|seat| seat.role.clone()),
        generations: summary.generations,
        first: summary.first,
        last: summary.last,
        closed: summary.closed,
    }
}

impl SessionLogReader {
    /// The threads the stores hold; with `convoy`, only those its sessions ran.
    async fn streams(&self, convoy: Option<&str>) -> Result<Vec<SessionLogListing>, String> {
        let seats = self.seat_threads().await?;
        let seat_of = |key: &StreamKey| {
            seats
                .iter()
                .filter(|seat| seat.harness == key.harness() && seat.thread == key.thread().as_str())
                .max_by_key(|seat| seat.arrival)
        };
        // A stream each store holds, the first store's where several do.
        let mut found: BTreeMap<StreamKey, StreamSummary> = BTreeMap::new();
        match convoy {
            Some(convoy) => {
                let keys: BTreeSet<StreamKey> = seats
                    .iter()
                    .filter(|seat| seat.convoy == convoy)
                    .filter_map(|seat| stream_key(&seat.harness, &seat.thread).ok())
                    .collect();
                for key in keys {
                    for (_, store) in &self.stores {
                        if let Some(summary) =
                            flotilla_session_log_shipper::summary(store.as_ref(), &key).await.map_err(|error| error.to_string())?
                        {
                            found.insert(key, summary);
                            break;
                        }
                    }
                }
            }
            None => {
                for (_, store) in &self.stores {
                    for summary in flotilla_session_log_shipper::list(store.as_ref()).await.map_err(|error| error.to_string())? {
                        found.entry(summary.key.clone()).or_insert(summary);
                    }
                }
            }
        }
        Ok(found
            .into_values()
            .map(|summary| {
                let seat = seat_of(&summary.key);
                listing(summary, seat)
            })
            .collect())
    }
}

#[async_trait]
impl SessionLogReads for SessionLogReader {
    async fn list(&self, convoy: Option<&str>) -> Result<(Vec<SessionLogListing>, Vec<SessionLogUnsaved>), String> {
        self.no_store()?;
        let unsaved = self.state()?.session_logs.get().map(|logs| logs.unsaved.shown(convoy)).unwrap_or_default();
        match self.streams(convoy).await {
            Ok(streams) => Ok((streams, unsaved)),
            // A store that cannot be read is often why they are not saved: the reasons are the answer.
            Err(error) if !unsaved.is_empty() => {
                warn!(%error, "session logs: the stores could not be listed; only the crews not being saved are");
                Ok((Vec::new(), unsaved))
            }
            Err(error) => Err(error),
        }
    }

    async fn read(&self, harness: &str, thread: &str, from: Option<&str>, convoy: Option<&str>) -> Result<SessionLogPage, String> {
        self.no_store()?;
        let key = stream_key(harness, thread)?;
        if let Some(convoy) = convoy {
            let seats = self.seat_threads().await?;
            if !seats.iter().any(|seat| seat.convoy == convoy && seat.harness == harness && seat.thread == thread) {
                return Err(format!("{harness}:{thread} is not a thread of convoy {convoy}'s sessions"));
            }
        }
        let from: Cursor = from.map(str::parse).transpose()?.unwrap_or_default();
        for (_, store) in &self.stores {
            match read_page(store.as_ref(), &key, from, PAGE_BYTES).await {
                Ok(page) => {
                    return Ok(SessionLogPage {
                        harness: harness.to_owned(),
                        thread: thread.to_owned(),
                        from: from.to_string(),
                        next: page.next.to_string(),
                        more: page.more,
                        parts: page
                            .parts
                            .into_iter()
                            .map(|part| SessionLogPart {
                                generation: part.generation,
                                launch: part.launch,
                                file: part.file,
                                offset: part.offset,
                                text: String::from_utf8_lossy(&part.bytes).into_owned(),
                                closed: part.closed,
                            })
                            .collect(),
                    })
                }
                Err(ReadError::Missing { .. }) => continue,
                Err(error) => return Err(error.to_string()),
            }
        }
        Err(format!("no fleet store holds a session log for {harness}:{thread}"))
    }

    async fn recent_turns(&self, convoy: &str, role: &str, count: usize) -> Result<Option<RecentTurns>, String> {
        let seats = self.seat_threads().await?;
        let Some(seat) = seats.into_iter().filter(|seat| seat.convoy == convoy && seat.role == role).max_by_key(|seat| seat.arrival) else {
            return Ok(None);
        };
        let (turns, live) = match self.live_turns(&seat).await {
            Ok(Some(turns)) => (turns, true),
            Ok(None) => (self.shipped_turns(&seat).await?, false),
            Err(error) => {
                debug!(session = %seat.session, %error, "a live thread could not be read; reading its shipped log");
                (self.shipped_turns(&seat).await?, false)
            }
        };
        let skip = turns.len().saturating_sub(count);
        let turns = turns
            .into_iter()
            .skip(skip)
            .map(|turn| RecentTurn { speaker: turn.speaker.as_str().to_owned(), text: turn.text, at: turn.at })
            .collect();
        Ok(Some(RecentTurns { harness: seat.harness, thread: seat.thread, live, turns }))
    }
}

impl SessionLogReader {
    /// The turns at the end of the seat's transcript, read through its vessel's agent while its
    /// crew runs on this host; none where it does not, or its vessel's agent cannot follow a file.
    async fn live_turns(&self, seat: &SeatThread) -> Result<Option<Vec<flotilla_agent_connector::Turn>>, String> {
        let state = self.state()?;
        let reads = state.daemon.lifecycle_reads();
        let session = seat.session.clone();
        let launch = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            let running = crew_sessions::live_launches(reads.as_ref())?
                .into_iter()
                .find(|launch| launch.is_running() && launch.is_agent() && launch.crew_id() == Some(session.as_str()));
            Ok::<_, String>(running.and_then(|launch| CrewLaunch::of(&launch).ok()))
        }))
        .await
        .map_err(|error| error.to_string())??;
        let Some(launch) = launch else { return Ok(None) };
        let Some(source) = crew_source(&state, &launch).await? else { return Ok(None) };
        let follow = VesselTranscript::new(source.files, source.home, source.log.files(), ThreadId::new(seat.thread.as_str())?);
        let Some(file) = follow.transcript().await.map_err(|error| error.to_string())? else { return Ok(Some(Vec::new())) };
        let offset = file.len.saturating_sub(LIVE_TAIL_BYTES);
        let mut bytes = follow.read(&file, offset, (file.len - offset) as usize).await.map_err(|error| error.to_string())?;
        if offset > 0 {
            // Read from inside a line: its rest is not a line.
            let cut = bytes.iter().position(|byte| *byte == b'\n').map_or(bytes.len(), |newline| newline + 1);
            bytes.drain(..cut);
        }
        Ok(Some(source.log.turns(&bytes)))
    }

    /// The turns of the seat's thread as the first fleet store holding its log has it, read as
    /// its harness's newest recorded version writes them.
    async fn shipped_turns(&self, seat: &SeatThread) -> Result<Vec<flotilla_agent_connector::Turn>, String> {
        let log = flotilla_protocol::agent_choice::session_logs(&seat.harness)
            .map(|logs| logs.latest())
            .ok_or_else(|| format!("harness {} declares no session log", seat.harness))?;
        let key = stream_key(&seat.harness, &seat.thread)?;
        for (_, store) in &self.stores {
            match flotilla_session_log_shipper::read(store.as_ref(), &key).await {
                Ok(generations) if generations.is_empty() => continue,
                Ok(generations) => {
                    let bytes: Vec<u8> = generations.into_iter().flat_map(|generation| generation.bytes).collect();
                    return Ok(log.turns(&bytes));
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod held_tests {
    use super::*;

    // Behaviour: a stream's row takes back what it gave when it is replaced, whatever the shipper
    // reported through its progress meanwhile.
    #[test]
    fn a_row_replaced_after_an_error_counts_the_same() {
        let (told, progress) = watch::channel(Progress::default());
        let listed = |progress| Listed {
            session: "a-session".into(),
            address: "convoy:one".parse().expect("an address"),
            harness: "claude".into(),
            thread: "a-thread".into(),
            progress,
        };
        let key = || ("one".to_owned(), "store".to_owned());
        let mut streams = Tree::default();
        streams.insert(key(), listed(Ok(progress)));
        let held = streams.heap_bytes();
        let said = "the store refused the chunk".repeat(20);
        told.send_modify(|progress| progress.failure = Some(Failure { at: FailedAt::Store, said }));
        let (_told_again, reopened) = watch::channel(Progress::default());
        streams.insert(key(), listed(Ok(reopened)));
        assert_eq!(streams.heap_bytes(), held);
    }

    // Behaviour: a stream is listed until its shipping ends, unless its session's next thread took its
    // place, and one that did not open until its session is over. Nothing is held of either after.
    #[tokio::test]
    async fn a_stream_leaves_the_table_as_its_shipping_ends() {
        let crew = |session: &str, thread: &str| Crew {
            session: session.into(),
            address: format!("convoy:one/role:{session}").parse().expect("an address"),
            convoy: "one".into(),
            role: "coder".into(),
            harness: "claude-code".into(),
            thread: ThreadId::new(thread).expect("a thread"),
            memory: memory_key("claude-code", "one", "home", "coder").expect("a key"),
        };
        let table = Arc::new(SessionLogTable::default());
        let mut changes = table.changes.subscribe();
        let threads = || table.streams.lock().expect("streams").values().map(|listed| listed.thread.clone()).collect::<Vec<_>>();
        let (first, progress) = watch::channel(Progress::default());
        table.shipping(&crew("a", "first"), "store", progress);
        let (second, progress) = watch::channel(Progress::default());
        table.shipping(&crew("a", "second"), "store", progress);
        table.failed(&crew("b", "third"), "store", "no agent".into());
        changes.mark_unchanged();
        drop(first);
        changes.changed().await.expect("the first thread's shipping ended");
        assert_eq!(threads(), ["second", "third"]);
        drop(second);
        changes.changed().await.expect("the second thread's shipping ended");
        assert_eq!(threads(), ["third"]);
        table.keep_failed(|session| session == "b");
        assert_eq!(threads(), ["third"]);
        table.keep_failed(|_| false);
        assert!(threads().is_empty());
    }
}
