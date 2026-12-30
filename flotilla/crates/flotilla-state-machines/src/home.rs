//! The single writer for one machine's resources at a home.
//!
//! Only [`Home`] changes a resource. It reads the resource through its [`Log`],
//! applies an edge in a fixed order (the end check, the from-label, the gate,
//! the effect), writes the next state and the edge event through the log in
//! one write, under the version it read, and takes the version the log gives
//! that write. Two writes of one resource may run at once: the log takes the
//! first, and refuses the other, which read a version no longer stored.
//! Refusals return to the caller and record nothing: no row, no version
//! change. Every write is an edge: attempts and receipts too (R4). A resource
//! holds no history (R1): its events are the log's entries, read in pages, and
//! nothing that decides reads them. Reactions to an event
//! (teardown, dead letters, follow-up messages) belong to subscribers outside
//! the engine.

use std::{
    collections::BTreeMap,
    fmt,
    sync::{Arc, Mutex, PoisonError},
};

use flotilla_schema::{EdgeEvent, State, Timestamp};
use rigging_alloc::held::HeapBytes;

use crate::{
    Admission, DefError, Edge, EdgeEventOf, EdgeKind, EdgePayload, Fault, Handle, InputRead, Judged, Label, Log, LogError, Machine,
    MachineDef, MemoryLog, RecordWrite, StateValue, StepError, StoredState, Version,
};

/// One resource at its home: its name, spec, current state (with the time its label was entered)
/// and version. This is the stored kind (#3392 ruling D5): the derive lays out the spec and the
/// state, and the store keeps the name and version. Its history is no part of it (#3373 ruling
/// R1): each edge is an entry in the home's log, so loading the current state loads no history.
pub struct Resource<M: Machine> {
    pub(crate) name: String,
    pub(crate) spec: M::Spec,
    pub(crate) state: StoredState<M>,
    pub(crate) version: Version,
}

impl<M: Machine> HeapBytes for Resource<M>
where
    M::Spec: HeapBytes,
    M::State: HeapBytes,
{
    fn heap_bytes(&self) -> usize {
        self.name.heap_bytes() + self.spec.heap_bytes() + self.state.heap_bytes()
    }
}

impl<M: Machine> Resource<M> {
    /// A resource as storage holds it: what a store read or a test places in a log
    /// ([`MemoryLog::restore`]). Only a home changes it afterwards.
    pub fn stored(name: impl Into<String>, spec: M::Spec, state: StoredState<M>, version: Version) -> Self {
        Resource { name: name.into(), spec, state, version }
    }

    /// The same resource with another spec: a spec edit, as storage applies one.
    pub fn with_spec(self, spec: M::Spec) -> Self {
        Resource { spec, ..self }
    }

    /// The same resource numbered `n`, as its log names a launch in the create's transaction
    /// ([`Machine::launch`]); unchanged for a machine whose resources are not launches.
    pub fn numbered(self, n: u64) -> Self {
        let Some((of, _)) = M::launch(&self.spec) else { return self };
        let name = crate::launch_name(of, n);
        Resource { name, spec: M::numbered(self.spec, n), ..self }
    }

    /// The same resource in another stored state, as storage holds one.
    pub fn with_state(self, state: StoredState<M>) -> Self {
        Resource { state, ..self }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn spec(&self) -> &M::Spec {
        &self.spec
    }

    /// The current state: what gates read and the next edge changes.
    pub fn state(&self) -> &M::State {
        &self.state.value
    }

    /// When the current state's label was entered: the creation time, or the time of the edge
    /// that entered it. An edge that keeps the label keeps it.
    pub fn since(&self) -> Timestamp {
        self.state.since
    }

    /// The state as stored: the value and [`Resource::since`].
    pub fn stored_state(&self) -> &StoredState<M> {
        &self.state
    }

    /// The current state's label.
    pub fn label(&self) -> Label<M> {
        self.state.value.label()
    }

    /// The sequence its home's log gave the write that left it so (#3373 ruling R2): it rises on
    /// every accepted write, and is the store's `home_seq` for a home over a store.
    pub fn version(&self) -> Version {
        self.version
    }

    /// Runs a judgement through a recording handle. The resource is unchanged.
    pub fn judge<T>(&self, world: &M::World, now: Timestamp, judgement: impl FnOnce(&mut Handle<'_, M>) -> T) -> Judged<T> {
        let mut handle = Handle::on(self, world, now);
        let value = judgement(&mut handle);
        handle.judged(value)
    }
}

impl<M: Machine> Clone for Resource<M>
where
    M::Spec: Clone,
{
    fn clone(&self) -> Self {
        Resource { name: self.name.clone(), spec: self.spec.clone(), state: self.state.clone(), version: self.version }
    }
}

impl<M: Machine> PartialEq for Resource<M>
where
    M::Spec: PartialEq,
{
    fn eq(&self, other: &Self) -> bool {
        (&self.name, &self.spec, &self.state, self.version) == (&other.name, &other.spec, &other.state, other.version)
    }
}

impl<M: Machine> fmt::Debug for Resource<M>
where
    M::Spec: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Resource")
            .field("name", &self.name)
            .field("spec", &self.spec)
            .field("state", &self.state.value)
            .field("since", &self.state.since)
            .field("version", &self.version)
            .finish()
    }
}

