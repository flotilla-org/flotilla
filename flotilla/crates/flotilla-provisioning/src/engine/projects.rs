//! Project on the engine, its only path (#3824 layer 3b).
//!
//! [`EngineProjects`] is the [`KindRecords`] port of Project over the decided store. Each home
//! writes the Projects it declares through the plain-kind port, and project operations' record of
//! each beside it; every home's are read from the store's views.
//!
//! A Project reads as the resource:
//! - its origin as the stamps its writers wrote, rebuilt from its last change as on every
//!   definition kind ([`provenance`](super::provenance)): its row holds only its own fields (#4024);
//! - its status from two sources. Project operations' conditions come from the [`ProjectOpsRecord`]
//!   at the Project's home. The dispatch queue, its error and its attention are the dispatch
//!   reconciler's judgement: held in memory at the home that computes it, served on that home's
//!   reads, never stored. A restart recomputes it.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use flotilla_engine_store::{
    plain::{PendingChange, PlainError, PlainLog},
    views::ViewRead,
};
use flotilla_resources::{
    definitions::{origin, stamp, DefinitionOrigin},
    engine_records::{KindRecords, LogPosition, Record, Since, Ticks, UnloggedJournal, WriteError},
    unreadable::UnreadableRecord,
    DeclarationRefusedCondition, DispatchQueueAttention, DispatchQueueEntry, OperationalEntriesCondition, Project, ProjectSpec,
    ProjectStatus,
};
use flotilla_schema::{Kind, KindCode, NewChange, Timestamp};
use flotilla_schema_sqlite::stream::Service;
use futures::stream::BoxStream;

use super::provenance;
use super::reads::{names_at, written_since, StoreReads};
use super::watch::SharedChanges;
use crate::stored::manifest_root::ManifestRoot;
use crate::stored::project::{ProjectDefinition, ProjectOpsRecord};

const KIND: &str = "Project";
const PROJECT: KindCode = <ProjectDefinition as Kind>::CODE;
const OPS: KindCode = <ProjectOpsRecord as Kind>::CODE;
/// The ManifestRoot's code: a root's baselines hold the paths its Projects read with, so a root's
/// change re-reads its home's Projects.
const ROOT: KindCode = <flotilla_state_machines::Resource<ManifestRoot> as Kind>::CODE;

/// How often a write that loses a race to another writer of its name reads and tries again.
const WRITE_ATTEMPTS: usize = 3;

/// The writer of the project operations' records, and of a delete.
const WRITER: &str = "project-records";

/// One home's records of one Project name, with their versions; the definition with its origin,
/// rebuilt from its last change.
#[derive(Clone, Default)]
struct Held {
    project: Option<(u64, Arc<ProjectDefinition>, DefinitionOrigin)>,
    ops: Option<(u64, Arc<ProjectOpsRecord>)>,
    /// When the Project's definition was created; none while none is held.
    created: Option<chrono::DateTime<chrono::Utc>>,
}

/// Every home's records, by name and home.
type Records = BTreeMap<(String, String), Held>;

/// One home's Project as the resource it reads as, or why it does not.
type Object = Result<Record<Project>, String>;

/// The dispatch reconciler's judgement of one Project at this home, with a revision that moves on
/// each change, so a Project's version moves with it.
#[derive(Clone, Default, PartialEq)]
struct Queue {
    entries: Vec<DispatchQueueEntry>,
    error: Option<String>,
    attention: Option<DispatchQueueAttention>,
}

