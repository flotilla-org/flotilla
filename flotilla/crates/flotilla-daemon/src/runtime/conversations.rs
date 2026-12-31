//! Agent sessions' conversations as a Fearnought view reads them: a crew's transcript, translated
//! by its harness's connector as it is read, from its vessel while the crew runs here, else from
//! its shipped log.
//!
//! A transcript is opened from its end: read backwards until it holds enough, then translated
//! forwards. A viewer's stream does the work: it reads the vessel's file, or the log, only as its
//! events are taken, and dropping it ends the read. The session's record says when it has ended,
//! which is once its log is whole.
//!
//! A crew that runs in Fearnought is [passed on](super::passed_on) from its vessel's server while it
//! runs, and is read from its harness's transcript, which is shipped as a terminal's is, once it has ended.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    path::PathBuf,
    sync::{Arc, LazyLock},
};

use async_trait::async_trait;
use conversation_events::{Capabilities, Event, Hello, Page, RunError, Snapshot, StateSnapshot, CONTRACT, STATUS, STATUS_IDLE};
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_agent::adapter::crew_brief_path;
use flotilla_agent_connector::{Conversation, Start, ThreadId, Translate};
use flotilla_core::{
    conversations::{Conversations, Unserved, Watched, UNKNOWN_SESSION},
    in_process::InProcessDaemon,
};
use flotilla_engine_store::{follow::Followed as Change, watch::EngineWatch};
use flotilla_resources::{crew_sessions, feeder_records::FeederRecord, lifecycle_reads::TerminalsOnly, outside_session, TerminalBrief};
use flotilla_schema::{reads::carry, Kind};
use flotilla_session_log_shipper::{ByteSource, Followed, Shipped, SourceFile, VesselFiles, VesselTranscript};
use flotilla_state_machines::{machines::agent_session::AgentSession, Resource};
use futures::{future::pending, stream, stream::BoxStream, Stream, StreamExt};
use rigging_alloc::held::{Claim, Figure};
use tokio::task::spawn_blocking;
use tracing::info;

use super::{
    delivered::{self, Delivered},
    fearnought::server_socket,
    passed_on,
    session_logs::{stream_key, transcript_source, CrewLaunch, Stores},
    state::ControllerRuntimeState,
};

/// How many items a stream opens with.
const SNAPSHOT_ITEMS: u32 = 50;
/// The first read from a transcript's end; each further one doubles what has been read.
const FIRST_READ: u64 = 256 * 1024;
/// Past this much read, an opening makes do with the items it has, and a stream further behind
/// opens anew rather than going on.
const READ_ENOUGH: u64 = 8 * 1024 * 1024;

/// How much room for an unfinished line a followed conversation keeps between lines.
const LINE_KEPT: usize = 4 * 1024;

/// The number an event had at its crew's server, and what it is passed on as.
type Passed = Result<(u64, Vec<Event>), String>;

type Sessions = Resource<AgentSession>;

#[derive(Clone)]
pub(super) struct Reader {
    /// Weak: the daemon holds its reader, and the runtime's state holds the daemon.
    state: std::sync::Weak<ControllerRuntimeState>,
    stores: Stores,
}

/// A session whose conversation can be read here.
#[derive(Clone)]
struct Seat {
    name: String,
    /// The crew as a person knows it: its role, and its convoy's title or name.
    crew: String,
    home: String,
    harness: String,
    thread: ThreadId,
    ended: bool,
    launch: Option<crew_sessions::CrewLaunch>,
    brief: Option<TerminalBrief>,
    conversation: &'static dyn Conversation,
}

/// A session as it is read: from its transcript, or while it runs in Fearnought, from there.
enum Told {
    Transcript(Box<Seat>),
    Fearnought(Box<Fed>),
}

/// A running session whose conversation its vessel's Fearnought server has.
struct Fed {
    name: String,
    home: String,
    thread: String,
    feeder: FeederRecord,
}

/// Where a crew's transcript is followed in its vessel.
struct Live {
    source: VesselTranscript,
    files: Arc<dyn VesselFiles>,
    home: PathBuf,
}

/// How a transcript's last line stands to the conversation's end.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    /// More is to come, or was asked for only so far.
    Open,
    Whole,
    /// The session has ended, and what it wrote after this may be lost.
    Cut,
}

impl End {
    /// The events that end `reading`, whose last line ends at `at`.
    fn events(self, seat: &Seat, reading: &mut dyn Translate, at: u64) -> Vec<Event> {
        match self {
            Self::Open => Vec::new(),
            Self::Whole => reading.end(at),
            Self::Cut => {
                let (thread_id, seq) = (seat.thread.to_string(), seat.conversation.seq_at(at));
                let mut events = reading.flush();
                // Idle first, on the seq before: no line's event has it, so a reader is never past one it has not had.
                events.push(Event::StateSnapshot(StateSnapshot {
                    thread_id: thread_id.clone(),
                    seq: seq - 1,
                    key: Some(STATUS.to_owned()),
                    media_type: None,
                    snapshot: STATUS_IDLE.into(),
                }));
                events.push(Event::RunError(RunError {
                    thread_id,
                    seq,
                    message: "The end of this conversation was not saved. What followed may be missing.".into(),
                    code: Some("log_not_closed".into()),
                    resets_at: None,
                }));
                events
            }
        }
    }
}