/// A created resource and the reads its admission relied on.
pub struct Created<M: Machine> {
    pub resource: Resource<M>,
    pub reads: Vec<InputRead>,
}

impl<M: Machine> fmt::Debug for Created<M>
where
    M::Spec: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Created").field("resource", &self.resource).field("reads", &self.reads).finish()
    }
}

/// Why a write did not happen.
pub enum WriteError<M: Machine> {
    /// No resource of that name at this home.
    Unknown(String),
    /// Creation of an existing name.
    Exists(String),
    /// The machine refused: admission, an end, the wrong state or a gate.
    Refused(M::Refusal),
    /// A declaration fault; see [`Fault`].
    Fault(Fault<Label<M>, EdgeKind<M>>),
    /// The log did not take the write; the resource is as it was.
    Log(LogError),
    /// A launch created with a number this home did not reserve for that name, or one
    /// already used: `(of, n)`.
    Unreserved(String, u64),
}

impl<M: Machine> WriteError<M> {
    /// The machine's refusal, when this is one.
    pub fn refusal(&self) -> Option<&M::Refusal> {
        match self {
            WriteError::Refused(refusal) => Some(refusal),
            _ => None,
        }
    }
}

impl<M: Machine> From<StepError<M>> for WriteError<M> {
    fn from(error: StepError<M>) -> Self {
        match error {
            StepError::Refused(refusal) => WriteError::Refused(refusal),
            StepError::Fault(fault) => WriteError::Fault(fault),
        }
    }
}

impl<M: Machine> PartialEq for WriteError<M> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (WriteError::Unknown(a), WriteError::Unknown(b)) | (WriteError::Exists(a), WriteError::Exists(b)) => a == b,
            (WriteError::Refused(a), WriteError::Refused(b)) => a == b,
            (WriteError::Fault(a), WriteError::Fault(b)) => a == b,
            (WriteError::Log(a), WriteError::Log(b)) => a == b,
            (WriteError::Unreserved(a, m), WriteError::Unreserved(b, n)) => a == b && m == n,
            _ => false,
        }
    }
}

impl<M: Machine> fmt::Debug for WriteError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Unknown(name) => f.debug_tuple("Unknown").field(name).finish(),
            WriteError::Exists(name) => f.debug_tuple("Exists").field(name).finish(),
            WriteError::Refused(refusal) => f.debug_tuple("Refused").field(refusal).finish(),
            WriteError::Fault(fault) => f.debug_tuple("Fault").field(fault).finish(),
            WriteError::Log(error) => f.debug_tuple("Log").field(error).finish(),
            WriteError::Unreserved(of, n) => f.debug_tuple("Unreserved").field(of).field(n).finish(),
        }
    }
}

/// The single writer for one machine's resources at one home, reading and writing through
/// the log `L`: the store's per-home log, or an in-memory [`MemoryLog`].
pub struct Home<M: Machine, L: Log<M> = MemoryLog<M>> {
    writer: String,
    definition: MachineDef<M>,
    /// The launch numbers reserved here and not yet created, each with the name it is a launch
    /// of. Held in memory: a restart drops them, and their creates are refused.
    reserved: Mutex<BTreeMap<u64, String>>,
    log: L,
}

impl<M: Machine> Home<M> {
    /// A home writing as `writer`, the identity every edge event it writes
    /// carries, to an in-memory log of its own. Refuses a declaration that
    /// breaks the rules.
    pub fn new(writer: impl Into<String>) -> Result<Self, Vec<DefError>> {
        Home::with_log(writer, MemoryLog::new())
    }
}

