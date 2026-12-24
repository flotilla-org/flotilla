//! A watch of one kind's engine records: every home's copies as they now read, then each change of
//! any home's records as the difference from what was read before it, with a bookmark of the
//! position each batch was read through. A watch resumed from a position a list or watch handed out
//! names each record changed since, then follows on.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use flotilla_protocol::NodeId;
use flotilla_resources::{
    clock,
    engine_records::{LogPosition, Record, Since},
    ReadResourceObject, ReadWatchEvent, Resource, ResourceError, ResourceProvenance, ResourceTombstone,
};
use futures::{stream::BoxStream, StreamExt};

use flotilla_store::kind_ports::CatchUp;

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

/// One watcher's place in its kind's records.
struct Follower<R: Resource> {
    kind: KindReads<R>,
    namespace: String,
    ticks: BoxStream<'static, ()>,
    position: LogPosition,
    /// What it last read of each name, by name and home.
    seen: BTreeMap<String, BTreeMap<String, ReadResourceObject<R>>>,
    /// The copies that were unreadable when it last read: their homes, by name.
    unreadable: BTreeMap<String, BTreeSet<String>>,
    pending: VecDeque<Result<Fed<R>, ResourceError>>,
    /// Requests to read what changed now, each answered once its changes are queued.
    catch_ups: Option<tokio::sync::mpsc::UnboundedReceiver<tokio::sync::oneshot::Sender<()>>>,
    /// The catch-ups read for, answered once what they read is handed on.
    answering: Vec<tokio::sync::oneshot::Sender<()>>,
}

/// Each name's copies by home.
fn by_name<R: Resource>(
    kind: &KindReads<R>,
    namespace: &str,
    records: Vec<Record<R>>,
) -> BTreeMap<String, BTreeMap<String, ReadResourceObject<R>>> {
    let mut seen: BTreeMap<String, BTreeMap<String, ReadResourceObject<R>>> = BTreeMap::new();
    for record in records {
        let (name, home) = (record.name.clone(), record.home.clone());
        seen.entry(name).or_default().insert(home, kind.read_in(namespace, record));
    }
    seen
}

impl<R: Resource> Follower<R> {
    /// A follower holding the records as they read now, with the position they read at; the ticks
    /// are taken before the records, so a change after them is followed.
    async fn open(kind: KindReads<R>, namespace: &str) -> Result<Self, ResourceError> {
        let ticks = kind.records.changes().await.map_err(ResourceError::other)?;
        let (records, position) = match kind.holds_namespace(namespace) {
            true => kind.records.positioned().await.map_err(ResourceError::other)?,
            false => (Vec::new(), kind.records.position().await.map_err(ResourceError::other)?),
        };
        let seen = by_name(&kind, namespace, records);
        let unreadable = unreadable_in(&kind).await?;
        Ok(Self {
            kind,
            namespace: namespace.to_owned(),
            ticks,
            position,
            seen,
            unreadable,
            pending: VecDeque::new(),
            catch_ups: None,
            answering: Vec::new(),
        })
    }

    /// The events that take `name` from what was read to `copies`. A copy that is not among them
    /// but is among the `unread` homes is still there: it stands as it was last read, and is no
    /// event. One that was unreadable, never read here, and is gone is deleted by its name.
    fn diff(&mut self, name: &str, mut copies: BTreeMap<String, ReadResourceObject<R>>, unread: BTreeSet<String>) {
        let mut before = self.seen.remove(name).unwrap_or_default();
        let gone = self.unreadable.remove(name).unwrap_or_default();
        for home in gone.iter().filter(|home| !unread.contains(*home) && !copies.contains_key(*home) && !before.contains_key(*home)) {
            let provenance = match *home == self.kind.records.home() {
                true => ResourceProvenance::Local,
                false => ResourceProvenance::Replica { origin_root: NodeId::new(home.clone()), last_synced_at: clock::now() },
            };
            self.pending.push_back(Ok(Fed::Event(ReadWatchEvent::DeletedByName {
                tombstone: ResourceTombstone {
                    name: name.to_owned(),
                    namespace: self.namespace.clone(),
                    resource_version: self.position.encode(),
                    annotations: BTreeMap::new(),
                },
                provenance,
            })));
        }
        let kept: Vec<_> = unread.iter().filter(|home| !copies.contains_key(*home)).filter_map(|home| before.remove_entry(home)).collect();
        for (home, read) in &copies {
            match before.get(home) {
                None => self.pending.push_back(Ok(Fed::Event(ReadWatchEvent::Added(clone_read(read))))),
                Some(held) if held.object.metadata.resource_version != read.object.metadata.resource_version => {
                    self.pending.push_back(Ok(Fed::Event(ReadWatchEvent::Modified(clone_read(read)))))
                }
                Some(_) => {}
            }
        }
        for (home, read) in before {
            if !copies.contains_key(&home) {
                self.pending.push_back(Ok(Fed::Event(ReadWatchEvent::Deleted(read))));
            }
        }
        copies.extend(kept);
        if !copies.is_empty() {
            self.seen.insert(name.to_owned(), copies);
        }
        if !unread.is_empty() {
            self.unreadable.insert(name.to_owned(), unread);
        }
    }

