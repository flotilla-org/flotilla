//! Whether a harness took up a turn typed into its terminal, for one whose transcript records it. One
//! that tells all that became of a prompt is the only evidence of it; one that has only the prompts
//! taken up is evidence beside the harness's hooks, which are lost while no daemon runs.
//!
//! The transcript is found and read as session log shipping does: through the vessel's agent while
//! the launch runs, or, once its vessel is gone, from the log shipped to the fleet stores.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock, PoisonError, Weak,
    },
};

use chrono::{DateTime, Utc};
use flotilla_agent_connector::{PromptFate, PromptRecord, SessionLog, ThreadId};
use flotilla_messaging::without_endings;
use flotilla_resources::{
    agent_activity::{held_in, lines, TRANSCRIPT_CAUSE},
    lifecycle_reads::TerminalsOnly,
    terminal_records::TerminalRecord,
};
use flotilla_session_log_shipper::{transcripts, ByteSource, SourceFile, VesselTranscript};
use flotilla_state_machines::machines::agent_session::Activity;
use futures::StreamExt;
use tokio::task::JoinHandle;
use tracing::{debug, Instrument};

use super::primitives::CLOCKS_APART;
use super::session_logs::{stream_key, transcript_source, CrewLaunch, Source, Waiting, NO_LOG};
use super::state::ControllerRuntimeState;

const READ_BYTES: usize = 1 << 20;

/// Where a typed prompt stands, as its launch's transcript says so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    /// Nothing says the harness has it, or it was taken back.
    Unseen,
    /// It waits behind the turn under way.
    Queued,
    TakenUp,
}

/// A message that a turn an earlier daemon typed may have carried.
#[derive(Clone, Debug)]
pub(super) struct Carriable {
    /// As it is typed.
    pub(super) text: String,
    pub(super) sent: DateTime<Utc>,
    /// Whether it waits still.
    pub(super) waits: bool,
}

/// The transcript of one launch whose harness records there the prompts it takes up.
pub(super) struct Transcript {
    state: Arc<ControllerRuntimeState>,
    launch: CrewLaunch,
    agent_session: String,
    requested_at: DateTime<Utc>,
    /// Whether it tells all that became of a prompt, not only that it was taken up.
    whole: bool,
}

/// How far a transcript is read.
#[derive(Default)]
pub(super) struct Reading {
    file: Option<ReadFile>,
    /// Where each transcript already there is read from; any other, from its start.
    from: BTreeMap<String, u64>,
    /// The last line read that says whether a turn is under way: what it says, and when it was written.
    turn: Option<(bool, Option<DateTime<Utc>>)>,
}

struct ReadFile {
    path: String,
    /// Where the unfinished last line starts.
    line: u64,
    unfinished: Vec<u8>,
}

impl ReadFile {
    fn end(&self) -> u64 {
        self.line + self.unfinished.len() as u64
    }
}

impl Reading {
    /// The file at `path`, now the one being read.
    fn file(&mut self, path: &str) -> &mut ReadFile {
        if self.file.as_ref().is_none_or(|file| file.path != path) {
            let line = self.from.get(path).copied().unwrap_or(0);
            self.file = Some(ReadFile { path: path.to_owned(), line, unfinished: Vec::new() });
        }
        self.file.as_mut().expect("the file being read")
    }

    /// Takes `bytes` of the transcript at `path` from offset `start`, but for those read already,
    /// and shows `see` each prompt its finished lines record.
    fn take(&mut self, log: &dyn SessionLog, path: &str, start: u64, bytes: &[u8], see: &mut (dyn FnMut(PromptRecord) + Send)) {
        let file = self.file(path);
        if start > file.end() {
            file.line = start;
            file.unfinished.clear();
        }
        let read = usize::try_from(file.end() - start).unwrap_or(usize::MAX).min(bytes.len());
        file.unfinished.extend_from_slice(&bytes[read..]);
        let Some(finished) = file.unfinished.iter().rposition(|byte| *byte == b'\n').map(|newline| newline + 1) else { return };
        let lines: Vec<u8> = file.unfinished.drain(..finished).collect();
        file.line += finished as u64;
        for line in lines.split(|byte| *byte == b'\n') {
            self.turn = log.turn_under_way(line).or(self.turn);
            if let Some(record) = log.prompt(line) {
                see(record);
            }
        }
    }
}

