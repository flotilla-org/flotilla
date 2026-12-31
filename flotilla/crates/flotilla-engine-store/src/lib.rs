//! The ADR 0064 engine's storage port over `flotilla-schema-sqlite` (#3317).
//!
//! [`StoreLog`] is the engine's [`Log`] over one [`Store`]: a create is one
//! `insert` and an edge one `apply_edge`, each in its own write transaction,
//! and a home reads its resources from the store's [`views`].
//! [`MessageLog`] adds Message admission, assigned inside the create's
//! transaction. Receipts are served as a [`ReceiptLog`] from `Read::about`.

pub mod archive;
pub mod deciding;
pub mod follow;
pub mod plain;
pub mod store;
pub mod tail;
pub mod unreadable;
pub mod views;
pub mod watch;

use std::sync::Arc;

use flotilla_schema::{
    Cbor, ChangeItem, Event, Identity, Kind, KindRegistry, KindSpec, Labelled, NewChange, RegistryError, Row, StateData, Timestamp, Value,
};
/// How homes follow each other's logs: the store served to them, and what they send each other.
pub use flotilla_schema_sqlite::stream;
use flotilla_schema_sqlite::{AboutCursor, ChangeId, Loaded, Read, ResourceId, Stamp, StoreError, StoreGuard, StoreHandle, Write};
use flotilla_state_machines::{
    machines::{
        agent_session::AgentSession,
        awaiting_reply::AwaitingReply,
        consumer::Consumer,
        convoy,
        message::{Expectation, Message, MessageLabel, MessageRef, MessageSpec, ReceiptLog},
        person::Person,
        vessel,
    },
    EdgeEventOf, EdgePayload, InputRead, Label, Log, LogError, Machine, ReadMoved, Resource, StoredState, StoredWrite, Version,
};

use crate::unreadable::{kept, Kept, Selected};

/// The kinds the engine's first layers moved: Message, and the minimal
/// AgentSession and the Person its receipts are written on. Codes are the production
/// registry's (`flotilla_state_machines::kinds`), never reassigned here.
pub struct MachineRegistry {
    pub kinds: KindRegistry,
    pub diagrams: std::collections::BTreeMap<String, String>,
}
/// One registration pairs each decided kind with its machine rendering.
pub fn machine_registry() -> Result<MachineRegistry, RegistryError> {
    let mut kinds = KindRegistry::new();
    let mut diagrams = std::collections::BTreeMap::new();
    macro_rules! register {
        ($machine:ty) => {{
            kinds.register::<Resource<$machine>>()?;
            let set = kinds.iter().find(|set| set.code == Resource::<$machine>::CODE).expect("registered kind");
            diagrams.insert(set.kind.clone(), <$machine>::definition().mermaid(flotilla_state_machines::Diagram::Full));
        }};
    }
    register!(Message);
    register!(AgentSession);
    register!(Person);
    // A service's receipts: first, each host's checkout inspector (#3108).
    register!(flotilla_state_machines::machines::service::Service);
    register!(convoy::Convoy);
    register!(AwaitingReply);
    // Read here, and written by none of this build's commands (#5904).
    register!(flotilla_state_machines::machines::promise::Promise);
    flotilla_state_machines::retire_started_by(&mut kinds);
    Ok(MachineRegistry { kinds, diagrams })
}
pub fn registry() -> Result<KindRegistry, RegistryError> {
    Ok(machine_registry()?.kinds)
}

/// The kinds the Convoy stack moves (#3587): Convoy, with its seats,
/// promises, submissions and duties as its records, and AwaitingReply. Both
/// codes are the production registry's, and both are in [`machine_registry`]
/// since the write path (layer 6) and the send path (layer 7). The benchmark
/// opens a store with both.
pub fn convoy_registry() -> Result<KindRegistry, RegistryError> {
    let mut kinds = KindRegistry::new();
    kinds.register::<Resource<convoy::Convoy>>()?;
    kinds.register::<Resource<AwaitingReply>>()?;
    Ok(kinds)
}

/// Registers the engine's crew kind (#3629 layer 6): Vessel, the
/// placement lease, under its production code.
pub fn register_crew(kinds: &mut KindRegistry) -> Result<(), RegistryError> {
    kinds.register::<Resource<vessel::Vessel>>()?;
    Ok(())
}

/// The machine diagram of each kind [`register_crew`] registers, by kind name.
pub fn crew_diagrams() -> std::collections::BTreeMap<String, String> {
    [(Resource::<vessel::Vessel>::KIND.to_owned(), vessel::Vessel::definition().mermaid(flotilla_state_machines::Diagram::Full))].into()
}

