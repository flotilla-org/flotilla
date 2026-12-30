//! A store many threads write at once.
//!
//! One thread owns the only connection that writes. It takes every job waiting when it is free, runs
//! each in a part of one transaction, commits once and so flushes once, and only then answers: a job
//! that fails undoes its own part and leaves the others to commit.
//!
//! Reads run on connections of their own, each one short transaction that has ended by the time it
//! returns, so nothing a reader does between two of them keeps a checkpoint from completing. The
//! writer runs the checkpoints ([`WalPolicy`]), but for a bulk commit's, which runs beside it.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use rusqlite::{Connection, OpenFlags};

use super::{
    Options, WalCheckpoints, WalPolicy,
    checkpoints::{Aside, Checkpointer},
    connect,
    copy::UpgradeCopy,
    remove_if_old, settle,
    statement::Open,
    statement::error,
    version,
};
use crate::{Error, Read, Store, Write};

/// What a store's writer does with its jobs.
pub trait Jobs: Send + 'static {
    /// What the writer knows of the store between jobs. It is what it was before a job that failed,
    /// or a commit that did.
    type State: Clone + Send + 'static;
    type Job: Send + 'static;
    /// What a job came to, and whom to tell.
    type Answer;

    /// Does `job`. An `Err` undoes what it wrote, and nothing else.
    fn run(&self, state: &mut Self::State, write: &Write<'_>, job: Self::Job) -> Result<Self::Answer, Self::Answer>;

    /// The answer to a job that could not be begun.
    fn refused(&self, job: Self::Job, error: &Error) -> Self::Answer;

    /// The jobs that did not fail are on disk: publishes `state` and gives each its answer.
    fn committed(&self, state: &Self::State, answers: Vec<Self::Answer>);

    /// None of the jobs is on disk, whatever its answer says.
    fn undone(&self, answers: Vec<Self::Answer>, error: &Error);

    /// Runs `commit`, all of one transaction's work: for a store that measures it.
    fn around(&self, commit: &mut dyn FnMut()) {
        commit();
    }
}

/// How a [`Shared`] store runs.
#[derive(Debug, Clone, Copy)]
pub struct SharedOptions {
    pub file: Options,
    /// Jobs one commit takes at most.
    pub group: usize,
    /// Read connections kept.
    pub readers: usize,
    pub wal: WalPolicy,
    /// Whether each commit is flushed to disk. Only a store that goes with its process is not.
    pub flush: bool,
}

impl Default for SharedOptions {
    fn default() -> Self {
        Self { file: Options::default(), group: 512, readers: 4, wal: WalPolicy::default(), flush: true }
    }
}

/// What a writer has done since its store opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reading {
    /// Commits, each one flush.
    pub commits: u64,
    /// Jobs committed or refused.
    pub jobs: u64,
    /// Jobs refused.
    pub failed: u64,
}

#[derive(Debug, Default)]
struct Counts {
    commits: AtomicU64,
    jobs: AtomicU64,
    failed: AtomicU64,
    /// Jobs sent and not yet finished.
    queued: AtomicU64,
    /// Held by the writer through each commit, and by whoever keeps it between two.
    hold: Mutex<()>,
}

/// A store on a local file whose writes are jobs for one thread, and whose reads run beside them.
pub struct Shared<J: Jobs> {
    jobs: Mutex<Option<mpsc::Sender<J::Job>>>,
    writer: Mutex<Option<JoinHandle<()>>>,
    readers: Readers,
    counts: Arc<Counts>,
    checkpoints: Arc<WalCheckpoints>,
    aside: Arc<Aside>,
}

/// Holds the writer between commits until dropped: jobs sent meanwhile wait, and are taken together
/// once it is released.
pub struct Held<'a> {
    _hold: MutexGuard<'a, ()>,
}

/// The store has been closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closed;

