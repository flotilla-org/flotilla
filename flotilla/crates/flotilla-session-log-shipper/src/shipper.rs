//! The task that keeps one stream shipped while its session runs.

use std::{sync::Arc, time::Duration};

use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{Instant, MissedTickBehavior},
};

use crate::{
    source::ByteSource,
    stream::{ShipError, Stream},
};

/// When chunks are written: once `chunk_bytes` are waiting, once `flush_interval` has passed
/// with any waiting, or at a turn's end ([`Shipping::flush`]), whichever comes first. The
/// transcript is looked at every `poll_interval`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub chunk_bytes: usize,
    pub flush_interval: Duration,
    pub poll_interval: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self { chunk_bytes: 256 * 1024, flush_interval: Duration::from_secs(30), poll_interval: Duration::from_secs(1) }
    }
}

enum Command {
    Flush(oneshot::Sender<Result<u64, ShipError>>),
    Close(oneshot::Sender<Result<(), ShipError>>),
}

/// A stream being shipped. Dropping it stops the task without a close marker, as a daemon
/// stopping does: the next [`Stream::open`] for the same launch carries on where the store ends.
pub struct Shipping {
    commands: mpsc::Sender<Command>,
    task: JoinHandle<()>,
}

/// Ships `stream` from `source` until [`Shipping::close`] or the handle is dropped.
pub fn spawn(mut stream: Stream, source: Arc<dyn ByteSource>, settings: Settings) -> Shipping {
    let (commands, mut received) = mpsc::channel(4);
    let task = tokio::spawn(async move {
        let mut flushed = Instant::now();
        let mut poll = tokio::time::interval(settings.poll_interval);
        poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                command = received.recv() => match command {
                    None => return,
                    Some(Command::Flush(reply)) => {
                        let result = stream.flush(source.as_ref()).await;
                        flushed = Instant::now();
                        let _ = reply.send(result);
                    }
                    Some(Command::Close(reply)) => {
                        let _ = reply.send(stream.close(source.as_ref()).await);
                        return;
                    }
                },
                _ = poll.tick() => {
                    let due = match source.transcript().await {
                        Ok(Some(file)) => {
                            let pending = stream.pending(&file);
                            pending >= settings.chunk_bytes as u64 || (pending > 0 && flushed.elapsed() >= settings.flush_interval)
                        }
                        Ok(None) => false,
                        Err(error) => {
                            tracing::warn!(stream = %stream.key().prefix(), %error, "session log: transcript unreadable");
                            false
                        }
                    };
                    if due {
                        // A failed flush moved nothing on; the next poll tries again.
                        match stream.flush(source.as_ref()).await {
                            Ok(_) => flushed = Instant::now(),
                            Err(error) => tracing::warn!(stream = %stream.key().prefix(), %error, "session log: flush failed"),
                        }
                    }
                }
            }
        }
    });
    Shipping { commands, task }
}

impl Shipping {
    /// Ships every finished line now, as at a turn's end.
    pub async fn flush(&self) -> Result<u64, ShipError> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(Command::Flush(reply)).await.map_err(|_| ShipError::Stopped)?;
        answer.await.map_err(|_| ShipError::Stopped)?
    }

    /// Ships every finished line and closes this launch's generation, then stops.
    pub async fn close(self) -> Result<(), ShipError> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(Command::Close(reply)).await.map_err(|_| ShipError::Stopped)?;
        let result = answer.await.map_err(|_| ShipError::Stopped)?;
        let _ = self.task.await;
        result
    }
}