impl<M: Machine, L: Log<M>> Home<M, L> {
    /// A home writing as `writer` through `log`.
    pub fn with_log(writer: impl Into<String>, log: L) -> Result<Self, Vec<DefError>> {
        let definition = M::definition();
        definition.validate()?;
        Ok(Home { writer: writer.into(), definition, reserved: Mutex::default(), log })
    }

    /// The log this home reads and writes through: where its resources' history is read.
    pub fn log(&self) -> &L {
        &self.log
    }

    pub fn log_mut(&mut self) -> &mut L {
        &mut self.log
    }

    pub fn writer(&self) -> &str {
        &self.writer
    }

    pub fn definition(&self) -> &MachineDef<M> {
        &self.definition
    }

    /// Resource `name`, as the log holds it.
    pub fn get(&self, name: &str) -> Result<Option<Arc<Resource<M>>>, LogError> {
        self.log.get(name)
    }

    /// The newest launch of `of` at this home, or with `before`, the newest numbered below it: a
    /// launch's predecessor. Only this home's launches: numbers are ordered within one home.
    pub fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<M>>>, LogError> {
        self.log.newest_launch(of, before)
    }

    /// Every resource at this home.
    pub fn resources(&self) -> Result<Vec<Arc<Resource<M>>>, LogError> {
        self.log.resources()
    }