/// What a reader that had events up to `after` is sent of a conversation nothing was kept of.
fn lost(seat: &Seat, after: u64) -> Watched {
    let conversation = seat.conversation;
    let at = conversation.byte_of(after);
    // The least seq of a line is where a conversation cut short says so: it has been told.
    let told = conversation.seq_at(at) == after;
    let events = if told { Vec::new() } else { End::Cut.events(seat, translate(seat).as_mut(), at + 1) };
    Watched { hello: hello(seat, None), more_at: None, events: stream::iter(events.into_iter().map(Ok)).boxed() }
}

/// A finished conversation's transcript.
struct Finished {
    source: Box<dyn ByteSource>,
    file: SourceFile,
    end: End,
    /// The home whose vessel may hold the rest.
    more_at: Option<String>,
}

impl Reader {
    pub(super) fn new(state: &Arc<ControllerRuntimeState>, stores: Stores) -> Self {
        Self { state: Arc::downgrade(state), stores }
    }

    fn state(&self) -> Result<Arc<ControllerRuntimeState>, Unserved> {
        self.state.upgrade().ok_or_else(|| Unserved::Unavailable("This host is stopping. Try again in a moment.".into()))
    }

    /// The session at `address`, read from its transcript.
    async fn seat(&self, address: &Address) -> Result<Seat, Unserved> {
        match self.told(address).await? {
            Told::Transcript(seat) => Ok(*seat),
            Told::Fearnought(fed) => Err(unread(format!("{} runs in Fearnought now", fed.name))),
        }
    }

    async fn told(&self, address: &Address) -> Result<Told, Unserved> {
        let daemon = Arc::clone(&self.state()?.daemon);
        let address = address.clone();
        spawn_blocking(carry(move || {
            let read = daemon.views().read().map_err(unread)?;
            told(&daemon, &read, &address)
        }))
        .await
        .map_err(unread)?
    }

    /// The transcript of `seat`, whose crew runs here, in its vessel.
    async fn live(&self, seat: &Seat) -> Result<Live, Unserved> {
        let state = self.state()?;
        let launch = seat.launch.as_ref().ok_or_else(|| unread(format!("{}'s launch is not held here", seat.name)))?;
        let launch = CrewLaunch::as_latest(launch).map_err(|why| unread(format!("{}: {why}", seat.name)))?;
        let source = transcript_source(&state, &launch).await.map_err(unread)?;
        let source = source.ok_or_else(|| Unserved::Unreadable(format!("{} runs where its conversation cannot be read.", seat.crew)))?;
        let follow = VesselTranscript::new(Arc::clone(&source.files), source.home.clone(), source.log.files(), seat.thread.clone());
        Ok(Live { source: follow, files: source.files, home: source.home })
    }

    /// The transcript of `seat` as its launch left it in a store: one that closed it, else the one
    /// that holds most.
    async fn shipped(&self, seat: &Seat) -> Result<Option<Shipped>, String> {
        let key = stream_key(&seat.harness, seat.thread.as_str())?;
        let mut failed = None;
        let mut found: Option<Shipped> = None;
        for (store, objects) in &self.stores {
            match Shipped::open(Arc::clone(objects), &key, &seat.name).await {
                Ok(Some(shipped)) if shipped.closed() => return Ok(Some(shipped)),
                Ok(Some(shipped)) => {
                    if found.as_ref().is_none_or(|found| found.file().len < shipped.file().len) {
                        found = Some(shipped);
                    }
                }
                Ok(None) => {}
                Err(error) => failed = Some(format!("{store}: {error}")),
            }
        }
        match (found, failed) {
            (None, Some(failed)) => Err(failed),
            (found, _) => Ok(found),
        }
    }

