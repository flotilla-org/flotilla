//! The task that keeps one stream shipped while its session runs.

use std::{
    future::Future,
    sync::Arc,
    time::{Duration, SystemTime},
};

use futures::StreamExt;
use tokio::{
    sync::{mpsc, oneshot, watch, Notify},
    task::JoinHandle,
    time::Instant,
};
use tracing::{Instrument, Span};

use crate::{
    follow::Followed,
    source::{ByteSource, SourceFile},
    stream::{FailedAt, ShipError, Stream},
};

/// When chunks are written: once `chunk_bytes` are waiting, once `flush_interval` has passed
/// with any waiting, or at a turn's end ([`Shipping::flush`]), whichever comes first. A harness
/// can write a turn's last lines just after reporting its end, so the first look after a turn's
/// end that finds lines waiting ships them too. The transcript is followed, and looked at `settle`
/// after something is appended to it, its session acts or it is another file. One that could not be
/// read, followed or shipped is tried again after `settle`, and twice as long after each failure
/// that follows, up to [`LONGEST_RETRY`]. `now` dates each flush in [`Progress`].
#[derive(Debug, Clone)]
pub struct Settings {
    pub chunk_bytes: usize,
    pub flush_interval: Duration,
    pub settle: Duration,
    pub now: fn() -> SystemTime,
}

impl Default for Settings {
    fn default() -> Self {
        Self { chunk_bytes: 256 * 1024, flush_interval: Duration::from_secs(30), settle: Duration::from_secs(1), now: SystemTime::now }
    }
}

const LONGEST_RETRY: Duration = Duration::from_secs(60);

/// Why a stream is not shipping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub at: FailedAt,
    pub said: String,
}

impl From<&ShipError> for Failure {
    fn from(error: &ShipError) -> Self {
        Self { at: error.at(), said: error.to_string() }
    }
}

/// How a stream's shipping stands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    /// The store's newest generation of the stream and its last chunk's sequence, once it
    /// holds one.
    pub generation: Option<u64>,
    pub seq: Option<u64>,
    /// Where in the transcript the store's last chunk ends.
    pub bytes: u64,
    /// When a flush last completed.
    pub flushed_at: Option<SystemTime>,
    /// Why the last flush or close failed, or the transcript was last unreadable; none once a
    /// flush succeeds, or an unreadable transcript is read again with nothing left to ship.
    pub failure: Option<Failure>,
    /// How many bytes of the transcript, as last read, no confirmed flush has shipped.
    pub unshipped: u64,
    /// This launch closed its generation.
    pub closed: bool,
}

impl Progress {
    fn of(stream: &Stream) -> Self {
        let mut progress = Self::default();
        progress.update(stream);
        progress
    }

    fn update(&mut self, stream: &Stream) {
        if let Some((generation, seq, end)) = stream.last_chunk() {
            (self.generation, self.seq, self.bytes) = (Some(generation), Some(seq), end);
        }
    }

    /// A flush or close ended, failing with `failed` or not.
    fn record(&mut self, stream: &Stream, failed: Option<&ShipError>, now: SystemTime) {
        self.update(stream);
        match failed {
            None => (self.flushed_at, self.failure, self.unshipped) = (Some(now), None, 0),
            Some(error) => self.failure = Some(error.into()),
        }
    }
}

enum Command {
    Flush(oneshot::Sender<Result<(), Failure>>),
    Close(oneshot::Sender<Result<(), ShipError>>),
}

/// What was asked of a stream while it was busy, answered by one flush or close.
#[derive(Default)]
struct Asked {
    flushes: Vec<oneshot::Sender<Result<(), Failure>>>,
    close: Option<oneshot::Sender<Result<(), ShipError>>>,
}

impl Asked {
    /// `first`, and all that is queued behind it up to a close, which ships every finished line too.
    fn with_queued(first: Command, queued: &mut mpsc::UnboundedReceiver<Command>) -> Self {
        let mut asked = Self::default();
        let mut next = Some(first);
        while let Some(command) = next {
            match command {
                Command::Flush(reply) => asked.flushes.push(reply),
                Command::Close(reply) => {
                    asked.close = Some(reply);
                    break;
                }
            }
            next = queued.try_recv().ok();
        }
        asked
    }
}

/// A stream being shipped. Dropping it stops the task without a close marker, as a daemon
/// stopping does: the next [`Stream::open`] for the same launch carries on where the store ends.
pub struct Shipping {
    commands: mpsc::UnboundedSender<Command>,
    source: Arc<dyn ByteSource>,
    acted: Arc<Notify>,
    task: JoinHandle<()>,
    progress: watch::Receiver<Progress>,
}

