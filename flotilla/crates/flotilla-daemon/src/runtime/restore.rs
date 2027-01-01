//! Rebuilds a crew's harness home from the fleet's stores before its harness starts (#4960), so
//! its conversation carries on wherever it is launched: the thread it resumes, whole and checked
//! against its hash chain, and the newest version of each of its memory files.
//!
//! Nothing is read until the crew's launch aboard its last vessel, at whichever home, has ended and
//! closed its log ([`predecessor_ended`]).
//!
//! A launch where the crew last ran finds its home as its harness left it, which nothing newer
//! replaces: nothing is read back. Anywhere else what the home already holds, from an older
//! launch there or storage mounted into it, only saves a write.
//!
//! A store that does not answer says nothing of what it holds: the launch waits for it and says so,
//! however long that takes, and goes on once it answers (#6196). A thread the stores answer they do not
//! hold whole is not resumed. The launch starts a new one, and a person is told why.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::Duration,
};

use flotilla_agent::adapter::ResumedThread;
use flotilla_agent_connector::{log_set, LogRole, MemoryKey, PromptFate, PromptRecord, SessionLog, ShapeId, StreamKey, ThreadId};
use flotilla_engine_messages::{CrewSeat, EarlierThread};
use flotilla_environment::environment::VesselAgent;
use flotilla_protocol::agent_choice;
use flotilla_provider_runtime::ChannelLabel;
use flotilla_provisioning::engine::terminal_actuator::LaunchFailure;
use flotilla_resources::{
    attentions::{Attention, Fact},
    crew_sessions,
    lifecycle_reads::LifecycleReads,
    vessel_records::VesselRecord,
};
use flotilla_schema::reads::carry;
use flotilla_session_log_shipper::{newest_memory, restore_set, summary, ByteSource, MemoryFile, NotRestored, Restored, VesselTranscript};
use flotilla_state_machines::machines::convoy::ConvoyId;
use futures::StreamExt;
use object_store::ObjectStore;
use tokio::time::timeout;
use tracing::{info, warn};

use super::typed_prompt::Reading;
use super::{
    session_lineage,
    session_logs::{memory_key, AgentFiles, CrewLaunch, Stores, Waiting, CLOSE_BOUND},
    state::ControllerRuntimeState,
};

/// The mode of a file written back: a harness's own, for its user alone.
const FILE_MODE: u32 = 0o600;

/// How long a launch waits for its crew's last one to end: that one's home may itself take
/// [`CLOSE_BOUND`] to close its log.
const PREDECESSOR_BOUND: Duration = CLOSE_BOUND.saturating_mul(2);

/// A crew's launch about to start its harness.
pub(super) struct Launching<'a> {
    /// The launch's name, which its AgentSession has too.
    pub launch: &'a str,
    pub vessel: &'a str,
    pub role: &'a str,
    pub environment: &'a str,
    pub harness: &'a str,
    pub shape: &'a str,
    /// The harness version it runs, where its placement observed one.
    pub version: Option<&'a str>,
    /// The harness home it runs with.
    pub home: Option<&'a str>,
    /// Its brief, as it is before what each launch adds to it: the same for every launch given the
    /// same work.
    pub brief: &'a str,
    /// What a thread that holds `brief` is told in its place.
    pub notice: String,
}

/// What a launch starts its harness with, its home rebuilt.
#[derive(Debug, Default)]
pub(super) struct Rebuilt {
    /// The thread to continue, in the home whole; none starts a new one.
    pub resume: Option<ResumedThread>,
    /// The home was seen to hold that thread's conversation, or may hold it: a resume that fails has
    /// not lost it.
    pub saved: bool,
    /// The project directory the thread is in, for a harness that keeps threads per project.
    pub thread_project: Option<String>,
    /// The project directory the newest of the memory files is in.
    pub memory_project: Option<String>,
    /// What a person is told once the launch has started, where its conversation could not be had back.
    pub anew: Option<Attention>,
    /// The conversation the launch carries on; none for a crew whose vessel is not held here.
    pub conversation: Option<MemoryKey>,
}

