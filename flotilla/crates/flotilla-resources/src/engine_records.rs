//! Resource kinds served by the engine (#3108).
//!
//! [`KindRecords`] is one engine port for one resource kind: each record typed, with its name,
//! labels, annotations and the home that wrote it. The store installs a port per kind on its
//! backend, and its resolvers, queries and watches serve the kind from it; each port maps its
//! kind's stored records onto the resource (an origin read from a definition's stamps, a
//! repository's ops data from its annotations).

use rigging_alloc::held::{HeapBytes, Tree, TreeSet};
use std::collections::BTreeMap;

use flotilla_schema::engine::What;
pub use flotilla_schema::KindCode;
use futures::stream::BoxStream;

/// One record of resource kind `R` as a port reads it.
pub struct Record<R: crate::Resource> {
    pub name: String,
    /// The home that wrote it, its only writer.
    pub home: String,
    /// The record's version at its home; it moves with each write.
    pub version: u64,
    /// When the record was created at its home: the time of the change that created it.
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub labels: BTreeMap<String, String>,
    pub annotations: BTreeMap<String, String>,
    pub spec: R::Spec,
    pub status: Option<R::Status>,
}

impl<R: crate::Resource> Record<R> {
    /// The record as a resource in `namespace`: the labels and annotations its port rebuilds, its
    /// creation time, and no merge metadata, owner references or finalizers.
    pub fn into_object(self, namespace: &str) -> crate::ResourceObject<R> {
        crate::ResourceObject {
            metadata: crate::ObjectMeta {
                name: self.name,
                namespace: namespace.to_owned(),
                resource_version: self.version.to_string(),
                labels: self.labels,
                annotations: self.annotations,
                owner_references: Vec::new(),
                finalizers: Vec::new(),
                deletion_timestamp: None,
                creation_timestamp: self.created_at,
                merge: None,
            },
            spec: self.spec,
            status: self.status,
        }
    }
}

impl<R: crate::Resource> std::fmt::Debug for Record<R> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Record")
            .field("kind", &R::API_PATHS.kind)
            .field("name", &self.name)
            .field("home", &self.home)
            .field("version", &self.version)
            .field("created_at", &self.created_at)
            .field("labels", &self.labels)
            .field("annotations", &self.annotations)
            .field("spec", &self.spec)
            .field("status", &self.status)
            .finish()
    }
}

impl<R: crate::Resource> Clone for Record<R> {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            home: self.home.clone(),
            version: self.version,
            created_at: self.created_at,
            labels: self.labels.clone(),
            annotations: self.annotations.clone(),
            spec: self.spec.clone(),
            status: self.status.clone(),
        }
    }
}

/// Where a reading of a kind's records stands: the sequence of each home's log it read through
/// and, for a port whose records change in memory as well, the run that holds them and how many of
/// its changes it had read. A reader hands it back to resume from it; its encoding is opaque to
/// readers.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, HeapBytes)]
pub struct LogPosition {
    #[serde(rename = "h")]
    pub homes: BTreeMap<String, u64>,
    #[serde(rename = "u", default, skip_serializing_if = "Option::is_none")]
    pub unlogged: Option<UnloggedRead>,
}

/// How many of a port's changes in memory had been read, in the run that holds them.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, HeapBytes)]
pub struct UnloggedRead {
    pub run: String,
    pub read: u64,
}

/// The prefix of an encoded [`LogPosition`], naming its encoding.
const POSITION_ENCODING: &str = "e1:";

impl LogPosition {
    /// A position wholly in the log: each home's sequence read through.
    pub fn logged(homes: BTreeMap<String, u64>) -> Self {
        Self { homes, unlogged: None }
    }

    /// The position as a resource version.
    pub fn encode(&self) -> String {
        format!("{POSITION_ENCODING}{}", serde_json::to_string(self).expect("a position encodes"))
    }

    /// A resource version [`LogPosition::encode`] made; `None` for any other.
    pub fn decode(version: &str) -> Option<Self> {
        serde_json::from_str(version.strip_prefix(POSITION_ENCODING)?).ok()
    }
}

