//! Where a home's writes go: its per-home log (#3392 G8), and the only
//! source of a resource's version (#3373 ruling R2).
//!
//! A [`Home`](crate::Home) decides; its [`Log`] persists each create and edge
//! and gives the write its sequence, which the resource adopts as its version.
//! The log is also where the home reads its resources: a store's log answers
//! from the store's views, so a step reads what every earlier write left.
//! Over the store, the log is `apply_edge` and `insert`, and the sequence is
//! the store's `home_seq`; the storage port that adapts one is a later layer.
//! [`MemoryLog`] keeps the same contract in memory, for tests, replay and
//! conformance.
//!
//! History is the log's entries, never part of a resource (#3373 ruling R1):
//! a resource's edges are read in pages, as a range over (resource, sequence),
//! by [`MemoryLog::history`] in memory and by the store's `changes` over its
//! `log_by_resource` index, whose entries [`edge_event`] decodes.

use std::{
    collections::BTreeMap,
    error::Error,
    fmt,
    ops::Bound::{Excluded, Included},
    sync::{Arc, Mutex, PoisonError},
};

use flotilla_schema::{Cause, Cbor, Code, Event, EventError, Timestamp};

use crate::{Coded, EdgeEventOf, EdgeKind, InputRead, Label, Machine, RecordWrite, Resource, StoredState, Version};

/// Persists a home's writes, gives each its sequence, and reads what they left.
pub trait Log<M: Machine> {
    /// Resource `name` at this home, as its last write left it.
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<M>>>, LogError>;

    /// The newest launch of `of` at this home ([`Machine::launch`]), or with `before`, the newest
    /// numbered below it: a launch's predecessor.
    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<M>>>, LogError>;

    /// Every resource at this home.
    fn resources(&self) -> Result<Vec<Arc<Resource<M>>>, LogError>;

    /// Persists the creation of `resource` by `writer` at `at`, as one change
    /// whose inputs are the reads its admission relied on (#4024), and returns
    /// its version. The change never copies the spec: the create's effect holds
    /// it, so a frozen body is stored at most twice (#3424 ruling 4). The
    /// resource's own version is not yet set.
    fn create(&self, writer: &str, at: Timestamp, resource: &Resource<M>, reads: &[InputRead]) -> Result<Version, LogError>;

    /// Storage-assigned creation metadata seam. The log may assign
    /// persistence metadata in its create transaction and returns the exact
    /// committed resource. It must preserve the admitted identity/state and
    /// admission inputs; a failure must not publish a resource to Home.
    ///
    /// The default preserves existing machines' immutable-spec create behavior.
    /// A specialized adapter must not change fields read by admission or gates.
    /// A log that gives sequences numbers a launch here, by the sequence the
    /// create takes ([`Resource::numbered`], [`Machine::launch`]); a log
    /// wrapping another forwards this call so its inner log can.
    fn create_resource(
        &self,
        writer: &str,
        at: Timestamp,
        mut resource: Resource<M>,
        reads: &[InputRead],
    ) -> Result<Resource<M>, LogError> {
        resource.version = self.create(writer, at, &resource, reads)?;
        Ok(resource)
    }

    /// Takes the next sequence as a launch number a later [`Log::create_reserved`] carries, by
    /// `writer` at `at`, writing no entry (a store log records an empty change, so its sequence
    /// stays gapless to replicas): a launch's name is then known before it is created, and a
    /// launch never created leaves its number unused, as launch numbers allow. A log that gives
    /// no sequences refuses.
    fn reserve(&self, _writer: &str, _at: Timestamp) -> Result<u64, LogError> {
        Err(LogError::new("this log does not reserve launch numbers"))
    }