/// The edge a create's refusal is tagged with.
const CREATE: &str = "create";

fn refused(error: impl std::error::Error + Send + Sync + 'static) -> LogError {
    LogError::new(error)
}

/// Inserts `resource` at `home` in `change`. A name another write created after the step read it
/// absent is refused as that read moved, so the step is decided again against the record now there.
fn insert<M>(write: &mut Write<'_>, home: &str, resource: &Resource<M>, change: ChangeId) -> Result<Stamp, LogError>
where
    M: Machine,
    Resource<M>: Kind,
{
    match write.insert(resource.name(), resource, change) {
        Err(StoreError::Exists { kind, name }) => {
            let now = match write.resolve(kind, &name, home).map_err(refused)? {
                Some(id) => write.version(kind, id).map_err(refused)?.map(Version),
                None => None,
            };
            let moved = ReadMoved { kind: M::NAME.to_owned(), name, read: None, now };
            tracing::info!(kind = M::NAME, edge = CREATE, record.kind = %moved.kind, record.name = %moved.name, "write refused: a record its step read moved");
            flotilla_schema::reads::refused(M::NAME);
            Err(LogError::new(moved))
        }
        stamped => stamped.map_err(refused),
    }
}

// A write that panics leaves its draft behind it and nothing else, so there is nothing to rebuild.
fn lock_store(store: &StoreHandle) -> StoreGuard {
    store.lock().unwrap_or_else(|poisoned| {
        let store = poisoned.into_inner();
        tracing::warn!(home = store.home(), "recovering poisoned decided-store lock");
        store
    })
}

/// One home's engine log over a shared [`Store`]. Every kind the store
/// registers is written through the same handle. A consumer's `Receive` commits
/// at the consumer's home, about the Message at the home that stores it: this
/// one, unless the log is [`StoreLog::about_messages_at`] another.
#[derive(Clone)]
pub struct StoreLog {
    store: Arc<StoreHandle>,
    home: String,
    /// The store's kinds by name: a step's read of one is a read of a record at this home.
    records: Arc<std::collections::BTreeMap<String, flotilla_schema::KindCode>>,
    receipts: ReceiptLog,
    /// The home storing the Messages its receipts are about, where that is another.
    messages_at: Option<String>,
}

impl StoreLog {
    /// A log homed at the store's own home, accepting AgentSession, Person and Service receipts.
    pub fn new(store: Arc<StoreHandle>) -> Self {
        let (home, records) = {
            let store = lock_store(&store);
            (store.home().to_owned(), store.kinds().iter().map(|set| (set.kind.clone(), set.code)).collect())
        };
        Self { store, home, records: Arc::new(records), receipts: ReceiptLog::new(), messages_at: None }
    }

    /// Accept `Receive` receipts from consumer kind `M` too.
    pub fn consumer<M: Consumer>(mut self) -> Self
    where
        M::Spec: KindSpec,
        M::Edge: Cbor,
    {
        self.receipts = self.receipts.consumer::<M>();
        self
    }

    /// This log, its receipts about Messages stored at `home`.
    pub fn about_messages_at(&self, home: &str) -> Self {
        Self { messages_at: Some(home.to_owned()), ..self.clone() }
    }

    pub fn store(&self) -> &Arc<StoreHandle> {
        &self.store
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    /// An empty receipt log that decodes this log's consumer kinds.
    pub fn receipt_kinds(&self) -> ReceiptLog {
        self.receipts.clone()
    }

    /// The receipts, at every home, about each of `messages` stored at `home`, from `Read::about`:
    /// every entry naming the message as its master, paged in time order.
    pub fn receipt_log<'a>(
        &self,
        read: &mut Read<'_>,
        home: &str,
        messages: impl IntoIterator<Item = &'a str>,
    ) -> Result<ReceiptLog, ReadError> {
        let mut log = self.receipts.clone();
        for message in messages {
            let Some(id) = read.resolve(Resource::<Message>::CODE, message, home)? else { continue };
            let entries = about(read, id)?;
            log.insert(message, &entries).map_err(|error| ReadError::Decode(error.to_string()))?;
        }
        Ok(log)
    }
}

/// Every entry about resource `id`, paged through `Read::about`.
pub fn about(read: &mut Read<'_>, id: flotilla_schema_sqlite::ResourceId) -> Result<Vec<Event>, StoreError> {
    let mut entries = Vec::new();
    let mut after: Option<AboutCursor> = None;
    loop {
        let page = read.about(id, after.as_ref(), 32)?;
        entries.extend(page.events);
        after = page.next;
        if after.is_none() {
            return Ok(entries);
        }
    }
}

/// A read the port could not serve.
#[derive(Debug)]
pub enum ReadError {
    Store(StoreError),
    /// A `Receive` entry whose payload does not decode.
    Decode(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(error) => write!(f, "{error}"),
            Self::Decode(error) => write!(f, "receipt entry does not decode: {error}"),
        }
    }
}
impl std::error::Error for ReadError {}
impl From<StoreError> for ReadError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl StoreLog {
    /// The change a home's write opens: its writer and time, and as its items the records at this
    /// home its step read, each at the version read.
    fn change(&self, writer: &str, at: Timestamp, reads: &[InputRead]) -> NewChange {
        let items: Vec<ChangeItem> = reads
            .iter()
            .filter_map(|read| {
                let kind = *self.records.get(read.kind.as_ref())?;
                let version = read.version?;
                Some(ChangeItem::new(Identity { kind, name: read.name.clone(), home: self.home.clone() }, Some(version.0.to_string())))
            })
            .collect();
        NewChange::new(writer, at).with_items(items)
    }

