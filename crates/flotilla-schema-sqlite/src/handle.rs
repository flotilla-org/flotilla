//! The shared handle every writer of one store locks, and the read-only connections its readers
//! take ([`StoreHandle::reader`]). Once a timer is
//! installed, each hold reports how long its lock waited and how long it was held, as a write
//! when the hold began a write transaction and as a read otherwise, named for the caller that
//! held it ([`flotilla_schema::reads::current_name`]).

use std::{
    future::Future,
    ops::{Deref, DerefMut},
    pin::Pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Condvar, LockResult, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError,
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use crate::{Store, StoreError};

/// One released hold of a [`StoreHandle`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    /// The caller current where the lock was asked for.
    pub caller: Arc<str>,
    /// Whether the hold began a write transaction.
    pub write: bool,
    /// From asking for the lock until holding it; zero when it was free.
    pub wait: Duration,
    /// From taking the lock until releasing it.
    pub held: Duration,
    /// How many others were waiting for the lock when it asked: zero when it was free.
    pub queued: u64,
}

/// Called as each hold is released; must not block or lock the store.
pub type HoldTimer = dyn Fn(Hold) + Send + Sync;

/// A [`Store`] behind its one lock, and the read-only connections its readers take.
pub struct StoreHandle {
    store: Mutex<Store>,
    timer: OnceLock<Arc<HoldTimer>>,
    readers: Option<Readers>,
    /// Those waiting for the lock now.
    waiting: Waiting,
    /// What the store keeps in memory beside its connection, read without its lock.
    shared: Shared,
    /// What one layer above keeps once per store, held weakly so it lapses with its holders: the
    /// views the engine builds from this store's log.
    attached: Mutex<Option<std::sync::Weak<dyn std::any::Any + Send + Sync>>>,
}

/// Those waiting for a store's lock, and the tasks waiting for that count to reach theirs.
#[derive(Default)]
struct Waiting {
    count: AtomicU64,
    wakers: Mutex<Vec<Waker>>,
}

impl Waiting {
    /// One more waits; how many waited before it.
    fn arrive(&self) -> u64 {
        let before = self.count.fetch_add(1, Ordering::SeqCst);
        // Taken after the count moves, so a task that looked before it is woken here.
        let woken = std::mem::take(&mut *self.wakers.lock().unwrap_or_else(PoisonError::into_inner));
        woken.into_iter().for_each(Waker::wake);
        before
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

/// The store's home and what it keeps in memory of every home, shared with its handle.
struct Shared {
    home: String,
    watermarks: crate::stream::Watermarks,
    positions: crate::stream::Positions,
    commits: crate::stream::Commits,
}

impl Shared {
    fn of(store: &Store) -> Self {
        Self { home: store.home().to_owned(), watermarks: store.watermarks(), positions: store.positions(), commits: store.commits() }
    }
}

impl StoreHandle {
    pub fn new(store: Store) -> Self {
        let shared = Shared::of(&store);
        Self {
            store: Mutex::new(store),
            timer: OnceLock::new(),
            readers: None,
            waiting: Default::default(),
            shared,
            attached: Mutex::default(),
        }
    }

    /// The home the store writes as.
    pub fn home(&self) -> &str {
        &self.shared.home
    }

    /// This home and every home whose stream the store has applied, sorted.
    pub fn homes(&self) -> Vec<String> {
        let mut homes: Vec<String> = self.shared.watermarks.read().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect();
        homes.push(self.shared.home.clone());
        homes.sort();
        homes.dedup();
        homes
    }

    /// `home`'s last sequence held here, as of the last commit; 0 for a home not held here.
    pub fn position(&self, home: &str) -> u64 {
        self.shared.positions.read().unwrap_or_else(PoisonError::into_inner).get(home).copied().unwrap_or(0)
    }

    /// Calls `listener` after each commit to the store, while the caller keeps it alive.
    pub fn on_commit(&self, listener: std::sync::Weak<crate::stream::CommitListener>) {
        self.shared.commits.listen(listener);
    }

    /// What is attached to this store, while its holders keep it: see [`StoreHandle::attach`].
    pub fn attached(&self) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        self.attached.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(std::sync::Weak::upgrade)
    }

    /// Attaches `value`, unless something attached is still held: what is attached then.
    pub fn attach(&self, value: Arc<dyn std::any::Any + Send + Sync>) -> Arc<dyn std::any::Any + Send + Sync> {
        let mut attached = self.attached.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = attached.as_ref().and_then(std::sync::Weak::upgrade) {
            return held;
        }
        *attached = Some(Arc::downgrade(&value));
        value
    }

    /// Times every later hold with `timer`; a handle takes one timer.
    pub fn time_holds(&self, timer: Arc<HoldTimer>) -> Result<(), String> {
        self.timer.set(timer).map_err(|_| "store holds are already timed".to_owned())
    }

    /// How many are waiting for the lock now. Counted while holds are timed
    /// ([`StoreHandle::time_holds`]), as a daemon's store's are.
    pub fn waiting(&self) -> u64 {
        self.waiting.count.load(Ordering::SeqCst)
    }

    /// Resolves once `at_least` wait for the lock at once: woken as each one starts waiting, on
    /// whatever runtime polls it.
    pub fn waiting_for(&self, at_least: u64) -> WaitingFor<'_> {
        WaitingFor { waiting: &self.waiting, at_least }
    }

