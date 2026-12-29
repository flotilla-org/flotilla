//! The declared definition kinds on the engine, their only path (#3824 layer 2b-ii).
//!
//! [`EngineDefinitions`] is the [`KindRecords`] port of each definition kind over the decided
//! store. This home writes its own definitions through the plain-kind port; every home's are read
//! from the store's views. No old-store record is written or read.
//!
//! A name several homes hold (each host's manifest declaring the fleet's designation) reads as
//! this home's record, else the lexically first home's, as the import placed them (#3977).
//!
//! A record holds only its own fields. Its writer's stamps are its change's writer and items
//! ([`provenance`](super::provenance)), and a record reads with the stamps rebuilt from its last
//! change. One reason is one change: a root's pass at one revision joins the change its first write
//! opened, and a record declared again for a new reason, unchanged, is written again under it.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_engine_store::stream::Service;
use flotilla_engine_store::{
    plain::{PendingChange, PlainError, PlainLog},
    views::{Found, ViewRead},
};
use flotilla_resources::{
    definitions::{origin, stamp, DefinitionOrigin},
    engine_records::{KindRecords, LogPosition, Record, Since, Ticks, WriteError},
    repository::forge_service_url_key,
    unreadable::UnreadableRecord,
    ConvoyEnsure, CredentialGrant, CredentialSpec, CrewDefaults, DispatchWeights, FleetDesignation, Forge, ImageLayer, ImageLayerSpec,
    Resource, WorkflowTemplate,
};
use flotilla_schema::{Kind, KindCode, NewChange, Text, Timestamp};
use futures::stream::BoxStream;

use chrono::{DateTime, Utc};

use super::provenance;
use super::reads::{by_name, joined, names_at, resolvable, StoreReads};
use super::watch::SharedChanges;
use crate::stored::definition::{
    ConvoyEnsureDefinition, CredentialGrantDefinition, CredentialSpecDefinition, CrewDefaultsDefinition, DispatchWeightsDefinition,
    FleetDesignationDefinition, ForgeDefinition, ImageLayerDefinition, WorkflowTemplateDefinition,
};
use crate::stored::manifest_root::ManifestRoot;

/// How often a write that loses a race to another writer of its name reads and tries again.
const WRITE_ATTEMPTS: usize = 3;

/// The writer of a delete, which names no origin: the port deletes what its callers remove.
const WRITER: &str = "definition-records";

/// A definition kind as the port serves it: its resource kind's spec in and out.
trait Definition: Kind + PartialEq + Sized + Send + Sync + 'static {
    /// The resource kind it is served as.
    type Resource: Resource;
    /// The resource kind's name.
    const NAME: &'static str = <Self::Resource as Resource>::API_PATHS.kind;
    fn build(project: Option<String>, spec: SpecOf<Self>) -> Result<Self, String>;
    /// The project a record was materialised for: a workflow template's `project` column.
    fn project(&self) -> Option<&str> {
        None
    }
    fn spec(&self) -> SpecOf<Self>;
}

/// The spec of the resource kind definition kind `K` is served as.
type SpecOf<K> = <<K as Definition>::Resource as Resource>::Spec;

/// The definition kind a resource kind is stored as.
trait Defined: Resource {
    type Stored: Definition<Resource = Self>;
}

/// A kind whose stored form is built from its spec whole.
macro_rules! whole {
    ($($stored:ty => $resource:ty);* $(;)?) => {$(
        impl Definition for $stored {
            type Resource = $resource;
            fn build(_: Option<String>, spec: SpecOf<Self>) -> Result<Self, String> {
                Ok(<$stored>::new(&spec))
            }
            fn spec(&self) -> SpecOf<Self> {
                <$stored>::spec(self)
            }
        }

        impl Defined for $resource {
            type Stored = $stored;
        }
    )*};
}

whole!(
    ForgeDefinition => Forge;
    FleetDesignationDefinition => FleetDesignation;
    CredentialSpecDefinition => CredentialSpec;
    CredentialGrantDefinition => CredentialGrant;
    CrewDefaultsDefinition => CrewDefaults;
    ConvoyEnsureDefinition => ConvoyEnsure;
    DispatchWeightsDefinition => DispatchWeights;
);

