//! A watch of one kind's engine records: a position in each home's log, and nothing of the records.
//! What each home's log says happened to its records since the position is handed on, record by
//! record, with a bookmark of the position each batch was read through. A record's present state is
//! read as its change is handed on, for a watcher that wants it, and is held no longer.
//!
//! A position the log no longer reaches back to is told as [`ResourceError::WatchExpired`]: what
//! changed is not known, so the watcher reads the present state, and the watch follows on from now.

use std::{
    collections::{BTreeMap, VecDeque},
    future::Future,
};

use flotilla_protocol::NodeId;
use flotilla_resources::{
    builtins::is_builtin,
    clock,
    engine_records::{settled, Change, Happened, LogPosition, Since},
    ReadWatchEvent, Resource, ResourceError, ResourceProvenance, ResourceTombstone,
};
use flotilla_schema::reads;
use flotilla_store::kind_ports::CatchUp;
use futures::{future::BoxFuture, stream::BoxStream, FutureExt, StreamExt};
use tokio::sync::{mpsc, oneshot};

use crate::kind::KindReads;

/// The caller a watch reads as where its watcher names none.
const WATCH: &str = "resource watch";

/// What a watch hands on: a change, or the position every change before it was read through.
#[allow(clippy::large_enum_variant)] // A watch hands on mostly events.
pub enum Fed<R: Resource> {
    Event(ReadWatchEvent<R>),
    Bookmark(String),
}

pub type FedStream<R> = BoxStream<'static, Result<Fed<R>, ResourceError>>;

/// What is handed on for a change; none where the watcher has nothing to learn of it.
type HandOn<R, T> = for<'a> fn(&'a mut Watcher<R>, &'a Change) -> BoxFuture<'a, Result<Option<T>, ResourceError>>;

/// One watcher's place in its kind's records.
struct Watcher<R: Resource> {
    kind: KindReads<R>,
    namespace: String,
    ticks: BoxStream<'static, ()>,
    /// Everything before it is handed on.
    position: LogPosition,
    /// The changes read since `position` and not yet handed on, and the position they were read
    /// through; none once every one is.
    batch: Option<(VecDeque<Change>, LogPosition)>,
    /// Whether the records may have changed since they were last read.
    behind: bool,
    /// Whether what was read last failed: it is read again at the next tick.
    failed: bool,
    /// Whether the batch is what a resumed watcher missed, which it is told whole.
    resuming: bool,
    /// Requests to read what changed now.
    catch_ups: Option<mpsc::UnboundedReceiver<oneshot::Sender<()>>>,
    /// The catch-ups read for, answered once what they read is handed on.
    answering: Vec<oneshot::Sender<()>>,
}

impl<R: Resource> Watcher<R> {
    /// A watcher from now. The ticks are taken before the position, so a change after it is followed.
    async fn open(kind: &KindReads<R>, namespace: &str) -> Result<Self, ResourceError> {
        let ticks = kind.records.changes().await.map_err(ResourceError::other)?;
        let position = kind.records.position().await.map_err(ResourceError::other)?;
        Ok(Self {
            kind: kind.clone(),
            namespace: namespace.to_owned(),
            ticks,
            position,
            batch: None,
            behind: false,
            failed: false,
            resuming: false,
            catch_ups: None,
            answering: Vec::new(),
        })
    }

    /// A watcher from `position`, holding what changed since; refused as expired, with why, where the
    /// log no longer reaches back to it.
    async fn resume(kind: &KindReads<R>, namespace: &str, position: LogPosition) -> Result<Self, ResourceError> {
        let mut watcher = Self { position, resuming: true, ..Self::open(kind, namespace).await? };
        watcher.read_changes().await?;
        Ok(watcher)
    }

    /// Reads what changed since the position. Where the log does not reach back to it, the position
    /// becomes the present one, for a watcher that then reads the present state.
    async fn read_changes(&mut self) -> Result<(), ResourceError> {
        if !self.kind.holds_namespace(&self.namespace) {
            return Ok(());
        }
        match self.kind.records.changed_since(&self.position).await.map_err(ResourceError::other)? {
            Since::Changed { mut changes, through } => {
                changes.retain(|change| !is_builtin(R::API_PATHS.kind, &change.name));
                self.batch = Some((settled(changes).into(), through));
                Ok(())
            }
            Since::Expired(reason) => {
                tracing::info!(kind = R::API_PATHS.kind, %reason, "a resource watch's position expired; its watcher reads the present state");
                let requested_version = self.position.encode();
                self.position = self.kind.records.position().await.map_err(ResourceError::other)?;
                Err(ResourceError::WatchExpired { requested_version, compacted_through: None, reason })
            }
        }
    }