    /// The transcript of `seat` once its session has ended: its shipped log where that was closed,
    /// else its vessel's file, else what was shipped of it.
    async fn finished(&self, seat: &Seat) -> Result<Finished, Unserved> {
        let shipped = self.shipped(seat).await;
        let of = |shipped: Shipped, end, more_at| Finished { file: shipped.file().clone(), source: Box::new(shipped), end, more_at };
        let shipped = match shipped {
            Ok(Some(shipped)) if shipped.closed() => return Ok(of(shipped, End::Whole, None)),
            shipped => shipped,
        };
        if seat.home != self.home()? {
            return match shipped {
                Ok(Some(shipped)) => Ok(of(shipped, End::Cut, Some(seat.home.clone()))),
                _ => Err(Unserved::At(seat.home.clone())),
            };
        }
        // Once a later launch has carried the thread on, the file no longer says where this one ended.
        if !matches!(&shipped, Ok(Some(shipped)) if !shipped.newest()) {
            let live = self.live(seat).await.ok();
            let file = match &live {
                Some(live) => live.source.transcript().await.ok().flatten(),
                None => None,
            };
            let holds = |file: &SourceFile| match &shipped {
                Ok(Some(shipped)) => file.path == shipped.file().path && file.len >= shipped.file().len,
                _ => true,
            };
            if let (Some(live), Some(file)) = (live, file.filter(holds)) {
                return Ok(Finished { source: Box::new(live.source), file, end: End::Whole, more_at: None });
            }
        }
        match shipped {
            Ok(Some(shipped)) => Ok(of(shipped, End::Cut, None)),
            Ok(None) => Err(Unserved::NotSaved(format!("{} has ended, and its conversation was not saved.", seat.crew))),
            // A store that failed may answer later; one that holds nothing will not.
            Err(error) => Err(unread(format!("{}'s shipped log: {error}", seat.name))),
        }
    }

    /// Where the server that has `fed`'s conversation is reached, at the home the crew runs at.
    async fn server(&self, fed: &Fed) -> Result<PathBuf, Unserved> {
        if fed.home != self.home()? {
            return Err(Unserved::At(fed.home.clone()));
        }
        server_socket(&self.state()?, &fed.feeder.environment, &fed.feeder.vessel).await.map_err(unread)
    }

    async fn passed_on(&self, address: &Address, fed: Fed, watch: EngineWatch, after: Option<u64>) -> Result<Watched, Unserved> {
        let socket = self.server(&fed).await?;
        let (hello, read, events) = passed_on::watch(&socket, &fed.thread, &fed.feeder.brief, after).await.map_err(unread)?;
        let feed = Feed {
            reader: self.clone(),
            address: address.clone(),
            fed,
            socket,
            watch,
            events: Some(events.boxed()),
            read,
            settled: None,
            last: None,
        };
        Ok(Watched { hello, more_at: None, events: feed.events().boxed() })
    }

    /// `events`, each delivered Message's sender named with its convoy where that is another.
    async fn named(&self, mut events: Vec<Event>) -> Vec<Event> {
        let convoys: BTreeSet<String> = events.iter().filter_map(delivered::other_convoy).collect();
        let Some(state) = self.state.upgrade().filter(|_| !convoys.is_empty()) else { return events };
        let called = move || -> BTreeMap<String, String> {
            let called = |convoy: String| Some((state.daemon.convoy_caption(&convoy).ok()??, convoy));
            convoys.into_iter().filter_map(called).map(|(called, convoy)| (convoy, called)).collect()
        };
        let called = spawn_blocking(carry(called)).await.unwrap_or_default();
        for event in &mut events {
            if let Some(called) = delivered::other_convoy(event).and_then(|convoy| called.get(&convoy)) {
                delivered::name_convoy(event, called);
            }
        }
        events
    }

    fn home(&self) -> Result<String, Unserved> {
        Ok(self.state()?.daemon.message_primitives().home().to_owned())
    }

    /// The transcript of `seat` while its session lives, at its own home.
    async fn running(&self, seat: &Seat) -> Result<(Live, SourceFile), Unserved> {
        if seat.home != self.home()? {
            return Err(Unserved::At(seat.home.clone()));
        }
        let live = self.live(seat).await?;
        let file = live.source.transcript().await.map_err(unread)?;
        let file = file.ok_or_else(|| Unserved::NotStarted(format!("{} has not started its conversation yet.", seat.crew)))?;
        Ok((live, file))
    }
}

/// A read that failed, and may not again: why goes in the log.
fn unread(error: impl std::fmt::Display) -> Unserved {
    info!(%error, "a conversation could not be read");
    Unserved::Unavailable("This conversation could not be read just now. Try again in a moment.".into())
}

/// The crew at `address`: its role, and its convoy as its card names it.
fn crew_at(daemon: &InProcessDaemon, address: &Address) -> String {
    let (Some(convoy), Some(role)) = (address.get(AddressKind::Convoy), address.get(AddressKind::Role)) else { return "This crew".into() };
    let called = daemon.convoy_caption(convoy).unwrap_or_else(|error| {
        info!(%convoy, %error, "a convoy's name could not be read");
        None
    });
    called.map_or_else(|| format!("The {role}"), |called| format!("The {role} of \"{called}\""))
}