impl Reading {
    /// Reads the next part of `file`, showing `see` each prompt it records: false once all of it, as
    /// long as it was listed with, is read.
    pub(super) async fn read_on(
        &mut self,
        follow: &VesselTranscript,
        file: &SourceFile,
        log: &dyn SessionLog,
        see: &mut (dyn FnMut(PromptRecord) + Send),
    ) -> Result<bool, String> {
        let from = self.file(&file.path).end();
        if from >= file.len {
            return Ok(false);
        }
        let bytes = follow.read(file, from, READ_BYTES).await.map_err(|error| error.to_string())?;
        if bytes.is_empty() {
            return Err(format!("{} ended before the length it was listed with", file.path));
        }
        self.take(log, &file.path, from, &bytes, see);
        Ok(true)
    }
}

impl Transcript {
    /// Launch `launch`'s transcript: none where its harness's does not record those taken up, and why it
    /// cannot be read where its launch does not say.
    fn of(state: &Arc<ControllerRuntimeState>, launch: &TerminalRecord) -> Option<Result<Self, Waiting>> {
        let adapter = &launch.agent()?.adapter;
        let logs = flotilla_protocol::agent_choice::session_logs(adapter).filter(|logs| logs.records_taken_up())?;
        let requested_at = launch.requested_at;
        let (whole, agent_session) = (logs.records_prompts(), launch.agent_session.clone()?);
        Some(CrewLaunch::as_latest(&launch.clone().into()).map(|launch| Self {
            state: Arc::clone(state),
            launch,
            agent_session,
            requested_at,
            whole,
        }))
    }

    /// Which of `texts` the prompt of `record` holds, framed as they are now or as an earlier daemon
    /// framed them: none where one that tells all of its prompts has another's text in it too.
    fn holds(&self, record: &PromptRecord, texts: &[&str]) -> Option<Vec<usize>> {
        if self.whole {
            let before = || record.joins(&texts.iter().map(|text| without_endings(text)).collect::<Vec<_>>());
            return record.joins(texts).or_else(before);
        }
        let spellings: Vec<_> = texts.iter().map(|text| [lines(text), lines(&without_endings(text))]).collect();
        let held = held_in(record.text.as_deref()?, &spellings.iter().map(|spellings| &spellings[..]).collect::<Vec<_>>());
        (!held.is_empty()).then_some(held)
    }

    /// Which of `messages` the prompt of `record` holds, some that wait among them: those that wait alone
    /// where they are all of it, as one that no longer does may have had the same text.
    fn carried(&self, record: &PromptRecord, messages: &[Carriable]) -> Option<Vec<usize>> {
        let of = |indexes: Vec<usize>| {
            let texts: Vec<&str> = indexes.iter().map(|index| messages[*index].text.as_str()).collect();
            Some(self.holds(record, &texts)?.into_iter().map(|held| indexes[held]).collect::<Vec<_>>())
        };
        let waiting = (0..messages.len()).filter(|index| messages[*index].waits).collect();
        let carried = of(waiting).or_else(|| of((0..messages.len()).collect()))?;
        carried.iter().any(|index| messages[*index].waits).then_some(carried)
    }

    /// Whether `reading` says that a turn is under way. One begun before the launch was requested is an
    /// earlier launch's of the same thread, whose end was never written.
    fn busy(&self, reading: &Reading) -> bool {
        reading.turn.is_some_and(|(under_way, at)| under_way && at.is_none_or(|at| at >= self.requested_at - CLOCKS_APART))
    }

    /// Adds to `taken` those of `messages` that wait and that `record` says were taken up.
    fn credit(&self, record: &PromptRecord, messages: &[Carriable], taken: &mut BTreeSet<usize>) {
        if !matches!(record.fate, PromptFate::TakenUp { .. }) {
            return;
        }
        // An earlier message may have had the same text.
        let sent_by = |sent: &DateTime<Utc>| record.at.is_none_or(|at| sent.timestamp_millis() <= at.timestamp_millis());
        let due: Vec<usize> = (0..messages.len()).filter(|index| !taken.contains(index) && sent_by(&messages[*index].sent)).collect();
        let sent: Vec<Carriable> = due.iter().map(|index| messages[*index].clone()).collect();
        taken.extend(self.carried(record, &sent).into_iter().flatten().map(|index| due[index]).filter(|index| messages[*index].waits));
    }