/// How many names an [`UnloggedJournal`] remembers the latest change of: a reader behind changes to
/// at most that many names resumes, however often they changed, while one further behind relists,
/// which costs no more than reading that many names.
pub const JOURNAL: usize = 1024;

/// The count of the latest change held in memory that touched each name, within one run: an index
/// of what changed, never the records themselves, that lets a port whose records change in memory
/// (outside the log, or as views it holds) name its changes since a position. Names past
/// [`JOURNAL`] are forgotten oldest change first. Lost at a restart, so a position from another
/// run expires.
#[derive(Debug)]
pub struct UnloggedJournal {
    run: String,
    count: u64,
    latest: Tree<String, u64>,
    /// [`Self::latest`] by count.
    by_count: Tree<u64, TreeSet<String>>,
    /// The latest change of the names forgotten: a read before it can no longer name them.
    forgotten: u64,
}

impl Default for UnloggedJournal {
    fn default() -> Self {
        Self { run: uuid::Uuid::new_v4().to_string(), count: 0, latest: Tree::default(), by_count: Tree::default(), forgotten: 0 }
    }
}

impl UnloggedJournal {
    /// Records one change, touching `names`; returns its count.
    pub fn record(&mut self, names: impl IntoIterator<Item = String>) -> u64 {
        self.count += 1;
        for name in names {
            if let Some(before) = self.latest.insert(name.clone(), self.count) {
                self.forget(before, &name);
            }
            self.by_count.change_or_new(self.count, |names| names.insert(name));
        }
        while self.latest.len() > JOURNAL {
            let Some((count, names)) = self.by_count.first_key_value() else { break };
            let (count, name) = (*count, names.first().expect("a count holds a name").clone());
            self.forget(count, &name);
            self.latest.remove(&name);
            self.forgotten = count;
        }
        self.count
    }

    /// Takes `name` from what changed at `count`.
    fn forget(&mut self, count: u64, name: &str) {
        let left = self.by_count.change(&count, |names| {
            names.remove(name);
            names.len()
        });
        if left == Some(0) {
            self.by_count.remove(&count);
        }
    }

    /// How many changes this run has counted.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// How many names it can say the latest change of.
    pub fn len(&self) -> usize {
        self.latest.len()
    }

    pub fn is_empty(&self) -> bool {
        self.latest.is_empty()
    }

    /// Where a reader stands that has read every change counted so far.
    pub fn read(&self) -> UnloggedRead {
        UnloggedRead { run: self.run.clone(), read: self.count }
    }

    /// The names touched since `read`; `Err` holds why they cannot be named: no read, another
    /// run's, one past the count, or one before a forgotten name's latest change.
    pub fn since(&self, read: Option<&UnloggedRead>) -> Result<std::collections::BTreeSet<String>, String> {
        let Some(read) = read else { return Err("the cursor holds no read of the changes held in memory".to_owned()) };
        if read.run != self.run {
            return Err("restart: the cursor is from another run, whose changes held in memory were lost".to_owned());
        }
        if read.read > self.count {
            return Err(format!("the cursor read {} changes held in memory, past the {} counted", read.read, self.count));
        }
        if read.read < self.forgotten {
            return Err(format!(
                "the journal forgot a name changed at change {} after the cursor's {}: it keeps the latest change of {JOURNAL} names",
                self.forgotten, read.read
            ));
        }
        Ok(self.by_count.range(read.read + 1..).flat_map(|(_, names)| names.iter().cloned()).collect())
    }
}

impl HeapBytes for UnloggedJournal {
    fn heap_bytes(&self) -> usize {
        self.run.heap_bytes() + self.latest.heap_bytes() + self.by_count.heap_bytes()
    }
}

/// What happened to a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Happened {
    Created,
    /// Written while it was there.
    Changed,
    Deleted,
    /// Nothing of its own: a record it is read with changed.
    Joined,
}

impl From<What> for Happened {
    /// What a log entry about the record's own stored resource did to it.
    fn from(what: What) -> Self {
        match what {
            What::Create => Self::Created,
            What::Delete | What::Expunge => Self::Deleted,
            What::Change | What::Edit | What::Edge => Self::Changed,
        }
    }
}