/// The session at `address`, as the views hold it.
fn told(daemon: &InProcessDaemon, read: &flotilla_engine_store::views::ViewRead, address: &Address) -> Result<Told, Unserved> {
    if outside_session(address).is_some() {
        return Err(Unserved::Unsupported("This session was not started by flotilla, and its conversation is not served.".into()));
    }
    let unknown = || Unserved::UnknownSession(UNKNOWN_SESSION.into());
    if address.kind() != AddressKind::Session {
        return Err(unknown());
    }
    let name = address.name();
    let crew = crew_at(daemon, address);
    let held = read.named::<Sessions>(name).map_err(unread)?;
    let named = held.found.into_iter().filter(|session| {
        let spec = session.value.spec();
        let (Some(convoy), Some(role)) = (&spec.convoy, &spec.role) else { return false };
        flotilla_engine_messages::session_address(&convoy.home, &convoy.name, role, name).as_ref() == Some(address)
    });
    // Launch numbers are a home's own: a crew that moved may have one of the same name at each.
    let session = named.max_by_key(|session| (session.value.state().end_reason().is_none(), session.arrival));
    let Some(session) = session else {
        return Err(match held.unreadable.first() {
            Some(why) => {
                info!(session = %name, ?why, "a conversation's session record is unreadable");
                Unserved::Unreadable(format!("{crew} was recorded by a version of flotilla that this host cannot read."))
            }
            None => unknown(),
        });
    };
    let launches = crew_sessions::launches_named(daemon.lifecycle_reads().as_ref(), name).map_err(unread)?;
    let launch = launches.into_iter().find(|launch| launch.crew_id() == Some(name) && launch.home() == &*session.home);
    let unsupported = |of: &str| Unserved::Unsupported(format!("{crew} runs in {of}, whose conversations are not served yet."));
    let state = session.value.state();
    let ended = state.end_reason().is_some();
    let feeder = launch.as_ref().and_then(|launch| launch.feeder()).filter(|_| !ended);
    if let (Some(feeder), Some((_, thread))) = (feeder, state.identity()) {
        let (home, thread) = (session.home.to_string(), thread.to_owned());
        return Ok(Told::Fearnought(Box::new(Fed { name: name.to_owned(), home, thread, feeder: feeder.clone() })));
    }
    let ran = launch.as_ref().and_then(|launch| launch.agent()).map(|agent| agent.adapter.as_str());
    let harness = state.identity().map(|(harness, _)| harness).or(ran);
    let conversation = match harness {
        // What it runs is said once it has a conversation: Fearnought serves any.
        Some(harness) if feeder.is_none() => {
            let logs = flotilla_protocol::agent_choice::session_logs(harness);
            Some(logs.and_then(|logs| logs.latest().conversation()).ok_or_else(|| unsupported(harness))?)
        }
        _ => None,
    };
    let (Some((harness, thread)), Some(conversation)) = (state.identity(), conversation) else {
        return Err(Unserved::NotStarted(match ended {
            true => format!("{crew} ended before it started a conversation."),
            false => format!("{crew} has not started its conversation yet."),
        }));
    };
    let brief = match launch.as_ref().map(|launch| (launch.feeder(), launch.terminal())) {
        Some((Some(feeder), _)) => Some(feeder.brief.clone()),
        Some((None, Some(terminal))) => {
            let reads = daemon.lifecycle_reads();
            let terminals = reads.terminals(TerminalsOnly::LAUNCH).map_err(unread)?;
            terminals.start(&terminal.name, Some(&terminal.home)).map_err(unread)?.and_then(|start| start.brief)
        }
        _ => None,
    };
    // A crew whose launch no longer holds its brief is told by where the brief was kept.
    let brief = brief.or_else(|| {
        let path = crew_brief_path(launch.as_ref()?.role());
        Some(TerminalBrief { path, content: String::new(), artifact_digest: None, copies: Vec::new() })
    });
    Ok(Told::Transcript(Box::new(Seat {
        name: name.to_owned(),
        crew,
        home: session.home.to_string(),
        harness: harness.to_owned(),
        thread: ThreadId::new(thread).map_err(unread)?,
        ended,
        launch,
        brief,
        conversation,
    })))
}

#[async_trait]
impl Conversations for Reader {
    async fn watch(&self, address: &Address, after: Option<u64>) -> Result<Watched, Unserved> {
        // Before the session is read, so no change of it is missed.
        let service = self.state()?.daemon.decided_store();
        let watch = EngineWatch::start(service, [Sessions::CODE]).map_err(unread)?;
        let seat = match self.told(address).await? {
            Told::Transcript(seat) => seat,
            Told::Fearnought(fed) => return self.passed_on(address, *fed, watch, after).await,
        };
        if seat.ended {
            let finished = match (self.finished(&seat).await, after) {
                // One that comes back has what it had, and is told that is all.
                (Err(Unserved::NotSaved(_)), Some(after)) => return Ok(lost(&seat, after)),
                (finished, _) => finished?,
            };
            let Finished { source, file, end, more_at } = finished;
            let opened = Opened::watched(source.as_ref(), &file, &seat, after, end).await?;
            let hello = opened.hello(&seat);
            let events = self.named(opened.events).await;
            return Ok(Watched { hello, more_at, events: stream::iter(events.into_iter().map(Ok)).boxed() });
        }
        let (live, file) = self.running(&seat).await?;
        let opened = Opened::watched(&live.source, &file, &seat, after, End::Open).await?;
        let follow = live.files.follow(&live.home.join(&file.path), opened.end).await;
        let follow = follow.map_err(unread)?;
        let hello = opened.hello(&seat);
        let opening = stream::iter(self.named(opened.events).await.into_iter().map(Ok));
        let following = Following {
            reader: self.clone(),
            address: address.clone(),
            seat: *seat,
            file,
            watch,
            follow: Some(follow),
            lines: Lines::new(opened.end, opened.reading),
        };
        Ok(Watched { hello, more_at: None, events: opening.chain(following.events()).boxed() })
    }