impl Definition for ImageLayerDefinition {
    type Resource = ImageLayer;
    fn build(_: Option<String>, spec: ImageLayerSpec) -> Result<Self, String> {
        ImageLayerDefinition::new(&spec)
    }
    fn spec(&self) -> ImageLayerSpec {
        ImageLayerDefinition::spec(self).clone()
    }
}

impl Defined for ImageLayer {
    type Stored = ImageLayerDefinition;
}

impl Definition for WorkflowTemplateDefinition {
    type Resource = WorkflowTemplate;
    fn build(project: Option<String>, spec: SpecOf<Self>) -> Result<Self, String> {
        WorkflowTemplateDefinition::new(project.map(Text::from), &spec)
    }
    fn project(&self) -> Option<&str> {
        self.project.as_deref()
    }
    fn spec(&self) -> SpecOf<Self> {
        WorkflowTemplateDefinition::spec(self).clone()
    }
}

impl Defined for WorkflowTemplate {
    type Stored = WorkflowTemplateDefinition;
}

/// The ManifestRoot's code: a root's baselines hold the paths its definitions read with, so a
/// root's change re-reads its home's definitions.
const ROOT: KindCode = <flotilla_state_machines::Resource<ManifestRoot> as Kind>::CODE;

/// The codes of the definition kinds. Each is read with the root's.
const KINDS: [KindCode; 9] = [
    ForgeDefinition::CODE,
    FleetDesignationDefinition::CODE,
    CredentialSpecDefinition::CODE,
    CredentialGrantDefinition::CODE,
    CrewDefaultsDefinition::CODE,
    ImageLayerDefinition::CODE,
    WorkflowTemplateDefinition::CODE,
    ConvoyEnsureDefinition::CODE,
    DispatchWeightsDefinition::CODE,
];

/// One kind's records at every home, by name and home.
type Held<R> = BTreeMap<(String, String), Record<R>>;

/// Every name of kind `K` as several homes' declarations resolve from `home`.
fn resolved_at<K: Definition>(read: &ViewRead, home: &str) -> Result<BTreeMap<String, Record<K::Resource>>, String> {
    let roots = &mut provenance::Roots::default();
    let held = resolvable::<K>(read, home).map_err(|error| error.to_string())?;
    Ok(held.into_iter().map(|found| (found.name.clone(), record(read, roots, &found))).collect())
}

/// Keeps in `now` what `before` last read of a record of `K` that is held and no longer reads: it was
/// not withdrawn.
fn keep_unreadable<K: Definition, V: Clone>(read: &ViewRead, before: &BTreeMap<String, V>, now: &mut BTreeMap<String, V>) {
    for held in read.every_unreadable(K::CODE) {
        let name = &held.identity.name;
        if let (false, Some(last)) = (now.contains_key(name), before.get(name)) {
            now.insert(name.clone(), last.clone());
        }
    }
}

/// The forges that differ from `before`: each declared or changed forge as it now reads, and each
/// withdrawn forge as it last read.
fn forges_changed(
    before: &BTreeMap<String, flotilla_resources::ForgeSpec>,
    now: &BTreeMap<String, flotilla_resources::ForgeSpec>,
) -> Vec<flotilla_resources::ForgeSpec> {
    let mut changed: Vec<_> = now.iter().filter(|(name, spec)| before.get(*name) != Some(spec)).map(|(_, spec)| spec.clone()).collect();
    changed.extend(before.iter().filter(|(name, _)| !now.contains_key(*name)).map(|(_, spec)| spec.clone()));
    changed
}

/// The forges as several homes' declarations resolve from `home`, by name.
fn forges(read: &ViewRead, home: &str) -> Result<BTreeMap<String, flotilla_resources::ForgeSpec>, String> {
    Ok(resolved_at::<ForgeDefinition>(read, home)?.into_iter().map(|(name, record)| (name, record.spec)).collect())
}

