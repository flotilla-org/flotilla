//! Whether a harness took up a turn typed into its terminal, for one whose transcript records it.
//!
//! The transcript is found and read as session log shipping does: through the vessel's agent while
//! the launch runs, or, once its vessel is gone, from the log shipped to the fleet stores.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, PoisonError, Weak,
};

use chrono::{DateTime, Utc};
use flotilla_agent_connector::{PromptFate, PromptRecord, ThreadId};
use flotilla_resources::terminal_records::TerminalRecord;
use flotilla_session_log_shipper::{ByteSource, Follow, SourceFile};
use futures::StreamExt;
use tokio::task::JoinHandle;
use tracing::{debug, Instrument};

use super::session_logs::{crew_source, stream_key, CrewLaunch, Source, Waiting};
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
}

struct ReadFile {
    path: String,
    /// Where the unfinished last line starts.
    line: u64,
    unfinished: Vec<u8>,
    /// Whether the file is read from its start.
    whole: bool,
}

impl ReadFile {
    fn end(&self) -> u64 {
        self.line + self.unfinished.len() as u64
    }
}

impl Reading {
    /// The file at `path`, read from its start where it is not the one being read.
    fn file(&mut self, path: &str) -> &mut ReadFile {
        if self.file.as_ref().is_none_or(|file| file.path != path) {
            self.file = Some(ReadFile { path: path.to_owned(), line: 0, unfinished: Vec::new(), whole: true });
        }
        self.file.as_mut().expect("the file being read")
    }

    /// Takes `bytes` of the transcript at `path` from offset `start`, but for those read already,
    /// and shows `see` each prompt its finished lines record, with whether the file is read whole.
    fn take(&mut self, launch: &CrewLaunch, path: &str, start: u64, bytes: &[u8], see: &mut (dyn FnMut(PromptRecord, bool) + Send)) {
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
            see(record, file.whole);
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
        Some(CrewLaunch::terminal(launch).map(|launch| Self { state: Arc::clone(state), launch, agent_session }))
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
        let Some(source) = crew_source(&self.state, &self.launch).await? else { return Ok(None) };
        let follow = Follow::new(Arc::clone(&source.files), source.home.clone(), source.log.files(), thread);
        let file = follow.transcript().await.map_err(|error| error.to_string())?;
        Ok(file.map(|file| (source, follow, file)))
    }