#[derive(Default)]
struct Judged {
    queue: Queue,
    revision: u64,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn datetime(at: Timestamp) -> chrono::DateTime<chrono::Utc> {
    at.to_datetime().unwrap_or_else(|| {
        tracing::warn!(%at, "a project operations time is outside the representable range; reading it as the epoch");
        Default::default()
    })
}

/// `held` as the resource, with `judged` (this home's judgement) when the record is this home's.
fn object(name: &str, home: &str, held: &Held, judged: Option<&Judged>) -> Option<Object> {
    let (version, project, origin) = held.project.as_ref()?;
    let ops = held.ops.as_ref().map(|(_, ops)| ops);
    let queue = judged.map(|judged| judged.queue.clone()).unwrap_or_default();
    let status = ProjectStatus {
        declaration_refused: ops.and_then(|ops| ops.refused.as_ref()).map(|refused| DeclarationRefusedCondition {
            entry_path: refused.entry_path.to_string(),
            message: refused.message.to_string(),
            since: datetime(refused.since),
            observed_at: datetime(refused.observed_at),
        }),
        operational_entries: ops
            .and_then(|ops| ops.entries.as_ref())
            .map(|entries| OperationalEntriesCondition { ready: entries.ready, message: entries.message.to_string() }),
        dispatch_queue: queue.entries,
        dispatch_queue_error: queue.error,
        dispatch_queue_attention: queue.attention,
    };
    let (labels, annotations) = stamp(origin);
    let version = composed_version(*version, held.ops.as_ref().map(|(version, _)| *version), judged.map_or(0, |judged| judged.revision));
    let Some(created_at) = held.created else { return Some(Err(format!("{KIND} {name} at {home} has no creation time"))) };
    Some(Ok(Record {
        name: name.to_owned(),
        home: home.to_owned(),
        version,
        created_at,
        labels,
        annotations,
        spec: project.spec().clone(),
        status: Some(status),
    }))
}

/// The version a Project reads at: its records' latest log version, above the judgement's
/// revision. Log versions are this home's write sequence, so they only rise, across a delete and
/// a create of the same name too; a judgement change raises the low part under an unchanged log.
/// Two accepted gaps, both in the low part: a restart forgets the judgement, and its revision wraps
/// after 2^24 changes under one log version; either may repeat a version read before.
fn composed_version(project: u64, ops: Option<u64>, revision: u64) -> u64 {
    let logged = project.max(ops.unwrap_or(0));
    debug_assert!(logged < 1 << (u64::BITS - JUDGEMENT_BITS), "log version {logged} leaves no room for the judgement's revision");
    (logged << JUDGEMENT_BITS) | (revision & ((1 << JUDGEMENT_BITS) - 1))
}

/// The low bits of a Project's version that count judgement changes.
const JUDGEMENT_BITS: u32 = 24;

/// `home`'s records of Project `name`, as `read` holds them; its definition's origin rebuilt from
/// its last change. Refused while one of them is unreadable.
fn held(read: &ViewRead, roots: &mut provenance::Roots, name: &str, home: &str) -> Result<Held, String> {
    let project = read.found::<ProjectDefinition>(name, home).map_err(|error| error.to_string())?.map(|found| {
        let change = read.cause(PROJECT, name, home);
        let mut origin = provenance::origin_of(read, roots, KIND, name, change.as_deref(), None);
        if let DefinitionOrigin::ProjectDeclaration { directory, .. } = &mut origin {
            *directory = found.value.declaration_directory.as_deref().map(str::to_owned);
        }
        (found, origin)
    });
    let ops = read.found::<ProjectOpsRecord>(name, home).map_err(|error| error.to_string())?.map(|found| (found.version, found.value));
    let created = project.as_ref().map(|(found, _)| found.created_at.to_datetime());
    Ok(Held { project: project.map(|(found, origin)| (found.version, found.value, origin)), ops, created })
}

/// Every home's records, by name and home, and the keys of those with an unreadable part.
fn records(read: &ViewRead) -> (Records, BTreeSet<(String, String)>) {
    // One read of each root the Projects name, whatever their number.
    let mut roots = provenance::Roots::default();
    let (mut records, mut unreadable) = (Records::new(), BTreeSet::new());
    for home in read.homes() {
        for name in names_at::<ProjectDefinition>(read, home).into_iter().chain(names_at::<ProjectOpsRecord>(read, home)) {
            let key = (name, home.to_owned());
            if records.contains_key(&key) || unreadable.contains(&key) {
                continue;
            }
            match held(read, &mut roots, &key.0, home) {
                Ok(held) => _ = records.insert(key, held),
                Err(_) => _ = unreadable.insert(key),
            }
        }
    }
    (records, unreadable)
}

/// Every home's records of Project `name`, by name and home. Refused while an unreadable one may be
/// what `local` takes for the name.
fn named(read: &ViewRead, name: &str, local: &str) -> Result<Records, String> {
    let mut roots = provenance::Roots::default();
    let (mut records, mut refused) = (Records::new(), None);
    for home in read.homes() {
        match held(read, &mut roots, name, home) {
            Ok(held) if held.project.is_some() || held.ops.is_some() => _ = records.insert((name.to_owned(), home.to_owned()), held),
            Ok(_) => {}
            Err(error) => _ = refused.get_or_insert(error),
        }
    }
    match refused {
        Some(refused) if !records.contains_key(&(name.to_owned(), local.to_owned())) => Err(refused),
        _ => Ok(records),
    }
}

/// The Project records of the decided store at one home.
pub struct EngineProjects {
    home: String,
    log: PlainLog,
    reads: StoreReads,
    // One follower for every watcher of these records on this daemon.
    changes: SharedChanges,
    /// This home's dispatch judgements, by Project name.
    judged: Mutex<BTreeMap<String, Judged>>,
    /// Held across each write, so this home's writes of one Project (its definition and its
    /// operations record together) never interleave. Taken before `judged`.
    writing: Mutex<()>,
    /// Ticks on each change of a judgement, which the log does not carry, with their count.
    judged_changes: tokio::sync::watch::Sender<u64>,
    /// The names each change of a judgement touched. Taken under `judged`.
    unlogged: Mutex<UnloggedJournal>,
    clock: Arc<dyn flotilla_resources::Clock>,
}

impl std::fmt::Debug for EngineProjects {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EngineProjects").field("home", &self.home).finish_non_exhaustive()
    }
}

