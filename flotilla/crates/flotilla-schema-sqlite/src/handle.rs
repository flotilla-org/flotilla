//! The shared handle every writer of one store locks, and its readers read through
//! ([`StoreHandle::reader`]). Once a timer is installed, each hold reports how long its lock waited
//! and how long it was held, as a write when the hold began a write and as a read otherwise, named
//! for the caller that held it ([`flotilla_schema::reads::current_name`]).

use std::{
    any::Any,
    collections::BTreeMap,
    future::Future,
    ops::{Deref, DerefMut},
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, LockResult, Mutex, PoisonError, Weak,
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use flotilla_schema::{engine::DocumentSource, reads, Hash};

use crate::{
    engine_state::{MemoryReading, MemoryState},
    line::Core,
    store::Read,
    stream::CommitListener,
    Store, StoreError,
};

/// One released hold of a [`StoreHandle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    /// The caller current where the lock was asked for.
    pub caller: Arc<str>,
    /// Whether the hold began a write.
    pub write: bool,
    /// From asking for the lock until holding it; zero when it was free.
    pub wait: Duration,
    /// From taking the lock until releasing it. A write releases it once its entries are queued:
    /// their flush is not part of the hold.
    pub held: Duration,
    /// How many others were waiting for the lock when it asked: zero when it was free.
    pub queued: u64,
}

/// Called as each hold is released; must not block or lock the store.
pub type HoldTimer = dyn Fn(Hold) + Send + Sync;

/// What one layer above keeps once per store, held weakly so it lapses with its holders.
type Attached = Weak<dyn Any + Send + Sync>;

/// A [`Store`] behind its one writer's lock, and read by any number beside it.
pub struct StoreHandle {
    core: Arc<Core>,
    /// The views the engine builds from this store's log.
    attached: Mutex<Option<Attached>>,
}

/// Those waiting for a store's lock, and the tasks waiting for that count to reach theirs.
#[derive(Default)]
pub(crate) struct Waiting {
    count: AtomicU64,
    wakers: Mutex<Vec<Waker>>,
}

impl Waiting {
    /// One more waits; how many waited before it.
    pub(crate) fn arrive(&self) -> u64 {
        let before = self.count.fetch_add(1, Ordering::SeqCst);
        // Taken after the count moves, so a task that looked before it is woken here.
        let woken = std::mem::take(&mut *self.wakers.lock().unwrap_or_else(PoisonError::into_inner));
        woken.into_iter().for_each(Waker::wake);
        before
    }

    pub(crate) fn leave(&self) {
        self.count.fetch_sub(1, Ordering::SeqCst);
    }
}

/// See [`StoreHandle::waiting_for`].
pub struct WaitingFor<'a> {
    waiting: &'a Waiting,
    at_least: u64,
}

impl Future for WaitingFor<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
        let mut wakers = self.waiting.wakers.lock().unwrap_or_else(PoisonError::into_inner);
        if self.waiting.count.load(Ordering::SeqCst) >= self.at_least {
            return Poll::Ready(());
        }
        wakers.push(context.waker().clone());
        Poll::Pending
    }
}

/// One state of a store, which later writes do not move: a [`Read`] that its holder owns, for a
/// reader that comes back to it. Keeping it keeps what later writes replace.
pub struct Kept {
    core: Arc<Core>,
    state: MemoryState,
}

impl DocumentSource for Kept {
    fn documents(&self, hashes: &[Hash]) -> Result<BTreeMap<Hash, Vec<u8>>, String> {
        self.read().documents(hashes)
    }
}

impl Kept {
    /// The state as a read.
    pub fn read(&self) -> Read<'_> {
        Read::of(&self.core, self.state.clone())
    }

    /// The state read in place: see [`flotilla_schema::read`].
    pub fn in_place(&self) -> MemoryReading<'_> {
        self.state.reading(self)
    }

    /// The position each home's log is held through, by home.
    pub fn positions(&self) -> impl Iterator<Item = (&Arc<str>, u64)> {
        self.state.log_names().map(|log| (log, self.state.through(log)))
    }
}

impl StoreHandle {
    pub fn new(store: Store) -> Self {
        Self::over(Arc::clone(store.core()))
    }

    pub(crate) fn over(core: Arc<Core>) -> Self {
        Self { core, attached: Mutex::default() }
    }

    pub(crate) fn core(&self) -> &Arc<Core> {
        &self.core
    }