    /// Records that the launch's agent is at work, unless it waits at a permission prompt, which its hooks
    /// have told of.
    async fn working(&self) -> Result<(), String> {
        let terminals = self.state.daemon.lifecycle_reads();
        let observations = terminals.terminals(TerminalsOnly::HOOKS)?.observations();
        if observations.get(self.launch.name()).is_some_and(|observed| !observed.asks.is_empty()) {
            return Ok(());
        }
        let sessions = Arc::clone(self.state.daemon.message_primitives().sessions());
        let name = self.agent_session.clone();
        let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
        let observe = move || sessions.observe(&name, Activity::Working, TRANSCRIPT_CAUSE.to_owned(), now);
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(observe)).await.map_err(|error| error.to_string())??;
        Ok(())
    }

    /// The harness and thread the session's hooks last named.
    fn identity(&self) -> Result<Option<(String, ThreadId)>, String> {
        let session = self.state.daemon.message_primitives().sessions().get(&self.agent_session)?;
        let identity = session.as_ref().and_then(|session| session.state().identity());
        identity.map(|(harness, thread)| Ok((harness.to_owned(), ThreadId::new(thread)?))).transpose()
    }

    /// The thread's transcript in the launch's vessel; none while it has none, or where the vessel's
    /// agent cannot follow a file.
    async fn find(&self) -> Result<Option<(Source, VesselTranscript, SourceFile)>, String> {
        let Some((_, thread)) = self.identity()? else { return Ok(None) };
        let Some(source) = transcript_source(&self.state, &self.launch).await? else { return Ok(None) };
        let follow = VesselTranscript::new(Arc::clone(&source.files), source.home.clone(), source.log.files(), thread);
        let file = follow.transcript().await.map_err(|error| error.to_string())?;
        Ok(file.map(|file| (source, follow, file)))
    }

    /// Reads on to where the transcript ends now: whether there is one.
    async fn catch_up(&self, reading: &mut Reading, see: &mut (dyn FnMut(PromptRecord) + Send)) -> Result<bool, String> {
        let Some((_, follow, file)) = self.find().await? else { return Ok(false) };
        while reading.read_on(&follow, &file, self.launch.log(), see).await? {}
        Ok(true)
    }

    /// Reads the thread's log as the first fleet store that holds it has it.
    async fn shipped(&self, reading: &mut Reading, see: &mut (dyn FnMut(PromptRecord) + Send)) -> Result<(), String> {
        let Some((harness, thread)) = self.identity()? else { return Ok(()) };
        let key = stream_key(&harness, thread.as_str())?;
        for (_, store) in self.state.session_log_stores.get().into_iter().flatten() {
            let generations = flotilla_session_log_shipper::read(store.as_ref(), &key).await.map_err(|error| error.to_string())?;
            for generation in &generations {
                reading.take(self.launch.log(), &generation.file, generation.start, &generation.bytes, see);
            }
            if !generations.is_empty() {
                return Ok(());
            }
        }
        Ok(())
    }
}

/// Why what `launch`'s transcript does not show cannot be told from what it does not say, where its
/// harness is one whose transcript tells of prompts: it ran a version whose log is not recorded, or
/// its vessel's agent can never follow a file. An error where that is not known yet.
pub(super) async fn unconfirmable(state: &Arc<ControllerRuntimeState>, launch: &TerminalRecord) -> Result<Option<String>, String> {
    match unrecorded(launch) {
        Some(why) => Ok(Some(why)),
        None => unfollowed(state, launch).await,
    }
}

/// Why what is typed into `launch` cannot be seen taken up, where its vessel's agent can never follow
/// the transcript its harness keeps. An error where that is not known yet.
pub(super) async fn unfollowed(state: &Arc<ControllerRuntimeState>, launch: &TerminalRecord) -> Result<Option<String>, String> {
    let Some(Ok(transcript)) = Transcript::of(state, launch).filter(|read| read.as_ref().is_ok_and(|read| read.whole)) else {
        return Ok(None);
    };
    Ok(match transcript_source(state, &transcript.launch).await? {
        Some(_) => None,
        None => cannot_confirm(launch, CANNOT_FOLLOW),
    })
}

const CANNOT_FOLLOW: Waiting = "flotilla cannot follow the files it writes where it runs";
const NOT_RECORDED: Waiting = "flotilla does not know how that version records what it is sent";

/// Why `launch`'s transcript cannot be relied on, as its record says, at whichever home it is.
pub(super) fn unrecorded(launch: &TerminalRecord) -> Option<String> {
    flotilla_protocol::agent_choice::session_logs(&launch.agent()?.adapter).filter(|logs| logs.records_prompts())?;
    let why = CrewLaunch::of(&launch.clone().into()).err()?;
    cannot_confirm(launch, if why == NO_LOG { NOT_RECORDED } else { why })
}