impl EngineProjects {
    /// Opens this home's Project writer over `service`.
    pub fn open(service: Arc<Service>, clock: Arc<dyn flotilla_resources::Clock>) -> Result<Self, String> {
        let log = PlainLog::new(service.store());
        let home = log.home().to_owned();
        Ok(Self {
            changes: SharedChanges::new(Arc::clone(&service), [PROJECT, OPS, ROOT], "projects"),
            reads: StoreReads::new(service.store()),
            home,
            log,
            judged: Mutex::default(),
            writing: Mutex::default(),
            judged_changes: tokio::sync::watch::Sender::new(0),
            unlogged: Mutex::default(),
            clock,
        })
    }

    /// This home's judgements, as `read` holds this home's Projects: a judgement outlives no
    /// Project of this home, so whatever removed it, a later one of the name starts afresh (its log
    /// version is above anything the old one read at).
    fn judged(&self, read: &ViewRead) -> MutexGuard<'_, BTreeMap<String, Judged>> {
        let mut judged = locked(&self.judged);
        judged.retain(|name, _| read.version(PROJECT, name, &self.home).is_some());
        judged
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// Every record of `name` as the resource, by home; this home's with its judgement.
    fn objects(&self, records: &Records, judged: &BTreeMap<String, Judged>, name: &str) -> Vec<Object> {
        records
            .range((name.to_owned(), String::new())..)
            .take_while(|((held, _), _)| held == name)
            .filter_map(|((_, home), held)| object(name, home, held, (*home == self.home).then(|| judged.get(name)).flatten()))
            .collect()
    }

    /// This home's current Project `name`.
    fn current(&self, name: &str) -> Object {
        let read = self.reads.viewed()?;
        let held = held(&read, &mut provenance::Roots::default(), name, &self.home)?;
        let judged = self.judged(&read);
        object(name, &self.home, &held, judged.get(name)).ok_or_else(|| format!("{KIND} {name} is not held here"))?
    }

