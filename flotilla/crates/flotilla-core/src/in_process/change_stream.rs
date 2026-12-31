//! A round of this store's own log for one request. The producer retains a consistent WAL read
//! cut and queues two frames; the request reads them, and a request that leaves ends the round. A
//! tail round is held open until the home's log advances past the follower's cursor, or for
//! [`HOLD`] when it does not, so a follower starts its next round as soon as one ends and hears
//! each entry as it is committed, with no polling.
//! See the [implementation choice](https://github.com/flotilla-org/flotilla/blob/main/docs/implementation-choices/change-stream.md).

use flotilla_engine_store::{
    store::StoreError,
    stream::{CommitListener, Committed, Frame, Service},
};
use flotilla_schema::{
    reads::{carry, operation},
    Timestamp,
};
use std::{sync::Arc, time::Duration};
use tokio::sync::{mpsc, Semaphore};
use tracing::Instrument;

pub(super) struct Rounds {
    workers: Arc<Semaphore>,
}
impl Default for Rounds {
    fn default() -> Self {
        Self { workers: Arc::new(Semaphore::new(MAX_ROUNDS)) }
    }
}
/// How long the producer waits for its request to take a frame before it ends the round.
const DEADLINE: Duration = Duration::from_secs(15);
/// How long a tail round waits for an entry before it ends with a keepalive: within the
/// follower's frame deadline, so a quiet home still proves its link. A busy home has a worker
/// free again within it.
pub const HOLD: Duration = Duration::from_secs(10);

/// The home's time when a round takes its read cut, after any hold.
pub(super) type Now = Arc<dyn Fn() -> Timestamp + Send + Sync>;
// The whole-home mesh currently sizes for a few hosts. Reserve the blocking pool for
// other SQLite users. A round's worker keeps its permit until it exits.
const MAX_ROUNDS: usize = 16;

impl Rounds {
    /// A round of this store's own log after `after` (a snapshot when absent): its encoded frames,
    /// the last a keepalive, or a failure saying why the round ended. Dropping the receiver ends
    /// the round.
    pub(super) fn open(&self, service: Arc<Service>, after: Option<u64>, now: Now) -> Result<mpsc::Receiver<Vec<u8>>, String> {
        let permit = Arc::clone(&self.workers).try_acquire_owned().map_err(|_| "change-stream workers busy")?;
        let (tx, rx) = mpsc::channel(2);
        let serving = async move {
            let failed = |message: String| Frame::Failure { message }.encode().map_err(|error| error.to_string());
            // A request that leaves while the round is held ends it.
            let held = tokio::select! {
                held = hold(&service, after) => held,
                () = tx.closed() => return,
            };
            if let Err(error) = held {
                if let Ok(frame) = failed(error) {
                    let _ = tokio::time::timeout(DEADLINE, tx.send(frame)).await;
                }
                return;
            }
            let (frames, mut incoming) = mpsc::channel(2);
            let worker = tokio::task::spawn_blocking(carry(move || {
                let _permit = permit;
                service.serve(after, now(), |bytes| {
                    frames.blocking_send(bytes.to_vec()).map_err(|_| StoreError::Stream("change-stream request closed".into()))
                })
            }));
            while let Some(frame) = incoming.recv().await {
                if !matches!(tokio::time::timeout(DEADLINE, tx.send(frame)).await, Ok(Ok(()))) {
                    return;
                }
            }
            if let Err(error) = worker.await.map_err(|e| e.to_string()).and_then(|result| result.map_err(|e| e.to_string())) {
                if let Ok(frame) = failed(error) {
                    let _ = tokio::time::timeout(DEADLINE, tx.send(frame)).await;
                }
            }
        };
        tokio::spawn(serving.instrument(operation("change stream")));
        Ok(rx)
    }
}

/// Holds a tail round open until this store's own log passes `after`, or [`HOLD`] passes. It
/// waits on the store's commits that move the home, not a timer, and holds no thread while it
/// waits. A snapshot round (`after` absent) is not held.
async fn hold(service: &Arc<Service>, after: Option<u64>) -> Result<(), String> {
    let Some(after) = after else { return Ok(()) };
    let home = service.home().to_owned();
    let wake = Arc::new(tokio::sync::Notify::new());
    let listener: Arc<CommitListener> = {
        let (wake, home) = (Arc::clone(&wake), home.clone());
        Arc::new(move |committed: &Committed<'_>| {
            if committed.moved(&home) {
                wake.notify_one()
            }
        })
    };
    service.on_commit(Arc::downgrade(&listener));
    let until = tokio::time::Instant::now() + HOLD;
    loop {
        let read = Arc::clone(service);
        let home = home.clone();
        let last = tokio::task::spawn_blocking(carry(move || read.last_sequence(&home)))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        if last > after {
            return Ok(());
        }
        tokio::select! {
            () = wake.notified() => {}
            () = tokio::time::sleep_until(until) => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flotilla_schema::KindRegistry;

    fn at(stamp: i64) -> Now {
        Arc::new(move || Timestamp(stamp))
    }

    async fn frames(mut round: mpsc::Receiver<Vec<u8>>) -> Vec<Frame> {
        let mut frames = Vec::new();
        while let Some(frame) = round.recv().await {
            frames.push(Frame::decode(&frame).unwrap());
        }
        frames
    }

    // A snapshot round of an empty home is its cut and its keepalive; the rounds open at once are
    // bounded, and a round whose request left frees its worker.
    #[tokio::test]
    async fn rounds_are_bounded_and_a_left_round_frees_its_worker() {
        let dir = tempfile::tempdir().unwrap();
        let service = Arc::new(Service::open(&dir.path().join("home.db"), "home", KindRegistry::new()).unwrap());
        let rounds = Rounds::default();
        let frames = frames(rounds.open(Arc::clone(&service), None, at(1)).unwrap()).await;
        assert!(matches!(frames.as_slice(), [Frame::Begin { .. }, Frame::End { .. }, Frame::Keepalive { .. }]), "{frames:?}");
        // Tail rounds of a quiet home are held, each keeping its worker.
        let held: Vec<_> = (0..MAX_ROUNDS).map(|_| rounds.open(Arc::clone(&service), Some(0), at(1)).unwrap()).collect();
        tokio::task::yield_now().await;
        let busy = rounds.open(Arc::clone(&service), Some(0), at(1));
        assert_eq!(busy.err().as_deref(), Some("change-stream workers busy"));
        drop(held);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(round) = rounds.open(Arc::clone(&service), None, at(1)) {
                assert!(matches!(self::frames(round).await.last(), Some(Frame::Keepalive { .. })));
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "a left round keeps its worker");
            tokio::task::yield_now().await;
        }
    }

    // A source failure ends the round with a failure frame saying why.
    #[tokio::test]
    async fn a_source_failure_is_the_rounds_last_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("home.db");
        let service = Arc::new(Service::open(&path, "home", KindRegistry::new()).unwrap());
        service
            .with_store(|store| {
                let mut write = store.write()?;
                write.open_change(&flotilla_schema::NewChange::new("test", Timestamp(1)))?;
                write.commit()
            })
            .unwrap();
        rusqlite::Connection::open(&path).unwrap().execute_batch("DROP TABLE entry").unwrap();
        let rounds = Rounds::default();
        let frames = frames(rounds.open(service, Some(0), at(1)).unwrap()).await;
        let Some(Frame::Failure { message }) = frames.last() else { panic!("a failure: {frames:?}") };
        assert!(message.contains("no such table: entry"), "{message}");
    }
}