/// `value`, created at `created_at`, as the resource, stamped as `origin`'s writer stamps it.
fn object<K: Definition>(
    name: String,
    home: String,
    version: u64,
    created_at: DateTime<Utc>,
    value: &K,
    origin: &DefinitionOrigin,
) -> Record<K::Resource> {
    let (labels, annotations) = stamp(origin);
    Record { name, home, version, created_at, labels, annotations, spec: value.spec(), status: None }
}

/// `found` as the resource, with the stamps its last change says.
fn record<K: Definition>(read: &ViewRead, roots: &mut provenance::Roots, found: &Found<K>) -> Record<K::Resource> {
    let change = read.cause(K::CODE, &found.name, &found.home);
    let origin = provenance::origin_of(read, roots, K::NAME, &found.name, change.as_deref(), found.value.project());
    object(found.name.clone(), found.home.to_string(), found.version, found.created_at.to_datetime(), &*found.value, &origin)
}

/// Every home's records of kind `K`, by name and home.
fn records<K: Definition>(read: &ViewRead) -> Result<Held<K::Resource>, String> {
    // One read of each root the definitions name, whatever their number.
    let roots = &mut provenance::Roots::default();
    let every = by_name::<K>(read).map_err(|error| error.to_string())?;
    Ok(every.into_iter().map(|(key, found)| (key, record(read, roots, &found))).collect())
}

/// Every home's record `name` of kind `K`, in its homes' order, as read at `home`
/// ([`Selected::resolving`](flotilla_engine_store::unreadable::Selected::resolving)).
fn named<K: Definition>(read: &ViewRead, name: &str, home: &str) -> Result<Vec<Record<K::Resource>>, String> {
    let roots = &mut provenance::Roots::default();
    let copies = read.named::<K>(name).and_then(|held| held.resolving(home)).map_err(|error| error.to_string())?;
    Ok(copies.iter().map(|found| record(read, roots, found)).collect())
}

/// Record `name` as several homes' resolve at `home` from its `copies`, in their homes' order: its
/// own, else the lexically first home's.
fn prefer<R: Resource>(copies: Vec<Record<R>>, home: &str) -> Option<Record<R>> {
    let local = copies.iter().position(|copy| copy.home == home).unwrap_or(0);
    copies.into_iter().nth(local)
}

/// The definition records of the decided store at one home.
pub struct EngineDefinitions {
    home: String,
    log: PlainLog,
    reads: StoreReads,
    // One follower of each kind for every watcher of it on this daemon, by the kind's code: a write
    // of one kind wakes no reader of another.
    changes: BTreeMap<KindCode, SharedChanges>,
    // The credential declarations and their grants, which are read together.
    credential_changes: SharedChanges,
    clock: Arc<dyn flotilla_resources::Clock>,
}

impl std::fmt::Debug for EngineDefinitions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EngineDefinitions").field("home", &self.home).finish_non_exhaustive()
    }
}

impl EngineDefinitions {
    /// Opens this home's definition writer over `service`.
    pub fn open(service: Arc<Service>, clock: Arc<dyn flotilla_resources::Clock>) -> Result<Self, String> {
        let log = PlainLog::new(service.store());
        let home = log.home().to_owned();
        Ok(Self {
            changes: KINDS.into_iter().map(|kind| (kind, SharedChanges::new(Arc::clone(&service), [kind, ROOT], "definitions"))).collect(),
            credential_changes: SharedChanges::new(
                Arc::clone(&service),
                [CredentialSpecDefinition::CODE, CredentialGrantDefinition::CODE, ROOT],
                "credential definitions",
            ),
            reads: StoreReads::new(service.store()),
            home,
            log,
            clock,
        })
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// A tick for each pass that finds `kind`, or a manifest root, changed after this call.
    fn ticks(&self, kind: KindCode) -> Result<BoxStream<'static, ()>, String> {
        let changes = self.changes.get(&kind).ok_or_else(|| format!("no definitions are followed for kind {kind:?}"))?;
        changes.subscribe().map_err(|error| error.to_string())
    }