impl Rebuilt {
    /// The project directory a harness that names a new one for each launch is to use: the
    /// thread's, or for a new thread the memory's, which it would not otherwise read.
    pub fn project(&self) -> Option<String> {
        if self.resume.is_some() { &self.thread_project } else { &self.memory_project }.clone()
    }
}

/// Logs why `launch` starts a new thread although its crew left one.
pub(super) fn log_fresh_thread(launch: &str, harness: &str, conversation: Option<&MemoryKey>, reason: &str) {
    let conversation = conversation.map(|key| tracing::field::display(key.conversation()));
    warn!(%launch, conversation, %harness, %reason, "the launch starts a new thread, not its crew's earlier one");
}

/// The crew's earlier launches of one harness, as this one finds them.
#[derive(Debug)]
struct Earlier {
    thread: EarlierThread,
    /// Its newest launch, where this home holds it.
    last: Option<LastLaunch>,
}

/// The crew's newest earlier launch.
#[derive(Debug)]
struct LastLaunch {
    /// The environment it ran in, which has the home it left when it is this home's.
    environment: Option<String>,
    /// Why the shipper shipped nothing of it, where its record says it could not.
    unshipped: Option<Waiting>,
}

/// Rebuilds `launching`'s harness home through its vessel's `agent`. It fails a launch only to have it
/// wait for a store that does not answer: a crew whose thread or memory cannot be had back at all
/// starts without it, and a person is told of a lost thread.
pub(super) async fn rebuild_home(
    state: &ControllerRuntimeState,
    launching: &Launching<'_>,
    agent: Arc<dyn VesselAgent>,
) -> Result<Rebuilt, LaunchFailure> {
    let rebuilt = rebuild(state, launching, agent).await.map_err(|Unanswered(said)| {
        let message = format!("its saved conversation cannot be read, and it waits for the store: {said}");
        state.store_waits.wait(launching.launch, message)
    })?;
    state.store_waits.over(launching.launch);
    Ok(rebuilt)
}

/// A fleet store did not answer: which, and what was met.
#[derive(Debug)]
struct Unanswered(String);

impl Unanswered {
    fn of(store: &str, error: impl std::fmt::Display) -> Self {
        Self(format!("{store}: {error}"))
    }
}

/// Why a thread is not in the home whole.
#[derive(Debug)]
enum Unrestored {
    Unanswered(Unanswered),
    /// It cannot be had back.
    Lost(String),
}

impl From<String> for Unrestored {
    fn from(reason: String) -> Self {
        Self::Lost(reason)
    }
}

impl From<&str> for Unrestored {
    fn from(reason: &str) -> Self {
        Self::Lost(reason.to_owned())
    }
}

impl From<Unanswered> for Unrestored {
    fn from(unanswered: Unanswered) -> Self {
        Self::Unanswered(unanswered)
    }
}