    /// Every home's copy of `name` as it reads now, and the homes whose copy is unreadable. One
    /// that turned readable between the two reads is read again, so it is never missed.
    async fn copies_now(&mut self, name: &str) -> Result<(BTreeMap<String, ReadResourceObject<R>>, BTreeSet<String>), ResourceError> {
        let copies = self.read(name).await?;
        let unread = unreadable_in(&self.kind).await?.remove(name).unwrap_or_default();
        Ok(match self.misses(name, &copies, &unread) {
            true => (self.read(name).await?, unread),
            false => (copies, unread),
        })
    }

    async fn read(&mut self, name: &str) -> Result<BTreeMap<String, ReadResourceObject<R>>, ResourceError> {
        let records = self.kind.listed_copies(name).await?;
        Ok(records.into_iter().map(|record| (record.home.clone(), self.kind.read_in(&self.namespace, record))).collect())
    }

    /// Whether a copy of `name` held when it last read is neither among `copies` nor `unread`.
    fn misses(&self, name: &str, copies: &BTreeMap<String, ReadResourceObject<R>>, unread: &BTreeSet<String>) -> bool {
        let seen = self.seen.get(name).into_iter().flat_map(|held| held.keys());
        let mut held = seen.chain(self.unreadable.get(name).into_iter().flatten());
        held.any(|home| !copies.contains_key(home) && !unread.contains(home))
    }

    /// Reads what changed since the follower's position, as events and a bookmark.
    async fn advance(&mut self) -> Result<(), ResourceError> {
        if !self.kind.holds_namespace(&self.namespace) {
            return Ok(());
        }
        match self.kind.records.changed_since(&self.position).await.map_err(ResourceError::other)? {
            Since::Changed { names, through } => {
                for name in names.into_iter().filter(|name| !flotilla_resources::builtins::is_builtin(R::API_PATHS.kind, name)) {
                    let (copies, unread) = self.copies_now(&name).await?;
                    self.diff(&name, copies, unread);
                }
                self.position = through;
            }
            Since::Expired(reason) => {
                tracing::info!(kind = R::API_PATHS.kind, %reason, "a resource watch reads its records afresh");
                let (records, position) = self.kind.records.positioned().await.map_err(ResourceError::other)?;
                let mut now = by_name(&self.kind, &self.namespace, records);
                let mut unreadable = unreadable_in(&self.kind).await?;
                let held = self.seen.keys().chain(self.unreadable.keys()).chain(now.keys());
                for name in held.cloned().collect::<BTreeSet<_>>() {
                    let (copies, unread) = match (now.remove(&name), unreadable.remove(&name)) {
                        (Some(copies), None) if !self.misses(&name, &copies, &BTreeSet::new()) => (copies, BTreeSet::new()),
                        _ => self.copies_now(&name).await?,
                    };
                    self.diff(&name, copies, unread);
                }
                self.position = position;
            }
        }
        self.pending.push_back(Ok(Fed::Bookmark(self.position.encode())));
        Ok(())
    }

    /// The follower's stream, read on a task of its own: a watcher that holds the stream while it
    /// reads the kind itself never waits on a read the stream left half done.
    fn stream(self) -> FedStream<R> {
        detached(self.inner_stream())
    }