/// One thing that happened to one home's record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub name: String,
    pub home: String,
    pub what: Happened,
    /// The key its home stores it under, where that says more than `name`.
    pub stored: Option<String>,
}

impl Change {
    /// The key its home stores it under.
    pub fn stored(&self) -> &str {
        self.stored.as_deref().unwrap_or(&self.name)
    }
}

/// What changed since a [`LogPosition`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Since {
    /// What happened to each record, as its home's log says, read through `through`: each record's
    /// own entries in the order its home wrote them.
    Changed { changes: Vec<Change>, through: LogPosition },
    /// The changes since cannot be named; a reader starts again from the present state.
    Expired(String),
}

/// `changes` as one change of each record, taken together: created if it was not there before the
/// first of them, deleted if it is not there after the last, and nothing if neither. In the order
/// each record first changed.
pub fn settled(changes: Vec<Change>) -> Vec<Change> {
    let mut settled: Vec<(Change, Happened)> = Vec::new();
    let mut at = std::collections::HashMap::<(String, String), usize>::new();
    for change in changes {
        let what = change.what;
        match at.entry((change.stored().to_owned(), change.home.clone())) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(settled.len());
                settled.push((change, what));
            }
            std::collections::hash_map::Entry::Occupied(entry) => {
                let (first, last) = &mut settled[*entry.get()];
                if what != Happened::Joined {
                    if first.what == Happened::Joined {
                        first.what = what;
                    }
                    *last = what;
                }
            }
        }
    }
    let together = |(first, last): (Change, Happened)| {
        let what = match (first.what, last) {
            (Happened::Joined, _) => Happened::Joined,
            (Happened::Created, Happened::Deleted) => return None,
            (Happened::Created, _) => Happened::Created,
            (_, Happened::Deleted) => Happened::Deleted,
            _ => Happened::Changed,
        };
        Some(Change { what, ..first })
    };
    settled.into_iter().filter_map(together).collect()
}

/// When a port's [`KindRecords::changes`] ticks for a change, which decides how a reader that
/// must see a committed write waits for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ticks {
    /// Queued as the write commits, before it returns: a reader that saw the write finds its tick
    /// queued.
    AtCommit,
    /// Sent by a follower after it reads the commit: a tick may not yet be queued when the
    /// write returns, so a reader that must see the write reads what changed itself.
    Followed,
}

/// The records a query may select, by index keys, each a `(key, value)` as the store's query
/// index names a label or declared field: a superset of the query's rows that an index answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexCover {
    /// The records holding any of these keys.
    AnyKey(std::collections::BTreeSet<(String, String)>),
    /// The records every part selects; never empty.
    All(Vec<IndexCover>),
    /// The records any part selects.
    Any(Vec<IndexCover>),
}

impl IndexCover {
    /// The records selected, each held under its keys in `held`.
    pub fn select<Id: Ord + Clone>(
        &self,
        held: &BTreeMap<(String, String), std::collections::BTreeSet<Id>>,
    ) -> std::collections::BTreeSet<Id> {
        match self {
            Self::AnyKey(keys) => keys.iter().filter_map(|key| held.get(key)).flatten().cloned().collect(),
            Self::All(parts) => {
                // The smallest selection drives the intersection.
                let mut selections: Vec<_> = parts.iter().map(|part| part.select(held)).collect();
                selections.sort_by_key(std::collections::BTreeSet::len);
                let mut selections = selections.into_iter();
                let Some(smallest) = selections.next() else { return std::collections::BTreeSet::new() };
                let rest: Vec<_> = selections.collect();
                smallest.into_iter().filter(|id| rest.iter().all(|selection| selection.contains(id))).collect()
            }
            Self::Any(parts) => parts.iter().flat_map(|part| part.select(held)).collect(),
        }
    }
}

/// A patch to a status, as [`KindRecords::patch_status`] applies it.
pub type PatchStatus<'patch, S> = dyn for<'status> Fn(&'status mut S) + Sync + 'patch;

/// Why [`KindRecords::apply`] or [`KindRecords::set_status`] wrote nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// The record moved past the version its writer read: the write was made from an older one.
    Stale,
    /// Refused, or failed, for the reason given.
    Failed(String),
}

