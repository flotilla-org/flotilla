//! A shared writer's own checkpoints ([`super::Shared`]).
//!
//! SQLite's automatic checkpoint is replaced by one the writer runs after a commit leaves the
//! write-ahead log at [`WalPolicy::checkpoint_pages`] or more, in PASSIVE mode so it never waits
//! on a reader. Running it here lets the writer see what it did: how many frames the log holds
//! and how many it copied back. A reader holding a read transaction on another connection pins
//! the frames after its snapshot, so a checkpoint cannot complete and the log grows until the
//! reader ends. Those starved checkpoints are counted in [`WalCheckpoints`] and logged.
//!
//! A commit that alone fills the log that far is a bulk one, and copying it back takes about as long
//! as it did. That checkpoint runs on a thread and a connection of its own, beside later writes, so
//! they do not wait for it. Under small commits it stays the writer's: one always beside them might
//! never catch up, and the log would grow.
//!
//! The log file keeps its high-water size after a checkpoint unless `journal_size_limit` is set:
//! with it, the first commit after the log restarts truncates the file to the limit.

use std::{
    cell::Cell,
    ffi::c_int,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
};

use rusqlite::{Connection, OpenFlags, hooks::Wal};

use super::{settle, statement::error};
use crate::Error;

/// When the writer checkpoints and how large the log file may stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalPolicy {
    /// Log frames (one page each) after a commit at which the writer checkpoints: SQLite's own
    /// automatic threshold, about 4 MB of 4 KiB pages.
    pub checkpoint_pages: u32,
    /// Bytes the log file is truncated to once it restarts: four times the log at a checkpoint,
    /// so a store at its usual rate never truncates, while a burst or a starved run gives back
    /// all but this once the log is checkpointed.
    pub size_limit: u64,
    /// Consecutive checkpoints that could not complete before the writer warns; it warns again
    /// each time the run doubles.
    pub warn_after_starved: u32,
}

impl Default for WalPolicy {
    fn default() -> Self {
        Self { checkpoint_pages: 1000, size_limit: 16 * 1024 * 1024, warn_after_starved: 32 }
    }
}

/// What the writer's checkpoints found, shared with whoever exports it.
#[derive(Debug, Default)]
pub struct WalCheckpoints {
    frames: AtomicU64,
    uncheckpointed: AtomicU64,
    complete: AtomicU64,
    starved: AtomicU64,
    /// Checkpoints in a row that could not complete.
    starved_run: AtomicU64,
}

/// One reading of [`WalCheckpoints`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WalReading {
    /// Frames in the log at the last checkpoint.
    pub frames: u64,
    /// Frames the last checkpoint could not copy back to the database, because a reader holds them.
    pub uncheckpointed: u64,
    /// Checkpoints that copied back the whole log.
    pub complete: u64,
    /// Checkpoints that could not, since the store opened.
    pub starved: u64,
}

impl WalCheckpoints {
    pub fn reading(&self) -> WalReading {
        WalReading {
            frames: self.frames.load(Ordering::Relaxed),
            uncheckpointed: self.uncheckpointed.load(Ordering::Relaxed),
            complete: self.complete.load(Ordering::Relaxed),
            starved: self.starved.load(Ordering::Relaxed),
        }
    }
}

thread_local! {
    /// The log's frames after this thread's last commit on a connection that owns its checkpoints.
    /// SQLite calls the hook on the committing thread, inside the commit, so the commit that
    /// clears it and reads it back sees only its own.
    static LOG_FRAMES: Cell<c_int> = const { Cell::new(0) };
}

fn note_frames(_: &Wal, frames: c_int) -> rusqlite::Result<()> {
    LOG_FRAMES.with(|cell| cell.set(frames));
    Ok(())
}

/// A checkpoint beside the writer, until it is waited for.
#[derive(Debug, Default)]
pub(super) struct Aside(Mutex<Option<JoinHandle<()>>>);

impl Aside {
    /// Waits for the one under way, if there is one.
    pub(super) fn wait(&self) {
        if let Some(running) = self.0.lock().unwrap_or_else(PoisonError::into_inner).take() {
            drop(running.join());
        }
    }

    fn running(&self) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).as_ref().is_some_and(|running| !running.is_finished())
    }
}

/// The writer's checkpointing of one connection.
pub(super) struct Checkpointer {
    path: PathBuf,
    policy: WalPolicy,
    checkpoints: Arc<WalCheckpoints>,
    /// The log's frames after the last commit.
    frames: u32,
    aside: Arc<Aside>,
}