    fn write<K: Definition>(
        &self,
        name: &str,
        version: Option<u64>,
        origin: DefinitionOrigin,
        spec: &SpecOf<K>,
    ) -> Result<Record<K::Resource>, WriteError> {
        let value = K::build(provenance::materialized_project(&origin), spec.clone())?;
        // Writers of one name at this home are not serialised (the manifest reconciler, the CLI,
        // project ops): a write that loses a race reads again and writes over the winner, as the
        // old store's last writer won. A write made from a `version` is refused as stale instead
        // once the record has moved from it; the log's edit at that version checks it again.
        for _ in 0..WRITE_ATTEMPTS {
            let change = PendingChange::joining(provenance::change_of(&origin, &self.home, self.now()));
            let current = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())?;
            WriteError::unless_at(version, current.as_ref().map(|current| current.version))?;
            let written = match current {
                // An unchanged record declared again for the same reason logs nothing; for a new
                // reason, such as a manifest's next revision, it is written again under that change.
                Some(current) if current.spec == value => {
                    // Read apart from the record: another write between the two moves its version,
                    // so the touch below is refused as a conflict and the loop reads again.
                    let last = self.log.last_change::<K>(name, &self.home).map_err(|error| error.to_string())?;
                    if last.is_some_and(|last| last.writer == change.change().writer && last.items == change.change().items) {
                        Ok(current.version)
                    } else {
                        self.log.touch::<K>(name, current.version, &change)
                    }
                }
                Some(current) => self.log.edit(name, current.version, &value, &change),
                None => self.log.create(name, &value, &change),
            };
            match written {
                Ok(version) => {
                    let created_at = self.log.created::<K>(name, &self.home).map_err(|error| error.to_string())?.to_datetime();
                    return Ok(object(name.to_owned(), self.home.clone(), version, created_at, &value, &origin));
                }
                Err(PlainError::Conflict { .. } | PlainError::Exists { .. } | PlainError::Missing { .. }) => continue,
                Err(error) => return Err(format!("write {} {name}: {error}", K::NAME).into()),
            }
        }
        Err(format!("write {} {name}: lost {WRITE_ATTEMPTS} races with concurrent writers", K::NAME).into())
    }

    fn remove<K: Definition>(&self, name: &str) -> Result<(), String> {
        let Some(current) = self.log.get::<K>(name, &self.home).map_err(|error| error.to_string())? else { return Ok(()) };
        match self.log.delete::<K>(name, current.version, &PendingChange::new(NewChange::new(WRITER, self.now()))) {
            Ok(()) | Err(PlainError::Missing { .. }) => Ok(()),
            Err(error) => Err(format!("delete {} {name}: {error}", K::NAME)),
        }
    }
}

impl flotilla_store::ServesKinds for EngineDefinitions {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![
            flotilla_resources::engine_records::KindPort::of::<Forge>(self.clone()),
            flotilla_resources::engine_records::KindPort::of::<FleetDesignation>(self.clone()),
            flotilla_resources::engine_records::KindPort::of::<CredentialSpec>(self.clone()),
            flotilla_resources::engine_records::KindPort::of::<CredentialGrant>(self.clone()),
            flotilla_resources::engine_records::KindPort::of::<CrewDefaults>(self.clone()),
            flotilla_resources::engine_records::KindPort::of::<ImageLayer>(self.clone()),
            flotilla_resources::engine_records::KindPort::of::<WorkflowTemplate>(self.clone()),
            flotilla_resources::engine_records::KindPort::of::<ConvoyEnsure>(self.clone()),
            flotilla_resources::engine_records::KindPort::of::<DispatchWeights>(self.clone()),
        ]
    }
}

#[async_trait::async_trait]
impl<R: Defined> KindRecords<R> for EngineDefinitions {
    fn codes(&self) -> Vec<KindCode> {
        vec![R::Stored::CODE, ROOT]
    }

    /// From the shared follower of the log.
    fn ticks(&self) -> Ticks {
        Ticks::Followed
    }

    fn home(&self) -> String {
        self.home.clone()
    }