impl WriteError {
    /// Refuses a write made from `version` of a record now `held` at another version, or held no
    /// longer; a write made from no version is refused nothing here.
    pub fn unless_at(version: Option<u64>, held: Option<u64>) -> Result<(), Self> {
        match version {
            Some(version) if held != Some(version) => Err(Self::Stale),
            _ => Ok(()),
        }
    }
}

impl From<String> for WriteError {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

impl From<WriteError> for String {
    fn from(error: WriteError) -> Self {
        error.to_string()
    }
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stale => formatter.write_str("stale resourceVersion"),
            Self::Failed(reason) => formatter.write_str(reason),
        }
    }
}

/// Whether a kind's records read back the labels and annotations their writers stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stamps {
    Kept,
    /// The records hold only what the kind itself names: who applied one, and from where, is known
    /// to its applier alone.
    Dropped,
}

/// An engine port serving resource kind `R`. A name several homes hold reads as this home's
/// record, else the lexically first home's; writes are this home's alone.
#[async_trait::async_trait]
pub trait KindRecords<R: crate::Resource>: Send + Sync + std::fmt::Debug {
    /// The stored kinds whose log entries can change these records as this port reads them: the
    /// kind's own and every kind it joins or follows. A table's position counts only these.
    fn codes(&self) -> Vec<KindCode>;
    /// When [`KindRecords::changes`] ticks for a change.
    fn ticks(&self) -> Ticks;
    /// How many times these records, as this port reads them, changed outside the log since this
    /// home started: this home's state held in memory, lost on restart. Counted after each change
    /// is in place, and each such change ticks [`KindRecords::changes`]. `None` where every change
    /// is in the log.
    fn unlogged_changes(&self) -> Option<u64> {
        None
    }
    /// Whether the kind's records are read through this port; a kind it serves only to refuse
    /// holds none as resources, so lists in no namespace.
    fn reads(&self) -> bool {
        true
    }
    /// Who writes the kind's records, and where. A port the resource commands do not write
    /// through refuses every spec and status write, with no version check made first: a record
    /// that moved since its reader read it is no conflict there.
    fn ownership(&self) -> crate::ownership::Ownership {
        crate::ownership::Ownership::home(R::API_PATHS.kind)
    }
    /// Whether a record reads back the stamps [`KindRecords::apply`] was given.
    fn stamps(&self) -> Stamps {
        Stamps::Kept
    }
    /// This home: the writer of the records it holds.
    fn home(&self) -> String;
    /// The record `name`, as several homes' resolve.
    async fn get(&self, name: &str) -> Result<Option<Record<R>>, String>;
    /// Every name, each resolved as [`KindRecords::get`].
    async fn list(&self) -> Result<Vec<Record<R>>, String>;
    /// The kind's records held here, at any home, that this build cannot decode, which
    /// [`KindRecords::list`] and [`KindRecords::sources`] leave out: a reader that decides on what
    /// those do not hold reads this too.
    async fn unreadable(&self) -> Result<Vec<crate::unreadable::UnreadableRecord>, String>;
    /// Every home's record of every name.
    async fn sources(&self) -> Result<Vec<Record<R>>, String>;
    /// [`KindRecords::sources`] and the position they were read at, in one read.
    async fn positioned(&self) -> Result<(Vec<Record<R>>, LogPosition), String>;
    /// The position a read now starts from.
    async fn position(&self) -> Result<LogPosition, String>;
    /// What happened to each record since `position`, from each home's log, read through the
    /// position it returns; expired when the log or the port's memory no longer reaches back to it.
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String>;
    /// Every home's record `name`, as a read by name finds it.
    async fn copies(&self, name: &str) -> Result<Vec<Record<R>>, String>;
    /// Every home's record `name` that [`KindRecords::sources`] lists: what a reader of the
    /// listing holds of it. The same as [`KindRecords::copies`] unless a name reads records the
    /// listing leaves out.
    async fn sources_named(&self, name: &str) -> Result<Vec<Record<R>>, String> {
        self.copies(name).await
    }
    /// The record `change` is of as [`KindRecords::sources_named`] finds it, among any others of its
    /// name: read by the key its home stores it under.
    async fn sources_changed(&self, change: &Change) -> Result<Vec<Record<R>>, String> {
        self.sources_named(&change.name).await
    }
    /// The newest record at any home whose labels hold `labels`, one that only a read by name
    /// finds included (a retired convoy); `None` when the port reads none so.
    async fn newest_labelled(&self, _labels: &BTreeMap<String, String>) -> Option<Result<Option<Record<R>>, String>> {
        None
    }
    /// Every home's open record addressed to `receiver`, through the port's own index; `None`
    /// when the port keeps none, and readers filter [`KindRecords::sources`].
    async fn open_to(&self, _receiver: &str) -> Option<Result<Vec<Record<R>>, String>> {
        None
    }
    /// The records `cover` selects, through the port's own index: this home's alone when `local`,
    /// else every home's; `None` when the port keeps no index, and readers filter
    /// [`KindRecords::sources`]. A reader still applies its whole query.
    async fn covered(&self, _cover: &IndexCover, _local: bool) -> Option<Result<Vec<Record<R>>, String>> {
        None
    }
    /// Writes this home's record `name` from its metadata and spec: created, or replaced, keeping
    /// its status. Stamps a kind drops ([`KindRecords::stamps`]) are not kept. With a `version`, only a record
    /// still at it is replaced, checked in the port's own order of writes.
    async fn apply(
        &self,
        name: &str,
        version: Option<u64>,
        labels: &BTreeMap<String, String>,
        annotations: &BTreeMap<String, String>,
        spec: &R::Spec,
    ) -> Result<Record<R>, WriteError>;
    /// Replaces this home's record's status, if the record is still at `version`, checked in the
    /// port's own order of writes; refused for a kind with none.
    async fn set_status(&self, name: &str, version: u64, status: &R::Status) -> Result<Record<R>, WriteError>;
    /// Applies `patch` to this home's record `name`'s status, in the port's own order of writes
    /// and against what it holds, writing only where that changes; whether it wrote. `None` when
    /// the port keeps no order of its own, and the writer reads, patches and sets the status
    /// with a version check instead.
    async fn patch_status(&self, _name: &str, _patch: &PatchStatus<'_, R::Status>) -> Option<Result<bool, String>> {
        None
    }
    /// Deletes this home's record `name`; absent is done. Another home's copy still reads.
    async fn delete(&self, name: &str) -> Result<(), String>;
    /// A tick for each pass that found any home's records changed since the pass before, from
    /// the moment it is called; watchers read the records again on each.
    async fn changes(&self) -> Result<BoxStream<'static, ()>, String>;
}