    /// Refuses the write `write` holds when a record at this home its step read has moved since:
    /// one written, created or deleted after the read. Read inside the write's transaction, so no
    /// other write can move it before this one commits. Each refusal is an event on the current
    /// span, tagged with the writing kind and its edge.
    fn validate(&self, write: &mut Write<'_>, kind: &str, edge: &str, reads: &[InputRead]) -> Result<(), LogError> {
        for read in reads {
            let Some(&code) = self.records.get(read.kind.as_ref()) else { continue };
            let now = match write.resolve(code, &read.name, &self.home).map_err(refused)? {
                Some(id) => write.version(code, id).map_err(refused)?.map(Version),
                None => None,
            };
            if now != read.version {
                let moved = ReadMoved { kind: read.kind.to_string(), name: read.name.clone(), read: read.version, now };
                tracing::info!(kind, edge, record.kind = %moved.kind, record.name = %moved.name, "write refused: a record its step read moved");
                flotilla_schema::reads::refused(kind);
                return Err(LogError::new(moved));
            }
        }
        Ok(())
    }

    /// Creates `resource` under a change whose items are `items`, the records its requester read
    /// to make it, each at the version read, such as a Checkout's holder Convoy, beside the records
    /// at this home its admission read (`reads`), which are checked as any write's are. A launch is
    /// numbered by the home sequence its create takes, in this transaction
    /// ([`Resource::numbered`]); the resource as committed is returned.
    pub fn create_with_items<M>(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<M>,
        items: Vec<ChangeItem>,
        reads: &[InputRead],
    ) -> Result<Resource<M>, LogError>
    where
        M: Machine,
        M::Spec: KindSpec<State = M::State>,
        M::State: StateData + Labelled<Label = Label<M>>,
        M::Write: StoredWrite<Resource<M>>,
        EdgePayload<M::Edge>: Cbor,
        M::Edge: Cbor,
    {
        let mut change = self.change(writer, at, reads);
        change.items.extend(items);
        self.insert_created(&change, resource, reads)
    }

