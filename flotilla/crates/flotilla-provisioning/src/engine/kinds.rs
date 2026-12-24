//! FulfilmentKind on the engine, its only path.
//!
//! [`EngineKinds`] is the [`KindRecords`] port of FulfilmentKind over the decided store. This
//! home writes its own kinds through the plain-kind port; every home's are read from the store's
//! views.
//!
//! A kind holds only its own fields; its writer is its change's. A manifest's or an operator's kind
//! takes the definitions' change ([`provenance`]); a kind the daemon seeds for its host is
//! `seeding`'s; admission's placement snapshot is `admission`'s, with the Convoy it was frozen for
//! as the change's item.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_engine_store::{
    plain::{PendingChange, PlainError, PlainLog},
    views::{Found, ViewRead},
};
use flotilla_resources::{
    definition_provenance::SEEDING_MANAGER,
    definitions::{origin, stamp},
    engine_records::{KindRecords, LogPosition, Record, Since, Ticks, WriteError},
    unreadable::UnreadableRecord,
    FulfilmentKind, FulfilmentKindSpec, CONVOY_LABEL, MANAGED_BY_LABEL, PLACEMENT_SNAPSHOT_KIND, PREPARED_SNAPSHOT_LABEL,
};
use flotilla_schema::{ChangeHeader, ChangeItem, Identity, Kind, KindCode, NewChange, Timestamp};
use flotilla_schema_sqlite::stream::Service;
use futures::stream::BoxStream;

use super::provenance;
use super::reads::{by_name, names_at, resolvable, resolved, written_since, StoreReads};
use super::watch::SharedChanges;
use crate::stored::{manifest_root::ManifestRoot, placement::FulfilmentKindDefinition};

const KIND: &str = <FulfilmentKindDefinition as Kind>::KIND;
const CODE: KindCode = <FulfilmentKindDefinition as Kind>::CODE;
const CONVOY: KindCode = <flotilla_state_machines::Resource<flotilla_state_machines::machines::convoy::Convoy> as Kind>::CODE;
/// A root's baselines hold the paths its kinds read with, so a root's change re-reads its home's kinds.
const ROOT: KindCode = <flotilla_state_machines::Resource<ManifestRoot> as Kind>::CODE;

const SEEDING: &str = "seeding";

/// How often a write that loses a race to another writer of its name reads and tries again.
const WRITE_ATTEMPTS: usize = 3;

/// The writer of a delete, which names no origin: the port deletes what its callers remove.
const WRITER: &str = "kind-records";

/// One home's record as the resource.
type Held = Record<FulfilmentKind>;

fn is_snapshot(labels: &BTreeMap<String, String>) -> bool {
    labels.get(PREPARED_SNAPSHOT_LABEL).is_some_and(|value| value == PLACEMENT_SNAPSHOT_KIND)
}

/// The change a writer stamping `labels` and `annotations` makes at `home`.
pub(crate) fn change_of(
    labels: &BTreeMap<String, String>,
    annotations: &BTreeMap<String, String>,
    home: &str,
    at: Timestamp,
) -> Result<NewChange, String> {
    if is_snapshot(labels) {
        let items: Vec<ChangeItem> = labels
            .get(CONVOY_LABEL)
            .map(|convoy| ChangeItem { record: Identity { kind: CONVOY, name: convoy.clone(), home: home.to_owned() }, revision: None })
            .into_iter()
            .collect();
        return Ok(NewChange::new(provenance::ADMISSION, at).with_items(items));
    }
    if labels.get(MANAGED_BY_LABEL).is_some_and(|value| value == SEEDING_MANAGER) {
        return Ok(NewChange::new(SEEDING, at));
    }
    Ok(provenance::change_of(&origin(labels, annotations)?, home, at))
}

/// A record's labels and annotations.
type Stamps = (BTreeMap<String, String>, BTreeMap<String, String>);