/// One kind's port with its type erased: a reader serving every kind takes each back as its own
/// kind's ([`KindPort::typed`]).
#[derive(Clone)]
pub struct KindPort {
    kind: &'static str,
    port: std::sync::Arc<dyn std::any::Any + Send + Sync>,
}

impl KindPort {
    pub fn of<R: crate::Resource>(port: std::sync::Arc<dyn KindRecords<R>>) -> Self {
        Self { kind: R::API_PATHS.kind, port: std::sync::Arc::new(port) }
    }

    /// The kind it serves.
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    /// The port as `R`'s, when it serves `R`.
    pub fn typed<R: crate::Resource>(&self) -> Option<std::sync::Arc<dyn KindRecords<R>>> {
        self.port.downcast_ref::<std::sync::Arc<dyn KindRecords<R>>>().cloned()
    }
}

impl std::fmt::Debug for KindPort {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("KindPort").field("kind", &self.kind).finish_non_exhaustive()
    }
}

/// Forge observations served by the engine: each written only by its source's observer, at its
/// own home, when a value changes. A failed read is recorded once, so readers age the values from
/// the last time they were confirmed.
#[async_trait::async_trait]
pub trait ObservationFailures: Send + Sync + std::fmt::Debug {
    /// Marks this home's record `name` of `kind` as failing, unless it already is; absent is done.
    async fn failing(&self, kind: &str, name: &str) -> Result<(), String>;
}