    /// Creates launch `resource` numbered `n`, a number [`Log::reserve`] gave this log, under the
    /// create's own later version. Refused for a number the log never gave as a reservation.
    fn create_reserved(
        &self,
        _writer: &str,
        _at: Timestamp,
        _resource: Resource<M>,
        _n: u64,
        _reads: &[InputRead],
    ) -> Result<Resource<M>, LogError> {
        Err(LogError::new("this log does not reserve launch numbers"))
    }

    /// Persists `event`, written by `writer`, which moved `next` out of
    /// `previous`, and returns the write's version: its entry holds the edge's
    /// arguments, and its change the writer, time and reads (#4024). `next`
    /// holds its next state at the version the write must find stored, so a log
    /// over the store applies the edge under that stamp
    /// ([`Resource::stored_edge`]).
    fn edge(&self, writer: &str, previous: &StoredState<M>, next: &Resource<M>, event: &EdgeEventOf<M>) -> Result<Version, LogError>;

    /// [`Log::edge`] for an edge that also wrote the resource's records:
    /// `next` holds its next state and its records as they were before the
    /// edge, and `writes` the rows the edge appends or changes. A log for
    /// machines whose specs hold no records keeps this default, which refuses
    /// any write rather than drop it.
    fn edge_with_writes(
        &self,
        writer: &str,
        previous: &StoredState<M>,
        next: &Resource<M>,
        event: &EdgeEventOf<M>,
        writes: &[M::Write],
    ) -> Result<Version, LogError> {
        if !writes.is_empty() {
            return Err(LogError::new("this log does not store records writes"));
        }
        self.edge(writer, previous, next, event)
    }
}

/// Why a log did not take a write: the store's refusal, such as a version
/// conflict or a full transaction, carried as it was raised.
#[derive(Clone)]
pub struct LogError(Arc<dyn Error + Send + Sync>);

impl LogError {
    pub fn new(error: impl Into<Box<dyn Error + Send + Sync>>) -> LogError {
        LogError(Arc::from(error.into()))
    }

    /// The error as the log raised it.
    pub fn source(&self) -> &(dyn Error + Send + Sync + 'static) {
        &*self.0
    }

    /// The record that moved since the write's step read it, when that is why the log refused.
    pub fn moved(&self) -> Option<&ReadMoved> {
        self.0.downcast_ref()
    }
}

/// A write refused because a record its step read at this home has been written since: the step
/// decided on what it no longer is. Nothing is written; the write that moved the record wakes
/// whoever follows it, and the step is taken again against what it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadMoved {
    /// The record's kind and name, as the step's read recorded them.
    pub kind: String,
    pub name: String,
    /// The version the step read, or none when it found no record.
    pub read: Option<Version>,
    /// The version it is at now, or none when there is no record.
    pub now: Option<Version>,
}

impl fmt::Display for ReadMoved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let at = |version: Option<Version>| version.map_or_else(|| "absent".to_owned(), |version| format!("version {}", version.0));
        write!(f, "{} `{}` moved since it was read: read {}, now {}", self.kind, self.name, at(self.read), at(self.now))
    }
}

impl Error for ReadMoved {}

impl fmt::Debug for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("LogError").field(&self.0.to_string()).finish()
    }
}

impl fmt::Display for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Two log errors are equal when they say the same thing.
impl PartialEq for LogError {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_string() == other.0.to_string()
    }
}

/// An in-memory log: one home's sequence, its resources as their last writes left them, and their
/// edge events by (name, sequence).
pub struct MemoryLog<M: Machine> {
    held: Mutex<Held<M>>,
}

struct Held<M: Machine> {
    sequence: u64,
    resources: BTreeMap<String, Arc<Resource<M>>>,
    /// The launches among `resources` by the name each is a launch of and its number
    /// ([`Machine::launch`]): a name's newest launch is its last.
    launches: BTreeMap<(String, u64), String>,
    edges: BTreeMap<(String, u64), EdgeEventOf<M>>,
}