impl<J: Jobs> Shared<J> {
    /// Opens the store at `path` as [`File::open`](super::File::open) does. `start` reads what its
    /// writer begins with.
    pub fn open<E: From<Error>>(
        path: &Path,
        store: &Store,
        options: SharedOptions,
        start: impl FnOnce(&Read<'_>) -> Result<(J, J::State), E>,
    ) -> Result<Self, E> {
        let (conn, copy) = connect(path, store, options.file)?;
        if !options.flush {
            conn.pragma_update(None, "synchronous", false).map_err(error)?;
        }
        let (jobs, state) = {
            let open = Open::begin(&conn, false)?;
            start(&Read(&open))?
        };
        let checkpointer = Checkpointer::own(&conn, path.to_owned(), options.wal).map_err(error)?;
        let (checkpoints, aside) = (checkpointer.checkpoints(), checkpointer.aside());
        let counts = Arc::new(Counts::default());
        let (sender, receiver) = mpsc::channel();
        let group = options.group.max(1);
        let writer = Writer { conn, jobs, state, counts: Arc::clone(&counts), checkpointer, group, copy: Mutex::new(copy) };
        // The writer logs where whoever opened the store does.
        let logging = tracing::dispatcher::get_default(Clone::clone);
        let run = move || tracing::dispatcher::with_default(&logging, || writer.run(&receiver));
        let name = format!("{} writer", store.name);
        let handle = thread::Builder::new()
            .name(name)
            .spawn(run)
            .map_err(|source| Error::Io { what: "start the writer's thread".into(), source })?;
        Ok(Self {
            jobs: Mutex::new(Some(sender)),
            writer: Mutex::new(Some(handle)),
            readers: Readers { path: path.to_owned(), inspected: None, idle: Mutex::default(), keep: options.readers },
            counts,
            checkpoints,
            aside,
        })
    }

    /// Hands the writer a job. Its answer comes once its commit lands.
    pub fn send(&self, job: J::Job) -> Result<(), Closed> {
        let jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let sender = jobs.as_ref().ok_or(Closed)?;
        self.counts.queued.fetch_add(1, Ordering::SeqCst);
        sender.send(job).map_err(|_| {
            self.counts.queued.fetch_sub(1, Ordering::SeqCst);
            Closed
        })
    }

    pub fn readers(&self) -> &Readers {
        &self.readers
    }

    /// Jobs sent to the writer and not yet finished.
    pub fn queued(&self) -> u64 {
        // `send` counts a job just before it sends it, under this lock: with it held, every job
        // counted is one the writer can take.
        let _sending = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        self.counts.queued.load(Ordering::SeqCst)
    }

    /// Holds the writer between two commits: for a copy of the file as this process's death would
    /// leave it.
    pub fn hold(&self) -> Held<'_> {
        let hold = self.counts.hold.lock().unwrap_or_else(PoisonError::into_inner);
        // The writer begins no other while it is held.
        self.aside.wait();
        Held { _hold: hold }
    }

    pub fn reading(&self) -> Reading {
        let count = |count: &AtomicU64| count.load(Ordering::Relaxed);
        Reading { commits: count(&self.counts.commits), jobs: count(&self.counts.jobs), failed: count(&self.counts.failed) }
    }

    /// What the writer's checkpoints found.
    pub fn checkpoints(&self) -> &Arc<WalCheckpoints> {
        &self.checkpoints
    }

    /// Ends the writer, once it has done every job sent.
    pub fn close(&self) -> Result<(), Error> {
        drop(self.jobs.lock().unwrap_or_else(PoisonError::into_inner).take());
        match self.writer.lock().unwrap_or_else(PoisonError::into_inner).take().map(JoinHandle::join) {
            Some(Err(_)) => Err(Error::Sql("the store's writer panicked".into())),
            _ => Ok(()),
        }
    }
}

impl<J: Jobs> Drop for Shared<J> {
    fn drop(&mut self) {
        if let Err(error) = self.close() {
            tracing::warn!(%error, "closing a SQLite store");
        }
    }
}

/// Read connections to a store, each used for one short read at a time.
#[derive(Debug)]
pub struct Readers {
    path: PathBuf,
    /// How long a read waits, where another process has the store: these cannot create anything.
    inspected: Option<Duration>,
    idle: Mutex<Vec<Connection>>,
    keep: usize,
}

impl Readers {
    /// The store at `path` as it is now, to read alone: another process may be writing it. Nothing
    /// is created, and a file of something else's or of a later build's is refused.
    pub fn inspect(path: &Path, store: &Store, options: Options) -> Result<Self, Error> {
        let readers = Self { path: path.to_owned(), inspected: Some(options.wait), idle: Mutex::default(), keep: 1 };
        let conn = readers.connection()?;
        let found = {
            let open = Open::begin(&conn, false)?;
            version(&open, store)?
        };
        match found {
            0 => Err(Error::NotThisStore { store: store.name, reason: "it is empty".into() }),
            _ => Ok(Self { idle: Mutex::new(vec![conn]), ..readers }),
        }
    }

