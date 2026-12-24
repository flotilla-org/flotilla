//! Whether a harness took up a turn typed into its terminal, for one whose transcript records it.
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
use flotilla_agent_connector::{PromptFate, PromptRecord, ThreadId};
use flotilla_resources::terminal_records::TerminalRecord;
use flotilla_session_log_shipper::{transcripts, ByteSource, Follow, SourceFile};
use futures::StreamExt;
use tokio::task::JoinHandle;
use tracing::{debug, Instrument};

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

/// The transcript of one launch whose harness records its prompts there.
pub(super) struct Transcript {
    state: Arc<ControllerRuntimeState>,
    launch: CrewLaunch,
    agent_session: String,
}

/// How far a transcript is read.
#[derive(Default)]
struct Reading {
    file: Option<ReadFile>,
    /// Where each transcript already there is read from; any other, from its start.
    from: BTreeMap<String, u64>,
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
    fn take(&mut self, launch: &CrewLaunch, path: &str, start: u64, bytes: &[u8], see: &mut (dyn FnMut(PromptRecord) + Send)) {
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
        for record in lines.split(|byte| *byte == b'\n').filter_map(|line| launch.log().prompt(line)) {
            see(record);
        }
    }
}

impl Transcript {
    /// Launch `launch`'s transcript: none where its harness's does not record prompts, and why it
    /// cannot be read where its launch does not say.
    fn of(state: &Arc<ControllerRuntimeState>, launch: &TerminalRecord) -> Option<Result<Self, Waiting>> {
        let adapter = &launch.agent()?.adapter;
        flotilla_protocol::agent_choice::session_logs(adapter).filter(|logs| logs.records_prompts())?;
        let agent_session = launch.agent_session.clone()?;
        Some(CrewLaunch::terminal_as_latest(launch).map(|launch| Self { state: Arc::clone(state), launch, agent_session }))
    }

    /// The harness and thread the session's hooks last named.
    fn identity(&self) -> Result<Option<(String, ThreadId)>, String> {
        let session = self.state.daemon.message_primitives().sessions().get(&self.agent_session)?;
        let identity = session.as_ref().and_then(|session| session.state().identity());
        identity.map(|(harness, thread)| Ok((harness.to_owned(), ThreadId::new(thread)?))).transpose()
    }

    /// The thread's transcript in the launch's vessel; none while it has none, or where the vessel's
    /// agent cannot follow a file.
    async fn find(&self) -> Result<Option<(Source, Follow, SourceFile)>, String> {
        let Some((_, thread)) = self.identity()? else { return Ok(None) };
        let Some(source) = transcript_source(&self.state, &self.launch).await? else { return Ok(None) };
        let follow = Follow::new(Arc::clone(&source.files), source.home.clone(), source.log.files(), thread);
        let file = follow.transcript().await.map_err(|error| error.to_string())?;
        Ok(file.map(|file| (source, follow, file)))
    }

    /// Reads on to where the transcript ends now: whether there is one.
    async fn catch_up(&self, reading: &mut Reading, see: &mut (dyn FnMut(PromptRecord) + Send)) -> Result<bool, String> {
        let Some((_, follow, file)) = self.find().await? else { return Ok(false) };
        loop {
            let from = reading.file(&file.path).end();
            if from >= file.len {
                return Ok(true);
            }
            let bytes = follow.read(&file, from, READ_BYTES).await.map_err(|error| error.to_string())?;
            if bytes.is_empty() {
                return Err(format!("{} ended before the length it was listed with", file.path));
            }
            reading.take(&self.launch, &file.path, from, &bytes, see);
            follow.release(&file, from + bytes.len() as u64).await;
        }
    }

    /// Reads the thread's log as the first fleet store that holds it has it.
    async fn shipped(&self, reading: &mut Reading, see: &mut (dyn FnMut(PromptRecord) + Send)) -> Result<(), String> {
        let Some((harness, thread)) = self.identity()? else { return Ok(()) };
        let key = stream_key(&harness, thread.as_str())?;
        for (_, store) in self.state.session_log_stores.get().into_iter().flatten() {
            let generations = flotilla_session_log_shipper::read(store.as_ref(), &key).await.map_err(|error| error.to_string())?;
            for generation in &generations {
                reading.take(&self.launch, &generation.file, generation.start, &generation.bytes, see);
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
    let Some(Ok(transcript)) = Transcript::of(state, launch) else { return Ok(None) };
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
    let why = CrewLaunch::terminal(launch).err()?;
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
    /// None of them is there.
    None,
    /// There is no transcript to tell yet, or ever.
    Unknown,
}

/// Which of the due `messages`, each its text and when it was sent, launch `launch`'s transcript
/// holds as one prompt. A prompt still queued by a line without its text is taken to be what was due
/// as it was queued: delivery types all that is due as one turn.
pub(super) async fn typings(
    state: &Arc<ControllerRuntimeState>,
    launch: &TerminalRecord,
    messages: &[(String, DateTime<Utc>)],
) -> Result<Typings, String> {
    let Some(Ok(transcript)) = Transcript::of(state, launch) else { return Ok(Typings::Unknown) };
    let texts: Vec<&str> = messages.iter().map(|(text, _)| text.as_str()).collect();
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
                together = record.joins(&texts);
            }
        })
        .await?;
    let due_by = |at: &DateTime<Utc>| -> Vec<usize> { (0..messages.len()).filter(|index| messages[*index].1 <= *at).collect() };
    let together = together.or_else(|| untexted.iter().map(due_by).find(|due| !due.is_empty()));
    Ok(match together {
        Some(together) => Typings::Together(together),
        None if read => Typings::None,
        None => Typings::Unknown,
    })
}