/// The stamps record `name`'s last change reads back as.
fn stamps(read: &ViewRead, roots: &mut provenance::Roots, name: &str, change: Option<&ChangeHeader>) -> Stamps {
    match change.map(|change| change.writer.as_str()) {
        Some(provenance::ADMISSION) => {
            let mut labels = BTreeMap::from([(PREPARED_SNAPSHOT_LABEL.to_owned(), PLACEMENT_SNAPSHOT_KIND.to_owned())]);
            if let Some(convoy) = change.and_then(|change| change.items.iter().find(|item| item.record.kind == CONVOY)) {
                labels.insert(CONVOY_LABEL.to_owned(), convoy.record.name.clone());
            }
            (labels, BTreeMap::new())
        }
        Some(SEEDING) => (BTreeMap::from([(MANAGED_BY_LABEL.to_owned(), SEEDING_MANAGER.to_owned())]), BTreeMap::new()),
        _ => stamp(&provenance::origin_of(read, roots, KIND, name, change, None)),
    }
}

/// `found` as the resource, with the stamps its last change says.
fn object(read: &ViewRead, roots: &mut provenance::Roots, found: &Found<FulfilmentKindDefinition>) -> Held {
    let change = read.cause(CODE, &found.name, &found.home);
    let (labels, annotations) = stamps(read, roots, &found.name, change.as_deref());
    Record {
        name: found.name.clone(),
        home: found.home.to_string(),
        version: found.version,
        created_at: found.created_at.to_datetime(),
        labels,
        annotations,
        spec: found.value.spec(),
        status: None,
    }
}

/// The fulfilment kinds of the decided store at one home.
pub struct EngineKinds {
    home: String,
    log: PlainLog,
    reads: StoreReads,
    // One follower for every watcher of these records on this daemon.
    changes: SharedChanges,
    clock: Arc<dyn flotilla_resources::Clock>,
}

impl std::fmt::Debug for EngineKinds {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EngineKinds").field("home", &self.home).finish_non_exhaustive()
    }
}

impl EngineKinds {
    /// Opens this home's kind writer over `service`.
    pub fn open(service: Arc<Service>, clock: Arc<dyn flotilla_resources::Clock>) -> Result<Self, String> {
        let log = PlainLog::new(service.store());
        let home = log.home().to_owned();
        Ok(Self {
            changes: SharedChanges::new(Arc::clone(&service), [CODE], "fulfilment kinds"),
            reads: StoreReads::new(service.store()),
            home,
            log,
            clock,
        })
    }

    /// Every home's records, by name, then home.
    fn records(&self, read: &ViewRead) -> BTreeMap<(String, String), Held> {
        // One read of each root the kinds name, whatever their number.
        let roots = &mut provenance::Roots::default();
        by_name::<FulfilmentKindDefinition>(read).into_iter().map(|(key, found)| (key, object(read, roots, &found))).collect()
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// Refused as stale when a `version` is given and the record has moved from it: the log's
    /// edit at the version read checks it again.
    fn write(
        &self,
        name: &str,
        version: Option<u64>,
        labels: &BTreeMap<String, String>,
        annotations: &BTreeMap<String, String>,
        value: &FulfilmentKindDefinition,
    ) -> Result<Held, WriteError> {
        for _ in 0..WRITE_ATTEMPTS {
            let change = PendingChange::joining(change_of(labels, annotations, &self.home, self.now())?);
            let current = self.log.get::<FulfilmentKindDefinition>(name, &self.home).map_err(|error| error.to_string())?;
            WriteError::unless_at(version, current.as_ref().map(|current| current.version))?;
            let written = match current {
                // An unchanged kind written again for the same reason logs nothing; for a new reason
                // it is written again under that change.
                Some(current) if current.spec == *value => {
                    let last = self.log.last_change::<FulfilmentKindDefinition>(name, &self.home).map_err(|error| error.to_string())?;
                    if last.is_some_and(|last| last.writer == change.change().writer && last.items == change.change().items) {
                        Ok(current.version)
                    } else {
                        self.log.touch::<FulfilmentKindDefinition>(name, current.version, &change)
                    }
                }
                Some(current) => self.log.edit(name, current.version, value, &change),
                None => self.log.create(name, value, &change),
            };
            match written {
                Ok(version) => {
                    let created = self.log.created::<FulfilmentKindDefinition>(name, &self.home).map_err(|error| error.to_string())?;
                    return Ok(Record {
                        name: name.to_owned(),
                        home: self.home.clone(),
                        version,
                        created_at: created.to_datetime(),
                        labels: labels.clone(),
                        annotations: annotations.clone(),
                        spec: value.spec(),
                        status: None,
                    });
                }
                Err(PlainError::Conflict { .. } | PlainError::Exists { .. } | PlainError::Missing { .. }) => continue,
                Err(error) => return Err(format!("write {KIND} {name}: {error}").into()),
            }
        }
        Err(format!("write {KIND} {name}: lost {WRITE_ATTEMPTS} races with concurrent writers").into())
    }
}

impl flotilla_store::ServesKinds for EngineKinds {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![flotilla_resources::engine_records::KindPort::of::<FulfilmentKind>(self.clone())]
    }
}