    /// Runs `read` over the store as of one moment, on a connection of its own.
    pub fn read<T, E: From<Error>>(&self, read: impl FnOnce(&Read<'_>) -> Result<T, E>) -> Result<T, E> {
        let pooled = self.idle.lock().unwrap_or_else(PoisonError::into_inner).pop();
        let conn = pooled.map_or_else(|| self.connection(), Ok)?;
        let result = {
            let open = Open::begin(&conn, false)?;
            read(&Read(&open))
        };
        // One whose read could not be ended is closed instead.
        if conn.is_autocommit() {
            let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            if idle.len() < self.keep {
                idle.push(conn);
            }
        }
        result
    }

    fn connection(&self) -> Result<Connection, Error> {
        let access = if self.inspected.is_some() { OpenFlags::SQLITE_OPEN_READ_ONLY } else { OpenFlags::SQLITE_OPEN_READ_WRITE };
        let conn = Connection::open_with_flags(&self.path, access | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(error)?;
        match self.inspected {
            Some(wait) => conn.busy_timeout(wait).map_err(error)?,
            None => {
                settle(&conn)?;
                conn.pragma_update(None, "query_only", true).map_err(error)?;
            }
        }
        Ok(conn)
    }
}

/// The writer's thread.
struct Writer<J: Jobs> {
    conn: Connection,
    jobs: J,
    state: J::State,
    counts: Arc<Counts>,
    checkpointer: Checkpointer,
    group: usize,
    copy: Mutex<Option<UpgradeCopy>>,
}

impl<J: Jobs> Writer<J> {
    fn run(mut self, jobs: &mpsc::Receiver<J::Job>) {
        let counts = Arc::clone(&self.counts);
        while let Ok(first) = jobs.recv() {
            // A hold keeps the writer here, between commits, while jobs gather; and a hold asked for
            // during a commit waits for it, and the checkpoint after it, to end.
            let _between = counts.hold.lock().unwrap_or_else(PoisonError::into_inner);
            let mut group = vec![first];
            group.extend(jobs.try_iter().take(self.group - 1));
            remove_if_old(&self.copy);
            let mut group = Some(group);
            let Self { conn, jobs, state, counts, checkpointer, .. } = &mut self;
            jobs.around(&mut || {
                if let Some(group) = group.take() {
                    commit(conn, jobs, state, counts, checkpointer, group);
                }
            });
        }
    }
}

/// Runs `group` in one transaction, commits once and has each job answered.
fn commit<J: Jobs>(
    conn: &Connection,
    jobs: &J,
    state: &mut J::State,
    counts: &Counts,
    checkpointer: &mut Checkpointer,
    group: Vec<J::Job>,
) {
    let count = group.len() as u64;
    // Counted before any job is answered: a caller with its answer finds its own job in the counts.
    let finish = |failed: u64| {
        counts.jobs.fetch_add(count, Ordering::Relaxed);
        counts.failed.fetch_add(failed, Ordering::Relaxed);
        counts.queued.fetch_sub(count, Ordering::SeqCst);
    };
    let mut answers = Vec::with_capacity(group.len());
    let mut group = group.into_iter();
    let mut failed = 0;
    let mut next = state.clone();
    let committed = Open::begin(conn, true).and_then(|open| {
        for job in group.by_ref() {
            let before = next.clone();
            if let Err(error) = open.begin_part() {
                answers.push(jobs.refused(job, &error));
                return Err(error);
            }
            let ran = jobs.run(&mut next, &Write(Read(&open)), job);
            let keep = ran.is_ok();
            answers.push(ran.unwrap_or_else(|answer| answer));
            if !keep {
                next = before;
                failed += 1;
            }
            open.end_part(keep)?;
        }
        checkpointer.committing();
        open.commit()
    });
    match committed {
        Ok(()) => {
            counts.commits.fetch_add(1, Ordering::Relaxed);
            checkpointer.committed(conn);
            *state = next;
            finish(failed);
            jobs.committed(state, answers);
        }
        Err(error) => {
            tracing::error!(%error, "a SQLite store's commit failed");
            answers.extend(group.map(|job| jobs.refused(job, &error)));
            finish(count);
            jobs.undone(answers, &error);
        }
    }
}