impl Checkpointer {
    /// Takes over the checkpoints of `conn`, which is to `path`: sets its size limit and replaces its
    /// automatic checkpoint with the commit hook [`Checkpointer::committed`] reads.
    pub(super) fn own(conn: &Connection, path: PathBuf, policy: WalPolicy) -> rusqlite::Result<Self> {
        conn.pragma_update(None, "journal_size_limit", i64::try_from(policy.size_limit).unwrap_or(i64::MAX))?;
        // Replaces the automatic checkpoint's hook: SQLite keeps one per connection.
        conn.wal_hook(Some(note_frames));
        Ok(Self { path, policy, checkpoints: Arc::default(), frames: 0, aside: Arc::default() })
    }

    pub(super) fn checkpoints(&self) -> Arc<WalCheckpoints> {
        Arc::clone(&self.checkpoints)
    }

    pub(super) fn aside(&self) -> Arc<Aside> {
        Arc::clone(&self.aside)
    }

    /// Called just before a commit, so the frames read after it are that commit's.
    pub(super) fn committing(&self) {
        LOG_FRAMES.with(|cell| cell.set(0));
    }

    /// Called after a commit: checkpoints once the log has reached the policy's frames. A failed
    /// checkpoint is logged; the commit stands.
    pub(super) fn committed(&mut self, conn: &Connection) {
        let frames = u32::try_from(LOG_FRAMES.with(|cell| cell.replace(0))).unwrap_or(0);
        if frames == 0 {
            return;
        }
        // Fewer than before: the log began again.
        let added = frames.checked_sub(self.frames).unwrap_or(frames);
        self.frames = frames;
        if frames < self.policy.checkpoint_pages || self.aside.running() {
            return;
        }
        if added < self.policy.checkpoint_pages || !self.begin_aside() {
            self.checkpoints.run(conn, self.policy);
        }
    }

    /// Checkpoints on a thread of its own: whether one was begun.
    fn begin_aside(&self) -> bool {
        let (path, checkpoints, policy) = (self.path.clone(), Arc::clone(&self.checkpoints), self.policy);
        let logging = tracing::dispatcher::get_default(Clone::clone);
        let run = move || {
            tracing::dispatcher::with_default(&logging, || {
                let access = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
                let opened = Connection::open_with_flags(&path, access).map_err(error);
                match opened.and_then(|conn| settle(&conn).map(|()| conn)) {
                    Ok(conn) => checkpoints.run(&conn, policy),
                    Err(error) => failed(&error),
                }
            });
        };
        self.aside.wait();
        let begun = thread::Builder::new().name("wal checkpoint".into()).spawn(run).ok();
        let mut running = self.aside.0.lock().unwrap_or_else(PoisonError::into_inner);
        *running = begun;
        running.is_some()
    }
}

impl Drop for Checkpointer {
    /// Nothing touches the file once its writer has ended.
    fn drop(&mut self) {
        self.aside.wait();
    }
}

fn failed(error: &Error) {
    tracing::warn!(%error, "write-ahead log checkpoint failed");
}

impl WalCheckpoints {
    fn run(&self, conn: &Connection, policy: WalPolicy) {
        let result = conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?))
        });
        match result {
            Ok((busy, log, copied)) => self.record(policy, busy != 0, log, copied),
            Err(source) => failed(&error(source)),
        }
    }

    fn record(&self, policy: WalPolicy, busy: bool, log: i64, copied: i64) {
        let log = u64::try_from(log).unwrap_or(0);
        let left = log.saturating_sub(u64::try_from(copied).unwrap_or(0));
        self.frames.store(log, Ordering::Relaxed);
        self.uncheckpointed.store(left, Ordering::Relaxed);
        let after = u64::from(policy.warn_after_starved.max(1));
        if !busy && left == 0 {
            self.complete.fetch_add(1, Ordering::Relaxed);
            let starved = self.starved_run.swap(0, Ordering::Relaxed);
            if starved >= after {
                tracing::info!(starved, frames = log, "write-ahead log checkpoint completed once readers released the log");
            }
            return;
        }
        self.starved.fetch_add(1, Ordering::Relaxed);
        let starved = self.starved_run.fetch_add(1, Ordering::Relaxed) + 1;
        if starved.is_multiple_of(after) && (starved / after).is_power_of_two() {
            tracing::warn!(
                starved,
                frames = log,
                uncheckpointed = left,
                "write-ahead log checkpoints are not completing: another connection to the file is reading it, so the log grows until it ends"
            );
        }
    }
}