    /// Reads on to where the transcript ends now: whether there is one.
    async fn catch_up(&self, reading: &mut Reading, see: &mut (dyn FnMut(PromptRecord, bool) + Send)) -> Result<bool, String> {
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
    async fn shipped(&self, reading: &mut Reading, see: &mut (dyn FnMut(PromptRecord, bool) + Send)) -> Result<(), String> {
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

/// What a launch's transcript says of messages due to it that an earlier daemon may have typed.
pub(super) enum Typings {
    /// These, by their indexes, are one prompt there: typed together, if they were, under one key.
    Together(Vec<usize>),
    /// None of them is there.
    None,
    /// There is no transcript to tell yet, or ever.
    Unknown,
}

/// Which of the due `texts` launch `launch`'s transcript holds as one prompt.
pub(super) async fn typings(state: &Arc<ControllerRuntimeState>, launch: &TerminalRecord, texts: &[String]) -> Result<Typings, String> {
    let Some(Ok(transcript)) = Transcript::of(state, launch) else { return Ok(Typings::Unknown) };
    let mut together = None;
    let read = transcript
        .catch_up(&mut Reading::default(), &mut |record, _| {
            if together.is_none() {
                together = record.joins(texts);
            }
        })
        .await?;
    Ok(match together {
        Some(together) => Typings::Together(together),
        None if read => Typings::None,
        None => Typings::Unknown,
    })
}

/// One turn typed into one launch, and what the launch's transcript has said of it since.
pub(super) struct TypedPrompt {
    transcript: Result<Transcript, Waiting>,
    text: String,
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
    /// When the prompt was typed: a file read whole may hold an older one of the same text.
    typed_at: Option<DateTime<Utc>>,
    /// Whether the prompt was seen queued: one taken from the queue before that is another's.
    queued: bool,
}

impl TypedPrompt {
    /// The turn `text` about to be typed into `launch`, where its harness's transcript records
    /// prompts.
    pub(super) fn new(
        state: &Arc<ControllerRuntimeState>,
        launch: &TerminalRecord,
        text: &str,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Arc<Self>> {
        Some(Arc::new(Self {
            transcript: Transcript::of(state, launch)?,
            text: text.to_owned(),
            wake,
            reading: Default::default(),
            standing: Mutex::new(Standing::Unseen),
            following: Default::default(),
            current: AtomicBool::new(false),
            last: Default::default(),
        }))
    }

    pub(super) fn standing(&self) -> Standing {
        *self.standing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the transcript, followed up to now, holds nothing of the prompt.
    pub(super) fn lost(&self) -> bool {
        self.current.load(Ordering::SeqCst) && self.standing() == Standing::Unseen
    }

    /// The turn is typed next: only what the transcript records from here on is of it.
    pub(super) async fn typing(&self, now: DateTime<Utc>) {
        let mut reading = self.reading.lock().await;
        *reading = PromptReading { typed_at: Some(now), ..Default::default() };
        let Ok(transcript) = &self.transcript else { return };
        match transcript.find().await {
            Ok(Some((_, _, file))) => {
                reading.transcript.file = Some(ReadFile { path: file.path, line: file.len, unfinished: Vec::new(), whole: false });
            }
            Ok(None) => {}
            Err(error) => {
                debug!(session = %transcript.agent_session, %error, "the transcript could not be read as a turn was typed");
            }
        }
    }

    /// The turn was typed `at` a time before, by the vessel's clock. Whether the transcript shows
    /// it lost: read to its end since then, it holds nothing of it.
    pub(super) async fn typed_before(&self, at: Option<DateTime<Utc>>) -> bool {
        let mut reading = self.reading.lock().await;
        *reading = PromptReading { typed_at: at, ..Default::default() };
        match self.catch_up(&mut reading).await {
            Ok(read) => read && self.standing() == Standing::Unseen,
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
            let PromptReading { transcript: read, typed_at, queued } = &mut *reading;
            if let Err(error) = transcript.shipped(read, &mut |record, whole| prompt.see(&record, whole, *typed_at, queued)).await {
                debug!(session = %transcript.agent_session, %error, "an ended launch's shipped log could not be read");
            }
        }));
        false
    }

    async fn catch_up(&self, reading: &mut PromptReading) -> Result<bool, String> {
        let transcript = self.transcript.as_ref().map_err(|why| (*why).to_owned())?;
        let PromptReading { transcript: read, typed_at, queued } = reading;
        transcript.catch_up(read, &mut |record, whole| self.see(&record, whole, *typed_at, queued)).await
    }

    /// Judges the prompt by `record`, and wakes delivery where that changes its standing.
    fn see(&self, record: &PromptRecord, whole: bool, typed_at: Option<DateTime<Utc>>, queued: &mut bool) {
        let before = self.standing();
        let older = whole && (typed_at.is_none() || record.at < typed_at);
        if before == Standing::TakenUp || older || !record.is(&self.text) {
            return;
        }
        let standing = match record.fate {
            PromptFate::Queued => {
                *queued = true;
                Standing::Queued
            }
            PromptFate::TakenUp { queued: true } if !*queued => return,
            PromptFate::TakenUp { .. } => Standing::TakenUp,
            PromptFate::Withdrawn => Standing::Unseen,
        };
        if standing != before {
            *self.standing.lock().unwrap_or_else(PoisonError::into_inner) = standing;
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
        let PromptReading { transcript: read, typed_at, queued } = &mut *reading;
        read.take(&transcript.launch, &path, at, &bytes, &mut |record, whole| prompt.see(&record, whole, *typed_at, queued));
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