    async fn page(&self, address: &Address, before: u64, limit: u32) -> Result<Page, Unserved> {
        let seat = match self.told(address).await? {
            Told::Transcript(seat) => seat,
            Told::Fearnought(fed) => {
                let socket = self.server(&fed).await?;
                let page = passed_on::page(&socket, &fed.thread, &fed.feeder.brief, before, limit).await.map_err(unread)?;
                return Ok(Page { events: self.named(page.events).await, ..page });
            }
        };
        if passed_on::is_place(before) {
            // Its transcript numbers it otherwise, and does not say where the reader was.
            return Err(Unserved::Renumbered(format!("{} has ended. Open its conversation again to read further back.", seat.crew)));
        }
        let (source, file): (Box<dyn ByteSource>, _) = if seat.ended {
            let finished = self.finished(&seat).await?;
            if finished.end == End::Cut && seat.conversation.byte_of(before) > finished.file.len {
                // The reader had more, from the vessel's file.
                let lost = || Unserved::Unavailable("This part of the conversation cannot be read just now.".into());
                return Err(finished.more_at.map_or_else(lost, Unserved::At));
            }
            (finished.source, finished.file)
        } else {
            let (live, file) = self.running(&seat).await?;
            (Box::new(live.source), file)
        };
        let to = seat.conversation.byte_of(before).min(file.len);
        let to = line_end(source.as_ref(), &file, to).await?;
        let want = Want::Items { limit, before };
        let opened = open(source.as_ref(), &file, &seat, to, want, End::Open).await?;
        let opened = opened.ok_or_else(|| unread("the transcript changed as it was read"))?;
        Ok(Page { events: self.named(opened.events).await, earlier_items: opened.earlier_items, oldest_seq: opened.oldest_seq })
    }
}

/// A conversation being followed.
trait Steps: Send + Sized + 'static {
    /// The next events, and whether more follow.
    fn step(&mut self) -> impl Future<Output = Result<(Vec<Event>, bool), String>> + Send;

    fn reader(&self) -> &Reader;

    /// The events of each step, to the last or the one that fails.
    fn events(self) -> impl Stream<Item = Result<Event, String>> + Send {
        let steps = stream::unfold(Some(self), |following| async move {
            let mut following = following?;
            match following.step().await {
                Ok((events, more)) => {
                    let events = following.reader().named(events).await;
                    Some((events.into_iter().map(Ok).collect(), more.then_some(following)))
                }
                Err(error) => Some((vec![Err(error)], None)),
            }
        });
        steps.flat_map(stream::iter)
    }
}

/// A running Fearnought crew's conversation being passed on.
struct Feed {
    reader: Reader,
    address: Address,
    fed: Fed,
    socket: PathBuf,
    watch: EngineWatch,
    /// None once its server closed it: the session's record then says that it has ended.
    events: Option<BoxStream<'static, Passed>>,
    /// The newest of the server's events read, or the one the reader had.
    read: u64,
    /// Whether the agent was idle after what was passed on; none where nothing was.
    settled: Option<bool>,
    /// The newest there is, once the session has ended.
    last: Option<u64>,
}

impl Steps for Feed {
    fn reader(&self) -> &Reader {
        &self.reader
    }

    async fn step(&mut self) -> Result<(Vec<Event>, bool), String> {
        loop {
            if self.last.is_some_and(|last| last <= self.read) {
                return Ok((Vec::new(), false));
            }
            let event = async {
                match &mut self.events {
                    Some(events) => events.next().await,
                    None => pending().await,
                }
            };
            tokio::select! {
                biased;
                () = self.watch.woken(), if self.last.is_none() => {
                    let changed = self.watch.take().into_iter().any(|change| match change {
                        Change::Changed(changed) => changed.name == self.fed.name,
                        Change::Rescan(home) => home == self.fed.home,
                    });
                    if !changed {
                        continue;
                    }
                    let ended = self.ended().await?;
                    if self.events.is_none() {
                        match ended {
                            true => return self.closed(),
                            false => self.fell_behind().await?,
                        }
                    } else if ended {
                        // What its server has still to say, if that is there: it says no more once closed.
                        self.last = Some(passed_on::newest(&self.socket, &self.fed.thread).await.unwrap_or(u64::MAX));
                    }
                }
                event = event => match event {
                    Some(Ok((seq, events))) => {
                        self.read = self.read.max(seq);
                        for event in &events {
                            self.settled = Some(match event {
                                Event::StateSnapshot(state) if state.key.as_deref() == Some(STATUS) => state.snapshot == STATUS_IDLE,
                                Event::RunStarted(_) => false,
                                _ => self.settled.unwrap_or(false),
                            });
                        }
                        if !events.is_empty() {
                            return Ok((events, true));
                        }
                    }
                    // One that broke off has more, in what the crew's harness kept.
                    Some(Err(why)) => return Err(why),
                    None => match self.last {
                        None => {
                            self.fell_behind().await?;
                            self.events = None;
                        }
                        Some(u64::MAX) => return self.closed(),
                        Some(_) => return Err("its server closed the stream before its end".into()),
                    },
                },
            }
        }
    }
}