impl<M: Machine> Held<M> {
    /// The next sequence: above every one given, and above `version`, the
    /// version of a resource restored from a store that had already given it.
    fn next(&mut self, version: Version) -> Version {
        self.sequence = self.sequence.max(version.0).saturating_add(1);
        Version(self.sequence)
    }

    /// Holds `resource` under its name, refused when one is held there.
    fn insert(&mut self, resource: Resource<M>) -> Result<(), LogError> {
        if self.resources.contains_key(resource.name()) {
            let now = self.resources.get(resource.name()).map(|held| held.version());
            return Err(LogError::new(ReadMoved { kind: M::NAME.to_owned(), name: resource.name().to_owned(), read: None, now }));
        }
        if let Some((of, n)) = M::launch(resource.spec()) {
            self.launches.insert((of.to_owned(), n), resource.name().to_owned());
        }
        self.resources.insert(resource.name().to_owned(), Arc::new(resource));
        Ok(())
    }
}

impl<M: Machine> MemoryLog<M> {
    pub fn new() -> Self {
        MemoryLog { held: Mutex::new(Held { sequence: 0, resources: BTreeMap::new(), launches: BTreeMap::new(), edges: BTreeMap::new() }) }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Held<M>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The highest sequence this log has given; 0 when none.
    pub fn last_sequence(&self) -> u64 {
        self.held().sequence
    }

    /// Holds a resource as storage holds it, at its version: what a test places before applying
    /// an edge to a stored resource. Refused for a name held here.
    pub fn restore(&self, resource: Resource<M>) -> Result<(), LogError> {
        self.held().insert(resource)
    }

    /// Up to `limit` edge events of `name` after version `after`, in sequence
    /// order, each with the version its write gave: the resource's history
    /// from `Version(0)`, paged by passing the last version back.
    pub fn history(&self, name: &str, after: Version, limit: usize) -> Vec<(Version, EdgeEventOf<M>)> {
        let range = (Excluded((name.to_owned(), after.0)), Included((name.to_owned(), u64::MAX)));
        self.held().edges.range(range).take(limit).map(|((_, sequence), event)| (Version(*sequence), event.clone())).collect()
    }
}

impl<M: Machine> Default for MemoryLog<M> {
    fn default() -> Self {
        MemoryLog::new()
    }
}

impl<M: Machine> Log<M> for MemoryLog<M> {
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<M>>>, LogError> {
        Ok(self.held().resources.get(name).cloned())
    }

    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<M>>>, LogError> {
        let held = self.held();
        let end = match before {
            Some(n) => Excluded((of.to_owned(), n)),
            None => Included((of.to_owned(), u64::MAX)),
        };
        let newest = held.launches.range((Included((of.to_owned(), 0)), end)).next_back();
        Ok(newest.and_then(|(_, name)| held.resources.get(name).cloned()))
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<M>>>, LogError> {
        Ok(self.held().resources.values().cloned().collect())
    }

    fn create(&self, writer: &str, at: Timestamp, resource: &Resource<M>, reads: &[InputRead]) -> Result<Version, LogError> {
        Ok(self.create_resource(writer, at, resource.clone(), reads)?.version)
    }

    /// A launch is numbered by the sequence its create takes ([`Machine::launch`]).
    fn create_resource(&self, _: &str, _: Timestamp, resource: Resource<M>, _: &[InputRead]) -> Result<Resource<M>, LogError> {
        let mut held = self.held();
        let version = Version(held.sequence.saturating_add(1));
        let mut resource = resource.numbered(version.0);
        resource.version = version;
        held.insert(resource.clone())?;
        held.sequence = version.0;
        Ok(resource)
    }

    fn reserve(&self, _: &str, _: Timestamp) -> Result<u64, LogError> {
        Ok(self.held().next(Version(0)).0)
    }

    fn create_reserved(&self, _: &str, _: Timestamp, resource: Resource<M>, n: u64, _: &[InputRead]) -> Result<Resource<M>, LogError> {
        let mut held = self.held();
        if n > held.sequence {
            return Err(LogError::new(format!("launch number {n} was not given by this log")));
        }
        let version = Version(held.sequence.saturating_add(1));
        let mut resource = resource.numbered(n);
        resource.version = version;
        held.insert(resource.clone())?;
        held.sequence = version.0;
        Ok(resource)
    }

    fn edge(&self, writer: &str, previous: &StoredState<M>, next: &Resource<M>, event: &EdgeEventOf<M>) -> Result<Version, LogError> {
        self.edge_with_writes(writer, previous, next, event, &[])
    }

    /// Taken under the version `next` carries, as a store takes it: refused once another write
    /// has moved the resource.
    fn edge_with_writes(
        &self,
        _: &str,
        _: &StoredState<M>,
        next: &Resource<M>,
        event: &EdgeEventOf<M>,
        writes: &[M::Write],
    ) -> Result<Version, LogError> {
        let mut held = self.held();
        let stored = held.resources.get(next.name()).map(|resource| resource.version);
        if stored != Some(next.version) {
            return Err(LogError::new(ReadMoved {
                kind: M::NAME.to_owned(),
                name: next.name().to_owned(),
                read: Some(next.version()),
                now: stored,
            }));
        }
        let version = held.next(next.version());
        let mut written = next.clone();
        written.version = version;
        for write in writes {
            write.apply(&mut written.spec, version.0).map_err(LogError::new)?;
        }
        held.edges.insert((next.name().to_owned(), version.0), event.clone());
        held.resources.insert(next.name().to_owned(), Arc::new(written));
        Ok(version)
    }
}

/// Why a log entry is not an edge event of machine `M`.
#[derive(Debug)]
pub enum EntryError {
    /// A code in the entry's header names no label or edge of the machine.
    UnknownCode { machine: &'static str, what: &'static str, code: Code },
    /// An edge entry with no arguments.
    MissingArguments,
    /// The arguments are not the machine's edge.
    Arguments(EventError),
}

impl fmt::Display for EntryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EntryError::UnknownCode { machine, what, code } => write!(f, "{code} is not a {what} code of {machine}"),
            EntryError::MissingArguments => f.write_str("the edge entry has no arguments"),
            EntryError::Arguments(error) => write!(f, "the edge arguments do not decode: {error}"),
        }
    }
}