    /// Hands on the next change of the batch, then its position; reads the next batch where the
    /// records may have moved. None once there is nothing to do until they do.
    async fn work<T>(&mut self, hand_on: HandOn<R, T>, bookmark: fn(String) -> Option<T>) -> Option<Result<T, ResourceError>> {
        loop {
            let Some((changes, through)) = self.batch.as_mut() else {
                if !std::mem::take(&mut self.behind) {
                    return None;
                }
                match self.read_changes().await {
                    Ok(()) => continue,
                    Err(error) => return Some(Err(error)),
                }
            };
            let Some(change) = changes.pop_front() else {
                self.position = std::mem::take(through);
                (self.batch, self.resuming) = (None, false);
                match bookmark(self.position.encode()) {
                    Some(bookmark) => return Some(Ok(bookmark)),
                    None => continue,
                }
            };
            match hand_on(self, &change).await {
                Ok(Some(item)) => return Some(Ok(item)),
                Ok(None) => {}
                Err(error) => {
                    self.failed = true;
                    self.batch.as_mut().expect("the batch the change is of").0.push_front(change);
                    return Some(Err(error));
                }
            }
        }
    }

    /// Whether nothing is to be done until the records move.
    fn waits(&self) -> bool {
        self.failed || (self.batch.is_none() && !self.behind)
    }

    /// Resolves once the records may have moved, or a catch-up asks; false once they no longer can.
    async fn woken(&mut self) -> bool {
        for answer in self.answering.drain(..) {
            let _ = answer.send(());
        }
        loop {
            let request = async {
                match self.catch_ups.as_mut() {
                    Some(catch_ups) => catch_ups.recv().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                tick = self.ticks.next() => {
                    if tick.is_none() {
                        return false;
                    }
                }
                request = request => match request {
                    Some(answer) => self.answering.push(answer),
                    None => {
                        self.catch_ups = None;
                        continue;
                    }
                },
            }
            (self.behind, self.failed) = (true, false);
            return true;
        }
    }

    /// What `hand_on` makes of each change, and `bookmark` of each position. The work of each wake
    /// runs on a task of its own that lasts as long as the work: a watcher that holds the stream
    /// while it reads the kind itself never waits on a read the stream left half done.
    fn stream<T: Send + 'static>(
        self,
        hand_on: HandOn<R, T>,
        bookmark: fn(String) -> Option<T>,
    ) -> BoxStream<'static, Result<T, ResourceError>> {
        futures::stream::unfold(self, move |mut watcher| async move {
            loop {
                if watcher.waits() && !watcher.woken().await {
                    return None;
                }
                let work = async move {
                    let item = watcher.work(hand_on, bookmark).await;
                    (item, watcher)
                };
                // Read for the watcher's caller, or as a watch where it names none.
                let (item, worked) = finished(tokio::spawn(reads::inherit_or(WATCH, work))).await?;
                watcher = worked;
                if let Some(item) = item {
                    return Some((item, watcher));
                }
            }
        })
        .boxed()
    }

    /// `change` with its record as it now reads. A record that is there and does not read is not told
    /// of until it does: it is neither changed to anything nor gone.
    async fn event(&mut self, change: &Change) -> Result<Option<ReadWatchEvent<R>>, ResourceError> {
        let Change { name, home, what } = change;
        if *what == Happened::Deleted {
            return Ok(Some(self.deleted(name, home)));
        }
        let found = match self.kind.listed_copies(name).await {
            Ok(copies) => copies.into_iter().find(|copy| copy.home == *home),
            Err(error) => match unreadable(&self.kind, name, home).await? {
                true => return Ok(None),
                false => return Err(error),
            },
        };
        let Some(record) = found else {
            // Its own entries leave it there and it is not: it is withdrawn from readers, or was
            // deleted since, which a later batch tells again.
            return Ok(match *what == Happened::Changed && !unreadable(&self.kind, name, home).await? {
                true => Some(self.deleted(name, home)),
                false => None,
            });
        };
        // A record that only reads with another that changed, and is itself at the version it was.
        if *what == Happened::Joined && !self.resuming && self.position.homes.get(home).is_some_and(|read| record.version <= *read) {
            return Ok(None);
        }
        let read = self.kind.read_in(&self.namespace, record);
        Ok(Some(match what {
            Happened::Created => ReadWatchEvent::Added(read),
            _ => ReadWatchEvent::Modified(read),
        }))
    }

    fn deleted(&self, name: &str, home: &str) -> ReadWatchEvent<R> {
        let provenance = match home == self.kind.records.home() {
            true => ResourceProvenance::Local,
            false => ResourceProvenance::Replica { origin_root: NodeId::new(home), last_synced_at: clock::now() },
        };
        ReadWatchEvent::Deleted {
            tombstone: ResourceTombstone {
                name: name.to_owned(),
                namespace: self.namespace.clone(),
                // Resumed from, it names the deletion again and nothing after it is missed.
                resource_version: self.position.encode(),
                annotations: BTreeMap::new(),
            },
            provenance,
        }
    }

    /// The stream of its changes as read events, with bookmarks.
    fn fed(self) -> FedStream<R> {
        self.stream(|watcher, change| async move { Ok(watcher.event(change).await?.map(Fed::Event)) }.boxed(), |at| Some(Fed::Bookmark(at)))
    }

    /// [`Self::fed`] with its bookmarks left out.
    fn events(self) -> BoxStream<'static, Result<ReadWatchEvent<R>, ResourceError>> {
        self.stream(|watcher, change| watcher.event(change).boxed(), |_| None)
    }
}