    /// Writes this home's record `name` of `K` as `edit` makes it from the current one (or none),
    /// re-reading and trying again when another writer of the name wins the race. `edit` returning
    /// none leaves the record as it is. A record written for `origin` is its change's: unchanged
    /// but declared for a new reason, it is written again under that change (#4024).
    fn write<K: Kind + Clone + PartialEq>(
        &self,
        name: &str,
        origin: Option<&DefinitionOrigin>,
        edit: impl Fn(Option<&K>) -> Result<Option<K>, String>,
    ) -> Result<(), String> {
        for _ in 0..WRITE_ATTEMPTS {
            let change = match origin {
                Some(origin) => PendingChange::joining(provenance::change_of(origin, &self.home, self.now())),
                None => PendingChange::new(NewChange::new(WRITER, self.now())),
            };
            let current = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())?;
            let Some(value) = edit(current.as_ref().map(|current| &current.spec))? else { return Ok(()) };
            let written = match current {
                Some(current) if current.spec == value => {
                    if origin.is_none() {
                        return Ok(());
                    }
                    // Read apart from the record: another write between the two moves its version,
                    // so the touch below is refused as a conflict and the loop reads again.
                    let last = self.log.last_change::<K>(name, &self.home).map_err(|error| error.to_string())?;
                    if last.is_some_and(|last| last.writer == change.change().writer && last.items == change.change().items) {
                        return Ok(());
                    }
                    self.log.touch::<K>(name, current.version, &change)
                }
                Some(current) => self.log.edit(name, current.version, &value, &change),
                None => self.log.create(name, &value, &change),
            };
            match written {
                Ok(_) => return Ok(()),
                Err(PlainError::Conflict { .. } | PlainError::Exists { .. } | PlainError::Missing { .. }) => continue,
                Err(error) => return Err(format!("write {} {name}: {error}", K::KIND)),
            }
        }
        Err(format!("write {} {name}: lost {WRITE_ATTEMPTS} races with concurrent writers", K::KIND))
    }

    fn remove<K: Kind>(&self, name: &str) -> Result<(), String> {
        let Some(current) = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())? else { return Ok(()) };
        match self.log.delete::<K>(name, current.version, &PendingChange::new(NewChange::new(WRITER, self.now()))) {
            Ok(()) | Err(PlainError::Missing { .. }) => Ok(()),
            Err(error) => Err(format!("delete {} {name}: {error}", K::KIND)),
        }
    }

    /// Replaces this home's judgement of `name`; a change moves its revision and ticks watchers.
    fn judge(&self, name: &str, queue: Queue) {
        let mut judged = locked(&self.judged);
        let held = judged.entry(name.to_owned()).or_default();
        if held.queue != queue {
            held.queue = queue;
            held.revision += 1;
            self.judged_change(name);
        }
    }

    /// Counts a change of `name`'s judgement, under the judgements' lock, and ticks watchers.
    fn judged_change(&self, name: &str) {
        let count = locked(&self.unlogged).record([name.to_owned()]);
        self.judged_changes.send_replace(count);
    }

    /// A reading through `homes`' sequences and the judgements counted so far; taken under the
    /// judgements' lock, with the records it positions.
    fn positioned_at(&self, homes: BTreeMap<String, u64>) -> LogPosition {
        LogPosition { homes, unlogged: Some(locked(&self.unlogged).read()) }
    }
}

/// One name's records as several homes' resolve at `home`: its own, else the lexically first
/// home's (the order `objects` gives).
fn prefer(mut objects: Vec<Object>, home: &str) -> Option<Object> {
    match objects.iter().position(|object| object.as_ref().is_ok_and(|object| object.home == home)) {
        Some(index) => Some(objects.swap_remove(index)),
        None => objects.into_iter().next(),
    }
}

fn skip_unencoded(held: Object) -> Option<Record<Project>> {
    held.map_err(|error| tracing::warn!(%error, "skipping a project record that does not encode")).ok()
}

impl flotilla_store::ServesKinds for EngineProjects {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![flotilla_resources::engine_records::KindPort::of::<Project>(self.clone())]
    }
}

#[async_trait::async_trait]
impl KindRecords<Project> for EngineProjects {
    fn codes(&self) -> Vec<KindCode> {
        vec![PROJECT, OPS, ROOT]
    }

