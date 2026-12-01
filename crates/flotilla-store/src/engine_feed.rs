//! One reading of an engine kind's records shared by every watcher of that kind on a backend.
//!
//! The feed lists the kind once, at a position, and then follows it: each batch of changes asks
//! the port what changed since the feed's position and reads only those names again, by name. A
//! position the port can no longer resume from is listed afresh. Watchers take the names each
//! batch changed and convert only those records, as that batch read them: a watcher that takes
//! several batches at once still reads each state they passed through, such as a retired
//! launch's ending, which its port lets go once the feed has read past it.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use flotilla_resources::engine_records::{CommitMark, KindRecords, LogPosition, Record, Since, Ticks};
use flotilla_schema::reads::{attributed, caller};
use futures::{FutureExt, StreamExt};

use crate::{port_reads, Resource};

/// The caller the feeds' reads after the first listing count for: the first counts for the
/// watcher that started the feed.
const FEED: &str = "engine feed";

/// How many batches a feed keeps for watchers that have not yet taken them; one that falls further
/// behind compares every record again.
const BATCHES: usize = 256;

/// Every home's records of a kind, by name, in the order the port gives them.
pub(crate) type Copies<R> = BTreeMap<String, Vec<Record<R>>>;

/// What one pass of the feed did.
#[derive(Debug)]
pub(crate) enum Batch<R: Resource> {
    /// These names' records were read again: `read` holds their copies as this pass read them,
    /// a name read gone holding none.
    Changed { names: Arc<BTreeSet<String>>, read: Arc<Copies<R>> },
    /// Every record was listed afresh.
    Relisted,
    /// The pass could not read what changed; the records stand as they were.
    Failed(String),
}

/// The feed's records as of its position, and the batches that brought them there.
#[derive(Debug)]
pub(crate) struct FeedState<R: Resource> {
    /// The records, every home's copies by name.
    pub(crate) records: Copies<R>,
    /// Where the records were read: a position the port resumes from.
    pub(crate) position: LogPosition,
    /// The serial of the last batch: 0 for the first listing.
    pub(crate) serial: u64,
    /// The latest batches, each with its serial.
    batches: VecDeque<(u64, Batch<R>)>,
}

impl<R: Resource> FeedState<R> {
    /// The batches after `serial`; `None` where some are no longer held.
    pub(crate) fn after(&self, serial: u64) -> Option<impl Iterator<Item = &Batch<R>>> {
        let oldest = self.batches.front().map_or(self.serial + 1, |(first, _)| *first);
        (serial + 1 >= oldest).then(|| self.batches.iter().filter(move |(held, _)| *held > serial).map(|(_, batch)| batch))
    }

    fn push(&mut self, batch: Batch<R>) {
        self.serial += 1;
        self.batches.push_back((self.serial, batch));
        if self.batches.len() > BATCHES {
            self.batches.pop_front();
        }
    }
}

/// A kind's records, followed for each batch of changes and published to its watchers. The
/// following task stops when the last watcher drops the feed.
#[derive(Debug)]
pub(crate) struct EngineFeed<R: Resource> {
    state: Arc<Mutex<FeedState<R>>>,
    serials: tokio::sync::watch::Receiver<u64>,
    catch_ups: tokio::sync::mpsc::Sender<CatchUp>,
    /// When the port's ticks arrive: a catch-up over a followed port reads what changed itself.
    ticks: Ticks,
    task: tokio::task::JoinHandle<()>,
}

impl<R: Resource> Drop for EngineFeed<R> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl<R: Resource> EngineFeed<R> {
    /// Subscribes to `records`' changes, then lists them with their position, so no change
    /// between the two is lost.
    pub(crate) async fn start(records: Arc<dyn KindRecords<R>>) -> Result<Self, String> {
        let ticks = records.ticks();
        // Taken before the listing, so a commit after the mark is in the next pass.
        let mark = records.commit_mark();
        let mut changes = records.changes().await?;
        let (listed, position) = port_reads::positioned(&*records).await?;
        let state = Arc::new(Mutex::new(FeedState { records: by_name(listed), position, serial: 0, batches: VecDeque::new() }));
        let (publish, serials) = tokio::sync::watch::channel(0);
        let (catch_ups, mut requests) = tokio::sync::mpsc::channel::<CatchUp>(16);
        let following = Arc::clone(&state);
        let task = tokio::spawn(attributed(caller(FEED), async move {
            loop {
                let (caught_up, forced) = tokio::select! {
                    tick = changes.next() => match tick {
                        Some(()) => (None, false),
                        None => return,
                    },
                    request = requests.recv() => match request {
                        Some(CatchUp { done, forced }) => (Some(done), forced),
                        None => return,
                    },
                };
                // A tick says only that something changed: the ticks already queued behind it are
                // answered by the same pass, not one pass each. A catch-up passes only when a tick
                // is queued, unless it is forced.
                let mut ticked = caught_up.is_none();
                let mut ended = false;
                while let Some(next) = changes.next().now_or_never() {
                    match next {
                        Some(()) => ticked = true,
                        None => {
                            ended = true;
                            break;
                        }
                    }
                }
                // A pass reads every commit made before it, so it takes the port's mark; a forced
                // catch-up with no tick queued passes only where the mark shows a commit since.
                let changed = (ticked || forced) && (mark.as_ref().is_none_or(CommitMark::take) || ticked);
                if changed {
                    match follow(&*records, &following).await {
                        Passed::Unchanged => {}
                        Passed::Read(serial) => {
                            publish.send_replace(serial);
                        }
                        Passed::Failed(serial) => {
                            publish.send_replace(serial);
                            if let Some(mark) = &mark {
                                mark.give_back();
                            }
                        }
                    }
                }
                if let Some(caught_up) = caught_up {
                    caught_up.send(()).ok();
                }
                if ended {
                    return;
                }
            }
        }));
        Ok(Self { state, serials, catch_ups, ticks, task })
    }