fn cannot_confirm(launch: &TerminalRecord, why: Waiting) -> Option<String> {
    let agent = launch.agent()?;
    let version = agent.version.as_deref().unwrap_or("of an unknown version");
    Some(format!("it runs {} {version} and receipt cannot be confirmed: {why}", agent.adapter))
}

/// What a launch's transcript says of messages due to it that an earlier daemon may have typed.
pub(super) enum Typings {
    /// These, by their indexes, are one prompt there: typed together, if they were, under one key.
    Together(Vec<usize>),
    /// A prompt is queued there by a line without its text: some of them may be it.
    Queued,
    /// None of them is there.
    None,
    /// There is no transcript to tell yet, or ever.
    Unknown,
}

/// Which of `messages` launch `launch`'s transcript holds as one prompt, some that wait among them.
pub(super) async fn typings(
    state: &Arc<ControllerRuntimeState>,
    launch: &TerminalRecord,
    messages: &[Carriable],
) -> Result<Typings, String> {
    let Some(Ok(transcript)) = Transcript::of(state, launch).filter(|read| read.as_ref().is_ok_and(|read| read.whole)) else {
        return Ok(Typings::Unknown);
    };
    let mut together = None;
    // Those queued without their text and not seen taken up, by when they were sent. An earlier
    // launch's are not this one's.
    let mut untexted = BTreeSet::new();
    let read = transcript
        .catch_up(&mut Reading::default(), &mut |record| {
            match (record.fate, &record.text, record.at) {
                (PromptFate::Queued, None, Some(at)) if at >= launch.requested_at => drop(untexted.insert(at)),
                (PromptFate::TakenUp { queued: true }, _, Some(at)) => drop(untexted.remove(&at)),
                _ => {}
            }
            if together.is_none() {
                together = transcript.carried(&record, messages);
            }
        })
        .await?;
    let due_by = |at: &DateTime<Utc>| messages.iter().any(|message| message.waits && message.sent <= *at);
    Ok(match together {
        Some(together) => Typings::Together(together),
        None if untexted.iter().any(due_by) => Typings::Queued,
        None if read => Typings::None,
        None => Typings::Unknown,
    })
}

/// Which of `messages` that wait launch `launch`, still running, took up, where its transcript has only
/// the prompts taken up. An error while that cannot be read.
pub(super) async fn taken_up_so_far(
    state: &Arc<ControllerRuntimeState>,
    launch: &TerminalRecord,
    messages: &[Carriable],
) -> Result<BTreeSet<usize>, String> {
    let mut taken = BTreeSet::new();
    if let Some(Ok(transcript)) = Transcript::of(state, launch).filter(|_| !messages.is_empty()) {
        if !transcript.whole {
            transcript.catch_up(&mut Reading::default(), &mut |record| transcript.credit(&record, messages, &mut taken)).await?;
        }
    }
    Ok(taken)
}

/// Which of `messages` that wait ended launch `launch` took up, as its transcript says: its vessel's, or,
/// once that is gone, the log shipped from it. None while its vessel is there and cannot be read: the log
/// shipped from it may lack its end.
pub(super) async fn taken_up(
    state: &Arc<ControllerRuntimeState>,
    launch: &TerminalRecord,
    messages: &[Carriable],
) -> Result<Option<BTreeSet<usize>>, String> {
    let Some(Ok(transcript)) = Transcript::of(state, launch) else { return Ok(Some(BTreeSet::new())) };
    let mut taken = BTreeSet::new();
    let mut see = |record: PromptRecord| transcript.credit(&record, messages, &mut taken);
    let mut reading = Reading::default();
    let live = transcript.catch_up(&mut reading, &mut see).await;
    if live.is_err() && vessel_stands(state, launch).await? {
        debug!(session = %transcript.agent_session, ?live, "an ended launch's vessel is there, and its transcript cannot be read yet");
        return Ok(None);
    }
    if !matches!(live, Ok(true)) {
        debug!(session = %transcript.agent_session, ?live, "an ended launch's transcript is not in its vessel; reading its shipped log");
        transcript.shipped(&mut reading, &mut see).await?;
    }
    Ok(Some(taken))
}

/// Whether the environment `launch` ran in is one a provider made here, and is not known to be gone:
/// after a restart its agent is reached only once it is taken back.
async fn vessel_stands(state: &ControllerRuntimeState, launch: &TerminalRecord) -> Result<bool, String> {
    let environment = state.environment(&launch.environment).await?;
    Ok(environment.is_some_and(|environment| {
        (environment.spec.docker.is_some() || environment.spec.cloud_sandbox.is_some()) && !environment.reading.ended()
    }))
}