    /// Locks the store, as [`Mutex::lock`] does. A timed lock reads the clock as it takes the
    /// lock and as it releases it, and once more before waiting for a held lock.
    pub fn lock(&self) -> LockResult<StoreGuard<'_>> {
        let Some(timer) = self.timer.get() else {
            return match self.store.lock() {
                Ok(guard) => Ok(StoreGuard { guard, timed: None }),
                Err(poisoned) => Err(PoisonError::new(StoreGuard { guard: poisoned.into_inner(), timed: None })),
            };
        };
        let (locked, asked, queued) = match self.store.try_lock() {
            Ok(guard) => (Ok(guard), None, 0),
            Err(TryLockError::Poisoned(poisoned)) => (Err(poisoned), None, 0),
            Err(TryLockError::WouldBlock) => {
                let asked = Instant::now();
                let queued = self.waiting.arrive();
                let locked = self.store.lock();
                self.waiting.count.fetch_sub(1, Ordering::SeqCst);
                (locked, Some(asked), queued)
            }
        };
        let taken = Instant::now();
        let caller = flotilla_schema::reads::current_name();
        let timed = Some(Timed { timer: timer.as_ref(), caller, wait: asked.map_or(Duration::ZERO, |asked| taken - asked), taken, queued });
        match locked {
            Ok(guard) => Ok(StoreGuard { guard, timed }),
            Err(poisoned) => Err(PoisonError::new(StoreGuard { guard: poisoned.into_inner(), timed })),
        }
    }

    pub fn is_poisoned(&self) -> bool {
        self.store.is_poisoned()
    }

    /// The store, even from a poisoned lock: a write that panicked rolled its transaction back.
    pub fn into_inner(self) -> Store {
        self.store.into_inner().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The read-only connections a store's readers take in turn, so a read waits for another read
/// only when every connection is in use, and never for the writer. A WAL reader whose transaction
/// starts after a commit sees that commit.
struct Readers {
    connections: Vec<Mutex<Store>>,
    /// Held while a reader looks for a free connection, and by a reader releasing one as it tells
    /// the waiting, so a release is never missed between a look and a wait.
    looking: Mutex<()>,
    freed: Condvar,
}

impl Readers {
    fn take(&self) -> (MutexGuard<'_, Store>, Option<Instant>) {
        let mut asked = None;
        let mut looking = self.looking.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            for connection in &self.connections {
                match connection.try_lock() {
                    Ok(store) => return (store, asked),
                    Err(TryLockError::Poisoned(poisoned)) => return (poisoned.into_inner(), asked),
                    Err(TryLockError::WouldBlock) => {}
                }
            }
            asked.get_or_insert_with(Instant::now);
            looking = self.freed.wait(looking).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn give_back(&self, store: MutexGuard<'_, Store>) {
        drop(store);
        let _looking = self.looking.lock().unwrap_or_else(PoisonError::into_inner);
        self.freed.notify_one();
    }
}

impl StoreHandle {
    /// `store` with `readers`, read-only connections to its file, for its readers.
    pub(crate) fn with_readers(store: Store, readers: Vec<Store>) -> Self {
        let readers =
            Readers { connections: readers.into_iter().map(Mutex::new).collect(), looking: Mutex::new(()), freed: Condvar::new() };
        let shared = Shared::of(&store);
        Self {
            store: Mutex::new(store),
            timer: OnceLock::new(),
            readers: Some(readers),
            waiting: Default::default(),
            shared,
            attached: Mutex::default(),
        }
    }

    /// A connection to read the store on: one of its read-only connections, waiting while every one
    /// is in use. A store with no file of its own, held in memory, has no other connection, so its
    /// reads take its lock, poisoned or not: a write that panicked holding it rolled its
    /// transaction back (#3755). A read made here sees every commit made before it began.
    pub fn reader(&self) -> Result<Reader<'_>, StoreError> {
        let Some(readers) = &self.readers else {
            let guard = self.lock().unwrap_or_else(PoisonError::into_inner);
            return Ok(Reader { held: Held::Locked(guard) });
        };
        let caller = self.timer.get().map(|_| flotilla_schema::reads::current_name());
        let (mut store, asked) = readers.take();
        store.forget_expunged();
        let taken = Instant::now();
        let timed = self.timer.get().zip(caller).map(|(timer, caller)| Timed {
            timer: timer.as_ref(),
            caller,
            wait: asked.map_or(Duration::ZERO, |asked| taken - asked),
            taken,
            queued: 0,
        });
        Ok(Reader { held: Held::Pooled { store: Some(store), readers, timed } })
    }
}

struct Timed<'a> {
    timer: &'a HoldTimer,
    caller: Arc<str>,
    wait: Duration,
    taken: Instant,
    queued: u64,
}