async fn rebuild(state: &ControllerRuntimeState, launching: &Launching<'_>, agent: Arc<dyn VesselAgent>) -> Result<Rebuilt, Unanswered> {
    let (launch, harness) = (launching.launch, launching.harness);
    let resumes = agent_choice::launcher(harness).is_some_and(|launcher| launcher.resumes(&ShapeId::new(launching.shape)));
    let mut rebuilt = Rebuilt::default();
    let ended = match timeout(PREDECESSOR_BOUND, predecessor_ended(state, launching)).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            warn!(%launch, %error, "the crew's last launch could not be followed; the end of its conversation may be missing");
            false
        }
        Err(_) => {
            warn!(%launch, "the crew's last launch did not end and close its session log in time; the end of its conversation may be missing");
            false
        }
    };
    let (carried, earlier) = match find_earlier(state, launching).await {
        Ok(found) => found,
        Err(error) => (None, Err(error)),
    };
    let (conversation, convoy) = carried.unzip();
    let new_thread = |reason: String| log_fresh_thread(launch, harness, conversation.as_ref(), &reason);
    let none = Stores::new();
    let last_ran_in = earlier.as_ref().ok().and_then(|earlier| earlier.as_ref()?.last.as_ref()?.environment.as_deref());
    let mut home = Home {
        launch,
        harness,
        // A log whose version is not recorded is read as the newest recorded writes it.
        log: agent_choice::session_logs(harness)
            .map(|logs| launching.version.and_then(|version| logs.session_log(version)).unwrap_or_else(|| logs.latest())),
        path: launching.home.map(Path::new),
        agent,
        stores: state.session_log_stores.get().unwrap_or(&none),
        in_place: last_ran_in == Some(launching.environment),
        ended,
    };
    let mut lost = None;
    let found = match earlier {
        Ok(Some(earlier)) => {
            let thread = home.settled(state, &earlier).await;
            Some((earlier, thread))
        }
        Ok(None) => None,
        Err(error) => {
            if resumes {
                new_thread(format!("the crew's earlier thread could not be read: {error}"));
            }
            None
        }
    };
    // Before the thread: a home that has the thread is taken for the one the crew left whole.
    if let Some(conversation) = &conversation {
        let (project, unanswered) = home.restore_memory(conversation).await;
        rebuilt.memory_project = project;
        match unanswered {
            // What the crew writes without them would stand for them from then on.
            Some(unanswered) if found.is_some() && !home.in_place => return Err(unanswered),
            Some(Unanswered(error)) => warn!(%launch, %error, "the crew's memory files could not be read"),
            None => {}
        }
    }
    if let Some((earlier, thread)) = found.filter(|_| resumes) {
        let resumed = match thread {
            Ok((thread, project)) => home.resumable(earlier, thread, project).await,
            Err(reason) => Err(reason.into()),
        };
        match resumed {
            Ok((mut resumed, project)) => {
                match home.was_given(&resumed.thread, launching.brief).await {
                    Ok(true) => resumed.notice = Some(launching.notice.clone()),
                    Ok(false) => info!(%launch, thread = %resumed.thread, "the thread does not hold the launch's brief, and is given it"),
                    Err(error) => {
                        info!(%launch, thread = %resumed.thread, %error, "whether the thread holds the launch's brief is not known, so it is given it")
                    }
                }
                // Looked for or written just now. A harness that declares no log is not known to keep one.
                rebuilt.saved = home.log.is_some();
                (rebuilt.resume, rebuilt.thread_project) = (Some(resumed), project);
            }
            Err(Unrestored::Unanswered(unanswered)) => return Err(unanswered),
            Err(Unrestored::Lost(reason)) => lost = Some(reason),
        }
    }
    if let Some(reason) = lost {
        // A host with no fleet store saves none, nor does a harness that declares no log: each launch
        // away from the last starts anew there.
        if let (Some(convoy), Some(_), false) = (convoy, home.log, home.stores.is_empty()) {
            let fact = Fact::ConversationStartedAnew { convoy, role: launching.role.to_owned() };
            rebuilt.anew = Some(Attention::new(fact, format!("{reason}."), flotilla_resources::clock::now()));
        }
        new_thread(reason);
    }
    rebuilt.conversation = conversation;
    Ok(rebuilt)
}

/// Tells a person that `launch`, which has started, is on a new conversation, where `anew` says so: a try
/// that fails may be followed by one that has the old one back. One who cannot be told now is not told
/// later: the daemon's log has it.
pub(super) async fn tell_anew(state: &ControllerRuntimeState, launch: &str, anew: Option<Attention>) {
    let Some(attention) = anew else { return };
    if let Err(error) = state.daemon.attentions().raise(&state.namespace, &attention).await {
        warn!(%launch, %error, "a person could not be told that the launch started a new thread");
    }
}

