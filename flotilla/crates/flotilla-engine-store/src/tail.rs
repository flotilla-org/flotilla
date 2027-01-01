//! Waiting for more of an engine log from async code (#5081): a [`Tail`] wakes once the log's
//! writer commits past a position, never on a timer, so a follower served page by page waits
//! between pages without a thread of its own and without holding a read.

use std::sync::Arc;

use flotilla_schema::engine::{AppendListener, EntryLog, LogError};
use tokio::sync::Notify;

/// Wakes waiters on any log of one [`EntryLog`] after each commit that moves it.
pub struct Tail {
    notify: Arc<Notify>,
    /// Held so the log keeps telling this tail; the log holds it weakly.
    _listener: Arc<AppendListener>,
}

impl Tail {
    pub fn new(log: &dyn EntryLog) -> Tail {
        let notify = Arc::new(Notify::new());
        let woken = Arc::clone(&notify);
        let listener: Arc<AppendListener> = Arc::new(move |_: &str, _: u64| woken.notify_waiters());
        log.listen(Arc::downgrade(&listener));
        Tail { notify, _listener: listener }
    }

    /// Waits until `name`'s next position is past `next`, and returns it.
    pub async fn wait(&self, log: &dyn EntryLog, name: &str, next: u64) -> Result<u64, LogError> {
        loop {
            // Registered before the log is read, so a commit between the read and the wait wakes it.
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let now = log.info(name)?.map_or(1, |info| info.next);
            if now > next {
                return Ok(now);
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use flotilla_schema::{
        engine::{Batch, Entry, EntryLog},
        By, ChangeHeader, Timestamp,
    };
    use flotilla_schema_sqlite::{SharedOptions, SqliteLog};

    use super::Tail;

    fn change(seq: u64) -> Entry {
        Entry::Change(ChangeHeader {
            home: "alpha".into(),
            seq,
            writer: "writer".into(),
            at: Timestamp(seq as i64),
            items: Vec::new(),
            by: By::Nobody,
        })
    }

    // Behaviour: a waiter for a log past a position wakes once a commit moves the log past it, and
    // not before; a log already past the position answers at once.
    #[tokio::test]
    async fn a_tail_wakes_once_the_log_moves_past_the_position() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let log: Arc<SqliteLog> = Arc::new(SqliteLog::open(&dir.path().join("engine.sqlite"), SharedOptions::default()).expect("open"));
        let tail = Arc::new(Tail::new(&*log));
        let waiting = {
            let (log, tail) = (Arc::clone(&log), Arc::clone(&tail));
            tokio::spawn(async move { tail.wait(&*log, "alpha", 1).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiting.is_finished(), "nothing was written");
        let writer = Arc::clone(&log);
        tokio::task::spawn_blocking(move || {
            writer.append(Batch { log: "alpha".into(), expected: 1, term: 1, entries: vec![change(1), change(2)] })
        })
        .await
        .expect("writer")
        .expect("append");
        let next = tokio::time::timeout(Duration::from_secs(10), waiting).await.expect("woken").expect("task").expect("wait");
        assert_eq!(next, 3);
        assert_eq!(tail.wait(&*log, "alpha", 2).await.expect("wait"), 3, "already past");
    }
}