    /// From the shared follower of the log, and from the judge of dispatch.
    fn ticks(&self) -> Ticks {
        Ticks::Followed
    }

    /// This home's dispatch judgements.
    fn unlogged_changes(&self) -> Option<u64> {
        Some(locked(&self.unlogged).count())
    }

    fn home(&self) -> String {
        self.home.clone()
    }

    async fn get(&self, name: &str) -> Result<Option<Record<Project>>, String> {
        let read = self.reads.viewed()?;
        let records = named(&read, name, &self.home)?;
        let judged = self.judged(&read);
        prefer(self.objects(&records, &judged, name), &self.home).transpose()
    }

    async fn list(&self) -> Result<Vec<Record<Project>>, String> {
        let read = self.reads.viewed()?;
        let (records, unreadable) = records(&read);
        let mut names: Vec<&String> = records.keys().map(|(name, _)| name).collect();
        // A name whose record may be one held unreadable is left out, not taken from another home.
        names.retain(|name| {
            records.contains_key(&((*name).clone(), self.home.clone())) || !unreadable.iter().any(|(unreadable, _)| unreadable == *name)
        });
        // The map orders by name, then home, so one name's homes are adjacent.
        names.dedup();
        let judged = self.judged(&read);
        Ok(names
            .into_iter()
            .filter_map(|name| prefer(self.objects(&records, &judged, name), &self.home))
            .filter_map(skip_unencoded)
            .collect())
    }

    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, String> {
        self.reads.unreadable(&[PROJECT])
    }

    async fn sources(&self) -> Result<Vec<Record<Project>>, String> {
        Ok(self.positioned().await?.0)
    }

    async fn positioned(&self) -> Result<(Vec<Record<Project>>, LogPosition), String> {
        let read = self.reads.viewed()?;
        let (records, _) = records(&read);
        let mut names: Vec<&String> = records.keys().map(|(name, _)| name).collect();
        names.dedup();
        let judged = self.judged(&read);
        let objects = names.into_iter().flat_map(|name| self.objects(&records, &judged, name)).filter_map(skip_unencoded).collect();
        Ok((objects, self.positioned_at(read.watermarks())))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        let read = self.reads.viewed()?;
        let _judged = self.judged(&read);
        Ok(self.positioned_at(read.watermarks()))
    }