    fn inner_stream(self) -> FedStream<R> {
        futures::stream::unfold(self, |mut follower| async move {
            loop {
                if let Some(item) = follower.pending.pop_front() {
                    return Some((item, follower));
                }
                for answer in follower.answering.drain(..) {
                    let _ = answer.send(());
                }
                let caught_up = match follower.catch_ups.as_mut() {
                    Some(catch_ups) => tokio::select! {
                        tick = follower.ticks.next() => {
                            tick?;
                            None
                        }
                        request = catch_ups.recv() => match request {
                            Some(request) => Some(request),
                            None => {
                                follower.catch_ups = None;
                                continue;
                            }
                        },
                    },
                    None => {
                        follower.ticks.next().await?;
                        None
                    }
                };
                // Read for the watcher's caller, or as a watch where it names none.
                if let Err(error) = flotilla_schema::reads::inherit_or(WATCH, follower.advance()).await {
                    follower.pending.push_back(Err(error));
                }
                follower.answering.extend(caught_up);
            }
        })
        .boxed()
    }
}

/// A names-only watcher's place in its kind's changes.
struct Names<R: Resource> {
    records: std::sync::Arc<dyn flotilla_resources::engine_records::KindRecords<R>>,
    ticks: BoxStream<'static, ()>,
    position: LogPosition,
    pending: VecDeque<Result<String, ResourceError>>,
}

impl<R: Resource> Names<R> {
    /// Queues the names changed since the position, and moves it on.
    async fn advance(&mut self) -> Result<(), ResourceError> {
        match self.records.changed_since(&self.position).await.map_err(ResourceError::other)? {
            Since::Changed { names, through } => {
                let names = names.into_iter().filter(|name| !flotilla_resources::builtins::is_builtin(R::API_PATHS.kind, name));
                self.pending.extend(names.map(Ok));
                self.position = through;
            }
            Since::Expired(reason) => {
                self.position = self.records.position().await.map_err(ResourceError::other)?;
                self.pending.push_back(Err(ResourceError::other(format!("{} changes missed: {reason}", R::API_PATHS.kind))));
            }
        }
        Ok(())
    }

    fn stream(self) -> BoxStream<'static, Result<String, ResourceError>> {
        futures::stream::unfold(self, |mut names| async move {
            loop {
                if let Some(name) = names.pending.pop_front() {
                    return Some((name, names));
                }
                names.ticks.next().await?;
                if let Err(error) = flotilla_schema::reads::inherit_or(WATCH, names.advance()).await {
                    names.pending.push_back(Err(error));
                }
            }
        })
        .boxed()
    }
}

/// The records of `kind` that are unreadable now: their homes, by name.
async fn unreadable_in<R: Resource>(kind: &KindReads<R>) -> Result<BTreeMap<String, BTreeSet<String>>, ResourceError> {
    let mut unreadable = BTreeMap::<String, BTreeSet<String>>::new();
    for record in kind.unreadable().await? {
        unreadable.entry(record.name).or_default().insert(record.home);
    }
    Ok(unreadable)
}

fn clone_read<R: Resource>(read: &ReadResourceObject<R>) -> ReadResourceObject<R> {
    ReadResourceObject {
        object: flotilla_resources::ResourceObject {
            metadata: read.object.metadata.clone(),
            spec: read.object.spec.clone(),
            status: read.object.status.clone(),
        },
        provenance: read.provenance.clone(),
    }
}

impl<R: Resource> KindReads<R> {
    /// The kind's records from now: the position they read at, and each change after it.
    pub async fn follow(&self, namespace: &str) -> Result<(String, FedStream<R>), ResourceError> {
        let follower = Follower::open(self.clone(), namespace).await?;
        Ok((follower.position.encode(), follower.stream()))
    }

    /// The kind's records resumed from `requested_version`, a position a list or watch handed out:
    /// each name changed since as it now reads, or deleted, a bookmark, then each later change.
    /// Expired where the position cannot be resumed from.
    pub async fn follow_from(&self, namespace: &str, requested_version: &str) -> Result<FedStream<R>, ResourceError> {
        let expired = |reason: String| {
            tracing::info!(kind = R::API_PATHS.kind, %reason, "engine watch: its position expired; the watcher lists afresh");
            ResourceError::WatchExpired { requested_version: requested_version.to_owned(), compacted_through: None, reason }
        };
        let Some(requested) = LogPosition::decode(requested_version) else {
            return Err(expired("cursor not readable: it is not a position this daemon handed out".to_owned()));
        };
        let mut follower = Follower::open(self.clone(), namespace).await?;
        if !self.holds_namespace(namespace) {
            return Ok(follower.stream());
        }
        // Read after the follower's records: every name changed before them is named here, and each
        // change after them is also in a later batch.
        let names = match self.records.changed_since(&requested).await.map_err(ResourceError::other)? {
            Since::Changed { names, .. } => names,
            Since::Expired(reason) => return Err(expired(reason)),
        };
        let position = follower.position.encode();
        for name in names.into_iter().filter(|name| !flotilla_resources::builtins::is_builtin(R::API_PATHS.kind, name)) {
            match follower.seen.get(&name) {
                Some(copies) => {
                    for read in copies.values() {
                        follower.pending.push_back(Ok(Fed::Event(ReadWatchEvent::Modified(clone_read(read)))));
                    }
                }
                // Changed, still there, and not readable: the resumer keeps what it held.
                None if follower.unreadable.contains_key(&name) => {}
                // A name named but not held changed and is gone: whether the resumer held it is not known.
                None => follower.pending.push_back(Ok(Fed::Event(ReadWatchEvent::DeletedByName {
                    tombstone: ResourceTombstone {
                        name,
                        namespace: namespace.to_owned(),
                        resource_version: position.clone(),
                        annotations: BTreeMap::new(),
                    },
                    provenance: ResourceProvenance::Local,
                }))),
            }
        }
        follower.pending.push_back(Ok(Fed::Bookmark(position)));
        Ok(follower.stream())
    }