/// One turn typed into one launch, and what the launch's transcript has said of it since.
pub(super) struct TypedPrompt {
    transcript: Result<Transcript, Waiting>,
    /// Whether the transcript is the only evidence of the prompt: it tells all that became of it.
    alone: bool,
    /// Whether it says that a turn is under way.
    busy: AtomicBool,
    /// Whether the launch has none that can be read.
    absent: AtomicBool,
    /// [`unconfirmable`], of its launch: known once the turn is about to be typed.
    unconfirmable: OnceLock<String>,
    /// Why, where its vessel's agent turns out not to follow a file.
    blind: Option<String>,
    text: String,
    /// The turns with the same text typed into the launch before it and not received then.
    earlier: Vec<Weak<TypedPrompt>>,
    /// Wakes delivery as the prompt's standing changes, or its last reading ends.
    wake: Arc<dyn Fn() + Send + Sync>,
    reading: tokio::sync::Mutex<PromptReading>,
    standing: Mutex<Standing>,
    /// The follow of the transcript, with the thread it is of.
    following: Mutex<Option<(Option<ThreadId>, JoinHandle<()>)>>,
    /// Whether the transcript is followed up to what it holds now.
    current: AtomicBool,
    /// The reading to the transcript's end, once the launch has ended: whether it is done.
    last: Mutex<Option<bool>>,
}

#[derive(Default)]
struct PromptReading {
    transcript: Reading,
    judged: Judged,
}

/// A prompt as the transcript has it so far, and what it is told apart from.
#[derive(Default)]
struct Judged {
    prompt: Seen,
    /// The turns with the same text typed before it, in that order, each as its own reading has it.
    /// Claude Code takes equal prompts up in the order they were typed, so each take-up counts for the
    /// first that can have it, as with Codex. Claude Code's need none where the pool says when it took
    /// the prompt.
    earlier: Vec<Seen>,
    /// Where the prompt waited and was given a turn of its own that is yet to be recorded: its id, and
    /// those of the prompts after it, by one of which that turn's end is told.
    began: Vec<String>,
}

/// What a transcript has shown so far of one prompt.
#[derive(Clone, Default)]
struct Seen {
    /// For a prompt an earlier daemon typed, when the pool took it, if it says: the transcript may
    /// hold an older one of the same text. Both times are the vessel's clock's.
    taken_at: Option<Option<DateTime<Utc>>>,
    /// The lines still in the queue that may be this prompt's, by their times, and whether each has
    /// its text: one taken from the queue without such a line is another's.
    queued: BTreeMap<Option<DateTime<Utc>>, bool>,
    /// Whether it was taken back from the queue: it is not before a later equal prompt then.
    withdrawn: bool,
    taken: Option<TakeUp>,
}

/// The take-up that is a prompt's.
#[derive(Clone, Copy)]
struct TakeUp {
    at: Option<DateTime<Utc>>,
    /// The time of the line that queued it, where one did.
    queued: Option<Option<DateTime<Utc>>>,
}

impl Seen {
    /// Whether `record` is from before the prompt was typed.
    fn typed_after(&self, record: &PromptRecord) -> bool {
        self.taken_at.is_some_and(|taken_at| taken_at.is_none() || record.at < taken_at)
    }

    fn standing(&self) -> Standing {
        match (&self.taken, self.queued.is_empty()) {
            (Some(_), _) => Standing::TakenUp,
            (None, false) => Standing::Queued,
            (None, true) => Standing::Unseen,
        }
    }

    /// The take-up `record` as this prompt's, where it can be: `record` has its text.
    fn take(&mut self, record: &PromptRecord, from_queue: bool) -> Option<TakeUp> {
        if let Some(taken) = self.taken {
            // Its own reading may be further on than the one it is judged in.
            return (taken.at == record.at).then_some(taken);
        }
        if self.typed_after(record) {
            return None;
        }
        let untexted = (self.queued.get(&record.at) == Some(&false)).then_some(record.at);
        let queued = untexted.or_else(|| self.queued.iter().find(|(_, texted)| **texted).map(|(at, _)| *at));
        if from_queue && queued.is_none() {
            return None;
        }
        self.taken = Some(TakeUp { at: record.at, queued: queued.filter(|_| from_queue) });
        self.taken
    }
}

impl Judged {
    /// The prompts, in the order they were typed.
    fn prompts(&mut self) -> impl Iterator<Item = &mut Seen> {
        self.earlier.iter_mut().chain([&mut self.prompt])
    }