impl Error for EntryError {}

/// An edge event as a store log entry records it: its edge and labels, its
/// time (its change's), and the typed edge as its arguments. The reads the home
/// recorded are its change's inputs, not part of the entry (#4024).
pub type LoggedEdgeOf<M> = flotilla_schema::EdgeEvent<Label<M>, EdgeKind<M>, <M as Machine>::Edge>;

/// The edge event a store log entry records, at its change's time `at`: `None`
/// for an entry that is no edge (a create, spec edit, delete or expunge). The
/// header gives the edge and label codes; the arguments give the edge.
pub fn edge_event<M: Machine>(entry: &Event, at: Timestamp) -> Result<Option<LoggedEdgeOf<M>>, EntryError>
where
    M::Edge: Cbor,
{
    let Cause::Edge { edge, from, to } = entry.cause else {
        return Ok(None);
    };
    let arguments: M::Edge = entry.arguments().ok_or(EntryError::MissingArguments)?.map_err(EntryError::Arguments)?;
    Ok(Some(flotilla_schema::EdgeEvent {
        edge: coded::<M, EdgeKind<M>>("edge", edge)?,
        from: coded::<M, Label<M>>("label", from)?,
        to: coded::<M, Label<M>>("label", to)?,
        at,
        arguments,
    }))
}

fn coded<M: Machine, C: Coded>(what: &'static str, code: Code) -> Result<C, EntryError> {
    C::ALL.iter().copied().find(|value| value.code() == code).ok_or(EntryError::UnknownCode { machine: M::NAME, what, code })
}