    /// A root's change names every Project of its home: its baselines hold the paths they read with.
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        let read = self.reads.viewed()?;
        let (changed, through) = match written_since(&read, &[PROJECT, OPS, ROOT], position) {
            Ok(written) => written,
            Err(reason) => return Ok(Since::Expired(reason)),
        };
        let _judged = self.judged(&read);
        let mut names = match locked(&self.unlogged).since(position.unlogged.as_ref()) {
            Ok(names) => names,
            Err(reason) => return Ok(Since::Expired(reason)),
        };
        for identity in changed {
            if identity.kind == ROOT {
                names.extend(names_at::<ProjectDefinition>(&read, &identity.home));
                names.extend(names_at::<ProjectOpsRecord>(&read, &identity.home));
            } else {
                names.insert(identity.name);
            }
        }
        Ok(Since::Changed { names, through: self.positioned_at(through) })
    }

    /// Every home's record `name`.
    async fn copies(&self, name: &str) -> Result<Vec<Record<Project>>, String> {
        let read = self.reads.viewed()?;
        let records = named(&read, name, &self.home)?;
        let judged = self.judged(&read);
        Ok(self.objects(&records, &judged, name).into_iter().filter_map(skip_unencoded).collect())
    }

    async fn apply(
        &self,
        name: &str,
        version: Option<u64>,
        labels: &BTreeMap<String, String>,
        annotations: &BTreeMap<String, String>,
        spec: &ProjectSpec,
    ) -> Result<Record<Project>, WriteError> {
        let origin = provenance::resolve_stamped_root(&self.reads, &self.home, origin(labels, annotations)?)?;
        let directory = match &origin {
            DefinitionOrigin::ProjectDeclaration { directory, .. } => directory.as_deref(),
            _ => None,
        };
        let value = ProjectDefinition::new(spec, directory).map_err(|error| format!("{KIND} {name}: {error}"))?;
        let _writing = locked(&self.writing);
        if version.is_some() {
            WriteError::unless_at(version, self.current(name).ok().map(|current| current.version))?;
        }
        if self.log.get::<ProjectDefinition>(name, &self.home).map_err(|error| error.to_string())?.is_none() {
            // A new Project starts with no conditions: an operations record left by a delete that
            // stopped part-way belongs to the one before. `writing` keeps any other write of the
            // name out until the definition below is written.
            self.remove::<ProjectOpsRecord>(name)?;
        }
        self.write::<ProjectDefinition>(name, Some(&origin), |_| Ok(Some(value.clone())))?;
        Ok(self.current(name)?)
    }

    async fn set_status(&self, name: &str, version: u64, status: &ProjectStatus) -> Result<Record<Project>, WriteError> {
        let _writing = locked(&self.writing);
        if self.current(name)?.version != version {
            return Err(WriteError::Stale);
        }
        // Project operations' conditions are their record; once written it stays, emptied, until
        // the Project goes, so its version only moves forward.
        let ops = ProjectOpsRecord::from_status(status);
        self.write::<ProjectOpsRecord>(name, None, |current| {
            Ok(match (&ops, current) {
                (Some(ops), _) => Some(ops.clone()),
                (None, Some(_)) => Some(ProjectOpsRecord { refused: None, entries: None }),
                (None, None) => None,
            })
        })?;
        self.judge(
            name,
            Queue {
                entries: status.dispatch_queue.clone(),
                error: status.dispatch_queue_error.clone(),
                attention: status.dispatch_queue_attention.clone(),
            },
        );
        Ok(self.current(name)?)
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        let _writing = locked(&self.writing);
        // The operations record first: a delete stopped between the two leaves a Project with no
        // conditions, never conditions with no Project.
        self.remove::<ProjectOpsRecord>(name)?;
        self.remove::<ProjectDefinition>(name)?;
        let mut judged = locked(&self.judged);
        if judged.remove(name).is_some() {
            self.judged_change(name);
        }
        Ok(())
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        let logged = self.changes.subscribe().map_err(|error| error.to_string())?;
        let mut judged = self.judged_changes.subscribe();
        judged.mark_unchanged();
        // The port is gone once its sender is; the log alone ticks from then on.
        let judged = futures::stream::unfold(judged, |mut judged| async move {
            judged.changed().await.ok()?;
            Some(((), judged))
        });
        Ok(Box::pin(futures::stream::select(logged, judged)))
    }
}

/// The project port, over the views.
#[async_trait::async_trait]
impl flotilla_resources::project_records::ProjectRecords for EngineProjects {
    async fn project(&self, name: &str) -> Result<Option<Record<Project>>, String> {
        KindRecords::<Project>::get(self, name).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(home: &str) -> Result<Record<Project>, String> {
        Ok(Record {
            name: "widgets".into(),
            home: home.into(),
            version: 1,
            created_at: chrono::DateTime::UNIX_EPOCH,
            labels: BTreeMap::new(),
            annotations: BTreeMap::new(),
            spec: flotilla_resources::ProjectSpec::builder().display_name("Widgets".into()).build(),
            status: None,
        })
    }

    // Behaviour (#3824 layer 3b, as the import placed records): a name several homes hold reads as
    // this home's record, else the lexically first home's.
    #[test]
    fn a_name_several_homes_hold_reads_as_this_homes_else_the_first() {
        let homes = || ["feta", "kiwi", "udder"].map(held).to_vec();
        let home_of = |at: &str| prefer(homes(), at).expect("held").expect("encodes").home;
        assert_eq!(home_of("kiwi"), "kiwi");
        assert_eq!(home_of("b5"), "feta");
        assert!(prefer(Vec::new(), "kiwi").is_none());
    }
}