    /// Judges the prompt and the equal ones before it by `record`, which has their text where `this`.
    fn see(&mut self, record: &PromptRecord, this: bool) {
        let waited = self.prompt.taken.is_none();
        self.judge(record, this);
        let begins = waited && self.prompt.taken.is_some() && record.fate == PromptFate::TakenUp { queued: true };
        if begins || !self.began.is_empty() {
            self.began.extend(record.id.clone());
        }
    }

    fn judge(&mut self, record: &PromptRecord, this: bool) {
        match record.fate {
            PromptFate::Queued if this || record.text.is_none() => {
                for prompt in self.prompts().filter(|prompt| !prompt.typed_after(record)) {
                    prompt.queued.insert(record.at, this);
                }
            }
            PromptFate::Queued => {}
            PromptFate::TakenUp { queued } => {
                let taken = if this {
                    let mut earlier = self.earlier.iter_mut().filter(|earlier| !earlier.withdrawn);
                    earlier.find_map(|prompt| prompt.take(record, queued)).or_else(|| self.prompt.take(record, queued))
                } else {
                    None
                };
                // The line that queued it is no other prompt's, and one without its text has its time.
                let line = taken.map_or(queued.then_some(record.at), |taken| taken.queued);
                if let Some(line) = line {
                    for prompt in self.prompts().filter(|prompt| taken.is_some() || prompt.queued.get(&line) == Some(&false)) {
                        prompt.queued.remove(&line);
                    }
                }
            }
            // All that is queued goes back to the composer at once, by a line for each.
            PromptFate::Withdrawn if this || record.text.is_none() => {
                for prompt in self.prompts().filter(|prompt| !prompt.typed_after(record)) {
                    let queued = prompt.queued.len();
                    prompt.queued.retain(|_, texted| *texted != this);
                    prompt.withdrawn |= prompt.queued.is_empty() && queued > 0;
                }
            }
            PromptFate::Withdrawn => {}
        }
    }
}