#[async_trait::async_trait]
impl KindRecords<FulfilmentKind> for EngineKinds {
    fn codes(&self) -> Vec<KindCode> {
        vec![CODE, ROOT]
    }

    /// From the shared follower of the log.
    fn ticks(&self) -> Ticks {
        Ticks::Followed
    }

    fn home(&self) -> String {
        self.home.clone()
    }

    async fn get(&self, name: &str) -> Result<Option<Held>, String> {
        let read = self.reads.viewed()?;
        let copies = read.named::<FulfilmentKindDefinition>(name).resolving(&self.home).map_err(|error| error.to_string())?;
        let held = copies.iter().find(|copy| *copy.home == self.home).or(copies.first());
        Ok(held.map(|held| object(&read, &mut provenance::Roots::default(), held)))
    }

    async fn list(&self) -> Result<Vec<Held>, String> {
        let read = self.reads.viewed()?;
        let roots = &mut provenance::Roots::default();
        let held = resolvable::<FulfilmentKindDefinition>(&read, &self.home);
        let records = held.into_iter().map(|(key, found)| (key, object(&read, roots, &found))).collect();
        Ok(resolved(&records, &self.home).into_iter().map(|(_, _, held)| held.clone()).collect())
    }

    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, String> {
        self.reads.unreadable(&[CODE])
    }

    async fn sources(&self) -> Result<Vec<Held>, String> {
        Ok(self.records(&self.reads.viewed()?).into_values().collect())
    }

    async fn positioned(&self) -> Result<(Vec<Held>, LogPosition), String> {
        let read = self.reads.viewed()?;
        Ok((self.records(&read).into_values().collect(), LogPosition::logged(read.watermarks())))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(self.reads.viewed()?.watermarks()))
    }

    /// A root's change names every kind of its home: its baselines hold the paths they read with.
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        let read = self.reads.viewed()?;
        let (changed, through) = match written_since(&read, &[CODE, ROOT], position) {
            Ok(written) => written,
            Err(reason) => return Ok(Since::Expired(reason)),
        };
        let mut names = BTreeSet::new();
        for identity in changed {
            if identity.kind == ROOT {
                names.extend(names_at::<FulfilmentKindDefinition>(&read, &identity.home));
            } else {
                names.insert(identity.name);
            }
        }
        Ok(Since::Changed { names, through: LogPosition::logged(through) })
    }

    /// Every home's record `name`.
    async fn copies(&self, name: &str) -> Result<Vec<Held>, String> {
        let read = self.reads.viewed()?;
        let roots = &mut provenance::Roots::default();
        let copies = read.named::<FulfilmentKindDefinition>(name).resolving(&self.home).map_err(|error| error.to_string())?;
        Ok(copies.iter().map(|held| object(&read, roots, held)).collect())
    }

    async fn apply(
        &self,
        name: &str,
        version: Option<u64>,
        labels: &BTreeMap<String, String>,
        annotations: &BTreeMap<String, String>,
        spec: &FulfilmentKindSpec,
    ) -> Result<Held, WriteError> {
        self.write(name, version, labels, annotations, &FulfilmentKindDefinition::new(spec)?)
    }

    async fn set_status(&self, name: &str, _version: u64, _status: &()) -> Result<Held, WriteError> {
        Err(format!("{KIND} {name}: a fulfilment kind has no status").into())
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        let Some(current) = self.log.get::<FulfilmentKindDefinition>(name, &self.home).map_err(|error| error.to_string())? else {
            return Ok(());
        };
        match self.log.delete::<FulfilmentKindDefinition>(name, current.version, &PendingChange::new(NewChange::new(WRITER, self.now()))) {
            Ok(()) | Err(PlainError::Missing { .. }) => Ok(()),
            Err(error) => Err(format!("delete {KIND} {name}: {error}")),
        }
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        self.changes.subscribe().map_err(|error| error.to_string())
    }
}
