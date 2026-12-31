//! One engine port for a plain kind.
//!
//! [`PlainRecords`] is the [`KindRecords`] port of a [`PlainKind`] over the decided store. Each
//! record is written at its home through the plain-kind port; every home's are read from the
//! store's views.

use std::{collections::BTreeMap, marker::PhantomData, sync::Arc};

use super::reads::{by_name, resolvable, StoreReads};
use super::watch::SharedChanges;
use chrono::{DateTime, Utc};
use flotilla_engine_store::stream::Service;
use flotilla_engine_store::{
    plain::{PendingChange, PlainError, PlainLog},
    views::Found,
};
use flotilla_resources::{
    engine_records::{KindRecords, LogPosition, Record, Since, Stamps, Ticks, WriteError},
    unreadable::UnreadableRecord,
    Resource,
};
use flotilla_schema::{Kind, NewChange, Timestamp};
use futures::stream::BoxStream;

/// How often a write that loses a race to another writer of its name reads and tries again.
const WRITE_ATTEMPTS: usize = 3;

/// One home's record as the resource it reads as, or why it does not.
type Held<K> = Result<Record<<K as PlainKind>::Resource>, String>;

/// A plain kind served as resource records.
pub trait PlainKind: Kind + PartialEq + Send + Sync + 'static {
    /// The resource kind it is served as.
    type Resource: Resource;

    /// The writer recorded on this port's writes.
    const WRITER: &'static str;

    /// The spec the record reads as.
    fn spec(&self) -> Result<<Self::Resource as Resource>::Spec, String>;

    /// The labels the record reads as, read back from what it holds; none unless it says.
    fn labels(&self) -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    /// The record a spec writes.
    fn from_spec(spec: <Self::Resource as Resource>::Spec) -> Result<Self, String>;
}

/// `record`, created at `created_at`, as the resource, with no status.
fn object<K: PlainKind>(name: String, home: String, version: u64, created_at: DateTime<Utc>, record: &K) -> Held<K> {
    let spec = record.spec().map_err(|error| format!("{} {name} at {home}: {error}", <K as Kind>::KIND))?;
    let labels = record.labels();
    Ok(Record { name, home, version, created_at, labels, annotations: BTreeMap::new(), spec, status: None })
}

/// `found` as the resource.
fn found<K: PlainKind>(found: &Found<K>) -> Held<K> {
    object(found.name.clone(), found.home.to_string(), found.version, found.created_at.to_datetime(), &*found.value)
}

/// A record that does not encode is reported and left out.
fn encoded<K: PlainKind>(held: Held<K>) -> Option<Record<K::Resource>> {
    held.map_err(|error| tracing::warn!(%error, kind = K::KIND, "skipping a record that does not encode")).ok()
}

/// The records of one plain kind in the decided store at one home.
pub struct PlainRecords<K: PlainKind> {
    home: String,
    log: PlainLog,
    reads: StoreReads,
    // One follower for every watcher of these records on this daemon.
    changes: SharedChanges,
    clock: Arc<dyn flotilla_resources::Clock>,
    kind: PhantomData<fn() -> K>,
}

impl<K: PlainKind> std::fmt::Debug for PlainRecords<K> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("PlainRecords").field("home", &self.home).finish_non_exhaustive()
    }
}

impl<K: PlainKind> PlainRecords<K> {
    /// Opens this home's writer over `service`.
    pub fn open(service: Arc<Service>, clock: Arc<dyn flotilla_resources::Clock>) -> Result<Self, String> {
        let log = PlainLog::new(service.store());
        let home = log.home().to_owned();
        Ok(Self {
            changes: SharedChanges::new(Arc::clone(&service), [K::CODE], K::KIND),
            reads: StoreReads::new(service.store()),
            home,
            log,
            clock,
            kind: PhantomData,
        })
    }