impl Feed {
    /// An error where the server closed the stream on a reader too far behind, as it does by itself: an
    /// event is then there that was not sent. One that does not answer is closing.
    async fn fell_behind(&mut self) -> Result<(), String> {
        match passed_on::newest(&self.socket, &self.fed.thread).await {
            Ok(newest) if newest > self.read => Err("its server closed the stream on a reader that fell behind".into()),
            _ => Ok(()),
        }
    }

    /// The end of a stream whose session has ended and whose server is no longer there to say what
    /// its last event was. An agent left at work had more to say.
    fn closed(&self) -> Result<(Vec<Event>, bool), String> {
        match self.settled.unwrap_or(true) {
            true => Ok((Vec::new(), false)),
            false => Err("its server went before the conversation settled".into()),
        }
    }

    /// Whether the session has ended; an error where it has another conversation now.
    async fn ended(&mut self) -> Result<bool, String> {
        match self.reader.told(&self.address).await {
            Ok(Told::Fearnought(fed)) if fed.thread == self.fed.thread => Ok(false),
            Ok(Told::Transcript(seat)) => Ok(seat.ended),
            // It ended, and nothing here reads its harness's transcript.
            Err(Unserved::Unsupported(_)) => Ok(true),
            Ok(_) => Err(format!("{} moved to another thread", self.fed.name)),
            Err(why) => Err(format!("{why:?}")),
        }
    }
}

/// A live conversation being followed: what the opening left to come.
struct Following {
    reader: Reader,
    address: Address,
    seat: Seat,
    file: SourceFile,
    watch: EngineWatch,
    /// None once the file ended.
    follow: Option<Followed>,
    lines: Lines,
}

impl Steps for Following {
    fn reader(&self) -> &Reader {
        &self.reader
    }

    async fn step(&mut self) -> Result<(Vec<Event>, bool), String> {
        loop {
            let bytes = async {
                match &mut self.follow {
                    Some(follow) => follow.next().await,
                    None => pending().await,
                }
            };
            tokio::select! {
                biased;
                () = self.watch.woken() => {
                    let changed = self.watch.take().into_iter().any(|change| match change {
                        Change::Changed(changed) => changed.name == self.seat.name,
                        Change::Rescan(home) => home == self.seat.home,
                    });
                    if !changed {
                        continue;
                    }
                    let seat = self.reader.seat(&self.address).await.map_err(|why| format!("{why:?}"))?;
                    if seat.thread != self.seat.thread {
                        return Err(format!("{} moved to another thread", self.seat.name));
                    }
                    if seat.ended {
                        return Ok((self.rest().await?, false));
                    }
                }
                bytes = bytes => match bytes {
                    Some(bytes) => {
                        let events = self.lines.take(&bytes.map_err(|error| error.to_string())?);
                        if !events.is_empty() {
                            return Ok((events, true));
                        }
                    }
                    None => {
                        self.follow = None;
                        let seat = self.reader.seat(&self.address).await.map_err(|why| format!("{why:?}"))?;
                        if !seat.ended && seat.launch.is_some_and(|launch| launch.is_running()) {
                            return Err(format!("{} was replaced or cut short", self.file.path));
                        }
                    }
                }
            }
        }
    }
}

impl Following {
    /// The events left of a conversation whose session has ended, to its end.
    async fn rest(&mut self) -> Result<Vec<Event>, String> {
        let mut at = self.lines.at + self.lines.held.len() as u64;
        let finished = match self.reader.finished(&self.seat).await {
            Ok(finished) => Some(finished),
            Err(Unserved::NotSaved(_)) => None,
            Err(why) => return Err(format!("the transcript's end could not be read: {why:?}")),
        };
        let mut events = Vec::new();
        let end = match finished {
            Some(Finished { source, file, end, .. }) if file.path == self.file.path && file.len >= at => {
                while at < file.len {
                    let bytes = source.read(&file, at, FIRST_READ as usize).await.map_err(|error| error.to_string())?;
                    if bytes.is_empty() {
                        return Err(format!("{} ended early", file.path));
                    }
                    at += bytes.len() as u64;
                    events.extend(self.lines.take(&bytes));
                }
                end
            }
            Some(Finished { end: End::Whole, file, .. }) => return Err(format!("{} is not the file that was followed", file.path)),
            // More was read from the vessel than was saved.
            _ => End::Cut,
        };
        events.extend(end.events(&self.seat, self.lines.reading.as_mut(), self.lines.at));
        Ok(events)
    }
}