/// A held [`StoreHandle`]; releasing it reports the hold to the handle's timer.
pub struct StoreGuard<'a> {
    guard: MutexGuard<'a, Store>,
    timed: Option<Timed<'a>>,
}

impl Deref for StoreGuard<'_> {
    type Target = Store;

    fn deref(&self) -> &Store {
        &self.guard
    }
}

impl DerefMut for StoreGuard<'_> {
    fn deref_mut(&mut self) -> &mut Store {
        &mut self.guard
    }
}

impl Drop for StoreGuard<'_> {
    fn drop(&mut self) {
        let write = self.guard.take_wrote();
        if let Some(timed) = self.timed.take() {
            (timed.timer)(Hold { caller: timed.caller, write, wait: timed.wait, held: timed.taken.elapsed(), queued: timed.queued });
        }
    }
}

/// A connection a read is made on: see [`StoreHandle::reader`]. Released, a read-only connection
/// goes back to its pool, and its hold is timed as a read.
pub struct Reader<'a> {
    held: Held<'a>,
}

enum Held<'a> {
    Locked(StoreGuard<'a>),
    Pooled { store: Option<MutexGuard<'a, Store>>, readers: &'a Readers, timed: Option<Timed<'a>> },
}

impl Deref for Reader<'_> {
    type Target = Store;

    fn deref(&self) -> &Store {
        match &self.held {
            Held::Locked(guard) => guard,
            Held::Pooled { store, .. } => store.as_ref().expect("a held reader"),
        }
    }
}

impl DerefMut for Reader<'_> {
    fn deref_mut(&mut self) -> &mut Store {
        match &mut self.held {
            Held::Locked(guard) => guard,
            Held::Pooled { store, .. } => store.as_mut().expect("a held reader"),
        }
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        let Held::Pooled { store, readers, timed } = &mut self.held else { return };
        if let Some(store) = store.take() {
            readers.give_back(store);
        }
        if let Some(timed) = timed.take() {
            (timed.timer)(Hold { caller: timed.caller, write: false, wait: timed.wait, held: timed.taken.elapsed(), queued: timed.queued });
        }
    }
}