    /// The kind's changes from now, as read events.
    pub async fn watch(&self, namespace: &str) -> Result<BoxStream<'static, Result<ReadWatchEvent<R>, ResourceError>>, ResourceError> {
        let (_, stream) = self.follow(namespace).await?;
        Ok(events(stream))
    }

    /// The name of each record that may have changed, from now, read from the kind's changes alone:
    /// no record is read or held. A position the records can no longer be followed from is an
    /// error, after which the names follow on from where they now read.
    pub async fn changed_names(&self, namespace: &str) -> Result<BoxStream<'static, Result<String, ResourceError>>, ResourceError> {
        let ticks = self.records.changes().await.map_err(ResourceError::other)?;
        if !self.holds_namespace(namespace) {
            return Ok(ticks.filter_map(|()| std::future::ready(None)).boxed());
        }
        let position = self.records.position().await.map_err(ResourceError::other)?;
        let names = Names { records: std::sync::Arc::clone(&self.records), ticks, position, pending: VecDeque::new() };
        Ok(detached(names.stream()))
    }

    /// [`Self::watch`], with a catch-up that has it read every change committed before the call.
    pub async fn watch_caught(
        &self,
        namespace: &str,
    ) -> Result<(BoxStream<'static, Result<ReadWatchEvent<R>, ResourceError>>, CatchUp), ResourceError> {
        let mut follower = Follower::open(self.clone(), namespace).await?;
        let (requests, catch_ups) = tokio::sync::mpsc::unbounded_channel();
        follower.catch_ups = Some(catch_ups);
        let catch_up: CatchUp = std::sync::Arc::new(move || {
            let (caught_up, answered) = tokio::sync::oneshot::channel();
            let sent = requests.send(caught_up).is_ok();
            Box::pin(async move {
                if sent {
                    let _ = answered.await;
                }
            })
        });
        Ok((events(follower.stream()), catch_up))
    }
}

/// `stream`, read on a task of its own as its reader asks for each item: a read the reader stops
/// waiting on still runs to its end there, and its item is the reader's next. The task ends with
/// the stream, or once nothing reads it.
fn detached<T: Send + 'static>(mut stream: BoxStream<'static, T>) -> BoxStream<'static, T> {
    type Asked<T> = tokio::sync::oneshot::Sender<Option<T>>;
    let (ask, mut asked) = tokio::sync::mpsc::channel::<Asked<T>>(1);
    tokio::spawn(flotilla_schema::reads::inherit(async move {
        while let Some(answer) = asked.recv().await {
            let item = stream.next().await;
            let ended = item.is_none();
            if answer.send(item).is_err() || ended {
                return;
            }
        }
    }));
    futures::stream::unfold(ask, |ask| async move {
        let (answer, answered) = tokio::sync::oneshot::channel();
        ask.send(answer).await.ok()?;
        answered.await.ok().flatten().map(|item| (item, ask))
    })
    .boxed()
}

/// A fed stream's events, its bookmarks left out.
fn events<R: Resource>(stream: FedStream<R>) -> BoxStream<'static, Result<ReadWatchEvent<R>, ResourceError>> {
    stream
        .filter_map(|fed| {
            std::future::ready(match fed {
                Ok(Fed::Event(event)) => Some(Ok(event)),
                Ok(Fed::Bookmark(_)) => None,
                Err(error) => Some(Err(error)),
            })
        })
        .boxed()
}