/// A transcript translated as its bytes come.
struct Lines {
    /// Where the next line starts, and what has come of it.
    at: u64,
    held: Vec<u8>,
    reading: Box<dyn Translate>,
    /// What a watched conversation holds between lines, in `flotilla memory`.
    claim: Claim,
}

impl Lines {
    fn new(at: u64, reading: Box<dyn Translate>) -> Self {
        static WATCHED: LazyLock<Arc<Figure>> = LazyLock::new(|| Figure::new("watched conversations"));
        let claim = WATCHED.claim(size_of::<Following>() + reading.held(), 1);
        Self { at, held: Vec::new(), reading, claim }
    }

    /// The events of the lines `bytes` finish.
    fn take(&mut self, bytes: &[u8]) -> Vec<Event> {
        let mut events = Vec::new();
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.held.extend_from_slice(part);
            if self.held.ends_with(b"\n") {
                events.extend(self.reading.line(self.at, &self.held[..self.held.len() - 1]));
                self.at += self.held.len() as u64;
                self.held.clear();
            }
        }
        // One long line, or many bytes at once, leave no more behind than the lines after them need.
        self.held.shrink_to(LINE_KEPT);
        self.claim.set(size_of::<Following>() + self.held.capacity() + self.reading.held());
        events
    }
}

/// What an opening reads back for.
#[derive(Clone, Copy)]
enum Want {
    /// `limit` items before the event `before`.
    Items { limit: u32, before: u64 },
    /// What follows this event.
    After(u64),
}

/// The end of a transcript, or of its part before a page, translated.
struct Opened {
    events: Vec<Event>,
    earlier_items: u64,
    oldest_seq: u64,
    /// Whether it starts with a snapshot, rather than going on from the event asked for.
    snapshot: bool,
    /// Where the last whole line read ends.
    end: u64,
    reading: Box<dyn Translate>,
}

impl Opened {
    /// The opening of a followed stream: from `after` where that can be gone on from, else from a
    /// snapshot.
    async fn watched(source: &dyn ByteSource, file: &SourceFile, seat: &Seat, after: Option<u64>, end: End) -> Result<Self, Unserved> {
        if let Some(after) = after.filter(|after| {
            let at = seat.conversation.byte_of(*after);
            at < file.len.saturating_add(1) && file.len - at.min(file.len) <= READ_ENOUGH
        }) {
            if let Some(opened) = open(source, file, seat, file.len, Want::After(after), end).await? {
                return Ok(opened);
            }
        }
        let want = Want::Items { limit: SNAPSHOT_ITEMS, before: u64::MAX };
        let opened = open(source, file, seat, file.len, want, end).await?;
        opened.ok_or_else(|| unread("the transcript changed as it was read"))
    }

    fn hello(&self, seat: &Seat) -> Hello {
        hello(seat, self.snapshot.then_some(Snapshot { earlier_items: self.earlier_items, oldest_seq: self.oldest_seq }))
    }
}

fn hello(seat: &Seat, snapshot: Option<Snapshot>) -> Hello {
    Hello { contract: CONTRACT, thread_id: seat.thread.to_string(), capabilities: Some(Capabilities::default()), snapshot }
}

fn translate(seat: &Seat) -> Box<dyn Translate> {
    let byte = seat.conversation.seq_at(1) - seat.conversation.seq_at(0);
    Box::new(Delivered { reading: seat.conversation.translate(&seat.thread), byte, brief: seat.brief.clone() })
}

/// Where the line holding byte `at` of `file` ends; `at` itself where a line starts there.
async fn line_end(source: &dyn ByteSource, file: &SourceFile, at: u64) -> Result<u64, Unserved> {
    let mut from = at.saturating_sub(1);
    while at > 0 && from < file.len {
        let bytes = read(source, file, from, file.len.min(from + FIRST_READ)).await?;
        if let Some(newline) = bytes.iter().position(|byte| *byte == b'\n') {
            return Ok(from + newline as u64 + 1);
        }
        from += bytes.len() as u64;
    }
    Ok(at)
}

async fn read(source: &dyn ByteSource, file: &SourceFile, from: u64, to: u64) -> Result<Vec<u8>, Unserved> {
    let bytes = source.read(file, from, (to - from) as usize).await.map_err(unread)?;
    match bytes.len() as u64 == to - from {
        true => Ok(bytes),
        false => Err(unread(format!("{} changed as it was read", file.path))),
    }
}