/// A change request the forge observer found merging from a branch of its own repository
/// (#3108). A fork's branch of the same name is another branch: the observer records none for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchChangeRequest {
    /// The record's name, the change request address's record name.
    pub name: String,
    /// The home whose observer found it.
    pub home: String,
    pub service: String,
    pub scope: String,
    pub number: u64,
    pub branch: String,
    /// Its state when found; none when the forge reported none.
    pub state: Option<crate::ObservedChangeRequestState>,
}

/// The repository branches the forge observers have found change requests from (#3108): a
/// branch-observation request's answer is written here at the observer's home, and branch
/// validation reads every home's through the records' `by_branch` index.
#[async_trait::async_trait]
pub trait ChangeRequestBranches: Send + Sync + std::fmt::Debug {
    /// Records at this home that `found.number` merges from `found.branch` of its own repository,
    /// in `found.state`. Writes only what changed; the record's other observed values stay.
    async fn found_on_branch(&self, found: &BranchChangeRequest) -> Result<(), String>;
    /// Every home's change requests in `(service, scope)` found merging from `branch`.
    async fn on_branch(&self, service: &str, scope: &str, branch: &str) -> Result<Vec<BranchChangeRequest>, String>;
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    // Behaviour: a journal names what changed since a read in its own run, and refuses a read
    // from another run, from past its count, or from before a name it forgot changed.
    #[test]
    fn a_journal_names_changes_only_within_its_run_and_memory() {
        let mut journal = UnloggedJournal::default();
        let start = journal.read();
        journal.record(["a".to_owned()]);
        let middle = journal.read();
        journal.record(["b".to_owned(), "c".to_owned()]);
        assert_eq!(journal.since(Some(&start)), Ok(["a", "b", "c"].map(str::to_owned).into()));
        assert_eq!(journal.since(Some(&middle)), Ok(["b", "c"].map(str::to_owned).into()));
        assert_eq!(journal.since(Some(&journal.read())), Ok(BTreeSet::new()));
        let restarted = journal.since(Some(&UnloggedRead { run: "other".into(), read: 0 })).expect_err("another run");
        assert!(restarted.starts_with("restart"), "{restarted}");
        assert!(journal.since(Some(&UnloggedRead { read: 9, ..journal.read() })).is_err());
        assert!(journal.since(None).is_err());
        // Churn: more changes than the journal's size, to names it holds, forget nothing.
        for _ in 0..2 * JOURNAL {
            journal.record(["d".to_owned()]);
        }
        assert_eq!(journal.since(Some(&start)), Ok(["a", "b", "c", "d"].map(str::to_owned).into()));
        // Overflowed by names: touching JOURNAL more names forgets the four held, oldest change
        // first; a read from the last forgotten name's change resumes, one before it does not.
        let churned = journal.read();
        let distinct: BTreeSet<String> = (0..JOURNAL).map(|n| format!("n{n}")).collect();
        for name in &distinct {
            journal.record([name.clone()]);
        }
        assert_eq!(journal.since(Some(&churned)), Ok(distinct));
        let forgotten = journal.since(Some(&UnloggedRead { read: churned.read - 1, ..journal.read() })).expect_err("d forgotten");
        assert!(forgotten.contains("forgot a name changed at change"), "{forgotten}");
        assert!(journal.since(Some(&start)).is_err());
        assert!(journal.since(Some(&journal.read())).is_ok());
    }

    // Behaviour: a position reads back from its encoding, which nothing else decodes as.
    #[test]
    fn a_position_reads_back_from_its_encoding() {
        let position = LogPosition {
            homes: BTreeMap::from([("kiwi".to_owned(), 7), ("feta:2".to_owned(), 0)]),
            unlogged: Some(UnloggedRead { run: "run".into(), read: 3 }),
        };
        assert_eq!(LogPosition::decode(&position.encode()), Some(position));
        assert_eq!(LogPosition::decode("12"), None);
        assert_eq!(LogPosition::decode(""), None);
    }
}