    async fn get(&self, name: &str) -> Result<Option<Record<R>>, String> {
        Ok(prefer(named::<R::Stored>(&self.reads.viewed()?, name, &self.home)?, &self.home))
    }

    async fn list(&self) -> Result<Vec<Record<R>>, String> {
        Ok(resolved_at::<R::Stored>(&self.reads.viewed()?, &self.home)?.into_values().collect())
    }

    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, String> {
        self.reads.unreadable(&[R::Stored::CODE])
    }

    async fn sources(&self) -> Result<Vec<Record<R>>, String> {
        Ok(records::<R::Stored>(&self.reads.viewed()?)?.into_values().collect())
    }

    async fn positioned(&self) -> Result<(Vec<Record<R>>, LogPosition), String> {
        let read = self.reads.viewed()?;
        Ok((records::<R::Stored>(&read)?.into_values().collect(), LogPosition::logged(read.watermarks())))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(self.reads.viewed()?.watermarks()))
    }

    /// A root's change names every record of its home: its baselines hold the paths they read with.
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        self.reads.joined_since(&[R::Stored::CODE, ROOT], position, |read, home, _| joined(home, names_at::<R::Stored>(read, home))).await
    }

    /// Every home's record `name`.
    async fn copies(&self, name: &str) -> Result<Vec<Record<R>>, String> {
        named::<R::Stored>(&self.reads.viewed()?, name, &self.home)
    }

    async fn apply(
        &self,
        name: &str,
        version: Option<u64>,
        labels: &BTreeMap<String, String>,
        annotations: &BTreeMap<String, String>,
        spec: &R::Spec,
    ) -> Result<Record<R>, WriteError> {
        let origin = provenance::resolve_stamped_root(&self.reads, &self.home, origin(labels, annotations)?)?;
        self.write::<R::Stored>(name, version, origin, spec)
    }

    async fn set_status(&self, name: &str, _version: u64, _status: &R::Status) -> Result<Record<R>, WriteError> {
        Err(format!("{} {name}: a definition has no status", R::API_PATHS.kind).into())
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        self.remove::<R::Stored>(name)
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        self.ticks(<R::Stored as Kind>::CODE)
    }
}

/// The forge port, over the views: a forge is read by its name, or by its service URL.
#[async_trait::async_trait]
impl flotilla_resources::forge_records::ForgeRecords for EngineDefinitions {
    async fn forge(&self, name: &str) -> Result<Option<flotilla_resources::ForgeSpec>, String> {
        Ok(prefer(named::<ForgeDefinition>(&self.reads.viewed()?, name, &self.home)?, &self.home).map(|record| record.spec))
    }

    /// Of two forges at one service URL, the last by name.
    async fn at_service_url(&self, service_url: &str) -> Result<Option<flotilla_resources::ForgeSpec>, String> {
        let key = forge_service_url_key(service_url);
        Ok(forges(&self.reads.viewed()?, &self.home)?.into_values().rev().find(|spec| forge_service_url_key(&spec.https_url) == key))
    }

    async fn changes(&self) -> Result<BoxStream<'_, Result<flotilla_resources::ForgeSpec, String>>, String> {
        use futures::StreamExt;
        let ticks = self.ticks(ForgeDefinition::CODE)?;
        let known = forges(&self.reads.viewed()?, &self.home)?;
        Ok(futures::stream::unfold((ticks, known), move |(mut ticks, mut known)| async move {
            loop {
                ticks.next().await?;
                let now = self.reads.viewed().and_then(|read| {
                    let mut now = forges(&read, &self.home)?;
                    keep_unreadable::<ForgeDefinition, _>(&read, &known, &mut now);
                    Ok(now)
                });
                let now = match now {
                    Ok(now) => now,
                    // The next tick reads again.
                    Err(error) => return Some((futures::stream::iter(vec![Err(error)]), (ticks, known))),
                };
                let changed = forges_changed(&known, &now);
                known = now;
                if !changed.is_empty() {
                    return Some((futures::stream::iter(changed.into_iter().map(Ok).collect::<Vec<_>>()), (ticks, known)));
                }
            }
        })
        .flatten()
        .boxed())
    }
}