/// Reads `file` back from byte `to` until it holds what `want` asks, and translates that, ending
/// it as `ends`. None where there is no event to go on from.
async fn open(source: &dyn ByteSource, file: &SourceFile, seat: &Seat, to: u64, want: Want, ends: End) -> Result<Option<Opened>, Unserved> {
    let (mut from, mut bytes) = (to, Vec::new());
    loop {
        let back = from.saturating_sub(FIRST_READ.max(to - from));
        let mut earlier = read(source, file, back, from).await?;
        earlier.append(&mut bytes);
        (from, bytes) = (back, earlier);
        let seat = seat.clone();
        // A megabyte of JSON is work for a thread that may block.
        let translated = spawn_blocking(flotilla_schema::reads::carry(move || (translated(&seat, &bytes, from, want, ends), bytes)));
        let (translated, read) = translated.await.map_err(unread)?;
        match translated {
            Translated::More => bytes = read,
            Translated::Absent => return Ok(None),
            Translated::Opened(opened) => return Ok(Some(*opened)),
        }
    }
}

enum Translated {
    /// More has to be read.
    More,
    /// The event to go on from is not there.
    Absent,
    Opened(Box<Opened>),
}

fn translated(seat: &Seat, bytes: &[u8], from: u64, want: Want, ends: End) -> Translated {
    let conversation = seat.conversation;
    let mut at = from;
    let mut lines = Vec::new();
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        // The first is the end of a line, unless the file starts there.
        if line.ends_with(b"\n") && (at == 0 || at > from) {
            lines.push((at, &line[..line.len() - 1]));
        }
        at += line.len() as u64;
    }
    let end = lines.last().map_or(from, |(at, line)| at + line.len() as u64 + 1);

    // A message is begun at its first line, known where another's or a turn's is before it.
    let mut starts = Vec::from_iter((from == 0).then_some(0));
    let mut message = (from == 0).then(String::new);
    for (at, line) in &lines {
        match conversation.start(line) {
            Some(Start::Turn) => {
                starts.push(*at);
                message = Some(String::new());
            }
            Some(Start::Message(id)) if message.replace(id.clone()).is_some_and(|last| last != id) => starts.push(*at),
            _ => {}
        }
    }
    let read_from = |start: u64| {
        let mut reading = translate(seat);
        let mut events: Vec<Event> = lines.iter().filter(|(at, _)| *at >= start).flat_map(|(at, line)| reading.line(*at, line)).collect();
        events.extend(ends.events(seat, reading.as_mut(), end));
        (events, reading)
    };
    let opened = |start: u64, events: Vec<Event>, snapshot, earlier_items, reading| {
        let oldest_seq = conversation.seq_at(start);
        Translated::Opened(Box::new(Opened { events, earlier_items, oldest_seq, snapshot, end, reading }))
    };
    let Some(first) = starts.first().copied() else { return Translated::More };
    match want {
        Want::After(after) => {
            let Some(start) = starts.iter().copied().rfind(|start| conversation.seq_at(*start) <= after) else {
                return if from == 0 { Translated::Absent } else { Translated::More };
            };
            let (mut events, reading) = read_from(start);
            // A state is said again where a reading begins, so another reading's may be only in its line's own.
            let line = lines.iter().rfind(|(at, _)| conversation.seq_at(*at) <= after);
            let own = line.map(|(at, line)| translate(seat).line(*at, line)).unwrap_or_default();
            // A turn's line, or the conversation's end, first ends the run before, which a reading begun
            // since that started does not know.
            let turn = line.is_some_and(|(at, line)| conversation.seq_at(*at) == after && conversation.start(line) == Some(Start::Turn));
            let ends_run = turn || (ends != End::Open && conversation.seq_at(end) == after);
            if !ends_run && !events.iter().chain(&own).any(|event| event.seq() == after) {
                return Translated::Absent;
            }
            events.retain(|event| event.seq() > after);
            opened(start, events, false, 0, reading)
        }
        Want::Items { limit, before } => {
            let (all, _) = read_from(first);
            let items: Vec<u64> = all.iter().filter(|event| event.starts_item() && event.seq() < before).map(Event::seq).collect();
            let since = |start: u64| items.iter().filter(|seq| **seq >= conversation.seq_at(start)).count();
            let start = match starts.iter().copied().rfind(|start| since(*start) >= limit as usize) {
                Some(start) => start,
                None if from == 0 => 0,
                None if bytes.len() as u64 >= READ_ENOUGH && !items.is_empty() => first,
                None => return Translated::More,
            };
            let (mut events, mut reading) = read_from(start);
            if before < u64::MAX {
                events.extend(reading.flush());
            }
            events.retain(|event| event.seq() < before);
            // As many to a byte as here: what is further back is not read to count them.
            let density = since(start) as f64 / (end - start).max(1) as f64;
            let earlier_items = if start == 0 { 0 } else { ((start as f64 * density) as u64).max(1) };
            opened(start, events, true, earlier_items, reading)
        }
    }
}