    /// The feed's state, for a watcher to read its records and batches.
    pub(crate) fn state(&self) -> MutexGuard<'_, FeedState<R>> {
        locked(&self.state)
    }

    /// A receiver of each batch's serial, the latest marked seen.
    pub(crate) fn serials(&self) -> tokio::sync::watch::Receiver<u64> {
        let mut serials = self.serials.clone();
        serials.borrow_and_update();
        serials
    }

    /// Returns once the published records hold every change committed before the call. A port
    /// that ticks at commit has a write's tick queued by then, so this passes only when a tick
    /// is queued; over a followed port a tick may still be on its way, so this passes unless the
    /// port's commit mark shows nothing committed since the last pass.
    pub(crate) async fn catch_up(&self) {
        self.request(self.ticks == Ticks::Followed).await;
    }

    /// Returns once the published records hold every change committed before the call, whether
    /// or not its tick has reached the feed: a pass reads the log from the feed's position,
    /// unless the port's commit mark shows nothing committed since the last.
    pub(crate) async fn read_through_now(&self) {
        self.request(true).await;
    }

    async fn request(&self, forced: bool) {
        let (done, caught_up) = tokio::sync::oneshot::channel();
        if self.catch_ups.send(CatchUp { done, forced }).await.is_ok() {
            caught_up.await.ok();
        }
    }
}

/// A reader's request for the feed to hold every change before it.
#[derive(Debug)]
struct CatchUp {
    done: tokio::sync::oneshot::Sender<()>,
    /// Pass though no tick is queued.
    forced: bool,
}

/// What one pass of the feed read.
enum Passed {
    /// Nothing changed since the feed's position.
    Unchanged,
    /// The batch with this serial.
    Read(u64),
    /// The failed batch with this serial; the records stand as they were.
    Failed(u64),
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `listed` by name, each name's copies in the order listed.
fn by_name<R: Resource>(listed: Vec<Record<R>>) -> Copies<R> {
    let mut copies = Copies::<R>::new();
    for record in listed {
        copies.entry(record.name.clone()).or_default().push(record);
    }
    copies
}

/// Reads what changed since `state`'s position into it: each changed name's copies by name, or
/// every record where the position cannot be resumed from.
async fn follow<R: Resource>(records: &dyn KindRecords<R>, state: &Mutex<FeedState<R>>) -> Passed {
    let position = locked(state).position.clone();
    let batch = match records.changed_since(&position).await {
        Ok(Since::Changed { names, through }) if names.is_empty() => {
            locked(state).position = through;
            return Passed::Unchanged;
        }
        Ok(Since::Changed { names, through }) => {
            let mut read = Vec::with_capacity(names.len());
            let mut failed = None;
            for name in &names {
                match port_reads::sources_named(records, name).await {
                    Ok(copies) => read.push((name.clone(), copies)),
                    Err(error) => {
                        failed = Some(error);
                        break;
                    }
                }
            }
            match failed {
                Some(error) => Batch::Failed(error),
                None => {
                    let mut state = locked(state);
                    let mut batch = Copies::<R>::new();
                    for (name, copies) in read {
                        if copies.is_empty() {
                            state.records.remove(&name);
                        } else {
                            state.records.insert(name.clone(), copies.clone());
                            batch.insert(name, copies);
                        }
                    }
                    state.position = through;
                    state.push(Batch::Changed { names: Arc::new(names), read: Arc::new(batch) });
                    return Passed::Read(state.serial);
                }
            }
        }
        Ok(Since::Expired(reason)) => {
            tracing::info!(kind = R::API_PATHS.kind, %reason, "engine feed: its position expired; listing afresh");
            match port_reads::positioned(records).await {
                Ok((listed, position)) => {
                    let mut state = locked(state);
                    state.records = by_name(listed);
                    state.position = position;
                    state.push(Batch::Relisted);
                    return Passed::Read(state.serial);
                }
                Err(error) => Batch::Failed(error),
            }
        }
        Err(error) => Batch::Failed(error),
    };
    let mut state = locked(state);
    state.push(batch);
    Passed::Failed(state.serial)
}