    fn reserved(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, String>> {
        self.reserved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Admits `request` at `now`, reading `world` through the recording
    /// admission handle, and creates the resource in the state admission
    /// returns, which must carry the declared initial label, entered at `now`.
    /// The log takes the create, with the reads admission relied on, and gives
    /// the resource its version. Returns the resource and those reads.
    pub fn create(
        &self,
        name: impl Into<String>,
        request: M::Request,
        world: &M::World,
        now: Timestamp,
    ) -> Result<Created<M>, WriteError<M>> {
        let name = name.into();
        if self.log.get(&name).map_err(WriteError::Log)?.is_some() {
            return Err(WriteError::Exists(name));
        }
        let mut admission = Admission::new(world, now);
        let (spec, state) = M::admit(&mut admission, request).map_err(WriteError::Refused)?;
        if state.label() != self.definition.initial() {
            return Err(WriteError::Fault(Fault::Initial { state: state.label() }));
        }
        let resource = Resource::stored(name.clone(), spec, State::new(state, now), Version(0));
        let reads = admission.into_reads();
        // A launch's log names it in the create's transaction ([`Machine::launch`]); any other
        // resource keeps `name`.
        match self.log.create_resource(&self.writer, now, resource, &reads) {
            Ok(resource) => Ok(Created { resource, reads }),
            // Another write created the name after this read found it absent: it exists, as this
            // create would have found had it read after that write.
            Err(error) if error.moved().is_some_and(|moved| moved.kind == M::NAME && moved.name == name && moved.read.is_none()) => {
                Err(WriteError::Exists(name))
            }
            Err(error) => Err(WriteError::Log(error)),
        }
    }

    /// Reserves the next launch number of `of` from this home's log, so the launch's name
    /// (`<of>#<n>`) is known before anything keyed by it is written. [`Home::create_launch`]
    /// takes it; one never created is a gap.
    pub fn reserve_launch(&self, of: &str, now: Timestamp) -> Result<u64, WriteError<M>> {
        let n = self.log.reserve(&self.writer, now).map_err(WriteError::Log)?;
        self.reserved().insert(n, of.to_owned());
        Ok(n)
    }

    /// [`Home::create`] for launch `n` of `request`'s name, a number [`Home::reserve_launch`]
    /// reserved here for that name. Refused ([`WriteError::Unreserved`]) for a number not
    /// reserved here, reserved for another name, or already used; the reservation is taken by
    /// the create, or kept when the machine refuses it.
    pub fn create_launch(&self, request: M::Request, world: &M::World, now: Timestamp, n: u64) -> Result<Created<M>, WriteError<M>> {
        let mut admission = Admission::new(world, now);
        let (spec, state) = M::admit(&mut admission, request).map_err(WriteError::Refused)?;
        let Some((of, _)) = M::launch(&spec) else {
            return Err(WriteError::Log(LogError::new("only a launch is created with a reserved number")));
        };
        let of = of.to_owned();
        let name = crate::launch_name(&of, n);
        let held = self.log.get(&name).map_err(WriteError::Log)?;
        let used = held.as_ref().is_some_and(|held| M::launch(&held.spec) == Some((of.as_str(), n)));
        if self.reserved().get(&n) != Some(&of) || used {
            return Err(WriteError::Unreserved(of, n));
        }
        if state.label() != self.definition.initial() {
            return Err(WriteError::Fault(Fault::Initial { state: state.label() }));
        }
        if held.is_some() {
            return Err(WriteError::Exists(name));
        }
        let resource = Resource::stored(name, spec, State::new(state, now), Version(0));
        let reads = admission.into_reads();
        let resource = self.log.create_reserved(&self.writer, now, resource, n, &reads).map_err(WriteError::Log)?;
        self.reserved().remove(&n);
        Ok(Created { resource, reads })
    }

    /// Applies `edge` to resource `name` as the log holds it now: [`Home::apply_to`] on a read
    /// of it, read again while another write moves the resource in between. Returns the event.
    pub fn apply(&self, name: &str, edge: impl Into<M::Edge>, world: &M::World, now: Timestamp) -> Result<EdgeEventOf<M>, WriteError<M>> {
        let edge = edge.into();
        loop {
            let resource = self.log.get(name).map_err(WriteError::Log)?.ok_or_else(|| WriteError::Unknown(name.to_string()))?;
            match self.apply_to(&resource, edge.clone(), world, now) {
                // Another write moved the resource after this read: the edge is decided again
                // against what it is now, as it would have been had it waited for that write.
                Err(WriteError::Log(error)) if error.moved().is_some_and(|moved| moved.kind == M::NAME && moved.name == name) => continue,
                applied => return Ok(applied?.1),
            }
        }
    }

    /// Applies `edge` at `now` to `resource`, as it was read, reading `world` through the
    /// recording handle. The next state is entered at `now` when the label changes (otherwise at
    /// the time the label was entered), and the event's document holds the edge and the gate's
    /// and effect's reads. The log takes the write (the previous state, the resource in its next
    /// state and the event) under the version read, and gives its version, which the resource
    /// adopts (#3373 ruling R2): the home mints none. The effect's records writes are applied
    /// once the log has taken them, an appended row stamped with that version. Returns the
    /// resource as written and the event. When the log refuses, such as once another write has
    /// moved the resource since it was read, nothing is written, with [`WriteError::Log`].
    pub fn apply_to(
        &self,
        resource: &Resource<M>,
        edge: impl Into<M::Edge>,
        world: &M::World,
        now: Timestamp,
    ) -> Result<(Resource<M>, EdgeEventOf<M>), WriteError<M>> {
        let edge = edge.into();
        let mut handle = Handle::on(resource, world, now);
        let next = self.definition.step(&mut handle, &edge)?;
        let writes = handle.take_writes();
        let reads = handle.judged(()).reads;
        // The writes must fit before the log takes them: a full record table
        // refuses the whole write.
        if !writes.is_empty() {
            let mut trial = resource.spec.clone();
            writes.iter().try_for_each(|write| write.apply(&mut trial, 0)).map_err(|full| WriteError::Log(LogError::new(full)))?;
        }
        let from = resource.label();
        let to = next.label();
        let since = if from == to { resource.state.since } else { now };
        let mut written = resource.clone().with_state(State::new(next, since));
        let event = EdgeEvent { edge: edge.kind(), from, to, at: now, arguments: EdgePayload { edge, reads } };
        let version = self.log.edge_with_writes(&self.writer, &resource.state, &written, &event, &writes).map_err(WriteError::Log)?;
        written.version = version;
        for write in &writes {
            // The trial above applied the same writes, so none is refused here.
            let _ = write.apply(&mut written.spec, version.0);
        }
        Ok((written, event))
    }

    /// Runs a judgement over one resource; see [`Resource::judge`].
    pub fn judge<T>(
        &self,
        name: &str,
        world: &M::World,
        now: Timestamp,
        judgement: impl FnOnce(&mut Handle<'_, M>) -> T,
    ) -> Result<Judged<T>, WriteError<M>> {
        let resource = self.get(name).map_err(WriteError::Log)?.ok_or_else(|| WriteError::Unknown(name.to_string()))?;
        Ok(resource.judge(world, now, judgement))
    }
}