impl TypedPrompt {
    /// The turn `text` about to be typed into `launch`, where its harness's transcript records
    /// prompts, and can be read if it has only those taken up. `held` are those typed into it before and
    /// not known to be received, in that order.
    pub(super) fn new<'a>(
        state: &Arc<ControllerRuntimeState>,
        launch: &TerminalRecord,
        text: &str,
        held: impl Iterator<Item = &'a Arc<Self>>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Arc<Self>> {
        let transcript = Transcript::of(state, launch)?;
        let alone = flotilla_protocol::agent_choice::session_logs(&launch.agent()?.adapter)?.records_prompts();
        if transcript.is_err() && !alone {
            return None;
        }
        Some(Arc::new(Self {
            transcript,
            alone,
            busy: AtomicBool::new(false),
            absent: AtomicBool::new(false),
            unconfirmable: unrecorded(launch).map(OnceLock::from).unwrap_or_default(),
            blind: cannot_confirm(launch, CANNOT_FOLLOW),
            text: text.to_owned(),
            earlier: held.filter(|earlier| earlier.text == text).map(Arc::downgrade).collect(),
            wake,
            reading: Default::default(),
            standing: Mutex::new(Standing::Unseen),
            following: Default::default(),
            current: AtomicBool::new(false),
            last: Default::default(),
        }))
    }

    pub(super) fn alone(&self) -> bool {
        self.alone
    }

    /// Whether the transcript, as far as it is read, says that a turn is under way.
    pub(super) fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Whether the launch turned out to have no transcript to read.
    pub(super) fn absent(&self) -> bool {
        self.absent.load(Ordering::SeqCst)
    }

    pub(super) fn unconfirmable(&self) -> Option<&str> {
        self.unconfirmable.get().map(String::as_str)
    }

    pub(super) fn standing(&self) -> Standing {
        *self.standing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the transcript, followed up to now, shows the harness has nothing of the prompt.
    pub(super) fn lost(&self) -> bool {
        self.unconfirmable().is_none() && self.current.load(Ordering::SeqCst) && self.standing() == Standing::Unseen
    }

    /// The turn is typed next: only what the home's transcripts hold beyond where they end now is of
    /// it. Where that end cannot be read, a transcript that is not the only evidence is none.
    pub(super) async fn typing(&self) -> Result<(), String> {
        let mut reading = self.reading.lock().await;
        *reading = PromptReading::default();
        let began = self.begin(&mut reading).await;
        if began.is_err() && !self.alone {
            debug!(?began, "where a transcript ends could not be read; it does not tell of the turn typed next");
            reading.judged.prompt.taken_at = Some(None);
            return Ok(());
        }
        began
    }

    async fn begin(&self, reading: &mut PromptReading) -> Result<(), String> {
        let Ok(transcript) = &self.transcript else { return Ok(()) };
        let Some(source) = transcript_source(&transcript.state, &transcript.launch).await? else {
            if let Some(why) = self.blind.as_ref().filter(|_| self.alone) {
                self.unconfirmable.get_or_init(|| why.clone());
            }
            return Ok(());
        };
        let files = transcripts(source.files.as_ref(), &source.home, source.log.files()).await.map_err(|error| error.to_string())?;
        reading.transcript.from = files.into_iter().flatten().map(|(_, _, file)| (file.path, file.len)).collect();
        // Each is read to at least there, so nothing falls between its reading and this one.
        for earlier in self.earlier.iter().filter_map(Weak::upgrade) {
            let mut before = earlier.reading.lock().await;
            if let Err(error) = earlier.catch_up(&mut before).await {
                debug!(%error, "whether an earlier turn with the same text was taken up could not be read");
            }
            reading.judged.earlier.push(before.judged.prompt.clone());
        }
        Ok(())
    }

    /// The turn was typed `at` a time before, by the vessel's clock. Whether the transcript shows
    /// it lost: read to its end since then, it holds nothing of it. Where there is none, one that is not
    /// the only evidence does not say otherwise.
    pub(super) async fn typed_before(&self, at: Option<DateTime<Utc>>) -> bool {
        let mut reading = self.reading.lock().await;
        *reading = PromptReading::default();
        reading.judged.prompt.taken_at = Some(at);
        if !self.alone {
            // Read anew from when each was typed, as this one is.
            for earlier in self.earlier.iter().filter_map(Weak::upgrade) {
                let taken_at = earlier.reading.lock().await.judged.prompt.taken_at;
                reading.judged.earlier.extend(taken_at.map(|at| Seen { taken_at: Some(at), ..Seen::default() }));
            }
        }
        match self.catch_up(&mut reading).await {
            Ok(read) => {
                self.absent.store(!read, Ordering::SeqCst);
                (read || !self.alone) && self.unconfirmable().is_none() && self.standing() == Standing::Unseen
            }
            Err(error) => {
                debug!(%error, "whether a turn typed before was taken up could not be read");
                false
            }
        }
    }

    /// Follows the transcript of the thread the session now names, unless it is followed already.
    pub(super) fn follow(self: &Arc<Self>) {
        let Ok(transcript) = &self.transcript else { return };
        let thread = transcript.identity().ok().flatten().map(|(_, thread)| thread);
        let mut following = self.following.lock().unwrap_or_else(PoisonError::into_inner);
        if following.as_ref().is_some_and(|(followed, task)| *followed == thread && !task.is_finished()) {
            return;
        }
        if let Some((_, stale)) = following.take() {
            stale.abort();
        }
        self.current.store(false, Ordering::SeqCst);
        let prompt = Arc::downgrade(self);
        let task = tokio::spawn(flotilla_schema::reads::inherit(
            async move {
                if let Err(error) = followed(&prompt).await {
                    debug!(%error, "a transcript stopped being followed; delivery's next look at its evidence follows it again");
                }
                if let Some(prompt) = prompt.upgrade() {
                    prompt.current.store(false, Ordering::SeqCst);
                }
            }
            .instrument(tracing::Span::current()),
        ));
        *following = Some((thread, task));
    }

    /// Whether the transcript has been read to its end after the launch ended; the first call
    /// starts that reading, and delivery is woken as it finishes.
    pub(super) fn read_to_end(self: &Arc<Self>) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(done) = *last {
            return done;
        }
        *last = Some(false);
        drop(last);
        let prompt = EndRead(Arc::clone(self));
        tokio::spawn(flotilla_schema::reads::inherit(async move {
            let prompt = &prompt.0;
            let Ok(transcript) = &prompt.transcript else { return };
            let mut reading = prompt.reading.lock().await;
            let live = prompt.read_on(&mut reading).await;
            if !matches!(live, Ok(true)) {
                debug!(session = %transcript.agent_session, ?live, "an ended launch's transcript is not in its vessel; reading its shipped log");
                let PromptReading { transcript: read, judged } = &mut *reading;
                if let Err(error) = transcript.shipped(read, &mut |record| prompt.see(&record, judged)).await {
                    debug!(session = %transcript.agent_session, %error, "an ended launch's shipped log could not be read");
                }
            }
            prompt.tell(&reading.judged);
        }));
        false
    }

    /// Reads on to where the transcript ends now, and tells what it says: whether there is one.
    async fn catch_up(&self, reading: &mut PromptReading) -> Result<bool, String> {
        let read = self.read_on(reading).await;
        self.note_turn(reading).await?;
        self.tell(&reading.judged);
        read
    }

    async fn read_on(&self, reading: &mut PromptReading) -> Result<bool, String> {
        let transcript = self.transcript.as_ref().map_err(|why| (*why).to_owned())?;
        let PromptReading { transcript: read, judged } = reading;
        let caught_up = transcript.catch_up(read, &mut |record| self.see(&record, judged)).await;
        self.note_busy(read);
        caught_up
    }

    /// Notes whether a turn is under way as `reading` has it.
    fn note_busy(&self, reading: &Reading) {
        let busy = self.transcript.as_ref().is_ok_and(|transcript| transcript.busy(reading));
        self.busy.store(busy, Ordering::SeqCst);
    }

    /// Judges the prompt by `record`.
    fn see(&self, record: &PromptRecord, judged: &mut Judged) {
        let this = self.transcript.as_ref().is_ok_and(|transcript| transcript.holds(record, &[&self.text]).is_some());
        judged.see(record, this);
    }

    /// Records the agent working where the prompt waited until a turn ended and was then given one of its
    /// own, which no hook reports, unless that turn is heard to have ended. It is recorded before the
    /// prompt is told taken up, so that nothing sees the prompt received and its turn not under way.
    async fn note_turn(&self, reading: &mut PromptReading) -> Result<(), String> {
        let Ok(transcript) = &self.transcript else { return Ok(()) };
        let progress = transcript.state.daemon.crew_progress();
        while !reading.judged.began.is_empty() {
            let ended = progress.last_ended(&transcript.agent_session);
            // The prompt that end names is written there by now, if it is one after this.
            self.read_on(reading).await?;
            let over = ended.as_ref().is_some_and(|ended| reading.judged.began.contains(ended));
            let _hooks = progress.hook_turn(&transcript.agent_session).await;
            if progress.last_ended(&transcript.agent_session) != ended {
                continue;
            }
            if !over {
                transcript.working().await?;
            }
            reading.judged.began.clear();
        }
        Ok(())
    }

    /// Tells delivery where the prompt stands, waking it where that has changed.
    fn tell(&self, judged: &Judged) {
        let standing = judged.prompt.standing();
        let before = std::mem::replace(&mut *self.standing.lock().unwrap_or_else(PoisonError::into_inner), standing);
        if standing != before {
            (self.wake)();
        }
    }
}

