//! A watch of one kind's engine records: every home's copies as they now read, then each change of
//! any home's records as the difference from what was read before it, with a bookmark of the
//! position each batch was read through. A watch resumed from a position a list or watch handed out
//! names each record changed since, then follows on.

use std::collections::{BTreeMap, VecDeque};

use flotilla_resources::{
    engine_records::{LogPosition, Record, Since},
    ReadResourceObject, ReadWatchEvent, Resource, ResourceError, ResourceProvenance, ResourceTombstone,
};
use futures::{stream::BoxStream, StreamExt};

use crate::kind::KindReads;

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
    pending: VecDeque<Result<Fed<R>, ResourceError>>,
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
        Ok(Self { kind, namespace: namespace.to_owned(), ticks, position, seen, pending: VecDeque::new() })
    }

    /// The events that take `name` from what was read to `copies`.
    fn diff(&mut self, name: &str, copies: BTreeMap<String, ReadResourceObject<R>>) {
        let before = self.seen.remove(name).unwrap_or_default();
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
        if !copies.is_empty() {
            self.seen.insert(name.to_owned(), copies);
        }
    }

    /// Reads what changed since the follower's position, as events and a bookmark.
    async fn advance(&mut self) -> Result<(), ResourceError> {
        if !self.kind.holds_namespace(&self.namespace) {
            return Ok(());
        }
        match self.kind.records.changed_since(&self.position).await.map_err(ResourceError::other)? {
            Since::Changed { names, through } => {
                for name in names.into_iter().filter(|name| !flotilla_resources::builtins::is_builtin(R::API_PATHS.kind, name)) {
                    let copies = self.kind.listed_copies(&name).await?;
                    let copies =
                        copies.into_iter().map(|record| (record.home.clone(), self.kind.read_in(&self.namespace, record))).collect();
                    self.diff(&name, copies);
                }
                self.position = through;
            }
            Since::Expired(reason) => {
                tracing::info!(kind = R::API_PATHS.kind, %reason, "a resource watch reads its records afresh");
                let (records, position) = self.kind.records.positioned().await.map_err(ResourceError::other)?;
                let mut now = by_name(&self.kind, &self.namespace, records);
                let names: Vec<_> =
                    self.seen.keys().chain(now.keys()).cloned().collect::<std::collections::BTreeSet<_>>().into_iter().collect();
                for name in names {
                    let copies = now.remove(&name).unwrap_or_default();
                    self.diff(&name, copies);
                }
                self.position = position;
            }
        }
        self.pending.push_back(Ok(Fed::Bookmark(self.position.encode())));
        Ok(())
    }

    fn stream(self) -> FedStream<R> {
        futures::stream::unfold(self, |mut follower| async move {
            loop {
                if let Some(item) = follower.pending.pop_front() {
                    return Some((item, follower));
                }
                follower.ticks.next().await?;
                if let Err(error) = follower.advance().await {
                    follower.pending.push_back(Err(error));
                }
            }
        })
        .boxed()
    }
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
        Ok(stream
            .filter_map(|fed| {
                std::future::ready(match fed {
                    Ok(Fed::Event(event)) => Some(Ok(event)),
                    Ok(Fed::Bookmark(_)) => None,
                    Err(error) => Some(Err(error)),
                })
            })
            .boxed())
    }
}