    /// The store as of the last write reported done, held for as long as its holder keeps it.
    pub fn keep(&self) -> Kept {
        Kept { core: Arc::clone(&self.core), state: self.core.published() }
    }

    /// The home the store writes as.
    pub fn home(&self) -> &str {
        &self.core.home
    }

    /// This home and every home whose stream the store has applied, sorted.
    pub fn homes(&self) -> Vec<String> {
        let mut homes: Vec<String> = self.core.watermarks.read().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect();
        homes.push(self.core.home.clone());
        homes.sort();
        homes.dedup();
        homes
    }

    /// `home`'s last sequence held here, as of the last commit; 0 for a home not held here.
    pub fn position(&self, home: &str) -> u64 {
        self.core.positions.read().unwrap_or_else(PoisonError::into_inner).get(home).copied().unwrap_or(0)
    }

    /// Calls `listener` after each commit to the store, while the caller keeps it alive.
    pub fn on_commit(&self, listener: Weak<CommitListener>) {
        self.core.commits.listen(listener);
    }

    /// What is attached to this store, while its holders keep it: see [`StoreHandle::attach`].
    pub fn attached(&self) -> Option<Arc<dyn Any + Send + Sync>> {
        self.attached.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(Weak::upgrade)
    }

    /// Attaches `value`, unless something attached is still held: what is attached then.
    pub fn attach(&self, value: Arc<dyn Any + Send + Sync>) -> Arc<dyn Any + Send + Sync> {
        let mut attached = self.attached.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = attached.as_ref().and_then(Weak::upgrade) {
            return held;
        }
        *attached = Some(Arc::downgrade(&value));
        value
    }

    /// Times every later hold with `timer`; a handle takes one timer.
    pub fn time_holds(&self, timer: Arc<HoldTimer>) -> Result<(), String> {
        self.core.timer.set(timer).map_err(|_| "store holds are already timed".to_owned())
    }

    /// How many are waiting for the lock now. Counted while holds are timed
    /// ([`StoreHandle::time_holds`]), as a daemon's store's are.
    pub fn waiting(&self) -> u64 {
        self.core.waiting.count.load(Ordering::SeqCst)
    }

    /// Resolves once `at_least` wait for the lock at once: woken as each one starts waiting, on
    /// whatever runtime polls it.
    pub fn waiting_for(&self, at_least: u64) -> WaitingFor<'_> {
        WaitingFor { waiting: &self.core.waiting, at_least }
    }

    /// Takes the turn to write, waiting for whoever has it. What is read under it and written after
    /// is one step to every other writer. It never fails: a write that panicked kept nothing, so
    /// there is nothing for the next to find broken. (The result is [`Mutex::lock`]'s, as callers
    /// take it.)
    pub fn lock(&self) -> LockResult<StoreGuard> {
        Ok(StoreGuard { store: Store::holding(&self.core) })
    }

    /// The store itself.
    pub fn into_inner(self) -> Store {
        Store::over(self.core)
    }

    /// The store, to read: a read made here waits for no writer, and sees every commit reported
    /// done before it began.
    pub fn reader(&self) -> Result<Reader, StoreError> {
        let timed = self.core.timer.get().map(|_| (reads::current_name(), Instant::now()));
        Ok(Reader { store: Store::over(Arc::clone(&self.core)), timed })
    }
}

/// A held [`StoreHandle`]: the turn to write.
pub struct StoreGuard {
    store: Store,
}

impl Deref for StoreGuard {
    type Target = Store;

    fn deref(&self) -> &Store {
        &self.store
    }
}

impl DerefMut for StoreGuard {
    fn deref_mut(&mut self) -> &mut Store {
        &mut self.store
    }
}

/// A store being read: see [`StoreHandle::reader`]. Its hold is timed as a read.
pub struct Reader {
    store: Store,
    timed: Option<(Arc<str>, Instant)>,
}

impl Deref for Reader {
    type Target = Store;

    fn deref(&self) -> &Store {
        &self.store
    }
}

impl DerefMut for Reader {
    fn deref_mut(&mut self) -> &mut Store {
        &mut self.store
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(((caller, taken), timer)) = self.timed.take().zip(self.store.core().timer.get()) {
            timer(Hold { caller, write: false, wait: Duration::ZERO, held: taken.elapsed(), queued: 0 });
        }
    }
}