/// Whether `home`'s record `name` is held and does not read.
async fn unreadable<R: Resource>(kind: &KindReads<R>, name: &str, home: &str) -> Result<bool, ResourceError> {
    Ok(kind.unreadable().await?.iter().any(|record| record.name == name && record.home == home))
}

/// `work`'s output; none where the runtime ended it. Its panic is the caller's.
async fn finished<T>(work: impl Future<Output = Result<T, tokio::task::JoinError>>) -> Option<T> {
    match work.await {
        Ok(output) => Some(output),
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(_) => None,
    }
}

impl<R: Resource> KindReads<R> {
    /// The kind's records from now: the position they are followed from, and each change after it.
    pub async fn follow(&self, namespace: &str) -> Result<(String, FedStream<R>), ResourceError> {
        let watcher = Watcher::open(self, namespace).await?;
        Ok((watcher.position.encode(), watcher.fed()))
    }

    /// The kind's records resumed from `requested_version`, a position a list or watch handed out:
    /// each change since, a bookmark, then each later change. Expired where the position cannot be
    /// resumed from.
    pub async fn follow_from(&self, namespace: &str, requested_version: &str) -> Result<FedStream<R>, ResourceError> {
        let requested = LogPosition::decode(requested_version).ok_or_else(|| ResourceError::WatchExpired {
            requested_version: requested_version.to_owned(),
            compacted_through: None,
            reason: "cursor not readable: it is not a position this daemon handed out".to_owned(),
        })?;
        Ok(Watcher::resume(self, namespace, requested).await?.fed())
    }

    /// The kind's changes from now, as read events. [`ResourceError::WatchExpired`] says changes were
    /// missed: its watcher reads the present state, and the changes follow on from there.
    pub async fn watch(&self, namespace: &str) -> Result<BoxStream<'static, Result<ReadWatchEvent<R>, ResourceError>>, ResourceError> {
        Ok(Watcher::open(self, namespace).await?.events())
    }

    /// What happened to each record, from now, as the log says it: no record is read. An error is
    /// [`Self::watch`]'s.
    pub async fn record_changes(&self, namespace: &str) -> Result<BoxStream<'static, Result<Change, ResourceError>>, ResourceError> {
        Ok(Watcher::open(self, namespace).await?.stream(|_, change| std::future::ready(Ok(Some(change.clone()))).boxed(), |_| None))
    }

    /// [`Self::watch`], with a catch-up that has it read every change committed before the call.
    pub async fn watch_caught(
        &self,
        namespace: &str,
    ) -> Result<(BoxStream<'static, Result<ReadWatchEvent<R>, ResourceError>>, CatchUp), ResourceError> {
        let mut watcher = Watcher::open(self, namespace).await?;
        let (requests, catch_ups) = mpsc::unbounded_channel();
        watcher.catch_ups = Some(catch_ups);
        let catch_up: CatchUp = std::sync::Arc::new(move || {
            let (caught_up, answered) = oneshot::channel();
            let sent = requests.send(caught_up).is_ok();
            Box::pin(async move {
                if sent {
                    let _ = answered.await;
                }
            })
        });
        Ok((watcher.events(), catch_up))
    }
}