/// Which of `messages`, each its text and when it was sent, ended launch `launch` took up, as its
/// transcript says: its vessel's, or, once that is gone, the log shipped from it. None while its
/// vessel is there and cannot be read: the log shipped from it may lack its end.
pub(super) async fn taken_up(
    state: &Arc<ControllerRuntimeState>,
    launch: &TerminalRecord,
    messages: &[(String, DateTime<Utc>)],
) -> Result<Option<BTreeSet<usize>>, String> {
    let Some(Ok(transcript)) = Transcript::of(state, launch) else { return Ok(Some(BTreeSet::new())) };
    let mut taken = BTreeSet::new();
    let mut see = |record: PromptRecord| {
        if !matches!(record.fate, PromptFate::TakenUp { .. }) {
            return;
        }
        // An earlier message may have had the same text.
        let sent_by = |sent: &DateTime<Utc>| record.at.is_none_or(|at| sent.timestamp_millis() <= at.timestamp_millis());
        let due: Vec<usize> = (0..messages.len()).filter(|index| !taken.contains(index) && sent_by(&messages[*index].1)).collect();
        let texts: Vec<&str> = due.iter().map(|index| messages[*index].0.as_str()).collect();
        taken.extend(record.joins(&texts).into_iter().flatten().map(|index| due[index]));
    };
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
    /// [`unconfirmable`], of its launch: known once the turn is about to be typed.
    unconfirmable: OnceLock<String>,
    /// Why, where its vessel's agent turns out not to follow a file.
    blind: Option<String>,
    text: String,
    /// The turns with the same text typed into the launch before it and not seen taken up then.
    earlier: Vec<Earlier>,
    /// The one take-up in the transcript that is this prompt's, by its time.
    taken: Arc<OnceLock<Option<DateTime<Utc>>>>,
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

/// An earlier turn with the same text. A take-up counts for one turn: the earliest it can be.
struct Earlier {
    prompt: Weak<TypedPrompt>,
    taken: Arc<OnceLock<Option<DateTime<Utc>>>>,
}

impl Earlier {
    /// Whether the take-up `at` is this turn's, which it is now where the turn has none yet and is
    /// still held.
    fn takes(&self, at: Option<DateTime<Utc>>) -> bool {
        match (self.taken.get(), self.prompt.upgrade()) {
            (Some(taken), _) => *taken == at,
            (None, Some(prompt)) => prompt.take(at),
            (None, None) => false,
        }
    }
}

#[derive(Default)]
struct PromptReading {
    transcript: Reading,
    seen: Seen,
}

/// What a transcript has shown so far that a prompt is judged by.
#[derive(Default)]
struct Seen {
    /// For a prompt an earlier daemon typed, when the pool took it, if it says: the transcript may
    /// hold an older one of the same text. Both times are the vessel's clock's.
    taken_at: Option<Option<DateTime<Utc>>>,
    /// Whether the prompt was seen queued: one taken from the queue before that is another's.
    queued: bool,
    /// When each prompt was sent that was queued by a line without its text and is not seen taken up:
    /// this may be one of them, which the line that takes it up tells.
    untexted: BTreeSet<DateTime<Utc>>,
}

impl TypedPrompt {
    /// The turn `text` about to be typed into `launch`, where its harness's transcript records
    /// prompts. `held` are those typed into it before and not known to be received, in that order.
    pub(super) fn new<'a>(
        state: &Arc<ControllerRuntimeState>,
        launch: &TerminalRecord,
        text: &str,
        held: impl Iterator<Item = &'a Arc<Self>>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Arc<Self>> {
        Some(Arc::new(Self {
            transcript: Transcript::of(state, launch)?,
            unconfirmable: unrecorded(launch).map(OnceLock::from).unwrap_or_default(),
            blind: cannot_confirm(launch, CANNOT_FOLLOW),
            text: text.to_owned(),
            earlier: held
                .filter(|earlier| earlier.text == text)
                .map(|earlier| Earlier { prompt: Arc::downgrade(earlier), taken: Arc::clone(&earlier.taken) })
                .collect(),
            taken: Arc::default(),
            wake,
            reading: Default::default(),
            standing: Mutex::new(Standing::Unseen),
            following: Default::default(),
            current: AtomicBool::new(false),
            last: Default::default(),
        }))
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
    /// it.
    pub(super) async fn typing(&self) -> Result<(), String> {
        let mut reading = self.reading.lock().await;
        *reading = PromptReading::default();
        let Ok(transcript) = &self.transcript else { return Ok(()) };
        let Some(source) = transcript_source(&transcript.state, &transcript.launch).await? else {
            if let Some(why) = &self.blind {
                self.unconfirmable.get_or_init(|| why.clone());
            }
            return Ok(());
        };
        let files = transcripts(source.files.as_ref(), &source.home, source.log.files()).await.map_err(|error| error.to_string())?;
        reading.transcript.from = files.into_iter().flatten().map(|(_, _, file)| (file.path, file.len)).collect();
        Ok(())
    }

    /// The turn was typed `at` a time before, by the vessel's clock. Whether the transcript shows
    /// it lost: read to its end since then, it holds nothing of it.
    pub(super) async fn typed_before(&self, at: Option<DateTime<Utc>>) -> bool {
        let mut reading = self.reading.lock().await;
        *reading = PromptReading { seen: Seen { taken_at: Some(at), ..Default::default() }, ..Default::default() };
        match self.catch_up(&mut reading).await {
            Ok(read) => read && self.unconfirmable().is_none() && self.standing() == Standing::Unseen,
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
            let live = prompt.catch_up(&mut reading).await;
            if matches!(live, Ok(true)) {
                return;
            }
            debug!(session = %transcript.agent_session, ?live, "an ended launch's transcript is not in its vessel; reading its shipped log");
            let PromptReading { transcript: read, seen } = &mut *reading;
            if let Err(error) = transcript.shipped(read, &mut |record| prompt.see(&record, seen)).await {
                debug!(session = %transcript.agent_session, %error, "an ended launch's shipped log could not be read");
            }
        }));
        false
    }

    async fn catch_up(&self, reading: &mut PromptReading) -> Result<bool, String> {
        let transcript = self.transcript.as_ref().map_err(|why| (*why).to_owned())?;
        let PromptReading { transcript: read, seen } = reading;
        transcript.catch_up(read, &mut |record| self.see(&record, seen)).await
    }

    /// Judges the prompt by `record`, and wakes delivery where that changes its standing.
    fn see(&self, record: &PromptRecord, seen: &mut Seen) {
        let before = self.standing();
        let older = seen.taken_at.is_some_and(|taken_at| taken_at.is_none() || record.at < taken_at);
        if before == Standing::TakenUp || older {
            return;
        }
        let this = record.is(&self.text);
        let standing = match record.fate {
            PromptFate::Queued if record.text.is_none() => {
                seen.untexted.extend(record.at);
                Standing::Queued
            }
            PromptFate::Queued if this => {
                seen.queued = true;
                Standing::Queued
            }
            PromptFate::TakenUp { queued } => {
                let untexted = record.at.is_some_and(|at| seen.untexted.remove(&at));
                let taken = this && (!queued || seen.queued || untexted);
                if taken && !self.earlier.iter().any(|earlier| earlier.takes(record.at)) {
                    self.take(record.at);
                    return;
                }
                // The line without its text that this may have been was another prompt's.
                if !untexted || seen.queued || !seen.untexted.is_empty() {
                    return;
                }
                Standing::Unseen
            }
            PromptFate::Withdrawn if this || record.text.is_none() => Standing::Unseen,
            PromptFate::Queued | PromptFate::Withdrawn => return,
        };
        self.stand(standing);
    }

    /// Whether the take-up `at` is this prompt's: it is, unless another was before.
    fn take(&self, at: Option<DateTime<Utc>>) -> bool {
        let taken = *self.taken.get_or_init(|| at) == at;
        self.stand(Standing::TakenUp);
        taken
    }

    /// Stands the prompt as `standing`, unless it is taken up: that a later equal prompt's reading may
    /// have found meanwhile.
    fn stand(&self, standing: Standing) {
        let mut held = self.standing.lock().unwrap_or_else(PoisonError::into_inner);
        if *held == Standing::TakenUp || *held == standing {
            return;
        }
        *held = standing;
        drop(held);
        (self.wake)();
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
        let PromptReading { transcript: read, seen } = &mut *reading;
        read.take(&transcript.launch, &path, at, &bytes, &mut |record| prompt.see(&record, seen));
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