    /// [`Log::create_resource`], with `check` reading the store in the create's own transaction
    /// before the insert: what it reads cannot move before the create commits, and its refusal
    /// commits nothing.
    pub fn create_resource_and<M>(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<M>,
        reads: &[InputRead],
        check: impl FnOnce(&mut Write<'_>) -> Result<(), LogError>,
    ) -> Result<Resource<M>, LogError>
    where
        M: Machine,
        M::Spec: KindSpec<State = M::State>,
        M::State: StateData + Labelled<Label = Label<M>>,
        M::Write: StoredWrite<Resource<M>>,
        EdgePayload<M::Edge>: Cbor,
        M::Edge: Cbor,
    {
        let change = self.change(writer, at, reads);
        self.insert_created_and(&change, resource, reads, check)
    }

    fn insert_created<M>(&self, change: &NewChange, resource: Resource<M>, reads: &[InputRead]) -> Result<Resource<M>, LogError>
    where
        M: Machine,
        M::Spec: KindSpec<State = M::State>,
        M::State: StateData + Labelled<Label = Label<M>>,
        M::Write: StoredWrite<Resource<M>>,
        EdgePayload<M::Edge>: Cbor,
        M::Edge: Cbor,
    {
        self.insert_created_and(change, resource, reads, |_| Ok(()))
    }

    fn insert_created_and<M>(
        &self,
        change: &NewChange,
        resource: Resource<M>,
        reads: &[InputRead],
        check: impl FnOnce(&mut Write<'_>) -> Result<(), LogError>,
    ) -> Result<Resource<M>, LogError>
    where
        M: Machine,
        M::Spec: KindSpec<State = M::State>,
        M::State: StateData + Labelled<Label = Label<M>>,
        M::Write: StoredWrite<Resource<M>>,
        EdgePayload<M::Edge>: Cbor,
        M::Edge: Cbor,
    {
        let mut store = lock_store(&self.store);
        let mut write = store.write().map_err(refused)?;
        self.validate(&mut write, M::NAME, CREATE, reads)?;
        check(&mut write)?;
        let change = write.open_change(change).map_err(refused)?;
        // The insert below takes the next home sequence: the launch's number and its version.
        let next = write.last_sequence(&self.home).map_err(refused)? + 1;
        let resource = resource.numbered(next);
        let stamp = insert(&mut write, &self.home, &resource, change)?;
        // The resource as committed: the insert stamps every records row with the create's
        // version, so the home's copy must carry those stamps or it differs from what storage holds.
        let stored = write.load::<Resource<M>>(stamp.id).map_err(refused)?.ok_or_else(|| LogError::new("created resource not found"))?;
        write.commit().map_err(refused)?;
        Ok(stored.value)
    }
}

/// This home's resources of `M` as the store's views hold them, this home's writes in them: what
/// every log over the store reads.
impl StoreLog {
    fn viewed(&self) -> Result<views::ViewRead, LogError> {
        views::Views::of(&self.store).and_then(|views| views.read()).map_err(refused)
    }

    /// What `ask` reads in place of every home's records, this home's writes in them.
    pub fn asked<T>(
        &self,
        ask: impl FnOnce(&flotilla_schema_sqlite::MemoryReading<'_>) -> Result<T, flotilla_schema::ReadError>,
    ) -> Result<T, LogError> {
        self.viewed().and_then(|read| ask(&read.in_place()).map_err(|error| refused(StoreError::from(error))))
    }

    /// Resource `name` of `M` at this home.
    pub fn get<M>(&self, name: &str) -> Result<Option<Arc<Resource<M>>>, LogError>
    where
        M: Machine,
        Resource<M>: Kind + Send + Sync,
    {
        self.viewed()?.get::<Resource<M>>(name, &self.home).map_err(refused)
    }

    /// The newest launch of `of` of `M` at this home, below `before` when given: the launches of
    /// `of` are the names it prefixes, each with its number after it. Refused while that one is
    /// unreadable.
    pub fn newest_launch<M>(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<M>>>, LogError>
    where
        M: Machine,
        Resource<M>: Kind + Send + Sync,
    {
        let (read, prefix) = (self.viewed()?, format!("{of}#"));
        let launches = read.names(Resource::<M>::CODE, &prefix, &self.home);
        let numbered = launches.filter_map(|name| Some((name[prefix.len()..].parse::<u64>().ok()?, name)));
        let newest = numbered.filter(|(n, _)| before.is_none_or(|before| *n < before)).max();
        newest.map_or(Ok(None), |(_, name)| read.get::<Resource<M>>(name, &self.home)).map_err(refused)
    }

    /// The resources of `M` at this home whose names begin with `prefix`, in name order.
    pub fn prefixed<M>(&self, prefix: &str) -> Result<Vec<Arc<Resource<M>>>, LogError>
    where
        M: Machine,
        Resource<M>: Kind + Send + Sync,
    {
        Ok(self
            .viewed()?
            .prefixed::<Resource<M>>(prefix, &self.home)
            .and_then(Selected::whole)
            .map_err(refused)?
            .into_iter()
            .map(|found| found.value)
            .collect())
    }

    /// Every resource of `M` at this home; refused while one of them is unreadable.
    pub fn resources<M>(&self) -> Result<Vec<Arc<Resource<M>>>, LogError>
    where
        M: Machine,
        Resource<M>: Kind + Send + Sync,
    {
        let held = self.viewed()?.every::<Resource<M>>(&self.home).and_then(Selected::whole).map_err(refused)?;
        Ok(held.into_iter().map(|found| found.value).collect())
    }
}

impl<M> Log<M> for StoreLog
where
    M: Machine,
    M::Spec: KindSpec<State = M::State>,
    M::State: StateData + Labelled<Label = Label<M>>,
    M::Write: StoredWrite<Resource<M>>,
    EdgePayload<M::Edge>: Cbor,
    M::Edge: Cbor,
    Resource<M>: Send + Sync,
{
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<M>>>, LogError> {
        StoreLog::get(self, name)
    }

    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<M>>>, LogError> {
        StoreLog::newest_launch(self, of, before)
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<M>>>, LogError> {
        StoreLog::resources(self)
    }

    fn create(&self, writer: &str, at: Timestamp, resource: &Resource<M>, reads: &[InputRead]) -> Result<Version, LogError> {
        if M::launch(resource.spec()).is_some() {
            return Err(LogError::new("a launch is created through Log::create_resource, which numbers it"));
        }
        let change = self.change(writer, at, reads);
        Ok(self.insert_created(&change, resource.clone(), reads)?.version())
    }

    fn create_resource(&self, writer: &str, at: Timestamp, resource: Resource<M>, reads: &[InputRead]) -> Result<Resource<M>, LogError> {
        let change = self.change(writer, at, reads);
        self.insert_created(&change, resource, reads)
    }

    /// An empty change: it takes the next home sequence, and replicas receive it as a change
    /// with no entries, so the home's prefix stays whole.
    fn reserve(&self, writer: &str, at: Timestamp) -> Result<u64, LogError> {
        let mut store = lock_store(&self.store);
        let mut write = store.write().map_err(refused)?;
        let change = write.open_change(&NewChange::new(writer, at)).map_err(refused)?;
        write.commit().map_err(refused)?;
        Ok(change.0)
    }

    /// Refuses a number that is not an empty change at this home: one never given, or given to
    /// another write.
    fn create_reserved(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<M>,
        n: u64,
        reads: &[InputRead],
    ) -> Result<Resource<M>, LogError> {
        self.create_reserved_and(writer, at, resource, n, reads, |_| Ok(()), |_, _| Ok(()))
    }

    fn edge(&self, writer: &str, previous: &StoredState<M>, next: &Resource<M>, event: &EdgeEventOf<M>) -> Result<Version, LogError> {
        self.edge_with_writes(writer, previous, next, event, &[])
    }

    fn edge_with_writes(
        &self,
        writer: &str,
        previous: &StoredState<M>,
        next: &Resource<M>,
        event: &EdgeEventOf<M>,
        writes: &[M::Write],
    ) -> Result<Version, LogError> {
        self.edge_and(writer, previous, next, event, writes, |_, _| Ok(()))
    }
}

impl StoreLog {
    /// [`Log::create_reserved`], with `check` reading the store in the create's own transaction
    /// before the insert: what it reads cannot move before the create commits, and its refusal
    /// commits nothing. `also` then writes other records in the create's transaction and change,
    /// after its insert: they commit with the launch or not at all, so no reader sees the launch
    /// without them (a launch's account bindings, #5052).
    #[allow(clippy::too_many_arguments)]
    pub fn create_reserved_and<M>(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<M>,
        n: u64,
        reads: &[InputRead],
        check: impl FnOnce(&mut Write<'_>) -> Result<(), LogError>,
        also: impl FnOnce(&mut Write<'_>, ChangeId) -> Result<(), LogError>,
    ) -> Result<Resource<M>, LogError>
    where
        M: Machine,
        M::Spec: KindSpec<State = M::State>,
        M::State: StateData + Labelled<Label = Label<M>>,
        M::Write: StoredWrite<Resource<M>>,
        EdgePayload<M::Edge>: Cbor,
        M::Edge: Cbor,
    {
        let change = self.change(writer, at, reads);
        let mut store = lock_store(&self.store);
        let mut write = store.write().map_err(refused)?;
        let reserved = n > 0
            && write.change(&self.home, n).map_err(refused)?.is_some()
            && write.changes_since(&self.home, n - 1, 1).map_err(refused)?.first().is_none_or(|entry| entry.home_seq != n);
        if !reserved {
            return Err(LogError::new(format!("launch number {n} is not a reservation at {}", self.home)));
        }
        self.validate(&mut write, M::NAME, CREATE, reads)?;
        check(&mut write)?;
        let change = write.open_change(&change).map_err(refused)?;
        let resource = resource.numbered(n);
        let stamp = insert(&mut write, &self.home, &resource, change)?;
        let stored = write.load::<Resource<M>>(stamp.id).map_err(refused)?.ok_or_else(|| LogError::new("created resource not found"))?;
        also(&mut write, change)?;
        write.commit().map_err(refused)?;
        Ok(stored.value)
    }

    /// [`Log::edge_with_writes`], with `also` writing other records in the edge's own
    /// transaction and change: they commit with the edge or not at all. A log for a kind whose
    /// edge creates a record beside it (an Environment's Realise and its launch's facts) is built
    /// on this.
    pub fn edge_and<M>(
        &self,
        writer: &str,
        previous: &StoredState<M>,
        next: &Resource<M>,
        event: &EdgeEventOf<M>,
        writes: &[M::Write],
        also: impl FnOnce(&mut Write<'_>, ChangeId) -> Result<(), LogError>,
    ) -> Result<Version, LogError>
    where
        M: Machine,
        M::Spec: KindSpec<State = M::State>,
        M::State: StateData + Labelled<Label = Label<M>>,
        M::Write: StoredWrite<Resource<M>>,
        EdgePayload<M::Edge>: Cbor,
        M::Edge: Cbor,
    {
        // An edge's master is a Message (ADR 0064), at the home that stores it.
        let home = self.messages_at.as_ref().unwrap_or(&self.home);
        let master = |name: &str| Identity { kind: Resource::<Message>::CODE, name: name.to_owned(), home: home.clone() };
        let edge = next.stored_edge_about(previous, event, master).map_err(refused)?;
        let edge = writes.iter().try_fold(edge, |edge, write| write.store(edge)).map_err(refused)?;
        let mut store = lock_store(&self.store);
        let mut write = store.write().map_err(refused)?;
        let id =
            write.resolve(Resource::<M>::CODE, next.name(), &self.home).map_err(refused)?.ok_or_else(|| LogError::new("not stored"))?;
        let edge_name = format!("{:?}", event.edge);
        self.validate(&mut write, M::NAME, &edge_name, &event.arguments.reads)?;
        let change = write.open_change(&self.change(writer, event.at, &event.arguments.reads)).map_err(refused)?;
        let stamp = match write.apply_edge(Stamp { id, version: next.version().0 }, edge, change) {
            Ok(stamp) => stamp,
            // The resource itself moved since the step read it: refused as a moved read of it, so
            // its writer takes the step again as it would for any other record it read.
            Err(StoreError::Conflict { .. }) => {
                let now = write.version(Resource::<M>::CODE, id).map_err(refused)?.map(Version);
                let moved = ReadMoved { kind: M::NAME.to_owned(), name: next.name().to_owned(), read: Some(next.version()), now };
                tracing::info!(kind = M::NAME, edge = edge_name, record.kind = %moved.kind, record.name = %moved.name, "write refused: a record its step read moved");
                flotilla_schema::reads::refused(M::NAME);
                return Err(LogError::new(moved));
            }
            Err(error) => return Err(refused(error)),
        };
        also(&mut write, change)?;
        write.commit().map_err(refused)?;
        Ok(Version(stamp.version))
    }
}

/// The Message log: admission is assigned in its create transaction, as the
/// home sequence that create takes, so Pending order is the home's order.
pub struct MessageLog {
    inner: StoreLog,
    subject: std::sync::Mutex<Subject>,
    /// The convoy launch at this home the next create is refused for once it has ended.
    while_open: std::sync::Mutex<Option<String>>,
}

/// A create refused because the convoy it tells of had ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConvoyEnded;

impl std::fmt::Display for ConvoyEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the convoy it tells of has ended")
    }
}

impl std::error::Error for ConvoyEnded {}

#[derive(Clone, Default)]
struct Subject {
    /// How the next create decides its subject's supersession in its own transaction, if it does.
    by_subject: Option<SubjectRule>,
    /// What it decided.
    decided: Option<MessageRef>,
}

impl Clone for MessageLog {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            subject: std::sync::Mutex::new(self.subject().clone()),
            while_open: std::sync::Mutex::new(self.while_open().clone()),
        }
    }
}

/// How a create decides what it supersedes by its subject: see [`MessageLog::decide_by_subject`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubjectRule {
    /// A delivered message from its sender about its subject revision awaiting an answer
    /// suppresses it ([`Suppressed`]); otherwise it supersedes an undelivered one admitted here.
    Revision,
    /// It supersedes the newest open message from its sender about its subject admitted here, at
    /// any revision: a notice that a later revision replaces.
    Succession,
}

/// A create refused because a delivered message from its sender about its subject revision awaits
/// a reply or an outcome: that message, `id` at `home`, stands for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suppressed {
    pub id: String,
    pub home: String,
}

impl std::fmt::Display for Suppressed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "suppressed by `{}` at {}, which awaits its answer", self.id, self.home)
    }
}