/// Waits until the crew's newest AgentSession aboard an earlier vessel launch, wherever it ran, has
/// ended: its home ends it once its harness has, and its log is closed.
async fn predecessor_ended(state: &ControllerRuntimeState, launching: &Launching<'_>) -> Result<(), String> {
    let messages = state.daemon.message_primitives();
    let here = messages.home().to_owned();
    let (reads, following) = (state.daemon.lifecycle_reads(), state.daemon.lifecycle_reads());
    let sessions = following.agent_sessions()?;
    let mut changes = sessions.changes()?;
    let (vessel, role) = (launching.vessel.to_owned(), launching.role.to_owned());
    // Store reads: off the async workers.
    let newest = tokio::task::spawn_blocking(carry(move || {
        let vessels = reads.vessels()?;
        let Some(own) = vessels.get(&vessel, None)? else { return Ok(None) };
        let requested = |vessel: &VesselRecord| (vessel.requested_at, vessel.launch_number(), vessel.home.clone());
        let work = vessels
            .of_convoy(&own.convoy)?
            .into_iter()
            .filter(|other| (&other.convoy_home, &other.launch_of) == (&own.convoy_home, &own.launch_of));
        let earlier: BTreeSet<_> = work.filter(|other| requested(other) < requested(&own)).map(|other| (other.name, other.home)).collect();
        messages.newest_session(&ConvoyId::new(own.convoy.as_str(), own.convoy_home.as_str()), &role, &earlier)
    }));
    let Some((name, home)) = newest.await.map_err(|error| error.to_string())?? else { return Ok::<_, String>(()) };
    let origin = (home != here).then_some(home.as_str());
    let mut told = false;
    while sessions.read(&name, origin)?.is_some_and(|session| session.reading.ended.is_none()) {
        if !std::mem::replace(&mut told, true) {
            info!(launch = %launching.launch, predecessor = %name, %home, "the launch waits for its crew's last one to end and close its log");
        }
        changes.next().await.ok_or("the AgentSessions are no longer followed")?;
    }
    Ok(())
}

/// What [`find_earlier`] finds.
type Found = (Option<(MemoryKey, String)>, Result<Option<Earlier>, String>);

/// The key of the memory of the conversation `launching` carries on with its convoy's name, and the
/// crew's newest earlier launch of its harness, at this home or another, or why that cannot be read. The
/// key is absent for a crew whose vessel is not held here.
async fn find_earlier(state: &ControllerRuntimeState, launching: &Launching<'_>) -> Result<Found, String> {
    let messages = state.daemon.message_primitives();
    let reads = state.daemon.lifecycle_reads();
    let owned = |text: &str| text.to_owned();
    let (launch, vessel, role, harness) =
        (owned(launching.launch), owned(launching.vessel), owned(launching.role), owned(launching.harness));
    // Store reads: off the async workers.
    let found = tokio::task::spawn_blocking(carry(move || {
        let lineage = session_lineage(&*reads, &launch, &vessel);
        let Some(vessel) = reads.vessels()?.get(&vessel, None)? else {
            let thread = messages.sessions().earlier_thread_in(&lineage, &launch, &harness)?;
            return Ok((None, Ok(thread.map(|thread| Earlier { thread, last: None }))));
        };
        let convoy = ConvoyId::new(vessel.convoy.as_str(), vessel.convoy_home.as_str());
        let seat = CrewSeat { convoy: &convoy, role: &role, vessels: &vessel.launch_of };
        let earlier = messages.earlier_thread(seat, &lineage, &launch, &harness).and_then(|thread| {
            let Some(thread) = thread else { return Ok(None) };
            Ok(Some(Earlier { last: last_launch(&*reads, messages.home(), &thread)?, thread }))
        });
        Ok((Some((memory_key(&harness, &convoy.name, &convoy.home, &role)?, vessel.convoy.to_string())), earlier))
    }));
    found.await.map_err(|error| error.to_string())?
}