/// The credential declarations and grants, as several homes' declarations resolve from one home.
#[derive(Default, Clone)]
struct CredentialView {
    specs: BTreeMap<String, flotilla_resources::CredentialSpecSpec>,
    grants: BTreeMap<String, flotilla_resources::CredentialGrantSpec>,
}

impl CredentialView {
    fn of(read: &ViewRead, home: &str) -> Result<Self, String> {
        Ok(Self {
            specs: resolved_at::<CredentialSpecDefinition>(read, home)?.into_iter().map(|(name, record)| (name, record.spec)).collect(),
            grants: resolved_at::<CredentialGrantDefinition>(read, home)?.into_iter().map(|(name, record)| (name, record.spec)).collect(),
        })
    }

    /// What differs from `before`: each declared or changed record as it now reads, each withdrawn
    /// one as it last read.
    fn changed(&self, before: &CredentialView) -> Vec<flotilla_resources::credential_records::CredentialChange> {
        use flotilla_resources::credential_records::CredentialChange;
        fn diff<V: Clone + PartialEq>(before: &BTreeMap<String, V>, now: &BTreeMap<String, V>) -> Vec<(String, V)> {
            let mut changed: Vec<_> = now
                .iter()
                .filter(|(name, spec)| before.get(*name) != Some(*spec))
                .map(|(name, spec)| (name.clone(), spec.clone()))
                .collect();
            changed.extend(before.iter().filter(|(name, _)| !now.contains_key(*name)).map(|(name, spec)| (name.clone(), spec.clone())));
            changed
        }
        let specs = diff(&before.specs, &self.specs).into_iter().map(|(name, spec)| CredentialChange::Spec { name, spec });
        let grants = diff(&before.grants, &self.grants).into_iter().map(|(_, spec)| CredentialChange::Grant { spec });
        specs.chain(grants).collect()
    }
}

/// The credential port, over the views.
#[async_trait::async_trait]
impl flotilla_resources::credential_records::CredentialRecords for EngineDefinitions {
    async fn changes(&self) -> Result<BoxStream<'_, Result<flotilla_resources::credential_records::CredentialChange, String>>, String> {
        use futures::StreamExt;
        let ticks = self.credential_changes.subscribe().map_err(|error| error.to_string())?;
        let known = CredentialView::of(&self.reads.viewed()?, &self.home)?;
        Ok(futures::stream::unfold((ticks, known), move |(mut ticks, mut known)| async move {
            loop {
                ticks.next().await?;
                let now = self.reads.viewed().and_then(|read| {
                    let mut now = CredentialView::of(&read, &self.home)?;
                    keep_unreadable::<CredentialSpecDefinition, _>(&read, &known.specs, &mut now.specs);
                    keep_unreadable::<CredentialGrantDefinition, _>(&read, &known.grants, &mut now.grants);
                    Ok(now)
                });
                let now = match now {
                    Ok(now) => now,
                    // The next tick reads again.
                    Err(error) => return Some((futures::stream::iter(vec![Err(error)]), (ticks, known))),
                };
                let changed = now.changed(&known);
                known = now;
                if !changed.is_empty() {
                    return Some((futures::stream::iter(changed.into_iter().map(Ok).collect::<Vec<_>>()), (ticks, known)));
                }
            }
        })
        .flatten()
        .boxed())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::reads::resolve;

    // Behaviour (#3824 layer 2b-ii, as the import placed records): a name several homes hold reads
    // as this home's record, else the lexically first home's; another name's never.
    #[test]
    fn a_name_several_homes_hold_reads_as_this_homes_else_the_first() {
        let records: BTreeMap<(String, String), String> =
            ["udder", "feta", "kiwi"].into_iter().map(|home| (("fleet".to_owned(), home.to_owned()), home.to_owned())).collect();
        let home_of = |at: &str| resolve(&records, at, "fleet").expect("held").1.clone();
        assert_eq!(home_of("kiwi"), "kiwi");
        assert_eq!(home_of("b5"), "feta");
        assert!(resolve(&records, "kiwi", "other").is_none());
    }
}