/// Ships `stream` from `source` until [`Shipping::close`] or the handle is dropped, in the span current
/// here: what it allocates counts for the operation that ships it.
pub fn spawn(mut stream: Stream, source: Arc<dyn ByteSource>, settings: Settings) -> Shipping {
    let (commands, mut received) = mpsc::unbounded_channel();
    let (progress, watched) = watch::channel(Progress::of(&stream));
    let (handle, acted) = (Arc::clone(&source), Arc::new(Notify::new()));
    let acts = Arc::clone(&acted);
    let shipping = async move {
        let mut flushed = Instant::now();
        let mut turn_ended = false;
        let mut following: Option<(SourceFile, Followed)> = None;
        // When it is next looked at, if nothing tells of it before.
        let mut look_at = Some(Instant::now());
        let mut failures = 0;
        let soon = |look_at: &mut Option<Instant>| {
            let settled = Instant::now() + settings.settle;
            *look_at = Some(look_at.map_or(settled, |at| at.min(settled)));
        };
        loop {
            let appended = async {
                match following.as_mut() {
                    Some((_, appends)) => appends.next().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                command = received.recv() => {
                    let Some(command) = command else { return };
                    let Asked { flushes, close } = Asked::with_queued(command, &mut received);
                    let result = match close {
                        Some(_) => stream.close(source.as_ref()).await,
                        None => stream.flush(source.as_ref()).await.map(drop),
                    };
                    progress.send_modify(|progress| {
                        progress.record(&stream, result.as_ref().err(), (settings.now)());
                        progress.closed = close.is_some() && result.is_ok();
                    });
                    for reply in flushes {
                        let _ = reply.send(result.as_ref().map(drop).map_err(Failure::from));
                    }
                    if let Some(reply) = close {
                        let _ = reply.send(result);
                        return;
                    }
                    (flushed, turn_ended) = (Instant::now(), true);
                    // A look that fell due during this one is not needed, and would hold up what is asked next.
                    look_at = Some(flushed + settings.settle);
                }
                () = acts.notified() => soon(&mut look_at),
                more = appended => {
                    if !matches!(more, Some(Ok(_))) {
                        following = None;
                    }
                    soon(&mut look_at);
                }
                () = tokio::time::sleep_until(look_at.unwrap_or_else(Instant::now)), if look_at.is_some() => {
                    look_at = None;
                    let mut failed = false;
                    let due = match source.transcript().await {
                        Ok(Some(file)) => {
                            if following.as_ref().is_none_or(|(followed, _)| followed.path != file.path) {
                                following = match source.follow(&file).await {
                                    Ok(appends) => Some((file.clone(), appends)),
                                    Err(error) => {
                                        tracing::debug!(stream = %stream.key().prefix(), %error, "session log: transcript not followed yet");
                                        failed = true;
                                        None
                                    }
                                };
                            }
                            let pending = stream.pending(&file);
                            let mut unread = false;
                            progress.send_if_modified(|progress| {
                                unread = progress.failure.as_ref().is_some_and(|failure| failure.at == FailedAt::Transcript);
                                let recovered = unread && pending == 0;
                                if recovered {
                                    progress.failure = None;
                                }
                                std::mem::replace(&mut progress.unshipped, pending) != pending || recovered
                            });
                            let due = pending >= settings.chunk_bytes as u64
                                || (pending > 0 && (unread || turn_ended || flushed.elapsed() >= settings.flush_interval));
                            if pending > 0 && !due {
                                look_at = Some(flushed + settings.flush_interval);
                            }
                            due
                        }
                        Ok(None) => {
                            // Its harness writes it before it tells of its first turn.
                            following = None;
                            // Read again, and there is nothing to ship.
                            progress.send_if_modified(|progress| {
                                let unread = progress.failure.take_if(|failure| failure.at == FailedAt::Transcript).is_some();
                                std::mem::take(&mut progress.unshipped) > 0 || unread
                            });
                            false
                        }
                        Err(error) => {
                            failed = true;
                            following = None;
                            let failure = Failure::from(&ShipError::Source(error));
                            progress.send_if_modified(|progress| {
                                let changed = progress.failure.as_ref() != Some(&failure);
                                if changed {
                                    tracing::warn!(stream = %stream.key().prefix(), error = %failure.said, "session log: transcript unreadable");
                                    progress.failure = Some(failure);
                                }
                                changed
                            });
                            false
                        }
                    };
                    if due {
                        // A failed flush moved nothing on; the next look tries again.
                        let result = stream.flush(source.as_ref()).await;
                        match &result {
                            Ok(_) => (flushed, turn_ended) = (Instant::now(), false),
                            Err(error) => {
                                failed = true;
                                tracing::warn!(stream = %stream.key().prefix(), %error, "session log: flush failed");
                            }
                        }
                        progress.send_modify(|progress| progress.record(&stream, result.as_ref().err(), (settings.now)()));
                    }
                    failures = if failed { failures + 1 } else { 0 };
                    if failed {
                        let retry = settings.settle.saturating_mul(1 << (failures - 1).min(16)).min(LONGEST_RETRY.max(settings.settle));
                        look_at = Some(Instant::now() + retry);
                    }
                }
            }
        }
    };
    let task = tokio::spawn(shipping.instrument(Span::current()));
    Shipping { commands, source: handle, acted, task, progress: watched }
}

impl Shipping {
    /// How the stream's shipping stands, kept current until after it closes.
    pub fn progress(&self) -> watch::Receiver<Progress> {
        self.progress.clone()
    }

    /// The stream's session did something, as at a turn's start: see [`ByteSource::acted`].
    pub fn acted(&self) {
        self.source.acted();
        self.acted.notify_one();
    }

    /// Ships every finished line now, as at a turn's end. It is asked for at once and answered by what
    /// this returns, which holds nothing of the stream: those asked for while the stream is busy are
    /// answered together.
    pub fn flush(&self) -> impl Future<Output = Result<(), Failure>> + use<> {
        let (reply, answer) = oneshot::channel();
        // Where its task has stopped, the answer says so.
        let _ = self.commands.send(Command::Flush(reply));
        async move { answer.await.unwrap_or_else(|_| Err(Failure::from(&ShipError::Stopped))) }
    }

    /// Ships every finished line and closes this launch's generation, then stops.
    pub async fn close(self) -> Result<(), ShipError> {
        self.acted();
        let (reply, answer) = oneshot::channel();
        self.commands.send(Command::Close(reply)).map_err(|_| ShipError::Stopped)?;
        let result = answer.await.map_err(|_| ShipError::Stopped)?;
        let _ = self.task.await;
        result
    }
}