impl std::error::Error for Suppressed {}

impl std::ops::Deref for MessageLog {
    type Target = StoreLog;
    fn deref(&self) -> &StoreLog {
        &self.inner
    }
}

impl MessageLog {
    pub fn new(store: Arc<StoreHandle>) -> Self {
        Self { inner: StoreLog::new(store), subject: std::sync::Mutex::default(), while_open: std::sync::Mutex::default() }
    }

    fn while_open(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.while_open.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Makes the next create be refused ([`ConvoyEnded`]) when convoy launch `launch` of this home
    /// has ended, read in the create's own transaction: no end can come between. None disarms it.
    pub fn only_while_open(&self, launch: Option<String>) {
        *self.while_open() = launch;
    }

    fn subject(&self) -> std::sync::MutexGuard<'_, Subject> {
        self.subject.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Makes the next create, of a message about a subject that names nothing it supersedes,
    /// decide what it supersedes under `rule` in its own transaction, keyed by its sender, inbox and
    /// subject ([`MessageLog::decided`]).
    pub fn decide_by_subject(&self, rule: SubjectRule) {
        *self.subject() = Subject { by_subject: Some(rule), decided: None };
    }

    /// The message the last create deciding by subject superseded, if any. Disarms the rule, so a
    /// create refused before the log took it decides nothing for the next.
    pub fn decided(&self) -> Option<MessageRef> {
        let mut subject = self.subject();
        subject.by_subject = None;
        subject.decided.take()
    }

    /// The consumer log sharing this Message log's store and home.
    pub fn consumers(&self) -> StoreLog {
        self.inner.clone()
    }
}

impl Log<Message> for MessageLog {
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<Message>>>, LogError> {
        self.inner.get(name)
    }

    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<Message>>>, LogError> {
        self.inner.newest_launch(of, before)
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<Message>>>, LogError> {
        self.inner.resources()
    }

    fn create(&self, _: &str, _: Timestamp, _: &Resource<Message>, _: &[InputRead]) -> Result<Version, LogError> {
        Err(LogError::new("Message creation requires engine Home to call Log::create_resource"))
    }

    fn create_resource(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<Message>,
        reads: &[InputRead],
    ) -> Result<Resource<Message>, LogError> {
        let change = self.inner.change(writer, at, reads);
        let mut store = lock_store(&self.inner.store);
        let mut write = store.write().map_err(refused)?;
        self.inner.validate(&mut write, Message::NAME, CREATE, reads)?;
        if let Some(launch) = self.while_open().take() {
            if has_ended(&mut write, &launch, &self.inner.home)? {
                return Err(LogError::new(ConvoyEnded));
            }
        }
        let mut spec = resource.spec().clone();
        let mut subject = self.subject();
        if let Some(rule) = subject.by_subject.take().filter(|_| spec.supersedes.is_none()) {
            spec.supersedes = match rule {
                SubjectRule::Revision => same_subject(&mut write, &spec, &self.inner.home)?,
                SubjectRule::Succession => newest_about(&mut write, &spec, &self.inner.home)?,
            };
            subject.decided = spec.supersedes.clone();
        }
        let change = write.open_change(&change).map_err(refused)?;
        spec.admitted_seq = write.last_sequence(&self.inner.home).map_err(refused)? + 1;
        let resource = resource.with_spec(spec);
        let stamp = insert(&mut write, &self.inner.home, &resource, change)?;
        write.commit().map_err(refused)?;
        Ok(Resource::stored(resource.name(), resource.spec().clone(), resource.stored_state().clone(), Version(stamp.version)))
    }

    fn edge(
        &self,
        writer: &str,
        previous: &StoredState<Message>,
        next: &Resource<Message>,
        event: &EdgeEventOf<Message>,
    ) -> Result<Version, LogError> {
        <StoreLog as Log<Message>>::edge(&self.inner, writer, previous, next, event)
    }
}

/// Whether convoy launch `launch` at `home` ended: one that cannot be read is not known to have.
fn has_ended(write: &mut Write<'_>, launch: &str, home: &str) -> Result<bool, LogError> {
    let Some(id) = write.resolve(Resource::<convoy::Convoy>::CODE, launch, home).map_err(refused)? else { return Ok(false) };
    Ok(match kept::<Resource<convoy::Convoy>>(write, id).map_err(refused)? {
        Some(Kept::Read(convoy)) => !matches!(convoy.value.state(), convoy::ConvoyState::Open { .. }),
        Some(Kept::Unreadable(_)) | None => false,
    })
}

/// Message `id`, as a check of what `spec`'s inbox holds about its subject from its sender reads it.
/// One this build cannot decode is refused by name, unless its rows name another sender or subject.
fn about_same(write: &mut Write<'_>, id: ResourceId, spec: &MessageSpec) -> Result<Option<Loaded<Resource<Message>>>, LogError> {
    match kept::<Resource<Message>>(write, id).map_err(refused)? {
        None => Ok(None),
        Some(Kept::Read(message)) => Ok(Some(message)),
        Some(Kept::Unreadable(held)) => {
            let other = held.text::<Resource<Message>>("sender").is_some_and(|sender| sender != spec.sender.as_str());
            let names = |row: &Row, address: &str| {
                row.key.iter().chain(&row.values).any(|value| matches!(value, Value::Text(text) | Value::Str(text) if text == address))
            };
            let references = held.children::<Resource<Message>>("references");
            let about = spec.subject().is_none_or(|subject| references.iter().any(|row| names(row, subject.address.as_str())));
            match other || !about {
                true => Ok(None),
                false => Err(refused(held.error())),
            }
        }
    }
}

/// What `spec` meets in its inbox about its subject revision from its sender, read in the write's
/// transaction: refused when a delivered message awaits its answer (at any home this store holds),
/// and otherwise the newest undelivered message admitted here, which it replaces. The newest: one
/// it replaced may not be dropped yet when the next is admitted, which then replaces its successor.
fn same_subject(write: &mut Write<'_>, spec: &MessageSpec, home: &str) -> Result<Option<MessageRef>, LogError> {
    let Some(subject) = spec.subject() else { return Ok(None) };
    let same = |message: &MessageSpec| {
        message.sender == spec.sender
            && message.subject().is_some_and(|about| about.address == subject.address && about.revision == subject.revision)
    };
    let mut replaced = None;
    for label in [MessageLabel::Awaiting, MessageLabel::Pending] {
        let query = MessageSpec::by_inbox(&spec.inbox, &label);
        let mut after = None;
        loop {
            let page = write.page(&query, after.as_ref(), 64).map_err(refused)?;
            for id in page.ids {
                let Some(message) = about_same(write, id, spec)? else { continue };
                if !same(message.value.spec()) {
                    continue;
                }
                match label {
                    MessageLabel::Awaiting if !matches!(message.value.spec().expectation, Expectation::Nothing) => {
                        return Err(LogError::new(Suppressed { id: message.name, home: message.home }));
                    }
                    // The index orders a home's messages by admission: the last is the newest.
                    MessageLabel::Pending if message.home == home => replaced = Some(MessageRef::new(message.name, message.home)),
                    _ => {}
                }
            }
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
    }
    Ok(replaced)
}

/// The newest open message in `spec`'s inbox from its sender about its subject at any revision
/// admitted here, read in the write's transaction. Only a home's own admission order says which
/// is newest, and only a message admitted here is superseded here.
fn newest_about(write: &mut Write<'_>, spec: &MessageSpec, home: &str) -> Result<Option<MessageRef>, LogError> {
    let Some(subject) = spec.subject() else { return Ok(None) };
    let mut newest: Option<(u64, MessageRef)> = None;
    for label in [MessageLabel::Pending, MessageLabel::Awaiting] {
        let query = MessageSpec::by_inbox(&spec.inbox, &label);
        let mut after = None;
        loop {
            let page = write.page(&query, after.as_ref(), 64).map_err(refused)?;
            for id in page.ids {
                let Some(message) = about_same(write, id, spec)? else { continue };
                let older = message.value.spec();
                if message.home == home
                    && older.sender == spec.sender
                    && older.subject().is_some_and(|about| about.address == subject.address)
                    && newest.as_ref().is_none_or(|(admitted, _)| older.admitted_seq > *admitted)
                {
                    newest = Some((older.admitted_seq, MessageRef::new(message.name, message.home)));
                }
            }
            match page.next {
                Some(next) => after = Some(next),
                None => break,
            }
        }
    }
    Ok(newest.map(|(_, older)| older))
}

#[cfg(test)]
mod machine_registry_tests {
    #[test]
    fn every_registered_kind_has_its_machine_diagram() {
        let registry = super::machine_registry().unwrap();
        assert_eq!(registry.diagrams.len(), registry.kinds.iter().count());
        for kind in registry.kinds.iter() {
            assert!(registry.diagrams[&kind.kind].contains("stateDiagram"));
        }
    }
}