/// Follows a prompt's transcript until it is taken up, dropped, or the file is another.
async fn followed(prompt: &Weak<TypedPrompt>) -> Result<(), String> {
    let (path, mut at, mut follow) = {
        let Some(prompt) = prompt.upgrade() else { return Ok(()) };
        let Ok(transcript) = &prompt.transcript else { return Ok(()) };
        let mut reading = prompt.reading.lock().await;
        if !prompt.catch_up(&mut reading).await? {
            return Ok(());
        }
        let Some((source, _, listed)) = transcript.find().await? else { return Ok(()) };
        let from = reading.transcript.file(&listed.path).end();
        let follow = source.files.follow(&source.home.join(&listed.path), from).await.map_err(|error| error.to_string())?;
        prompt.current.store(true, Ordering::SeqCst);
        (listed.path, from, follow)
    };
    while let Some(bytes) = follow.next().await {
        let bytes = bytes.map_err(|error| error.to_string())?;
        let Some(prompt) = prompt.upgrade() else { return Ok(()) };
        let Ok(transcript) = &prompt.transcript else { return Ok(()) };
        let mut reading = prompt.reading.lock().await;
        let PromptReading { transcript: read, judged } = &mut *reading;
        read.take(transcript.launch.log(), &path, at, &bytes, &mut |record| prompt.see(&record, judged));
        prompt.note_busy(read);
        prompt.note_turn(&mut reading).await?;
        prompt.tell(&reading.judged);
        at += bytes.len() as u64;
        if prompt.standing() == Standing::TakenUp {
            return Ok(());
        }
    }
    Ok(())
}

/// Marks a prompt's last reading done, however it ends.
struct EndRead(Arc<TypedPrompt>);

impl Drop for EndRead {
    fn drop(&mut self) {
        *self.0.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(true);
        (self.0.wake)();
    }
}

impl Drop for TypedPrompt {
    fn drop(&mut self) {
        if let Some((_, task)) = self.following.get_mut().unwrap_or_else(PoisonError::into_inner).take() {
            task.abort();
        }
    }
}