    /// The views its records are read from.
    pub(super) fn reads(&self) -> &StoreReads {
        &self.reads
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// Writes this home's record `name` as `value`, created or replaced, re-reading and trying
    /// again when another writer of the name wins the race.
    /// Refused as stale when a `version` is given and the record has moved from it: the log's
    /// edit at the version read checks it again.
    fn write(&self, name: &str, version: Option<u64>, value: &K) -> Result<Record<K::Resource>, WriteError> {
        let mut lost = None;
        for _ in 0..WRITE_ATTEMPTS {
            let current = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())?;
            WriteError::unless_at(version, current.as_ref().map(|current| current.version))?;
            let written = match current {
                Some(current) => self.log.edit(name, current.version, value, &PendingChange::new(NewChange::new(K::WRITER, self.now()))),
                None => self.log.create(name, value, &PendingChange::new(NewChange::new(K::WRITER, self.now()))),
            };
            match written {
                Ok(written) => {
                    let created_at = self.log.created::<K>(name, &self.home).map_err(|error| error.to_string())?.to_datetime();
                    return Ok(object(name.to_owned(), self.home.clone(), written, created_at, value)?);
                }
                Err(error @ (PlainError::Conflict { .. } | PlainError::Exists { .. } | PlainError::Missing { .. })) => lost = Some(error),
                Err(error) => return Err(format!("write {} {name}: {error}", K::KIND).into()),
            }
        }
        let last = lost.map(|error| error.to_string()).unwrap_or_default();
        Err(format!("write {} {name}: lost {WRITE_ATTEMPTS} races with concurrent writers, the last: {last}", K::KIND).into())
    }
}

impl<K: PlainKind> flotilla_store::ServesKinds for PlainRecords<K> {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![flotilla_resources::engine_records::KindPort::of::<K::Resource>(self.clone())]
    }
}

#[async_trait::async_trait]
impl<K: PlainKind> KindRecords<K::Resource> for PlainRecords<K> {
    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        vec![K::CODE]
    }

    fn stamps(&self) -> Stamps {
        Stamps::Dropped
    }

    /// From the shared follower of the log.
    fn ticks(&self) -> Ticks {
        Ticks::Followed
    }

    fn home(&self) -> String {
        self.home.clone()
    }

    async fn get(&self, name: &str) -> Result<Option<Record<K::Resource>>, String> {
        let copies =
            self.reads.viewed()?.named::<K>(name).and_then(|held| held.resolving(&self.home)).map_err(|error| error.to_string())?;
        let held = copies.iter().find(|copy| *copy.home == self.home).or(copies.first());
        held.map(found::<K>).transpose()
    }

    async fn list(&self) -> Result<Vec<Record<K::Resource>>, String> {
        let held = resolvable::<K>(&self.reads.viewed()?, &self.home).map_err(|error| error.to_string())?;
        Ok(held.iter().filter_map(|held| encoded::<K>(found(held))).collect())
    }

    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, String> {
        self.reads.unreadable(&[K::CODE])
    }

    async fn sources(&self) -> Result<Vec<Record<K::Resource>>, String> {
        Ok(self.positioned().await?.0)
    }

    async fn positioned(&self) -> Result<(Vec<Record<K::Resource>>, LogPosition), String> {
        let read = self.reads.viewed()?;
        let records =
            by_name::<K>(&read).map_err(|error| error.to_string())?.values().filter_map(|held| encoded::<K>(found(held))).collect();
        Ok((records, LogPosition::logged(read.watermarks())))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(self.reads.viewed()?.watermarks()))
    }

    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        self.reads.logged_since(K::CODE, position).await
    }

    /// Every home's record `name`.
    async fn copies(&self, name: &str) -> Result<Vec<Record<K::Resource>>, String> {
        let copies =
            self.reads.viewed()?.named::<K>(name).and_then(|held| held.resolving(&self.home)).map_err(|error| error.to_string())?;
        Ok(copies.iter().filter_map(|held| encoded::<K>(found(held))).collect())
    }

    async fn apply(
        &self,
        name: &str,
        version: Option<u64>,
        _labels: &BTreeMap<String, String>,
        _annotations: &BTreeMap<String, String>,
        spec: &<K::Resource as Resource>::Spec,
    ) -> Result<Record<K::Resource>, WriteError> {
        self.write(name, version, &K::from_spec(spec.clone())?)
    }

    async fn set_status(
        &self,
        name: &str,
        _version: u64,
        _status: &<K::Resource as Resource>::Status,
    ) -> Result<Record<K::Resource>, WriteError> {
        Err(format!("{} {name} keeps no status", K::KIND).into())
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        let Some(current) = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())? else { return Ok(()) };
        match self.log.delete::<K>(name, current.version, &PendingChange::new(NewChange::new(K::WRITER, self.now()))) {
            Ok(()) | Err(PlainError::Missing { .. }) => Ok(()),
            Err(error) => Err(format!("delete {} {name}: {error}", K::KIND)),
        }
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        self.changes.subscribe().map_err(|error| error.to_string())
    }
}