/// The record of the thread's newest launch, as this home, `home`, holds it.
fn last_launch(reads: &dyn LifecycleReads, home: &str, thread: &EarlierThread) -> Result<Option<LastLaunch>, String> {
    let (name, at) = (thread.last_run_by.as_str(), thread.last_run_at.as_str());
    // An environment's name is its own home's.
    let here = |environment: String| (at == home).then_some(environment);
    let launch = crew_sessions::launch(reads, name, Some(at))?;
    Ok(launch.map(|launch| LastLaunch { environment: here(launch.environment().to_owned()), unshipped: CrewLaunch::of(&launch).err() }))
}

/// The harness home being rebuilt, and where from.
struct Home<'a> {
    launch: &'a str,
    harness: &'a str,
    log: Option<&'static dyn SessionLog>,
    path: Option<&'a Path>,
    agent: Arc<dyn VesselAgent>,
    stores: &'a Stores,
    /// The crew's newest earlier launch ran in this environment, and left its home here.
    in_place: bool,
    /// The crew's last launch was seen to end; one that was not is already warned of, and waited
    /// for no longer.
    ended: bool,
}

impl Home<'_> {
    /// The crew's `earlier` thread, once what its launches ship is in the stores, with the project
    /// directory it is in where the home is the one the crew left.
    async fn settled(&mut self, state: &ControllerRuntimeState, earlier: &Earlier) -> Result<(ThreadId, Option<String>), String> {
        let thread = ThreadId::new(earlier.thread.thread.clone())?;
        let project = self.look(&thread).await;
        let restores = self.ended && !self.in_place && !self.stores.is_empty();
        if let Some(logs) = state.session_logs.get().filter(|_| restores) {
            // An earlier launch aboard this same vessel is not one [`predecessor_ended`] waits for:
            // what it still ships is the end of what this one restores.
            if timeout(CLOSE_BOUND, logs.settle(&earlier.thread.last_run_by)).await.is_err() {
                warn!(launch = %self.launch, "the crew's earlier session log did not close in time; what the store holds of it is restored");
            }
        }
        Ok((thread, project))
    }

    /// The crew's earlier `thread`, in the home whole, with the project directory it is in, `project`
    /// in the home the crew left; an error says why where it cannot be.
    async fn resumable(
        &self,
        Earlier { thread: earlier, last }: Earlier,
        thread: ThreadId,
        mut project: Option<String>,
    ) -> Result<(ResumedThread, Option<String>), Unrestored> {
        if !self.in_place {
            let harness = self.harness;
            // What the stores hold is whole as far as it goes, but not the conversation.
            let unshipped = last.and_then(|last| last.unshipped).filter(|_| !self.stores.is_empty());
            if let Some(why) = unshipped {
                if !self.shipped_by(&earlier.last_run_by, &thread).await? {
                    let reason = format!("{harness}:{thread} could not be restored: its last launch's log was not shipped, as {why}");
                    return Err(Unrestored::Lost(reason));
                }
            }
            project = self.restore_thread(&thread, &earlier.last_run_by).await.map_err(|unrestored| match unrestored {
                Unrestored::Lost(reason) => Unrestored::Lost(format!("{harness}:{thread} could not be restored: {reason}")),
                unanswered => unanswered,
            })?;
        }
        info!(launch = %self.launch, harness = %self.harness, %thread, started_by = %earlier.started_by, in_place = self.in_place, "the launch continues its crew's earlier thread");
        Ok((ResumedThread { thread, started_by: earlier.started_by, notice: None }, project))
    }

    fn project(&self, path: &str) -> Option<String> {
        self.log?.project(path).map(str::to_owned)
    }

    /// Looks whether a home the crew last ran in is still the one it left, and returns the project
    /// directory `thread` is in there.
    async fn look(&mut self, thread: &ThreadId) -> Option<String> {
        if !self.in_place || self.log.is_none() {
            return None;
        }
        match self.transcript(thread).await {
            Ok(Some(path)) => return self.project(&path),
            // It is no longer the one the crew left, unless it holds its sessions.
            Ok(None) => self.in_place = self.unlogged().await,
            // It cannot be looked at: the harness finds it as it always has.
            Err(error) => {
                info!(launch = %self.launch, %error, "the home the crew last ran in cannot be looked at; it is taken as it is")
            }
        }
        None
    }

    /// Whether the home holds its harness's sessions, though no log of them. Shim
    /// `opencode-unlogged-home`: an OpenCode crew started by a build before #6072 has none until it resumes.
    async fn unlogged(&self) -> bool {
        let Some((home, sessions)) = self.path.zip(self.log.and_then(|log| log.sessions())) else { return false };
        matches!(self.agent.stat(&home.join(sessions)).await, Ok(Some(_)))
    }

    /// `thread`'s transcript as the home holds it; none where it holds none.
    async fn transcript(&self, thread: &ThreadId) -> Result<Option<String>, String> {
        let (Some(path), Some(log)) = (self.path, self.log) else { return Err("the launch names no harness home".into()) };
        if self.agent.follows_files() != Ok(true) {
            return Err("the vessel's agent lists no files".into());
        }
        if self.agent.stat(path).await?.is_none() {
            return Ok(None);
        }
        let follow = VesselTranscript::new(Arc::new(AgentFiles(Arc::clone(&self.agent))), path, log.files(), thread.clone());
        Ok(follow.transcript().await.map_err(|error| error.to_string())?.map(|file| file.path))
    }

    /// Whether `thread`, as its transcript in the home records it, was given the whole of `brief` in a
    /// prompt its harness took up. A brief too long for a prompt is read from its file, which no
    /// transcript is taken to show.
    async fn was_given(&self, thread: &ThreadId, brief: &str) -> Result<bool, String> {
        let (Some(path), Some(log)) = (self.path, self.log) else { return Err("the launch names no harness home".into()) };
        if self.agent.follows_files() != Ok(true) {
            return Err("the vessel's agent lists no files".into());
        }
        let follow = VesselTranscript::new(Arc::new(AgentFiles(Arc::clone(&self.agent))), path, log.files(), thread.clone());
        let file = follow.transcript().await.map_err(|error| error.to_string())?.ok_or("the home has no transcript of it")?;
        let (mut reading, mut held) = (Reading::default(), false);
        let holds = |prompt: PromptRecord| matches!(prompt.fate, PromptFate::TakenUp { .. }) && prompt.holds(brief);
        while !held && reading.read_on(&follow, &file, log, &mut |prompt| held |= holds(prompt)).await? {}
        Ok(held)
    }

    /// Puts what a resume of `thread`, which launch `last` ran last, needs in the home, and returns the
    /// project directory it is in; an error says why the thread cannot be had whole.
    async fn restore_thread(&self, thread: &ThreadId, last: &str) -> Result<Option<String>, Unrestored> {
        let log = self.log.ok_or_else(|| format!("{} declares no session log to restore it from", self.harness))?;
        let path = self.path.ok_or("the launch names no harness home to restore it to")?;
        let Some(files) = self.stored(thread, log, last).await? else {
            // Never shipped, so what the home has of it, if anything, is all there is.
            return match self.transcript(thread).await? {
                Some(transcript) => Ok(self.project(&transcript)),
                None if self.stores.is_empty() => Err("this host has no fleet store to restore it from".into()),
                None => Err("no fleet store holds its session log".into()),
            };
        };
        let transcripts = log_set(log.files(), thread, &files.keys().cloned().collect::<Vec<_>>());
        let project = transcripts.iter().find(|(_, role)| *role == LogRole::Transcript).and_then(|(path, _)| self.project(path));
        for (file, bytes) in files {
            let at = path.join(&file);
            // A home that has all the store has, and perhaps lines written since, is ahead of it.
            if !self.holds(&at, |held| held.starts_with(&bytes)).await {
                self.agent.write(&at, bytes, FILE_MODE).await.map_err(|error| format!("{file} was not written back: {error}"))?;
            }
        }
        Ok(project)
    }

    /// `thread`'s restore set, from the store that holds the most of it; none where none holds
    /// any. A store that does not hold it whole is passed over for one that does. One that does not
    /// answer may hold more than the others: it is done without only where another holds all that launch
    /// `last`, the thread's last, wrote.
    async fn stored(&self, thread: &ThreadId, log: &dyn SessionLog, last: &str) -> Result<Option<Restored>, Unrestored> {
        let (mut fullest, mut broken): (Option<(usize, &dyn ObjectStore, Restored)>, _) = (None, None);
        let mut unanswered = None;
        for (location, store) in self.stores {
            match restore_set(store.as_ref(), self.harness, thread, log).await {
                Ok(Some(files)) => {
                    let size = files.values().map(Vec::len).sum();
                    if fullest.as_ref().is_none_or(|(held, ..)| size > *held) {
                        fullest = Some((size, store.as_ref(), files));
                    }
                }
                Ok(None) => {}
                Err(NotRestored::Unanswered(error)) => {
                    info!(launch = %self.launch, store = %location, %thread, %error, "a fleet store does not answer what it holds of the thread");
                    unanswered = unanswered.or(Some(Unanswered::of(location, error)));
                }
                Err(NotRestored::Damaged(reason)) => {
                    warn!(launch = %self.launch, store = %location, %thread, %reason, "a fleet store does not hold the thread whole");
                    broken = broken.or(Some(reason));
                }
            }
        }
        match (fullest, broken) {
            (Some((_, store, files)), _) => {
                let closed = self.closed(store, thread, last).await;
                if let Some(unanswered) = unanswered.filter(|_| closed != Some(true)) {
                    return Err(unanswered.into());
                }
                if self.ended && closed == Some(false) {
                    warn!(launch = %self.launch, %thread, "the crew's earlier session log was never closed; the end of its conversation may be missing");
                }
                Ok(Some(files))
            }
            (None, broken) => match (unanswered, broken) {
                (Some(unanswered), _) => Err(unanswered.into()),
                (None, Some(reason)) => Err(Unrestored::Lost(reason)),
                (None, None) => Ok(None),
            },
        }
    }

    /// Whether `store` holds the end of `thread`'s log: its newest generation is launch `last`'s, and
    /// closed. None where the store does not say.
    async fn closed(&self, store: &dyn ObjectStore, thread: &ThreadId, last: &str) -> Option<bool> {
        let key = StreamKey::new(self.harness, thread.clone()).ok()?;
        let held = summary(store, &key).await.ok()?;
        Some(held.is_some_and(|held| held.closed && held.launch == last))
    }

    /// Whether a store's newest part of `thread`'s log is `launch`'s: the shipper may have learnt from
    /// its vessel what its record lacks.
    async fn shipped_by(&self, launch: &str, thread: &ThreadId) -> Result<bool, Unanswered> {
        let Ok(key) = StreamKey::new(self.harness, thread.clone()) else { return Ok(false) };
        let mut unanswered = None;
        for (location, store) in self.stores {
            match summary(store.as_ref(), &key).await {
                Ok(Some(summary)) if summary.launch == launch => return Ok(true),
                Err(error) if error.is_unanswered() => unanswered = unanswered.or(Some(Unanswered::of(location, error))),
                Ok(_) | Err(_) => {}
            }
        }
        unanswered.map_or(Ok(false), Err)
    }

    /// Whether the file at `path` reads back as one `wanted` accepts.
    async fn holds(&self, path: &Path, wanted: impl Fn(&[u8]) -> bool) -> bool {
        match self.agent.stat(path).await {
            Ok(Some(_)) => matches!(self.agent.read(path, u64::MAX).await, Ok(Some(held)) if wanted(&held)),
            _ => false,
        }
    }

    /// Puts the newest version of each of the conversation's memory files in the home, unless it
    /// is the one the crew left them in, and returns the project directory the newest is in. A
    /// file that cannot be had back is logged, and keeps no other from coming back. Where a store does
    /// not answer, what the others hold comes back, and it says so too.
    async fn restore_memory(&self, key: &MemoryKey) -> (Option<String>, Option<Unanswered>) {
        let (Some(path), Some(log)) = (self.path, self.log) else { return (None, None) };
        if log.memory().is_empty() {
            return (None, None);
        }
        // Each file's newest version in any store: versions are numbered in each store alone.
        let mut newest = BTreeMap::<String, MemoryFile>::new();
        let mut unanswered = None;
        for (location, store) in self.stores {
            let files = match newest_memory(store.as_ref(), key).await {
                Ok(files) => files,
                // Only a listing that is not answered fails them all.
                Err(error) => {
                    unanswered = unanswered.or(Some(Unanswered::of(location, error)));
                    continue;
                }
            };
            for (file, found) in files {
                match found {
                    Ok(found) if !log.memory().iter().any(|tree| tree.holds(&file)) => {
                        info!(launch = %self.launch, %file, version = found.version, "not a memory file of this harness version: not restored");
                    }
                    Ok(found) => {
                        if newest.get(&file).is_none_or(|held| found.written > held.written) {
                            newest.insert(file, found);
                        }
                    }
                    Err(error) if error.is_unanswered() => unanswered = unanswered.or(Some(Unanswered::of(location, error))),
                    Err(error) => warn!(launch = %self.launch, store = %location, %error, "a memory file does not read back"),
                }
            }
        }
        let kept = newest.iter().filter(|(_, file)| file.bytes.is_some());
        let project = kept.filter_map(|(path, file)| Some((file.written, self.project(path)?))).max().map(|(_, project)| project);
        if self.in_place {
            return (project, unanswered);
        }
        let mut restored = 0;
        for (file, MemoryFile { bytes, .. }) in newest {
            let at = path.join(&file);
            let put = match bytes {
                Some(bytes) if self.holds(&at, |held| held == bytes).await => continue,
                Some(bytes) => self.agent.write(&at, bytes, FILE_MODE).await.map_err(String::from),
                None if !self.holds(&at, |_| true).await => continue,
                // Its harness deleted it after this home last had it.
                None => self.remove(&at).await,
            };
            match put {
                Ok(()) => restored += 1,
                Err(error) => warn!(launch = %self.launch, %file, %error, "a memory file was not restored"),
            }
        }
        if unanswered.is_none() {
            info!(launch = %self.launch, files = restored, "the crew's memory files are restored");
        }
        (project, unanswered)
    }

    async fn remove(&self, path: &Path) -> Result<(), String> {
        let path = path.to_string_lossy();
        self.agent.commands().run("rm", &["-f", "--", &path], Path::new("/"), &ChannelLabel::Default).await.map(drop)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use flotilla_environment::environment::host_direct::HostVesselAgent;
    use flotilla_provider_runtime::ProcessCommandRunner;

    use super::*;

    // Behaviour (#6072): a crew whose home has its sessions and no log, as a build before the log left
    // it, is resumed where it is; a home that has neither is not the one its crew left.
    #[tokio::test]
    async fn a_home_with_its_sessions_and_no_log_is_still_the_crews() {
        let home = tempfile::tempdir().expect("a home");
        let stores = Stores::new();
        let thread = ThreadId::new("ses_d3de30274ffeXyZ").expect("a thread id");
        let in_place = async || {
            let mut looked = Home {
                launch: "a-launch",
                harness: "opencode",
                log: agent_choice::session_logs("opencode").map(|logs| logs.latest()),
                path: Some(home.path()),
                agent: Arc::new(HostVesselAgent::new(Arc::new(ProcessCommandRunner))),
                stores: &stores,
                in_place: true,
                ended: true,
            };
            looked.look(&thread).await;
            looked.in_place
        };
        assert!(!in_place().await, "an empty home");
        let data = home.path().join("data/opencode");
        std::fs::create_dir_all(&data).expect("its directory");
        std::fs::write(data.join("opencode.db"), "").expect("its sessions");
        assert!(in_place().await, "its sessions");
    }
}
